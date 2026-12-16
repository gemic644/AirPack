//! RPM packages: read-only listing, extraction and testing of the payload.
//!
//! An RPM file is a 96-byte lead, a signature header, a main header and a compressed CPIO
//! payload. Classic packages (and RPM 4 with `%_rpmformat 4`) use a regular `newc` CPIO
//! payload. RPM 6, and RPM 4 packages with files over 4 GiB, use the stripped CPIO variant
//! (`07070X`) whose entries reference the file list stored in the main header.

use std::collections::HashMap;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Cursor, Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use md5::Md5;
use sha1::Sha1;
use sha2::{Digest, Sha256, Sha512};

use super::compression::Compression;
use super::cpio_fmt::{self, StrippedEntry};
use super::{ExtractOptions, ExtractReport, FormatId, JobCtl, Limits, OpenOptions, TestReport};
use crate::checksum;
use crate::detect;
use crate::error::{Error, Result};
use crate::model::ArchiveInfo;

const LEAD_LEN: u64 = 96;
const LEAD_MAGIC: [u8; 4] = [0xed, 0xab, 0xee, 0xdb];
const HEADER_MAGIC: [u8; 4] = [0x8e, 0xad, 0xe8, 0x01];
const MAX_TAG_COUNT: u32 = 1_000_000;
const MAX_TAG_TEXT: usize = 64 * 1024;
const MAX_TAG_BIN: u64 = 1024;
const MAX_TAG_ARRAY_BYTES: u64 = 256 << 20;
const MAX_ARRAY_STRING: usize = 1 << 20;

const TAG_OLDFILENAMES: u32 = 1027;
const TAG_FILESIZES: u32 = 1028;
const TAG_FILEMODES: u32 = 1030;
const TAG_FILEMTIMES: u32 = 1034;
const TAG_FILELINKTOS: u32 = 1036;
const TAG_FILEFLAGS: u32 = 1037;
const TAG_FILEDEVICES: u32 = 1095;
const TAG_FILEINODES: u32 = 1096;
const TAG_DIRINDEXES: u32 = 1116;
const TAG_BASENAMES: u32 = 1117;
const TAG_DIRNAMES: u32 = 1118;
const TAG_PAYLOAD_FORMAT: u32 = 1124;
const TAG_PAYLOAD_COMPRESSOR: u32 = 1125;
const TAG_LONGFILESIZES: u32 = 5008;

const TAG_SHA1_HEADER: u32 = 269;
const TAG_SHA256_HEADER_OLD: u32 = 273;
const TAG_SHA256_HEADER_V6: u32 = 272;
const TAG_MD5: u32 = 1004;
const TAG_PAYLOAD_SHA256: u32 = 5092;
const TAG_PAYLOAD_SHA256_ALT: u32 = 5097;
const TAG_PAYLOAD_SHA512: u32 = 5121;

const TYPE_INT16: u32 = 3;
const TYPE_INT32: u32 = 4;
const TYPE_INT64: u32 = 5;
const TYPE_STRING: u32 = 6;
const TYPE_BIN: u32 = 7;
const TYPE_STRING_ARRAY: u32 = 8;
const TYPE_I18NSTRING: u32 = 9;

const GHOST_FLAG: u64 = 1 << 6;

#[derive(Debug, Clone, Copy)]
struct IndexEntry {
    tag: u32,
    kind: u32,
    offset: u32,
    count: u32,
}

struct Header {
    data_start: u64,
    data_end: u64,
    index: Vec<IndexEntry>,
}

impl Header {
    fn find(&self, tag: u32) -> Option<IndexEntry> {
        self.index.iter().copied().find(|entry| entry.tag == tag)
    }

    fn data_len(&self) -> u64 {
        self.data_end - self.data_start
    }
}

struct RpmPackage {
    file_len: u64,
    main: Header,
    main_offset: u64,
    payload_start: u64,
    payload_len: u64,
    format: Option<String>,
    compressor: Option<String>,
    sha1: Option<String>,
    sha256: Option<String>,
    md5: Option<Vec<u8>>,
    payload_sha256: Option<String>,
    payload_sha256_alt: Option<String>,
    payload_sha512: Option<String>,
}

