//! Updating existing archives.
//!
//! Every update writes a new archive next to the old one, verifies the entry set, and only
//! then replaces the old file. The old archive is never opened for writing.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;

use super::Source;
use super::sevenz_fmt;
use super::{FormatId, JobCtl, OpenOptions, zip_fmt};
use crate::atomic;
use crate::error::{Error, Result};

/// One change to apply to an archive.
#[derive(Debug, Clone)]
pub enum Change {
    /// Add a file or directory, replacing an entry with the same name.
    Add(Source),
    /// Remove the entry with this path. A path that is not in the archive is ignored.
    Remove(String),
    /// Rename an entry. A current path that is not in the archive is ignored.
    Rename {
        /// The current path.
        from: String,
        /// The new path.
        to: String,
    },
}

/// What an update did.
#[derive(Debug, Clone, Default)]
pub struct UpdateReport {
    /// Entries added.
    pub added: u64,
    /// Entries replaced by an added source.
    pub replaced: u64,
    /// Entries removed.
    pub removed: u64,
    /// Entries renamed.
    pub renamed: u64,
    /// Entries in the archive afterwards.
    pub entries: u64,
}

/// Options for updating.
#[derive(Debug, Clone, Default)]
pub struct UpdateOptions {
    /// The password for reading and for new encrypted entries.
    pub password: Option<String>,
    /// Whether new entries encrypt file names (7z).
    pub encrypt_names: bool,
    /// Compression level for new or re-encoded data.
    pub level: Option<u8>,
    /// Dictionary size for new or re-encoded blocks (7z).
    pub dictionary: Option<u32>,
    /// Solid block size for newly added files (7z).
    pub solid_block: Option<u64>,
    /// Encoder threads for new or re-encoded blocks (7z).
    pub threads: Option<u32>,
}

/// The plan shared by the backends, derived from the current listing and the changes.
pub(super) struct Plan {
    pub(super) remove: BTreeSet<String>,
    pub(super) replace: BTreeSet<String>,
    pub(super) rename: BTreeMap<String, String>,
    pub(super) adds: Vec<Source>,
    pub(super) expected: Vec<String>,
    pub(super) replaced: u64,
    pub(super) removed: u64,
    pub(super) renamed: u64,
}

fn plan(existing: &[super::Entry], changes: &[Change]) -> Result<Plan> {
    // A directory entry may be stored with a trailing slash, as tar writes it. Every name in
    // the plan is without one, and the backends match on names without one.
    let plain = |name: &str| name.trim_end_matches('/').to_string();
    let mut remove = BTreeSet::new();
    let mut replace = BTreeSet::new();
    let mut rename = BTreeMap::new();
    let mut adds = Vec::new();
    let mut current: BTreeSet<String> = BTreeSet::new();
    for e in existing {
        let name = plain(&e.path);
        if !current.insert(name) {
            // Two entries whose names differ only by a trailing slash: the archive is damaged.
            return Err(Error::DuplicateNames);
        }
    }
    let existing_names = current.clone();

    for change in changes {
        match change {
            Change::Add(src) => {
                crate::safety::validate_source(&src.name)?;
                replace.insert(plain(&src.name));
                adds.push(src.clone());
            }
            Change::Remove(path) => {
                remove.insert(plain(path));
            }
            Change::Rename { from, to } => {
                // A name written into the archive: it must not have a "." component, which a
                // reader would drop and so never find the entry again by its folder.
                crate::safety::validate_source(to)?;
                rename.insert(plain(from), plain(to));
            }
        }
    }
    // Renaming a name that is not in the archive changes nothing, like removing one that is
    // not there. It also must not add a target to the expected entries that will not exist.
    let rename: BTreeMap<String, String> = rename
        .into_iter()
        .filter(|(from, _)| existing_names.contains(from))
        .collect();
    let replaced = replace
        .iter()
        .filter(|n| existing_names.contains(*n))
        .count() as u64;
    let removed = remove
        .iter()
        .filter(|n| existing_names.contains(*n))
        .count() as u64;
    let renamed = rename.len() as u64;

    let renamed_from: BTreeSet<String> = rename.keys().cloned().collect();
    current.retain(|n| !remove.contains(n) && !replace.contains(n) && !renamed_from.contains(n));
    for to in rename.values() {
        if !current.insert(to.clone()) {
            return Err(Error::DuplicateNames);
        }
    }
    let mut added_names = BTreeSet::new();
    for src in &adds {
        let name = plain(&src.name);
        if !added_names.insert(name.clone()) || !current.insert(name) {
            return Err(Error::DuplicateNames);
        }
    }
    let mut expected: Vec<String> = current.into_iter().collect();
    expected.sort();
    Ok(Plan {
        remove,
        replace,
        rename,
        adds,
        expected,
        replaced,
        removed,
        renamed,
    })
}

