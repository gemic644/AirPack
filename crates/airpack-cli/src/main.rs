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

mod install;
use std::process::ExitCode;

use airpack_core::format::{
    self, Change, CreateOptions, ExtractOptions, OpenOptions, Selection, UpdateOptions,
};
use airpack_core::job::JobCtl;
use airpack_core::model::EntryKind;
use airpack_core::{Error, FormatId, checksum, limits::Limits, safety::Overwrite, update, volumes};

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
    subfolder: bool,
    ask_folder: bool,
    volume: Option<u64>,
    dictionary: Option<u32>,
    solid: Option<u64>,
    threads: Option<u32>,
    checksum: checksum::Algorithm,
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
        "version" => {
            println!("AirPack {}", env!("CARGO_PKG_VERSION"));
            Ok(EXIT_OK)
        }
        "sfx" => cmd_sfx(&parsed),
        "install" => cmd_install(),
        "uninstall" => cmd_uninstall(),
        "self-update" | "selfupdate" => cmd_update(&parsed),
        "integrate" => cmd_integrate(),
        "unintegrate" => cmd_unintegrate(),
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
                "sub" => a.subfolder = true,
                "ask" => a.ask_folder = true,
                "scrc" => {
                    let v = inline
                        .or_else(|| next(args, &mut i))
                        .ok_or_else(|| usage("-scrc needs an algorithm"))?;
                    a.checksum = checksum::Algorithm::parse(v).ok_or_else(|| {
                        usage(
                            "unknown checksum algorithm (crc32, md5, sha1, sha256, sha384, sha512)",
                        )
                    })?;
                }
                "v" => {
                    let v = inline
                        .or_else(|| next(args, &mut i))
                        .ok_or_else(|| usage("-v needs a volume size"))?;
                    a.volume = Some(
                        airpack_core::size::parse(v)
                            .ok_or_else(|| usage("-v expects a size such as 650m"))?,
                    );
                }
                "bd" => {}
                "mmt" => {
                    a.threads = match inline {
                        None => None,
                        Some("off") => Some(1),
                        Some(v) => Some(
                            v.parse::<u32>()
                                .map_err(|_| usage("-mmt expects a thread count or off"))?,
                        ),
                    };
                }
                "md" => {
                    let v = inline
                        .or_else(|| next(args, &mut i))
                        .ok_or_else(|| usage("-md needs a dictionary size"))?;
                    let bytes = airpack_core::size::parse(v)
                        .ok_or_else(|| usage("-md expects a size such as 32m"))?;
                    a.dictionary =
                        Some(u32::try_from(bytes).map_err(|_| usage("-md is too large"))?);
                }
                "ms" => {
                    let v = inline
                        .or_else(|| next(args, &mut i))
                        .ok_or_else(|| usage("-ms needs a block size or off"))?;
                    a.solid = Some(
                        airpack_core::size::parse_or_off(v)
                            .ok_or_else(|| usage("-ms expects a size or off"))?,
                    );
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
    match rest.find('=') {
        Some(i) => (&rest[..i], Some(&rest[i + 1..])),
        None => {
            // Longest known switch first, so -mhe=on is not read as -m.
            for known in [
                "mhe", "mmt", "scrc", "mx", "md", "ms", "bd", "slt", "sub", "ask", "t", "p", "o",
                "v", "y",
            ] {
                if let Some(v) = rest.strip_prefix(known) {
                    if v.is_empty() {
                        return (known, None);
                    }
                    if matches!(
                        known,
                        "mx" | "p" | "o" | "t" | "v" | "scrc" | "md" | "ms" | "mmt"
                    ) {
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
        "iso" => FormatId::Iso,
        "cab" => FormatId::Cab,
        "rpm" => FormatId::Rpm,
        "cpio" => FormatId::Cpio,
        "cpio.gz" | "cpgz" => FormatId::CpioGz,
        "cpio.bz2" | "cpio.bz" => FormatId::CpioBz2,
        "cpio.xz" => FormatId::CpioXz,
        "cpio.zst" | "cpio.zstd" => FormatId::CpioZstd,
        other => return Err(usage(&format!("unknown format {other:?}"))),
    })
}

fn need_archive(a: &Args) -> Result<&Path, Error> {
    a.archive
        .as_deref()
        .ok_or_else(|| usage("this command needs an archive"))
}

fn cmd_list(a: &Args) -> Result<u8, Error> {
    let (path, _volume) = resolve_input(need_archive(a)?)?;
    let path = path.as_path();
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
    let (path, _volume) = resolve_input(need_archive(a)?)?;
    let path = path.as_path();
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
    let archive = need_archive(a)?;
    let (resolved, _volume) = resolve_input(archive)?;
    let path = resolved.as_path();
    // Without -o, extract next to the archive, as 7-Zip's "Extract Here" does. With -ask,
    // show the Windows folder picker first.
    let dest = if a.ask_folder {
        if a.out.is_some() {
            return Err(usage("-ask cannot be combined with -o"));
        }
        #[cfg(not(windows))]
        {
            return Err(Error::NotSupported(
                "-ask requires the Windows folder dialog".into(),
            ));
        }
        #[cfg(windows)]
        {
            let parent = archive
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or_else(|| Path::new("."));
            let chosen = choose_folder("选择解压到的文件夹", parent).ok_or(Error::Cancelled)?;
            if a.subfolder {
                chosen.join(airpack_shell::archive_stem(archive))
            } else {
                chosen
            }
        }
    } else {
        match &a.out {
            Some(dir) => dir.clone(),
            None => {
                let parent = archive
                    .parent()
                    .filter(|p| !p.as_os_str().is_empty())
                    .unwrap_or_else(|| Path::new("."));
                if a.subfolder {
                    parent.join(airpack_shell::archive_stem(archive))
                } else {
                    parent.to_path_buf()
                }
            }
        }
    };
    let selection = if a.files.is_empty() {
        Selection::All
    } else {
        let mut selected = std::collections::BTreeSet::new();
        for file in &a.files {
            let raw = file.to_string_lossy().replace('\\', "/");
            let normalized = raw
                .trim_start_matches("./")
                .trim_end_matches('/')
                .to_string();
            selected.insert(normalized);
            selected.insert(raw);
        }
        Selection::Paths(selected)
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
    if volumes::is_first_volume(&dest) {
        return Err(usage("split sets cannot be updated; join the parts first"));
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
    if !existing && !format.can_create() {
        return Err(Error::NotSupported(format!(
            "creating {} is not supported",
            format.name()
        )));
    }
    if existing && a.volume.is_some() {
        return Err(Error::NotSupported(
            "volumes cannot be added to an existing archive".into(),
        ));
    }
    let total: u64 = sources
        .iter()
        .filter(|s| s.kind == EntryKind::File)
        .filter_map(|s| std::fs::metadata(&s.path).ok())
        .map(|m| m.len())
        .sum();
    let count = sources.iter().filter(|s| s.kind == EntryKind::File).count() as u64;
    ctl.set_totals(total, count);
    let create_options = CreateOptions {
        password: a.password.clone(),
        encrypt_names: a.encrypt_names,
        level: a.level,
        method: airpack_core::Method::Auto,
        dictionary: a.dictionary,
        solid_block: a.solid,
        threads: a.threads,
    };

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
                dictionary: a.dictionary,
                solid_block: a.solid,
                threads: a.threads,
            },
            ctl,
        )?;
        println!(
            "Everything is Ok: {} added, {} replaced, {} removed, {} renamed; {} entries",
            report.added, report.replaced, report.removed, report.renamed, report.entries
        );
        return Ok(EXIT_OK);
    }

    if let Some(volume) = a.volume {
        let parent = dest
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let scratch = tempfile::Builder::new()
            .prefix(".airpack-vol-")
            .tempfile_in(parent)
            .map_err(|e| Error::io(parent, e))?
            .into_temp_path();
        let _ = std::fs::remove_file(&scratch);
        format::create(scratch.as_ref(), format, &sources, &create_options, ctl)?;
        let parts = volumes::split(scratch.as_ref(), &dest, volume)?;
        // The first part alone is not a complete archive; verify by joining the set.
        let (joined, _guard) = resolve_input(&parts[0])?;
        let info = format::list(
            &joined,
            &OpenOptions {
                password: a.password.clone(),
            },
        )?;
        println!(
            "Everything is Ok: created {} volumes with {} entries ({})",
            parts.len(),
            info.entries.len(),
            dest.display()
        );
    } else {
        format::create(&dest, format, &sources, &create_options, ctl)?;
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

/// For a `.001` set, joins the parts into a temporary file and returns it with its guard.
fn resolve_input(path: &Path) -> Result<(PathBuf, Option<tempfile::TempPath>), Error> {
    if volumes::is_first_volume(path) {
        let (joined, guard) = volumes::join(path)?;
        Ok((joined, Some(guard)))
    } else {
        Ok((path.to_path_buf(), None))
    }
}

fn cmd_delete(a: &Args, ctl: &JobCtl) -> Result<u8, Error> {
    let dest = need_archive(a)?.to_path_buf();
    if volumes::is_first_volume(&dest) {
        return Err(usage("split sets cannot be updated; join the parts first"));
    }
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
            dictionary: a.dictionary,
            solid_block: a.solid,
            threads: a.threads,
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
    if volumes::is_first_volume(&dest) {
        return Err(usage("split sets cannot be updated; join the parts first"));
    }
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
            dictionary: a.dictionary,
            solid_block: a.solid,
            threads: a.threads,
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
    let algorithm = a.checksum;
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

fn cmd_sfx(a: &Args) -> Result<u8, Error> {
    let dest = need_archive(a)?.to_path_buf();
    let archive = a
        .files
        .first()
        .ok_or_else(|| usage("sfx takes the output executable and an archive"))?;
    if dest.exists() && !a.yes {
        return Err(usage("output exists; pass -y to replace it"));
    }
    let stub = if let Some(path) = std::env::var_os("AIRPACK_SFX_STUB") {
        PathBuf::from(path)
    } else {
        let name = if cfg!(windows) {
            "airpack-app.exe"
        } else {
            "airpack-app"
        };
        let candidate = std::env::current_exe()
            .map_err(|e| Error::io("<current executable>", e))?
            .with_file_name(name);
        if candidate.exists() {
            candidate
        } else {
            return Err(Error::NotSupported(format!(
                "stub {} not found; put it next to airpack or set AIRPACK_SFX_STUB",
                candidate.display()
            )));
        }
    };
    airpack_core::sfx::build(&stub, archive, &dest)?;
    println!(
        "Everything is Ok: {} extracts {}",
        dest.display(),
        archive.display()
    );
    Ok(EXIT_OK)
}

fn cmd_update(a: &Args) -> Result<u8, Error> {
    let action = a
        .archive
        .as_ref()
        .and_then(|p| p.to_str())
        .ok_or_else(|| usage("update needs check or apply"))?;
    let source = a
        .files
        .first()
        .and_then(|p| p.to_str())
        .ok_or_else(|| usage("update needs a manifest path or URL"))?;
    let manifest = update::load(source)?;
    let current = env!("CARGO_PKG_VERSION");
    if action == "check" {
        println!("current: {current}");
        println!("available: {}", manifest.version);
        println!("newer: {}", update::is_newer(&manifest.version, current));
        if !manifest.notes.is_empty() {
            println!("notes: {}", manifest.notes);
        }
        return Ok(EXIT_OK);
    }
    if action != "apply" {
        return Err(usage("update needs check or apply"));
    }
    if !update::is_newer(&manifest.version, current) && !a.yes {
        println!(
            "Already up to date ({current}). Pass -y to reinstall {} anyway.",
            manifest.version
        );
        return Ok(EXIT_OK);
    }
    if !a.yes {
        return Err(usage(
            "update apply replaces the programs; pass -y to confirm",
        ));
    }
    let written = update::apply(&manifest, source, a.out.as_deref())?;
    for path in written {
        println!("updated {}", path.display());
    }
    Ok(EXIT_OK)
}

fn cmd_install() -> Result<u8, Error> {
    let dir = install::install()?;
    println!("Everything is Ok: installed to {}", dir.display());
    Ok(EXIT_OK)
}

fn cmd_uninstall() -> Result<u8, Error> {
    install::uninstall()?;
    println!("Everything is Ok: uninstalled");
    Ok(EXIT_OK)
}

fn cmd_integrate() -> Result<u8, Error> {
    shell::integrate().map_err(|e| Error::io("<shell integration>", e))?;
    println!("Everything is Ok: shell integration installed");
    Ok(EXIT_OK)
}

fn cmd_unintegrate() -> Result<u8, Error> {
    shell::unintegrate().map_err(|e| Error::io("<shell integration>", e))?;
    println!("Everything is Ok: shell integration removed");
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
        FormatId::TarXz,
        FormatId::TarZstd,
        FormatId::Gz,
        FormatId::Bz2,
        FormatId::Xz,
        FormatId::Zstd,
    ] {
        println!("  {}", f.name());
    }
    println!("Formats that can be read:");
    for f in [
        FormatId::SevenZip,
        FormatId::Zip,
        FormatId::Rar,
        FormatId::Iso,
        FormatId::Cab,
        FormatId::Rpm,
        FormatId::Cpio,
        FormatId::CpioGz,
        FormatId::CpioBz2,
        FormatId::CpioXz,
        FormatId::CpioZstd,
        FormatId::Tar,
        FormatId::TarGz,
        FormatId::TarBz2,
        FormatId::TarXz,
        FormatId::TarZstd,
        FormatId::Gz,
        FormatId::Bz2,
        FormatId::Xz,
        FormatId::Zstd,
    ] {
        println!("  {}", f.name());
    }
    println!("RAR, ISO, CAB, RPM and CPIO are read-only.");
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
  version      Print the version
  sfx          Build a self-extracting executable: sfx out.exe archive.7z
  install      Copy the programs to the per-user folder and register the shell verbs
  uninstall    Remove them
  self-update  check <manifest> | apply <manifest> [-o dir] [-y]: update the programs
  integrate    Add context-menu entries and file associations for the current user
  unintegrate  Remove them

Read-only formats: rar, iso, cab, rpm, cpio, cpio.gz, cpio.bz2, cpio.xz, cpio.zst;
ipa and ipsw are read as ZIP archives.

Switches:
  -t{{format}}    Archive format for creation (7z, zip, tar, tar.gz, tar.bz2, tar.xz, tar.zst, gz, bz2, xz, zst)
  -mx=N         Compression level, 0-9
  -md{{size}}     Dictionary size (7z), e.g. -md=32m
  -ms{{size}}     Solid block size (7z); -ms=off gives one block per file
  -mmt{{=N}}      Encoder threads (7z); -mmt alone uses the default, -mmt=off means 1
  -p{{password}}      Password
  -mhe=on       Encrypt file names (7z)
  -o{{dir}}       Output directory for extraction (default: next to the archive)
  -sub          Extract into a folder named after the archive
  -ask          Extract into a folder chosen in a Windows folder dialog
  -v{{size}}     Create split volumes (e.g. -v650m); read them from the .001 part
  -scrc{{alg}}   Checksum for h: crc32, md5, sha1, sha256 (default), sha384, sha512
  -y            Overwrite existing files
  -slt          Technical listing
  -bd           No progress (accepted, progress is off by default)
  -mmt=N        Threads (accepted)

Exit status: 0 ok, 1 warnings, 2 fatal, 7 usage, 255 cancelled.",
        version = env!("CARGO_PKG_VERSION")
    );
}

#[cfg(windows)]
fn choose_folder(title: &str, initial: &Path) -> Option<PathBuf> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::System::Com::{
        COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoTaskMemFree,
        CoUninitialize,
    };
    use windows_sys::Win32::UI::Shell::{
        BFFM_INITIALIZED, BFFM_SETSELECTIONW, BIF_EDITBOX, BIF_NEWDIALOGSTYLE,
        BIF_RETURNONLYFSDIRS, BROWSEINFOW, SHBrowseForFolderW, SHGetPathFromIDListW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::SendMessageW;

    unsafe extern "system" fn initial_folder(
        hwnd: HWND,
        message: u32,
        _wparam: isize,
        lparam: isize,
    ) -> i32 {
        if message == BFFM_INITIALIZED {
            unsafe { SendMessageW(hwnd, BFFM_SETSELECTIONW, 1, lparam) };
        }
        0
    }
    fn wide(text: &std::ffi::OsStr) -> Vec<u16> {
        text.encode_wide().chain(std::iter::once(0)).collect()
    }

    let title = wide(std::ffi::OsStr::new(title));
    let initial = wide(initial.as_os_str());
    let mut display = [0u16; 260];
    let hr = unsafe {
        CoInitializeEx(
            std::ptr::null(),
            (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32,
        )
    };
    let initialized = hr >= 0;
    let info = BROWSEINFOW {
        hwndOwner: std::ptr::null_mut(),
        pidlRoot: std::ptr::null_mut(),
        pszDisplayName: display.as_mut_ptr(),
        lpszTitle: title.as_ptr(),
        ulFlags: BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE | BIF_EDITBOX,
        lpfn: Some(initial_folder),
        lParam: initial.as_ptr() as isize,
        iImage: 0,
    };
    let pidl = unsafe { SHBrowseForFolderW(&info) };
    let result = if pidl.is_null() {
        None
    } else {
        let mut path = [0u16; 4096];
        let ok = unsafe { SHGetPathFromIDListW(pidl, path.as_mut_ptr()) };
        unsafe { CoTaskMemFree(pidl.cast()) };
        if ok != 0 {
            let len = path.iter().position(|&c| c == 0).unwrap_or(0);
            Some(PathBuf::from(String::from_utf16_lossy(&path[..len])))
        } else {
            None
        }
    };
    if initialized {
        unsafe { CoUninitialize() };
    }
    result
}

#[cfg(windows)]
mod shell {
    //! Per-user classic Explorer context-menu commands. `airpack integrate` registers the
    //! `IExplorerCommand` classes in `airpack_shell.dll` under HKCU and attaches one "AirPack"
    //! submenu verb per archive extension and to folders; Windows 11 shows it under "Show more
    //! options". No package identity, MSIX or certificate is used.

    use std::io;
    use std::os::windows::ffi::OsStrExt;
    use std::path::{Path, PathBuf};
    use std::ptr::null_mut;

    use airpack_shell::{
        ARCHIVE_EXTENSIONS, COMMANDS, MENUS, MenuSpec, Scope, clsid_text, command_guid,
        command_guid_for, dll_name, dll_name_for, menu_guid, menu_guid_for,
    };
    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_OPTION_NON_VOLATILE, REG_SZ, RegCloseKey,
        RegCreateKeyExW, RegDeleteTreeW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW,
        RegSetValueExW,
    };

    /// The ProgID used for archives opened with AirPack.
    const PROG_ID: &str = "AirPack.Archive";
    /// Where Windows Settings reads AirPack's default-app capabilities.
    const CAPABILITIES_KEY: &str = "Software\\AirPack\\Capabilities";
    /// Where default apps register their capabilities.
    const REGISTERED_APPLICATIONS: &str = "Software\\RegisteredApplications";

    fn app_exe_name(gui: &Path) -> String {
        gui.file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("airpack-app.exe")
            .to_string()
    }

    fn wide(s: &str) -> Vec<u16> {
        std::ffi::OsStr::new(s)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    fn exe_paths() -> (PathBuf, PathBuf) {
        let cli = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("airpack.exe"));
        let gui = cli.with_file_name("airpack-app.exe");
        let gui = if gui.exists() { gui } else { cli.clone() };
        (cli, gui)
    }

    fn set_string(key_path: &str, name: &str, value: &str) -> io::Result<()> {
        let sub = wide(key_path);
        let mut key: HKEY = null_mut();
        let status = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                sub.as_ptr(),
                0,
                null_mut(),
                REG_OPTION_NON_VOLATILE,
                KEY_WRITE,
                null_mut(),
                &mut key,
                null_mut(),
            )
        };
        if status != ERROR_SUCCESS {
            return Err(io::Error::from_raw_os_error(status as i32));
        }
        let name_w = wide(name);
        let data = wide(value);
        let status = unsafe {
            RegSetValueExW(
                key,
                name_w.as_ptr(),
                0,
                REG_SZ,
                data.as_ptr() as *const u8,
                (data.len() * 2) as u32,
            )
        };
        unsafe { RegCloseKey(key) };
        if status != ERROR_SUCCESS {
            return Err(io::Error::from_raw_os_error(status as i32));
        }
        Ok(())
    }

    fn delete_tree(key_path: &str) {
        let sub = wide(key_path);
        unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, sub.as_ptr()) };
    }

    fn delete_value(key_path: &str, name: &str) {
        let sub = wide(key_path);
        let mut key: HKEY = null_mut();
        let status =
            unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, sub.as_ptr(), 0, KEY_WRITE, &mut key) };
        if status != ERROR_SUCCESS {
            return;
        }
        let name_w = wide(name);
        unsafe {
            RegDeleteValueW(key, name_w.as_ptr());
            RegCloseKey(key);
        }
    }

    fn read_string(key_path: &str, name: &str) -> Option<String> {
        let sub = wide(key_path);
        let mut key: HKEY = null_mut();
        let status =
            unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, sub.as_ptr(), 0, KEY_READ, &mut key) };
        if status != ERROR_SUCCESS {
            return None;
        }
        let name_w = wide(name);
        let mut len = 0u32;
        let status = unsafe {
            RegQueryValueExW(
                key,
                name_w.as_ptr(),
                null_mut(),
                null_mut(),
                null_mut(),
                &mut len,
            )
        };
        if status != ERROR_SUCCESS || len == 0 {
            unsafe { RegCloseKey(key) };
            return None;
        }
        let mut buffer = vec![0u16; (len as usize).div_ceil(2)];
        let status = unsafe {
            RegQueryValueExW(
                key,
                name_w.as_ptr(),
                null_mut(),
                null_mut(),
                buffer.as_mut_ptr() as *mut u8,
                &mut len,
            )
        };
        unsafe { RegCloseKey(key) };
        if status != ERROR_SUCCESS {
            return None;
        }
        let text = String::from_utf16_lossy(&buffer);
        Some(text.trim_end_matches('\0').to_string())
    }

    /// Registers AirPack as an app that can open archives, so Windows Settings > Default apps
    /// lists it under "Choose defaults by file type" without browsing for the executable.
    fn register_default_app(gui: &Path) -> io::Result<()> {
        let exe = app_exe_name(gui);
        let command = format!("\"{}\" \"%1\"", gui.display());
        let icon = format!("\"{}\",0", gui.display());

        let prog = format!("Software\\Classes\\{PROG_ID}");
        set_string(&prog, "", "AirPack Archive")?;
        set_string(&format!("{prog}\\DefaultIcon"), "", &icon)?;
        set_string(&format!("{prog}\\shell\\open\\command"), "", &command)?;

        let app_key = format!("Software\\Classes\\Applications\\{exe}");
        set_string(&app_key, "", "AirPack")?;
        set_string(&app_key, "FriendlyAppName", "AirPack")?;
        set_string(&app_key, "ApplicationCompany", "AirPack")?;
        set_string(&app_key, "DefaultIcon", &icon)?;
        set_string(&format!("{app_key}\\shell\\open\\command"), "", &command)?;

        set_string(CAPABILITIES_KEY, "ApplicationName", "AirPack")?;
        set_string(
            CAPABILITIES_KEY,
            "ApplicationDescription",
            "Open and create archives",
        )?;
        set_string(CAPABILITIES_KEY, "ApplicationIcon", &icon)?;
        set_string(REGISTERED_APPLICATIONS, "AirPack", CAPABILITIES_KEY)?;

        let file_associations = format!("{CAPABILITIES_KEY}\\FileAssociations");
        let supported = format!("{app_key}\\SupportedTypes");
        for ext in ARCHIVE_EXTENSIONS {
            let dot = format!(".{ext}");
            set_string(
                &format!("Software\\Classes\\{dot}\\OpenWithProgids"),
                PROG_ID,
                "",
            )?;
            set_string(&supported, &dot, "")?;
            set_string(&file_associations, &dot, PROG_ID)?;
        }
        Ok(())
    }

    fn unregister_default_app(gui: &Path) {
        let exe = app_exe_name(gui);
        delete_tree(&format!("Software\\Classes\\{PROG_ID}"));
        delete_tree(&format!("Software\\Classes\\Applications\\{exe}"));
        delete_tree(CAPABILITIES_KEY);
        delete_value(REGISTERED_APPLICATIONS, "AirPack");
        for ext in ARCHIVE_EXTENSIONS {
            let dot = format!(".{ext}");
            delete_value(
                &format!("Software\\Classes\\{dot}\\OpenWithProgids"),
                PROG_ID,
            );
        }
    }

    fn notify_associations_changed() {
        use windows_sys::Win32::UI::Shell::{SHCNE_ASSOCCHANGED, SHCNF_IDLIST, SHChangeNotify};
        // SAFETY: with SHCNF_IDLIST both item pointers are unused and may be null.
        unsafe {
            SHChangeNotify(
                SHCNE_ASSOCCHANGED as i32,
                SHCNF_IDLIST,
                std::ptr::null(),
                std::ptr::null(),
            );
        }
    }

    fn register_clsid(guid: u128, title: &str, dll: &Path) -> io::Result<()> {
        let key = format!("Software\\Classes\\CLSID\\{}", clsid_text(guid));
        let inproc = format!("{key}\\InprocServer32");
        set_string(&key, "", title)?;
        set_string(&inproc, "", &dll.display().to_string())?;
        set_string(&inproc, "ThreadingModel", "Apartment")
    }

    fn set_verb(base: &str, menu: &MenuSpec, clsid: &str, gui: &Path) -> io::Result<()> {
        let key = format!("{base}\\shell\\{}", menu.verb);
        set_string(&key, "", menu.title)?;
        set_string(&key, "ExplorerCommandHandler", clsid)?;
        set_string(&key, "CommandStateSync", "")?;
        set_string(&key, "Icon", &gui.display().to_string())
    }

    fn remove_legacy() {
        for ext in ARCHIVE_EXTENSIONS {
            let classes = format!("Software\\Classes\\SystemFileAssociations\\.{ext}");
            // Older versions registered the archive submenu on every archive extension; the
            // file menu on `*` now covers them too.
            delete_tree(&format!("{classes}\\shell\\AirPack"));
            for verb in [
                "AirPack.Open",
                "AirPack.ExtractHere",
                "AirPack.ExtractTo",
                "AirPack.Test",
                "AirPack.10.Open",
                "AirPack.20.ExtractTo",
                "AirPack.30.ExtractHere",
                "AirPack.40.ExtractNamed",
                "AirPack.50.Test",
            ] {
                delete_tree(&format!("{classes}\\shell\\{verb}"));
            }
        }
        for verb in [
            "AirPack.Add7z",
            "AirPack.AddZip",
            "AirPack.10.Add7z",
            "AirPack.20.AddZip",
        ] {
            delete_tree(&format!("Software\\Classes\\Directory\\shell\\{verb}"));
        }
        // The Test command was removed; its COM class is no longer part of COMMANDS.
        delete_tree(&format!(
            "Software\\Classes\\CLSID\\{}",
            clsid_text(0xeb04be15_1ecc_405f_a289_8b88619846d5)
        ));
        // Releases before versioned CLSIDs registered the base class ids.
        for menu in MENUS {
            delete_tree(&format!(
                "Software\\Classes\\CLSID\\{}",
                clsid_text(menu.guid)
            ));
        }
        for spec in COMMANDS {
            delete_tree(&format!(
                "Software\\Classes\\CLSID\\{}",
                clsid_text(spec.guid)
            ));
        }
    }

    fn delete_version_classes(version: &str) {
        for menu in MENUS {
            delete_tree(&format!(
                "Software\\Classes\\CLSID\\{}",
                clsid_text(menu_guid_for(menu.scope, version))
            ));
        }
        for spec in COMMANDS {
            delete_tree(&format!(
                "Software\\Classes\\CLSID\\{}",
                clsid_text(command_guid_for(spec.kind, version))
            ));
        }
    }

    /// The versioned DLL next to the CLI, copying the current release's DLL into it when needed.
    /// A new release's filename is free even while Explorer holds an older DLL loaded. When an
    /// update could not replace the fixed name and staged the new DLL as `airpack_shell.dll.new`,
    /// that copy is preferred over the possibly older fixed-name file.
    fn ensure_shell_dll(cli: &Path) -> io::Result<PathBuf> {
        let fixed = cli.with_file_name("airpack_shell.dll");
        let staged = cli.with_file_name("airpack_shell.dll.new");
        let versioned = cli.with_file_name(dll_name());
        if !versioned.exists() {
            // A staged DLL belongs to this release only once the CLI itself was replaced; while
            // `airpack.exe.new` exists it may be another release's DLL.
            let use_staged = staged.exists() && !cli.with_file_name("airpack.exe.new").exists();
            let source = if use_staged { &staged } else { &fixed };
            if source.exists() {
                std::fs::copy(source, &versioned)?;
            }
        }
        if versioned.exists() {
            Ok(versioned)
        } else {
            Ok(fixed)
        }
    }

    pub fn integrate() -> io::Result<()> {
        let (cli, gui) = exe_paths();
        let dll = ensure_shell_dll(&cli)?;
        remove_legacy();
        if let Some(previous) = read_string("Software\\AirPack", "ShellVersion")
            .filter(|version| version != env!("CARGO_PKG_VERSION"))
        {
            delete_version_classes(&previous);
            let _ = std::fs::remove_file(cli.with_file_name(dll_name_for(&previous)));
        }
        for menu in MENUS {
            let guid = menu_guid(menu.scope);
            register_clsid(guid, menu.title, &dll)?;
            let clsid = clsid_text(guid);
            match menu.scope {
                Scope::File => set_verb("Software\\Classes\\*", menu, &clsid, &gui)?,
                Scope::Directory => set_verb("Software\\Classes\\Directory", menu, &clsid, &gui)?,
            }
        }
        for spec in COMMANDS {
            register_clsid(command_guid(spec.kind), spec.title, &dll)?;
        }
        register_default_app(&gui)?;
        set_string(
            "Software\\AirPack",
            "ShellVersion",
            env!("CARGO_PKG_VERSION"),
        )?;
        notify_associations_changed();
        Ok(())
    }

    pub fn unintegrate() -> io::Result<()> {
        let (cli, gui) = exe_paths();
        for menu in MENUS {
            match menu.scope {
                Scope::File => delete_tree(&format!("Software\\Classes\\*\\shell\\{}", menu.verb)),
                Scope::Directory => {
                    delete_tree(&format!(
                        "Software\\Classes\\Directory\\shell\\{}",
                        menu.verb
                    ));
                }
            }
            delete_tree(&format!(
                "Software\\Classes\\CLSID\\{}",
                clsid_text(menu_guid(menu.scope))
            ));
        }
        for spec in COMMANDS {
            delete_tree(&format!(
                "Software\\Classes\\CLSID\\{}",
                clsid_text(command_guid(spec.kind))
            ));
        }
        if let Some(previous) = read_string("Software\\AirPack", "ShellVersion") {
            delete_version_classes(&previous);
            let _ = std::fs::remove_file(cli.with_file_name(dll_name_for(&previous)));
        }
        delete_value("Software\\AirPack", "ShellVersion");
        unregister_default_app(&gui);
        remove_legacy();
        notify_associations_changed();
        Ok(())
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn write(dir: &Path, name: &str, content: &[u8]) {
            std::fs::write(dir.join(name), content).unwrap();
        }

        #[test]
        fn versioned_dll_prefers_the_staged_copy_over_the_locked_fixed_one() {
            let dir = tempfile::tempdir().unwrap();
            let cli = dir.path().join("airpack.exe");
            write(dir.path(), "airpack_shell.dll", b"old");
            write(dir.path(), "airpack_shell.dll.new", b"new");
            let dll = ensure_shell_dll(&cli).unwrap();
            assert_eq!(dll, dir.path().join(dll_name()));
            assert_eq!(std::fs::read(&dll).unwrap(), b"new");
        }

        #[test]
        fn versioned_dll_copies_the_fixed_copy_without_a_staged_one() {
            let dir = tempfile::tempdir().unwrap();
            let cli = dir.path().join("airpack.exe");
            write(dir.path(), "airpack_shell.dll", b"fixed");
            let dll = ensure_shell_dll(&cli).unwrap();
            assert_eq!(dll, dir.path().join(dll_name()));
            assert_eq!(std::fs::read(&dll).unwrap(), b"fixed");
        }

        #[test]
        fn versioned_dll_ignores_a_staged_copy_while_the_cli_is_still_staged() {
            let dir = tempfile::tempdir().unwrap();
            let cli = dir.path().join("airpack.exe");
            write(dir.path(), "airpack.exe.new", b"new cli");
            write(dir.path(), "airpack_shell.dll", b"old");
            write(dir.path(), "airpack_shell.dll.new", b"new");
            let dll = ensure_shell_dll(&cli).unwrap();
            assert_eq!(std::fs::read(&dll).unwrap(), b"old");
        }
    }
}

