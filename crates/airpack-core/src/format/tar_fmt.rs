//! tar, tar.gz and tar.bz2: listing, extraction, testing and creation.

use std::fs::File;
use std::io::{Read, Write};
use std::path::Path;
use std::time::SystemTime;

use super::{
    CreateOptions, Entry, ExtractOptions, ExtractReport, FormatId, JobCtl, Limits, OpenOptions,
    Source, TestReport, archive_size, pump,
};
use crate::atomic;
use crate::error::{Error, Result};
use crate::model::{ArchiveInfo, EntryKind};
use crate::safety::{self, Written};
use crate::time;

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

/// Whether a normalized tar name denotes the archive root itself.
fn is_root_name(name: &str) -> bool {
    name.is_empty() || name == "."
}

/// The mtime in a tar header, including GNU base-256 negative values.
fn header_mtime(header: &tar::Header) -> Option<i64> {
    let raw = header.as_bytes().get(136..148)?;
    if raw.first().is_some_and(|b| b & 0x80 != 0) {
        // GNU base-256: the top bit of the first byte is the flag and the remaining bits
        // are a big-endian two's complement integer.
        let mut value = i128::from(raw.first().copied()? & 0x7F);
        for byte in raw.iter().skip(1) {
            value = (value << 8) | i128::from(*byte);
        }
        if raw.first().is_some_and(|b| b & 0x40 != 0) {
            value -= 1i128 << (7 + 8 * (raw.len().saturating_sub(1)));
        }
        i64::try_from(value).ok()
    } else {
        let end = raw.iter().position(|b| *b == 0).unwrap_or(raw.len());
        let text = std::str::from_utf8(raw.get(..end)?).ok()?.trim();
        if text.is_empty() {
            return None;
        }
        i64::try_from(u64::from_str_radix(text, 8).ok()?).ok()
    }
}

fn unix_time(secs: i64) -> Option<SystemTime> {
    time::from_unix_parts(secs, 0)
}

/// Parses a PAX `mtime` value, which may be fractional and negative.
fn parse_pax_time(value: &[u8]) -> Option<SystemTime> {
    let text = std::str::from_utf8(value).ok()?;
    let (negative, text) = match text.as_bytes().first()? {
        b'-' => (true, text.get(1..)?),
        b'+' => (false, text.get(1..)?),
        _ => (false, text),
    };
    if text.is_empty() {
        return None;
    }
    let (whole_text, frac_text) = match text.split_once('.') {
        Some((whole, frac)) => (whole, Some(frac)),
        None => (text, None),
    };
    if whole_text.is_empty() && frac_text.is_none_or(str::is_empty) {
        return None;
    }
    if whole_text.is_empty() && negative {
        return None;
    }
    let whole: i64 = if whole_text.is_empty() {
        0
    } else {
        whole_text.parse::<i64>().ok().filter(|v| *v >= 0)?
    };
    let mut nanos = 0u32;
    if let Some(frac) = frac_text {
        if frac.is_empty() || !frac.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let digits = frac.as_bytes().get(..frac.len().min(9))?;
        let mut value = 0u32;
        for digit in digits {
            value = value
                .checked_mul(10)?
                .checked_add(u32::from(digit - b'0'))?;
        }
        let scale = 10u32.pow(9 - digits.len() as u32);
        nanos = value.checked_mul(scale)?;
    }
    if negative {
        if nanos == 0 {
            time::from_unix_parts(whole.checked_neg()?, 0)
        } else {
            let secs = whole.checked_neg()?.checked_sub(1)?;
            time::from_unix_parts(secs, 1_000_000_000 - nanos)
        }
    } else {
        time::from_unix_parts(whole, nanos)
    }
}

/// Reads a tar entry's PAX mtime, if it has one.
fn pax_mtime<R: Read>(entry: &mut tar::Entry<'_, R>) -> Result<Option<SystemTime>> {
    let Some(extensions) = entry
        .pax_extensions()
        .map_err(|e| Error::Corrupt(format!("tar: {e}")))?
    else {
        return Ok(None);
    };
    let mut mtime = None;
    for extension in extensions {
        let extension = extension.map_err(|e| Error::Corrupt(format!("tar: {e}")))?;
        if extension.key_bytes() == b"mtime" {
            let parsed = parse_pax_time(extension.value_bytes())
                .ok_or_else(|| Error::Corrupt("tar: invalid pax mtime".into()))?;
            mtime = Some(parsed);
        }
    }
    Ok(mtime)
}