/// Updates an archive in place, atomically.
pub fn update(
    dest: &Path,
    format: FormatId,
    changes: &[Change],
    options: &UpdateOptions,
    ctl: &JobCtl,
) -> Result<UpdateReport> {
    if changes.is_empty() {
        return Err(Error::NotSupported("no changes".into()));
    }
    if crate::sfx::read_payload(dest)?.is_some() {
        return Err(Error::NotSupported(
            "SFX archives are read-only; extract them instead".into(),
        ));
    }
    match format {
        FormatId::Zip => zip_update(dest, changes, options, ctl),
        FormatId::SevenZip => sevenz_fmt::update(dest, changes, options, ctl),
        FormatId::Tar
        | FormatId::TarGz
        | FormatId::TarBz2
        | FormatId::TarXz
        | FormatId::TarZstd => super::tar_fmt::update(dest, format, changes, options, ctl),
        other => Err(Error::NotSupported(format!(
            "updating {} is not supported",
            other.name()
        ))),
    }
}

fn counts(plan: &Plan) -> UpdateReport {
    UpdateReport {
        added: plan.adds.len() as u64,
        replaced: plan.replaced,
        removed: plan.removed,
        renamed: plan.renamed,
        entries: plan.expected.len() as u64,
    }
}

/// Checks that a written archive contains exactly the planned entries.
fn verify(path: &Path, expected: &[String], password: Option<&str>) -> Result<()> {
    let info = super::list(
        path,
        &OpenOptions {
            password: password.map(str::to_string),
        },
    )?;
    verify_listing(&info, expected)
}

/// The same check on a listing already read.
fn verify_listing(info: &super::ArchiveInfo, expected: &[String]) -> Result<()> {
    let mut actual: Vec<String> = Vec::with_capacity(info.entries.len());
    for e in &info.entries {
        let mut name = e.path.clone();
        while name.ends_with('/') {
            name.pop();
        }
        actual.push(name);
    }
    actual.sort();
    let expected: Vec<String> = expected
        .iter()
        .map(|n| {
            let mut n = n.clone();
            while n.ends_with('/') {
                n.pop();
            }
            n
        })
        .collect();
    let mut expected = expected;
    expected.sort();
    if actual != expected {
        let missing: Vec<&String> = expected.iter().filter(|e| !actual.contains(e)).collect();
        let extra: Vec<&String> = actual.iter().filter(|a| !expected.contains(a)).collect();
        return Err(Error::VerificationFailed(format!(
            "missing {missing:?}, unexpected {extra:?}"
        )));
    }
    Ok(())
}

/// Replaces the destination with the verified temporary file.
fn finish(tmp: &Path, dest: &Path) -> Result<()> {
    atomic::replace(tmp, dest)
}

