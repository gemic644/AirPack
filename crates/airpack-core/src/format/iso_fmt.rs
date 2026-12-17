//! ISO 9660 images: listing, extraction and testing. Read-only.

use std::cell::Cell;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::time::SystemTime;

use super::{
    Entry, ExtractOptions, ExtractReport, FormatId, JobCtl, Limits, TestReport, archive_size, pump,
};
use crate::error::{Error, Result};
use crate::model::ArchiveInfo;
use crate::safety::{self, Written};
use crate::time::{self, Civil};

const SECTOR: u64 = 2048;
const MAX_DIR_DEPTH: usize = 512;
/// The most records a walk may visit. A directory that points back at one of its ancestors
/// repeats its records until the depth limit stops it; this bounds the work and the memory.
const MAX_RECORDS: u64 = 5_000_000;

fn corrupt(message: &str) -> Error {
    Error::Corrupt(format!("ISO: {message}"))
}

/// Strips the `;1` version suffix and the trailing dot ISO writers add.
fn clean_name(identifier: &str) -> String {
    let base = identifier.split(';').next().unwrap_or(identifier);
    base.trim_end_matches('.').to_string()
}

fn join(prefix: &str, name: &str) -> String {
    if prefix.is_empty() {
        name.to_string()
    } else {
        format!("{prefix}/{name}")
    }
}

#[derive(Debug, Clone)]
struct Record {
    extent: u32,
    ext_attr_len: u8,
    size: u32,
    is_dir: bool,
    name: String,
    mtime: Option<SystemTime>,
}

struct Iso {
    file: File,
    root: Record,
}

fn both_u32(bytes: &[u8], offset: usize) -> Option<u32> {
    let le: [u8; 4] = bytes.get(offset..offset.checked_add(4)?)?.try_into().ok()?;
    let be: [u8; 4] = bytes
        .get(offset.checked_add(4)?..offset.checked_add(8)?)?
        .try_into()
        .ok()?;
    let le = u32::from_le_bytes(le);
    (le == u32::from_be_bytes(be)).then_some(le)
}

fn both_u16(bytes: &[u8], offset: usize) -> Option<u16> {
    let le: [u8; 2] = bytes.get(offset..offset.checked_add(2)?)?.try_into().ok()?;
    let be: [u8; 2] = bytes
        .get(offset.checked_add(2)?..offset.checked_add(4)?)?
        .try_into()
        .ok()?;
    let le = u16::from_le_bytes(le);
    (le == u16::from_be_bytes(be)).then_some(le)
}

fn is_leap(year: i32) -> bool {
    year % 4 == 0 && (year % 100 != 0 || year % 400 == 0)
}

/// Parses a directory record's 7-byte date, or returns None when a field is impossible.
fn record_time(bytes: &[u8]) -> Option<SystemTime> {
    let year = 1900 + i32::from(*bytes.first()?);
    let month = u32::from(*bytes.get(1)?);
    let day = u32::from(*bytes.get(2)?);
    let hour = u32::from(*bytes.get(3)?);
    let minute = u32::from(*bytes.get(4)?);
    let second = u32::from(*bytes.get(5)?);
    let offset = i8::from_ne_bytes([*bytes.get(6)?]);
    if !(1..=12).contains(&month) || hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    let max_day = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap(year) => 29,
        2 => 28,
        _ => return None,
    };
    if day == 0 || day > max_day {
        return None;
    }
    if !(-48..=52).contains(&offset) {
        return None;
    }
    let local = Civil {
        year,
        month,
        day,
        hour,
        minute,
        second,
    }
    .to_unix();
    let utc = local.checked_sub(i64::from(offset) * 900)?;
    time::from_unix_parts(utc, 0)
}

