//! Renders the interface offscreen and records reference images.

use std::fs;
use std::time::Duration;

use airpack_app::{AirPack, theme};
use airpack_core::FormatId;
use airpack_core::format::{self, CreateOptions, Source};
use airpack_core::job::JobCtl;
use airpack_core::model::EntryKind;
use cpui_test::{Harness, Setup};

/// Compares with the reference image unless CI asked to skip pixel comparisons (fonts differ
/// between the recording machine and a runner).
fn snapshot(h: &Harness<AirPack>, name: &str) {
    if std::env::var_os("AIRPACK_SKIP_SNAPSHOTS").is_none() {
        h.assert_snapshot(name);
    }
}

fn fixture() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    fs::create_dir_all(root.join("files/sub")).unwrap();
    fs::write(root.join("files/readme.txt"), b"hello\n").unwrap();
    fs::write(root.join("files/sub/data.bin"), vec![1u8; 2048]).unwrap();
    fs::write(
        root.join("files/\u{4e2d}\u{6587}.txt"),
        "\u{4e2d}\u{6587}\n".as_bytes(),
    )
    .unwrap();
    let sources = vec![
        Source {
            path: root.join("files"),
            name: "files".into(),
            kind: EntryKind::Directory,
        },
        Source {
            path: root.join("files/readme.txt"),
            name: "files/readme.txt".into(),
            kind: EntryKind::File,
        },
        Source {
            path: root.join("files/sub"),
            name: "files/sub".into(),
            kind: EntryKind::Directory,
        },
        Source {
            path: root.join("files/sub/data.bin"),
            name: "files/sub/data.bin".into(),
            kind: EntryKind::File,
        },
        Source {
            path: root.join("files/\u{4e2d}\u{6587}.txt"),
            name: "files/\u{4e2d}\u{6587}.txt".into(),
            kind: EntryKind::File,
        },
    ];
    let archive = root.join("test.7z");
    format::create(
        &archive,
        FormatId::SevenZip,
        &sources,
        &CreateOptions {
            level: Some(1),
            ..Default::default()
        },
        &JobCtl::new(),
    )
    .unwrap();
    tmp
}

#[test]
fn browsing_snapshot() {
    let tmp = fixture();
    let archive = tmp.path().join("test.7z");
    let mut h = Harness::with(
        Setup::new().size(1100, 720).theme(theme::light()),
        AirPack::new(Some(archive)),
    );
    for _ in 0..300 {
        h.frame();
        if h.app.is_browsing() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        h.app.is_browsing(),
        "archive did not load: {:?}",
        h.app.last_error()
    );
    assert!(h.app.entry_count() >= 5);
    h.frame();
    snapshot(&h, "browser");

    h.app.enter_dir("files/sub");
    h.frame();
    assert_eq!(h.app.current_dir(), "files/sub");
    snapshot(&h, "subdir");
}

#[test]
fn preview_snapshot() {
    let tmp = fixture();
    let archive = tmp.path().join("test.7z");
    let mut h = Harness::with(
        Setup::new().size(1100, 720).theme(theme::light()),
        AirPack::new(Some(archive)),
    );
    for _ in 0..300 {
        h.frame();
        if h.app.is_browsing() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        h.app.is_browsing(),
        "archive did not load: {:?}",
        h.app.last_error()
    );
    h.app.enter_dir("files");
    h.app.select_only("files/readme.txt");
    h.frame();
    for _ in 0..100 {
        h.frame();
        if h.app.preview_text().is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(h.app.preview_text(), Some("hello\n"));
    h.frame();
    snapshot(&h, "preview");
}

#[test]
fn dark_snapshot() {
    let tmp = fixture();
    let archive = tmp.path().join("test.7z");
    let mut h = Harness::with(
        Setup::new().size(1100, 720).theme(theme::dark()),
        AirPack::new(Some(archive)),
    );
    for _ in 0..300 {
        h.frame();
        if h.app.is_browsing() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        h.app.is_browsing(),
        "archive did not load: {:?}",
        h.app.last_error()
    );
    h.frame();
    snapshot(&h, "browser-dark");
}