fn zip_update(
    dest: &Path,
    changes: &[Change],
    options: &UpdateOptions,
    ctl: &JobCtl,
) -> Result<UpdateReport> {
    let listing = zip_fmt::list(
        dest,
        &OpenOptions {
            password: options.password.clone(),
        },
    )?;
    if listing.duplicate_names {
        return Err(Error::DuplicateNames);
    }
    let archive_encrypted = zip_fmt::has_encrypted(dest)?;
    if archive_encrypted {
        match options.password.as_deref() {
            Some(pwd) => zip_fmt::validate_password(dest, pwd)?,
            None => return Err(Error::PasswordRequired),
        }
    }
    let write_pwd = if archive_encrypted {
        options.password.as_deref()
    } else {
        None
    };
    let plan = plan(&listing.entries, changes)?;
    let tmp = atomic::temp_sibling(dest)?;
    let result = (|| -> Result<UpdateReport> {
        let mut src = zip::ZipArchive::new(File::open(dest).map_err(|e| Error::io(dest, e))?)
            .map_err(Error::Zip)?;
        let mut raw_src = File::open(dest).map_err(|e| Error::io(dest, e))?;
        let out = File::create(&tmp).map_err(|e| Error::io(&tmp, e))?;
        let mut zip = zip::ZipWriter::new(out).set_auto_large_file();
        let mut dos_patches: Vec<DosPatch> = Vec::new();
        for i in 0..src.len() {
            ctl.check()?;
            let f = src.by_index_raw(i).map_err(Error::Zip)?;
            // Directory entries are stored with a trailing slash, while the plan and the
            // listing name them without one.
            let raw = f
                .name()
                .map_err(|_| Error::Corrupt("non-UTF-8 entry name".into()))?;
            let name = raw.trim_end_matches('/');
            let is_dir = f.is_dir();
            if plan.remove.contains(name) || plan.replace.contains(name) {
                continue;
            }
            let renamed = plan.rename.get(name).cloned();
            let invalid_dos = f.last_modified().is_none();
            let output_name = match &renamed {
                Some(to) => directory_entry_name(to, is_dir).into_bytes(),
                None => f.name_raw().to_vec(),
            };
            if invalid_dos {
                let local_offset = f
                    .header_start()
                    .checked_add(10)
                    .ok_or_else(|| Error::Corrupt("zip: local header offset overflow".into()))?;
                let central_offset = f
                    .central_header_start()
                    .checked_add(12)
                    .ok_or_else(|| Error::Corrupt("zip: central header offset overflow".into()))?;
                let (local_time, local_date) = read_dos_fields(&mut raw_src, local_offset)?;
                let (central_time, central_date) = read_dos_fields(&mut raw_src, central_offset)?;
                dos_patches.push(DosPatch {
                    name: output_name,
                    local_time,
                    local_date,
                    central_time,
                    central_date,
                });
            }
            match renamed {
                Some(to) => {
                    let new_name = directory_entry_name(&to, is_dir);
                    zip.raw_copy_file_rename(f, new_name).map_err(Error::Zip)?;
                }
                None => {
                    // The stored name, its directory spelling and its metadata stay as they
                    // were; rebuilding every directory name would change names like `dir//`.
                    zip.raw_copy_file(f).map_err(Error::Zip)?;
                }
            }
        }
        // Windows refuses to replace a file another handle still has open, so close the
        // source archive before the final rename.
        drop(src);
        drop(raw_src);
        for src in &plan.adds {
            ctl.check()?;
            zip_fmt::write_source(
                &mut zip,
                src,
                options.level,
                super::Method::Auto,
                write_pwd,
                ctl,
            )?;
        }
        drop(zip.finish().map_err(Error::Zip)?);
        patch_dos_fields(&tmp, &dos_patches)?;
        verify(&tmp, &plan.expected, write_pwd)?;
        finish(&tmp, dest)?;
        Ok(counts(&plan))
    })();
    if result.is_err() {
        atomic::cleanup(&tmp);
    }
    result
}

/// The stored name for a directory entry, keeping the slash convention zip uses.
fn directory_entry_name(name: &str, is_dir: bool) -> String {
    if is_dir && !name.ends_with('/') && !name.ends_with('\\') {
        format!("{name}/")
    } else {
        name.to_string()
    }
}

/// The raw DOS fields of an entry whose date is not representable as a [`zip::DateTime`].
struct DosPatch {
    name: Vec<u8>,
    local_time: u16,
    local_date: u16,
    central_time: u16,
    central_date: u16,
}

