//! AirPack's command line.
//!
//! Commands follow 7-Zip's vocabulary where it is well known:
//!
//! ```text
//! airpack l archive.7z              list
//! airpack t archive.7z              test
//! airpack x archive.7z -oout        extract with paths
//! airpack a out.7z file dir -mx=5   create
//! airpack h file                    sha256
//! ```
//!
//! Exit status: 0 success, 1 warnings, 2 fatal, 7 command line, 8 memory, 255 cancelled.

#![warn(missing_docs)]

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use airpack_core::format::{
    self, Change, CreateOptions, ExtractOptions, OpenOptions, Selection, UpdateOptions,
};
use airpack_core::job::JobCtl;
use airpack_core::model::EntryKind;
use airpack_core::{Error, FormatId, checksum, limits::Limits, safety::Overwrite};

const EXIT_OK: u8 = 0;
const EXIT_WARNING: u8 = 1;
const EXIT_FATAL: u8 = 2;
const EXIT_USAGE: u8 = 7;
const EXIT_CANCELLED: u8 = 255;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(code) => ExitCode::from(code),
        Err(e) => {
            eprintln!("airpack: {e}");
            ExitCode::from(exit_code(&e))
        }
    }
}

fn exit_code(e: &Error) -> u8 {
    match e {
        Error::Cancelled => EXIT_CANCELLED,
        Error::NotSupported(_) | Error::UnsupportedFormat => EXIT_USAGE,
        _ => EXIT_FATAL,
    }
}

/// One parsed command line.
#[derive(Debug, Default)]
struct Args {
    command: String,
    archive: Option<PathBuf>,
    files: Vec<PathBuf>,
    format: Option<FormatId>,
    level: Option<u8>,
    password: Option<String>,
    encrypt_names: bool,
    out: Option<PathBuf>,
    yes: bool,
    technical: bool,
    limits: Limits,
    help: bool,
}

fn run(args: &[String]) -> Result<u8, Error> {
    let parsed = parse(args)?;
    if parsed.help || parsed.command.is_empty() {
        print_help();
        return Ok(EXIT_OK);
    }
    let ctl = JobCtl::new();
    match parsed.command.as_str() {
        "l" | "list" => cmd_list(&parsed),
        "t" | "test" => cmd_test(&parsed, &ctl),
        "x" | "extract" => cmd_extract(&parsed, &ctl, false),
        "e" | "extract-flat" => cmd_extract(&parsed, &ctl, true),
        "a" | "add" | "u" | "update" => cmd_add(&parsed, &ctl),
        "d" | "delete" => cmd_delete(&parsed, &ctl),
        "rn" | "rename" => cmd_rename(&parsed, &ctl),
        "h" | "hash" => cmd_hash(&parsed, &ctl),
        "i" | "info" => cmd_info(),
        other => {
            eprintln!("airpack: unknown command {other:?}; run airpack --help");
            Ok(EXIT_USAGE)
        }
    }
}

fn parse(args: &[String]) -> Result<Args, Error> {
    let mut a = Args::default();
    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        if arg == "--help" || arg == "-h" {
            a.help = true;
            return Ok(a);
        }
        if let Some(rest) = arg.strip_prefix('-') {
            let (flag, inline) = split_flag(rest);
            match flag {
                "t" => {
                    let v = inline
                        .or_else(|| next(args, &mut i))
                        .ok_or_else(|| usage("-t needs a format"))?;
                    a.format = Some(parse_format(v)?);
                }
                "mx" => {
                    let v = inline
                        .or_else(|| next(args, &mut i))
                        .ok_or_else(|| usage("-mx needs a level"))?;
                    a.level = Some(v.parse::<u8>().map_err(|_| usage("-mx expects 0-9"))?);
                    if a.level.unwrap_or(0) > 9 {
                        return Err(usage("-mx expects 0-9"));
                    }
                }
                "p" => a.password = inline.or_else(|| next(args, &mut i)).map(str::to_string),
                "o" => {
                    a.out = Some(PathBuf::from(
                        inline
                            .or_else(|| next(args, &mut i))
                            .ok_or_else(|| usage("-o needs a directory"))?,
                    ))
                }
                "mhe" => {
                    let v = inline.or_else(|| next(args, &mut i)).unwrap_or("on");
                    a.encrypt_names = matches!(v, "on" | "1" | "yes");
                }
                "y" => a.yes = true,
                "slt" => a.technical = true,
                "bd" => {}
                "mmt" => {
                    let _ = inline.or_else(|| next(args, &mut i));
                }
                "" => {}
                other => return Err(usage(&format!("unknown switch -{other}"))),
            }
            i += 1;
            continue;
        }
        if a.command.is_empty() {
            a.command = arg.clone();
        } else if a.archive.is_none() {
            a.archive = Some(PathBuf::from(arg));
        } else {
            a.files.push(PathBuf::from(arg));
        }
        i += 1;
    }
    Ok(a)
}

