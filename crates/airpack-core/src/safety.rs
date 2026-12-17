//! Entry path validation and race-free writing underneath a destination root.
//!
//! Two layers:
//!
//! 1. [`validate`] rejects names that could escape or are unusable: absolute paths, `..`,
//!    drive letters, NUL, and on Windows the reserved device names and illegal characters.
//! 2. [`SafeRoot`] writes underneath a destination directory while refusing to follow
//!    symlinks (Unix) or reparse points (Windows) at any component, so a directory swapped
//!    after validation cannot redirect a write outside the root.
//!
//! On Unix the destination is opened one component at a time with `openat` and
//! `O_NOFOLLOW`, which closes the check-to-write race. On Windows the components are checked
//! with `symlink_metadata` before each create; a fully race-free Windows path needs
//! `CreateFileW` with `FILE_FLAG_OPEN_REPARSE_POINT` per component, which is not done yet.

use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};

use crate::error::{Error, Result};

/// A validated entry path, split into components.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SafePath {
    /// The components, none empty, `.` or `..`.
    pub parts: Vec<String>,
}

impl SafePath {
    /// The normalized `/`-separated path.
    pub fn as_str(&self) -> String {
        self.parts.join("/")
    }

    /// The last component.
    pub fn name(&self) -> &str {
        self.parts.last().map_or("", String::as_str)
    }
}

/// Validates an archive entry name and splits it into components.
///
/// This is the only place entry names become paths; every backend goes through it.
pub fn validate(name: &str) -> Result<SafePath> {
    validate_with(name, false)
}

/// Like [`validate`], and also refuses a `.` component. Entry names written into an archive
/// must not have one: a reader would skip it, so the stored name would not be what was asked
/// for. Names read from an archive may have it.
pub fn validate_source(name: &str) -> Result<SafePath> {
    validate_with(name, true)
}

fn validate_with(name: &str, refuse_dot: bool) -> Result<SafePath> {
    if name.is_empty() || name.contains('\0') {
        return Err(Error::UnsafePath("empty or NUL-containing name".into()));
    }
    let unified = name.replace('\\', "/");
    if unified.starts_with('/') {
        return Err(Error::UnsafePath(name.to_string()));
    }
    // Windows drive letters and NTFS alternate data streams.
    if unified.len() >= 2 && unified.as_bytes()[1] == b':' {
        return Err(Error::UnsafePath(name.to_string()));
    }
    let mut parts = Vec::new();
    for part in unified.split('/') {
        if part.is_empty() || (part == "." && !refuse_dot) {
            continue;
        }
        if part == "." || part == ".." {
            return Err(Error::UnsafePath(name.to_string()));
        }
        #[cfg(windows)]
        {
            if is_windows_reserved(part) || part.ends_with('.') || part.ends_with(' ') {
                return Err(Error::UnsafePath(name.to_string()));
            }
            if part
                .chars()
                .any(|c| matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*') || (c as u32) < 0x20)
            {
                return Err(Error::UnsafePath(name.to_string()));
            }
        }
        parts.push(part.to_string());
    }
    if parts.is_empty() {
        return Err(Error::UnsafePath(name.to_string()));
    }
    Ok(SafePath { parts })
}

#[cfg(windows)]
fn is_windows_reserved(part: &str) -> bool {
    let stem = part
        .split('.')
        .next()
        .unwrap_or(part)
        .trim_end_matches(' ')
        .to_ascii_uppercase();
    matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CLOCK$")
        || (stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.as_bytes()[3].is_ascii_digit()
            && stem.as_bytes()[3] != b'0')
}

/// How to treat an existing file at the destination.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Overwrite {
    /// Replace the existing file.
    Replace,
    /// Keep the existing file and skip the entry.
    Skip,
    /// Keep the existing file and write the new one as `name (2).ext`.
    Rename,
    /// Fail before writing anything.
    Refuse,
}

/// The outcome for one entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Written {
    /// A new file or directory was created.
    Created,
    /// An existing file was replaced.
    Replaced,
    /// An existing file was kept.
    Skipped,
    /// The file was written under a different name.
    Renamed,
}

