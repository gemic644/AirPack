//! CPIO archives: listing, extraction and testing. Read-only.
//!
//! Supports the SVR4 `newc` (`070701`) and `crc` (`070702`) formats, portable ASCII
//! (`070707`) and the old binary format in either byte order. Compressed streams may hold
//! several concatenated CPIO archives, which is how initramfs images are laid out; a raw
//! CPIO file may in addition end with a compressed CPIO stream.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use super::compression::Compression;
use super::{
    Entry, ExtractOptions, ExtractReport, FormatId, JobCtl, Limits, Selection, TestReport,
    archive_size, pump,
};
use crate::detect;
use crate::error::{Error, Result};
use crate::model::{ArchiveInfo, EntryKind};
use crate::safety::{self, Written};

const MAX_NAME: u64 = 1 << 20;
const MAX_PADDING: u64 = 16 << 20;
const BUFFER: usize = 64 * 1024;

/// One file from an RPM header, used to resolve the stripped CPIO payload (`07070X`).
///
/// `size` is the number of payload bytes that belong to this stream entry: zero for the
/// earlier links of a hard-link set, the link target length for a symlink, and otherwise
/// the file size.
pub(super) struct StrippedEntry {
    pub(super) path: String,
    pub(super) mode: u32,
    pub(super) size: u64,
    pub(super) mtime: Option<SystemTime>,
    pub(super) ino: u64,
    pub(super) dev: u64,
    pub(super) nlink: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Variant {
    Newc,
    Crc,
    Odc,
    BinLe,
    BinBe,
}

impl Variant {
    fn has_checksum(self) -> bool {
        matches!(self, Variant::Crc)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    File,
    Dir,
    Other,
}

type LinkKey = (u64, u64);

struct RawEntry {
    variant: Variant,
    path: String,
    kind: Kind,
    size: u64,
    check: u32,
    mtime: Option<SystemTime>,
    ino: u64,
    dev: u64,
    nlink: u32,
}

impl RawEntry {
    /// The inode identity of a hard-linked file; `None` when the entry cannot be linked.
    fn link_key(&self) -> Option<LinkKey> {
        if self.kind == Kind::File && self.nlink > 1 && self.ino != 0 {
            Some((self.dev, self.ino))
        } else {
            None
        }
    }
}

struct ParsedHeader {
    entry: RawEntry,
    meta_len: u64,
    name_pad: usize,
    data_pad: usize,
    trailer: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WalkEnd {
    Eof,
    /// A non-zero byte after the last trailer did not start another CPIO archive.
    Trailing,
}

fn read_error(e: io::Error) -> Error {
    match e.kind() {
        io::ErrorKind::InvalidData
        | io::ErrorKind::InvalidInput
        | io::ErrorKind::UnexpectedEof
        | io::ErrorKind::Other => Error::Corrupt(format!("CPIO: {e}")),
        _ => Error::io("<archive>", e),
    }
}

fn unix_time(secs: u64) -> Option<SystemTime> {
    SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(secs))
}

fn variant_from_magic(head: &[u8]) -> Option<Variant> {
    if head.len() < 6 {
        return None;
    }
    if &head[..6] == b"070701" {
        Some(Variant::Newc)
    } else if &head[..6] == b"070702" {
        Some(Variant::Crc)
    } else if &head[..6] == b"070707" {
        Some(Variant::Odc)
    } else if head[0] == 0xc7 && head[1] == 0x71 {
        Some(Variant::BinLe)
    } else if head[0] == 0x71 && head[1] == 0xc7 {
        Some(Variant::BinBe)
    } else {
        None
    }
}

fn hex_field(bytes: &[u8]) -> Result<u64> {
    let s = std::str::from_utf8(bytes)
        .map_err(|_| Error::Corrupt("CPIO: non-ASCII header field".into()))?;
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(Error::Corrupt(format!("CPIO: bad hex field {s:?}")));
    }
    u64::from_str_radix(s, 16).map_err(|_| Error::Corrupt(format!("CPIO: bad hex field {s:?}")))
}

fn oct_field(bytes: &[u8]) -> Result<u64> {
    let s = std::str::from_utf8(bytes)
        .map_err(|_| Error::Corrupt("CPIO: non-ASCII header field".into()))?;
    if s.is_empty() || !s.bytes().all(|b| (b'0'..=b'7').contains(&b)) {
        return Err(Error::Corrupt(format!("CPIO: bad octal field {s:?}")));
    }
    u64::from_str_radix(s, 8).map_err(|_| Error::Corrupt(format!("CPIO: bad octal field {s:?}")))
}

fn kind_for(mode: u32, raw_name: &str) -> Kind {
    match mode & 0o170000 {
        0o040000 => Kind::Dir,
        0o100000 | 0o110000 => Kind::File,
        0 => {
            if raw_name.ends_with('/') || raw_name == "." || raw_name == "./" {
                Kind::Dir
            } else {
                Kind::File
            }
        }
        _ => Kind::Other,
    }
}

/// Strips the `./` prefixes RPM and GNU cpio use and trailing directory slashes.
fn clean_name(raw: &str) -> String {
    let normalized = raw.replace('\\', "/");
    let mut s = normalized.as_str();
    while let Some(rest) = s.strip_prefix("./") {
        s = rest;
    }
    if s == "." {
        return String::new();
    }
    s.trim_end_matches('/').to_string()
}

fn is_trailer(raw: &str) -> bool {
    raw == "TRAILER!!!"
}

fn read_up_to<R: Read>(reader: &mut R, buf: &mut [u8]) -> io::Result<usize> {
    let mut total = 0;
    while total < buf.len() {
        match reader.read(&mut buf[total..]) {
            Ok(0) => break,
            Ok(n) => total += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(total)
}

/// A buffered reader that can guarantee at least `n` bytes before lookahead decisions,
/// even when the underlying decoder returns short reads.
struct CpioReader<R> {
    inner: R,
    buf: Vec<u8>,
    pos: usize,
    filled: usize,
}

impl<R: Read> CpioReader<R> {
    fn new(inner: R) -> Self {
        Self {
            inner,
            buf: vec![0u8; BUFFER],
            pos: 0,
            filled: 0,
        }
    }

    fn fill(&mut self, want: usize) -> io::Result<&[u8]> {
        let want = want.min(self.buf.len());
        if self.filled - self.pos >= want {
            return Ok(&self.buf[self.pos..self.filled]);
        }
        if self.pos > 0 {
            let len = self.filled - self.pos;
            if len > 0 {
                self.buf.copy_within(self.pos..self.filled, 0);
            }
            self.pos = 0;
            self.filled = len;
        }
        while self.filled < want && self.filled < self.buf.len() {
            match self.inner.read(&mut self.buf[self.filled..]) {
                Ok(0) => break,
                Ok(n) => self.filled += n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }
        }
        Ok(&self.buf[self.pos..self.filled])
    }

    fn consume(&mut self, n: usize) {
        self.pos = (self.pos + n).min(self.filled);
    }
}

impl<R: Read> Read for CpioReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let n = {
            let available = self.fill(1)?;
            if available.is_empty() {
                return Ok(0);
            }
            let n = available.len().min(buf.len());
            buf[..n].copy_from_slice(&available[..n]);
            n
        };
        self.consume(n);
        Ok(n)
    }
}

impl<R: Seek> CpioReader<R> {
    /// Returns the offset of the next unread byte and drops the buffered lookahead.
    fn logical_position(&mut self) -> io::Result<u64> {
        let buffered = i64::try_from(self.filled - self.pos).unwrap_or(i64::MAX);
        let offset = self.inner.seek(SeekFrom::Current(-buffered))?;
        self.pos = 0;
        self.filled = 0;
        Ok(offset)
    }
}

fn stripped_header(
    reader: &mut CpioReader<impl Read>,
    stripped: Option<&[StrippedEntry]>,
) -> Result<ParsedHeader> {
    let Some(table) = stripped else {
        return Err(Error::NotSupported(
            "CPIO: stripped CPIO payloads are only supported inside RPM packages".into(),
        ));
    };
    let mut field = [0u8; 8];
    reader.read_exact(&mut field).map_err(read_error)?;
    let fx = hex_field(&field)?;
    let mut pad = [0u8; 2];
    reader.read_exact(&mut pad).map_err(read_error)?;
    if fx >= u64::from(u32::MAX) {
        return Ok(ParsedHeader {
            entry: RawEntry {
                variant: Variant::Newc,
                path: String::new(),
                kind: Kind::Other,
                size: 0,
                check: 0,
                mtime: None,
                ino: 0,
                dev: 0,
                nlink: 1,
            },
            meta_len: 16,
            name_pad: 0,
            data_pad: 0,
            trailer: true,
        });
    }
    let Some(file) = table.get(fx as usize) else {
        return Err(Error::Corrupt(format!(
            "RPM: stripped CPIO payload references missing file index {fx}"
        )));
    };
    let path = clean_name(&file.path);
    let kind = kind_for(file.mode, &file.path);
    let data_pad = (4 - (file.size % 4) as usize) % 4;
    Ok(ParsedHeader {
        entry: RawEntry {
            variant: Variant::Newc,
            path,
            kind,
            size: file.size,
            check: 0,
            mtime: file.mtime,
            ino: file.ino,
            dev: file.dev,
            nlink: file.nlink,
        },
        meta_len: 16,
        name_pad: 0,
        data_pad,
        trailer: false,
    })
}

fn read_header<R: Read>(
    reader: &mut CpioReader<R>,
    stripped: Option<&[StrippedEntry]>,
) -> Result<Option<ParsedHeader>> {
    let mut magic = [0u8; 6];
    let n = read_up_to(reader, &mut magic).map_err(read_error)?;
    if n == 0 {
        return Ok(None);
    }
    if n < 6 {
        return Err(Error::Corrupt("CPIO: truncated header".into()));
    }
    if &magic == b"07070X" {
        return stripped_header(reader, stripped).map(Some);
    }
    let variant = variant_from_magic(&magic)
        .ok_or_else(|| Error::Corrupt("CPIO: invalid header magic".into()))?;
    let (mode, size, check, mtime, ino, dev, nlink, namesize) = match variant {
        Variant::Newc | Variant::Crc => {
            let mut rest = [0u8; 104];
            reader.read_exact(&mut rest).map_err(read_error)?;
            let mut h = [0u8; 110];
            h[..6].copy_from_slice(&magic);
            h[6..].copy_from_slice(&rest);
            let ino = hex_field(&h[6..14])?;
            let mode = hex_field(&h[14..22])? as u32;
            let nlink = hex_field(&h[38..46])?;
            let mtime = hex_field(&h[46..54])?;
            let size = hex_field(&h[54..62])?;
            let devmajor = hex_field(&h[62..70])?;
            let devminor = hex_field(&h[70..78])?;
            let namesize = hex_field(&h[94..102])?;
            let check = hex_field(&h[102..110])? as u32;
            let dev = (devmajor << 32) | (devminor & 0xffff_ffff);
            (
                mode,
                size,
                check,
                mtime,
                ino,
                dev,
                nlink.min(u64::from(u32::MAX)) as u32,
                namesize,
            )
        }
        Variant::Odc => {
            let mut rest = [0u8; 70];
            reader.read_exact(&mut rest).map_err(read_error)?;
            let mut h = [0u8; 76];
            h[..6].copy_from_slice(&magic);
            h[6..].copy_from_slice(&rest);
            let dev = oct_field(&h[6..12])?;
            let ino = oct_field(&h[12..18])?;
            let mode = oct_field(&h[18..24])? as u32;
            let nlink = oct_field(&h[36..42])?;
            let mtime = oct_field(&h[48..59])?;
            let namesize = oct_field(&h[59..65])?;
            let size = oct_field(&h[65..76])?;
            (
                mode,
                size,
                0,
                mtime,
                ino,
                dev,
                nlink.min(u64::from(u32::MAX)) as u32,
                namesize,
            )
        }
        Variant::BinLe | Variant::BinBe => {
            let mut rest = [0u8; 20];
            reader.read_exact(&mut rest).map_err(read_error)?;
            let mut words = [0u16; 13];
            let decode = |a: u8, b: u8| {
                if variant == Variant::BinLe {
                    u16::from_le_bytes([a, b])
                } else {
                    u16::from_be_bytes([a, b])
                }
            };
            words[0] = decode(magic[0], magic[1]);
            words[1] = decode(magic[2], magic[3]);
            words[2] = decode(magic[4], magic[5]);
            for i in 0..10 {
                words[3 + i] = decode(rest[i * 2], rest[i * 2 + 1]);
            }
            let mode = u32::from(words[3]);
            let nlink = u32::from(words[6]);
            let mtime = (u64::from(words[8]) << 16) | u64::from(words[9]);
            let namesize = u64::from(words[10]);
            let size = (u64::from(words[11]) << 16) | u64::from(words[12]);
            (
                mode,
                size,
                0,
                mtime,
                u64::from(words[2]),
                u64::from(words[1]),
                nlink,
                namesize,
            )
        }
    };
    if namesize == 0 || namesize > MAX_NAME {
        return Err(Error::Corrupt(format!(
            "CPIO: invalid name size {namesize}"
        )));
    }
    let name_len = namesize as usize;
    let mut name_bytes = vec![0u8; name_len];
    reader.read_exact(&mut name_bytes).map_err(read_error)?;
    let Some(end) = name_bytes.iter().position(|&b| b == 0) else {
        return Err(Error::Corrupt(
            "CPIO: entry name is not NUL-terminated".into(),
        ));
    };
    if end != name_len - 1 {
        return Err(Error::Corrupt(
            "CPIO: entry name contains an embedded NUL".into(),
        ));
    }
    if end == 0 {
        return Err(Error::Corrupt("CPIO: empty entry name".into()));
    }
    let raw_name = String::from_utf8_lossy(&name_bytes[..end]).into_owned();
    let trailer = is_trailer(&raw_name);
    let path = clean_name(&raw_name);
    let kind = kind_for(mode, &raw_name);
    let name_pad = match variant {
        Variant::Newc | Variant::Crc => (4 - ((110 + name_len) % 4)) % 4,
        Variant::Odc => 0,
        Variant::BinLe | Variant::BinBe => name_len % 2,
    };
    let data_pad = match variant {
        Variant::Newc | Variant::Crc => (4 - (size % 4) as usize) % 4,
        Variant::Odc => 0,
        Variant::BinLe | Variant::BinBe => (size % 2) as usize,
    };
    let header_len = match variant {
        Variant::Newc | Variant::Crc => 110,
        Variant::Odc => 76,
        Variant::BinLe | Variant::BinBe => 26,
    };
    let meta_len = header_len as u64 + namesize + name_pad as u64;
    let entry = RawEntry {
        variant,
        path,
        kind,
        size,
        check,
        mtime: unix_time(mtime),
        ino,
        dev,
        nlink,
    };
    Ok(Some(ParsedHeader {
        entry,
        meta_len,
        name_pad,
        data_pad,
        trailer,
    }))
}

fn skip_exact<R: Read>(reader: &mut R, mut n: u64, ctl: Option<&JobCtl>) -> Result<()> {
    let mut buf = [0u8; 8 * 1024];
    while n > 0 {
        if let Some(ctl) = ctl {
            ctl.check()?;
        }
        let want = usize::try_from(n.min(buf.len() as u64)).expect("bounded by buffer length");
        let got = read_up_to(reader, &mut buf[..want]).map_err(read_error)?;
        if got == 0 {
            return Err(Error::Corrupt(
                "CPIO: archive ended before the entry data did".into(),
            ));
        }
        n -= got as u64;
    }
    Ok(())
}

/// Counts decompressed bytes that are skipped rather than written, so the compression-ratio
/// limit still covers skipped entries and padding after the trailer.
struct DrainBudget {
    limits: Limits,
    archive_bytes: u64,
    skipped: u64,
}

impl DrainBudget {
    fn new(limits: Limits, archive_bytes: u64) -> Self {
        Self {
            limits,
            archive_bytes,
            skipped: 0,
        }
    }

