//! Background jobs: the engine runs on its own thread and reports through a channel.
//!
//! The UI never blocks: it polls the channel, reads the job's atomics for progress, and calls
//! `request_repaint_after` while a job runs.

use std::io::Read;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};
use std::time::Instant;

use airpack_core::format::{
    self, Change, CreateOptions, ExtractOptions, ExtractReport, OpenOptions, Selection, Source,
    TestReport, UpdateOptions, UpdateReport,
};
use airpack_core::job::JobCtl;
use airpack_core::{ArchiveInfo, Error, FormatId};
use cpui::Waker;

/// The result of one background job.
pub enum JobDone {
    /// An archive was listed.
    Listed {
        /// The archive path.
        path: PathBuf,
        /// The password it was opened with.
        password: Option<String>,
        /// The listing.
        result: Result<ArchiveInfo, Error>,
    },
    /// An extraction finished.
    Extracted(Result<ExtractReport, Error>),
    /// A creation finished.
    Created {
        /// The archive path.
        path: PathBuf,
        /// The password used.
        password: Option<String>,
        /// The outcome.
        result: Result<(), Error>,
    },
    /// A test finished.
    Tested(Result<TestReport, Error>),
    /// A single entry was extracted for previewing.
    Preview {
        /// The entry path inside the archive.
        entry: String,
        /// The extracted bytes and where the file lives.
        result: Result<PreviewPayload, Error>,
    },
    /// A single entry was extracted to be opened by another program.
    OpenReady {
        /// The extracted file and the temporary folder holding it.
        result: Result<(PathBuf, tempfile::TempDir), Error>,
    },
    /// An update finished.
    Updated {
        /// The archive path.
        path: PathBuf,
        /// The password used.
        password: Option<String>,
        /// The outcome.
        result: Result<UpdateReport, Error>,
    },
}

/// A running job.
pub struct Job {
    /// What it is doing, for the status bar.
    pub label: String,
    /// Cancellation and progress.
    pub ctl: JobCtl,
    /// Where the result arrives.
    pub rx: Receiver<JobDone>,
    /// When it started.
    pub started: Instant,
}

fn channel() -> (std::sync::mpsc::Sender<JobDone>, Receiver<JobDone>) {
    mpsc::channel()
}

/// Starts listing an archive.
pub fn spawn_list(path: PathBuf, password: Option<String>, waker: Waker) -> Job {
    let (tx, rx) = channel();
    let ctl = JobCtl::new();
    let p = path.clone();
    let pw = password.clone();
    std::thread::spawn(move || {
        let result = format::list(
            &p,
            &OpenOptions {
                password: pw.clone(),
            },
        );
        let _ = tx.send(JobDone::Listed {
            path: p,
            password: pw,
            result,
        });
        waker.wake();
    });
    Job {
        label: "打开归档".into(),
        ctl,
        rx,
        started: Instant::now(),
    }
}

/// Starts extracting an archive.
pub fn spawn_extract(
    archive: PathBuf,
    dest: PathBuf,
    options: ExtractOptions,
    label: String,
    totals: (u64, u64),
    waker: Waker,
) -> Job {
    let (tx, rx) = channel();
    let ctl = JobCtl::new();
    ctl.set_totals(totals.0, totals.1);
    let c = ctl.clone();
    std::thread::spawn(move || {
        let result = format::extract(&archive, &dest, &options, &c);
        let _ = tx.send(JobDone::Extracted(result));
        waker.wake();
    });
    Job {
        label,
        ctl,
        rx,
        started: Instant::now(),
    }
}

/// Starts creating an archive.
pub fn spawn_create(
    dest: PathBuf,
    format_id: FormatId,
    sources: Vec<Source>,
    options: CreateOptions,
    totals: (u64, u64),
    waker: Waker,
) -> Job {
    let (tx, rx) = channel();
    let ctl = JobCtl::new();
    ctl.set_totals(totals.0, totals.1);
    let c = ctl.clone();
    let p = dest.clone();
    let pw = options.password.clone();
    std::thread::spawn(move || {
        let result = format::create(&p, format_id, &sources, &options, &c);
        let _ = tx.send(JobDone::Created {
            path: p,
            password: pw,
            result,
        });
        waker.wake();
    });
    Job {
        label: "创建归档".into(),
        ctl,
        rx,
        started: Instant::now(),
    }
}

