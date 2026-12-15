//! Updating existing archives.
//!
//! Every update writes a new archive next to the old one, verifies the entry set, and only
//! then replaces the old file. The old archive is never opened for writing.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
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
    /// Remove the entry with this path.
    Remove(String),
    /// Rename an entry.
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
    let mut remove = BTreeSet::new();
    let mut replace = BTreeSet::new();
    let mut rename = BTreeMap::new();
    let mut adds = Vec::new();
    let mut current: BTreeSet<String> = existing.iter().map(|e| e.path.clone()).collect();

    for change in changes {
        match change {
            Change::Add(src) => {
                crate::safety::validate(&src.name)?;
                replace.insert(src.name.clone());
                adds.push(src.clone());
            }
            Change::Remove(path) => {
                remove.insert(path.clone());
            }
            Change::Rename { from, to } => {
                crate::safety::validate(to)?;
                rename.insert(from.clone(), to.clone());
            }
        }
    }
    let replaced = replace.iter().filter(|n| current.contains(*n)).count() as u64;
    let removed = remove.iter().filter(|n| current.contains(*n)).count() as u64;
    let renamed = rename.keys().filter(|n| current.contains(*n)).count() as u64;

    let renamed_from: BTreeSet<String> = rename.keys().cloned().collect();
    let renamed_to: Vec<String> = rename.values().cloned().collect();
    current.retain(|n| !remove.contains(n) && !replace.contains(n) && !renamed_from.contains(n));
    for to in renamed_to {
        if !current.insert(to.clone()) {
            return Err(Error::DuplicateNames);
        }
    }
    let mut added_names = BTreeSet::new();
    for src in &adds {
        if !added_names.insert(src.name.clone()) {
            return Err(Error::DuplicateNames);
        }
        current.insert(src.name.clone());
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
        let out = File::create(&tmp).map_err(|e| Error::io(&tmp, e))?;
        let mut zip = zip::ZipWriter::new(out).set_auto_large_file();
        for i in 0..src.len() {
            ctl.check()?;
            let f = src.by_index_raw(i).map_err(Error::Zip)?;
            let name = f
                .name()
                .map_err(|_| Error::Corrupt("non-UTF-8 entry name".into()))?
                .to_string();
            if plan.remove.contains(&name) || plan.replace.contains(&name) {
                continue;
            }
            let new_name = plan.rename.get(&name).cloned().unwrap_or(name);
            zip.raw_copy_file_rename(f, new_name).map_err(Error::Zip)?;
        }
        // Windows refuses to replace a file another handle still has open, so close the
        // source archive before the final rename.
        drop(src);
        for src in &plan.adds {
            ctl.check()?;
            zip_fmt::write_source(&mut zip, src, options.level, write_pwd, ctl)?;
        }
        zip.finish().map_err(Error::Zip)?;
        verify(&tmp, &plan.expected, write_pwd)?;
        finish(&tmp, dest)?;
        Ok(counts(&plan))
    })();
    if result.is_err() {
        atomic::cleanup(&tmp);
    }
    result
}

// Silicon: shared helpers used by the 7z and tar updaters live here to keep the plan rules in
// one place; the backend modules call back for the format-specific parts.
pub(super) fn plan_for(entries: &[super::Entry], changes: &[Change]) -> Result<Plan> {
    plan(entries, changes)
}

pub(super) fn verify_for(path: &Path, expected: &[String], password: Option<&str>) -> Result<()> {
    verify(path, expected, password)
}

pub(super) fn finish_for(tmp: &Path, dest: &Path) -> Result<()> {
    finish(tmp, dest)
}

pub(super) fn counts_for(plan: &Plan) -> UpdateReport {
    counts(plan)
}
