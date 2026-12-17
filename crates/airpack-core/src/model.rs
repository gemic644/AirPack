//! Entries and archives as the engine sees them.

use std::time::SystemTime;

/// What an entry is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EntryKind {
    /// A regular file.
    File,
    /// A directory.
    Directory,
}

/// One entry in an archive, in archive order.
#[derive(Debug, Clone)]
pub struct Entry {
    /// The path inside the archive, `/` separated, without a leading slash.
    pub path: String,
    /// File or directory.
    pub kind: EntryKind,
    /// Uncompressed size in bytes (0 for directories).
    pub size: u64,
    /// Compressed size in bytes, when the format reports it.
    pub packed: u64,
    /// CRC-32, when the format reports it.
    pub crc: Option<u32>,
    /// Whether the entry's data is encrypted.
    pub encrypted: bool,
    /// The compression method, for display.
    pub method: Option<String>,
    /// Last modification time, when the format reports it.
    pub mtime: Option<SystemTime>,
    /// Whether `mtime` is an absolute instant (`true`) or a wall clock with no time zone (`false`),
    /// such as the DOS time of a zip entry. Irrelevant when `mtime` is `None`.
    pub mtime_zone_known: bool,
}

impl Entry {
    /// A file entry with only a path and size.
    pub fn file(path: impl Into<String>, size: u64) -> Self {
        Entry {
            path: path.into(),
            kind: EntryKind::File,
            size,
            packed: 0,
            crc: None,
            encrypted: false,
            method: None,
            mtime: None,
            mtime_zone_known: false,
        }
    }

    /// A directory entry.
    pub fn dir(path: impl Into<String>) -> Self {
        Entry {
            path: path.into(),
            kind: EntryKind::Directory,
            size: 0,
            packed: 0,
            crc: None,
            encrypted: false,
            method: None,
            mtime: None,
            mtime_zone_known: false,
        }
    }

    /// The last path component.
    pub fn name(&self) -> &str {
        self.path.rsplit('/').next().unwrap_or(&self.path)
    }
}

/// The archive formats the engine can open.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FormatId {
    /// ZIP.
    Zip,
    /// 7z.
    SevenZip,
    /// Uncompressed tar.
    Tar,
    /// gzip-compressed tar.
    TarGz,
    /// bzip2-compressed tar.
    TarBz2,
    /// xz-compressed tar.
    TarXz,
    /// zstd-compressed tar.
    TarZstd,
    /// A single gzip stream.
    Gz,
    /// A single bzip2 stream.
    Bz2,
    /// A single xz stream.
    Xz,
    /// A single zstd stream.
    Zstd,
    /// RAR, read-only.
    Rar,
    /// ISO 9660, read-only.
    Iso,
    /// Windows cabinet, read-only.
    Cab,
    /// RPM package, read-only.
    Rpm,
    /// CPIO archive, read-only.
    Cpio,
    /// gzip-compressed CPIO archive, read-only.
    CpioGz,
    /// bzip2-compressed CPIO archive, read-only.
    CpioBz2,
    /// xz-compressed CPIO archive, read-only.
    CpioXz,
    /// zstd-compressed CPIO archive, read-only.
    CpioZstd,
}

