//! Checking and applying updates from a signed-by-hash manifest.
//!
//! Manifest (JSON): `{"version": "0.2.0", "url": "https://…/AirPack.zip", "sha256": "…",
//! "notes": "…"}`. The zip holds the programs by name (`airpack.exe`, `airpack-app.exe`,
//! and optionally `airpack_shell.dll`). The SHA-256 is checked before anything is written.
//! URLs are fetched with `curl`, which Windows 10+ and common Linux systems ship.

use std::io::Read;
use std::path::{Path, PathBuf};

use airpack_core::{Error, Result};
use serde::Deserialize;
use sha2::{Digest, Sha256};

/// One release, as published.
#[derive(Debug, Deserialize)]
pub struct Manifest {
    /// Version being offered, for example `0.2.0`.
    pub version: String,
    /// Where the zip lives; absolute, or relative to the manifest file.
    pub url: String,
    /// Lowercase hex SHA-256 of the zip.
    pub sha256: String,
    /// Optional release notes.
    #[serde(default)]
    pub notes: String,
}

fn load_text(source: &str) -> Result<String> {
    if source.starts_with("http://") || source.starts_with("https://") {
        let output = curl(source, None)?;
        return String::from_utf8(output)
            .map_err(|_| Error::Corrupt("manifest is not UTF-8".into()));
    }
    std::fs::read_to_string(source).map_err(|e| Error::io(source, e))
}