/// Copies a tar entry's PAX records so they can be written again.
fn collect_pax<R: Read>(entry: &mut tar::Entry<'_, R>) -> Result<Vec<(String, Vec<u8>)>> {
    let Some(extensions) = entry
        .pax_extensions()
        .map_err(|e| Error::Corrupt(format!("tar: {e}")))?
    else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    for extension in extensions {
        let extension = extension.map_err(|e| Error::Corrupt(format!("tar: {e}")))?;
        let key = std::str::from_utf8(extension.key_bytes())
            .map_err(|_| Error::Corrupt("tar: non-UTF-8 pax key".into()))?
            .to_string();
        out.push((key, extension.value_bytes().to_vec()));
    }
    Ok(out)
}

/// Lists entries from an open tar stream.
pub(super) fn list_reader<R: Read>(reader: R) -> Result<ArchiveInfo> {
    let mut archive = tar::Archive::new(reader);
    let mut entries = Vec::new();
    let mut it = archive.entries().map_err(|e| Error::io("<archive>", e))?;
    loop {
        let mut entry = match it.next() {
            None => break,
            Some(Err(e)) => return Err(Error::Corrupt(format!("tar: {e}"))),
            Some(Ok(e)) => e,
        };
        let pax_mtime = pax_mtime(&mut entry)?;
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
        if is_root_name(&name) {
            continue;
        }
        let mtime = pax_mtime.or_else(|| header_mtime(header).and_then(unix_time));
        entries.push(Entry {
            path: name,
            kind,
            size: entry.size(),
            packed: 0,
            crc: None,
            encrypted: false,
            method: None,
            mtime,
            mtime_zone_known: mtime.is_some(),
        });
    }
    let format = FormatId::Tar;
    Ok(ArchiveInfo {
        format,
        entries,
        duplicate_names: false,
    })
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
        if is_root_name(&name) {
            continue;
        }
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
        let size = entry.size();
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

/// Writes an mtime into a tar header, using GNU base-256 for negative times.
fn set_header_mtime(header: &mut tar::Header, secs: i64) {
    if secs >= 0 {
        if let Ok(secs) = u64::try_from(secs) {
            header.set_mtime(secs);
        }
        return;
    }
    let bytes = header.as_mut_bytes();
    let Some(field) = bytes.get_mut(136..148) else {
        return;
    };
    let mut value = i128::from(secs);
    for slot in field.iter_mut().rev() {
        *slot = (value & 0xFF) as u8;
        value >>= 8;
    }
    if let Some(first) = field.first_mut() {
        *first |= 0x80;
    }
}

/// Copies a source's modification time (whole seconds since the epoch) into a tar header.
fn set_source_mtime(header: &mut tar::Header, meta: &std::fs::Metadata) {
    if let Some(secs) = meta.modified().ok().and_then(time::unix_seconds) {
        set_header_mtime(header, secs);
    }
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
        if let Ok(meta) = std::fs::metadata(&src.path) {
            set_source_mtime(&mut header, &meta);
        }
        builder
            .append_data(&mut header, &src.name, std::io::empty())
            .map_err(|e| Error::io(dest, e))?;
        return Ok(());
    }
    let mut input = File::open(&src.path).map_err(|e| Error::io(&src.path, e))?;
    let meta = input.metadata().map_err(|e| Error::io(&src.path, e))?;
    let size = meta.len();
    header.set_entry_type(tar::EntryType::Regular);
    header.set_size(size);
    header.set_mode(0o644);
    set_source_mtime(&mut header, &meta);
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
                let mut pax = collect_pax(&mut entry)?;
                let stored = path_string(
                    &entry
                        .path()
                        .map_err(|e| Error::Corrupt(format!("tar: {e}")))?,
                );
                if is_root_name(&stored) {
                    continue;
                }
                // The plan names directories without the slash tar stores them with.
                let name = stored.trim_end_matches('/');
                if plan.remove.contains(name) || plan.replace.contains(name) {
                    continue;
                }
                let renamed = plan.rename.get(name).cloned();
                let new_name = match &renamed {
                    Some(to) if stored.ends_with('/') && !to.ends_with('/') => format!("{to}/"),
                    Some(to) => to.clone(),
                    None => stored.clone(),
                };
                if renamed.is_some() {
                    for (key, value) in &mut pax {
                        if key == "path" {
                            *value = new_name.as_bytes().to_vec();
                        }
                    }
                }
                if !pax.is_empty() {
                    builder
                        .append_pax_extensions(
                            pax.iter()
                                .map(|(key, value)| (key.as_str(), value.as_slice())),
                        )
                        .map_err(|e| Error::io(&tmp, e))?;
                }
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
        upd::verify_tar(&tmp, dest, format, &plan.expected)?;
        upd::finish_for(&tmp, dest)?;
        Ok(upd::counts_for(&plan))
    })();
    if result.is_err() {
        atomic::cleanup(&tmp);
    }
    result
}
