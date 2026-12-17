//! RAR: read-only listing, extraction and testing through `rar-reader`.
//!
//! RAR cannot be created; its compression algorithm is proprietary. Encrypted RAR archives are
//! not decrypted.

use std::fs::File;
use std::io::{self, Write};
use std::path::Path;

use rar_reader::{Archive, EntryKind as RarKind};

use super::{
    Entry, ExtractOptions, ExtractReport, FormatId, JobCtl, Limits, OpenOptions, TestReport,
    archive_size,
};
use crate::error::{Error, Result};
use crate::model::{ArchiveInfo, EntryKind};
use crate::safety::{self, Written};
use crate::time;

fn map_error(e: rar_reader::Error) -> Error {
    use rar_reader::{Error as R, Unsupported};
    match e {
        R::Unsupported(Unsupported::EncryptedData | Unsupported::EncryptedHeaders) => {
            Error::NotSupported("encrypted RAR archives are not supported".into())
        }
        R::Unsupported(u) => Error::NotSupported(format!("RAR: {u:?}")),
        R::Limit(k) => Error::LimitExceeded(format!("RAR limit: {k:?}")),
        R::Io(e) => Error::io("<archive>", e),
        R::Output(e) => Error::io("<destination>", e),
        R::ChecksumMismatch => Error::Corrupt("RAR checksum mismatch".into()),
        R::Corrupt(s) => Error::Corrupt(format!("RAR: {s}")),
        R::Truncated => Error::Corrupt("truncated RAR archive".into()),
        R::NotRar => Error::UnsupportedFormat,
        R::MissingVolume(n) => Error::NotSupported(format!("RAR volume {n} is missing")),
        R::WrongVolume { .. } | R::NotFirstVolume => {
            Error::NotSupported("start from the first volume of the RAR set".into())
        }
        R::NotAFile => Error::NotSupported("entry has no data".into()),
        R::NoSuchEntry(_) => Error::Corrupt("RAR entry index out of range".into()),
        other => Error::Corrupt(format!("RAR: {other:?}")),
    }
}

fn open(path: &Path) -> Result<Archive<std::io::BufReader<File>>> {
    let limits = rar_reader::Limits::default();
    Archive::open_path(path, limits).map_err(map_error)
}

fn method_text(m: rar_reader::Method) -> String {
    match m {
        rar_reader::Method::Store => "Store".into(),
        rar_reader::Method::Fastest => "RAR:1".into(),
        rar_reader::Method::Fast => "RAR:2".into(),
        rar_reader::Method::Normal => "RAR:3".into(),
        rar_reader::Method::Good => "RAR:4".into(),
        rar_reader::Method::Best => "RAR:5".into(),
        rar_reader::Method::Unknown(n) => format!("RAR:{n}"),
        _ => "RAR".into(),
    }
}

/// Lists a RAR archive.
pub(super) fn list(path: &Path, _options: &OpenOptions) -> Result<ArchiveInfo> {
    let archive = open(path)?;
    let mut entries = Vec::with_capacity(archive.entries().len());
    for e in archive.entries() {
        let is_dir = matches!(e.kind, RarKind::Directory);
        let (mtime, mtime_zone_known) = match e.modified {
            Some(dt) => {
                let t = time::from_unix_parts(dt.unix_seconds(), dt.nanosecond);
                (t, t.is_some() && dt.utc)
            }
            None => (None, false),
        };
        entries.push(Entry {
            path: e.name.clone(),
            kind: if is_dir {
                EntryKind::Directory
            } else {
                EntryKind::File
            },
            size: e.size,
            packed: e.packed_size,
            crc: None,
            encrypted: e.encrypted,
            method: Some(method_text(e.method)),
            mtime,
            mtime_zone_known,
        });
    }
    Ok(ArchiveInfo {
        format: FormatId::Rar,
        entries,
        duplicate_names: false,
    })
}

