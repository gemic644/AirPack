//! Format detection: by magic bytes first, by file name second.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use crate::model::FormatId;

/// What a file looks like before it is opened as an archive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Detected {
    /// A format the engine can open.
    Known(FormatId),
    /// RAR, which the engine does not read yet.
    Rar,
    /// A zip-style self-extracting stub or another format the engine does not handle.
    Unknown,
}

/// Sniffs a file. Reads at most 512 bytes.
///
/// Magic bytes decide when the format has a reliable signature. Otherwise the file name's
/// suffix decides, because tar and the compressed single streams are ambiguous by content.
pub fn detect(path: &Path) -> std::io::Result<Detected> {
    let mut file = File::open(path)?;
    let mut head = [0u8; 512];
    let n = read_up_to(&mut file, &mut head)?;
    let head = &head[..n];

    // A tar header starts with a file name, which can itself begin with another magic, such
    // as "070701"; a valid tar checksum is the stronger signal.
    if head.len() >= 512 && is_tar_header(head) {
        return Ok(Detected::Known(FormatId::Tar));
    }
    if let Some(f) = by_magic(head) {
        return Ok(Detected::Known(f));
    }
    if head.len() >= 8 && &head[..8] == b"Rar!\x1a\x07\x01\x00" {
        return Ok(Detected::Rar);
    }
    if head.len() >= 7 && &head[..7] == b"Rar!\x1a\x07\x00" {
        return Ok(Detected::Rar);
    }
    // ISO 9660: "CD001" starts the primary volume descriptor in sector 16.
    if file.seek(SeekFrom::Start(0x8000)).is_ok() {
        let mut sector = [0u8; 7];
        if read_up_to(&mut file, &mut sector)
            .map(|n| n == 7)
            .unwrap_or(false)
            && &sector[1..6] == b"CD001"
        {
            return Ok(Detected::Known(FormatId::Iso));
        }
    }
    Ok(by_suffix(path).map_or(Detected::Unknown, Detected::Known))
}

