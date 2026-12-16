//! The format layer: listing, extracting, testing and creating archives.
//!
//! Every function takes a [`JobCtl`] and the [`Limits`] so that front ends cannot forget
//! cancellation or size limits.

mod cab_fmt;
mod compression;
mod cpio_fmt;
mod iso_fmt;
mod rar_fmt;
mod rpm_fmt;
mod sevenz_fmt;
mod single;
mod tar_fmt;
mod update;
mod zip_fmt;

use std::collections::BTreeSet;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use crate::detect::{self, Detected};
use crate::error::{Error, Result};
use crate::job::JobCtl;
use crate::limits::Limits;
use crate::model::{ArchiveInfo, EntryKind, FormatId};
use crate::safety::Overwrite;

pub use crate::model::Entry;
pub use update::{Change, UpdateOptions, UpdateReport, update};

/// Options for opening an archive for reading.
#[derive(Debug, Clone, Default)]
pub struct OpenOptions {
    /// The password, if the caller has one.
    pub password: Option<String>,
}

/// Which entries an operation applies to.
#[derive(Debug, Clone, Default)]
pub enum Selection {
    /// Every entry.
    #[default]
    All,
    /// These exact archive paths (directories included when they contain a selection).
    Paths(BTreeSet<String>),
}

impl Selection {
    /// Whether an entry is selected. Directories are selected when they contain a selected path.
    pub fn includes(&self, name: &str) -> bool {
        match self {
            Selection::All => true,
            Selection::Paths(set) => {
                set.contains(name)
                    || set
                        .iter()
                        .any(|p| p.starts_with(name) && p.as_bytes().get(name.len()) == Some(&b'/'))
            }
        }
    }

    /// Whether anything is selected at all.
    pub fn is_empty(&self) -> bool {
        matches!(self, Selection::Paths(set) if set.is_empty())
    }
}

/// Options for extraction.
#[derive(Debug, Clone)]
pub struct ExtractOptions {
    /// What to do when the destination file exists.
    pub overwrite: Overwrite,
    /// Entry limits.
    pub limits: Limits,
    /// Which entries to extract.
    pub selection: Selection,
    /// The password, if the caller has one.
    pub password: Option<String>,
    /// Extract every file into one directory, ignoring the archive's directory structure.
    pub flatten: bool,
}

impl Default for ExtractOptions {
    fn default() -> Self {
        Self {
            overwrite: Overwrite::Refuse,
            limits: Limits::default(),
            selection: Selection::All,
            password: None,
            flatten: false,
        }
    }
}

/// What an extraction did.
#[derive(Debug, Clone, Default)]
pub struct ExtractReport {
    /// Files written.
    pub files: u64,
    /// Directories created.
    pub dirs: u64,
    /// Entries skipped because the destination existed.
    pub skipped: u64,
    /// Entries written under a different name.
    pub renamed: u64,
    /// Bytes written.
    pub bytes: u64,
    /// Entries refused because their names were unsafe.
    pub unsafe_entries: Vec<String>,
}

/// What a test run did.
#[derive(Debug, Clone, Default)]
pub struct TestReport {
    /// Entries read and verified.
    pub files: u64,
    /// Bytes read.
    pub bytes: u64,
    /// Entries whose checksum did not match.
    pub bad: Vec<String>,
}

/// A file or directory to put into a new archive.
#[derive(Debug, Clone)]
pub struct Source {
    /// Where it is on disk.
    pub path: PathBuf,
    /// The name it takes inside the archive, `/` separated.
    pub name: String,
    /// File or directory.
    pub kind: EntryKind,
}

/// Options for creating an archive.
#[derive(Debug, Clone, Default)]
pub struct CreateOptions {
    /// The password, if encryption is wanted.
    pub password: Option<String>,
    /// Whether file names are encrypted too (7z only).
    pub encrypt_names: bool,
    /// Compression level, 0 (store) to 9 (ultra). `None` means the format's default.
    pub level: Option<u8>,
    /// Dictionary size in bytes (7z LZMA2). `None` means the level's default.
    pub dictionary: Option<u32>,
    /// Solid block size in bytes (7z). `Some(0)` gives every file its own block.
    pub solid_block: Option<u64>,
    /// Encoder threads (7z LZMA2). `None` chooses from the CPU count and memory budget.
    pub threads: Option<u32>,
}

