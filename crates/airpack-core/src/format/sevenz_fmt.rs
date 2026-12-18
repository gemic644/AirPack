//! 7z: listing, extraction, testing and creation.

use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use sevenz_rust2::encoder_options::{AesEncoderOptions, EncoderOptions, Lzma2Options, LzmaOptions};
use sevenz_rust2::{
    ArchiveEntry, ArchiveReader, BlockDecoder, EncoderConfiguration, EncoderMethod, NtTime,
    Password, SourceReader,
};

use super::{
    CreateOptions, Entry, ExtractOptions, ExtractReport, FormatId, JobCtl, Limits, OpenOptions,
    Source, TestReport, archive_size, pump,
};
use crate::error::{Error, Result};
use crate::model::{ArchiveInfo, EntryKind};
use crate::safety::{self, Written};
use crate::time;

fn map_error(e: sevenz_rust2::Error, password_given: bool) -> Error {
    match e {
        sevenz_rust2::Error::MaybeBadPassword(_) => {
            if password_given {
                Error::WrongPasswordOrCorrupt
            } else {
                Error::PasswordRequired
            }
        }
        sevenz_rust2::Error::MaxMemLimited { max_kb, actaul_kb } => {
            Error::LimitExceeded(format!("needs {actaul_kb} KiB, limit {max_kb} KiB"))
        }
        sevenz_rust2::Error::UnsupportedCompressionMethod(m) => Error::NotSupported(m),
        sevenz_rust2::Error::BadSignature(_) => Error::UnsupportedFormat,
        sevenz_rust2::Error::PasswordRequired => Error::PasswordRequired,
        other => Error::SevenZ(other),
    }
}

/// One gigabyte of decoder memory: large enough for 7-Zip's common dictionaries, small enough
/// that a hostile header cannot make the process allocate without limit.
const MEMORY_LIMIT_KB: usize = 1 << 20;

fn open_with(
    path: &Path,
    pwd: Password,
) -> std::result::Result<ArchiveReader<File>, sevenz_rust2::Error> {
    let file = File::open(path).map_err(|e| sevenz_rust2::Error::Io(e, "open archive".into()))?;
    ArchiveReader::new_with_memory_limit(file, pwd, MEMORY_LIMIT_KB)
}

fn open(path: &Path, password: Option<&str>) -> Result<ArchiveReader<File>> {
    let pwd = Password::new(password.unwrap_or(""));
    open_with(path, pwd).map_err(|e| map_error(e, password.is_some()))
}

/// A listing entry built from a 7z archive entry.
fn entry_from_archive(f: &ArchiveEntry, encrypted: bool) -> Entry {
    let (mtime, mtime_zone_known) = if f.has_last_modified_date {
        let raw: u64 = f.last_modified_date.into();
        let mtime = time::from_filetime(raw);
        (mtime, mtime.is_some())
    } else {
        (None, false)
    };
    Entry {
        path: f.name.clone(),
        kind: if f.is_directory {
            EntryKind::Directory
        } else {
            EntryKind::File
        },
        size: f.size,
        packed: f.compressed_size,
        crc: f.has_crc.then_some(f.crc as u32),
        encrypted,
        method: None,
        mtime,
        mtime_zone_known,
    }
}

/// Lists a 7z archive.
pub(super) fn list(path: &Path, options: &OpenOptions) -> Result<ArchiveInfo> {
    let archive = open(path, options.password.as_deref())?;
    let encrypted = uses_aes(archive.archive());
    let entries = archive
        .archive()
        .files
        .iter()
        .map(|f| entry_from_archive(f, encrypted))
        .collect();
    Ok(ArchiveInfo {
        format: FormatId::SevenZip,
        entries,
        duplicate_names: false,
    })
}

