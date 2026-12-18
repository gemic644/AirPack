//! Command-line tests: the binary is run as a user would, on Linux and on Windows through Wine.

use sha2::{Digest, Sha256};
use std::fs;
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Output};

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

#[test]
fn install_and_uninstall_are_per_user() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let inst = root.join("inst");
    let home = root.join("home");
    fs::create_dir_all(&home).unwrap();
    let gui = root.join(if cfg!(windows) { "gui.exe" } else { "gui" });
    fs::write(&gui, b"fake gui").unwrap();

    let mut command = airpack();
    command
        .env("AIRPACK_INSTALL_DIR", &inst)
        .env("AIRPACK_GUI_SOURCE", &gui)
        .env("HOME", &home)
        .args(["install"]);
    ok(&mut command);
    let cli_name = if cfg!(windows) {
        "airpack.exe"
    } else {
        "airpack"
    };
    let gui_name = if cfg!(windows) {
        "airpack-app.exe"
    } else {
        "airpack-app"
    };
    assert!(inst.join(cli_name).exists());
    assert!(inst.join(gui_name).exists());
    #[cfg(unix)]
    {
        let desktop = home.join(".local/share/applications/airpack.desktop");
        assert!(desktop.exists());
        let text = fs::read_to_string(&desktop).unwrap();
        assert!(text.contains(&inst.join(gui_name).display().to_string()));
    }
    let _ = std::io::stdout().flush();

    let mut command = airpack();
    command
        .env("AIRPACK_INSTALL_DIR", &inst)
        .env("HOME", &home)
        .args(["uninstall"]);
    ok(&mut command);
    assert!(!inst.exists());
    #[cfg(unix)]
    {
        assert!(
            !home
                .join(".local/share/applications/airpack.desktop")
                .exists()
        );
    }
}