fn read_dos_fields(file: &mut File, offset: u64) -> Result<(u16, u16)> {
    let mut bytes = [0u8; 4];
    file.seek(SeekFrom::Start(offset))
        .map_err(|e| Error::io("<zip header>", e))?;
    file.read_exact(&mut bytes)
        .map_err(|e| Error::Corrupt(format!("zip: truncated entry header: {e}")))?;
    let time = u16::from_le_bytes([bytes[0], bytes[1]]);
    let date = u16::from_le_bytes([bytes[2], bytes[3]]);
    Ok((time, date))
}

fn write_dos_fields(file: &mut File, offset: u64, time: u16, date: u16) -> Result<()> {
    file.seek(SeekFrom::Start(offset))
        .map_err(|e| Error::io("<zip header>", e))?;
    file.write_all(&time.to_le_bytes())
        .map_err(|e| Error::io("<zip header>", e))?;
    file.write_all(&date.to_le_bytes())
        .map_err(|e| Error::io("<zip header>", e))?;
    Ok(())
}

/// Restores raw DOS date/time fields that the zip writer would replace with the current time.
fn patch_dos_fields(path: &Path, patches: &[DosPatch]) -> Result<()> {
    if patches.is_empty() {
        return Ok(());
    }
    let mut archive = zip::ZipArchive::new(File::open(path).map_err(|e| Error::io(path, e))?)
        .map_err(Error::Zip)?;
    let mut offsets = Vec::new();
    for i in 0..archive.len() {
        let entry = archive.by_index_raw(i).map_err(Error::Zip)?;
        if let Some(patch) = patches
            .iter()
            .find(|p| p.name.as_slice() == entry.name_raw())
        {
            offsets.push((entry.header_start(), entry.central_header_start(), patch));
        }
    }
    drop(archive);
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .map_err(|e| Error::io(path, e))?;
    for (local, central, patch) in offsets {
        let local_at = local
            .checked_add(10)
            .ok_or_else(|| Error::Corrupt("zip: local header offset overflow".into()))?;
        write_dos_fields(&mut file, local_at, patch.local_time, patch.local_date)?;
        let central_at = central
            .checked_add(12)
            .ok_or_else(|| Error::Corrupt("zip: central header offset overflow".into()))?;
        write_dos_fields(
            &mut file,
            central_at,
            patch.central_time,
            patch.central_date,
        )?;
    }
    file.flush().map_err(|e| Error::io(path, e))?;
    Ok(())
}

// Silicon: shared helpers used by the 7z and tar updaters live here to keep the plan rules in
// one place; the backend modules call back for the format-specific parts.
pub(super) fn plan_for(entries: &[super::Entry], changes: &[Change]) -> Result<Plan> {
    plan(entries, changes)
}

pub(super) fn verify_for(path: &Path, expected: &[String], password: Option<&str>) -> Result<()> {
    verify(path, expected, password)
}

/// Checks a written tar archive as the format it was written as. A tar emptied of every entry
/// has no header left to recognise it by, which a listing by content would refuse.
pub(super) fn verify_tar(
    path: &Path,
    dest: &Path,
    format: FormatId,
    expected: &[String],
) -> Result<()> {
    let info = super::tar_fmt::list(path, format)?;
    verify_listing(&info, expected)?;
    match super::detect_named(path, dest) {
        Ok(detected) if detected == format => Ok(()),
        Ok(detected) => Err(Error::VerificationFailed(format!(
            "written archive detects as {}, not {}",
            detected.name(),
            format.name()
        ))),
        Err(_) => Err(Error::VerificationFailed(format!(
            "written archive no longer detects as {}",
            format.name()
        ))),
    }
}

pub(super) fn finish_for(tmp: &Path, dest: &Path) -> Result<()> {
    finish(tmp, dest)
}

pub(super) fn counts_for(plan: &Plan) -> UpdateReport {
    counts(plan)
}