/// Whether any block is encrypted with AES (method id 06 F1 07 01), which 7-Zip sets
/// whenever the content is encrypted.
fn uses_aes(archive: &sevenz_rust2::Archive) -> bool {
    archive.blocks.iter().any(|b| {
        b.coders
            .iter()
            .any(|c| c.encoder_method_id() == [0x06, 0xF1, 0x07, 0x01])
    })
}

fn declared_total(files: &[ArchiveEntry]) -> u64 {
    files.iter().map(|f| f.size).sum()
}

/// Extracts a 7z archive.
pub(super) fn extract(
    path: &Path,
    dest: &Path,
    options: &ExtractOptions,
    ctl: &JobCtl,
) -> Result<ExtractReport> {
    let archive_bytes = archive_size(path);
    let pwd_given = options.password.is_some();
    let mut reader = open(path, options.password.as_deref())?;
    let files = reader.archive().files.clone();
    options
        .limits
        .check_declared(files.len(), declared_total(&files))?;
    let root = safety::SafeRoot::new(dest)?;
    let encrypted = uses_aes(reader.archive());
    let mut staged_data = if encrypted {
        Some(tempfile::tempfile().map_err(|e| Error::io(dest, e))?)
    } else {
        None
    };
    let mut staged_entries = Vec::new();
    let mut staged_bytes = 0;
    let mut report = ExtractReport::default();
    let mut failure: Option<Error> = None;

    let result = reader.for_each_entries(|entry, data| {
        if let Err(e) = (|| -> Result<()> {
            ctl.check()?;
            if !options.selection.includes(&entry.name) {
                return Ok(());
            }
            let safe = match safety::validate(&entry.name) {
                Ok(p) => p,
                Err(_) => {
                    report.unsafe_entries.push(entry.name.clone());
                    return Ok(());
                }
            };
            if entry.is_directory {
                if !options.flatten {
                    root.create_dir_all(&safe.parts)?;
                }
                report.dirs += 1;
                return Ok(());
            }
            let parts = if options.flatten {
                vec![safe.name().to_string()]
            } else {
                safe.parts.clone()
            };
            if let Some(staged) = staged_data.as_mut() {
                let offset = staged
                    .seek(SeekFrom::End(0))
                    .map_err(|e| Error::io("<temporary>", e))?;
                let before = staged_bytes;
                pump(
                    data,
                    staged,
                    ctl,
                    &options.limits,
                    archive_bytes,
                    &mut staged_bytes,
                )?;
                staged_entries.push((parts, offset, staged_bytes - before));
                return Ok(());
            }
            let (file, written, _) = root.create_file(&parts, options.overwrite)?;
            match written {
                Written::Skipped => {
                    report.skipped += 1;
                    return Ok(());
                }
                Written::Renamed => report.renamed += 1,
                Written::Created | Written::Replaced => {}
            }
            let mut out = file.expect("a written entry has a file");
            pump(
                data,
                &mut out,
                ctl,
                &options.limits,
                archive_bytes,
                &mut report.bytes,
            )?;
            report.files += 1;
            ctl.add_file();
            Ok(())
        })() {
            failure = Some(e);
            return Ok(false);
        }
        Ok(true)
    });

    if let Some(e) = failure {
        return Err(e);
    }
    result.map_err(|e| map_error(e, pwd_given))?;

    if let Some(staged) = staged_data.as_mut() {
        let mut buf = vec![0u8; 64 * 1024];
        for (parts, offset, bytes) in staged_entries {
            staged
                .seek(SeekFrom::Start(offset))
                .map_err(|e| Error::io("<temporary>", e))?;
            let (file, written, output_path) = root.create_file(&parts, options.overwrite)?;
            match written {
                Written::Skipped => {
                    report.skipped += 1;
                    continue;
                }
                Written::Renamed => report.renamed += 1,
                Written::Created | Written::Replaced => {}
            }
            let mut out = file.expect("a written entry has a file");
            let copy_result: Result<()> = (|| {
                let mut remaining = bytes;
                while remaining > 0 {
                    ctl.check()?;
                    let limit = remaining.min(buf.len() as u64) as usize;
                    let n = staged
                        .read(&mut buf[..limit])
                        .map_err(|e| Error::io("<temporary>", e))?;
                    if n == 0 {
                        return Err(Error::Corrupt("staged 7z entry ended early".into()));
                    }
                    out.write_all(&buf[..n])
                        .map_err(|e| Error::io(&output_path, e))?;
                    remaining -= n as u64;
                }
                Ok(())
            })();
            copy_result?;
            report.files += 1;
            report.bytes += bytes;
            ctl.add_file();
        }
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
    let archive_bytes = archive_size(path);
    let pwd_given = options.password.is_some();
    let mut reader = open(path, options.password.as_deref())?;
    let files = reader.archive().files.clone();
    let encrypted = uses_aes(reader.archive());
    limits.check_declared(files.len(), declared_total(&files))?;
    let mut report = TestReport::default();
    let mut failure: Option<Error> = None;
    let mut buf = vec![0u8; 64 * 1024];
    let mut written = 0u64;

    let result = reader.for_each_entries(|entry, data| {
        if let Err(e) = (|| -> Result<()> {
            ctl.check()?;
            if entry.is_directory {
                return Ok(());
            }
            let mut crc = crc32fast::Hasher::new();
            loop {
                ctl.check()?;
                let n = data.read(&mut buf).map_err(|e| {
                    if encrypted {
                        if pwd_given {
                            Error::WrongPasswordOrCorrupt
                        } else {
                            Error::PasswordRequired
                        }
                    } else {
                        Error::Corrupt(format!("7z entry {}: {e}", entry.name))
                    }
                })?;
                if n == 0 {
                    break;
                }
                written += n as u64;
                limits.check_written(written, archive_bytes)?;
                ctl.add_bytes(n as u64);
                crc.update(&buf[..n]);
            }
            if entry.has_crc && u64::from(crc.finalize()) != entry.crc {
                report.bad.push(entry.name.clone());
            } else {
                report.files += 1;
            }
            ctl.add_file();
            Ok(())
        })() {
            failure = Some(e);
            return Ok(false);
        }
        Ok(true)
    });
    if let Some(e) = failure {
        return Err(e);
    }
    result.map_err(|e| map_error(e, pwd_given))?;
    if !report.bad.is_empty() {
        return Err(Error::Corrupt(format!(
            "checksum mismatch in {}",
            report.bad.join(", ")
        )));
    }
    report.bytes = written;
    Ok(report)
}

/// The dictionary size for a level, following 7-Zip's table on 64-bit systems.
fn dict_for_level(level: u8) -> u32 {
    match level {
        0 | 1 => 1 << 18, // 256 KiB
        2 => 1 << 20,     // 1 MiB
        3 => 1 << 22,     // 4 MiB
        4 => 1 << 24,     // 16 MiB
        5 => 1 << 25,     // 32 MiB
        6 => 1 << 26,     // 64 MiB
        7 => 1 << 27,     // 128 MiB
        _ => 1 << 28,     // 256 MiB
    }
}

/// Creates a 7z archive.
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

/// How many encoder threads keep one job near a 3 GiB budget, given the dictionary size.
fn threads_for(dict: u32) -> u32 {
    let per_thread = u64::from(dict).saturating_mul(12).max(1);
    let budget_threads = ((3u64 << 30) / per_thread).clamp(1, 8) as u32;
    std::thread::available_parallelism()
        .map_or(1, |n| n.get() as u32)
        .min(8)
        .min(budget_threads)
        .max(1)
}

/// Checks user-supplied encoder settings before any output is written.
fn validate_options(
    dictionary: Option<u32>,
    solid_block: Option<u64>,
    threads: Option<u32>,
) -> Result<()> {
    if dictionary.is_some_and(|d| !(4096..=(1 << 30)).contains(&d)) {
        return Err(Error::NotSupported(
            "dictionary must be between 4 KiB and 1 GiB".into(),
        ));
    }
    if solid_block.is_some_and(|s| s > (16u64 << 30)) {
        return Err(Error::NotSupported(
            "solid block must be at most 16 GiB".into(),
        ));
    }
    if threads.is_some_and(|t| !(1..=256).contains(&t)) {
        return Err(Error::NotSupported(
            "threads must be between 1 and 256".into(),
        ));
    }
    Ok(())
}

fn content_methods(
    level: u8,
    method: super::Method,
    dictionary: Option<u32>,
    threads: Option<u32>,
    ctl: &JobCtl,
) -> Vec<EncoderConfiguration> {
    if level == 0 || method == super::Method::Store {
        return vec![EncoderConfiguration::new(EncoderMethod::COPY)];
    }
    let dict = dictionary.unwrap_or_else(|| dict_for_level(level));
    if method == super::Method::Lzma {
        let mut opts = LzmaOptions::from_level(u32::from(level));
        opts.set_dictionary_size(dict);
        return vec![
            EncoderConfiguration::new(EncoderMethod::LZMA).with_options(EncoderOptions::Lzma(opts)),
        ];
    }
    let threads = threads.unwrap_or_else(|| threads_for(dict));
    let chunk = u64::from(dict).max(16 * 1024 * 1024);
    let mut opts = Lzma2Options::from_level_mt(u32::from(level), threads.max(1), chunk);
    opts.set_dictionary_size(dict);
    opts.set_progress(ctl.progress_counter());
    opts.set_cancellation(ctl.cancel_flag());
    vec![EncoderConfiguration::new(EncoderMethod::LZMA2).with_options(EncoderOptions::Lzma2(opts))]
}

fn aes_method(password: &str) -> EncoderConfiguration {
    let mut aes = AesEncoderOptions::new(Password::new(password));
    // The crate's default is 2^8 rounds; 7-Zip uses 2^19.
    aes.num_cycles_power = 19;
    EncoderConfiguration::new(EncoderMethod::AES256_SHA256).with_options(EncoderOptions::Aes(aes))
}

/// Copies a source's modification time onto a 7z entry being written.
fn set_modified(entry: &mut ArchiveEntry, modified: Option<SystemTime>) {
    if let Some(date) = modified.and_then(|t| NtTime::try_from(t).ok()) {
        entry.last_modified_date = date;
        entry.has_last_modified_date = true;
    }
}

/// Adds sources to an open writer: data files in solid groups, then the entries without data.
fn push_sources(
    writer: &mut sevenz_rust2::ArchiveWriter<File>,
    sources: &[Source],
    solid_block: u64,
    ctl: &JobCtl,
) -> Result<()> {
    // A solid block of zero means every file gets its own block.
    if solid_block == 0 {
        for src in sources {
            ctl.check()?;
            if src.kind == EntryKind::Directory {
                continue;
            }
            let file = File::open(&src.path).map_err(|e| Error::io(&src.path, e))?;
            let meta = file.metadata().map_err(|e| Error::io(&src.path, e))?;
            let size = meta.len();
            if size == 0 {
                continue;
            }
            let mut entry = ArchiveEntry::new_file(&src.name);
            entry.size = size;
            set_modified(&mut entry, meta.modified().ok());
            writer
                .push_archive_entry(entry, Some(file))
                .map_err(|e| map_error(e, false))?;
            ctl.add_file();
        }
        push_plain_entries(writer, sources, ctl)?;
        return Ok(());
    }
    let solid_target = solid_block;
    let mut group_entries: Vec<ArchiveEntry> = Vec::new();
    let mut group_readers: Vec<SourceReader<File>> = Vec::new();
    let mut group_bytes = 0u64;
    for src in sources {
        ctl.check()?;
        if src.kind == EntryKind::Directory {
            continue;
        }
        let file = File::open(&src.path).map_err(|e| Error::io(&src.path, e))?;
        let meta = file.metadata().map_err(|e| Error::io(&src.path, e))?;
        let size = meta.len();
        if size == 0 {
            continue;
        }
        if group_bytes + size > solid_target && !group_entries.is_empty() {
            let flushed = group_entries.len() as u64;
            writer
                .push_archive_entries(
                    std::mem::take(&mut group_entries),
                    std::mem::take(&mut group_readers),
                )
                .map_err(|e| map_error(e, false))?;
            for _ in 0..flushed {
                ctl.add_file();
            }
            group_bytes = 0;
        }
        let mut entry = ArchiveEntry::new_file(&src.name);
        entry.size = size;
        set_modified(&mut entry, meta.modified().ok());
        group_entries.push(entry);
        group_readers.push(SourceReader::new(file));
        group_bytes += size;
    }
    if !group_entries.is_empty() {
        let flushed = group_entries.len() as u64;
        writer
            .push_archive_entries(group_entries, group_readers)
            .map_err(|e| map_error(e, false))?;
        for _ in 0..flushed {
            ctl.add_file();
        }
    }
    push_plain_entries(writer, sources, ctl)
}

/// Directories and empty files, which never belong to a solid block.
fn push_plain_entries(
    writer: &mut sevenz_rust2::ArchiveWriter<File>,
    sources: &[Source],
    ctl: &JobCtl,
) -> Result<()> {
    for src in sources {
        ctl.check()?;
        if src.kind == EntryKind::Directory {
            let mut e = ArchiveEntry::new_directory(&src.name);
            if let Ok(meta) = std::fs::metadata(&src.path) {
                set_modified(&mut e, meta.modified().ok());
            }
            writer
                .push_archive_entry(e, None::<File>)
                .map_err(|e| map_error(e, false))?;
        } else if let Ok(meta) = std::fs::metadata(&src.path)
            && meta.len() == 0
        {
            let mut e = ArchiveEntry::new_file(&src.name);
            e.has_stream = false;
            set_modified(&mut e, meta.modified().ok());
            writer
                .push_archive_entry(e, None::<File>)
                .map_err(|e| map_error(e, false))?;
            ctl.add_file();
        }
    }
    Ok(())
}

fn create_inner(
    dest: &Path,
    sources: &[Source],
    options: &CreateOptions,
    ctl: &JobCtl,
) -> Result<()> {
    validate_options(options.dictionary, options.solid_block, options.threads)?;
    let level = options.level.unwrap_or(5).min(9);
    let mut writer = sevenz_rust2::ArchiveWriter::create(dest).map_err(|e| map_error(e, false))?;
    let mut methods = content_methods(
        level,
        options.method,
        options.dictionary,
        options.threads,
        ctl,
    );
    if let Some(pwd) = &options.password {
        methods.push(aes_method(pwd));
        writer.set_encrypt_header(options.encrypt_names);
    } else {
        writer.set_encrypt_header(false);
    }
    writer.set_content_methods(methods);
    push_sources(
        &mut writer,
        sources,
        options.solid_block.unwrap_or(64 * 1024 * 1024),
        ctl,
    )?;
    writer.finish().map_err(|e| Error::io(dest, e))?;
    Ok(())
}

/// Entries from an opened archive, in the same shape as a listing.
fn entries_from(archive: &sevenz_rust2::Archive) -> Vec<Entry> {
    let encrypted = uses_aes(archive);
    archive
        .files
        .iter()
        .map(|f| entry_from_archive(f, encrypted))
        .collect()
}

/// A path without a trailing directory slash, matching the update plan's names.
fn plain_name(name: &str) -> &str {
    name.trim_end_matches('/')
}

/// Updates a 7z archive without touching unaffected solid blocks.
pub(super) fn update(
    dest: &Path,
    changes: &[super::update::Change],
    options: &super::update::UpdateOptions,
    ctl: &JobCtl,
) -> Result<super::update::UpdateReport> {
    use super::update as upd;

    validate_options(options.dictionary, options.solid_block, options.threads)?;
    let pwd_given = options.password.is_some();
    let pwd_str = options.password.as_deref().unwrap_or("");

    // An encrypted header makes every entry unreadable without the password. The reader
    // reports PasswordRequired when the encoded header has an AES coder and no password is
    // given, and MaybeBadPassword when decoding it fails for another password reason.
    let header_encrypted = matches!(
        open_with(dest, Password::empty()),
        Err(sevenz_rust2::Error::PasswordRequired | sevenz_rust2::Error::MaybeBadPassword(_))
    );

    if !pwd_given {
        match open_with(dest, Password::empty()) {
            Ok(r) if uses_aes(r.archive()) => return Err(Error::PasswordRequired),
            Ok(_) => {}
            Err(sevenz_rust2::Error::MaybeBadPassword(_)) => return Err(Error::PasswordRequired),
            Err(e) => return Err(map_error(e, false)),
        }
        if header_encrypted {
            return Err(Error::PasswordRequired);
        }
    }

    let pwd = Password::new(pwd_str);
    let reader = open_with(dest, pwd.clone()).map_err(|e| map_error(e, pwd_given))?;
    let archive = reader.archive().clone();
    // Close the reader: Windows will not let the final rename replace a file still open here.
    drop(reader);
    // A header-encrypted archive can have no content blocks at all (only directories or empty
    // files); it is still encrypted and must stay encrypted after an update.
    let encrypted = uses_aes(&archive) || header_encrypted;
    let plan = upd::plan_for(&entries_from(&archive), changes)?;
    let tmp = crate::atomic::temp_sibling(dest)?;
    let workdir = tempfile::Builder::new()
        .prefix("airpack-7z-")
        .tempdir()
        .map_err(|e| Error::io(std::env::temp_dir(), e))?;
    let result = (|| -> Result<super::update::UpdateReport> {
        let mut src = File::open(dest).map_err(|e| Error::io(dest, e))?;
        if encrypted {
            let threads = std::thread::available_parallelism()
                .map_or(1, |n| n.get() as u32)
                .min(8);
            // Reading the smallest block proves the password before any output is written.
            if let Some((block, _)) = archive
                .blocks
                .iter()
                .enumerate()
                .filter(|(_, b)| b.get_unpack_size() > 0)
                .min_by_key(|(_, b)| b.get_unpack_size())
            {
                let dec = BlockDecoder::new(threads, block, &archive, &pwd, &mut src);
                dec.for_each_entries(&mut |_e: &ArchiveEntry, data: &mut dyn Read| {
                    std::io::copy(data, &mut std::io::sink())
                        .map_err(|e| sevenz_rust2::Error::Io(e, "validate password".into()))?;
                    Ok(true)
                })
                // Anything failing while proving the password means the password is wrong or
                // the encrypted data is damaged; either way the update must not start.
                .map_err(|_| Error::WrongPasswordOrCorrupt)?;
            }
        }
        let level = options.level.unwrap_or(5).min(9);
        let mut writer =
            sevenz_rust2::ArchiveWriter::create(&tmp).map_err(|e| map_error(e, false))?;
        let mut methods = content_methods(
            level,
            super::Method::Auto,
            options.dictionary,
            options.threads,
            ctl,
        );
        if encrypted {
            // The archive is encrypted, so new and re-encoded blocks must be too. A password
            // given for a plain archive is used only to open it, never to encrypt new data.
            let p = options
                .password
                .as_deref()
                .expect("an encrypted archive needs a password before this point");
            methods.push(aes_method(p));
            writer.set_encrypt_header(header_encrypted || options.encrypt_names);
        } else {
            writer.set_encrypt_header(false);
        }
        writer.set_content_methods(methods);
        let threads = std::thread::available_parallelism()
            .map_or(1, |n| n.get() as u32)
            .min(8);

        for block_index in 0..archive.blocks.len() {
            ctl.check()?;
            let block_names: Vec<String> = {
                let dec = BlockDecoder::new(threads, block_index, &archive, &pwd, &mut src);
                dec.entries().iter().map(|e| e.name.clone()).collect()
            };
            let affected = block_names.iter().any(|n| {
                let n = plain_name(n);
                plan.remove.contains(n) || plan.replace.contains(n)
            });
            if !affected {
                // No entry changes inside the block: copy its packed bytes and only rename names.
                writer
                    .push_raw_block(&archive, block_index, &mut src, |e| {
                        let name = plain_name(&e.name);
                        plan.rename
                            .get(name)
                            .cloned()
                            .unwrap_or_else(|| name.to_string())
                    })
                    .map_err(|e| map_error(e, pwd_given))?;
                continue;
            }
            // Something inside changes: decode the block and re-encode the survivors.
            let mut survivors: Vec<(ArchiveEntry, PathBuf)> = Vec::new();
            {
                let dec = BlockDecoder::new(threads, block_index, &archive, &pwd, &mut src);
                let mut counter = 0usize;
                dec.for_each_entries(&mut |entry: &ArchiveEntry, data: &mut dyn Read| {
                    let name = plain_name(&entry.name);
                    if plan.remove.contains(name) || plan.replace.contains(name) {
                        let mut sink = std::io::sink();
                        std::io::copy(data, &mut sink)
                            .map_err(|e| sevenz_rust2::Error::Io(e, "drain".into()))?;
                        return Ok(true);
                    }
                    let mut kept = entry.clone();
                    kept.name = plan
                        .rename
                        .get(name)
                        .cloned()
                        .unwrap_or_else(|| name.to_string());
                    counter += 1;
                    let tp = workdir.path().join(format!("part{counter}"));
                    let mut f = File::create(&tp).map_err(|e| {
                        sevenz_rust2::Error::Io(e, "temp file for block entry".into())
                    })?;
                    std::io::copy(data, &mut f).map_err(|e| {
                        sevenz_rust2::Error::Io(e, "temp file for block entry".into())
                    })?;
                    survivors.push((kept, tp));
                    Ok(true)
                })
                .map_err(|e| map_error(e, pwd_given))?;
            }
            if !survivors.is_empty() {
                let entries: Vec<ArchiveEntry> = survivors.iter().map(|(e, _)| e.clone()).collect();
                let mut readers = Vec::with_capacity(survivors.len());
                for (_, p) in &survivors {
                    readers.push(SourceReader::new(
                        File::open(p).map_err(|e| Error::io(p, e))?,
                    ));
                }
                writer
                    .push_archive_entries(entries, readers)
                    .map_err(|e| map_error(e, pwd_given))?;
            }
            for (_, p) in survivors {
                let _ = fs::remove_file(p);
            }
        }

        // Close the source before the final rename; Windows refuses to replace an open file.
        drop(src);

        // Entries without a data stream (directories, empty files) are not part of any block.
        for e in archive.files.iter() {
            if e.has_stream {
                continue;
            }
            let name = plain_name(&e.name);
            if plan.remove.contains(name) || plan.replace.contains(name) {
                continue;
            }
            let mut kept = e.clone();
            kept.name = plan
                .rename
                .get(name)
                .cloned()
                .unwrap_or_else(|| name.to_string());
            writer
                .push_archive_entry(kept, None::<File>)
                .map_err(|e| map_error(e, pwd_given))?;
        }

        push_sources(
            &mut writer,
            &plan.adds,
            options.solid_block.unwrap_or(64 * 1024 * 1024),
            ctl,
        )?;
        writer.finish().map_err(|e| Error::io(&tmp, e))?;
        upd::verify_for(&tmp, &plan.expected, options.password.as_deref())?;
        upd::finish_for(&tmp, dest)?;
        Ok(upd::counts_for(&plan))
    })();
    drop(workdir);
    if result.is_err() {
        crate::atomic::cleanup(&tmp);
    }
    result
}