fn parse_record(bytes: &[u8]) -> Result<Record> {
    let length = usize::from(*bytes.first().ok_or_else(|| corrupt("empty record"))?);
    if length < 34 || bytes.len() < length {
        return Err(corrupt("invalid directory record length"));
    }
    let record = bytes.get(..length).ok_or_else(|| corrupt("short record"))?;
    let ext_attr_len = *record.get(1).ok_or_else(|| corrupt("short record"))?;
    let extent = both_u32(record, 2).ok_or_else(|| corrupt("bad extent location"))?;
    let size = both_u32(record, 10).ok_or_else(|| corrupt("bad extent length"))?;
    let date = record.get(18..25).ok_or_else(|| corrupt("short record"))?;
    let flags = *record.get(25).ok_or_else(|| corrupt("short record"))?;
    let id_len = usize::from(*record.get(32).ok_or_else(|| corrupt("short record"))?);
    if id_len == 0 {
        return Err(corrupt("empty entry identifier"));
    }
    let end = 33usize
        .checked_add(id_len)
        .ok_or_else(|| corrupt("entry identifier overflow"))?;
    let identifier = record
        .get(33..end)
        .ok_or_else(|| corrupt("identifier outside record"))?;
    let name = match identifier {
        [0] => ".".to_string(),
        [1] => "..".to_string(),
        _ => {
            let text =
                std::str::from_utf8(identifier).map_err(|_| corrupt("non-UTF-8 entry name"))?;
            clean_name(text)
        }
    };
    if name.is_empty() {
        return Err(corrupt("empty entry name"));
    }
    Ok(Record {
        extent,
        ext_attr_len,
        size,
        is_dir: flags & 0x02 != 0,
        name,
        mtime: record_time(date),
    })
}

fn read_at(file: &mut File, offset: u64, buf: &mut [u8]) -> Result<()> {
    file.seek(SeekFrom::Start(offset))
        .map_err(|e| corrupt(&format!("{e}")))?;
    file.read_exact(buf).map_err(|e| {
        if e.kind() == std::io::ErrorKind::UnexpectedEof {
            corrupt("truncated image")
        } else {
            Error::io("<archive>", e)
        }
    })
}

fn open(path: &Path) -> Result<Iso> {
    let mut file = File::open(path).map_err(|e| Error::io(path, e))?;
    let mut lba = 16u64;
    let mut root = None;
    loop {
        if lba > 16 + 1024 {
            return Err(corrupt("volume descriptors do not end"));
        }
        let offset = lba
            .checked_mul(SECTOR)
            .ok_or_else(|| corrupt("volume descriptor offset overflow"))?;
        let mut sector = [0u8; SECTOR as usize];
        read_at(&mut file, offset, &mut sector)?;
        if sector.get(1..6) != Some(&b"CD001"[..]) {
            return Err(corrupt("bad volume descriptor"));
        }
        let descriptor_type = *sector.first().ok_or_else(|| corrupt("short sector"))?;
        match descriptor_type {
            1 => {
                let block_size =
                    both_u16(&sector, 128).ok_or_else(|| corrupt("invalid logical block size"))?;
                if block_size != 2048 {
                    return Err(corrupt("unsupported logical block size"));
                }
                let root_len = usize::from(
                    *sector
                        .get(156)
                        .ok_or_else(|| corrupt("short volume descriptor"))?,
                );
                let root_end = 156usize
                    .checked_add(root_len)
                    .ok_or_else(|| corrupt("root record overflow"))?;
                let root_bytes = sector
                    .get(156..root_end)
                    .ok_or_else(|| corrupt("root record outside sector"))?;
                let record = parse_record(root_bytes)?;
                if !record.is_dir {
                    return Err(corrupt("root record is not a directory"));
                }
                root = Some(record);
            }
            255 => break,
            _ => {}
        }
        lba = lba
            .checked_add(1)
            .ok_or_else(|| corrupt("volume descriptor overflow"))?;
    }
    let root = root.ok_or_else(|| corrupt("no primary volume descriptor"))?;
    Ok(Iso { file, root })
}

