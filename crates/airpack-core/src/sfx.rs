//! Self-extracting archives: a stub program with an archive and a trailer appended.
//!
//! Layout: `[stub executable][archive bytes][trailer]`, where the trailer is the eight-byte
//! magic `AIRPSFX1`, the archive's offset, and its length, both little-endian `u64`.
//!
//! The stub ignores the appended bytes; this module reads them, and the desktop app extracts
//! itself when it starts with a payload attached.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use crate::atomic;
use crate::error::{Error, Result};

/// The trailer marker.
pub const MAGIC: &[u8; 8] = b"AIRPSFX1";
/// The trailer's size: magic, offset, length.
pub const TRAILER_LEN: u64 = 24;

/// Where the archive sits inside a self-extracting file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Payload {
    /// Byte offset of the archive.
    pub offset: u64,
    /// Length of the archive in bytes.
    pub length: u64,
}

/// Reads the trailer of `path`, if it has one.
pub fn read_payload(path: &Path) -> Result<Option<Payload>> {
    let mut file = File::open(path).map_err(|e| Error::io(path, e))?;
    let len = file.metadata().map_err(|e| Error::io(path, e))?.len();
    if len < TRAILER_LEN {
        return Ok(None);
    }
    file.seek(SeekFrom::End(-(TRAILER_LEN as i64)))
        .map_err(|e| Error::io(path, e))?;
    let mut trailer = [0u8; TRAILER_LEN as usize];
    file.read_exact(&mut trailer)
        .map_err(|e| Error::io(path, e))?;
    if &trailer[..8] != MAGIC {
        return Ok(None);
    }
    let offset = u64::from_le_bytes(trailer[8..16].try_into().expect("8 bytes"));
    let length = u64::from_le_bytes(trailer[16..24].try_into().expect("8 bytes"));
    if offset
        .checked_add(length)
        .and_then(|end| end.checked_add(TRAILER_LEN))
        != Some(len)
    {
        return Err(Error::Corrupt(
            "SFX trailer does not match the file size".into(),
        ));
    }
    Ok(Some(Payload { offset, length }))
}

/// Copies the embedded archive to a temporary file and returns it with its guard.
pub fn payload_to_temp(path: &Path, payload: Payload) -> Result<tempfile::TempPath> {
    let mut file = File::open(path).map_err(|e| Error::io(path, e))?;
    file.seek(SeekFrom::Start(payload.offset))
        .map_err(|e| Error::io(path, e))?;
    let mut temp = tempfile::Builder::new()
        .prefix("airpack-sfx-")
        .tempfile()
        .map_err(|e| Error::io(std::env::temp_dir(), e))?;
    std::io::copy(&mut file.take(payload.length), &mut temp).map_err(|e| Error::io(path, e))?;
    temp.flush()
        .map_err(|e| Error::io(std::env::temp_dir(), e))?;
    Ok(temp.into_temp_path())
}

/// Builds a self-extracting file from `stub` and `archive`.
pub fn build(stub: &Path, archive: &Path, dest: &Path) -> Result<()> {
    let tmp = atomic::temp_sibling(dest)?;
    let result = (|| -> Result<()> {
        let mut out = File::create(&tmp).map_err(|e| Error::io(&tmp, e))?;
        let mut stub_file = File::open(stub).map_err(|e| Error::io(stub, e))?;
        let offset = std::io::copy(&mut stub_file, &mut out).map_err(|e| Error::io(stub, e))?;
        let mut archive_file = File::open(archive).map_err(|e| Error::io(archive, e))?;
        let length =
            std::io::copy(&mut archive_file, &mut out).map_err(|e| Error::io(archive, e))?;
        out.write_all(MAGIC).map_err(|e| Error::io(&tmp, e))?;
        out.write_all(&offset.to_le_bytes())
            .map_err(|e| Error::io(&tmp, e))?;
        out.write_all(&length.to_le_bytes())
            .map_err(|e| Error::io(&tmp, e))?;
        out.flush().map_err(|e| Error::io(&tmp, e))?;
        atomic::replace(&tmp, dest)
    })();
    if result.is_err() {
        atomic::cleanup(&tmp);
    }
    result
}

/// The folder a stub extracts into: next to the executable, named after it without extension.
pub fn extraction_dir(exe: &Path) -> PathBuf {
    let parent = exe.parent().unwrap_or_else(|| Path::new("."));
    let stem = exe
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "airpack".into());
    parent.join(stem)
}