fn read_full(file: &mut File, buf: &mut [u8], what: &str, path: &Path) -> Result<()> {
    file.read_exact(buf).map_err(|e| match e.kind() {
        io::ErrorKind::UnexpectedEof => Error::Corrupt(format!("RPM: truncated {what}")),
        _ => Error::io(path, e),
    })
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

fn parse_header(file: &mut File, offset: u64, file_len: u64, path: &Path) -> Result<Header> {
    file.seek(SeekFrom::Start(offset))
        .map_err(|e| Error::io(path, e))?;
    let mut intro = [0u8; 16];
    read_full(file, &mut intro, "header", path)?;
    if intro[..4] != HEADER_MAGIC {
        return Err(Error::Corrupt("RPM: bad header magic".into()));
    }
    let nindex = u32::from_be_bytes(intro[8..12].try_into().expect("4 bytes"));
    let hsize = u32::from_be_bytes(intro[12..16].try_into().expect("4 bytes"));
    if nindex > MAX_TAG_COUNT {
        return Err(Error::Corrupt(format!(
            "RPM: header declares {nindex} tags"
        )));
    }
    let index_bytes = u64::from(nindex) * 16;
    let data_start = offset
        .checked_add(16)
        .and_then(|value| value.checked_add(index_bytes))
        .ok_or_else(|| Error::Corrupt("RPM: header offset overflow".into()))?;
    let data_end = data_start
        .checked_add(u64::from(hsize))
        .ok_or_else(|| Error::Corrupt("RPM: header size overflow".into()))?;
    if data_end > file_len {
        return Err(Error::Corrupt(
            "RPM: header extends past the end of the file".into(),
        ));
    }
    let mut index = Vec::with_capacity(nindex as usize);
    let mut raw = [0u8; 16];
    for _ in 0..nindex {
        read_full(file, &mut raw, "header index", path)?;
        let tag = u32::from_be_bytes(raw[0..4].try_into().expect("4 bytes"));
        let kind = u32::from_be_bytes(raw[4..8].try_into().expect("4 bytes"));
        let tag_offset = u32::from_be_bytes(raw[8..12].try_into().expect("4 bytes"));
        let count = u32::from_be_bytes(raw[12..16].try_into().expect("4 bytes"));
        if u64::from(tag_offset) > u64::from(hsize) {
            return Err(Error::Corrupt(format!(
                "RPM: tag {tag} points outside its header"
            )));
        }
        index.push(IndexEntry {
            tag,
            kind,
            offset: tag_offset,
            count,
        });
    }
    Ok(Header {
        data_start,
        data_end,
        index,
    })
}

fn tag_data_bounds(header: &Header, entry: IndexEntry, len: u64, tag: u32) -> Result<(u64, u64)> {
    let start = u64::from(entry.offset);
    let end = start
        .checked_add(len)
        .ok_or_else(|| Error::Corrupt(format!("RPM: tag {tag} length overflow")))?;
    if start > header.data_len() || end > header.data_len() {
        return Err(Error::Corrupt(format!(
            "RPM: tag {tag} points outside its header"
        )));
    }
    Ok((start, end))
}

fn read_tag_string(
    file: &mut File,
    header: &Header,
    tag: u32,
    path: &Path,
) -> Result<Option<String>> {
    let Some(entry) = header.find(tag) else {
        return Ok(None);
    };
    if !matches!(
        entry.kind,
        TYPE_STRING | TYPE_STRING_ARRAY | TYPE_I18NSTRING
    ) {
        return Err(Error::Corrupt(format!(
            "RPM: tag {tag} has unexpected type {}",
            entry.kind
        )));
    }
    let data_len = header.data_len();
    let start = u64::from(entry.offset);
    if start >= data_len {
        return Err(Error::Corrupt(format!(
            "RPM: tag {tag} points outside its header"
        )));
    }
    let available = data_len - start;
    let len = available.min(MAX_TAG_TEXT as u64) as usize;
    file.seek(SeekFrom::Start(header.data_start + start))
        .map_err(|e| Error::io(path, e))?;
    let mut buf = vec![0u8; len];
    read_full(file, &mut buf, "header tag", path)?;
    let Some(end) = buf.iter().position(|&b| b == 0) else {
        if available > MAX_TAG_TEXT as u64 {
            return Err(Error::Corrupt(format!("RPM: tag {tag} string is too long")));
        }
        return Err(Error::Corrupt(format!(
            "RPM: tag {tag} string is not terminated"
        )));
    };
    Ok(Some(String::from_utf8_lossy(&buf[..end]).into_owned()))
}

fn read_tag_strings(
    file: &mut File,
    header: &Header,
    tag: u32,
    path: &Path,
) -> Result<Option<Vec<Vec<u8>>>> {
    let Some(entry) = header.find(tag) else {
        return Ok(None);
    };
    if !matches!(
        entry.kind,
        TYPE_STRING | TYPE_STRING_ARRAY | TYPE_I18NSTRING
    ) {
        return Err(Error::Corrupt(format!(
            "RPM: tag {tag} has unexpected type {}",
            entry.kind
        )));
    }
    let count = entry.count as usize;
    if count == 0 {
        return Ok(Some(Vec::new()));
    }
    let data_len = header.data_len();
    let start = u64::from(entry.offset);
    if start >= data_len {
        return Err(Error::Corrupt(format!(
            "RPM: tag {tag} points outside its header"
        )));
    }
    let available = data_len - start;
    if count as u64 > available {
        return Err(Error::Corrupt(format!(
            "RPM: tag {tag} string count exceeds its data"
        )));
    }
    file.seek(SeekFrom::Start(header.data_start + start))
        .map_err(|e| Error::io(path, e))?;
    let mut reader = BufReader::new(file.by_ref().take(available));
    let mut out = Vec::with_capacity(count.min(1_000_000));
    for _ in 0..count {
        let mut raw = Vec::new();
        let n = reader
            .by_ref()
            .take(MAX_ARRAY_STRING as u64 + 1)
            .read_until(0, &mut raw)
            .map_err(|e| Error::io(path, e))?;
        if n == 0 || raw.last() != Some(&0) {
            return Err(Error::Corrupt(format!(
                "RPM: tag {tag} has an unterminated string"
            )));
        }
        if raw.len() > MAX_ARRAY_STRING {
            return Err(Error::Corrupt(format!("RPM: tag {tag} string is too long")));
        }
        raw.pop();
        out.push(raw);
    }
    Ok(Some(out))
}

fn read_tag_ints(
    file: &mut File,
    header: &Header,
    tag: u32,
    expected_kind: u32,
    width: u64,
    path: &Path,
) -> Result<Option<Vec<u64>>> {
    let Some(entry) = header.find(tag) else {
        return Ok(None);
    };
    if entry.kind != expected_kind {
        return Err(Error::Corrupt(format!(
            "RPM: tag {tag} has unexpected type {}",
            entry.kind
        )));
    }
    let len = u64::from(entry.count)
        .checked_mul(width)
        .ok_or_else(|| Error::Corrupt(format!("RPM: tag {tag} length overflow")))?;
    if len > MAX_TAG_ARRAY_BYTES {
        return Err(Error::Corrupt(format!("RPM: tag {tag} is too large")));
    }
    let (start, _) = tag_data_bounds(header, entry, len, tag)?;
    file.seek(SeekFrom::Start(header.data_start + start))
        .map_err(|e| Error::io(path, e))?;
    let mut raw = vec![0u8; len as usize];
    read_full(file, &mut raw, "header tag", path)?;
    let mut out = Vec::with_capacity(entry.count as usize);
    for chunk in raw.chunks_exact(width as usize) {
        let value = match width {
            2 => u64::from(u16::from_be_bytes([chunk[0], chunk[1]])),
            4 => u64::from(u32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]])),
            8 => u64::from_be_bytes(chunk.try_into().expect("8 bytes")),
            _ => unreachable!("supported integer widths"),
        };
        out.push(value);
    }
    Ok(Some(out))
}

