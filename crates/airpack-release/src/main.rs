//! Release helper for AirPack: minisign key generation, signing and verification.
//!
//! `airpack-release sign <dist> --version <version>` signs every release asset with the
//! unencrypted Ed25519 minisign secret key in `MINISIGN_SECRET_KEY`, writes `<file>.sha256`
//! and `<file>.minisig`, and checks that the key matches the public keys compiled into
//! `crates/airpack-core/src/update.rs`. `verify` checks a directory the same way `airpack
//! self-update` checks an update.

use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use base64::Engine as _;
use minisign::{PublicKey, SecretKey, SignatureBox};
use sha2::{Digest, Sha256};

const DEFAULT_KEYS_FILE: &str = "crates/airpack-core/src/update.rs";
const SIGNATURE_SUFFIX: &str = ".minisig";
const SHA256_SUFFIX: &str = ".sha256";

type Result<T> = std::result::Result<T, String>;

fn main() -> ExitCode {
    match run(std::env::args().skip(1).collect()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("error: {message}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: Vec<String>) -> Result<()> {
    let Some((command, rest)) = args.split_first() else {
        return Err(usage());
    };
    match command.as_str() {
        "keygen" => cmd_keygen(rest),
        "sign" => cmd_sign(rest),
        "verify" => cmd_verify(rest),
        other => Err(format!("unknown command '{other}'\n{}", usage())),
    }
}

fn usage() -> String {
    "usage: airpack-release keygen --secret-out <file> | \
     sign|verify <dir> --version <version> [--keys-file <file>]"
        .into()
}

fn parse_dir_options(args: &[String]) -> Result<(PathBuf, String, PathBuf)> {
    let mut dir = None;
    let mut version = None;
    let mut keys_file = PathBuf::from(DEFAULT_KEYS_FILE);
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--version" => {
                index += 1;
                version = Some(args.get(index).ok_or("--version needs a value")?.to_owned());
            }
            "--keys-file" => {
                index += 1;
                keys_file = PathBuf::from(args.get(index).ok_or("--keys-file needs a value")?);
            }
            option if option.starts_with('-') => return Err(format!("unknown option '{option}'")),
            value => {
                if dir.is_some() {
                    return Err("only one directory may be given".into());
                }
                dir = Some(PathBuf::from(value));
            }
        }
        index += 1;
    }
    let dir = dir.ok_or("missing directory")?;
    let version = version.ok_or("--version is required")?;
    if version.trim().is_empty() {
        return Err("--version must not be empty".into());
    }
    Ok((dir, version, keys_file))
}

fn cmd_keygen(args: &[String]) -> Result<()> {
    let mut secret_out = None;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--secret-out" => {
                index += 1;
                secret_out = Some(PathBuf::from(
                    args.get(index).ok_or("--secret-out needs a value")?,
                ));
            }
            option => return Err(format!("unknown option '{option}'")),
        }
        index += 1;
    }
    let secret_out = secret_out.ok_or("--secret-out is required")?;
    let pair = minisign::KeyPair::generate_unencrypted_keypair()
        .map_err(|e| format!("generating key pair: {e}"))?;
    let public = pair.pk.to_base64();
    let secret = pair
        .sk
        .to_box(Some("airpack update signing key"))
        .map_err(|e| format!("encoding secret key: {e}"))?
        .into_string();
    if let Some(parent) = secret_out.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    }
    fs::write(&secret_out, secret).map_err(|e| format!("{}: {e}", secret_out.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&secret_out, fs::Permissions::from_mode(0o600))
            .map_err(|e| format!("{}: {e}", secret_out.display()))?;
    }
    println!("{public}");
    eprintln!("Secret key written to {}", secret_out.display());
    Ok(())
}

fn cmd_sign(args: &[String]) -> Result<()> {
    let (dir, version, keys_file) = parse_dir_options(args)?;
    let secret = std::env::var("MINISIGN_SECRET_KEY").map_err(|_| {
        "MINISIGN_SECRET_KEY must be set: AirPack only installs signed updates".to_owned()
    })?;
    if secret.trim().is_empty() {
        return Err("MINISIGN_SECRET_KEY is empty".into());
    }
    let key = secret_key_from(&secret)?;
    let keys = read_keys(&keys_file)?;
    let count = sign_dir(&dir, &version, &key, &keys)?;
    println!("Signed {count} files in {}", dir.display());
    Ok(())
}