/// The destination directory under which entries are written.
#[derive(Debug)]
pub struct SafeRoot {
    root: PathBuf,
}

impl SafeRoot {
    /// Creates (if needed) and canonicalizes the destination.
    pub fn new(root: impl AsRef<Path>) -> Result<Self> {
        let root = root.as_ref();
        fs::create_dir_all(root).map_err(|e| Error::io(root, e))?;
        let root = fs::canonicalize(root).map_err(|e| Error::io(root, e))?;
        Ok(Self { root })
    }

    /// The canonical destination.
    pub fn path(&self) -> &Path {
        &self.root
    }

    /// Creates a directory (and parents) under the root without following links.
    pub fn create_dir_all(&self, parts: &[String]) -> Result<PathBuf> {
        let mut dir = self.root.clone();
        for part in parts {
            dir.push(part);
            match fs::symlink_metadata(&dir) {
                Ok(meta) => {
                    if meta.file_type().is_symlink() || !meta.is_dir() {
                        return Err(Error::UnsafePath(dir.display().to_string()));
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    fs::create_dir(&dir).map_err(|e| Error::io(&dir, e))?;
                }
                Err(e) => return Err(Error::io(&dir, e)),
            }
        }
        Ok(dir)
    }

    /// Opens a file for writing under the root, creating parents.
    ///
    /// `parts` must come from [`validate`]. `None` means the entry was skipped because the
    /// destination exists and the policy says to keep it.
    pub fn create_file(
        &self,
        parts: &[String],
        overwrite: Overwrite,
    ) -> Result<(Option<File>, Written, PathBuf)> {
        #[cfg(unix)]
        {
            self.create_file_unix(parts, overwrite)
        }
        #[cfg(not(unix))]
        {
            self.create_file_portable(parts, overwrite)
        }
    }

    #[cfg(unix)]
    fn create_file_unix(
        &self,
        parts: &[String],
        overwrite: Overwrite,
    ) -> Result<(Option<File>, Written, PathBuf)> {
        use std::ffi::CString;
        use std::os::unix::io::{FromRawFd, RawFd};

        fn c(s: &str) -> io::Result<CString> {
            CString::new(s).map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "NUL in path"))
        }
        fn errno() -> io::Error {
            io::Error::last_os_error()
        }
        // Opens `name` inside `dirfd` as a directory without following links.
        fn open_dir(dirfd: RawFd, name: &str) -> io::Result<RawFd> {
            let cname = c(name)?;
            let fd = unsafe {
                libc::openat(
                    dirfd,
                    cname.as_ptr(),
                    libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                )
            };
            if fd < 0 { Err(errno()) } else { Ok(fd) }
        }
        // Walks `parts` from the root, creating missing directories.
        fn walk(root: &Path, parts: &[String]) -> Result<RawFd> {
            let root_c = c(&root.to_string_lossy()).map_err(|e| Error::io(root, e))?;
            let rootfd = unsafe {
                libc::open(
                    root_c.as_ptr(),
                    libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC,
                )
            };
            if rootfd < 0 {
                return Err(Error::io(root, errno()));
            }
            let mut fd = rootfd;
            for part in parts {
                let next = match open_dir(fd, part) {
                    Ok(fd) => fd,
                    Err(e) if e.kind() == io::ErrorKind::NotFound => {
                        let cname = c(part).map_err(|e| Error::io(root, e))?;
                        let made = unsafe { libc::mkdirat(fd, cname.as_ptr(), 0o755) };
                        if made < 0 && errno().kind() != io::ErrorKind::AlreadyExists {
                            unsafe { libc::close(fd) };
                            return Err(Error::io(root.join(part), errno()));
                        }
                        open_dir(fd, part).map_err(|e| Error::io(root.join(part), e))?
                    }
                    Err(e) => {
                        unsafe { libc::close(fd) };
                        return Err(Error::UnsafePath(format!(
                            "{}: {e}",
                            root.join(part).display()
                        )));
                    }
                };
                unsafe { libc::close(fd) };
                fd = next;
            }
            Ok(fd)
        }