fn walk_dir(
    file: &mut File,
    dir: &Record,
    ctl: Option<&JobCtl>,
    walked: &Walked,
    mut on_entry: impl FnMut(&mut File, &Record) -> Result<()>,
    depth: usize,
) -> Result<()> {
    if depth > MAX_DIR_DEPTH {
        return Err(corrupt("directory nesting too deep"));
    }
    let start_lba = u64::from(dir.extent)
        .checked_add(u64::from(dir.ext_attr_len))
        .ok_or_else(|| corrupt("directory offset overflow"))?;
    let start = start_lba
        .checked_mul(SECTOR)
        .ok_or_else(|| corrupt("directory offset overflow"))?;
    let blocks = u64::from(dir.size).div_ceil(SECTOR);
    let mut block = [0u8; SECTOR as usize];
    for block_index in 0..blocks {
        if let Some(ctl) = ctl {
            ctl.check()?;
        }
        let offset = block_index
            .checked_mul(SECTOR)
            .and_then(|delta| start.checked_add(delta))
            .ok_or_else(|| corrupt("directory offset overflow"))?;
        read_at(file, offset, &mut block)?;
        let mut pos = 0usize;
        while pos < block.len() {
            let Some(&len_byte) = block.get(pos) else {
                break;
            };
            let len = usize::from(len_byte);
            if len == 0 {
                break;
            }
            if len < 34 {
                return Err(corrupt("invalid directory record length"));
            }
            let end = pos
                .checked_add(len)
                .filter(|end| *end <= block.len())
                .ok_or_else(|| corrupt("directory record crosses a sector"))?;
            let bytes = block
                .get(pos..end)
                .ok_or_else(|| corrupt("directory record outside sector"))?;
            let record = parse_record(bytes)?;
            pos = end;
            if record.name == "." || record.name == ".." {
                continue;
            }
            walked.records.set(walked.records.get().saturating_add(1));
            if walked.records.get() > MAX_RECORDS {
                return Err(corrupt("too many directory records"));
            }
            on_entry(file, &record)?;
        }
    }
    Ok(())
}

fn list_dir(
    file: &mut File,
    dir: &Record,
    prefix: &str,
    out: &mut Vec<Entry>,
    walked: &Walked,
    depth: usize,
) -> Result<()> {
    walk_dir(
        file,
        dir,
        None,
        walked,
        |file, record| {
            let path = join(prefix, &record.name);
            if record.is_dir {
                let mut entry = Entry::dir(path.clone());
                entry.mtime = record.mtime;
                entry.mtime_zone_known = entry.mtime.is_some();
                out.push(entry);
                list_dir(file, record, &path, out, walked, depth + 1)?;
            } else {
                let mut entry = Entry::file(path, u64::from(record.size));
                entry.mtime = record.mtime;
                entry.mtime_zone_known = entry.mtime.is_some();
                entry.method = Some("ISO".into());
                out.push(entry);
            }
            Ok(())
        },
        depth,
    )
}

/// Lists an ISO image.
pub(super) fn list(path: &Path) -> Result<ArchiveInfo> {
    let mut iso = open(path)?;
    let root = iso.root.clone();
    let mut entries = Vec::new();
    let walked = Walked::default();
    list_dir(&mut iso.file, &root, "", &mut entries, &walked, 0)?;
    Ok(ArchiveInfo {
        format: FormatId::Iso,
        entries,
        duplicate_names: false,
    })
}

/// Counts the records a walk has visited. The walks recurse through callbacks that share
/// this, so it is counted through a `Cell` rather than borrowed mutably.
#[derive(Default)]
struct Walked {
    records: Cell<u64>,
}

struct ExtractCtx<'a> {
    root: &'a safety::SafeRoot,
    options: &'a ExtractOptions,
    ctl: &'a JobCtl,
    archive_bytes: u64,
    report: ExtractReport,
    walked: &'a Walked,
}

fn data_offset(record: &Record) -> Option<u64> {
    let lba = u64::from(record.extent).checked_add(u64::from(record.ext_attr_len))?;
    lba.checked_mul(SECTOR)
}