    fn account(&mut self, n: u64) -> Result<()> {
        self.skipped = self.skipped.saturating_add(n);
        check_ratio(self.limits, self.archive_bytes, self.skipped)
    }

    fn data(&mut self, n: u64) -> Result<()> {
        self.account(n)
    }

    fn padding(&mut self, n: u64) -> Result<()> {
        self.account(n)
    }

    fn meta(&mut self, n: u64) -> Result<()> {
        self.account(n)
    }
}

fn check_ratio(limits: Limits, archive_bytes: u64, bytes: u64) -> Result<()> {
    if limits.max_ratio > 0 && archive_bytes > 0 && bytes / archive_bytes.max(1) > limits.max_ratio
    {
        return Err(Error::LimitExceeded(format!(
            "compression ratio above {}",
            limits.max_ratio
        )));
    }
    Ok(())
}

/// Consumes zero padding and reports whether a non-zero byte follows.
fn skip_zeros<R: Read>(
    reader: &mut CpioReader<R>,
    ctl: Option<&JobCtl>,
    mut budget: Option<&mut DrainBudget>,
) -> Result<bool> {
    let mut zeros = 0u64;
    loop {
        if let Some(ctl) = ctl {
            ctl.check()?;
        }
        let buf = reader.fill(1).map_err(read_error)?;
        if buf.is_empty() {
            return Ok(false);
        }
        let (consume, next_is_zero) = match buf.iter().position(|&b| b != 0) {
            Some(pos) => (pos, false),
            None => (buf.len(), true),
        };
        if consume > 0 {
            zeros = zeros.saturating_add(consume as u64);
            if zeros > MAX_PADDING {
                return Err(Error::LimitExceeded(format!(
                    "CPIO: zero padding exceeds {MAX_PADDING} bytes"
                )));
            }
            if let Some(budget) = budget.as_deref_mut() {
                budget.padding(consume as u64)?;
            }
            reader.consume(consume);
        }
        if !next_is_zero {
            return Ok(true);
        }
    }
}

/// Walks every archive in a stream, calling `on_entry` for each non-trailer entry.
///
/// Concatenated CPIO archives separated by zero padding are followed. The reader is left
/// just before the first non-zero byte of trailing data that is not a CPIO archive.
fn walk_buffered<R: Read, F>(
    reader: &mut CpioReader<R>,
    ctl: Option<&JobCtl>,
    stripped: Option<&[StrippedEntry]>,
    mut budget: Option<&mut DrainBudget>,
    mut on_entry: F,
) -> Result<WalkEnd>
where
    F: FnMut(&RawEntry, &mut dyn Read) -> Result<()>,
{
    loop {
        loop {
            if let Some(ctl) = ctl {
                ctl.check()?;
            }
            let Some(parsed) = read_header(reader, stripped)? else {
                return Err(Error::Corrupt("CPIO: missing trailer".into()));
            };
            skip_exact(reader, parsed.name_pad as u64, ctl)?;
            if let Some(budget) = budget.as_deref_mut() {
                budget.meta(parsed.meta_len)?;
            }
            if parsed.trailer {
                if parsed.entry.size != 0 {
                    return Err(Error::Corrupt("CPIO: trailer entry declares data".into()));
                }
                skip_exact(reader, parsed.data_pad as u64, ctl)?;
                break;
            }
            let remaining = {
                let mut data = (&mut *reader).take(parsed.entry.size);
                on_entry(&parsed.entry, &mut data)?;
                data.limit()
            };
            if remaining > 0 {
                if let Some(budget) = budget.as_deref_mut() {
                    budget.data(remaining)?;
                }
                skip_exact(reader, remaining, ctl)?;
            }
            skip_exact(reader, parsed.data_pad as u64, ctl)?;
        }
        if !skip_zeros(reader, ctl, budget.as_deref_mut())? {
            return Ok(WalkEnd::Eof);
        }
        let next_is_cpio = {
            let buf = reader.fill(8).map_err(read_error)?;
            detect::is_cpio_header(buf) && variant_from_magic(buf).is_some()
        };
        if !next_is_cpio {
            return Ok(WalkEnd::Trailing);
        }
    }
}

fn walk_reader<R: Read, F>(
    reader: R,
    ctl: Option<&JobCtl>,
    stripped: Option<&[StrippedEntry]>,
    budget: Option<&mut DrainBudget>,
    mut on_entry: F,
) -> Result<WalkEnd>
where
    F: FnMut(&RawEntry, &mut dyn Read) -> Result<()>,
{
    let mut reader = CpioReader::new(reader);
    walk_buffered(&mut reader, ctl, stripped, budget, &mut on_entry)
}

/// Walks a raw CPIO file, including initramfs-style compressed archives that follow the
/// first uncompressed archive.
fn walk_path<F>(
    path: &Path,
    ctl: Option<&JobCtl>,
    mut budget: Option<&mut DrainBudget>,
    mut on_entry: F,
) -> Result<()>
where
    F: FnMut(&RawEntry, &mut dyn Read) -> Result<()>,
{
    let file = File::open(path).map_err(|e| Error::io(path, e))?;
    let mut reader = CpioReader::new(file);
    let mut end = walk_buffered(&mut reader, ctl, None, budget.as_deref_mut(), &mut on_entry)?;
    loop {
        if end != WalkEnd::Trailing {
            return Ok(());
        }
        let offset = reader.logical_position().map_err(|e| Error::io(path, e))?;
        drop(reader);
        let mut file = File::open(path).map_err(|e| Error::io(path, e))?;
        file.seek(SeekFrom::Start(offset))
            .map_err(|e| Error::io(path, e))?;
        let mut magic = [0u8; 8];
        let n = read_up_to(&mut file, &mut magic).map_err(read_error)?;
        let head = &magic[..n];
        if detect::is_cpio_header(head) && variant_from_magic(head).is_some() {
            // Another plain CPIO archive; this happens when its header began near the
            // end of the buffered block.
            reader = CpioReader::new(file);
            end = walk_buffered(&mut reader, ctl, None, budget.as_deref_mut(), &mut on_entry)?;
            continue;
        }
        let Some(compression) = Compression::from_magic(head) else {
            return Ok(());
        };
        file.seek(SeekFrom::Start(offset))
            .map_err(|e| Error::io(path, e))?;
        let decoder = compression
            .decoder(file)
            .map_err(|e| Error::Corrupt(format!("CPIO: compressed trailing archive: {e}")))?;
        let mut reader = CpioReader::new(decoder);
        let _ = walk_buffered(&mut reader, ctl, None, budget.as_deref_mut(), &mut on_entry)?;
        return Ok(());
    }
}

struct EntryRecord {
    entry: Entry,
    key: Option<LinkKey>,
}

fn collect_entry(
    raw: &RawEntry,
    records: &mut Vec<EntryRecord>,
    sizes: &mut HashMap<LinkKey, u64>,
) {
    if raw.path.is_empty() || raw.kind == Kind::Other {
        return;
    }
    let kind = match raw.kind {
        Kind::File => EntryKind::File,
        Kind::Dir => EntryKind::Directory,
        Kind::Other => unreachable!("filtered above"),
    };
    let key = raw.link_key();
    if let Some(key) = key
        && raw.size > 0
    {
        let size = sizes.entry(key).or_insert(0);
        *size = (*size).max(raw.size);
    }
    records.push(EntryRecord {
        entry: Entry {
            path: raw.path.clone(),
            kind,
            size: raw.size,
            packed: 0,
            crc: None,
            encrypted: false,
            method: Some("CPIO".into()),
            mtime: raw.mtime,
            // CPIO stores whole seconds since the epoch.
            mtime_zone_known: raw.mtime.is_some(),
        },
        key,
    });
}

fn finish_list(
    format: FormatId,
    records: Vec<EntryRecord>,
    sizes: HashMap<LinkKey, u64>,
) -> ArchiveInfo {
    let entries = records
        .into_iter()
        .map(|mut record| {
            if record.entry.size == 0
                && let Some(key) = record.key
                && let Some(&size) = sizes.get(&key)
            {
                record.entry.size = size;
            }
            record.entry
        })
        .collect();
    ArchiveInfo {
        format,
        entries,
        duplicate_names: false,
    }
}

/// Lists a CPIO archive from an open stream.
pub(super) fn list_reader<R: Read>(
    reader: R,
    format: FormatId,
    stripped: Option<&[StrippedEntry]>,
) -> Result<ArchiveInfo> {
    let mut records = Vec::new();
    let mut sizes = HashMap::new();
    walk_reader(reader, None, stripped, None, |entry, _| {
        collect_entry(entry, &mut records, &mut sizes);
        Ok(())
    })?;
    Ok(finish_list(format, records, sizes))
}

/// Lists a CPIO file.
pub(super) fn list(path: &Path) -> Result<ArchiveInfo> {
    let mut records = Vec::new();
    let mut sizes = HashMap::new();
    walk_path(path, None, None, |entry, _| {
        collect_entry(entry, &mut records, &mut sizes);
        Ok(())
    })?;
    Ok(finish_list(FormatId::Cpio, records, sizes))
}

struct PendingLink {
    key: LinkKey,
    parts: Vec<String>,
}

struct ExtractState<'a> {
    root: &'a safety::SafeRoot,
    options: &'a ExtractOptions,
    ctl: &'a JobCtl,
    archive_bytes: u64,
    report: ExtractReport,
    entries_seen: u64,
    declared: u64,
    pending: Vec<PendingLink>,
    sources: HashMap<LinkKey, PathBuf>,
    temps: Vec<tempfile::NamedTempFile>,
    unseen_selected: BTreeSet<String>,
    speculative_spool: u64,
    overflowed_links: HashSet<LinkKey>,
}