        let (dirs, name) = parts.split_at(parts.len().saturating_sub(1));
        let dirfd = walk(&self.root, dirs)?;
        let result = (|| -> Result<(Option<File>, Written, PathBuf)> {
            let mut attempt = 0u32;
            loop {
                let candidate = if attempt == 0 {
                    name[0].clone()
                } else {
                    renamed(&name[0], attempt)
                };
                let cname = c(&candidate).map_err(|e| Error::io(&self.root, e))?;
                let path = dirs
                    .iter()
                    .fold(self.root.clone(), |p, c| p.join(c))
                    .join(&candidate);

                let exists = {
                    let mut st: libc::stat = unsafe { std::mem::zeroed() };
                    unsafe {
                        libc::fstatat(dirfd, cname.as_ptr(), &mut st, libc::AT_SYMLINK_NOFOLLOW)
                            == 0
                    }
                };
                if exists {
                    match overwrite {
                        Overwrite::Skip => return Ok((None, Written::Skipped, path)),
                        Overwrite::Refuse => {
                            return Err(Error::Io {
                                path,
                                source: io::Error::new(
                                    io::ErrorKind::AlreadyExists,
                                    "destination exists",
                                ),
                            });
                        }
                        Overwrite::Rename => {
                            attempt += 1;
                            continue;
                        }
                        Overwrite::Replace => {}
                    }
                }

                let (flags, written) = if exists {
                    (
                        libc::O_WRONLY
                            | libc::O_CREAT
                            | libc::O_TRUNC
                            | libc::O_NOFOLLOW
                            | libc::O_CLOEXEC,
                        Written::Replaced,
                    )
                } else {
                    (
                        libc::O_WRONLY
                            | libc::O_CREAT
                            | libc::O_EXCL
                            | libc::O_NOFOLLOW
                            | libc::O_CLOEXEC,
                        Written::Created,
                    )
                };
                let fd = unsafe { libc::openat(dirfd, cname.as_ptr(), flags, 0o644) };
                if fd < 0 {
                    let e = errno();
                    if e.kind() == io::ErrorKind::AlreadyExists && overwrite == Overwrite::Rename {
                        attempt += 1;
                        continue;
                    }
                    // O_NOFOLLOW turns an existing symlink into ELOOP.
                    if e.raw_os_error() == Some(libc::ELOOP) {
                        return Err(Error::UnsafePath(path.display().to_string()));
                    }
                    return Err(Error::io(&path, e));
                }
                return Ok((Some(unsafe { File::from_raw_fd(fd) }), written, path));
            }
        })();
        unsafe { libc::close(dirfd) };
        result
    }

    #[cfg(not(unix))]
    fn create_file_portable(
        &self,
        parts: &[String],
        overwrite: Overwrite,
    ) -> Result<(Option<File>, Written, PathBuf)> {
        use std::fs::OpenOptions;

        let (dirs, name) = parts.split_at(parts.len().saturating_sub(1));
        self.create_dir_all(dirs)?;
        let mut attempt = 0u32;
        loop {
            let candidate = if attempt == 0 {
                name[0].clone()
            } else {
                renamed(&name[0], attempt)
            };
            let path = dirs
                .iter()
                .fold(self.root.clone(), |p, c| p.join(c))
                .join(&candidate);
            match fs::symlink_metadata(&path) {
                Ok(meta) => {
                    if meta.file_type().is_symlink() {
                        return Err(Error::UnsafePath(path.display().to_string()));
                    }
                    match overwrite {
                        Overwrite::Skip => return Ok((None, Written::Skipped, path)),
                        Overwrite::Refuse => {
                            return Err(Error::Io {
                                path,
                                source: io::Error::new(
                                    io::ErrorKind::AlreadyExists,
                                    "destination exists",
                                ),
                            });
                        }
                        Overwrite::Rename => {
                            attempt += 1;
                            continue;
                        }
                        Overwrite::Replace => {
                            let f = OpenOptions::new()
                                .write(true)
                                .truncate(true)
                                .create(true)
                                .open(&path)
                                .map_err(|e| Error::io(&path, e))?;
                            return Ok((Some(f), Written::Replaced, path));
                        }
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    match OpenOptions::new().write(true).create_new(true).open(&path) {
                        Ok(f) => {
                            let written = if attempt == 0 {
                                Written::Created
                            } else {
                                Written::Renamed
                            };
                            return Ok((Some(f), written, path));
                        }
                        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                            if overwrite == Overwrite::Rename {
                                attempt += 1;
                                continue;
                            }
                            return Err(Error::io(&path, e));
                        }
                        Err(e) => return Err(Error::io(&path, e)),
                    }
                }
                Err(e) => return Err(Error::io(&path, e)),
            }
        }
    }
}

