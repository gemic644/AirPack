//! Background jobs: the engine runs on its own thread and reports through a channel.
//!
//! The UI never blocks: it polls the channel, reads the job's atomics for progress, and calls
//! `request_repaint_after` while a job runs.

use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};
use std::time::Instant;

use airpack_core::format::{
    self, Change, CreateOptions, ExtractOptions, ExtractReport, OpenOptions, Source, TestReport,
    UpdateOptions, UpdateReport,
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
