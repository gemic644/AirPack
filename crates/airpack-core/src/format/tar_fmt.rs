//! tar, tar.gz and tar.bz2: listing, extraction, testing and creation.

use std::fs::File;
use std::io::{Read, Write};
use std::path::Path;
use std::time::{Duration, SystemTime};

use super::{
    CreateOptions, Entry, ExtractOptions, ExtractReport, FormatId, JobCtl, Limits, OpenOptions,
    Source, TestReport, archive_size, pump,
};
use crate::atomic;
use crate::error::{Error, Result};
use crate::model::{ArchiveInfo, EntryKind};
use crate::safety::{self, Written};

/// Opens the decompressor for a tar variant.
pub(super) fn reader(path: &Path, format: FormatId) -> Result<Box<dyn Read>> {
    let file = File::open(path).map_err(|e| Error::io(path, e))?;
    Ok(match format {
        FormatId::Tar => Box::new(file),
        FormatId::TarGz => Box::new(flate2::read::GzDecoder::new(file)),
        FormatId::TarBz2 => Box::new(bzip2::read::BzDecoder::new(file)),
        FormatId::TarXz => Box::new(liblzma::read::XzDecoder::new(file)),
        FormatId::TarZstd => {
            Box::new(zstd::stream::read::Decoder::new(file).map_err(|e| Error::io(path, e))?)
        }
        other => {
            return Err(Error::NotSupported(format!(
                "{} is not a tar format",
                other.name()
            )));
        }
    })
}

fn path_string(path: &Path) -> String {
    let s = path.to_string_lossy().replace('\\', "/");
    s.trim_start_matches("./").to_string()
}

/// Lists entries from an open tar stream.
pub(super) fn list_reader<R: Read>(reader: R) -> Result<ArchiveInfo> {
    let mut archive = tar::Archive::new(reader);
    let mut entries = Vec::new();
    let mut it = archive.entries().map_err(|e| Error::io("<archive>", e))?;
    loop {
        let entry = match it.next() {
            None => break,
            Some(Err(e)) => return Err(Error::Corrupt(format!("tar: {e}"))),
            Some(Ok(e)) => e,
        };
        let header = entry.header();
        let kind = if header.entry_type().is_dir() {
            EntryKind::Directory
        } else if header.entry_type().is_file() || header.entry_type().is_contiguous() {
            EntryKind::File
        } else {
            // Symlinks, hard links and devices are not extracted.
            continue;
        };
        let name = path_string(
            &entry
                .path()
                .map_err(|e| Error::Corrupt(format!("tar: {e}")))?,
        );
        let mtime = unix_time(header.mtime().unwrap_or(0));
        entries.push(Entry {
            path: name,
            kind,
            size: header.size().unwrap_or(0),
            packed: 0,
            crc: None,
            encrypted: false,
            method: None,
            mtime,
        });
    }
    let format = FormatId::Tar;
    Ok(ArchiveInfo {
        format,
        entries,
        duplicate_names: false,
    })
}

fn unix_time(secs: u64) -> Option<SystemTime> {
    SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(secs))
}

/// Lists a tar-family archive.
pub(super) fn list(path: &Path, format: FormatId) -> Result<ArchiveInfo> {
    let mut info = list_reader(reader(path, format)?)?;
    info.format = format;
    Ok(info)
}

/// Extracts a tar-family archive.
pub(super) fn extract(
    path: &Path,
    format: FormatId,
    dest: &Path,
    options: &ExtractOptions,
    ctl: &JobCtl,
) -> Result<ExtractReport> {
    let reader = reader(path, format)?;
    extract_reader(reader, dest, options, ctl, archive_size(path))
}