/// `report.txt` with attempt 1 becomes `report (2).txt`.
fn renamed(name: &str, attempt: u32) -> String {
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    };
    format!("{stem} ({}){ext}", attempt + 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_traversal_and_absolute_paths() {
        for bad in [
            "../evil",
            "..",
            "a/../../b",
            "/etc/passwd",
            "C:/x",
            "c:x",
            "a\\..\\b",
            "",
            "a\0b",
            ".",
        ] {
            assert!(validate(bad).is_err(), "{bad:?} should be rejected");
        }
    }

    #[test]
    fn a_dot_in_a_name_read_from_an_archive_means_nothing() {
        // Entry names in archives are often written with a leading "./"; reading them must
        // keep working, and the component is dropped.
        assert_eq!(validate("./a").unwrap().as_str(), "a");
        assert_eq!(validate("a/./b").unwrap().as_str(), "a/b");
        assert_eq!(validate("a/.").unwrap().as_str(), "a");
        assert_eq!(
            validate("dir\\sub//file.txt").unwrap().parts,
            ["dir", "sub", "file.txt"]
        );
    }

    #[test]
    fn a_name_written_into_an_archive_must_not_have_a_dot_component() {
        for bad in [".", "./a", "a/./b", "a/."] {
            assert!(
                validate_source(bad).is_err(),
                "{bad:?} should be refused as a source name"
            );
        }
        assert_eq!(validate_source("a/b").unwrap().as_str(), "a/b");
    }

    #[test]
    fn normalizes_separators_and_empty_parts() {
        let p = validate("dir\\sub//file.txt").unwrap();
        assert_eq!(p.parts, ["dir", "sub", "file.txt"]);
        assert_eq!(p.as_str(), "dir/sub/file.txt");
    }

    #[cfg(windows)]
    #[test]
    fn rejects_windows_reserved_names() {
        for bad in [
            "CON", "nul.txt", "COM1", "LPT9.log", "x.", "x ", "a:b", "a*b",
        ] {
            assert!(validate(bad).is_err(), "{bad:?} should be rejected");
        }
    }

    #[test]
    fn rename_keeps_the_extension() {
        // attempt 1 means the original name was taken; the first alternative is "(2)".
        assert_eq!(renamed("report.txt", 1), "report (2).txt");
        assert_eq!(renamed("Makefile", 1), "Makefile (2)");
        assert_eq!(renamed(".gitignore", 1), ".gitignore (2)");
    }

    #[test]
    fn writes_only_inside_the_root() {
        let tmp = tempfile::tempdir().unwrap();
        let root = SafeRoot::new(tmp.path().join("dest")).unwrap();
        let parts = validate("a/b.txt").unwrap().parts;
        let (file, written, path) = root.create_file(&parts, Overwrite::Replace).unwrap();
        assert_eq!(written, Written::Created);
        assert!(path.starts_with(root.path()));
        drop(file);
        assert!(path.exists());

        let (file, written, _) = root.create_file(&parts, Overwrite::Skip).unwrap();
        assert_eq!(written, Written::Skipped);
        assert!(file.is_none());
    }

    #[cfg(unix)]
    #[test]
    fn refuses_to_write_through_a_symlinked_directory() {
        let tmp = tempfile::tempdir().unwrap();
        let outside = tmp.path().join("outside");
        std::fs::create_dir(&outside).unwrap();
        let root = SafeRoot::new(tmp.path().join("dest")).unwrap();
        std::os::unix::fs::symlink(&outside, root.path().join("link")).unwrap();

        let parts = validate("link/evil.txt").unwrap().parts;
        let err = root.create_file(&parts, Overwrite::Replace);
        assert!(err.is_err(), "writing through a symlink must fail");
        assert!(!outside.join("evil.txt").exists());
    }
}