fn read_tag_bin(
    file: &mut File,
    header: &Header,
    tag: u32,
    path: &Path,
) -> Result<Option<Vec<u8>>> {
    let Some(entry) = header.find(tag) else {
        return Ok(None);
    };
    if entry.kind != TYPE_BIN {
        return Err(Error::Corrupt(format!(
            "RPM: tag {tag} has unexpected type {}",
            entry.kind
        )));
    }
    let len = u64::from(entry.count);
    if len > MAX_TAG_BIN {
        return Err(Error::Corrupt(format!(
            "RPM: tag {tag} binary value is too large"
        )));
    }
    let (start, _) = tag_data_bounds(header, entry, len, tag)?;
    file.seek(SeekFrom::Start(header.data_start + start))
        .map_err(|e| Error::io(path, e))?;
    let mut buf = vec![0u8; len as usize];
    read_full(file, &mut buf, "header tag", path)?;
    Ok(Some(buf))
}

fn parse(path: &Path) -> Result<RpmPackage> {
    let mut file = File::open(path).map_err(|e| Error::io(path, e))?;
    let file_len = file.metadata().map_err(|e| Error::io(path, e))?.len();
    if file_len >= 4 {
        let mut mark = [0u8; 4];
        read_full(&mut file, &mut mark, "lead", path)?;
        if &mark == b"drpm" {
            return Err(Error::NotSupported(
                "delta RPM packages are not supported".into(),
            ));
        }
    }
    if file_len < LEAD_LEN {
        return Err(Error::Corrupt(
            "RPM: file is shorter than the package lead".into(),
        ));
    }
    file.seek(SeekFrom::Start(0))
        .map_err(|e| Error::io(path, e))?;
    let mut lead = [0u8; 8];
    read_full(&mut file, &mut lead, "lead", path)?;
    if lead[..4] != LEAD_MAGIC {
        return Err(Error::Corrupt("RPM: bad lead magic".into()));
    }
    let signature = parse_header(&mut file, LEAD_LEN, file_len, path)?;
    let main_offset = signature
        .data_end
        .checked_add(7)
        .map(|value| value & !7)
        .ok_or_else(|| Error::Corrupt("RPM: header offset overflow".into()))?;
    if main_offset >= file_len {
        return Err(Error::Corrupt("RPM: missing main header".into()));
    }
    let main = parse_header(&mut file, main_offset, file_len, path)?;
    let payload_start = main.data_end;
    let payload_len = file_len - payload_start;
    let format = read_tag_string(&mut file, &main, TAG_PAYLOAD_FORMAT, path)?;
    let compressor = read_tag_string(&mut file, &main, TAG_PAYLOAD_COMPRESSOR, path)?;
    let sha1 = read_tag_string(&mut file, &signature, TAG_SHA1_HEADER, path)?;
    let sha256 = match read_tag_string(&mut file, &signature, TAG_SHA256_HEADER_OLD, path)? {
        Some(value) => Some(value),
        None => read_tag_string(&mut file, &signature, TAG_SHA256_HEADER_V6, path)?,
    };
    let md5 = read_tag_bin(&mut file, &signature, TAG_MD5, path)?;
    let payload_sha256 = read_tag_string(&mut file, &main, TAG_PAYLOAD_SHA256, path)?;
    let payload_sha256_alt = read_tag_string(&mut file, &main, TAG_PAYLOAD_SHA256_ALT, path)?;
    let payload_sha512 = read_tag_string(&mut file, &main, TAG_PAYLOAD_SHA512, path)?;
    Ok(RpmPackage {
        file_len,
        main,
        main_offset,
        payload_start,
        payload_len,
        format,
        compressor,
        sha1,
        sha256,
        md5,
        payload_sha256,
        payload_sha256_alt,
        payload_sha512,
    })
}

