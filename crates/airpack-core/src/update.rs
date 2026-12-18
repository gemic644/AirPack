//! Checking and applying updates from a signed manifest.
//!
//! Manifest (JSON): `{"version": "2026.1215.1", "url": "AirPack-2026.1215.1.zip",
//! "sha256": "…", "notes": "…"}`. The zip holds the programs by name (`airpack.exe`,
//! `airpack-app.exe`, and `airpack_shell.dll`). Next to the zip is a minisign
//! signature (`<zip>.minisig`) whose trusted comment names the file and version. Both the
//! SHA-256 and the signature (checked against the public keys below) must match before
//! anything is written. URLs are fetched with `curl`, which Windows 10+ and common Linux
//! systems ship.

use std::io::Read;
use std::path::{Path, PathBuf};

use crate::{Error, Result};
use minisign_verify::{PublicKey, Signature};
use serde::Deserialize;
use sha2::{Digest, Sha256};

/// Public minisign keys for AirPack updates. The matching unencrypted secret key is
/// `MINISIGN_SECRET_KEY` in the release workflow, never in this repository. While a key is
/// being replaced, both the old and the new key can be listed here.
const UPDATE_KEYS: [&str; 1] = ["RWQ4+JqaQvnHSLfcXQziz+I8fjZqVFj5qH7RBtGKumenV8IQLzHlJD/l"];