#[test]
fn self_update_checks_manifest_and_refuses_unsigned_updates() {
    use sha2::Digest;
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let target = root.join("target");
    fs::create_dir_all(&target).unwrap();
    let cli_name = if cfg!(windows) {
        "airpack.exe"
    } else {
        "airpack"
    };
    let gui_name = if cfg!(windows) {
        "airpack-app.exe"
    } else {
        "airpack-app"
    };
    fs::write(target.join(cli_name), b"old-cli").unwrap();
    fs::write(target.join(gui_name), b"old-gui").unwrap();

    let zip_path = root.join("artifact.zip");
    {
        let file = fs::File::create(&zip_path).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        let opts: zip::write::SimpleFileOptions = zip::write::SimpleFileOptions::default();
        zip.start_file(cli_name, opts).unwrap();
        zip.write_all(b"new-cli").unwrap();
        zip.start_file(gui_name, opts).unwrap();
        zip.write_all(b"new-gui").unwrap();
        zip.finish().unwrap();
    }
    let sha = {
        let mut hasher = sha2::Sha256::new();
        hasher.update(fs::read(&zip_path).unwrap());
        let digest = hasher.finalize();
        let mut hex = String::new();
        for byte in digest {
            use std::fmt::Write as _;
            let _ = write!(hex, "{byte:02x}");
        }
        hex
    };
    let manifest = root.join("manifest.json");
    fs::write(
        &manifest,
        format!(
            r#"{{"version":"9999.1231.1","url":"artifact.zip","sha256":"{sha}","notes":"test"}}"#
        ),
    )
    .unwrap();
    let out = airpack()
        .current_dir(root)
        .args(["self-update", "check", "manifest.json"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("9999.1231.1"));
    assert!(stdout.contains("newer: true"));

    // An update without a minisign signature is refused before anything is replaced.
    let failed = airpack()
        .current_dir(root)
        .args([
            "self-update",
            "apply",
            "manifest.json",
            "-o",
            target.to_str().unwrap(),
            "-y",
        ])
        .output()
        .unwrap();
    assert!(!failed.status.success());
    let stderr = String::from_utf8_lossy(&failed.stderr);
    assert!(stderr.contains("signature"), "stderr: {stderr}");
    assert_eq!(fs::read(target.join(cli_name)).unwrap(), b"old-cli");
    assert_eq!(fs::read(target.join(gui_name)).unwrap(), b"old-gui");

    // A file that is not a signature is refused too.
    fs::write(
        root.join("artifact.zip.minisig"),
        b"not a minisign signature",
    )
    .unwrap();
    let failed = airpack()
        .current_dir(root)
        .args([
            "self-update",
            "apply",
            "manifest.json",
            "-o",
            target.to_str().unwrap(),
            "-y",
        ])
        .output()
        .unwrap();
    assert!(!failed.status.success());
    assert_eq!(fs::read(target.join(cli_name)).unwrap(), b"old-cli");
    assert_eq!(fs::read(target.join(gui_name)).unwrap(), b"old-gui");
}

fn sample_cpio() -> Vec<u8> {
    fn entry(out: &mut Vec<u8>, name: &str, mode: u32, data: &[u8]) {
        let namesize = name.len() + 1;
        out.extend_from_slice(b"070701");
        let fields = [
            1u32,
            mode,
            0,
            0,
            1,
            1_700_000_000,
            data.len() as u32,
            0,
            0,
            0,
            0,
            namesize as u32,
            0,
        ];
        for value in fields {
            out.extend_from_slice(format!("{value:08x}").as_bytes());
        }
        out.extend_from_slice(name.as_bytes());
        out.push(0);
        while !out.len().is_multiple_of(4) {
            out.push(0);
        }
        out.extend_from_slice(data);
        while !out.len().is_multiple_of(4) {
            out.push(0);
        }
    }
    let mut out = Vec::new();
    entry(&mut out, "./hello.txt", 0o100644, b"hello cpio\n");
    entry(&mut out, "TRAILER!!!", 0, b"");
    out
}

#[test]
fn cpio_rpm_and_ios_packages_can_be_listed_tested_and_extracted() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    fs::write(root.join("sample.cpio"), sample_cpio()).unwrap();

    let out = airpack()
        .current_dir(root)
        .args(["l", "sample.cpio"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("hello.txt"), "{stdout}");
    assert!(stdout.contains("Format: cpio"), "{stdout}");
    ok(airpack().current_dir(root).args(["t", "sample.cpio"]));
    ok(airpack()
        .current_dir(root)
        .args(["x", "sample.cpio", "-sub"]));
    assert_eq!(
        fs::read(root.join("sample/hello.txt")).unwrap(),
        b"hello cpio\n"
    );

    let rpm =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../airpack-core/tests/fixtures/hello-v6.rpm");
    let out = airpack()
        .current_dir(root)
        .args(["l", rpm.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("usr/share/hello/dir/hard.txt"), "{stdout}");
    assert!(stdout.contains("Format: rpm"), "{stdout}");
    ok(airpack()
        .current_dir(root)
        .args(["t", rpm.to_str().unwrap()]));
    ok(airpack()
        .current_dir(root)
        .args(["x", rpm.to_str().unwrap(), "-oout"]));
    assert_eq!(
        fs::read(root.join("out/usr/share/hello/dir/a.txt")).unwrap(),
        b"hello world\n"
    );
    assert_eq!(
        fs::read(root.join("out/usr/share/hello/b.txt")).unwrap(),
        b"second\n"
    );

    fs::write(root.join("new.txt"), b"new\n").unwrap();
    let failed = airpack()
        .current_dir(root)
        .args(["a", rpm.to_str().unwrap(), "new.txt"])
        .output()
        .unwrap();
    assert!(!failed.status.success());
    let stderr = String::from_utf8_lossy(&failed.stderr);
    assert!(stderr.contains("not supported"), "{stderr}");

    let failed = airpack()
        .current_dir(root)
        .args(["a", "made.cpio", "new.txt"])
        .output()
        .unwrap();
    assert!(!failed.status.success());

    // IPA and IPSW are ZIP containers; the CLI opens them like any other ZIP.
    let ipa = root.join("Demo.ipa");
    {
        let file = fs::File::create(&ipa).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        let opts: zip::write::SimpleFileOptions = zip::write::SimpleFileOptions::default();
        zip.start_file("Payload/Demo.app/Info.plist", opts).unwrap();
        zip.write_all(b"<plist/>").unwrap();
        zip.finish().unwrap();
    }
    let out = airpack()
        .current_dir(root)
        .args(["l", "Demo.ipa"])
        .output()
        .unwrap();
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains("Payload/Demo.app/Info.plist"));
    ok(airpack().current_dir(root).args(["t", "Demo.ipa"]));
    ok(airpack()
        .current_dir(root)
        .args(["x", "Demo.ipa", "-oipa-out"]));
    assert_eq!(
        fs::read(root.join("ipa-out/Payload/Demo.app/Info.plist")).unwrap(),
        b"<plist/>"
    );

    fs::copy(&ipa, root.join("Demo.ipsw")).unwrap();
    let out = airpack()
        .current_dir(root)
        .args(["l", "Demo.ipsw"])
        .output()
        .unwrap();
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains("Payload/Demo.app/Info.plist"));
    ok(airpack().current_dir(root).args(["t", "Demo.ipsw"]));
    ok(airpack()
        .current_dir(root)
        .args(["x", "Demo.ipsw", "-oipsw-out"]));
    assert_eq!(
        fs::read(root.join("ipsw-out/Payload/Demo.app/Info.plist")).unwrap(),
        b"<plist/>"
    );

    let out = airpack().args(["i"]).output().unwrap();
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    for needle in ["rpm", "cpio", "cpio.gz", "read-only"] {
        assert!(
            stdout.contains(needle),
            "info output missing {needle}: {stdout}"
        );
    }
}