/// Detects the format of an archive.
pub fn detect_format(path: &Path) -> Result<FormatId> {
    if crate::sfx::read_payload(path)?.is_some() {
        return Err(Error::NotSupported(
            "SFX archives are read-only; extract them instead".into(),
        ));
    }
    let found = match detect::detect(path).map_err(|e| Error::io(path, e))? {
        Detected::Known(f) => f,
        Detected::Rar => return Ok(FormatId::Rar),
        Detected::Unknown => return Err(Error::UnsupportedFormat),
    };
    // A gzip or bzip2 file named .tar.gz or .tgz holds a tar; .cpio.gz holds a cpio.
    let by_name = detect::by_suffix(path);
    Ok(match (found, by_name) {
        (FormatId::Gz, Some(FormatId::TarGz)) => FormatId::TarGz,
        (FormatId::Bz2, Some(FormatId::TarBz2)) => FormatId::TarBz2,
        (FormatId::Xz, Some(FormatId::TarXz)) => FormatId::TarXz,
        (FormatId::Zstd, Some(FormatId::TarZstd)) => FormatId::TarZstd,
        (FormatId::Gz, Some(FormatId::CpioGz)) => FormatId::CpioGz,
        (FormatId::Bz2, Some(FormatId::CpioBz2)) => FormatId::CpioBz2,
        (FormatId::Xz, Some(FormatId::CpioXz)) => FormatId::CpioXz,
        (FormatId::Zstd, Some(FormatId::CpioZstd)) => FormatId::CpioZstd,
        (other, _) => other,
    })
}

/// Lists an archive's entries.
pub fn list(path: &Path, options: &OpenOptions) -> Result<ArchiveInfo> {
    if let Some(payload) = crate::sfx::read_payload(path)? {
        let temp = crate::sfx::payload_to_temp(path, payload)?;
        return list(&temp, options);
    }
    let format = detect_format(path)?;
    let info = match format {
        FormatId::Zip => zip_fmt::list(path, options)?,
        FormatId::SevenZip => sevenz_fmt::list(path, options)?,
        FormatId::Tar
        | FormatId::TarGz
        | FormatId::TarBz2
        | FormatId::TarXz
        | FormatId::TarZstd => tar_fmt::list(path, format)?,
        FormatId::Gz
        | FormatId::Bz2
        | FormatId::Xz
        | FormatId::Zstd
        | FormatId::CpioGz
        | FormatId::CpioBz2
        | FormatId::CpioXz
        | FormatId::CpioZstd => single::list(path, format)?,
        FormatId::Rar => rar_fmt::list(path, options)?,
        FormatId::Iso => iso_fmt::list(path)?,
        FormatId::Cab => cab_fmt::list(path)?,
        FormatId::Rpm => rpm_fmt::list(path)?,
        FormatId::Cpio => cpio_fmt::list(path)?,
    };
    Ok(info)
}

/// Extracts an archive underneath `dest`.
pub fn extract(
    path: &Path,
    dest: &Path,
    options: &ExtractOptions,
    ctl: &JobCtl,
) -> Result<ExtractReport> {
    if let Some(payload) = crate::sfx::read_payload(path)? {
        let temp = crate::sfx::payload_to_temp(path, payload)?;
        return extract(&temp, dest, options, ctl);
    }
    let format = detect_format(path)?;
    if options.selection.is_empty() {
        return Ok(ExtractReport::default());
    }
    match format {
        FormatId::Zip => zip_fmt::extract(path, dest, options, ctl),
        FormatId::SevenZip => sevenz_fmt::extract(path, dest, options, ctl),
        FormatId::Tar
        | FormatId::TarGz
        | FormatId::TarBz2
        | FormatId::TarXz
        | FormatId::TarZstd => tar_fmt::extract(path, format, dest, options, ctl),
        FormatId::Gz
        | FormatId::Bz2
        | FormatId::Xz
        | FormatId::Zstd
        | FormatId::CpioGz
        | FormatId::CpioBz2
        | FormatId::CpioXz
        | FormatId::CpioZstd => single::extract(path, format, dest, options, ctl),
        FormatId::Rar => rar_fmt::extract(path, dest, options, ctl),
        FormatId::Iso => iso_fmt::extract(path, dest, options, ctl),
        FormatId::Cab => cab_fmt::extract(path, dest, options, ctl),
        FormatId::Rpm => rpm_fmt::extract(path, dest, options, ctl),
        FormatId::Cpio => cpio_fmt::extract(path, dest, options, ctl),
    }
}