impl<'a> ExtractState<'a> {
    fn new(
        root: &'a safety::SafeRoot,
        options: &'a ExtractOptions,
        ctl: &'a JobCtl,
        archive_bytes: u64,
    ) -> ExtractState<'a> {
        let unseen_selected = match &options.selection {
            Selection::Paths(paths) => paths.clone(),
            Selection::All => BTreeSet::new(),
        };
        ExtractState {
            root,
            options,
            ctl,
            archive_bytes,
            report: ExtractReport::default(),
            entries_seen: 0,
            declared: 0,
            pending: Vec::new(),
            sources: HashMap::new(),
            temps: Vec::new(),
            unseen_selected,
            speculative_spool: 0,
            overflowed_links: HashSet::new(),
        }
    }

    fn check_limits(&mut self, entry: &RawEntry) -> Result<()> {
        self.entries_seen += 1;
        if self.entries_seen > self.options.limits.max_entries {
            return Err(Error::LimitExceeded(format!(
                "{} entries, limit {}",
                self.entries_seen, self.options.limits.max_entries
            )));
        }
        self.declared = self.declared.saturating_add(entry.size);
        if self.declared > self.options.limits.max_total_size {
            return Err(Error::LimitExceeded(format!(
                "declared {} bytes, limit {}",
                self.declared, self.options.limits.max_total_size
            )));
        }
        Ok(())
    }

    fn on_entry(&mut self, entry: &RawEntry, data: &mut dyn Read) -> Result<()> {
        self.check_limits(entry)?;
        self.unseen_selected.remove(&entry.path);
        if entry.kind == Kind::Other || entry.path.is_empty() {
            return Ok(());
        }
        let key = entry.link_key();
        let selected = self.options.selection.includes(&entry.path);
        if !selected {
            // Spool unselected hard-link content only when a selected placeholder already
            // waits for it, or when selected entries still lie ahead and may need it. The
            // speculative spooling is bounded by the output limit.
            if let Some(key) = key
                && entry.size > 0
            {
                let needed_now = self.pending.iter().any(|pending| pending.key == key);
                let may_need_later = !self.unseen_selected.is_empty()
                    && self.speculative_spool.saturating_add(entry.size)
                        <= self.options.limits.max_output_bytes;
                if needed_now || may_need_later {
                    let source = self.spool(data)?;
                    if !needed_now {
                        self.speculative_spool = self.speculative_spool.saturating_add(entry.size);
                    }
                    self.sources.entry(key).or_insert(source);
                } else if !self.unseen_selected.is_empty() {
                    // A selected placeholder may still need this content; report the limit
                    // instead of silently producing an empty file.
                    self.overflowed_links.insert(key);
                }
            }
            return Ok(());
        }
        let safe = match safety::validate(&entry.path) {
            Ok(path) => path,
            Err(_) => {
                self.report.unsafe_entries.push(entry.path.clone());
                return Ok(());
            }
        };
        if entry.kind == Kind::Dir {
            if !self.options.flatten {
                self.root.create_dir_all(&safe.parts)?;
            }
            self.report.dirs += 1;
            return Ok(());
        }
        let parts = if self.options.flatten {
            vec![safe.name().to_string()]
        } else {
            safe.parts.clone()
        };
        let Some(key) = key else {
            self.write_file(data, parts)?;
            return Ok(());
        };
        if entry.size == 0 {
            if let Some(source) = self.sources.get(&key).cloned() {
                let mut input = File::open(&source).map_err(|e| Error::io(&source, e))?;
                self.write_file(&mut input, parts)?;
            } else {
                self.pending.push(PendingLink { key, parts });
            }
            return Ok(());
        }
        // Keep the shared content in an immutable spool file: a later entry with the same
        // name (or a different hard-link group) must not change what the placeholders get.
        let source = self.spool(data)?;
        let mut input = File::open(&source).map_err(|e| Error::io(&source, e))?;
        self.write_file(&mut input, parts)?;
        self.sources.entry(key).or_insert(source);
        Ok(())
    }

    fn write_file(&mut self, reader: &mut dyn Read, parts: Vec<String>) -> Result<Option<PathBuf>> {
        let (file, written, path) = self.root.create_file(&parts, self.options.overwrite)?;
        match written {
            Written::Skipped => {
                self.report.skipped += 1;
                return Ok(None);
            }
            Written::Renamed => self.report.renamed += 1,
            Written::Created | Written::Replaced => {}
        }
        let mut out = file.expect("a written entry has a file");
        pump(
            reader,
            &mut out,
            self.ctl,
            &self.options.limits,
            self.archive_bytes,
            &mut self.report.bytes,
        )?;
        drop(out);
        self.report.files += 1;
        self.ctl.add_file();
        Ok(Some(path))
    }

    fn spool(&mut self, reader: &mut dyn Read) -> Result<PathBuf> {
        let mut temp =
            tempfile::NamedTempFile::new().map_err(|e| Error::io(std::env::temp_dir(), e))?;
        let mut written = 0u64;
        pump(
            reader,
            temp.as_file_mut(),
            self.ctl,
            &self.options.limits,
            self.archive_bytes,
            &mut written,
        )?;
        temp.as_file_mut()
            .flush()
            .map_err(|e| Error::io(temp.path(), e))?;
        let path = temp.path().to_path_buf();
        self.temps.push(temp);
        Ok(path)
    }

    fn finish(&mut self) -> Result<()> {
        let pending = std::mem::take(&mut self.pending);
        for link in pending {
            if let Some(source) = self.sources.get(&link.key).cloned() {
                let mut input = File::open(&source).map_err(|e| Error::io(&source, e))?;
                self.write_file(&mut input, link.parts)?;
            } else if self.overflowed_links.contains(&link.key) {
                return Err(Error::LimitExceeded(
                    "hard-link content exceeds the output limit".into(),
                ));
            } else {
                let mut empty = io::empty();
                self.write_file(&mut empty, link.parts)?;
            }
        }
        Ok(())
    }
}