fn assert_exit_code(out: &Output, expected: i32, case: &str) {
    assert_eq!(
        out.status.code(),
        Some(expected),
        "{case}\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

fn create_sample_tree(root: &Path) {
    fs::create_dir_all(root.join("src/nested")).unwrap();
    fs::write(root.join("src/readme.txt"), b"AirPack round trip\n").unwrap();
    fs::write(root.join("src/你好.txt"), b"utf-8 filename\n").unwrap();
    fs::write(
        root.join("src/nested/payload.bin"),
        [0, 1, 2, 3, 0xff, 0, 0x7f],
    )
    .unwrap();
}

fn assert_sample_tree_equal(expected: &Path, actual: &Path) {
    for relative in ["src/readme.txt", "src/你好.txt", "src/nested/payload.bin"] {
        assert_eq!(
            fs::read(expected.join(relative)).unwrap(),
            fs::read(actual.join(relative)).unwrap(),
            "round-trip bytes differ for {relative}"
        );
    }
    assert!(actual.join("src/nested").is_dir());
}

fn cli_round_trip_archive(archive_name: &str, seven_zip: bool) {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    create_sample_tree(root);

    let mut create = airpack();
    create.current_dir(root).args(["a", archive_name, "src"]);
    if seven_zip {
        create.arg("-mx=1");
    }
    ok(&mut create);
    ok(airpack().current_dir(root).args(["t", archive_name]));
    ok(airpack()
        .current_dir(root)
        .args(["x", archive_name, "-oout", "-y"]));
    assert_sample_tree_equal(root, &root.join("out"));
}

macro_rules! archive_round_trip_test {
    ($name:ident, $archive_name:literal, $seven_zip:expr) => {
        #[test]
        fn $name() {
            cli_round_trip_archive($archive_name, $seven_zip);
        }
    };
}

archive_round_trip_test!(cli_round_trip_7z, "sample.7z", true);
archive_round_trip_test!(cli_round_trip_zip, "sample.zip", false);
archive_round_trip_test!(cli_round_trip_tar, "sample.tar", false);
archive_round_trip_test!(cli_round_trip_tar_gz, "sample.tar.gz", false);
archive_round_trip_test!(cli_round_trip_tar_bz2, "sample.tar.bz2", false);
archive_round_trip_test!(cli_round_trip_tar_xz, "sample.tar.xz", false);
archive_round_trip_test!(cli_round_trip_tar_zst, "sample.tar.zst", false);

fn cli_round_trip_single_stream(extension: &str) {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let contents = b"single-stream payload\0with binary bytes\xff";
    fs::write(root.join("payload.bin"), contents).unwrap();
    let archive_name = format!("payload.bin.{extension}");

    ok(airpack()
        .current_dir(root)
        .args(["a", archive_name.as_str(), "payload.bin"]));
    ok(airpack()
        .current_dir(root)
        .args(["t", archive_name.as_str()]));
    ok(airpack()
        .current_dir(root)
        .args(["x", archive_name.as_str(), "-oout", "-y"]));
    assert_eq!(fs::read(root.join("out/payload.bin")).unwrap(), contents);
}

macro_rules! single_stream_round_trip_test {
    ($name:ident, $extension:literal) => {
        #[test]
        fn $name() {
            cli_round_trip_single_stream($extension);
        }
    };
}

single_stream_round_trip_test!(cli_round_trip_gz, "gz");
single_stream_round_trip_test!(cli_round_trip_bz2, "bz2");
single_stream_round_trip_test!(cli_round_trip_xz, "xz");
single_stream_round_trip_test!(cli_round_trip_zst, "zst");

fn fixture_path(relative: &str) -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../airpack-core/tests/fixtures")
        .join(relative)
}

#[test]
fn cli_reads_rar5_fixture() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let archive = fixture_path("rar5_stored.rar");
    let archive = archive.to_str().unwrap();

    let listed = airpack()
        .current_dir(root)
        .args(["l", archive])
        .output()
        .unwrap();
    assert!(
        listed.status.success(),
        "{}",
        String::from_utf8_lossy(&listed.stderr)
    );
    assert!(String::from_utf8_lossy(&listed.stdout).contains("helloworld.txt"));
    ok(airpack().current_dir(root).args(["t", archive]));
    ok(airpack()
        .current_dir(root)
        .args(["x", archive, "-oout", "-y"]));
    assert_eq!(
        fs::read(root.join("out/helloworld.txt")).unwrap(),
        b"hello libarchive test suite!\n"
    );
}