/// One release, as published.
#[derive(Debug, Clone, Deserialize)]
pub struct Manifest {
    /// Version being offered, for example `2026.1215.1`.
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

/// The manifest URL of the latest release for this platform, or `None` where releases are not
/// published.
pub fn manifest_url() -> Option<&'static str> {
    #[cfg(windows)]
    {
        Some("https://github.com/gemic644/AirPack/releases/latest/download/manifest.json")
    }
    #[cfg(target_os = "linux")]
    {
        Some("https://github.com/gemic644/AirPack/releases/latest/download/manifest-linux.json")
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        None
    }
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

fn sha256_hex(data: &[u8]) -> String {
    use std::fmt::Write as _;
    let digest = Sha256::digest(data);
    let mut hex = String::with_capacity(64);
    for byte in digest {
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

struct Artifact {
    path: PathBuf,
    signature_url: Option<String>,
    cleanup: bool,
}

fn artifact(manifest: &Manifest, source: &str) -> Result<Artifact> {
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
        return Ok(Artifact {
            path,
            signature_url: Some(format!("{url}.minisig")),
            cleanup: true,
        });
    }
    let path = Path::new(&manifest.url);
    let path = if path.is_absolute() {
        path.to_path_buf()
    } else {
        let base = Path::new(source)
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        base.join(path)
    };
    Ok(Artifact {
        path,
        signature_url: None,
        cleanup: false,
    })
}

fn asset_name(url: &str) -> String {
    url.rsplit(['/', '\\']).next().unwrap_or(url).to_string()
}

fn signature_path(artifact: &Path) -> PathBuf {
    let mut name = artifact
        .file_name()
        .map(|name| name.to_os_string())
        .unwrap_or_else(|| "AirPack.zip".into());
    name.push(".minisig");
    artifact.with_file_name(name)
}

fn load_signature(artifact: &Artifact) -> Result<String> {
    if let Some(url) = &artifact.signature_url {
        let bytes = curl(url, None).map_err(|e| {
            Error::VerificationFailed(format!("could not fetch update signature {url}: {e}"))
        })?;
        return String::from_utf8(bytes)
            .map_err(|_| Error::VerificationFailed("update signature is not UTF-8".into()));
    }
    let path = signature_path(&artifact.path);
    match std::fs::read_to_string(&path) {
        Ok(text) => Ok(text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Err(Error::VerificationFailed(
            format!("missing update signature {}", path.display()),
        )),
        Err(e) => Err(Error::io(&path, e)),
    }
}

fn verify_signature(
    keys: &[&str],
    data: &[u8],
    text: &str,
    asset: &str,
    version: &str,
) -> Result<()> {
    let Ok(signature) = Signature::decode(text) else {
        return Err(Error::VerificationFailed(
            "the update signature is not a valid minisign signature".into(),
        ));
    };
    let signed = keys
        .iter()
        .filter_map(|key| PublicKey::from_base64(key).ok())
        .any(|key| key.verify(data, &signature, false).is_ok());
    if !signed {
        return Err(Error::VerificationFailed(
            "the update signature is not from an AirPack update key".into(),
        ));
    }
    let field = |name: &str| {
        signature
            .trusted_comment()
            .split_whitespace()
            .find_map(|part| part.strip_prefix(name))
    };
    let same_file = field("file:").is_some_and(|file| file.eq_ignore_ascii_case(asset));
    let same_version = field("version:") == Some(version);
    if same_file && same_version {
        Ok(())
    } else {
        Err(Error::VerificationFailed(
            "the update signature is for another file or version".into(),
        ))
    }
}

/// Applies an update to `target`, which defaults to the folder of the running program.
pub fn apply(manifest: &Manifest, source: &str, target: Option<&Path>) -> Result<Vec<PathBuf>> {
    apply_with(manifest, source, target, &UPDATE_KEYS)
}

fn apply_with(
    manifest: &Manifest,
    source: &str,
    target: Option<&Path>,
    keys: &[&str],
) -> Result<Vec<PathBuf>> {
    if manifest.sha256.trim().is_empty() {
        return Err(Error::NotSupported("the manifest has no SHA-256".into()));
    }
    let artifact = artifact(manifest, source)?;
    let result = (|| -> Result<Vec<PathBuf>> {
        let signature = load_signature(&artifact)?;
        let data = std::fs::read(&artifact.path).map_err(|e| Error::io(&artifact.path, e))?;
        let actual = sha256_hex(&data);
        if !actual.eq_ignore_ascii_case(manifest.sha256.trim()) {
            return Err(Error::VerificationFailed(format!(
                "SHA-256 is {actual}, manifest says {}",
                manifest.sha256.trim()
            )));
        }
        verify_signature(
            keys,
            &data,
            &signature,
            &asset_name(&manifest.url),
            manifest.version.trim(),
        )?;
        let target = match target {
            Some(p) => p.to_path_buf(),
            None => std::env::current_exe()
                .map_err(|e| Error::io("<current executable>", e))?
                .parent()
                .map_or_else(|| PathBuf::from("."), Path::to_path_buf),
        };
        std::fs::create_dir_all(&target).map_err(|e| Error::io(&target, e))?;

        let file = std::fs::File::open(&artifact.path).map_err(|e| Error::io(&artifact.path, e))?;
        let mut zip = zip::ZipArchive::new(file).map_err(Error::Zip)?;
        let wanted: &[&str] = if cfg!(windows) {
            &["airpack.exe", "airpack-app.exe", "airpack_shell.dll"]
        } else {
            &["airpack", "airpack-app"]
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
                .map_err(|e| Error::io(&artifact.path, e))?;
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
            // Explorer keeps airpack_shell.dll loaded while its menu is in use, so the helper
            // below cannot replace it after this process exits; replace it when Windows restarts.
            #[cfg(windows)]
            for (name, temp, final_path) in &deferred {
                if name == "airpack_shell.dll" {
                    schedule_replace_on_reboot(temp, final_path);
                }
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
    if artifact.cleanup {
        let _ = std::fs::remove_file(&artifact.path);
    }
    result
}

/// Schedules `from` to replace `to` when Windows restarts, for a file another process keeps
/// open.
#[cfg(windows)]
fn schedule_replace_on_reboot(from: &Path, to: &Path) {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        MOVEFILE_DELAY_UNTIL_REBOOT, MOVEFILE_REPLACE_EXISTING, MoveFileExW,
    };
    let wide = |path: &Path| {
        path.as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect::<Vec<u16>>()
    };
    let (from, to) = (wide(from), wide(to));
    // SAFETY: both strings are NUL-terminated and outlive the call.
    unsafe {
        let _ = MoveFileExW(
            from.as_ptr(),
            to.as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_DELAY_UNTIL_REBOOT,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as _;

    struct TestKey {
        public: String,
        secret: minisign::SecretKey,
    }

    impl TestKey {
        fn new() -> Self {
            let pair = minisign::KeyPair::generate_unencrypted_keypair().unwrap();
            Self {
                public: pair.pk.to_base64(),
                secret: pair.sk,
            }
        }

        fn sign(&self, data: &[u8], asset: &str, version: &str) -> String {
            minisign::sign(
                None,
                &self.secret,
                std::io::Cursor::new(data),
                Some(&format!("file:{asset} version:{version}")),
                Some("test signature"),
            )
            .unwrap()
            .to_string()
        }
    }

    fn program_names() -> (&'static str, &'static str) {
        if cfg!(windows) {
            ("airpack.exe", "airpack-app.exe")
        } else {
            ("airpack", "airpack-app")
        }
    }

    #[test]
    fn built_in_keys_parse() {
        assert!(
            UPDATE_KEYS
                .iter()
                .all(|key| PublicKey::from_base64(key).is_ok())
        );
    }

    #[test]
    fn compares_date_versions() {
        assert!(is_newer("2026.1215.1", "0.1.0"));
        assert!(is_newer("2026.1215.2", "2026.1215.1"));
        assert!(is_newer("2026.1215.10", "2026.1215.9"));
        assert!(is_newer("2027.105.1", "2026.1215.1"));
        assert!(!is_newer("2026.1215.1", "2026.1215.1"));
    }

    #[test]
    fn verifies_signature_file_and_version() {
        let key = TestKey::new();
        let keys = [key.public.as_str()];
        let data = b"payload";
        let signature = key.sign(data, "AirPack-2026.1215.2.zip", "2026.1215.2");
        assert!(
            verify_signature(
                &keys,
                data,
                &signature,
                "AirPack-2026.1215.2.zip",
                "2026.1215.2"
            )
            .is_ok()
        );
        assert!(
            verify_signature(
                &keys,
                b"payload!",
                &signature,
                "AirPack-2026.1215.2.zip",
                "2026.1215.2"
            )
            .is_err()
        );
        assert!(verify_signature(&keys, data, &signature, "other.zip", "2026.1215.2").is_err());
        assert!(
            verify_signature(
                &keys,
                data,
                &signature,
                "AirPack-2026.1215.2.zip",
                "2026.1215.1"
            )
            .is_err()
        );
        assert!(
            verify_signature(
                &keys,
                data,
                "<html>404</html>",
                "AirPack-2026.1215.2.zip",
                "2026.1215.2"
            )
            .is_err()
        );
        let other = TestKey::new();
        assert!(
            verify_signature(
                &[other.public.as_str()],
                data,
                &signature,
                "AirPack-2026.1215.2.zip",
                "2026.1215.2"
            )
            .is_err()
        );
    }

    #[test]
    fn applies_a_signed_update_and_refuses_a_missing_or_mismatched_signature() {
        let key = TestKey::new();
        let keys = [key.public.as_str()];
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let (cli_name, gui_name) = program_names();
        let zip_path = root.join("AirPack-2026.1215.2.zip");
        {
            let file = std::fs::File::create(&zip_path).unwrap();
            let mut zip = zip::ZipWriter::new(file);
            let options: zip::write::SimpleFileOptions = zip::write::SimpleFileOptions::default();
            zip.start_file(cli_name, options).unwrap();
            zip.write_all(b"new-cli").unwrap();
            zip.start_file(gui_name, options).unwrap();
            zip.write_all(b"new-gui").unwrap();
            zip.finish().unwrap();
        }
        let data = std::fs::read(&zip_path).unwrap();
        let manifest = Manifest {
            version: "2026.1215.2".into(),
            url: zip_path.to_string_lossy().into_owned(),
            sha256: sha256_hex(&data),
            notes: String::new(),
        };
        let signature_path = root.join("AirPack-2026.1215.2.zip.minisig");
        std::fs::write(
            &signature_path,
            key.sign(&data, "AirPack-2026.1215.2.zip", "2026.1215.2"),
        )
        .unwrap();
        let target = root.join("target");
        let written = apply_with(&manifest, "manifest.json", Some(&target), &keys).unwrap();
        assert_eq!(written.len(), 2);
        assert_eq!(std::fs::read(target.join(cli_name)).unwrap(), b"new-cli");
        assert_eq!(std::fs::read(target.join(gui_name)).unwrap(), b"new-gui");

        std::fs::write(target.join(cli_name), b"keep").unwrap();
        let bad_hash = Manifest {
            version: manifest.version.clone(),
            url: manifest.url.clone(),
            sha256: "0".repeat(64),
            notes: String::new(),
        };
        let error = apply_with(&bad_hash, "manifest.json", Some(&target), &keys).unwrap_err();
        assert!(matches!(error, Error::VerificationFailed(_)));
        assert_eq!(std::fs::read(target.join(cli_name)).unwrap(), b"keep");
        std::fs::remove_file(&signature_path).unwrap();
        let error = apply_with(&manifest, "manifest.json", Some(&target), &keys).unwrap_err();
        assert!(matches!(error, Error::VerificationFailed(_)));
        assert_eq!(std::fs::read(target.join(cli_name)).unwrap(), b"keep");

        std::fs::write(
            &signature_path,
            key.sign(&data, "AirPack-2026.1215.2.zip", "2026.1215.1"),
        )
        .unwrap();
        let error = apply_with(&manifest, "manifest.json", Some(&target), &keys).unwrap_err();
        assert!(matches!(error, Error::VerificationFailed(_)));
        assert_eq!(std::fs::read(target.join(cli_name)).unwrap(), b"keep");
    }
}
