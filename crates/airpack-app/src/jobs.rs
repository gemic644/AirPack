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
    UpdateOptions, UpdateReport,
};
use airpack_core::job::JobCtl;
use airpack_core::{ArchiveInfo, Error, FormatId, volumes};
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
        /// Whether the archive was split into volumes.
        split: bool,
        /// The outcome.
        result: Result<(), Error>,
    },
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
    /// Entries were extracted into a temporary folder so that they can be dragged out.
    DragReady {
        /// The extracted entries and the temporary folder holding them.
        result: Result<DragPayload, Error>,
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

/// Starts creating an archive, splitting it into `volume`-byte parts when given.
pub fn spawn_create(
    dest: PathBuf,
    format_id: FormatId,
    sources: Vec<Source>,
    options: CreateOptions,
    volume: Option<u64>,
    totals: (u64, u64),
    waker: Waker,
) -> Job {
    let (tx, rx) = channel();
    let ctl = JobCtl::new();
    ctl.set_totals(totals.0, totals.1);
    let c = ctl.clone();
    let p = dest.clone();
    let pw = options.password.clone();
    let split = volume.is_some();
    std::thread::spawn(move || {
        let result = create_archive(&p, format_id, &sources, &options, volume, &c);
        let _ = tx.send(JobDone::Created {
            path: p,
            password: pw,
            split,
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

/// Creates an archive, writing it to a scratch file first when it is split into volumes.
fn create_archive(
    dest: &std::path::Path,
    format_id: FormatId,
    sources: &[Source],
    options: &CreateOptions,
    volume: Option<u64>,
    ctl: &JobCtl,
) -> Result<(), Error> {
    let Some(size) = volume else {
        return format::create(dest, format_id, sources, options, ctl);
    };
    let parent = dest
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| std::path::Path::new("."));
    let scratch = tempfile::Builder::new()
        .prefix(".airpack-vol-")
        .tempfile_in(parent)
        .map_err(|e| Error::io(parent, e))?
        .into_temp_path();
    let _ = std::fs::remove_file(&scratch);
    format::create(scratch.as_ref(), format_id, sources, options, ctl)?;
    let parts = volumes::split(scratch.as_ref(), dest, size)?;
    let (joined, _guard) = volumes::join(&parts[0])?;
    format::list(
        &joined,
        &OpenOptions {
            password: options.password.clone(),
        },
    )?;
    Ok(())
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

/// What a drag preparation produced: the entries to hand to another program.
pub struct DragPayload {
    /// The extracted top-level entries, each keeping the name it has in the archive.
    pub paths: Vec<PathBuf>,
    /// Keeps the extracted entries while the drag is offered. Taken by the caller when used.
    pub dir: tempfile::TempDir,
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

/// Extracts the top-level entries `entries`, all covered by `selection`, into a fresh temporary
/// folder. Each path returned names the entry itself, so that another program takes it under
/// the name the archive gives it.
fn prepare_drag(
    archive: &std::path::Path,
    selection: Selection,
    entries: &[String],
    password: Option<String>,
    ctl: &JobCtl,
) -> Result<DragPayload, Error> {
    let dir = tempfile::Builder::new()
        .prefix("airpack-drag-")
        .tempdir()
        .map_err(|e| Error::io(std::env::temp_dir(), e))?;
    let report = format::extract(
        archive,
        dir.path(),
        &ExtractOptions {
            overwrite: airpack_core::safety::Overwrite::Replace,
            limits: airpack_core::limits::Limits::default(),
            selection,
            password,
            flatten: false,
        },
        ctl,
    )?;
    if let Some(unsafe_entry) = report.unsafe_entries.first() {
        return Err(Error::UnsafePath(unsafe_entry.clone()));
    }
    let root = dir
        .path()
        .canonicalize()
        .map_err(|e| Error::io(dir.path(), e))?;
    let mut paths = Vec::new();
    for entry in entries {
        // The names come from the archive. Each is checked before it becomes a path, and what
        // was written must be inside the folder, as for the preview.
        let safe = airpack_core::safety::validate(entry)?;
        let mut path = dir.path().to_path_buf();
        for part in &safe.parts {
            path.push(part);
        }
        let inside = path
            .canonicalize()
            .ok()
            .is_some_and(|real| real.starts_with(&root));
        if inside {
            paths.push(path);
        }
    }
    if paths.is_empty() {
        return Err(Error::Corrupt("no selected entries were extracted".into()));
    }
    Ok(DragPayload { paths, dir })
}

/// Extracts the top-level entries `entries` so that another program can take them by a drag.
/// `selection` is every entry they cover, as the engine expects.
pub fn spawn_drag(
    archive: PathBuf,
    selection: Selection,
    entries: Vec<String>,
    password: Option<String>,
    totals: (u64, u64),
    waker: Waker,
) -> Job {
    let (tx, rx) = channel();
    let ctl = JobCtl::new();
    ctl.set_totals(totals.0, totals.1);
    let c = ctl.clone();
    std::thread::spawn(move || {
        let result = prepare_drag(&archive, selection, &entries, password, &c);
        let _ = tx.send(JobDone::DragReady { result });
        waker.wake();
    });
    Job {
        label: "准备拖出".into(),
        ctl,
        rx,
        started: Instant::now(),
        cancellable: true,
    }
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

    #[test]
    fn a_dragged_entry_names_the_file_inside_a_temporary_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let archive = tmp.path().join("plain.zip");
        zip_with_entry(&archive, "dir/a.txt", b"hello\n");
        let entries = vec!["dir/a.txt".to_string()];
        let payload = prepare_drag(
            &archive,
            Selection::Paths(entries.iter().cloned().collect()),
            &entries,
            None,
            &JobCtl::new(),
        )
        .unwrap();
        assert_eq!(payload.paths.len(), 1);
        assert!(payload.paths[0].starts_with(payload.dir.path()));
        assert_eq!(payload.paths[0].file_name().unwrap(), "a.txt");
        assert_eq!(std::fs::read(&payload.paths[0]).unwrap(), b"hello\n");
    }

    #[test]
    fn a_drag_name_cannot_reach_outside_the_temporary_folder() {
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
            let entries = vec![name.to_string()];
            let result = prepare_drag(
                &archive,
                Selection::Paths(entries.iter().cloned().collect()),
                &entries,
                None,
                &ctl,
            );
            match result {
                Ok(payload) => {
                    assert!(payload.paths.is_empty(), "{name}");
                }
                Err(err) => assert!(matches!(err, Error::UnsafePath(_)), "{name}: {err}"),
            }
        }
        // Nothing was written beside the archive either.
        assert!(!tmp.path().join("evil.txt").exists());
    }

    #[test]
    fn a_drag_of_nothing_extracted_is_an_error() {
        let tmp = tempfile::tempdir().unwrap();
        let archive = tmp.path().join("plain.zip");
        zip_with_entry(&archive, "dir/a.txt", b"hello\n");
        let entries = vec!["missing.txt".to_string()];
        let result = prepare_drag(
            &archive,
            Selection::Paths(entries.iter().cloned().collect()),
            &entries,
            None,
            &JobCtl::new(),
        );
        assert!(matches!(result, Err(Error::Corrupt(_))));
    }
}
