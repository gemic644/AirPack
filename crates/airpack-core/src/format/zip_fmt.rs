//! ZIP: listing, extraction, testing and creation.

use std::fs::{self, File};
use std::io::{Read, Seek, Write};
use std::path::Path;
use std::time::SystemTime;

use zip::read::ZipReadOptions;
use zip::write::SimpleFileOptions;
use zip::{AesMode, CompressionMethod, ZipArchive, ZipWriter};

use super::{
    CreateOptions, Entry, ExtractOptions, ExtractReport, FormatId, JobCtl, Limits, OpenOptions,
    Source, TestReport, archive_size, pump,
};
use crate::error::{Error, Result};
use crate::model::{ArchiveInfo, EntryKind};
use crate::safety::{self, Written};
use crate::time::{self, Civil};

fn map_zip_error(e: zip::result::ZipError) -> Error {
    match e {
        zip::result::ZipError::InvalidPassword => Error::WrongPasswordOrCorrupt,
        zip::result::ZipError::UnsupportedArchive(m)
            if m == zip::result::ZipError::PASSWORD_REQUIRED =>
        {
            Error::PasswordRequired
        }
        zip::result::ZipError::UnsupportedArchive(m) => Error::NotSupported(m.to_string()),
        other => Error::Zip(other),
    }
}

fn dos_datetime(wall: Civil) -> Option<zip::DateTime> {
    let year = u16::try_from(wall.year).ok()?;
    let month = u8::try_from(wall.month).ok()?;
    let day = u8::try_from(wall.day).ok()?;
    let hour = u8::try_from(wall.hour).ok()?;
    let minute = u8::try_from(wall.minute).ok()?;
    let second = u8::try_from(wall.second).ok()?;
    zip::DateTime::from_date_and_time(year, month, day, hour, minute, second).ok()
}

/// The DOS wall clock for an instant, clamped into the range DOS can store.
fn dos_datetime_clamped(secs: i64) -> zip::DateTime {
    let wall = Civil::local(secs);
    if wall.year < 1980 {
        return zip::DateTime::from_date_and_time(1980, 1, 1, 0, 0, 0)
            .unwrap_or(zip::DateTime::DEFAULT);
    }
    if wall.year > 2107 {
        return zip::DateTime::from_date_and_time(2107, 12, 31, 23, 59, 58)
            .unwrap_or(zip::DateTime::DEFAULT);
    }
    dos_datetime(wall).unwrap_or(zip::DateTime::DEFAULT)
}

fn dos_wall_time(dt: zip::DateTime) -> Option<SystemTime> {
    let wall = Civil {
        year: i32::from(dt.year()),
        month: u32::from(dt.month()),
        day: u32::from(dt.day()),
        hour: u32::from(dt.hour()),
        minute: u32::from(dt.minute()),
        second: u32::from(dt.second()),
    };
    time::from_unix_parts(wall.to_unix(), 0)
}

/// A zip entry's time: NTFS time, then extended timestamp, then the DOS wall clock.
fn zip_mtime<R: Read>(f: &zip::read::ZipFile<'_, R>) -> (Option<SystemTime>, bool) {
    let mut ntfs_time = None;
    let mut unix_time = None;
    for field in f.extra_data_fields() {
        match field {
            zip::ExtraField::Ntfs(ntfs) if ntfs_time.is_none() => {
                // Some writers leave the NTFS time zero; that means no time, not 1601.
                if ntfs.mtime() != 0 {
                    ntfs_time = Some(ntfs.mtime());
                }
            }
            zip::ExtraField::ExtendedTimestamp(ts) if unix_time.is_none() => {
                unix_time = ts.mod_time();
            }
            _ => {}
        }
    }
    if let Some(t) = ntfs_time.and_then(time::from_filetime) {
        return (Some(t), true);
    }
    if let Some(t) = unix_time
        .map(|secs| secs as i32)
        .and_then(|secs| time::from_unix_parts(i64::from(secs), 0))
    {
        return (Some(t), true);
    }
    (f.last_modified().and_then(dos_wall_time), false)
}

/// Lists a zip archive.
pub(super) fn list(path: &Path, _options: &OpenOptions) -> Result<ArchiveInfo> {
    let file = File::open(path).map_err(|e| Error::io(path, e))?;
    let mut archive = ZipArchive::new(file)?;
    let duplicate_names = archive.has_duplicate_names();
    let mut entries = Vec::with_capacity(archive.len());
    for i in 0..archive.len() {
        let f = archive.by_index_raw(i)?;
        let name = f
            .name()
            .map_err(|_| Error::Corrupt("non-UTF-8 entry name".into()))?
            .trim_end_matches('/')
            .to_string();
        let kind = if f.is_dir() {
            EntryKind::Directory
        } else {
            EntryKind::File
        };
        let (mtime, mtime_zone_known) = zip_mtime(&f);
        entries.push(Entry {
            path: name,
            kind,
            size: f.size(),
            packed: f.compressed_size(),
            crc: Some(f.crc32()),
            encrypted: f.encrypted(),
            method: Some(format!("{:?}", f.compression())),
            mtime,
            mtime_zone_known,
        });
    }
    Ok(ArchiveInfo {
        format: FormatId::Zip,
        entries,
        duplicate_names,
    })
}