fn choose_compression(tag: Option<&str>, head: &[u8]) -> Result<Option<Compression>> {
    if let Some(compression) = Compression::from_magic(head) {
        return Ok(Some(compression));
    }
    if detect::is_cpio_header(head) || head.starts_with(b"07070X") {
        return Ok(None);
    }
    if let Some(name) = tag {
        let name = name.trim();
        if name.is_empty()
            || name.eq_ignore_ascii_case("none")
            || name.eq_ignore_ascii_case("ufdio")
        {
            return Ok(None);
        }
        if let Some(compression) = Compression::from_name(name) {
            return Ok(Some(compression));
        }
        return Err(Error::NotSupported(format!(
            "RPM payload compressor {name:?} is not supported"
        )));
    }
    Err(Error::Corrupt("RPM: payload is not a CPIO stream".into()))
}

fn payload_decoder(path: &Path, package: &RpmPackage) -> Result<Box<dyn Read>> {
    if let Some(format) = &package.format
        && !format.is_empty()
        && !format.eq_ignore_ascii_case("cpio")
    {
        return Err(Error::NotSupported(format!(
            "RPM payload format {format:?} is not supported"
        )));
    }
    if package.payload_len == 0 {
        return Ok(Box::new(io::empty()));
    }
    let mut file = File::open(path).map_err(|e| Error::io(path, e))?;
    file.seek(SeekFrom::Start(package.payload_start))
        .map_err(|e| Error::io(path, e))?;
    let mut head = [0u8; 8];
    let n = read_up_to(&mut file, &mut head).map_err(|e| Error::io(path, e))?;
    let compression = choose_compression(package.compressor.as_deref(), &head[..n])?;
    file.seek(SeekFrom::Start(package.payload_start))
        .map_err(|e| Error::io(path, e))?;
    let payload = file.take(package.payload_len);
    match compression {
        Some(compression) => compression
            .decoder(payload)
            .map_err(|e| Error::Corrupt(format!("RPM: {e}"))),
        None => Ok(Box::new(payload)),
    }
}