#[cfg(not(windows))]
mod shell {
    //! Linux: a desktop entry and a Nautilus script, both per user.

    use std::io::Write;
    use std::path::PathBuf;

    fn home() -> PathBuf {
        std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."))
    }

    fn cli_path() -> PathBuf {
        std::env::current_exe().unwrap_or_else(|_| PathBuf::from("airpack"))
    }

    fn gui_path() -> PathBuf {
        let gui = cli_path().with_file_name("airpack-app");
        if gui.exists() { gui } else { cli_path() }
    }

    pub fn integrate() -> std::io::Result<()> {
        let apps = home().join(".local/share/applications");
        std::fs::create_dir_all(&apps)?;
        let desktop = apps.join("airpack.desktop");
        let mut f = std::fs::File::create(&desktop)?;
        write!(
            f,
            "[Desktop Entry]\nType=Application\nName=AirPack\nComment=Open and create archives\nExec=\"{}\" %f\nTerminal=false\nMimeType=application/zip;application/x-7z-compressed;application/vnd.rar;application/x-tar;application/gzip;application/x-bzip2;application/x-xz;application/zstd;application/x-rpm;application/x-cpio;application/x-cpio-compressed;\n",
            gui_path().display()
        )?;

        let scripts = home().join(".local/share/nautilus/scripts");
        std::fs::create_dir_all(&scripts)?;
        let script = scripts.join("AirPack Extract Here");
        let mut f = std::fs::File::create(&script)?;
        writeln!(
            f,
            "#!/bin/sh\n# Extract the selected archives next to themselves.\nIFS=\nprintf '%s' \"$NAUTILUS_SCRIPT_SELECTED_FILE_PATHS\" | while IFS= read -r f; do\n  [ -n \"$f\" ] && \"{}\" x \"$f\"\ndone",
            cli_path().display()
        )?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))?;
        }
        Ok(())
    }

    pub fn unintegrate() -> std::io::Result<()> {
        let _ = std::fs::remove_file(home().join(".local/share/applications/airpack.desktop"));
        let _ =
            std::fs::remove_file(home().join(".local/share/nautilus/scripts/AirPack Extract Here"));
        Ok(())
    }
}
