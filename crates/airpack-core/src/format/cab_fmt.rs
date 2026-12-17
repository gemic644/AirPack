//! Windows cabinet files: listing, extraction and testing. Read-only.

use std::fs::File;
use std::path::Path;
use std::time::SystemTime;

use cab::Cabinet;

use super::{
    Entry, ExtractOptions, ExtractReport, FormatId, JobCtl, Limits, TestReport, archive_size, pump,
};
use crate::error::{Error, Result};
use crate::model::ArchiveInfo;
use crate::safety::{self, Written};
use crate::time;

fn open(path: &Path) -> Result<Cabinet<File>> {
    let file = File::open(path).map_err(|e| Error::io(path, e))?;
    Cabinet::new(file).map_err(|e| match e.kind() {
        std::io::ErrorKind::InvalidData | std::io::ErrorKind::UnexpectedEof => {
            Error::Corrupt(format!("CAB: {e}"))
        }
        _ => Error::io(path, e),
    })
}

fn display_name(stored: &str) -> String {
    stored.replace('\\', "/")
}

/// The files of a cabinet, as (stored name, display name, size, modification time).
fn files(cabinet: &Cabinet<File>) -> Vec<(String, String, u64, Option<SystemTime>)> {
    let mut out = Vec::new();
    for folder in cabinet.folder_entries() {
        for e in folder.file_entries() {
            // The cabinet stores the MS-DOS local wall clock, which carries no time zone.
            let mtime = e.datetime().and_then(|dt| {
                let utc = dt.assume_utc();
                time::from_unix_parts(utc.unix_timestamp(), utc.nanosecond())
            });
            out.push((
                e.name().to_string(),
                display_name(e.name()),
                u64::from(e.uncompressed_size()),
                mtime,
            ));
        }
    }
    out
}

/// Lists a cabinet.
pub(super) fn list(path: &Path) -> Result<ArchiveInfo> {
    let cabinet = open(path)?;
    let stored = files(&cabinet);
    let mut entries = Vec::with_capacity(stored.len());
    for (_, name, size, mtime) in stored {
        let mut entry = Entry::file(name, size);
        entry.method = Some("CAB".into());
        entry.mtime = mtime;
        entry.mtime_zone_known = false;
        entries.push(entry);
    }
    Ok(ArchiveInfo {
        format: FormatId::Cab,
        entries,
        duplicate_names: false,
    })
}

/// Extracts a cabinet.
pub(super) fn extract(
    path: &Path,
    dest: &Path,
    options: &ExtractOptions,
    ctl: &JobCtl,
) -> Result<ExtractReport> {
    let mut cabinet = open(path)?;
    let stored = files(&cabinet);
    let declared: u64 = stored.iter().map(|(_, _, size, _)| *size).sum();
    options.limits.check_declared(stored.len(), declared)?;

    let root = safety::SafeRoot::new(dest)?;
    let archive_bytes = archive_size(path);
    let mut report = ExtractReport::default();
    for (stored_name, name, _, _) in stored {
        ctl.check()?;
        if !options.selection.includes(&name) {
            continue;
        }
        let safe = match safety::validate(&name) {
            Ok(p) => p,
            Err(_) => {
                report.unsafe_entries.push(name);
                continue;
            }
        };
        let parts = if options.flatten {
            vec![safe.name().to_string()]
        } else {
            safe.parts.clone()
        };
        let (file, written, _) = root.create_file(&parts, options.overwrite)?;
        match written {
            Written::Skipped => {
                report.skipped += 1;
                continue;
            }
            Written::Renamed => report.renamed += 1,
            Written::Created | Written::Replaced => {}
        }
        let mut out = file.expect("a written entry has a file");
        let mut reader = cabinet
            .read_file(&stored_name)
            .map_err(|e| Error::io(path, e))?;
        pump(
            &mut reader,
            &mut out,
            ctl,
            &options.limits,
            archive_bytes,
            &mut report.bytes,
        )?;
        report.files += 1;
        ctl.add_file();
    }
    Ok(report)
}

/// Reads every file in a cabinet.
pub(super) fn test(path: &Path, limits: Limits, ctl: &JobCtl) -> Result<TestReport> {
    let mut cabinet = open(path)?;
    let stored = files(&cabinet);
    let names: Vec<String> = stored
        .iter()
        .map(|(stored, _, _, _)| stored.clone())
        .collect();
    let declared: u64 = stored.iter().map(|(_, _, size, _)| *size).sum();
    limits.check_declared(names.len(), declared)?;
    let archive_bytes = archive_size(path);
    let mut files = 0u64;
    let mut bytes = 0u64;
    for name in names {
        ctl.check()?;
        let mut reader = cabinet.read_file(&name).map_err(|e| Error::io(path, e))?;
        let mut sink = std::io::sink();
        let mut written = 0u64;
        pump(
            &mut reader,
            &mut sink,
            ctl,
            &limits,
            archive_bytes,
            &mut written,
        )?;
        bytes += written;
        files += 1;
        ctl.add_file();
    }
    Ok(TestReport {
        files,
        bytes,
        bad: Vec::new(),
    })
}