/// Peeks at the decompressed payload to tell standard CPIO from the stripped RPM variant,
/// then puts the peeked bytes back in front of the stream.
fn finish_payload(mut decoder: Box<dyn Read>, path: &Path) -> Result<(Box<dyn Read>, bool)> {
    let mut prefix = [0u8; 6];
    let n = read_up_to(&mut decoder, &mut prefix).map_err(|e| match e.kind() {
        io::ErrorKind::InvalidData
        | io::ErrorKind::InvalidInput
        | io::ErrorKind::UnexpectedEof
        | io::ErrorKind::Other => Error::Corrupt(format!("RPM payload: {e}")),
        _ => Error::io(path, e),
    })?;
    let head = &prefix[..n];
    let stripped = head.starts_with(b"07070X");
    let reader: Box<dyn Read> = Box::new(Cursor::new(head.to_vec()).chain(decoder));
    Ok((reader, stripped))
}

fn open_payload(path: &Path, package: &RpmPackage) -> Result<(Box<dyn Read>, bool)> {
    let decoder = payload_decoder(path, package)?;
    finish_payload(decoder, path)
}

fn unix_time(secs: u64) -> Option<SystemTime> {
    SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(secs))
}

/// Builds the file table a stripped CPIO payload (`07070X`) refers to by index.
fn build_stripped_table(
    file: &mut File,
    package: &RpmPackage,
    path: &Path,
) -> Result<Vec<StrippedEntry>> {
    let header = &package.main;
    let paths = {
        let dir_indexes = read_tag_ints(file, header, TAG_DIRINDEXES, TYPE_INT32, 4, path)?;
        let basenames = read_tag_strings(file, header, TAG_BASENAMES, path)?;
        let dirnames = read_tag_strings(file, header, TAG_DIRNAMES, path)?;
        match (dir_indexes, basenames, dirnames) {
            (Some(indexes), Some(basenames), Some(dirnames)) => {
                let mut out = Vec::with_capacity(indexes.len());
                if basenames.len() < indexes.len() {
                    return Err(Error::Corrupt(
                        "RPM: file name tables have different lengths".into(),
                    ));
                }
                for (i, &index) in indexes.iter().enumerate() {
                    let dir = dirnames.get(index as usize).ok_or_else(|| {
                        Error::Corrupt("RPM: directory index is out of range".into())
                    })?;
                    let dir = String::from_utf8_lossy(dir);
                    let base = String::from_utf8_lossy(&basenames[i]);
                    out.push(format!("{dir}{base}"));
                }
                out
            }
            _ => {
                let old = read_tag_strings(file, header, TAG_OLDFILENAMES, path)?;
                match old {
                    Some(names) => names
                        .iter()
                        .map(|name| String::from_utf8_lossy(name).into_owned())
                        .collect(),
                    None => {
                        return Err(Error::Corrupt(
                            "RPM: stripped payload has no file names".into(),
                        ));
                    }
                }
            }
        }
    };
    let count = paths.len();
    if count == 0 {
        return Ok(Vec::new());
    }
    let modes = read_tag_ints(file, header, TAG_FILEMODES, TYPE_INT16, 2, path)?
        .ok_or_else(|| Error::Corrupt("RPM: stripped payload has no file modes".into()))?;
    if modes.len() < count {
        return Err(Error::Corrupt(
            "RPM: file mode table is shorter than the file list".into(),
        ));
    }
    let sizes = match read_tag_ints(file, header, TAG_LONGFILESIZES, TYPE_INT64, 8, path)? {
        Some(sizes) => sizes,
        None => read_tag_ints(file, header, TAG_FILESIZES, TYPE_INT32, 4, path)?
            .ok_or_else(|| Error::Corrupt("RPM: stripped payload has no file sizes".into()))?,
    };
    if sizes.len() < count {
        return Err(Error::Corrupt(
            "RPM: file size table is shorter than the file list".into(),
        ));
    }
    let mtimes =
        read_tag_ints(file, header, TAG_FILEMTIMES, TYPE_INT32, 4, path)?.unwrap_or_default();
    let flags =
        read_tag_ints(file, header, TAG_FILEFLAGS, TYPE_INT32, 4, path)?.unwrap_or_default();
    let linktos = read_tag_strings(file, header, TAG_FILELINKTOS, path)?.unwrap_or_default();
    let devices =
        read_tag_ints(file, header, TAG_FILEDEVICES, TYPE_INT32, 4, path)?.unwrap_or_default();
    let inodes =
        read_tag_ints(file, header, TAG_FILEINODES, TYPE_INT32, 4, path)?.unwrap_or_default();

    let mut groups: HashMap<(u64, u64), Vec<usize>> = HashMap::new();
    for (i, &mode) in modes.iter().enumerate().take(count) {
        let ghost = flags.get(i).copied().unwrap_or(0) & GHOST_FLAG != 0;
        let ino = inodes.get(i).copied().unwrap_or(0);
        if mode & 0o170000 == 0o100000 && !ghost && ino > 0 {
            let dev = devices.get(i).copied().unwrap_or(0);
            groups.entry((dev, ino)).or_default().push(i);
        }
    }
    let mut nlinks = vec![1u32; count];
    let mut last_link = vec![false; count];
    let mut linked = vec![false; count];
    for members in groups.values() {
        if members.len() <= 1 {
            continue;
        }
        let last = *members.last().expect("non-empty group");
        for &i in members {
            nlinks[i] = members.len() as u32;
            linked[i] = true;
        }
        last_link[last] = true;
    }

    let mut table = Vec::with_capacity(count);
    for i in 0..count {
        let raw_path = &paths[i];
        let path = if raw_path.starts_with('/') {
            format!(".{raw_path}")
        } else {
            raw_path.clone()
        };
        let mode = modes[i] as u32;
        let ftype = mode & 0o170000;
        let mut stream_size = 0u64;
        if ftype == 0o120000 {
            stream_size = linktos
                .get(i)
                .map_or(sizes[i], |target| target.len() as u64);
        } else if ftype == 0o100000 && (!linked[i] || last_link[i]) {
            stream_size = sizes[i];
        }
        let mtime = mtimes.get(i).copied().and_then(unix_time);
        let dev = devices.get(i).copied().unwrap_or(0);
        let ino = if linked[i] {
            inodes.get(i).copied().unwrap_or(0)
        } else {
            0
        };
        table.push(StrippedEntry {
            path,
            mode,
            size: stream_size,
            mtime,
            ino,
            dev,
            nlink: nlinks[i],
        });
    }
    Ok(table)
}