fn cmd_verify(args: &[String]) -> Result<()> {
    let (dir, version, keys_file) = parse_dir_options(args)?;
    let keys = read_keys(&keys_file)?;
    let count = verify_dir(&dir, &version, &keys)?;
    println!("Verified {count} files in {}", dir.display());
    Ok(())
}

fn secret_key_from(text: &str) -> Result<SecretKey> {
    let line = text
        .lines()
        .map(str::trim)
        .rfind(|line| !line.is_empty() && !line.starts_with("untrusted comment:"))
        .ok_or("MINISIGN_SECRET_KEY has no key line")?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(line)
        .map_err(|e| format!("MINISIGN_SECRET_KEY is not base64: {e}"))?;
    SecretKey::from_bytes(&bytes).map_err(|e| format!("MINISIGN_SECRET_KEY: {e}"))
}

fn read_keys(path: &Path) -> Result<Vec<PublicKey>> {
    let source = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let keys: Vec<PublicKey> = source
        .split('"')
        .filter(|part| part.starts_with("RW"))
        .filter_map(|part| PublicKey::from_base64(part).ok())
        .collect();
    if keys.is_empty() {
        Err(format!("no update keys found in {}", path.display()))
    } else {
        Ok(keys)
    }
}

fn check_key(key: &SecretKey, keys: &[PublicKey]) -> Result<()> {
    const PROBE: &[u8] = b"airpack update key check";
    let signature = minisign::sign(
        None,
        key,
        Cursor::new(PROBE),
        Some("airpack key check"),
        None,
    )
    .map_err(|e| format!("signing with MINISIGN_SECRET_KEY: {e}"))?;
    let matches = keys.iter().any(|public| {
        minisign::verify(public, &signature, Cursor::new(PROBE), true, false, false).is_ok()
    });
    if matches {
        Ok(())
    } else {
        Err("MINISIGN_SECRET_KEY does not match the update keys in update.rs".into())
    }
}

fn sign_dir(dir: &Path, version: &str, key: &SecretKey, keys: &[PublicKey]) -> Result<usize> {
    check_key(key, keys)?;
    let files = signable_files(dir)?;
    for (name, path) in &files {
        let data = fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let sha_path = sibling(path, &format!("{name}{SHA256_SUFFIX}"));
        fs::write(&sha_path, format!("{}  {name}\n", sha256_hex(&data)))
            .map_err(|e| format!("{}: {e}", sha_path.display()))?;
        let signature = minisign::sign(
            None,
            key,
            Cursor::new(&data),
            Some(&trusted_comment(name, version)),
            Some("airpack update signature"),
        )
        .map_err(|e| format!("signing {name}: {e}"))?;
        verify_box(&data, &signature, name, version, keys)?;
        let sig_path = sibling(path, &format!("{name}{SIGNATURE_SUFFIX}"));
        fs::write(&sig_path, signature.to_string())
            .map_err(|e| format!("{}: {e}", sig_path.display()))?;
    }
    Ok(files.len())
}

fn verify_dir(dir: &Path, version: &str, keys: &[PublicKey]) -> Result<usize> {
    let files = signable_files(dir)?;
    for (name, path) in &files {
        let data = fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let sha_path = sibling(path, &format!("{name}{SHA256_SUFFIX}"));
        let sha =
            fs::read_to_string(&sha_path).map_err(|e| format!("{}: {e}", sha_path.display()))?;
        if sha.trim() != format!("{}  {name}", sha256_hex(&data)) {
            return Err(format!("{} does not match {name}", sha_path.display()));
        }
        let sig_path = sibling(path, &format!("{name}{SIGNATURE_SUFFIX}"));
        let signature = SignatureBox::from_file(&sig_path)
            .map_err(|e| format!("{}: {e}", sig_path.display()))?;
        verify_box(&data, &signature, name, version, keys)?;
    }
    Ok(files.len())
}

