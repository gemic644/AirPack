//! 7z: listing, extraction, testing and creation.

use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

use sevenz_rust2::encoder_options::{AesEncoderOptions, EncoderOptions, Lzma2Options};
use sevenz_rust2::{
    ArchiveEntry, ArchiveReader, BlockDecoder, EncoderConfiguration, EncoderMethod, Password,
    SourceReader,
};

use super::{
    CreateOptions, Entry, ExtractOptions, ExtractReport, FormatId, JobCtl, Limits, OpenOptions,
    Source, TestReport, archive_size, pump,
};
use crate::error::{Error, Result};
use crate::model::{ArchiveInfo, EntryKind};
use crate::safety::{self, Written};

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

/// Lists a 7z archive.
pub(super) fn list(path: &Path, options: &OpenOptions) -> Result<ArchiveInfo> {
    let archive = open(path, options.password.as_deref())?;
    let files = &archive.archive().files;
    let mut entries = Vec::with_capacity(files.len());
    for f in files {
        entries.push(Entry {
            path: f.name.clone(),
            kind: if f.is_directory {
                EntryKind::Directory
            } else {
                EntryKind::File
            },
            size: f.size,
            packed: f.compressed_size,
            crc: f.has_crc.then_some(f.crc as u32),
            encrypted: false,
            method: None,
            mtime: None,
        });
    }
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

fn content_methods(level: u8, ctl: &JobCtl) -> Vec<EncoderConfiguration> {
    if level == 0 {
        return vec![EncoderConfiguration::new(EncoderMethod::COPY)];
    }
    let threads = std::thread::available_parallelism()
        .map_or(1, |n| n.get() as u32)
        .min(8);
    let dict = dict_for_level(level);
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

/// Adds sources to an open writer: data files in solid groups, then the entries without data.
fn push_sources(
    writer: &mut sevenz_rust2::ArchiveWriter<File>,
    sources: &[Source],
    ctl: &JobCtl,
) -> Result<()> {
    const SOLID_TARGET: u64 = 64 * 1024 * 1024;
    let mut group_entries: Vec<ArchiveEntry> = Vec::new();
    let mut group_readers: Vec<SourceReader<File>> = Vec::new();
    let mut group_bytes = 0u64;
    for src in sources {
        ctl.check()?;
        if src.kind == EntryKind::Directory {
            continue;
        }
        let file = File::open(&src.path).map_err(|e| Error::io(&src.path, e))?;
        let size = file
            .metadata()
            .map(|m| m.len())
            .map_err(|e| Error::io(&src.path, e))?;
        if size == 0 {
            continue;
        }
        if group_bytes + size > SOLID_TARGET && !group_entries.is_empty() {
            writer
                .push_archive_entries(
                    std::mem::take(&mut group_entries),
                    std::mem::take(&mut group_readers),
                )
                .map_err(|e| map_error(e, false))?;
            group_bytes = 0;
        }
        let mut entry = ArchiveEntry::new_file(&src.name);
        entry.size = size;
        group_entries.push(entry);
        group_readers.push(SourceReader::new(file));
        group_bytes += size;
    }
    if !group_entries.is_empty() {
        writer
            .push_archive_entries(group_entries, group_readers)
            .map_err(|e| map_error(e, false))?;
    }
    for src in sources {
        if src.kind == EntryKind::Directory {
            writer
                .push_archive_entry(ArchiveEntry::new_directory(&src.name), None::<File>)
                .map_err(|e| map_error(e, false))?;
        } else if std::fs::metadata(&src.path)
            .map(|m| m.len() == 0)
            .unwrap_or(false)
        {
            let mut e = ArchiveEntry::new_file(&src.name);
            e.has_stream = false;
            writer
                .push_archive_entry(e, None::<File>)
                .map_err(|e| map_error(e, false))?;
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
    let level = options.level.unwrap_or(5).min(9);
    let mut writer = sevenz_rust2::ArchiveWriter::create(dest).map_err(|e| map_error(e, false))?;
    let mut methods = content_methods(level, ctl);
    if let Some(pwd) = &options.password {
        methods.push(aes_method(pwd));
        writer.set_encrypt_header(options.encrypt_names);
    } else {
        writer.set_encrypt_header(false);
    }
    writer.set_content_methods(methods);
    push_sources(&mut writer, sources, ctl)?;
    writer.finish().map_err(|e| Error::io(dest, e))?;
    Ok(())
}

/// Entries from an opened archive, in the same shape as a listing.
fn entries_from(archive: &sevenz_rust2::Archive) -> Vec<Entry> {
    archive
        .files
        .iter()
        .map(|f| Entry {
            path: f.name.clone(),
            kind: if f.is_directory {
                EntryKind::Directory
            } else {
                EntryKind::File
            },
            size: f.size,
            packed: f.compressed_size,
            crc: f.has_crc.then_some(f.crc as u32),
            encrypted: false,
            method: None,
            mtime: None,
        })
        .collect()
}

/// Updates a 7z archive without touching unaffected solid blocks.
pub(super) fn update(
    dest: &Path,
    changes: &[super::update::Change],
    options: &super::update::UpdateOptions,
    ctl: &JobCtl,
) -> Result<super::update::UpdateReport> {
    use super::update as upd;

    let pwd_given = options.password.is_some();
    let pwd_str = options.password.as_deref().unwrap_or("");

    // An encrypted header makes every entry unreadable without the password.
    let header_encrypted = matches!(
        open_with(dest, Password::empty()),
        Err(sevenz_rust2::Error::MaybeBadPassword(_))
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
    let reader = sevenz_rust2::ArchiveReader::open(dest, pwd.clone())
        .map_err(|e| map_error(e, pwd_given))?;
    let archive = reader.archive().clone();
    // Close the reader: Windows will not let the final rename replace a file still open here.
    drop(reader);
    let encrypted = uses_aes(&archive);
    let plan = upd::plan_for(&entries_from(&archive), changes)?;
    let tmp = crate::atomic::temp_sibling(dest)?;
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
        let mut methods = content_methods(level, ctl);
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
            let affected = block_names
                .iter()
                .any(|n| plan.remove.contains(n) || plan.replace.contains(n));
            if !affected {
                // No entry changes inside the block: copy its packed bytes and only rename names.
                writer
                    .push_raw_block(&archive, block_index, &mut src, |e| {
                        plan.rename
                            .get(&e.name)
                            .cloned()
                            .unwrap_or_else(|| e.name.clone())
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
                    if plan.remove.contains(&entry.name) || plan.replace.contains(&entry.name) {
                        let mut sink = std::io::sink();
                        std::io::copy(data, &mut sink)
                            .map_err(|e| sevenz_rust2::Error::Io(e, "drain".into()))?;
                        return Ok(true);
                    }
                    let mut kept = entry.clone();
                    if let Some(n) = plan.rename.get(&entry.name) {
                        kept.name = n.clone();
                    }
                    counter += 1;
                    let tp = tmp.with_extension(format!("part{counter}"));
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
            if plan.remove.contains(&e.name) || plan.replace.contains(&e.name) {
                continue;
            }
            let mut kept = e.clone();
            if let Some(n) = plan.rename.get(&e.name) {
                kept.name = n.clone();
            }
            writer
                .push_archive_entry(kept, None::<File>)
                .map_err(|e| map_error(e, pwd_given))?;
        }

        push_sources(&mut writer, &plan.adds, ctl)?;
        writer.finish().map_err(|e| Error::io(&tmp, e))?;
        upd::verify_for(&tmp, &plan.expected, options.password.as_deref())?;
        upd::finish_for(&tmp, dest)?;
        Ok(upd::counts_for(&plan))
    })();
    if result.is_err() {
        crate::atomic::cleanup(&tmp);
    }
    let _ = encrypted;
    result
}