/// Starts testing an archive.
pub fn spawn_test(
    archive: PathBuf,
    password: Option<String>,
    totals: (u64, u64),
    waker: Waker,
) -> Job {
    let (tx, rx) = channel();
    let ctl = JobCtl::new();
    ctl.set_totals(totals.0, totals.1);
    let c = ctl.clone();
    std::thread::spawn(move || {
        let result = format::test(
            &archive,
            &OpenOptions { password },
            airpack_core::Limits::default(),
            &c,
        );
        let _ = tx.send(JobDone::Tested(result));
        waker.wake();
    });
    Job {
        label: "测试归档".into(),
        ctl,
        rx,
        started: Instant::now(),
    }
}

/// Starts adding, removing or renaming entries in an existing archive.
pub fn spawn_update(
    archive: PathBuf,
    format_id: FormatId,
    changes: Vec<Change>,
    options: UpdateOptions,
    label: String,
    waker: Waker,
) -> Job {
    let (tx, rx) = channel();
    let ctl = JobCtl::new();
    let c = ctl.clone();
    let p = archive.clone();
    let pw = options.password.clone();
    std::thread::spawn(move || {
        let result = format::update(&p, format_id, &changes, &options, &c);
        let _ = tx.send(JobDone::Updated {
            path: p,
            password: pw,
            result,
        });
        waker.wake();
    });
    Job {
        label,
        ctl,
        rx,
        started: Instant::now(),
    }
}

/// What a preview job produced.
pub struct PreviewPayload {
    /// The first bytes of the file, up to the preview limit.
    pub bytes: Vec<u8>,
    /// Where the extracted file lives.
    pub file: PathBuf,
    /// Keeps the extraction folder alive.
    pub dir: tempfile::TempDir,
    /// Whether the file was larger than the preview limit.
    pub truncated: bool,
}

fn extract_one(
    archive: &std::path::Path,
    entry: &str,
    password: Option<String>,
    ctl: &JobCtl,
) -> Result<(PathBuf, tempfile::TempDir), Error> {
    let dir = tempfile::Builder::new()
        .prefix("airpack-preview-")
        .tempdir()
        .map_err(|e| Error::io(std::env::temp_dir(), e))?;
    let mut selected = std::collections::BTreeSet::new();
    selected.insert(entry.to_string());
    format::extract(
        archive,
        dir.path(),
        &ExtractOptions {
            overwrite: airpack_core::safety::Overwrite::Replace,
            limits: airpack_core::Limits::default(),
            selection: Selection::Paths(selected),
            password,
            flatten: false,
        },
        ctl,
    )?;
    let path = dir.path().join(entry);
    if !path.exists() {
        return Err(Error::Corrupt(format!("{entry} was not extracted")));
    }
    Ok((path, dir))
}

/// Extracts one entry and reads its first `limit` bytes for the preview panel.
pub fn spawn_preview(
    archive: PathBuf,
    entry: String,
    password: Option<String>,
    limit: usize,
    waker: Waker,
) -> Job {
    let (tx, rx) = channel();
    let ctl = JobCtl::new();
    let c = ctl.clone();
    std::thread::spawn(move || {
        let result = (|| -> Result<PreviewPayload, Error> {
            let (file, dir) = extract_one(&archive, &entry, password, &c)?;
            let f = std::fs::File::open(&file).map_err(|e| Error::io(&file, e))?;
            let mut buf = Vec::new();
            f.take((limit + 1) as u64)
                .read_to_end(&mut buf)
                .map_err(|e| Error::io(&file, e))?;
            let truncated = buf.len() > limit;
            buf.truncate(limit);
            Ok(PreviewPayload {
                bytes: buf,
                file,
                dir,
                truncated,
            })
        })();
        let _ = tx.send(JobDone::Preview { entry, result });
        waker.wake();
    });
    Job {
        label: "预览".into(),
        ctl,
        rx,
        started: Instant::now(),
    }
}

/// Extracts one entry into a temporary folder so another program can open it.
pub fn spawn_open(archive: PathBuf, entry: String, password: Option<String>, waker: Waker) -> Job {
    let (tx, rx) = channel();
    let ctl = JobCtl::new();
    let c = ctl.clone();
    std::thread::spawn(move || {
        let result = extract_one(&archive, &entry, password, &c);
        let _ = tx.send(JobDone::OpenReady { result });
        waker.wake();
    });
    Job {
        label: "打开".into(),
        ctl,
        rx,
        started: Instant::now(),
    }
}