#[test]
fn cli_reads_iso_fixture_and_extracts_selected_file() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let archive = fixture_path("test.iso");
    let archive = archive.to_str().unwrap();

    ok(airpack().current_dir(root).args(["l", archive]));
    ok(airpack().current_dir(root).args(["t", archive]));
    ok(airpack()
        .current_dir(root)
        .args(["x", archive, "-oout", "-y", "A/B/C/1"]));
    assert_eq!(fs::read(root.join("out/A/B/C/1")).unwrap(), b"file1\n");
}

#[test]
fn cli_reads_mszip_cab_fixture() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let archive = root.join("sample.cab");
    let one = b"one\n";
    let two = b"MSZIP payload\0with binary bytes\xff";
    {
        let file = fs::File::create(&archive).unwrap();
        let mut builder = cab::CabinetBuilder::new();
        {
            let folder = builder.add_folder(cab::CompressionType::MsZip);
            folder.add_file("one.txt");
            folder.add_file("sub/two.bin");
        }
        let mut cabinet = builder.build(file).unwrap();
        while let Some(mut writer) = cabinet.next_file().unwrap() {
            let payload: &[u8] = match writer.file_name().to_string().as_str() {
                "one.txt" => one,
                "sub/two.bin" => two,
                other => panic!("unexpected CAB entry: {other}"),
            };
            writer.write_all(payload).unwrap();
        }
        cabinet.finish().unwrap();
    }

    ok(airpack().current_dir(root).args(["l", "sample.cab"]));
    ok(airpack().current_dir(root).args(["t", "sample.cab"]));
    ok(airpack()
        .current_dir(root)
        .args(["x", "sample.cab", "-oout", "-y"]));
    assert_eq!(fs::read(root.join("out/one.txt")).unwrap(), one);
    assert_eq!(fs::read(root.join("out/sub/two.bin")).unwrap(), two);
}

#[test]
fn single_stream_rejects_multiple_files() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    fs::write(root.join("one.txt"), b"one\n").unwrap();
    fs::write(root.join("two.txt"), b"two\n").unwrap();

    for extension in ["gz", "bz2", "xz", "zst"] {
        let archive = format!("combined.{extension}");
        let out = airpack()
            .current_dir(root)
            .args(["a", archive.as_str(), "one.txt", "two.txt"])
            .output()
            .unwrap();
        assert_exit_code(&out, 7, extension);
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("exactly one file"),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(!root.join(&archive).exists(), "{archive} was left behind");
    }
}

#[test]
fn readonly_formats_reject_create() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    fs::write(root.join("input.txt"), b"input\n").unwrap();

    for (archive, format) in [
        ("made.rar", "rar"),
        ("made.iso", "iso"),
        ("made.cab", "cab"),
        ("made.rpm", "rpm"),
        ("made.cpio", "cpio"),
    ] {
        let out = airpack()
            .current_dir(root)
            .args(["a", archive, "input.txt", "-t", format])
            .output()
            .unwrap();
        assert_exit_code(&out, 7, archive);
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("not supported"),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(!root.join(archive).exists(), "{archive} was left behind");
    }
}

fn create_truncated_zip(path: &Path) {
    let file = fs::File::create(path).unwrap();
    let mut zip = zip::ZipWriter::new(file);
    let options: zip::write::SimpleFileOptions = zip::write::SimpleFileOptions::default();
    zip.start_file("broken.txt", options).unwrap();
    zip.write_all(b"entry data deliberately removed").unwrap();
    zip.finish().unwrap();

    let mut bytes = fs::read(path).unwrap();
    assert_eq!(&bytes[..4], b"PK\x03\x04");
    let name_len = u16::from_le_bytes([bytes[26], bytes[27]]) as usize;
    let extra_len = u16::from_le_bytes([bytes[28], bytes[29]]) as usize;
    let data_offset = 30 + name_len + extra_len;
    assert!(data_offset < bytes.len());
    bytes.truncate(data_offset);
    fs::write(path, bytes).unwrap();
}

