//! Error types shared by the archive engine.

use std::io;
use std::path::PathBuf;

/// Everything the engine can fail with.
///
/// The variants are grouped by what the caller should do about them: retry, ask for a
/// password, refuse the archive, or report a bug.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// A file operation failed.
    #[error("{path}: {source}")]
    Io {
        /// The path the operation was working on.
        path: PathBuf,
        /// The underlying error.
        #[source]
        source: io::Error,
    },

    /// The file is not an archive format AirPack knows.
    #[error("unsupported archive format")]
    UnsupportedFormat,

    /// The archive is malformed.
    #[error("corrupt archive: {0}")]
    Corrupt(String),

    /// The archive needs a password.
    #[error("password required")]
    PasswordRequired,

    /// The password is wrong, or the archive is damaged in the encrypted part.
    ///
    /// The two cannot always be told apart, so callers must offer both readings.
    #[error("wrong password or corrupt archive")]
    WrongPasswordOrCorrupt,

    /// A limit was exceeded (entry count, total size, output size, compression ratio).
    #[error("limit exceeded: {0}")]
    LimitExceeded(String),

    /// An entry path would escape the destination directory.
    #[error("unsafe entry path: {0}")]
    UnsafePath(String),

    /// The user cancelled the job.
    #[error("cancelled")]
    Cancelled,

    /// The format does not support the requested operation.
    #[error("not supported for this format: {0}")]
    NotSupported(String),

    /// The archive has duplicate names, which this engine refuses to update.
    #[error("archive has duplicate entry names and cannot be updated safely")]
    DuplicateNames,

    /// A check after writing found that entries went missing.
    #[error("update verification failed: {0}")]
    VerificationFailed(String),

    /// A zip backend error.
    #[error("zip: {0}")]
    Zip(#[from] zip::result::ZipError),

    /// A 7z backend error.
    #[error("7z: {0}")]
    SevenZ(#[from] sevenz_rust2::Error),
}

impl Error {
    /// Wraps an IO error with the path it happened on.
    pub fn io(path: impl Into<PathBuf>, source: io::Error) -> Self {
        Error::Io {
            path: path.into(),
            source,
        }
    }

    /// Whether a different password could plausibly succeed.
    pub fn may_be_password(&self) -> bool {
        matches!(
            self,
            Error::PasswordRequired | Error::WrongPasswordOrCorrupt
        )
    }
}

/// The engine's result type.
pub type Result<T> = std::result::Result<T, Error>;