impl FormatId {
    /// The canonical short name, as used on the command line.
    pub fn name(self) -> &'static str {
        match self {
            FormatId::Zip => "zip",
            FormatId::SevenZip => "7z",
            FormatId::Tar => "tar",
            FormatId::TarGz => "tar.gz",
            FormatId::TarBz2 => "tar.bz2",
            FormatId::TarXz => "tar.xz",
            FormatId::TarZstd => "tar.zst",
            FormatId::Gz => "gz",
            FormatId::Bz2 => "bz2",
            FormatId::Xz => "xz",
            FormatId::Zstd => "zst",
            FormatId::Rar => "rar",
            FormatId::Iso => "iso",
            FormatId::Cab => "cab",
            FormatId::Rpm => "rpm",
            FormatId::Cpio => "cpio",
            FormatId::CpioGz => "cpio.gz",
            FormatId::CpioBz2 => "cpio.bz2",
            FormatId::CpioXz => "cpio.xz",
            FormatId::CpioZstd => "cpio.zst",
        }
    }

    /// The usual file suffix, including the dot.
    pub fn suffix(self) -> &'static str {
        match self {
            FormatId::Zip => ".zip",
            FormatId::SevenZip => ".7z",
            FormatId::Tar => ".tar",
            FormatId::TarGz => ".tar.gz",
            FormatId::TarBz2 => ".tar.bz2",
            FormatId::TarXz => ".tar.xz",
            FormatId::TarZstd => ".tar.zst",
            FormatId::Gz => ".gz",
            FormatId::Bz2 => ".bz2",
            FormatId::Xz => ".xz",
            FormatId::Zstd => ".zst",
            FormatId::Rar => ".rar",
            FormatId::Iso => ".iso",
            FormatId::Cab => ".cab",
            FormatId::Rpm => ".rpm",
            FormatId::Cpio => ".cpio",
            FormatId::CpioGz => ".cpio.gz",
            FormatId::CpioBz2 => ".cpio.bz2",
            FormatId::CpioXz => ".cpio.xz",
            FormatId::CpioZstd => ".cpio.zst",
        }
    }

    /// Whether the engine can create this format.
    pub fn can_create(self) -> bool {
        matches!(
            self,
            FormatId::Zip
                | FormatId::SevenZip
                | FormatId::Tar
                | FormatId::TarGz
                | FormatId::TarBz2
                | FormatId::Gz
                | FormatId::Bz2
                | FormatId::TarXz
                | FormatId::TarZstd
                | FormatId::Xz
                | FormatId::Zstd
        )
    }

    /// The format's capabilities, which drive the UI and the command line.
    pub fn capabilities(self) -> Capabilities {
        match self {
            FormatId::Zip => Capabilities {
                encryption: true,
                encrypt_names: false,
                solid: false,
                levels: true,
                dictionary: false,
                threads: false,
            },
            FormatId::SevenZip => Capabilities {
                encryption: true,
                encrypt_names: true,
                solid: true,
                levels: true,
                dictionary: true,
                threads: true,
            },
            FormatId::Tar => Capabilities {
                encryption: false,
                encrypt_names: false,
                solid: false,
                levels: false,
                dictionary: false,
                threads: false,
            },
            FormatId::TarGz | FormatId::TarBz2 => Capabilities {
                encryption: false,
                encrypt_names: false,
                solid: false,
                levels: true,
                dictionary: false,
                threads: false,
            },
            FormatId::TarXz | FormatId::TarZstd => Capabilities {
                encryption: false,
                encrypt_names: false,
                solid: false,
                levels: true,
                dictionary: false,
                threads: false,
            },
            FormatId::Gz | FormatId::Bz2 | FormatId::Xz | FormatId::Zstd => Capabilities {
                encryption: false,
                encrypt_names: false,
                solid: false,
                levels: true,
                dictionary: false,
                threads: false,
            },
            FormatId::Rar
            | FormatId::Iso
            | FormatId::Cab
            | FormatId::Rpm
            | FormatId::Cpio
            | FormatId::CpioGz
            | FormatId::CpioBz2
            | FormatId::CpioXz
            | FormatId::CpioZstd => Capabilities {
                encryption: false,
                encrypt_names: false,
                solid: false,
                levels: false,
                dictionary: false,
                threads: false,
            },
        }
    }
}

/// What a format can do. The single source of truth for UI toggles and CLI validation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Capabilities {
    /// Whether the format can encrypt data.
    pub encryption: bool,
    /// Whether the format can encrypt file names.
    pub encrypt_names: bool,
    /// Whether the format can group entries into solid blocks.
    pub solid: bool,
    /// Whether the format has compression levels.
    pub levels: bool,
    /// Whether the format takes a dictionary size.
    pub dictionary: bool,
    /// Whether the format takes an encoder thread count.
    pub threads: bool,
}

/// A listed archive: its format and entries, in archive order.
#[derive(Debug, Clone)]
pub struct ArchiveInfo {
    /// The detected format.
    pub format: FormatId,
    /// The entries, in archive order.
    pub entries: Vec<Entry>,
    /// Whether the archive has entries with duplicate paths (only zip can report this).
    pub duplicate_names: bool,
}
