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