fn read_up_to(file: &mut File, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut total = 0;
    while total < buf.len() {
        match file.read(&mut buf[total..]) {
            Ok(0) => break,
            Ok(n) => total += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(total)
}

/// Formats with a signature at offset 0, plus a zip check that accepts an offset-0 record.
pub fn by_magic(head: &[u8]) -> Option<FormatId> {
    if head.starts_with(b"PK\x03\x04")
        || head.starts_with(b"PK\x05\x06")
        || head.starts_with(b"PK\x07\x08")
    {
        return Some(FormatId::Zip);
    }
    if head.starts_with(b"7z\xbc\xaf\x27\x1c") {
        return Some(FormatId::SevenZip);
    }
    if head.starts_with(&[0x1f, 0x8b, 0x08]) {
        return Some(FormatId::Gz);
    }
    if head.starts_with(b"BZh") && head.get(3).is_some_and(|b| (b'1'..=b'9').contains(b)) {
        return Some(FormatId::Bz2);
    }
    if head.starts_with(&[0xfd, b'7', b'z', b'X', b'Z', 0x00]) {
        return Some(FormatId::Xz);
    }
    if head.starts_with(&[0x28, 0xb5, 0x2f, 0xfd]) {
        return Some(FormatId::Zstd);
    }
    if head.starts_with(b"MSCF") {
        return Some(FormatId::Cab);
    }
    if head.starts_with(b"\xed\xab\xee\xdb") {
        return Some(FormatId::Rpm);
    }
    if is_cpio_header(head) {
        return Some(FormatId::Cpio);
    }
    None
}

/// Whether a block starts a CPIO archive: newc (`070701`), crc (`070702`), odc (`070707`)
/// or the old binary format, whose 16-bit magic `070707` is stored in either byte order.
///
/// When the block is long enough to contain the header, its numeric fields are checked so
/// that text or tar data that merely begins with the magic is not mistaken for CPIO.
pub fn is_cpio_header(block: &[u8]) -> bool {
    if block.starts_with(b"070701") || block.starts_with(b"070702") {
        if block.len() < 110 {
            return true;
        }
        if !block[6..110].iter().all(|b| b.is_ascii_hexdigit()) {
            return false;
        }
        return std::str::from_utf8(&block[94..102])
            .ok()
            .and_then(|s| u64::from_str_radix(s, 16).ok())
            .is_some_and(|namesize| namesize > 0 && namesize <= (1 << 20));
    }
    if block.starts_with(b"070707") {
        if block.len() < 76 {
            return true;
        }
        if !block[6..76].iter().all(|b| (b'0'..=b'7').contains(b)) {
            return false;
        }
        return std::str::from_utf8(&block[59..65])
            .ok()
            .and_then(|s| u64::from_str_radix(s, 8).ok())
            .is_some_and(|namesize| namesize > 0);
    }
    let le = block.starts_with(&[0xc7, 0x71]);
    let be = block.starts_with(&[0x71, 0xc7]);
    if !le && !be {
        return false;
    }
    if block.len() < 8 {
        return true;
    }
    // The mode word sits at bytes 6..8; a plausible file type keeps random binary
    // files that happen to begin with these two bytes from being mistaken for CPIO.
    let word = |offset: usize| {
        if le {
            u16::from_le_bytes([block[offset], block[offset + 1]])
        } else {
            u16::from_be_bytes([block[offset], block[offset + 1]])
        }
    };
    let mode = word(6);
    if !matches!(
        mode & 0o170000,
        0 | 0o010000 | 0o020000 | 0o040000 | 0o060000 | 0o100000 | 0o110000 | 0o120000 | 0o140000
    ) {
        return false;
    }
    block.len() < 26 || word(20) > 0
}

/// Whether a 512-byte block is a valid tar header: `ustar` at 257 and a correct checksum.
pub fn is_tar_header(block: &[u8]) -> bool {
    if block.len() < 512 || &block[257..262] != b"ustar" {
        return false;
    }
    let stored = std::str::from_utf8(&block[148..156])
        .ok()
        .map(str::trim)
        .and_then(|s| u64::from_str_radix(s.trim_end_matches(['\0', ' ']), 8).ok());
    let Some(stored) = stored else { return false };
    let mut sum = 0u64;
    for (i, b) in block.iter().enumerate() {
        sum += if (148..156).contains(&i) {
            b' ' as u64
        } else {
            *b as u64
        };
    }
    sum == stored
}

/// Suffix-based detection, longest suffixes first.
pub fn by_suffix(path: &Path) -> Option<FormatId> {
    let name = path.file_name()?.to_string_lossy().to_ascii_lowercase();
    let table: [(&str, FormatId); 26] = [
        (".tar.gz", FormatId::TarGz),
        (".tgz", FormatId::TarGz),
        (".tar.bz2", FormatId::TarBz2),
        (".tbz2", FormatId::TarBz2),
        (".tbz", FormatId::TarBz2),
        (".tar.xz", FormatId::TarXz),
        (".txz", FormatId::TarXz),
        (".tar.zst", FormatId::TarZstd),
        (".tzst", FormatId::TarZstd),
        (".cpio.gz", FormatId::CpioGz),
        (".cpio.bz2", FormatId::CpioBz2),
        (".cpio.xz", FormatId::CpioXz),
        (".cpio.zst", FormatId::CpioZstd),
        (".zip", FormatId::Zip),
        (".ipa", FormatId::Zip),
        (".ipsw", FormatId::Zip),
        (".7z", FormatId::SevenZip),
        (".tar", FormatId::Tar),
        (".cpio", FormatId::Cpio),
        (".gz", FormatId::Gz),
        (".bz2", FormatId::Bz2),
        (".xz", FormatId::Xz),
        (".zst", FormatId::Zstd),
        (".iso", FormatId::Iso),
        (".cab", FormatId::Cab),
        (".rpm", FormatId::Rpm),
    ];
    table
        .iter()
        .find(|(suffix, _)| name.ends_with(suffix))
        .map(|(_, f)| *f)
}
