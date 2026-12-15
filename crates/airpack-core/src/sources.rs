//! Turning paths on disk into archive sources.

use std::path::{Path, PathBuf};

use crate::error::{Error, Result};
use crate::format::Source;
use crate::model::EntryKind;

/// Expands file and directory paths into sources.
///
/// A directory becomes a directory entry plus its contents, named relative to the argument's
/// own name, as 7-Zip does. Symbolic links are skipped. The result is sorted by name.
pub fn collect(paths: &[PathBuf]) -> Result<Vec<Source>> {
    let mut sources = Vec::new();
    for arg in paths {
        let meta = std::fs::symlink_metadata(arg).map_err(|e| Error::io(arg, e))?;
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            let base = arg
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "archive".into());
            walk(arg, &base, &mut sources)?;
        } else if meta.is_file() {
            let name = arg
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "file".into());
            sources.push(Source {
                path: arg.clone(),
                name,
                kind: EntryKind::File,
            });
        }
    }
    sources.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(sources)
}

fn walk(dir: &Path, name: &str, out: &mut Vec<Source>) -> Result<()> {
    out.push(Source {
        path: dir.to_path_buf(),
        name: name.to_string(),
        kind: EntryKind::Directory,
    });
    let mut entries: Vec<_> = std::fs::read_dir(dir)
        .map_err(|e| Error::io(dir, e))?
        .collect::<std::io::Result<Vec<_>>>()
        .map_err(|e| Error::io(dir, e))?;
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let path = entry.path();
        let meta = std::fs::symlink_metadata(&path).map_err(|e| Error::io(&path, e))?;
        if meta.file_type().is_symlink() {
            continue;
        }
        let child = format!("{name}/{}", entry.file_name().to_string_lossy());
        if meta.is_dir() {
            walk(&path, &child, out)?;
        } else if meta.is_file() {
            out.push(Source {
                path,
                name: child,
                kind: EntryKind::File,
            });
        }
    }
    Ok(())
}
