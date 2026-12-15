//! Command-line tests: the binary is run as a user would, on Linux and on Windows through Wine.

use std::fs;
use std::path::Path;
use std::process::Command;

fn airpack() -> Command {
    Command::new(env!("CARGO_BIN_EXE_airpack"))
}

fn ok(cmd: &mut Command) {
    let out = cmd.output().expect("run airpack");
    assert!(
        out.status.success(),
        "command failed: {cmd:?}\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn split_volumes_round_trip() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join("src/a.txt"), b"hello\n").unwrap();
    // Incompressible data, so the archive really needs more than one volume.
    let mut x = 0x1234_5678u64;
    let data: Vec<u8> = (0..1_500_000)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x >> 24) as u8
        })
        .collect();
    fs::write(root.join("src/b.bin"), &data).unwrap();

    ok(airpack()
        .current_dir(root)
        .args(["a", "vol.7z", "src", "-mx=1", "-v1m"]));
    assert!(
        !root.join("vol.7z").exists(),
        "a split set has no base file"
    );
    assert!(root.join("vol.7z.001").exists());
    assert!(root.join("vol.7z.002").exists());

    ok(airpack().current_dir(root).args(["t", "vol.7z.001"]));
    ok(airpack()
        .current_dir(root)
        .args(["x", "vol.7z.001", "-oout"]));
    assert_eq!(fs::read(root.join("out/src/a.txt")).unwrap(), b"hello\n");
    assert_eq!(fs::read(root.join("out/src/b.bin")).unwrap(), data);
}

#[test]
fn extraction_defaults_to_the_archive_directory() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let elsewhere = root.join("elsewhere");
    fs::create_dir_all(&elsewhere).unwrap();
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join("src/a.txt"), b"alpha\n").unwrap();

    ok(airpack()
        .current_dir(root)
        .args(["a", "pkg.7z", "src", "-mx=1"]));
    // Run from another directory: without -o the files still land next to the archive.
    ok(airpack()
        .current_dir(&elsewhere)
        .args(["x", root.join("pkg.7z").to_str().unwrap()]));
    assert!(root.join("src/a.txt").exists());
    assert!(!elsewhere.join("src").exists());

    ok(airpack().current_dir(&elsewhere).args([
        "x",
        root.join("pkg.7z").to_str().unwrap(),
        "-sub",
    ]));
    assert!(root.join("pkg/src/a.txt").exists());
}

#[test]
fn update_refuses_a_split_set() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join("src/a.txt"), b"alpha\n").unwrap();
    fs::write(root.join("new.txt"), b"new\n").unwrap();
    ok(airpack()
        .current_dir(root)
        .args(["a", "v.7z", "src", "-mx=1", "-v1m"]));

    let out = airpack()
        .current_dir(root)
        .args(["a", "v.7z.001", "new.txt"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("split sets cannot be updated"), "{stderr}");
}

#[test]
fn list_and_test_a_plain_archive() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join("src/a.txt"), b"alpha\n").unwrap();
    ok(airpack()
        .current_dir(root)
        .args(["a", "a.zip", "src", "-mx=1"]));
    let out = airpack()
        .current_dir(root)
        .args(["l", "a.zip"])
        .output()
        .unwrap();
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains("src/a.txt"));
    ok(airpack().current_dir(root).args(["t", "a.zip"]));
    let _ = Path::new(".");
}

#[test]
fn checksum_algorithms() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    fs::write(root.join("file.txt"), b"hello\n").unwrap();
    let cases = [
        ("-scrcCRC32", "363a3020"),
        ("-scrcMD5", "b1946ac92492d2347c6235b4d2611184"),
        ("-scrcSHA1", "f572d396fae9206628714fb2ce00f72e94f2258f"),
        (
            "-scrcSHA256",
            "5891b5b522d5df086d0ff0b110fbd9d21bb4fc7163af34d08286a2e846f6be03",
        ),
        (
            "-scrcSHA384",
            "1d0f284efe3edea4b9ca3bd514fa134b17eae361ccc7a1eefeff801b9bd6604e01f21f6bf249ef030599f0c218f2ba8c",
        ),
        (
            "-scrcSHA512",
            "e7c22b994c59d9cf2b48e549b1e24666636045930d3da7c1acb299d1c3b7f931f94aae41edda2c2b207a36e10f8bcb8d45223e54878f5b316e7ce3b6bc019629",
        ),
        ("-scrc=md5", "b1946ac92492d2347c6235b4d2611184"),
    ];
    for (flag, expected) in cases {
        let out = airpack()
            .current_dir(root)
            .args(["h", "file.txt", flag])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{flag}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(stdout.starts_with(expected), "{flag}: {stdout}");
    }
}

#[test]
fn sfx_builds_and_reads() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join("src/a.txt"), b"alpha\n").unwrap();
    let stub = root.join("stub.bin");
    fs::write(&stub, b"MZ-fake-stub").unwrap();
    ok(airpack()
        .current_dir(root)
        .args(["a", "payload.7z", "src", "-mx=1"]));
    ok(airpack()
        .current_dir(root)
        .env("AIRPACK_SFX_STUB", &stub)
        .args(["sfx", "setup.exe", "payload.7z"]));

    let out = airpack()
        .current_dir(root)
        .args(["l", "setup.exe"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(String::from_utf8_lossy(&out.stdout).contains("src/a.txt"));
    ok(airpack().current_dir(root).args(["t", "setup.exe"]));
    ok(airpack()
        .current_dir(root)
        .args(["x", "setup.exe", "-oout"]));
    assert_eq!(fs::read(root.join("out/src/a.txt")).unwrap(), b"alpha\n");

    fs::write(root.join("new.txt"), b"new\n").unwrap();
    let failed = airpack()
        .current_dir(root)
        .args(["a", "setup.exe", "new.txt"])
        .output()
        .unwrap();
    assert!(!failed.status.success());
    assert!(String::from_utf8_lossy(&failed.stderr).contains("SFX"));
}

#[test]
fn compression_switches_are_validated_and_applied() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join("src/a.txt"), b"alpha\n").unwrap();
    ok(airpack()
        .current_dir(root)
        .args(["a", "opts.7z", "src", "-mx=5", "-md=1m", "-ms=4m", "-mmt=2"]));
    ok(airpack().current_dir(root).args(["t", "opts.7z"]));
    ok(airpack()
        .current_dir(root)
        .args(["a", "off.7z", "src", "-ms=off", "-mmt=off"]));
    ok(airpack().current_dir(root).args(["t", "off.7z"]));

    for bad in ["-md=0", "-mmt=0", "-ms=99g"] {
        let out = airpack()
            .current_dir(root)
            .args(["a", "bad.7z", "src", bad])
            .output()
            .unwrap();
        assert!(!out.status.success(), "{bad} should be rejected");
    }
}