fn stripped_table(
    path: &Path,
    package: &RpmPackage,
    stripped: bool,
) -> Result<Option<Vec<StrippedEntry>>> {
    if !stripped {
        return Ok(None);
    }
    let mut file = File::open(path).map_err(|e| Error::io(path, e))?;
    Ok(Some(build_stripped_table(&mut file, package, path)?))
}

fn verify_digests(path: &Path, package: &RpmPackage, ctl: &JobCtl) -> Result<()> {
    let need_header = package.sha1.is_some() || package.sha256.is_some();
    let need_md5 = package.md5.is_some();
    let need_payload = package.payload_sha256.is_some() || package.payload_sha512.is_some();
    if !need_header && !need_md5 && !need_payload {
        return Ok(());
    }
    let header_len = package.main.data_end - package.main_offset;
    let total_len = if need_md5 || need_payload {
        package.file_len - package.main_offset
    } else {
        header_len
    };
    let mut file = File::open(path).map_err(|e| Error::io(path, e))?;
    file.seek(SeekFrom::Start(package.main_offset))
        .map_err(|e| Error::io(path, e))?;
    let mut md5 = Md5::new();
    let mut sha1 = Sha1::new();
    let mut sha256 = Sha256::new();
    let mut payload_sha256 = Sha256::new();
    let mut payload_sha512 = Sha512::new();
    let mut buf = vec![0u8; 64 * 1024];
    let mut done = 0u64;
    while done < total_len {
        ctl.check()?;
        let want = usize::try_from((total_len - done).min(buf.len() as u64))
            .expect("bounded by the buffer length");
        let n = file
            .read(&mut buf[..want])
            .map_err(|e| Error::io(path, e))?;
        if n == 0 {
            return Err(Error::Corrupt(
                "RPM: file ended before its digest could be verified".into(),
            ));
        }
        if need_md5 {
            md5.update(&buf[..n]);
        }
        if need_header {
            let header_part = if done < header_len {
                usize::try_from((header_len - done).min(n as u64))
                    .expect("bounded by the read length")
            } else {
                0
            };
            sha1.update(&buf[..header_part]);
            sha256.update(&buf[..header_part]);
        }
        if need_payload {
            let absolute = package.main_offset + done;
            let skip = if absolute + n as u64 <= package.payload_start {
                n
            } else if absolute >= package.payload_start {
                0
            } else {
                (package.payload_start - absolute) as usize
            };
            payload_sha256.update(&buf[skip..n]);
            payload_sha512.update(&buf[skip..n]);
        }
        done += n as u64;
    }
    if let Some(expected) = &package.sha256 {
        let actual = checksum::hex(sha256.finalize());
        if !actual.eq_ignore_ascii_case(expected.trim()) {
            return Err(Error::Corrupt("RPM: SHA-256 header digest mismatch".into()));
        }
    }
    if let Some(expected) = &package.sha1 {
        let actual = checksum::hex(sha1.finalize());
        if !actual.eq_ignore_ascii_case(expected.trim()) {
            return Err(Error::Corrupt("RPM: SHA-1 header digest mismatch".into()));
        }
    }
    if let Some(expected) = &package.md5 {
        let actual = md5.finalize();
        if actual.as_slice() != expected.as_slice() {
            return Err(Error::Corrupt("RPM: MD5 digest mismatch".into()));
        }
    }
    if let Some(expected) = &package.payload_sha256 {
        let actual = checksum::hex(payload_sha256.finalize());
        if !actual.eq_ignore_ascii_case(expected.trim()) {
            return Err(Error::Corrupt("RPM: payload SHA-256 mismatch".into()));
        }
    }
    if let Some(expected) = &package.payload_sha512 {
        let actual = checksum::hex(payload_sha512.finalize());
        if !actual.eq_ignore_ascii_case(expected.trim()) {
            return Err(Error::Corrupt("RPM: payload SHA-512 mismatch".into()));
        }
    }
    Ok(())
}