fn curl(url: &str, dest: Option<&Path>) -> Result<Vec<u8>> {
    let mut command = std::process::Command::new("curl");
    command.args(["-fsSL"]).arg(url);
    if let Some(path) = dest {
        command.arg("-o").arg(path);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    let output = command.output().map_err(|e| Error::io(url, e))?;
    if !output.status.success() {
        return Err(Error::NotSupported(format!(
            "could not fetch {url}: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    Ok(output.stdout)
}

/// Loads a manifest from a file path or an http(s) URL.
pub fn load(source: &str) -> Result<Manifest> {
    let text = load_text(source)?;
    serde_json::from_str(&text).map_err(|e| Error::Corrupt(format!("manifest: {e}")))
}

fn parts(version: &str) -> Vec<u64> {
    version
        .split('.')
        .map(|p| p.trim().trim_start_matches('v'))
        .map(|p| {
            p.split(['-', '+'])
                .next()
                .unwrap_or(p)
                .parse::<u64>()
                .unwrap_or(0)
        })
        .collect()
}

/// Whether `candidate` is newer than `current`.
pub fn is_newer(candidate: &str, current: &str) -> bool {
    let mut a = parts(candidate);
    let mut b = parts(current);
    let len = a.len().max(b.len());
    a.resize(len, 0);
    b.resize(len, 0);
    a > b
}

fn sha256_file(path: &Path) -> Result<String> {
    use std::fmt::Write as _;
    let mut file = std::fs::File::open(path).map_err(|e| Error::io(path, e))?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buffer).map_err(|e| Error::io(path, e))?;
        if n == 0 {
            break;
        }
        hasher.update(&buffer[..n]);
    }
    let mut hex = String::with_capacity(64);
    for byte in hasher.finalize() {
        let _ = write!(hex, "{byte:02x}");
    }
    Ok(hex)
}

fn artifact(manifest: &Manifest, source: &str) -> Result<(PathBuf, bool)> {
    let source_is_url = source.starts_with("http://") || source.starts_with("https://");
    let url = if manifest.url.starts_with("http://") || manifest.url.starts_with("https://") {
        Some(manifest.url.clone())
    } else if source_is_url {
        // A relative artifact URL is resolved against the manifest URL.
        let base = source.rsplit_once('/').map_or(source, |(base, _)| base);
        Some(format!("{base}/{}", manifest.url.trim_start_matches("./")))
    } else {
        None
    };
    if let Some(url) = url {
        let temp = tempfile::Builder::new()
            .prefix("airpack-update-")
            .suffix(".zip")
            .tempfile()
            .map_err(|e| Error::io(std::env::temp_dir(), e))?;
        let path = temp.path().to_path_buf();
        curl(&url, Some(&path))?;
        // Keep the file; the caller removes it after applying.
        std::mem::forget(temp);
        return Ok((path, true));
    }
    let path = Path::new(&manifest.url);
    if path.is_absolute() {
        return Ok((path.to_path_buf(), false));
    }
    let base = Path::new(source)
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    Ok((base.join(path), false))
}

/// Applies an update to `target`, which defaults to the folder of the running program.
pub fn apply(manifest: &Manifest, source: &str, target: Option<&Path>) -> Result<Vec<PathBuf>> {
    if manifest.sha256.trim().is_empty() {
        return Err(Error::NotSupported("the manifest has no SHA-256".into()));
    }
    let (artifact, cleanup) = artifact(manifest, source)?;
    let result = (|| -> Result<Vec<PathBuf>> {
        let actual = sha256_file(&artifact)?;
        if !actual.eq_ignore_ascii_case(manifest.sha256.trim()) {
            return Err(Error::VerificationFailed(format!(
                "SHA-256 is {actual}, manifest says {}",
                manifest.sha256.trim()
            )));
        }
        let target = match target {
            Some(p) => p.to_path_buf(),
            None => std::env::current_exe()
                .map_err(|e| Error::io("<current executable>", e))?
                .parent()
                .map_or_else(|| PathBuf::from("."), Path::to_path_buf),
        };
        std::fs::create_dir_all(&target).map_err(|e| Error::io(&target, e))?;

        let file = std::fs::File::open(&artifact).map_err(|e| Error::io(&artifact, e))?;
        let mut zip = zip::ZipArchive::new(file).map_err(Error::Zip)?;
        let wanted: &[&str] = if cfg!(windows) {
            &["airpack.exe", "airpack-app.exe", "airpack_shell.dll"]
        } else {
            &["airpack", "airpack-app", "airpack_shell.dll"]
        };
        let mut written = Vec::new();
        let mut staged: Vec<(String, PathBuf)> = Vec::new();
        for index in 0..zip.len() {
            let mut entry = zip.by_index(index).map_err(Error::Zip)?;
            let name = entry.name().map_err(Error::Zip)?.to_string();
            if !wanted.contains(&name.as_str()) {
                continue;
            }
            if entry.size() > 200 * 1024 * 1024 {
                return Err(Error::LimitExceeded(format!(
                    "{name} is larger than 200 MiB"
                )));
            }
            let mut data = Vec::new();
            entry
                .read_to_end(&mut data)
                .map_err(|e| Error::io(&artifact, e))?;
            let temp = target.join(format!("{name}.new"));
            std::fs::write(&temp, &data).map_err(|e| Error::io(&temp, e))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&temp, std::fs::Permissions::from_mode(0o755))
                    .map_err(|e| Error::io(&temp, e))?;
            }
            staged.push((name, temp));
        }
        let has_cli = staged.iter().any(|(name, _)| name == wanted[0]);
        let has_gui = staged.iter().any(|(name, _)| name == wanted[1]);
        if !has_cli || !has_gui {
            return Err(Error::Corrupt(
                "the update zip does not contain both programs".into(),
            ));
        }
        let mut deferred = Vec::new();
        for (name, temp) in &staged {
            let final_path = target.join(name);
            match std::fs::rename(temp, &final_path) {
                Ok(()) => written.push(final_path),
                Err(_) => deferred.push((name.clone(), temp.clone(), final_path)),
            }
        }
        if !deferred.is_empty() {
            if !cfg!(windows) {
                let (_, _, path) = &deferred[0];
                return Err(Error::io(
                    path,
                    std::io::Error::other("could not replace the program"),
                ));
            }
            let mut script = String::from("@echo off\r\nping -n 3 127.0.0.1 >nul\r\n");
            for (name, temp, final_path) in &deferred {
                script.push_str(&format!(
                    "move /y \"{}\" \"{}\"\r\n",
                    temp.display(),
                    final_path.display()
                ));
                let _ = name;
            }
            script.push_str(&format!(
                "start \"\" \"{}\"\r\ndel \"%~f0\"\r\n",
                target.join(wanted[1]).display()
            ));
            let helper = target.join("airpack-update.cmd");
            std::fs::write(&helper, script).map_err(|e| Error::io(&helper, e))?;
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                let _ = std::process::Command::new("cmd")
                    .args(["/C", &helper.display().to_string()])
                    .creation_flags(0x0800_0000)
                    .spawn();
            }
            written.push(helper);
        }
        Ok(written)
    })();
    if cleanup {
        let _ = std::fs::remove_file(&artifact);
    }
    result
}