/// Writes an entry while checking cancellation and the output limits.
struct LimitedWriter<'a, W: Write> {
    inner: W,
    ctl: &'a JobCtl,
    limits: &'a Limits,
    archive_bytes: u64,
    written: u64,
    failure: Option<Error>,
}

impl<'a, W: Write> LimitedWriter<'a, W> {
    fn new(inner: W, ctl: &'a JobCtl, limits: &'a Limits, archive_bytes: u64) -> Self {
        Self {
            inner,
            ctl,
            limits,
            archive_bytes,
            written: 0,
            failure: None,
        }
    }
}

impl<W: Write> Write for LimitedWriter<'_, W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.ctl.is_cancelled() {
            self.failure = Some(Error::Cancelled);
            return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
        }
        self.written = self.written.saturating_add(buf.len() as u64);
        if let Err(e) = self.limits.check_written(self.written, self.archive_bytes) {
            self.failure = Some(e);
            return Err(io::Error::other("limit exceeded"));
        }
        self.ctl.add_bytes(buf.len() as u64);
        self.inner.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

/// Extracts a RAR archive.
pub(super) fn extract(
    path: &Path,
    dest: &Path,
    options: &ExtractOptions,
    ctl: &JobCtl,
) -> Result<ExtractReport> {
    let mut archive = open(path)?;
    let entries = archive.entries().to_vec();
    let declared: u64 = entries.iter().map(|e| e.size).sum();
    options.limits.check_declared(entries.len(), declared)?;
    let root = safety::SafeRoot::new(dest)?;
    let archive_bytes = archive_size(path);
    let mut report = ExtractReport::default();

    for (index, e) in entries.iter().enumerate() {
        ctl.check()?;
        if !options.selection.includes(&e.name) {
            continue;
        }
        if e.encrypted {
            return Err(Error::NotSupported(
                "encrypted RAR archives are not supported".into(),
            ));
        }
        let safe = match safety::validate(&e.name) {
            Ok(p) => p,
            Err(_) => {
                report.unsafe_entries.push(e.name.clone());
                continue;
            }
        };
        if matches!(e.kind, RarKind::Directory) {
            if !options.flatten {
                root.create_dir_all(&safe.parts)?;
            }
            report.dirs += 1;
            continue;
        }
        if !matches!(e.kind, RarKind::File) {
            // Links are listed but never created.
            report.skipped += 1;
            continue;
        }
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
        let mut writer = LimitedWriter::new(&mut out, ctl, &options.limits, archive_bytes);
        let result = archive.extract(index, &mut writer);
        if let Some(e) = writer.failure.take() {
            return Err(e);
        }
        result.map_err(map_error)?;
        report.bytes += writer.written;
        report.files += 1;
        ctl.add_file();
    }
    Ok(report)
}

/// Reads every entry and verifies its checksum.
pub(super) fn test(
    path: &Path,
    _options: &OpenOptions,
    limits: Limits,
    ctl: &JobCtl,
) -> Result<TestReport> {
    let mut archive = open(path)?;
    let entries = archive.entries().to_vec();
    let declared: u64 = entries.iter().map(|e| e.size).sum();
    limits.check_declared(entries.len(), declared)?;
    let archive_bytes = archive_size(path);
    let mut report = TestReport::default();
    for (index, e) in entries.iter().enumerate() {
        ctl.check()?;
        if e.encrypted {
            return Err(Error::NotSupported(
                "encrypted RAR archives are not supported".into(),
            ));
        }
        if !matches!(e.kind, RarKind::File) {
            continue;
        }
        let mut writer = LimitedWriter::new(io::sink(), ctl, &limits, archive_bytes);
        let result = archive.extract(index, &mut writer);
        if let Some(err) = writer.failure.take() {
            return Err(err);
        }
        result.map_err(map_error)?;
        report.bytes += writer.written;
        report.files += 1;
        ctl.add_file();
    }
    Ok(report)
}