struct HashingReader {
    inner: Box<dyn Read>,
    sha256: Arc<Mutex<Sha256>>,
}

impl Read for HashingReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        if n > 0 {
            self.sha256
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .update(&buf[..n]);
        }
        Ok(n)
    }
}

/// Lists an RPM package's payload entries.
pub(super) fn list(path: &Path) -> Result<ArchiveInfo> {
    let package = parse(path)?;
    if package.payload_len == 0 {
        return Ok(ArchiveInfo {
            format: FormatId::Rpm,
            entries: Vec::new(),
            duplicate_names: false,
        });
    }
    let (reader, stripped) = open_payload(path, &package)?;
    let table = stripped_table(path, &package, stripped)?;
    cpio_fmt::list_reader(reader, FormatId::Rpm, table.as_deref())
}

/// Extracts an RPM package's payload entries.
pub(super) fn extract(
    path: &Path,
    dest: &Path,
    options: &ExtractOptions,
    ctl: &JobCtl,
) -> Result<ExtractReport> {
    let package = parse(path)?;
    if package.payload_len == 0 {
        let _root = crate::safety::SafeRoot::new(dest)?;
        return Ok(ExtractReport::default());
    }
    let (reader, stripped) = open_payload(path, &package)?;
    let table = stripped_table(path, &package, stripped)?;
    cpio_fmt::extract_reader(
        reader,
        dest,
        options,
        ctl,
        package.payload_len,
        table.as_deref(),
    )
}

