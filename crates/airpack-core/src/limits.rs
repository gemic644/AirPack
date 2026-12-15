//! Limits applied while reading and extracting untrusted archives.

use crate::error::{Error, Result};

/// Limits for one extraction or test run.
///
/// The declared limits are checked before anything is written. The output limit is enforced
/// while writing, which is what stops decompression bombs in formats that do not declare
/// their size.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// Maximum number of entries in the archive.
    pub max_entries: u64,
    /// Maximum total declared uncompressed size.
    pub max_total_size: u64,
    /// Maximum bytes actually written for one extraction.
    pub max_output_bytes: u64,
    /// Maximum allowed ratio of output bytes to archive bytes (0 disables the check).
    pub max_ratio: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_entries: 1_000_000,
            max_total_size: 1 << 40,   // 1 TiB declared
            max_output_bytes: 1 << 40, // 1 TiB written
            max_ratio: 10_000,
        }
    }
}

impl Limits {
    /// Checks a listed archive against the declared limits.
    pub fn check_declared(&self, entries: usize, total_size: u64) -> Result<()> {
        if entries as u64 > self.max_entries {
            return Err(Error::LimitExceeded(format!(
                "{} entries, limit {}",
                entries, self.max_entries
            )));
        }
        if total_size > self.max_total_size {
            return Err(Error::LimitExceeded(format!(
                "declared size {} bytes, limit {}",
                total_size, self.max_total_size
            )));
        }
        Ok(())
    }

    /// Checks how much has been written so far.
    pub fn check_written(&self, written: u64, archive_bytes: u64) -> Result<()> {
        if written > self.max_output_bytes {
            return Err(Error::LimitExceeded(format!(
                "wrote {} bytes, limit {}",
                written, self.max_output_bytes
            )));
        }
        if self.max_ratio > 0
            && archive_bytes > 0
            && written / archive_bytes.max(1) > self.max_ratio
        {
            return Err(Error::LimitExceeded(format!(
                "compression ratio above {}",
                self.max_ratio
            )));
        }
        Ok(())
    }
}
