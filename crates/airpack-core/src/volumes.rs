//! Split archives: `name.7z.001`, `.002`, ... concatenated in order.

use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use crate::error::{Error, Result};

/// The part names of the set starting at `first`, until one is missing.
pub fn parts(first: &Path) -> std::io::Result<Vec<PathBuf>> {
    let name = first.to_string_lossy();
    let base = name.strip_suffix(".001").ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "not a .001 volume")
    })?;
    let base = PathBuf::from(base);
    let mut out = Vec::new();
    let mut index = 1u32;
    loop {
        let part = PathBuf::from(format!("{}.{index:03}", base.display()));
        if !part.exists() {
            break;
        }
        out.push(part);
        index += 1;
    }
    if out.is_empty() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "no volumes found",
        ));
    }
    Ok(out)
}

/// Whether a path names the first volume of a set.
pub fn is_first_volume(path: &Path) -> bool {
    path.to_string_lossy()
        .to_ascii_lowercase()
        .ends_with(".001")
}

/// Joins the set into a temporary file, returning it with the guard that removes it.
pub fn join(first: &Path) -> Result<(PathBuf, tempfile::TempPath)> {
    let parts = parts(first).map_err(|e| Error::io(first, e))?;
    let mut temp = tempfile::Builder::new()
        .prefix("airpack-join-")
        .tempfile()
        .map_err(|e| Error::io(std::env::temp_dir(), e))?;
    for part in &parts {
        let mut f = File::open(part).map_err(|e| Error::io(part, e))?;
        std::io::copy(&mut f, &mut temp).map_err(|e| Error::io(part, e))?;
    }
    temp.flush()
        .map_err(|e| Error::io(std::env::temp_dir(), e))?;
    let path = temp.path().to_path_buf();
    Ok((path, temp.into_temp_path()))
}

/// Splits `source` into `dest.001`, `dest.002`, ... of at most `size` bytes each.
pub fn split(source: &Path, dest: &Path, size: u64) -> Result<Vec<PathBuf>> {
    let mut input = File::open(source).map_err(|e| Error::io(source, e))?;
    let mut out = Vec::new();
    let mut index = 1u32;
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let part = PathBuf::from(format!("{}.{index:03}", dest.display()));
        let mut file = File::create(&part).map_err(|e| Error::io(&part, e))?;
        let mut written = 0u64;
        while written < size {
            let want = (size - written).min(buf.len() as u64) as usize;
            let n = input
                .read(&mut buf[..want])
                .map_err(|e| Error::io(source, e))?;
            if n == 0 {
                break;
            }
            file.write_all(&buf[..n]).map_err(|e| Error::io(&part, e))?;
            written += n as u64;
        }
        file.flush().map_err(|e| Error::io(&part, e))?;
        if written == 0 {
            let _ = std::fs::remove_file(&part);
            break;
        }
        out.push(part);
        index += 1;
        if written < size {
            break;
        }
    }
    if out.is_empty() {
        return Err(Error::NotSupported("nothing to split".into()));
    }
    Ok(out)
}