/// Extracts a CPIO archive from an open stream.
pub(super) fn extract_reader<R: Read>(
    reader: R,
    dest: &Path,
    options: &ExtractOptions,
    ctl: &JobCtl,
    archive_bytes: u64,
    stripped: Option<&[StrippedEntry]>,
) -> Result<ExtractReport> {
    let root = safety::SafeRoot::new(dest)?;
    let mut state = ExtractState::new(&root, options, ctl, archive_bytes);
    let mut budget = DrainBudget::new(options.limits, archive_bytes);
    walk_reader(
        reader,
        Some(ctl),
        stripped,
        Some(&mut budget),
        |entry, data| state.on_entry(entry, data),
    )?;
    state.finish()?;
    let report = std::mem::take(&mut state.report);
    check_ratio(
        options.limits,
        archive_bytes,
        report.bytes.saturating_add(budget.skipped),
    )?;
    Ok(report)
}

/// Extracts a CPIO file.
pub(super) fn extract(
    path: &Path,
    dest: &Path,
    options: &ExtractOptions,
    ctl: &JobCtl,
) -> Result<ExtractReport> {
    let bytes = archive_size(path);
    let root = safety::SafeRoot::new(dest)?;
    let mut state = ExtractState::new(&root, options, ctl, bytes);
    let mut budget = DrainBudget::new(options.limits, bytes);
    walk_path(path, Some(ctl), Some(&mut budget), |entry, data| {
        state.on_entry(entry, data)
    })?;
    state.finish()?;
    let report = std::mem::take(&mut state.report);
    check_ratio(
        options.limits,
        bytes,
        report.bytes.saturating_add(budget.skipped),
    )?;
    Ok(report)
}

