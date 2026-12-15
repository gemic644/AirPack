//! ZIP: listing, extraction, testing and creation.

use std::fs::File;
use std::io::{Read, Seek, Write};
use std::path::Path;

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

fn map_zip_error(e: zip::result::ZipError) -> Error {
    match e {
        zip::result::ZipError::InvalidPassword => Error::WrongPasswordOrCorrupt,
        zip::result::ZipError::UnsupportedArchive(m) => Error::NotSupported(m.to_string()),
        other => Error::Zip(other),
    }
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
        entries.push(Entry {
            path: name,
            kind,
            size: f.size(),
            packed: f.compressed_size(),
            crc: Some(f.crc32()),
            encrypted: f.encrypted(),
            method: Some(format!("{:?}", f.compression())),
            mtime: None,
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
            options.password.as_deref(),
            ctl,
        )?;
    }
    zip.finish().map_err(map_zip_error)?;
    Ok(())
}

/// Writes one source into an open zip writer.
pub(super) fn write_source<W: Write + Seek>(
    zip: &mut ZipWriter<W>,
    src: &Source,
    level: Option<u8>,
    password: Option<&str>,
    ctl: &JobCtl,
) -> Result<()> {
    let level = level.unwrap_or(5).min(9);
    if src.kind == EntryKind::Directory {
        let name = format!("{}/", src.name.trim_end_matches('/'));
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        zip.add_directory(name, opts).map_err(map_zip_error)?;
        return Ok(());
    }
    let method = if level == 0 {
        CompressionMethod::Stored
    } else {
        CompressionMethod::Deflated
    };
    let mut opts = SimpleFileOptions::default()
        .compression_method(method)
        .unix_permissions(0o644);
    if level > 0 {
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