/// Extracts from an open tar stream.
pub(super) fn extract_reader<R: Read>(
    reader: R,
    dest: &Path,
    options: &ExtractOptions,
    ctl: &JobCtl,
    archive_bytes: u64,
) -> Result<ExtractReport> {
    let root = safety::SafeRoot::new(dest)?;
    let mut archive = tar::Archive::new(reader);
    let mut report = ExtractReport::default();
    let mut it = archive.entries().map_err(|e| Error::io("<archive>", e))?;
    loop {
        ctl.check()?;
        let mut entry = match it.next() {
            None => break,
            Some(Err(e)) => return Err(Error::Corrupt(format!("tar: {e}"))),
            Some(Ok(e)) => e,
        };
        let header = entry.header();
        let is_dir = header.entry_type().is_dir();
        if !header.entry_type().is_dir()
            && !header.entry_type().is_file()
            && !header.entry_type().is_contiguous()
        {
            continue;
        }
        let name = path_string(
            &entry
                .path()
                .map_err(|e| Error::Corrupt(format!("tar: {e}")))?,
        );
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
        if is_dir {
            if !options.flatten {
                root.create_dir_all(&safe.parts)?;
            }
            report.dirs += 1;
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
        pump(
            &mut entry,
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

/// Reads a tar-family archive from beginning to end.
pub(super) fn test(
    path: &Path,
    format: FormatId,
    limits: Limits,
    ctl: &JobCtl,
) -> Result<TestReport> {
    test_reader(reader(path, format)?, limits, ctl, archive_size(path))
}

/// Reads an open tar stream from beginning to end.
///
/// tar has no per-entry checksums, so testing means reading every entry and enforcing the
/// limits; a truncated or malformed stream fails one of the two.
pub(super) fn test_reader<R: Read>(
    reader: R,
    limits: Limits,
    ctl: &JobCtl,
    archive_bytes: u64,
) -> Result<TestReport> {
    let mut archive = tar::Archive::new(reader);
    let mut report = TestReport::default();
    let mut it = archive.entries().map_err(|e| Error::io("<archive>", e))?;
    let mut buf = vec![0u8; 64 * 1024];
    let mut declared = 0u64;
    let mut written = 0u64;
    let mut count = 0u64;
    loop {
        ctl.check()?;
        let mut entry = match it.next() {
            None => break,
            Some(Err(e)) => return Err(Error::Corrupt(format!("tar: {e}"))),
            Some(Ok(e)) => e,
        };
        count += 1;
        if count > limits.max_entries {
            return Err(Error::LimitExceeded(format!(
                "{count} entries, limit {}",
                limits.max_entries
            )));
        }
        if !entry.header().entry_type().is_file() && !entry.header().entry_type().is_dir() {
            continue;
        }
        let size = entry.header().size().unwrap_or(0);
        if entry.header().entry_type().is_dir() {
            continue;
        }
        declared = declared.saturating_add(size);
        if declared > limits.max_total_size {
            return Err(Error::LimitExceeded(format!("declared {declared} bytes")));
        }
        loop {
            ctl.check()?;
            let n = entry
                .read(&mut buf)
                .map_err(|e| Error::Corrupt(format!("tar: {e}")))?;
            if n == 0 {
                break;
            }
            written = written.saturating_add(n as u64);
            limits.check_written(written, archive_bytes)?;
            ctl.add_bytes(n as u64);
        }
        report.files += 1;
        ctl.add_file();
    }
    report.bytes = written;
    Ok(report)
}

/// Creates a tar, tar.gz or tar.bz2 archive.
pub(super) fn create(
    dest: &Path,
    format: FormatId,
    sources: &[Source],
    options: &CreateOptions,
    ctl: &JobCtl,
) -> Result<()> {
    let result = create_inner(dest, format, sources, options, ctl);
    if result.is_err() {
        let _ = std::fs::remove_file(dest);
    }
    result
}

/// The output of a tar builder: a plain file or one of the two compressors.
enum Out {
    Plain(File),
    Gz(flate2::write::GzEncoder<File>),
    Bz(bzip2::write::BzEncoder<File>),
    Xz(liblzma::write::XzEncoder<File>),
    Zstd(zstd::stream::write::Encoder<'static, File>),
}

impl Write for Out {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self {
            Out::Plain(f) => f.write(buf),
            Out::Gz(e) => e.write(buf),
            Out::Bz(e) => e.write(buf),
            Out::Xz(e) => e.write(buf),
            Out::Zstd(e) => e.write(buf),
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Out::Plain(f) => f.flush(),
            Out::Gz(e) => e.flush(),
            Out::Bz(e) => e.flush(),
            Out::Xz(e) => e.flush(),
            Out::Zstd(e) => e.flush(),
        }
    }
}

impl Out {
    fn finish(self) -> std::io::Result<()> {
        match self {
            Out::Plain(mut f) => f.flush(),
            Out::Gz(e) => e.finish().map(|_| ()),
            Out::Bz(e) => e.finish().map(|_| ()),
            Out::Xz(e) => e.finish().map(|_| ()),
            Out::Zstd(e) => e.finish().map(|_| ()),
        }
    }
}

/// Opens the output writer for a tar variant.
fn open_out(file: File, format: FormatId, level: u8) -> Result<Out> {
    let level = level.min(9);
    Ok(match format {
        FormatId::Tar => Out::Plain(file),
        FormatId::TarGz => Out::Gz(flate2::write::GzEncoder::new(
            file,
            flate2::Compression::new(u32::from(level)),
        )),
        FormatId::TarBz2 => Out::Bz(bzip2::write::BzEncoder::new(
            file,
            bzip2::Compression::new(u32::from(level)),
        )),
        FormatId::TarXz => Out::Xz(liblzma::write::XzEncoder::new(file, u32::from(level))),
        FormatId::TarZstd => Out::Zstd(
            zstd::stream::write::Encoder::new(file, i32::from(level))
                .map_err(|e| Error::io(Path::new("<output>"), e))?,
        ),
        other => return Err(Error::NotSupported(other.name().to_string())),
    })
}

/// Appends one source to an open tar builder.
fn append_source(
    builder: &mut tar::Builder<Out>,
    src: &Source,
    dest: &Path,
    ctl: &JobCtl,
) -> Result<()> {
    let mut header = tar::Header::new_gnu();
    if src.kind == EntryKind::Directory {
        header.set_entry_type(tar::EntryType::Directory);
        header.set_size(0);
        header.set_mode(0o755);
        builder
            .append_data(&mut header, &src.name, std::io::empty())
            .map_err(|e| Error::io(dest, e))?;
        return Ok(());
    }
    let mut input = File::open(&src.path).map_err(|e| Error::io(&src.path, e))?;
    let size = input
        .metadata()
        .map(|m| m.len())
        .map_err(|e| Error::io(&src.path, e))?;
    header.set_entry_type(tar::EntryType::Regular);
    header.set_size(size);
    header.set_mode(0o644);
    let mut wrapped = crate::job::CountingReader::new(&mut input, ctl.clone(), 64 * 1024);
    builder
        .append_data(&mut header, &src.name, &mut wrapped)
        .map_err(|e| Error::io(dest, e))?;
    ctl.add_file();
    Ok(())
}

fn create_inner(
    dest: &Path,
    format: FormatId,
    sources: &[Source],
    options: &CreateOptions,
    ctl: &JobCtl,
) -> Result<()> {
    let file = File::create(dest).map_err(|e| Error::io(dest, e))?;
    let out = open_out(file, format, options.level.unwrap_or(6))?;
    let mut builder = tar::Builder::new(out);
    for src in sources {
        ctl.check()?;
        append_source(&mut builder, src, dest, ctl)?;
    }
    let out = builder.into_inner().map_err(|e| Error::io(dest, e))?;
    out.finish().map_err(|e| Error::io(dest, e))?;
    Ok(())
}

/// Updates a tar, tar.gz or tar.bz2 archive by rewriting it.
pub(super) fn update(
    dest: &Path,
    format: FormatId,
    changes: &[super::update::Change],
    options: &super::update::UpdateOptions,
    ctl: &JobCtl,
) -> Result<super::update::UpdateReport> {
    use super::update as upd;
    let listing = super::list(dest, &OpenOptions::default())?;
    let plan = upd::plan_for(&listing.entries, changes)?;
    let tmp = atomic::temp_sibling(dest)?;
    let result = (|| -> Result<super::update::UpdateReport> {
        let file = File::create(&tmp).map_err(|e| Error::io(&tmp, e))?;
        let out = open_out(file, format, options.level.unwrap_or(6))?;
        let mut builder = tar::Builder::new(out);
        {
            // Scoped so the source archive is closed before the destination is replaced:
            // Windows will not rename over a file that is still open.
            let reader = reader(dest, format)?;
            let mut archive = tar::Archive::new(reader);
            let it = archive.entries().map_err(|e| Error::io(dest, e))?;
            for entry in it {
                ctl.check()?;
                let mut entry = entry.map_err(|e| Error::Corrupt(format!("tar: {e}")))?;
                let name = path_string(
                    &entry
                        .path()
                        .map_err(|e| Error::Corrupt(format!("tar: {e}")))?,
                );
                if plan.remove.contains(&name) || plan.replace.contains(&name) {
                    continue;
                }
                let new_name = plan.rename.get(&name).cloned().unwrap_or(name);
                let mut header = entry.header().clone();
                builder
                    .append_data(&mut header, &new_name, &mut entry)
                    .map_err(|e| Error::io(&tmp, e))?;
            }
        }
        for src in &plan.adds {
            ctl.check()?;
            append_source(&mut builder, src, &tmp, ctl)?;
        }
        let out = builder.into_inner().map_err(|e| Error::io(&tmp, e))?;
        out.finish().map_err(|e| Error::io(&tmp, e))?;
        upd::verify_for(&tmp, &plan.expected, None)?;
        upd::finish_for(&tmp, dest)?;
        Ok(upd::counts_for(&plan))
    })();
    if result.is_err() {
        atomic::cleanup(&tmp);
    }
    result
}