struct TestState<'a> {
    limits: Limits,
    ctl: &'a JobCtl,
    archive_bytes: u64,
    verify_crc: bool,
    report: TestReport,
    entries_seen: u64,
    declared: u64,
    written: u64,
    bad: Vec<String>,
    buf: Vec<u8>,
}

impl<'a> TestState<'a> {
    fn new(limits: Limits, ctl: &'a JobCtl, archive_bytes: u64, verify_crc: bool) -> TestState<'a> {
        TestState {
            limits,
            ctl,
            archive_bytes,
            verify_crc,
            report: TestReport::default(),
            entries_seen: 0,
            declared: 0,
            written: 0,
            bad: Vec::new(),
            buf: vec![0u8; BUFFER],
        }
    }

    fn on_entry(&mut self, entry: &RawEntry, data: &mut dyn Read) -> Result<()> {
        self.entries_seen += 1;
        if self.entries_seen > self.limits.max_entries {
            return Err(Error::LimitExceeded(format!(
                "{} entries, limit {}",
                self.entries_seen, self.limits.max_entries
            )));
        }
        self.declared = self.declared.saturating_add(entry.size);
        if self.declared > self.limits.max_total_size {
            return Err(Error::LimitExceeded(format!(
                "declared {} bytes, limit {}",
                self.declared, self.limits.max_total_size
            )));
        }
        if entry.kind != Kind::File {
            return Ok(());
        }
        let check = self.verify_crc && entry.variant.has_checksum();
        let mut sum = 0u32;
        let mut entry_bytes = 0u64;
        loop {
            self.ctl.check()?;
            let n = data.read(&mut self.buf).map_err(read_error)?;
            if n == 0 {
                break;
            }
            entry_bytes += n as u64;
            self.written = self.written.saturating_add(n as u64);
            self.limits
                .check_written(self.written, self.archive_bytes)?;
            self.ctl.add_bytes(n as u64);
            if check {
                for &byte in &self.buf[..n] {
                    sum = sum.wrapping_add(u32::from(byte));
                }
            }
        }
        if check && sum != entry.check {
            self.bad.push(entry.path.clone());
        } else {
            self.report.files += 1;
            self.report.bytes += entry_bytes;
        }
        self.ctl.add_file();
        Ok(())
    }

    fn finish(self) -> Result<TestReport> {
        if !self.bad.is_empty() {
            return Err(Error::Corrupt(format!(
                "CPIO checksum mismatch in {}",
                self.bad.join(", ")
            )));
        }
        Ok(self.report)
    }
}

/// Reads every entry of a CPIO archive from an open stream.
pub(super) fn test_reader<R: Read>(
    reader: R,
    limits: Limits,
    ctl: &JobCtl,
    archive_bytes: u64,
    stripped: Option<&[StrippedEntry]>,
) -> Result<TestReport> {
    test_reader_with(reader, limits, ctl, archive_bytes, stripped, true)
}

/// Like [`test_reader`], but does not check the optional additive checksum of a `070702`
/// header: RPM payloads carry the checksum field but ignore it.
pub(super) fn test_reader_unchecked<R: Read>(
    reader: R,
    limits: Limits,
    ctl: &JobCtl,
    archive_bytes: u64,
    stripped: Option<&[StrippedEntry]>,
) -> Result<TestReport> {
    test_reader_with(reader, limits, ctl, archive_bytes, stripped, false)
}

fn test_reader_with<R: Read>(
    reader: R,
    limits: Limits,
    ctl: &JobCtl,
    archive_bytes: u64,
    stripped: Option<&[StrippedEntry]>,
    verify_crc: bool,
) -> Result<TestReport> {
    let mut state = TestState::new(limits, ctl, archive_bytes, verify_crc);
    let mut budget = DrainBudget::new(limits, archive_bytes);
    walk_reader(
        reader,
        Some(ctl),
        stripped,
        Some(&mut budget),
        |entry, data| state.on_entry(entry, data),
    )?;
    let report = state.finish()?;
    check_ratio(
        limits,
        archive_bytes,
        report.bytes.saturating_add(budget.skipped),
    )?;
    Ok(report)
}

/// Reads every entry of a CPIO file.
pub(super) fn test(path: &Path, limits: Limits, ctl: &JobCtl) -> Result<TestReport> {
    let bytes = archive_size(path);
    let mut state = TestState::new(limits, ctl, bytes, true);
    let mut budget = DrainBudget::new(limits, bytes);
    walk_path(path, Some(ctl), Some(&mut budget), |entry, data| {
        state.on_entry(entry, data)
    })?;
    let report = state.finish()?;
    check_ratio(limits, bytes, report.bytes.saturating_add(budget.skipped))?;
    Ok(report)
}