fn split_flag(rest: &str) -> (&str, Option<&str>) {
    match rest.find(['=', ':']) {
        Some(i) => (&rest[..i], Some(&rest[i + 1..])),
        None => {
            // Longest known switch first, so -mhe=on is not read as -m.
            for known in ["mhe", "mmt", "mx", "bd", "slt", "t", "p", "o", "y"] {
                if let Some(v) = rest.strip_prefix(known) {
                    if v.is_empty() {
                        return (known, None);
                    }
                    if known == "mx" || known == "p" || known == "o" || known == "t" {
                        return (known, Some(v));
                    }
                }
            }
            (rest, None)
        }
    }
}

fn next<'a>(args: &'a [String], i: &mut usize) -> Option<&'a str> {
    *i += 1;
    args.get(*i).map(String::as_str)
}

fn usage(msg: &str) -> Error {
    Error::NotSupported(format!("{msg} (see airpack --help)"))
}

fn parse_format(s: &str) -> Result<FormatId, Error> {
    Ok(match s.to_ascii_lowercase().as_str() {
        "7z" => FormatId::SevenZip,
        "zip" => FormatId::Zip,
        "tar" => FormatId::Tar,
        "gzip" | "gz" | "tgz" | "tar.gz" => FormatId::TarGz,
        "bzip2" | "bz2" | "tbz2" | "tar.bz2" => FormatId::TarBz2,
        "xz" | "txz" | "tar.xz" => FormatId::TarXz,
        "zstd" | "zst" | "tzst" | "tar.zst" => FormatId::TarZstd,
        "rar" => FormatId::Rar,
        other => return Err(usage(&format!("unknown format {other:?}"))),
    })
}

fn need_archive(a: &Args) -> Result<&Path, Error> {
    a.archive
        .as_deref()
        .ok_or_else(|| usage("this command needs an archive"))
}

fn cmd_list(a: &Args) -> Result<u8, Error> {
    let path = need_archive(a)?;
    let info = format::list(
        path,
        &OpenOptions {
            password: a.password.clone(),
        },
    )?;
    if a.technical {
        for e in &info.entries {
            println!("Path = {}", e.path);
            println!("Size = {}", e.size);
            println!("Packed Size = {}", e.packed);
            if let Some(crc) = e.crc {
                println!("CRC = {crc:08X}");
            }
            if e.encrypted {
                println!("Encrypted = +");
            }
            println!();
        }
    } else {
        println!("   Date      Time    Attr         Size   Compressed  Name");
        println!("------------------- ----- ------------ ------------  ------------------------");
        for e in &info.entries {
            let attr = if e.kind == EntryKind::Directory {
                "D...."
            } else {
                "....A"
            };
            let enc = if e.encrypted { "E" } else { " " };
            println!(
                "                   {attr}{enc} {:>12} {:>12}  {}{}",
                e.size,
                e.packed,
                e.path,
                if e.kind == EntryKind::Directory {
                    "/"
                } else {
                    ""
                }
            );
        }
        let files = info
            .entries
            .iter()
            .filter(|e| e.kind == EntryKind::File)
            .count();
        let dirs = info.entries.len() - files;
        let total: u64 = info.entries.iter().map(|e| e.size).sum();
        let packed: u64 = info.entries.iter().map(|e| e.packed).sum();
        println!("------------------- ----- ------------ ------------  ------------------------");
        println!("{files} files, {dirs} folders, {total} bytes (compressed {packed})");
        println!("Format: {}", info.format.name());
    }
    Ok(EXIT_OK)
}

