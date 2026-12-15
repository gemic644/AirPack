//! Temporary files and atomic replacement.
//!
//! Updates are written next to the destination and swapped in only after they verify. On Unix
//! `rename` replaces atomically. On Windows `MoveFileExW` with `MOVEFILE_REPLACE_EXISTING`
//! asks the system for the same, though another program holding the destination without
//! delete sharing can still make it fail; callers must treat that as a normal failure and
//! keep the temporary file.

use std::fs;
use std::path::{Path, PathBuf};

use crate::error::{Error, Result};

/// A free temporary path next to `dest`, so the final rename stays on one file system.
pub fn temp_sibling(dest: &Path) -> Result<PathBuf> {
    let parent = dest
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let name = dest
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "archive".into());
    let pid = std::process::id();
    for i in 0..1000u32 {
        let candidate = parent.join(format!(".{name}.airpack-{pid}-{i}.tmp"));
        if !candidate.exists() {
            return Ok(candidate);
        }
    }
    Err(Error::io(
        parent,
        std::io::Error::new(std::io::ErrorKind::AlreadyExists, "no free temporary name"),
    ))
}

/// Replaces `dest` with `tmp`, atomically where the platform allows it.
pub fn replace(tmp: &Path, dest: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        if let Some(parent) = tmp.parent()
            && let Ok(dir) = fs::File::open(parent)
        {
            let _ = dir.sync_all();
        }
        fs::rename(tmp, dest).map_err(|e| Error::io(dest, e))
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::{
            MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
        };
        let wide = |p: &Path| {
            p.as_os_str()
                .encode_wide()
                .chain(std::iter::once(0))
                .collect::<Vec<u16>>()
        };
        let from = wide(tmp);
        let to = wide(dest);
        let ok = unsafe {
            MoveFileExW(
                from.as_ptr(),
                to.as_ptr(),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
        };
        if ok == 0 {
            return Err(Error::io(dest, std::io::Error::last_os_error()));
        }
        Ok(())
    }
    #[cfg(not(any(unix, windows)))]
    {
        fs::rename(tmp, dest).map_err(|e| Error::io(dest, e))
    }
}

/// Removes a temporary file, ignoring a missing one.
pub fn cleanup(tmp: &Path) {
    let _ = fs::remove_file(tmp);
}
