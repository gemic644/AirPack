//! Single-stream formats: gzip and bzip2.
//!
//! A gzip or bzip2 file can hold a tar archive or one plain file. The stream is sniffed
//! after decompression: a valid tar header switches to the tar paths.

use std::fs::File;
use std::io::{Cursor, Read};
use std::path::Path;

use super::compression::Compression;
use super::{
    CreateOptions, Entry, ExtractOptions, ExtractReport, FormatId, JobCtl, Limits, Sniffed, Source,
    TestReport, archive_size, pump,
};
use crate::error::{Error, Result};
use crate::model::{ArchiveInfo, EntryKind};
use crate::safety;
use crate::safety::Written;

fn base_format(format: FormatId) -> FormatId {
    match format {
        FormatId::Gz | FormatId::TarGz | FormatId::CpioGz => FormatId::Gz,
        FormatId::Bz2 | FormatId::TarBz2 | FormatId::CpioBz2 => FormatId::Bz2,
        FormatId::Xz | FormatId::TarXz | FormatId::CpioXz => FormatId::Xz,
        FormatId::Zstd | FormatId::TarZstd | FormatId::CpioZstd => FormatId::Zstd,
        other => other,
    }
}

fn tar_format(base: FormatId) -> FormatId {
    match base {
        FormatId::Gz => FormatId::TarGz,
        FormatId::Bz2 => FormatId::TarBz2,
        FormatId::Xz => FormatId::TarXz,
        FormatId::Zstd => FormatId::TarZstd,
        other => other,
    }
}

fn cpio_format(base: FormatId) -> FormatId {
    match base {
        FormatId::Gz => FormatId::CpioGz,
        FormatId::Bz2 => FormatId::CpioBz2,
        FormatId::Xz => FormatId::CpioXz,
        FormatId::Zstd => FormatId::CpioZstd,
        other => other,
    }
}

fn decoder(path: &Path, format: FormatId) -> Result<Box<dyn Read>> {
    let base = base_format(format);
    let file = File::open(path).map_err(|e| Error::io(path, e))?;
    match Compression::of_format(base) {
        Some(compression) => compression.decoder(file).map_err(|e| Error::io(path, e)),
        None => Err(Error::NotSupported(format!(
            "{} reading is not implemented yet",
            base.name()
        ))),
    }
}

/// The name a single-stream archive gets when extracted: the file name without its suffix.
pub(super) fn single_name(path: &Path) -> String {
    let name = path
        .file_name()
        .map_or("data", |s| s.to_str().unwrap_or("data"))
        .to_string();
    for suffix in [
        ".tar.gz",
        ".tar.bz2",
        ".tar.xz",
        ".tar.zst",
        ".cpio.gz",
        ".cpio.bz2",
        ".cpio.xz",
        ".cpio.zst",
        ".tgz",
        ".tbz2",
        ".tbz",
        ".txz",
        ".tzst",
        ".gz",
        ".bz2",
        ".xz",
        ".zst",
    ] {
        if let Some(stem) = name.strip_suffix(suffix)
            && !stem.is_empty()
        {
            return stem.to_string();
        }
    }
    name
}

/// Lists a compressed stream: a tar, a CPIO archive or one plain file.
pub(super) fn list(path: &Path, format: FormatId) -> Result<ArchiveInfo> {
    let base = base_format(format);
    let (kind, head, rest) = super::sniff(decoder(path, base)?).map_err(|e| Error::io(path, e))?;
    match kind {
        Sniffed::Tar => {
            let mut info = super::tar_fmt::list_reader(Cursor::new(head).chain(rest))?;
            info.format = tar_format(base);
            Ok(info)
        }
        Sniffed::Cpio => {
            let mut info =
                super::cpio_fmt::list_reader(Cursor::new(head).chain(rest), FormatId::Cpio, None)?;
            info.format = cpio_format(base);
            Ok(info)
        }
        Sniffed::Other => Ok(ArchiveInfo {
            format: base,
            entries: vec![Entry {
                path: single_name(path),
                kind: EntryKind::File,
                size: 0,
                packed: 0,
                crc: None,
                encrypted: false,
                method: Some(base.name().to_string()),
                mtime: None,
                mtime_zone_known: false,
            }],
            duplicate_names: false,
        }),
    }
}