fn extract_dir(
    file: &mut File,
    dir: &Record,
    prefix: &str,
    ctx: &mut ExtractCtx<'_>,
    depth: usize,
) -> Result<()> {
    let ctl = ctx.ctl;
    walk_dir(
        file,
        dir,
        Some(ctl),
        ctx.walked,
        |file, record| {
            ctl.check()?;
            let path = join(prefix, &record.name);
            if record.is_dir {
                if !ctx.options.flatten {
                    match safety::validate(&path) {
                        Ok(safe) => {
                            ctx.root.create_dir_all(&safe.parts)?;
                        }
                        Err(_) => {
                            ctx.report.unsafe_entries.push(path.clone());
                        }
                    }
                }
                ctx.report.dirs += 1;
                extract_dir(file, record, &path, ctx, depth + 1)?;
                return Ok(());
            }
            if !ctx.options.selection.includes(&path) {
                return Ok(());
            }
            let safe = match safety::validate(&path) {
                Ok(p) => p,
                Err(_) => {
                    ctx.report.unsafe_entries.push(path);
                    return Ok(());
                }
            };
            let parts = if ctx.options.flatten {
                vec![safe.name().to_string()]
            } else {
                safe.parts.clone()
            };
            let (out_file, written, _) = ctx.root.create_file(&parts, ctx.options.overwrite)?;
            match written {
                Written::Skipped => {
                    ctx.report.skipped += 1;
                    return Ok(());
                }
                Written::Renamed => ctx.report.renamed += 1,
                Written::Created | Written::Replaced => {}
            }
            let mut out = out_file.expect("a written entry has a file");
            let offset = data_offset(record).ok_or_else(|| corrupt("entry offset overflow"))?;
            file.seek(SeekFrom::Start(offset))
                .map_err(|e| corrupt(&format!("{e}")))?;
            let mut reader = (&mut *file).take(u64::from(record.size));
            pump(
                &mut reader,
                &mut out,
                ctx.ctl,
                &ctx.options.limits,
                ctx.archive_bytes,
                &mut ctx.report.bytes,
            )?;
            ctx.report.files += 1;
            ctx.ctl.add_file();
            Ok(())
        },
        depth,
    )
}

/// Extracts an ISO image.
pub(super) fn extract(
    path: &Path,
    dest: &Path,
    options: &ExtractOptions,
    ctl: &JobCtl,
) -> Result<ExtractReport> {
    let info = list(path)?;
    let declared = info
        .entries
        .iter()
        .fold(0u64, |sum, e| sum.saturating_add(e.size));
    options
        .limits
        .check_declared(info.entries.len(), declared)?;
    let root = safety::SafeRoot::new(dest)?;
    let mut iso = open(path)?;
    let root_record = iso.root.clone();
    let walked = Walked::default();
    let mut ctx = ExtractCtx {
        root: &root,
        options,
        ctl,
        archive_bytes: archive_size(path),
        report: ExtractReport::default(),
        walked: &walked,
    };
    extract_dir(&mut iso.file, &root_record, "", &mut ctx, 0)?;
    Ok(ctx.report)
}

struct TestCtx<'a> {
    limits: &'a Limits,
    ctl: &'a JobCtl,
    archive_bytes: u64,
    files: u64,
    bytes: u64,
    walked: &'a Walked,
}

fn test_dir(file: &mut File, dir: &Record, ctx: &mut TestCtx<'_>, depth: usize) -> Result<()> {
    let ctl = ctx.ctl;
    walk_dir(
        file,
        dir,
        Some(ctl),
        ctx.walked,
        |file, record| {
            ctl.check()?;
            if record.is_dir {
                test_dir(file, record, ctx, depth + 1)?;
                return Ok(());
            }
            let offset = data_offset(record).ok_or_else(|| corrupt("entry offset overflow"))?;
            file.seek(SeekFrom::Start(offset))
                .map_err(|e| corrupt(&format!("{e}")))?;
            let mut reader = (&mut *file).take(u64::from(record.size));
            let mut sink = std::io::sink();
            let mut written = 0u64;
            pump(
                &mut reader,
                &mut sink,
                ctx.ctl,
                ctx.limits,
                ctx.archive_bytes,
                &mut written,
            )?;
            ctx.bytes += written;
            ctx.files += 1;
            ctx.ctl.add_file();
            Ok(())
        },
        depth,
    )
}

/// Reads every file in an ISO image.
pub(super) fn test(path: &Path, limits: Limits, ctl: &JobCtl) -> Result<TestReport> {
    let info = list(path)?;
    let declared = info
        .entries
        .iter()
        .fold(0u64, |sum, e| sum.saturating_add(e.size));
    limits.check_declared(info.entries.len(), declared)?;
    let mut iso = open(path)?;
    let root_record = iso.root.clone();
    let walked = Walked::default();
    let mut ctx = TestCtx {
        limits: &limits,
        ctl,
        archive_bytes: archive_size(path),
        files: 0,
        bytes: 0,
        walked: &walked,
    };
    test_dir(&mut iso.file, &root_record, &mut ctx, 0)?;
    Ok(TestReport {
        files: ctx.files,
        bytes: ctx.bytes,
        bad: Vec::new(),
    })
}