fn cmd_test(a: &Args, ctl: &JobCtl) -> Result<u8, Error> {
    let path = need_archive(a)?;
    let report = format::test(
        path,
        &OpenOptions {
            password: a.password.clone(),
        },
        a.limits,
        ctl,
    )?;
    println!("Everything is Ok");
    println!("{} files, {} bytes", report.files, report.bytes);
    Ok(EXIT_OK)
}

fn cmd_extract(a: &Args, ctl: &JobCtl, flatten: bool) -> Result<u8, Error> {
    let path = need_archive(a)?;
    let dest = a.out.clone().unwrap_or_else(|| PathBuf::from("."));
    let selection = if a.files.is_empty() {
        Selection::All
    } else {
        Selection::Paths(
            a.files
                .iter()
                .map(|p| p.to_string_lossy().replace('\\', "/"))
                .collect(),
        )
    };
    let report = format::extract(
        path,
        &dest,
        &ExtractOptions {
            overwrite: if a.yes {
                Overwrite::Replace
            } else {
                Overwrite::Skip
            },
            limits: a.limits,
            selection,
            password: a.password.clone(),
            flatten,
        },
        ctl,
    )?;
    println!(
        "Everything is Ok: {} files, {} folders, {} bytes",
        report.files, report.dirs, report.bytes
    );
    if report.skipped > 0 {
        println!("{} entries skipped because they exist", report.skipped);
    }
    if report.renamed > 0 {
        println!("{} entries renamed", report.renamed);
    }
    for name in &report.unsafe_entries {
        eprintln!("warning: refused unsafe path {name:?}");
    }
    Ok(if report.unsafe_entries.is_empty() {
        EXIT_OK
    } else {
        EXIT_WARNING
    })
}

fn cmd_add(a: &Args, ctl: &JobCtl) -> Result<u8, Error> {
    let dest = need_archive(a)?.to_path_buf();
    if a.files.is_empty() {
        return Err(usage("nothing to add"));
    }
    let sources = airpack_core::sources::collect(&a.files)?;
    if sources.is_empty() {
        return Err(usage("nothing to add"));
    }
    let existing = dest.exists();
    let format = if existing {
        format::detect_format(&dest)?
    } else {
        match a.format {
            Some(f) => f,
            None => airpack_core::detect::by_suffix(&dest).unwrap_or(FormatId::SevenZip),
        }
    };
    if !format.can_create() {
        return Err(Error::NotSupported(format!(
            "creating {} is not supported",
            format.name()
        )));
    }
    let total: u64 = sources
        .iter()
        .filter(|s| s.kind == EntryKind::File)
        .filter_map(|s| std::fs::metadata(&s.path).ok())
        .map(|m| m.len())
        .sum();
    let count = sources.iter().filter(|s| s.kind == EntryKind::File).count() as u64;
    ctl.set_totals(total, count);
    if existing {
        let changes: Vec<Change> = sources.into_iter().map(Change::Add).collect();
        let report = format::update(
            &dest,
            format,
            &changes,
            &UpdateOptions {
                password: a.password.clone(),
                encrypt_names: a.encrypt_names,
                level: a.level,
            },
            ctl,
        )?;
        println!(
            "Everything is Ok: {} added, {} replaced, {} removed, {} renamed; {} entries",
            report.added, report.replaced, report.removed, report.renamed, report.entries
        );
    } else {
        format::create(
            &dest,
            format,
            &sources,
            &CreateOptions {
                password: a.password.clone(),
                encrypt_names: a.encrypt_names,
                level: a.level,
            },
            ctl,
        )?;
        let info = format::list(
            &dest,
            &OpenOptions {
                password: a.password.clone(),
            },
        )?;
        println!(
            "Everything is Ok: created {} with {} entries",
            dest.display(),
            info.entries.len()
        );
    }
    Ok(EXIT_OK)
}