fn open_entry<'a>(
    archive: &'a mut ZipArchive<File>,
    index: usize,
    password: Option<&'a str>,
) -> Result<zip::read::ZipFile<'a, File>> {
    let mut opts = ZipReadOptions::new().enforce_header_consistency(true);
    if let Some(p) = password {
        opts = opts.password(Some(p.as_bytes()));
    }
    archive
        .by_index_with_options(index, opts)
        .map_err(map_zip_error)
}

/// Whether any entry is encrypted.
pub(super) fn has_encrypted(path: &Path) -> Result<bool> {
    let mut archive = ZipArchive::new(File::open(path).map_err(|e| Error::io(path, e))?)?;
    for i in 0..archive.len() {
        if archive.by_index_raw(i)?.encrypted() {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Decrypts the smallest encrypted entry to prove the password is right.
pub(super) fn validate_password(path: &Path, password: &str) -> Result<()> {
    let mut archive = ZipArchive::new(File::open(path).map_err(|e| Error::io(path, e))?)?;
    let mut chosen: Option<(usize, u64)> = None;
    for i in 0..archive.len() {
        let f = archive.by_index_raw(i)?;
        if f.encrypted() && chosen.is_none_or(|(_, size)| f.size() < size) {
            chosen = Some((i, f.size()));
        }
    }
    if let Some((i, _)) = chosen {
        let mut entry = open_entry(&mut archive, i, Some(password))?;
        let mut sink = std::io::sink();
        std::io::copy(&mut entry, &mut sink).map_err(|_| Error::WrongPasswordOrCorrupt)?;
    }
    Ok(())
}

/// Extracts a zip archive.
pub(super) fn extract(
    path: &Path,
    dest: &Path,
    options: &ExtractOptions,
    ctl: &JobCtl,
) -> Result<ExtractReport> {
    let archive_bytes = archive_size(path);
    let file = File::open(path).map_err(|e| Error::io(path, e))?;
    let mut archive = ZipArchive::new(file)?;
    if archive.has_duplicate_names() {
        return Err(Error::DuplicateNames);
    }
    let root = safety::SafeRoot::new(dest)?;
    let mut report = ExtractReport::default();
    let mut total_size = 0u64;
    for i in 0..archive.len() {
        let f = archive.by_index_raw(i)?;
        total_size = total_size.saturating_add(f.size());
    }
    options.limits.check_declared(archive.len(), total_size)?;

    for i in 0..archive.len() {
        ctl.check()?;
        let mut entry = open_entry(&mut archive, i, options.password.as_deref())?;
        let name = entry
            .name()
            .map_err(|_| Error::Corrupt("non-UTF-8 entry name".into()))?
            .to_string();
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
        if entry.is_dir() {
            if !options.flatten {
                root.create_dir_all(&safe.parts)?;
            }
            report.dirs += 1;
            continue;
        }
        if entry.encrypted() && options.password.is_none() {
            return Err(Error::PasswordRequired);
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
        )
        .map_err(|e| match e {
            Error::Io { source, .. } if source.kind() == std::io::ErrorKind::InvalidData => {
                Error::WrongPasswordOrCorrupt
            }
            other => other,
        })?;
        report.files += 1;
        ctl.add_file();
    }
    Ok(report)
}

/// Reads every entry and checks its CRC.
pub(super) fn test(
    path: &Path,
    options: &OpenOptions,
    limits: Limits,
    ctl: &JobCtl,
) -> Result<TestReport> {
    let file = File::open(path).map_err(|e| Error::io(path, e))?;
    let mut archive = ZipArchive::new(file)?;
    if archive.has_duplicate_names() {
        return Err(Error::DuplicateNames);
    }
    let archive_bytes = archive_size(path);
    let mut report = TestReport::default();
    let mut total_declared = 0u64;
    for i in 0..archive.len() {
        let f = archive.by_index_raw(i)?;
        total_declared += f.size();
        if f.encrypted() && options.password.is_none() {
            return Err(Error::PasswordRequired);
        }
    }
    limits.check_declared(archive.len(), total_declared)?;

    for i in 0..archive.len() {
        ctl.check()?;
        let mut entry = open_entry(&mut archive, i, options.password.as_deref())?;
        let name = entry
            .name()
            .map_err(|_| Error::Corrupt("non-UTF-8 entry name".into()))?
            .to_string();
        if entry.is_dir() {
            continue;
        }
        let mut buf = vec![0u8; 64 * 1024];
        let mut written = 0u64;
        let mut crc = crc32fast::Hasher::new();
        loop {
            ctl.check()?;
            let n = entry.read(&mut buf).map_err(|e| Error::io(path, e))?;
            if n == 0 {
                break;
            }
            written += n as u64;
            limits.check_written(written, archive_bytes)?;
            ctl.add_bytes(n as u64);
            crc.update(&buf[..n]);
        }
        // AES entries use AE-2: no CRC is stored, integrity comes from the AES HMAC that the
        // reader verifies. ZipCrypto and plain entries still carry a CRC, which is checked here.
        if !entry.encrypted() && crc.finalize() != entry.crc32() {
            report.bad.push(name);
        } else {
            report.files += 1;
            report.bytes += written;
        }
        ctl.add_file();
    }
    if !report.bad.is_empty() {
        return Err(Error::Corrupt(format!(
            "checksum mismatch in {}",
            report.bad.join(", ")
        )));
    }
    Ok(report)
}

/// Creates a zip archive.
pub(super) fn create(
    dest: &Path,
    sources: &[Source],
    options: &CreateOptions,
    ctl: &JobCtl,
) -> Result<()> {
    let result = create_inner(dest, sources, options, ctl);
    if result.is_err() {
        let _ = std::fs::remove_file(dest);
    }
    result
}

fn create_inner(
    dest: &Path,
    sources: &[Source],
    options: &CreateOptions,
    ctl: &JobCtl,
) -> Result<()> {
    let file = File::create(dest).map_err(|e| Error::io(dest, e))?;
    let mut zip = ZipWriter::new(file).set_auto_large_file();
    for src in sources {
        ctl.check()?;
        write_source(
            &mut zip,
            src,
            options.level,
            options.method,
            options.password.as_deref(),
            ctl,
        )?;
    }
    zip.finish().map_err(map_zip_error)?;
    Ok(())
}

/// Adds the source's modification time to planned zip options.
fn with_source_time<'k, 'n>(
    mut opts: zip::write::FullFileOptions<'k, 'n>,
    src: &Source,
) -> Result<zip::write::FullFileOptions<'k, 'n>> {
    let Ok(modified) = fs::metadata(&src.path).and_then(|m| m.modified()) else {
        return Ok(opts);
    };
    let Some(secs) = time::unix_seconds(modified) else {
        return Ok(opts.last_modified_time(zip::DateTime::DEFAULT));
    };
    // Windows shows the DOS field as the local clock time, so store the local wall clock.
    // Times DOS cannot store are clamped rather than replaced by the current time.
    opts = opts.last_modified_time(dos_datetime_clamped(secs));
    if let Ok(signed) = i32::try_from(secs) {
        // The extended timestamp field is a signed 32-bit Unix time.
        let unix = u32::from_ne_bytes(signed.to_ne_bytes());
        opts = opts
            .with_extended_timestamp(Some(unix), None, None)
            .map_err(map_zip_error)?;
    } else if let Some(ticks) = filetime_from_secs(secs) {
        // Outside signed 32-bit Unix time, keep the true instant in an NTFS extra field.
        opts = opts.with_ntfs_times(ticks, 0, 0).map_err(map_zip_error)?;
    }
    Ok(opts)
}

/// A Windows FILETIME (100 ns intervals since 1601) for whole Unix seconds, when representable.
fn filetime_from_secs(secs: i64) -> Option<u64> {
    const EPOCH_DIFF_SECS: i64 = 11_644_473_600;
    let since_1601 = secs.checked_add(EPOCH_DIFF_SECS)?;
    let secs = u64::try_from(since_1601).ok()?;
    secs.checked_mul(10_000_000)
}

/// Writes one source into an open zip writer.
pub(super) fn write_source<W: Write + Seek>(
    zip: &mut ZipWriter<W>,
    src: &Source,
    level: Option<u8>,
    method: super::Method,
    password: Option<&str>,
    ctl: &JobCtl,
) -> Result<()> {
    let level = level.unwrap_or(5).min(9);
    if src.kind == EntryKind::File && (src.name.ends_with('/') || src.name.ends_with('\\')) {
        return Err(Error::UnsafePath(src.name.clone()));
    }
    if src.kind == EntryKind::Directory {
        let name = format!("{}/", src.name.trim_end_matches('/'));
        let opts = SimpleFileOptions::default()
            .compression_method(CompressionMethod::Stored)
            .into_full_options();
        let opts = with_source_time(opts, src)?;
        zip.add_directory(name, opts).map_err(map_zip_error)?;
        return Ok(());
    }
    let stored = level == 0 || method == super::Method::Store;
    let zip_method = if stored {
        CompressionMethod::Stored
    } else {
        CompressionMethod::Deflated
    };
    let opts = SimpleFileOptions::default()
        .compression_method(zip_method)
        .unix_permissions(0o644);
    let mut opts = with_source_time(opts.into_full_options(), src)?;
    if !stored && level > 0 {
        opts = opts.compression_level(Some(i64::from(level)));
    }
    if let Some(pwd) = password {
        opts = opts.with_aes_encryption(AesMode::Aes256, pwd);
    }
    zip.start_file(src.name.as_str(), opts)
        .map_err(map_zip_error)?;
    let mut input = File::open(&src.path).map_err(|e| Error::io(&src.path, e))?;
    let mut written = 0u64;
    pump(&mut input, zip, ctl, &Limits::default(), 0, &mut written)?;
    ctl.add_file();
    Ok(())
}