fn verify_box(
    data: &[u8],
    signature: &SignatureBox,
    asset: &str,
    version: &str,
    keys: &[PublicKey],
) -> Result<()> {
    let valid = keys
        .iter()
        .any(|key| minisign::verify(key, signature, Cursor::new(data), true, false, false).is_ok());
    if !valid {
        return Err(format!("signature for {asset} is not from an AirPack key"));
    }
    let comment = signature
        .trusted_comment()
        .map_err(|e| format!("signature for {asset}: {e}"))?;
    let field = |name: &str| {
        comment
            .split_whitespace()
            .find_map(|part| part.strip_prefix(name))
    };
    let same_file = field("file:").is_some_and(|file| file.eq_ignore_ascii_case(asset));
    let same_version = field("version:") == Some(version);
    if same_file && same_version {
        Ok(())
    } else {
        Err(format!(
            "signature for {asset} is for another file or version"
        ))
    }
}

fn signable_files(dir: &Path) -> Result<Vec<(String, PathBuf)>> {
    let mut files = Vec::new();
    for entry in fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))? {
        let entry = entry.map_err(|e| format!("{}: {e}", dir.display()))?;
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.ends_with(SIGNATURE_SUFFIX) || name.ends_with(SHA256_SUFFIX) {
            continue;
        }
        files.push((name, path));
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));
    if files.is_empty() {
        return Err(format!("no files to sign in {}", dir.display()));
    }
    Ok(files)
}

fn sibling(path: &Path, name: &str) -> PathBuf {
    path.with_file_name(name)
}

fn trusted_comment(asset: &str, version: &str) -> String {
    format!("file:{asset} version:{version}")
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

#[cfg(test)]
mod tests {
    use super::*;

    struct TestKey {
        pk: PublicKey,
        sk: SecretKey,
    }

    impl TestKey {
        fn new() -> Self {
            let pair = minisign::KeyPair::generate_unencrypted_keypair().unwrap();
            Self {
                pk: pair.pk,
                sk: pair.sk,
            }
        }
    }

    fn public_keys(key: &TestKey) -> Vec<PublicKey> {
        let encoded = key.pk.to_base64();
        vec![PublicKey::from_base64(&encoded).unwrap()]
    }

    #[test]
    fn signs_and_verifies_every_file() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a.bin"), b"alpha").unwrap();
        fs::write(dir.path().join("b.bin"), b"beta").unwrap();
        let key = TestKey::new();
        let keys = public_keys(&key);
        assert_eq!(
            sign_dir(dir.path(), "2026.1215.1", &key.sk, &keys).unwrap(),
            2
        );
        assert!(dir.path().join("a.bin.minisig").is_file());
        assert_eq!(
            fs::read_to_string(dir.path().join("a.bin.sha256")).unwrap(),
            format!("{}  a.bin\n", sha256_hex(b"alpha"))
        );
        assert_eq!(verify_dir(dir.path(), "2026.1215.1", &keys).unwrap(), 2);
        assert_eq!(
            signable_files(dir.path()).unwrap().len(),
            2,
            "signature and checksum files are not signed themselves"
        );
    }

    #[test]
    fn refuses_a_changed_file() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a.bin"), b"alpha").unwrap();
        let key = TestKey::new();
        let keys = public_keys(&key);
        sign_dir(dir.path(), "2026.1215.1", &key.sk, &keys).unwrap();
        fs::write(dir.path().join("a.bin"), b"alpha!").unwrap();
        assert!(verify_dir(dir.path(), "2026.1215.1", &keys).is_err());
    }

    #[test]
    fn refuses_another_version_or_key() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a.bin"), b"alpha").unwrap();
        let key = TestKey::new();
        let keys = public_keys(&key);
        sign_dir(dir.path(), "2026.1215.1", &key.sk, &keys).unwrap();
        assert!(verify_dir(dir.path(), "2026.1215.2", &keys).is_err());
        let other = TestKey::new();
        assert!(verify_dir(dir.path(), "2026.1215.1", &public_keys(&other)).is_err());
        assert!(sign_dir(dir.path(), "2026.1215.1", &other.sk, &keys).is_err());
    }
}