/// Reads every entry and verifies its checksum.
pub fn test(
    path: &Path,
    options: &OpenOptions,
    limits: Limits,
    ctl: &JobCtl,
) -> Result<TestReport> {
    if let Some(payload) = crate::sfx::read_payload(path)? {
        let temp = crate::sfx::payload_to_temp(path, payload)?;
        return test(&temp, options, limits, ctl);
    }
    let format = detect_format(path)?;
    match format {
        FormatId::Zip => zip_fmt::test(path, options, limits, ctl),
        FormatId::SevenZip => sevenz_fmt::test(path, options, limits, ctl),
        FormatId::Tar
        | FormatId::TarGz
        | FormatId::TarBz2
        | FormatId::TarXz
        | FormatId::TarZstd => tar_fmt::test(path, format, limits, ctl),
        FormatId::Gz
        | FormatId::Bz2
        | FormatId::Xz
        | FormatId::Zstd
        | FormatId::CpioGz
        | FormatId::CpioBz2
        | FormatId::CpioXz
        | FormatId::CpioZstd => single::test(path, format, limits, ctl),
        FormatId::Rar => rar_fmt::test(path, options, limits, ctl),
        FormatId::Iso => iso_fmt::test(path, limits, ctl),
        FormatId::Cab => cab_fmt::test(path, limits, ctl),
        FormatId::Rpm => rpm_fmt::test(path, options, limits, ctl),
        FormatId::Cpio => cpio_fmt::test(path, limits, ctl),
    }
}

/// Creates an archive at `dest` from `sources`.
///
/// When `dest` already exists the archive is written beside it and swapped in only after a
/// successful listing, so a failed or cancelled creation never destroys the old file.
pub fn create(
    dest: &Path,
    format: FormatId,
    sources: &[Source],
    options: &CreateOptions,
    ctl: &JobCtl,
) -> Result<()> {
    if !format.can_create() {
        return Err(Error::NotSupported(format!(
            "creating {} is not supported",
            format.name()
        )));
    }
    if sources.is_empty() {
        return Err(Error::NotSupported("no files to add".into()));
    }
    if dest.exists() {
        let tmp = crate::atomic::temp_sibling(dest)?;
        let result = (|| -> Result<()> {
            create_at(&tmp, format, sources, options, ctl)?;
            // A listing proves the new archive is readable before it replaces the old one.
            list(
                &tmp,
                &OpenOptions {
                    password: options.password.clone(),
                },
            )?;
            crate::atomic::replace(&tmp, dest)
        })();
        if result.is_err() {
            crate::atomic::cleanup(&tmp);
        }
        return result;
    }
    create_at(dest, format, sources, options, ctl)
}

fn create_at(
    dest: &Path,
    format: FormatId,
    sources: &[Source],
    options: &CreateOptions,
    ctl: &JobCtl,
) -> Result<()> {
    match format {
        FormatId::Zip => zip_fmt::create(dest, sources, options, ctl),
        FormatId::SevenZip => sevenz_fmt::create(dest, sources, options, ctl),
        FormatId::Tar
        | FormatId::TarGz
        | FormatId::TarBz2
        | FormatId::TarXz
        | FormatId::TarZstd => tar_fmt::create(dest, format, sources, options, ctl),
        FormatId::Gz | FormatId::Bz2 | FormatId::Xz | FormatId::Zstd => {
            single::create(dest, format, sources, options, ctl)
        }
        _ => Err(Error::NotSupported(format!(
            "creating {} is not supported",
            format.name()
        ))),
    }
}

/// Copies an entry's data to a writer while enforcing cancellation and limits.
pub(crate) fn pump(
    reader: &mut dyn Read,
    writer: &mut dyn Write,
    ctl: &JobCtl,
    limits: &Limits,
    archive_bytes: u64,
    written: &mut u64,
) -> Result<()> {
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        ctl.check()?;
        let n = reader
            .read(&mut buf)
            .map_err(|e| Error::io("<archive>", e))?;
        if n == 0 {
            break;
        }
        *written += n as u64;
        limits.check_written(*written, archive_bytes)?;
        ctl.add_bytes(n as u64);
        writer
            .write_all(&buf[..n])
            .map_err(|e| Error::io("<destination>", e))?;
    }
    Ok(())
}

/// The archive's size on disk, used for the compression-ratio limit.
pub(crate) fn archive_size(path: &Path) -> u64 {
    std::fs::metadata(path).map(|m| m.len()).unwrap_or(0)
}

/// What a decompressed stream holds after sniffing its first block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Sniffed {
    /// A tar archive.
    Tar,
    /// A CPIO archive.
    Cpio,
    /// A single file.
    Other,
}

/// Reads a stream's first 512 bytes and classifies what starts there.
pub(crate) fn sniff<R: Read>(mut reader: R) -> std::io::Result<(Sniffed, Vec<u8>, R)> {
    let mut head = [0u8; 512];
    let mut n = 0;
    while n < head.len() {
        match reader.read(&mut head[n..]) {
            Ok(0) => break,
            Ok(k) => n += k,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    let kind = if n == 512 && detect::is_tar_header(&head) {
        Sniffed::Tar
    } else if detect::is_cpio_header(&head[..n]) {
        Sniffed::Cpio
    } else {
        Sniffed::Other
    };
    Ok((kind, head[..n].to_vec(), reader))
}