/// Extracts a compressed stream.
pub(super) fn extract(
    path: &Path,
    format: FormatId,
    dest: &Path,
    options: &ExtractOptions,
    ctl: &JobCtl,
) -> Result<ExtractReport> {
    let base = base_format(format);
    let (kind, head, rest) = super::sniff(decoder(path, base)?).map_err(|e| Error::io(path, e))?;
    let bytes = archive_size(path);
    match kind {
        Sniffed::Tar => {
            return super::tar_fmt::extract_reader(
                Cursor::new(head).chain(rest),
                dest,
                options,
                ctl,
                bytes,
            );
        }
        Sniffed::Cpio => {
            return super::cpio_fmt::extract_reader(
                Cursor::new(head).chain(rest),
                dest,
                options,
                ctl,
                bytes,
                None,
            );
        }
        Sniffed::Other => {}
    }
    let name = single_name(path);
    if !options.selection.includes(&name) {
        return Ok(ExtractReport::default());
    }
    let root = safety::SafeRoot::new(dest)?;
    let safe = safety::validate(&name)?;
    options.limits.check_declared(1, 0)?;
    let parts = if options.flatten {
        vec![safe.name().to_string()]
    } else {
        safe.parts.clone()
    };
    let (file, written, _) = root.create_file(&parts, options.overwrite)?;
    if written == Written::Skipped {
        return Ok(ExtractReport {
            skipped: 1,
            ..Default::default()
        });
    }
    let mut out = file.expect("a written entry has a file");
    let mut report = ExtractReport::default();
    let mut reader = Cursor::new(head).chain(rest);
    pump(
        &mut reader,
        &mut out,
        ctl,
        &options.limits,
        bytes,
        &mut report.bytes,
    )?;
    report.files = 1;
    ctl.add_file();
    Ok(report)
}

/// Reads a compressed stream from beginning to end.
pub(super) fn test(
    path: &Path,
    format: FormatId,
    limits: Limits,
    ctl: &JobCtl,
) -> Result<TestReport> {
    let base = base_format(format);
    let (kind, head, rest) = super::sniff(decoder(path, base)?).map_err(|e| Error::io(path, e))?;
    let bytes = archive_size(path);
    match kind {
        Sniffed::Tar => {
            return super::tar_fmt::test_reader(Cursor::new(head).chain(rest), limits, ctl, bytes);
        }
        Sniffed::Cpio => {
            return super::cpio_fmt::test_reader(
                Cursor::new(head).chain(rest),
                limits,
                ctl,
                bytes,
                None,
            );
        }
        Sniffed::Other => {}
    }
    let mut reader = Cursor::new(head).chain(rest);
    let mut buf = vec![0u8; 64 * 1024];
    let mut written = 0u64;
    loop {
        ctl.check()?;
        let n = reader
            .read(&mut buf)
            .map_err(|e| Error::Corrupt(format!("{base:?}: {e}")))?;
        if n == 0 {
            break;
        }
        written += n as u64;
        limits.check_written(written, bytes)?;
        ctl.add_bytes(n as u64);
    }
    ctl.add_file();
    Ok(TestReport {
        files: 1,
        bytes: written,
        bad: Vec::new(),
    })
}

/// Creates a gzip or bzip2 file holding the single source.
pub(super) fn create(
    dest: &Path,
    format: FormatId,
    sources: &[Source],
    options: &CreateOptions,
    ctl: &JobCtl,
) -> Result<()> {
    let files: Vec<&Source> = sources
        .iter()
        .filter(|s| s.kind == EntryKind::File)
        .collect();
    if files.len() != 1 || sources.len() != 1 {
        return Err(Error::NotSupported(format!(
            "{} holds exactly one file; {} were given",
            format.name(),
            sources.len()
        )));
    }
    let src = files[0];
    let level = options.level.unwrap_or(6).min(9);
    let result = (|| -> Result<()> {
        let out = File::create(dest).map_err(|e| Error::io(dest, e))?;
        let mut input = File::open(&src.path).map_err(|e| Error::io(&src.path, e))?;
        match format {
            FormatId::Gz => {
                let mut enc =
                    flate2::write::GzEncoder::new(out, flate2::Compression::new(u32::from(level)));
                let mut written = 0u64;
                pump(
                    &mut input,
                    &mut enc,
                    ctl,
                    &Limits::default(),
                    0,
                    &mut written,
                )?;
                enc.finish().map_err(|e| Error::io(dest, e))?;
            }
            FormatId::Bz2 => {
                let mut enc =
                    bzip2::write::BzEncoder::new(out, bzip2::Compression::new(u32::from(level)));
                let mut written = 0u64;
                pump(
                    &mut input,
                    &mut enc,
                    ctl,
                    &Limits::default(),
                    0,
                    &mut written,
                )?;
                enc.finish().map_err(|e| Error::io(dest, e))?;
            }
            FormatId::Xz => {
                let mut enc = liblzma::write::XzEncoder::new(out, u32::from(level));
                let mut written = 0u64;
                pump(
                    &mut input,
                    &mut enc,
                    ctl,
                    &Limits::default(),
                    0,
                    &mut written,
                )?;
                enc.finish().map_err(|e| Error::io(dest, e))?;
            }
            FormatId::Zstd => {
                let mut enc = zstd::stream::write::Encoder::new(out, i32::from(level))
                    .map_err(|e| Error::io(dest, e))?;
                let mut written = 0u64;
                pump(
                    &mut input,
                    &mut enc,
                    ctl,
                    &Limits::default(),
                    0,
                    &mut written,
                )?;
                enc.finish().map_err(|e| Error::io(dest, e))?;
            }
            other => return Err(Error::NotSupported(other.name().to_string())),
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(dest);
    }
    result
}