/// Reads the payload and verifies the header and payload digests.
pub(super) fn test(
    path: &Path,
    _options: &OpenOptions,
    limits: Limits,
    ctl: &JobCtl,
) -> Result<TestReport> {
    let package = parse(path)?;
    verify_digests(path, &package, ctl)?;
    if package.payload_len == 0 {
        if let Some(expected) = &package.payload_sha256_alt {
            let actual = checksum::hex(Sha256::new().finalize());
            if !actual.eq_ignore_ascii_case(expected.trim()) {
                return Err(Error::Corrupt(
                    "RPM: uncompressed payload SHA-256 mismatch".into(),
                ));
            }
        }
        return Ok(TestReport::default());
    }
    let decoder = payload_decoder(path, &package)?;
    let uncompressed_hash = package
        .payload_sha256_alt
        .as_ref()
        .map(|_| Arc::new(Mutex::new(Sha256::new())));
    let decoder: Box<dyn Read> = match &uncompressed_hash {
        Some(hash) => Box::new(HashingReader {
            inner: decoder,
            sha256: hash.clone(),
        }),
        None => decoder,
    };
    let (reader, stripped) = finish_payload(decoder, path)?;
    let table = stripped_table(path, &package, stripped)?;
    let report = cpio_fmt::test_reader_unchecked(
        reader,
        limits,
        ctl,
        package.payload_len,
        table.as_deref(),
    )?;
    if let (Some(expected), Some(hash)) = (&package.payload_sha256_alt, &uncompressed_hash) {
        let mut hasher = hash.lock().unwrap_or_else(|e| e.into_inner());
        let actual = checksum::hex(hasher.finalize_reset());
        if !actual.eq_ignore_ascii_case(expected.trim()) {
            return Err(Error::Corrupt(
                "RPM: uncompressed payload SHA-256 mismatch".into(),
            ));
        }
    }
    Ok(report)
}