fn cmd_delete(a: &Args, ctl: &JobCtl) -> Result<u8, Error> {
    let dest = need_archive(a)?.to_path_buf();
    if a.files.is_empty() {
        return Err(usage("nothing to delete"));
    }
    let changes: Vec<Change> = a
        .files
        .iter()
        .map(|p| Change::Remove(p.to_string_lossy().replace('\\', "/")))
        .collect();
    let report = format::update(
        &dest,
        format::detect_format(&dest)?,
        &changes,
        &UpdateOptions {
            password: a.password.clone(),
            encrypt_names: a.encrypt_names,
            level: a.level,
        },
        ctl,
    )?;
    println!(
        "Everything is Ok: {} removed; {} entries",
        report.removed, report.entries
    );
    Ok(EXIT_OK)
}

fn cmd_rename(a: &Args, ctl: &JobCtl) -> Result<u8, Error> {
    let dest = need_archive(a)?.to_path_buf();
    if a.files.len() != 2 {
        return Err(usage("rename takes the old path and the new path"));
    }
    let from = a.files[0].to_string_lossy().replace('\\', "/");
    let to = a.files[1].to_string_lossy().replace('\\', "/");
    let report = format::update(
        &dest,
        format::detect_format(&dest)?,
        &[Change::Rename { from, to }],
        &UpdateOptions {
            password: a.password.clone(),
            encrypt_names: a.encrypt_names,
            level: a.level,
        },
        ctl,
    )?;
    println!(
        "Everything is Ok: {} renamed; {} entries",
        report.renamed, report.entries
    );
    Ok(EXIT_OK)
}

fn cmd_hash(a: &Args, ctl: &JobCtl) -> Result<u8, Error> {
    let algorithm = checksum::Algorithm::Sha256;
    let files: Vec<PathBuf> = if a.files.is_empty() {
        a.archive.iter().cloned().collect()
    } else {
        a.files.clone()
    };
    if files.is_empty() {
        return Err(usage("nothing to hash"));
    }
    for path in files {
        let sum = checksum::file(&path, algorithm, ctl)?;
        println!("{}  {}", sum.hex, path.display());
    }
    Ok(EXIT_OK)
}

fn cmd_info() -> Result<u8, Error> {
    println!("AirPack {}", env!("CARGO_PKG_VERSION"));
    println!("Formats that can be created:");
    for f in [
        FormatId::SevenZip,
        FormatId::Zip,
        FormatId::Tar,
        FormatId::TarGz,
        FormatId::TarBz2,
        FormatId::Gz,
        FormatId::Bz2,
    ] {
        println!("  {}", f.name());
    }
    println!("Formats that can be read:");
    for f in [
        FormatId::SevenZip,
        FormatId::Zip,
        FormatId::Tar,
        FormatId::TarGz,
        FormatId::TarBz2,
        FormatId::Gz,
        FormatId::Bz2,
        FormatId::Xz,
        FormatId::Zstd,
    ] {
        println!("  {}", f.name());
    }
    println!("Read-only formats:");
    println!("  rar");
    Ok(EXIT_OK)
}

fn print_help() {
    println!(
        "AirPack {version}
A fast, safe archive tool.

Usage:
  airpack <command> <archive> [files...] [switches]

Commands:
  l, list      List an archive
  t, test      Read every entry and check it
  x, extract   Extract entries with their directory structure
  e, extract-flat  Extract entries into one directory
  a, add       Create an archive, or add to an existing one
  u, update    Same as add on an existing archive
  d, delete    Delete entries
  rn, rename   Rename an entry
  h, hash      Print SHA-256 of files
  i, info      Show supported formats

Switches:
  -t{{format}}    Archive format for creation (7z, zip, tar, tar.gz, tar.bz2, gz, bz2)
  -mx=N         Compression level, 0-9
  -p{{password}}      Password
  -mhe=on       Encrypt file names (7z)
  -o{{dir}}       Output directory for extraction
  -y            Overwrite existing files
  -slt          Technical listing
  -bd           No progress (accepted, progress is off by default)
  -mmt=N        Threads (accepted)

Exit status: 0 ok, 1 warnings, 2 fatal, 7 usage, 255 cancelled.",
        version = env!("CARGO_PKG_VERSION")
    );
}
