//! ISO 9660 images: listing, extraction and testing. Read-only.

use std::fs::File;
use std::path::Path;

use iso9660::{DirectoryEntry, ISO9660, ISO9660Reader, ISODirectory};

use super::{
    Entry, ExtractOptions, ExtractReport, FormatId, JobCtl, Limits, TestReport, archive_size, pump,
};
use crate::error::{Error, Result};
use crate::model::ArchiveInfo;
use crate::safety::{self, Written};

fn map_error(e: iso9660::ISOError) -> Error {
    match e {
        iso9660::ISOError::Io(e) => Error::io("<archive>", e),
        other => Error::Corrupt(format!("ISO: {other}")),
    }
}

/// Strips the `;1` version suffix and the trailing dot ISO writers add.
fn clean_name(identifier: &str) -> String {
    let base = identifier.split(';').next().unwrap_or(identifier);
    base.trim_end_matches('.').to_string()
}

fn join(prefix: &str, name: &str) -> String {
    if prefix.is_empty() {
        name.to_string()
    } else {
        format!("{prefix}/{name}")
    }
}

fn open(path: &Path) -> Result<ISO9660<File>> {
    let file = File::open(path).map_err(|e| Error::io(path, e))?;
    ISO9660::new(file).map_err(map_error)
}

fn walk_list<T: ISO9660Reader>(
    dir: &ISODirectory<T>,
    prefix: &str,
    out: &mut Vec<Entry>,
) -> Result<()> {
    for entry in dir.contents() {
        let entry = entry.map_err(map_error)?;
        match entry {
            DirectoryEntry::Directory(d) => {
                if d.identifier == "." || d.identifier == ".." {
                    continue;
                }
                let name = clean_name(&d.identifier);
                let path = join(prefix, &name);
                out.push(Entry::dir(path.clone()));
                walk_list(&d, &path, out)?;
            }
            DirectoryEntry::File(f) => {
                let name = clean_name(&f.identifier);
                let mut e = Entry::file(join(prefix, &name), u64::from(f.size()));
                e.method = Some("ISO".into());
                out.push(e);
            }
        }
    }
    Ok(())
}

/// Lists an ISO image.
pub(super) fn list(path: &Path) -> Result<ArchiveInfo> {
    let fs = open(path)?;
    let mut entries = Vec::new();
    walk_list(&fs.root, "", &mut entries)?;
    Ok(ArchiveInfo {
        format: FormatId::Iso,
        entries,
        duplicate_names: false,
    })
}

fn extract_dir<T: ISO9660Reader>(
    dir: &ISODirectory<T>,
    prefix: &str,
    root: &safety::SafeRoot,
    options: &ExtractOptions,
    ctl: &JobCtl,
    archive_bytes: u64,
    report: &mut ExtractReport,
) -> Result<()> {
    for entry in dir.contents() {
        ctl.check()?;
        let entry = entry.map_err(map_error)?;
        match entry {
            DirectoryEntry::Directory(d) => {
                if d.identifier == "." || d.identifier == ".." {
                    continue;
                }
                let path = join(prefix, &clean_name(&d.identifier));
                if !options.flatten {
                    match safety::validate(&path) {
                        Ok(safe) => {
                            root.create_dir_all(&safe.parts)?;
                        }
                        Err(_) => {
                            report.unsafe_entries.push(path.clone());
                        }
                    }
                }
                report.dirs += 1;
                extract_dir(&d, &path, root, options, ctl, archive_bytes, report)?;
            }
            DirectoryEntry::File(f) => {
                let path = join(prefix, &clean_name(&f.identifier));
                if !options.selection.includes(&path) {
                    continue;
                }
                let safe = match safety::validate(&path) {
                    Ok(p) => p,
                    Err(_) => {
                        report.unsafe_entries.push(path);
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
                let mut reader = f.read();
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
        }
    }
    Ok(())
}

/// Extracts an ISO image.
pub(super) fn extract(
    path: &Path,
    dest: &Path,
    options: &ExtractOptions,
    ctl: &JobCtl,
) -> Result<ExtractReport> {
    let info = list(path)?;
    let declared: u64 = info.entries.iter().map(|e| e.size).sum();
    options
        .limits
        .check_declared(info.entries.len(), declared)?;
    let root = safety::SafeRoot::new(dest)?;
    let fs = open(path)?;
    let mut report = ExtractReport::default();
    extract_dir(
        &fs.root,
        "",
        &root,
        options,
        ctl,
        archive_size(path),
        &mut report,
    )?;
    Ok(report)
}

fn test_dir<T: ISO9660Reader>(
    dir: &ISODirectory<T>,
    limits: &Limits,
    ctl: &JobCtl,
    archive_bytes: u64,
    files: &mut u64,
    bytes: &mut u64,
) -> Result<()> {
    for entry in dir.contents() {
        ctl.check()?;
        let entry = entry.map_err(map_error)?;
        match entry {
            DirectoryEntry::Directory(d) => {
                if d.identifier == "." || d.identifier == ".." {
                    continue;
                }
                test_dir(&d, limits, ctl, archive_bytes, files, bytes)?;
            }
            DirectoryEntry::File(f) => {
                let mut reader = f.read();
                let mut sink = std::io::sink();
                let mut written = 0u64;
                pump(
                    &mut reader,
                    &mut sink,
                    ctl,
                    limits,
                    archive_bytes,
                    &mut written,
                )?;
                *bytes += written;
                *files += 1;
                ctl.add_file();
            }
        }
    }
    Ok(())
}

/// Reads every file in an ISO image.
pub(super) fn test(path: &Path, limits: Limits, ctl: &JobCtl) -> Result<TestReport> {
    let info = list(path)?;
    let declared: u64 = info.entries.iter().map(|e| e.size).sum();
    limits.check_declared(info.entries.len(), declared)?;
    let fs = open(path)?;
    let mut files = 0u64;
    let mut bytes = 0u64;
    test_dir(
        &fs.root,
        &limits,
        ctl,
        archive_size(path),
        &mut files,
        &mut bytes,
    )?;
    Ok(TestReport {
        files,
        bytes,
        bad: Vec::new(),
    })
}
