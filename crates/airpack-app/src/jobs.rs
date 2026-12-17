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
    /// Whether the status bar offers to cancel it.
    pub cancellable: bool,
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
        // Listing reads a whole archive in one go; there is no place to stop.
        cancellable: false,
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
        cancellable: true,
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
        cancellable: true,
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
        cancellable: true,
    }
}

/// Starts adding, removing or renaming entries in an existing archive. `totals` is what the
/// progress counts up to: the bytes and files being written, zero for what has no size.
pub fn spawn_update(
    archive: PathBuf,
    format_id: FormatId,
    changes: Vec<Change>,
    options: UpdateOptions,
    label: String,
    totals: (u64, u64),
    waker: Waker,
) -> Job {
    let (tx, rx) = channel();
    let ctl = JobCtl::new();
    ctl.set_totals(totals.0, totals.1);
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
        cancellable: true,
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
    // The name comes from the archive. It is checked before it becomes a path, and the file
    // is looked for by its checked parts, so that no name reaches outside the folder.
    let safe = airpack_core::safety::validate(entry)?;
    let dir = tempfile::Builder::new()
        .prefix("airpack-preview-")
        .tempdir()
        .map_err(|e| Error::io(std::env::temp_dir(), e))?;
    let mut selected = std::collections::BTreeSet::new();
    selected.insert(entry.trim_end_matches('/').to_string());
    let report = format::extract(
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
    if !report.unsafe_entries.is_empty() {
        return Err(Error::UnsafePath(entry.to_string()));
    }
    let mut path = dir.path().to_path_buf();
    for part in &safe.parts {
        path.push(part);
    }
    if !path.is_file() {
        return Err(Error::Corrupt(format!("{entry} was not extracted")));
    }
    // Writing never follows links; this says again that what was written is inside.
    let inside = (|| {
        let root = dir.path().canonicalize().ok()?;
        let real = path.canonicalize().ok()?;
        real.starts_with(root).then_some(())
    })();
    if inside.is_none() {
        return Err(Error::UnsafePath(entry.to_string()));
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
        cancellable: true,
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
        cancellable: true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// CRC-32, as a zip entry stores it.
    fn crc32(data: &[u8]) -> u32 {
        let mut crc = 0xffff_ffffu32;
        for &byte in data {
            crc ^= u32::from(byte);
            for _ in 0..8 {
                crc = (crc >> 1) ^ (0xedb8_8320 & (0u32.wrapping_sub(crc & 1)));
            }
        }
        !crc
    }

    /// A zip holding one stored entry, written by hand so that the entry's name can be
    /// anything, including one that points outside.
    fn zip_with_entry(path: &std::path::Path, name: &str, data: &[u8]) {
        let name = name.as_bytes();
        let crc = crc32(data);
        let size = data.len() as u32;
        let len = name.len() as u16;
        let mut out = Vec::new();
        out.extend_from_slice(b"PK\x03\x04");
        out.extend_from_slice(&10u16.to_le_bytes()); // version needed
        out.extend_from_slice(&0u16.to_le_bytes()); // flags
        out.extend_from_slice(&0u16.to_le_bytes()); // stored
        out.extend_from_slice(&0u16.to_le_bytes()); // time
        out.extend_from_slice(&0x21u16.to_le_bytes()); // date: 1980-01-01
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // extra
        out.extend_from_slice(name);
        out.extend_from_slice(data);
        let central = out.len() as u32;
        out.extend_from_slice(b"PK\x01\x02");
        out.extend_from_slice(&20u16.to_le_bytes()); // version made by
        out.extend_from_slice(&10u16.to_le_bytes()); // version needed
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0x21u16.to_le_bytes());
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // extra
        out.extend_from_slice(&0u16.to_le_bytes()); // comment
        out.extend_from_slice(&0u16.to_le_bytes()); // disk
        out.extend_from_slice(&0u16.to_le_bytes()); // internal attributes
        out.extend_from_slice(&0u32.to_le_bytes()); // external attributes
        out.extend_from_slice(&0u32.to_le_bytes()); // local header offset
        out.extend_from_slice(name);
        let central_len = out.len() as u32 - central;
        out.extend_from_slice(b"PK\x05\x06");
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&central_len.to_le_bytes());
        out.extend_from_slice(&central.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        std::fs::write(path, out).unwrap();
    }

    #[test]
    fn an_entry_name_cannot_reach_outside_the_preview_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let archive = tmp.path().join("evil.zip");
        zip_with_entry(&archive, "../evil.txt", b"owned\n");
        let ctl = JobCtl::new();
        for name in [
            "../evil.txt",
            "/etc/passwd",
            "C:/Windows/win.ini",
            "..\\..\\evil.txt",
        ] {
            let err = extract_one(&archive, name, None, &ctl).unwrap_err();
            assert!(matches!(err, Error::UnsafePath(_)), "{name}: {err}");
        }
        // Nothing was written beside the archive either.
        assert!(!tmp.path().join("evil.txt").exists());
    }

    #[test]
    fn an_ordinary_entry_is_extracted_inside_the_preview_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let archive = tmp.path().join("plain.zip");
        zip_with_entry(&archive, "dir/a.txt", b"hello\n");
        let (path, dir) = extract_one(&archive, "dir/a.txt", None, &JobCtl::new()).unwrap();
        assert!(path.starts_with(dir.path()));
        assert_eq!(std::fs::read(&path).unwrap(), b"hello\n");
    }
}
