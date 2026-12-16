//! Hashes and checksums.

use std::fs::File;
use std::io::Read;
use std::path::Path;

use md5::Md5;
use sha1::Sha1;
use sha2::{Digest, Sha256, Sha384, Sha512};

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
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Algorithm {
    /// CRC-32.
    Crc32,
    /// MD5, for compatibility with old archives and manifests.
    Md5,
    /// SHA-1.
    Sha1,
    /// SHA-256.
    #[default]
    Sha256,
    /// SHA-384.
    Sha384,
    /// SHA-512.
    Sha512,
}

impl Algorithm {
    /// Parses an algorithm name.
    pub fn parse(name: &str) -> Option<Self> {
        match name.to_ascii_lowercase().as_str() {
            "crc32" | "crc-32" => Some(Self::Crc32),
            "md5" => Some(Self::Md5),
            "sha1" | "sha-1" => Some(Self::Sha1),
            "sha256" | "sha-256" => Some(Self::Sha256),
            "sha384" | "sha-384" => Some(Self::Sha384),
            "sha512" | "sha-512" => Some(Self::Sha512),
            _ => None,
        }
    }

    /// The algorithm's name.
    pub fn name(self) -> &'static str {
        match self {
            Self::Crc32 => "crc32",
            Self::Md5 => "md5",
            Self::Sha1 => "sha1",
            Self::Sha256 => "sha256",
            Self::Sha384 => "sha384",
            Self::Sha512 => "sha512",
        }
    }
}

/// Computes a file's checksum, reporting progress and checking cancellation.
pub fn file(path: &Path, algorithm: Algorithm, ctl: &JobCtl) -> Result<Checksum> {
    let mut f = File::open(path).map_err(|e| Error::io(path, e))?;
    let mut buf = vec![0u8; 64 * 1024];
    let mut crc = crc32fast::Hasher::new();
    let mut md5 = Md5::new();
    let mut sha1 = Sha1::new();
    let mut sha256 = Sha256::new();
    let mut sha384 = Sha384::new();
    let mut sha512 = Sha512::new();
    loop {
        ctl.check()?;
        let n = f.read(&mut buf).map_err(|e| Error::io(path, e))?;
        if n == 0 {
            break;
        }
        ctl.add_bytes(n as u64);
        match algorithm {
            Algorithm::Crc32 => crc.update(&buf[..n]),
            Algorithm::Md5 => md5.update(&buf[..n]),
            Algorithm::Sha1 => sha1.update(&buf[..n]),
            Algorithm::Sha256 => sha256.update(&buf[..n]),
            Algorithm::Sha384 => sha384.update(&buf[..n]),
            Algorithm::Sha512 => sha512.update(&buf[..n]),
        }
    }
    let hex = match algorithm {
        Algorithm::Crc32 => format!("{:08x}", crc.finalize()),
        Algorithm::Md5 => hex(md5.finalize()),
        Algorithm::Sha1 => hex(sha1.finalize()),
        Algorithm::Sha256 => hex(sha256.finalize()),
        Algorithm::Sha384 => hex(sha384.finalize()),
        Algorithm::Sha512 => hex(sha512.finalize()),
    };
    Ok(Checksum {
        algorithm: algorithm.name(),
        hex,
    })
}

use std::fmt::Write as _;

pub(crate) fn hex(bytes: impl AsRef<[u8]>) -> String {
    let mut out = String::with_capacity(bytes.as_ref().len() * 2);
    for b in bytes.as_ref() {
        let _ = write!(out, "{b:02x}");
    }
    out
}