#[test]
fn corrupt_zip_fails_test_and_extract() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    create_truncated_zip(&root.join("corrupt.zip"));

    let tested = airpack()
        .current_dir(root)
        .args(["t", "corrupt.zip"])
        .output()
        .unwrap();
    assert_exit_code(&tested, 2, "testing truncated ZIP");

    let extracted = airpack()
        .current_dir(root)
        .args(["x", "corrupt.zip", "-oout", "-y"])
        .output()
        .unwrap();
    assert_exit_code(&extracted, 2, "extracting truncated ZIP");
    assert!(!root.join("out/broken.txt").exists());
}

#[test]
fn encrypted_7z_rejects_wrong_password() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    fs::write(root.join("secret.txt"), b"protected contents\n").unwrap();
    ok(airpack()
        .current_dir(root)
        .args(["a", "encrypted.7z", "secret.txt", "-psecret"]));

    let tested = airpack()
        .current_dir(root)
        .args(["t", "encrypted.7z", "-pwrong"])
        .output()
        .unwrap();
    assert_exit_code(&tested, 2, "testing encrypted 7z with the wrong password");

    let extracted = airpack()
        .current_dir(root)
        .args(["x", "encrypted.7z", "-oout", "-y", "-pwrong"])
        .output()
        .unwrap();
    assert_exit_code(
        &extracted,
        2,
        "extracting encrypted 7z with the wrong password",
    );
    assert!(
        !root.join("out/secret.txt").exists(),
        "wrong password wrote a protected output file\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&extracted.stdout),
        String::from_utf8_lossy(&extracted.stderr)
    );
}

#[test]
fn unsafe_zip_path_is_not_written_outside_destination() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let file = fs::File::create(root.join("unsafe.zip")).unwrap();
    let mut zip = zip::ZipWriter::new(file);
    let options: zip::write::SimpleFileOptions = zip::write::SimpleFileOptions::default();
    zip.start_file("../escape.txt", options).unwrap();
    zip.write_all(b"outside\n").unwrap();
    zip.start_file("safe.txt", options).unwrap();
    zip.write_all(b"safe\n").unwrap();
    zip.finish().unwrap();

    let extracted = airpack()
        .current_dir(root)
        .args(["x", "unsafe.zip", "-oout", "-y"])
        .output()
        .unwrap();
    assert_exit_code(&extracted, 1, "extracting ZIP with an unsafe path");
    assert!(
        String::from_utf8_lossy(&extracted.stderr).contains("warning"),
        "{}",
        String::from_utf8_lossy(&extracted.stderr)
    );
    assert_eq!(fs::read(root.join("out/safe.txt")).unwrap(), b"safe\n");
    assert!(!root.join("escape.txt").exists());
}

fn write_deterministic_file(path: &Path, size: usize) -> [u8; 32] {
    let mut file = fs::File::create(path).unwrap();
    let mut hasher = Sha256::new();
    let mut state = 0x1234_5678_9abc_def0u64;
    let mut remaining = size;
    let mut buffer = vec![0; 64 * 1024];
    while remaining > 0 {
        let count = remaining.min(buffer.len());
        for byte in &mut buffer[..count] {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            *byte = (state >> 24) as u8;
        }
        file.write_all(&buffer[..count]).unwrap();
        hasher.update(&buffer[..count]);
        remaining -= count;
    }
    hasher.finalize().into()
}

fn sha256_file(path: &Path) -> [u8; 32] {
    let mut file = fs::File::open(path).unwrap();
    let mut hasher = Sha256::new();
    let mut buffer = [0; 64 * 1024];
    loop {
        let count = file.read(&mut buffer).unwrap();
        if count == 0 {
            break;
        }
        hasher.update(&buffer[..count]);
    }
    hasher.finalize().into()
}

#[test]
fn cli_large_file_7z_round_trip() {
    const LARGE_FILE_SIZE: usize = 64 * 1024 * 1024;
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let expected_hash = write_deterministic_file(&root.join("large.bin"), LARGE_FILE_SIZE);

    ok(airpack()
        .current_dir(root)
        .args(["a", "large.7z", "large.bin", "-mx=1"]));
    ok(airpack().current_dir(root).args(["t", "large.7z"]));
    ok(airpack()
        .current_dir(root)
        .args(["x", "large.7z", "-oout", "-y"]));
    assert_eq!(
        sha256_file(&root.join("out/large.bin")),
        expected_hash,
        "large file changed during the 7z round trip"
    );
}
