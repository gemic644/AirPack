//! Hashes and checksums.

use std::fs::File;
use std::io::Read;
use std::path::Path;

use sha2::{Digest, Sha256};

use crate::error::{Error, Result};
use crate::job::JobCtl;

/// A computed checksum.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checksum {
    /// The algorithm's name, as used on the command line.
    pub algorithm: &'static str,
    /// The digest, lowercase hex.
    pub hex: String,
}

/// The checksum algorithms AirPack can compute.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Algorithm {
    /// CRC-32.
    Crc32,
    /// SHA-256.
    Sha256,
}

impl Algorithm {
    /// Parses an algorithm name.
    pub fn parse(name: &str) -> Option<Self> {
        match name.to_ascii_lowercase().as_str() {
            "crc32" | "crc-32" => Some(Self::Crc32),
            "sha256" | "sha-256" => Some(Self::Sha256),
            _ => None,
        }
    }

    /// The algorithm's name.
    pub fn name(self) -> &'static str {
        match self {
            Self::Crc32 => "crc32",
            Self::Sha256 => "sha256",
        }
    }
}

/// Computes a file's checksum, reporting progress and checking cancellation.
pub fn file(path: &Path, algorithm: Algorithm, ctl: &JobCtl) -> Result<Checksum> {
    let mut f = File::open(path).map_err(|e| Error::io(path, e))?;
    let mut buf = vec![0u8; 64 * 1024];
    let mut crc = crc32fast::Hasher::new();
    let mut sha = Sha256::new();
    loop {
        ctl.check()?;
        let n = f.read(&mut buf).map_err(|e| Error::io(path, e))?;
        if n == 0 {
            break;
        }
        ctl.add_bytes(n as u64);
        match algorithm {
            Algorithm::Crc32 => crc.update(&buf[..n]),
            Algorithm::Sha256 => sha.update(&buf[..n]),
        }
    }
    let hex = match algorithm {
        Algorithm::Crc32 => format!("{:08x}", crc.finalize()),
        Algorithm::Sha256 => {
            let digest = sha.finalize();
            let mut s = String::with_capacity(64);
            for b in digest {
                let _ = write!(s, "{b:02x}");
            }
            s
        }
    };
    Ok(Checksum {
        algorithm: algorithm.name(),
        hex,
    })
}

use std::fmt::Write as _;
