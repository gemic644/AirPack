//! End-to-end engine tests: every format through create, list, test and extract, plus the
//! update and safety rules. The same file runs on Linux and, through Wine, on Windows.

use std::collections::BTreeSet;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use md5::Md5;
use sha1::Sha1;
use sha2::{Digest, Sha256};

use airpack_core::format::{
    self, Change, CreateOptions, ExtractOptions, OpenOptions, Selection, Source, UpdateOptions,
};
use airpack_core::job::JobCtl;
use airpack_core::limits::Limits;
use airpack_core::model::EntryKind;
use airpack_core::safety::Overwrite;
use airpack_core::{Error, FormatId};

struct Tree {
    root: PathBuf,
}

impl Tree {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        fs::create_dir_all(root.join("files/sub")).unwrap();
        fs::write(root.join("files/a.txt"), b"alpha\n").unwrap();
        fs::write(root.join("files/sub/b.bin"), vec![7u8; 4096]).unwrap();
        fs::write(root.join("files/empty.txt"), b"").unwrap();
        fs::write(
            root.join("files/\u{4e2d}\u{6587}.txt"),
            "\u{4e2d}\u{6587}\n".as_bytes(),
        )
        .unwrap();
        fs::create_dir_all(root.join("files/empty_dir")).unwrap();
        // Leak the TempDir so it outlives the test, while keeping paths simple.
        std::mem::forget(dir);
        Self { root }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }
}

fn sources(root: &Path) -> Vec<Source> {
    let base = root.join("files");
    let mut out = Vec::new();
    walk(&base, "files", &mut out);
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

fn walk(dir: &Path, name: &str, out: &mut Vec<Source>) {
    out.push(Source {
        path: dir.to_path_buf(),
        name: name.to_string(),
        kind: EntryKind::Directory,
    });
    let mut entries: Vec<_> = fs::read_dir(dir).unwrap().map(|e| e.unwrap()).collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let p = entry.path();
        let child = format!("{name}/{}", entry.file_name().to_string_lossy());
        if p.is_dir() {
            walk(&p, &child, out);
        } else {
            out.push(Source {
                path: p,
                name: child,
                kind: EntryKind::File,
            });
        }
    }
}

fn digest_tree(root: &Path) -> BTreeSet<(String, Vec<u8>)> {
    let mut set = BTreeSet::new();
    if !root.exists() {
        return set;
    }
    let mut stack = vec![root.to_path_buf()];
    while let Some(d) = stack.pop() {
        for entry in fs::read_dir(&d).unwrap() {
            let p = entry.unwrap().path();
            if p.is_dir() {
                stack.push(p);
            } else {
                let rel = p
                    .strip_prefix(root)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                set.insert((rel, fs::read(&p).unwrap()));
            }
        }
    }
    set
}

fn create(
    path: &Path,
    format: FormatId,
    sources: &[Source],
    options: CreateOptions,
) -> Result<(), Error> {
    format::create(path, format, sources, &options, &JobCtl::new())
}

fn roundtrip(format_id: FormatId, name: &str) {
    let t = Tree::new();
    let archive = t.path(name);
    let src = sources(&t.root);
    create(
        &archive,
        format_id,
        &src,
        CreateOptions {
            level: Some(1),
            ..Default::default()
        },
    )
    .unwrap();

    let info = format::list(&archive, &OpenOptions::default()).unwrap();
    assert!(info.entries.iter().any(|e| e.path == "files/empty.txt"));
    assert!(info.entries.iter().any(|e| e.path == "files/empty_dir"));

    let ctl = JobCtl::new();
    format::test(&archive, &OpenOptions::default(), Limits::default(), &ctl).unwrap();

    let out = t.path("out");
    let report = format::extract(
        &archive,
        &out,
        &ExtractOptions {
            overwrite: Overwrite::Replace,
            ..Default::default()
        },
        &ctl,
    )
    .unwrap();
    assert!(report.files >= 4, "{name}: {report:?}");
    let expected = digest_tree(&t.path("files"));
    let actual = digest_tree(&out.join("files"));
    assert_eq!(expected, actual, "{name} round trip differs");
}

#[test]
fn zip_round_trip() {
    roundtrip(FormatId::Zip, "a.zip");
}

#[test]
fn sevenz_round_trip() {
    roundtrip(FormatId::SevenZip, "a.7z");
}

#[test]
fn tar_round_trip() {
    roundtrip(FormatId::Tar, "a.tar");
}

#[test]
fn tar_gz_round_trip() {
    roundtrip(FormatId::TarGz, "a.tar.gz");
}

#[test]
fn tar_bz2_round_trip() {
    roundtrip(FormatId::TarBz2, "a.tar.bz2");
}

#[test]
fn gz_single_round_trip() {
    let t = Tree::new();
    let src = t.path("files/a.txt");
    let archive = t.path("one.txt.gz");
    create(
        &archive,
        FormatId::Gz,
        &[Source {
            path: src,
            name: "a.txt".into(),
            kind: EntryKind::File,
        }],
        CreateOptions::default(),
    )
    .unwrap();
    let info = format::list(&archive, &OpenOptions::default()).unwrap();
    assert_eq!(info.entries.len(), 1);
    let out = t.path("out");
    format::extract(&archive, &out, &ExtractOptions::default(), &JobCtl::new()).unwrap();
    // A single-stream format stores no name; the archive's name decides the output name.
    assert_eq!(fs::read(out.join("one.txt")).unwrap(), b"alpha\n");
}

#[test]
fn sevenz_encryption_and_file_names() {
    let t = Tree::new();
    let src = sources(&t.root);
    let archive = t.path("enc.7z");
    create(
        &archive,
        FormatId::SevenZip,
        &src,
        CreateOptions {
            password: Some("secret".into()),
            encrypt_names: true,
            level: Some(1),
            ..Default::default()
        },
    )
    .unwrap();

    let err = format::list(&archive, &OpenOptions::default()).unwrap_err();
    assert!(matches!(err, Error::PasswordRequired), "{err}");
    let info = format::list(
        &archive,
        &OpenOptions {
            password: Some("secret".into()),
        },
    )
    .unwrap();
    assert!(info.entries.len() > 4);

    let err = format::extract(
        &archive,
        &t.path("out"),
        &ExtractOptions {
            password: Some("wrong".into()),
            ..Default::default()
        },
        &JobCtl::new(),
    )
    .unwrap_err();
    assert!(
        matches!(err, Error::PasswordRequired | Error::WrongPasswordOrCorrupt),
        "{err}"
    );

    let report = format::extract(
        &archive,
        &t.path("ok"),
        &ExtractOptions {
            password: Some("secret".into()),
            ..Default::default()
        },
        &JobCtl::new(),
    )
    .unwrap();
    assert!(report.files >= 4);
}

#[test]
fn zip_encryption_round_trip() {
    let t = Tree::new();
    let src = sources(&t.root);
    let archive = t.path("enc.zip");
    create(
        &archive,
        FormatId::Zip,
        &src,
        CreateOptions {
            password: Some("secret".into()),
            level: Some(1),
            ..Default::default()
        },
    )
    .unwrap();
    format::test(
        &archive,
        &OpenOptions {
            password: Some("secret".into()),
        },
        Limits::default(),
        &JobCtl::new(),
    )
    .unwrap();
    let err = format::test(
        &archive,
        &OpenOptions {
            password: Some("wrong".into()),
        },
        Limits::default(),
        &JobCtl::new(),
    )
    .unwrap_err();
    assert!(matches!(err, Error::WrongPasswordOrCorrupt), "{err}");
}

fn update_case(format_id: FormatId, name: &str) {
    let t = Tree::new();
    let archive = t.path(name);
    let src = sources(&t.root);
    create(
        &archive,
        format_id,
        &src,
        CreateOptions {
            level: Some(1),
            ..Default::default()
        },
    )
    .unwrap();

    let new_file = t.path("new.txt");
    fs::write(&new_file, b"gamma\n").unwrap();
    let ctl = JobCtl::new();

    format::update(
        &archive,
        format_id,
        &[Change::Add(Source {
            path: new_file,
            name: "new.txt".into(),
            kind: EntryKind::File,
        })],
        &UpdateOptions::default(),
        &ctl,
    )
    .unwrap();
    let info = format::list(&archive, &OpenOptions::default()).unwrap();
    assert!(info.entries.iter().any(|e| e.path == "new.txt"));
    assert!(
        info.entries.iter().any(|e| e.path == "files/empty.txt"),
        "empty file must survive an add"
    );

    format::update(
        &archive,
        format_id,
        &[Change::Rename {
            from: "new.txt".into(),
            to: "renamed.txt".into(),
        }],
        &UpdateOptions::default(),
        &ctl,
    )
    .unwrap();
    let info = format::list(&archive, &OpenOptions::default()).unwrap();
    assert!(info.entries.iter().any(|e| e.path == "renamed.txt"));
    assert!(!info.entries.iter().any(|e| e.path == "new.txt"));

    format::update(
        &archive,
        format_id,
        &[Change::Remove("files/sub/b.bin".into())],
        &UpdateOptions::default(),
        &ctl,
    )
    .unwrap();
    let info = format::list(&archive, &OpenOptions::default()).unwrap();
    assert!(!info.entries.iter().any(|e| e.path == "files/sub/b.bin"));

    format::test(&archive, &OpenOptions::default(), Limits::default(), &ctl).unwrap();

    // Removing a name that is not there leaves the entry set unchanged and still verifies.
    format::update(
        &archive,
        format_id,
        &[Change::Remove("does/not/exist".into())],
        &UpdateOptions::default(),
        &ctl,
    )
    .unwrap();
}

#[test]
fn update_zip() {
    update_case(FormatId::Zip, "u.zip");
}

#[test]
fn update_sevenz() {
    update_case(FormatId::SevenZip, "u.7z");
}

#[test]
fn update_tar_gz() {
    update_case(FormatId::TarGz, "u.tar.gz");
}

#[test]
fn update_encrypted_sevenz_keeps_old_and_new_readable() {
    let t = Tree::new();
    let src = sources(&t.root);
    let archive = t.path("e.7z");
    create(
        &archive,
        FormatId::SevenZip,
        &src,
        CreateOptions {
            password: Some("secret".into()),
            level: Some(1),
            ..Default::default()
        },
    )
    .unwrap();
    let new_file = t.path("new.txt");
    fs::write(&new_file, b"gamma\n").unwrap();
    let ctl = JobCtl::new();
    format::update(
        &archive,
        FormatId::SevenZip,
        &[Change::Add(Source {
            path: new_file,
            name: "new.txt".into(),
            kind: EntryKind::File,
        })],
        &UpdateOptions {
            password: Some("secret".into()),
            level: Some(1),
            ..Default::default()
        },
        &ctl,
    )
    .unwrap();
    let report = format::extract(
        &archive,
        &t.path("out"),
        &ExtractOptions {
            password: Some("secret".into()),
            overwrite: Overwrite::Replace,
            ..Default::default()
        },
        &ctl,
    )
    .unwrap();
    assert!(report.files >= 5);
    assert_eq!(fs::read(t.path("out/new.txt")).unwrap(), b"gamma\n");
    assert_eq!(fs::read(t.path("out/files/a.txt")).unwrap(), b"alpha\n");
}

#[test]
fn updating_with_a_wrong_password_changes_nothing() {
    let t = Tree::new();
    let src = sources(&t.root);
    let archive = t.path("e.7z");
    create(
        &archive,
        FormatId::SevenZip,
        &src,
        CreateOptions {
            password: Some("secret".into()),
            level: Some(1),
            ..Default::default()
        },
    )
    .unwrap();
    let before = fs::read(&archive).unwrap();
    let new_file = t.path("new.txt");
    fs::write(&new_file, b"gamma\n").unwrap();
    let err = format::update(
        &archive,
        FormatId::SevenZip,
        &[Change::Add(Source {
            path: new_file,
            name: "new.txt".into(),
            kind: EntryKind::File,
        })],
        &UpdateOptions {
            password: Some("wrong".into()),
            ..Default::default()
        },
        &JobCtl::new(),
    )
    .unwrap_err();
    assert!(matches!(err, Error::WrongPasswordOrCorrupt), "{err}");
    assert_eq!(
        fs::read(&archive).unwrap(),
        before,
        "the archive must not change"
    );
}

#[test]
fn unsafe_entry_names_are_refused() {
    let t = Tree::new();
    let archive = t.path("evil.zip");
    {
        let f = fs::File::create(&archive).unwrap();
        let mut zip = zip::ZipWriter::new(f);
        let opts: zip::write::SimpleFileOptions = zip::write::SimpleFileOptions::default();
        for name in ["../evil.txt", "/abs.txt", "ok.txt"] {
            zip.start_file(name, opts).unwrap();
            zip.write_all(b"x").unwrap();
        }
        zip.finish().unwrap();
    }
    let out = t.path("out");
    let report = format::extract(
        &archive,
        &out,
        &ExtractOptions {
            overwrite: Overwrite::Replace,
            ..Default::default()
        },
        &JobCtl::new(),
    )
    .unwrap();
    assert!(report.unsafe_entries.contains(&"../evil.txt".to_string()));
    assert!(
        !t.path("evil.txt").exists(),
        "nothing may be written outside the destination"
    );
    assert!(
        !out.join("abs.txt").exists(),
        "an absolute path must not be written"
    );
    assert!(out.join("ok.txt").exists());
}

#[test]
fn limits_and_cancellation_stop_extraction() {
    let t = Tree::new();
    let src = sources(&t.root);
    let archive = t.path("a.zip");
    create(&archive, FormatId::Zip, &src, CreateOptions::default()).unwrap();

    let err = format::extract(
        &archive,
        &t.path("small"),
        &ExtractOptions {
            limits: Limits {
                max_total_size: 1,
                ..Limits::default()
            },
            ..Default::default()
        },
        &JobCtl::new(),
    )
    .unwrap_err();
    assert!(matches!(err, Error::LimitExceeded(_)), "{err}");

    let ctl = JobCtl::new();
    ctl.cancel();
    let err = format::extract(
        &archive,
        &t.path("cancelled"),
        &ExtractOptions::default(),
        &ctl,
    )
    .unwrap_err();
    assert!(matches!(err, Error::Cancelled), "{err}");
}

#[test]
fn select_single_entry() {
    let t = Tree::new();
    let src = sources(&t.root);
    let archive = t.path("a.7z");
    create(&archive, FormatId::SevenZip, &src, CreateOptions::default()).unwrap();
    let out = t.path("sel");
    let mut selected = BTreeSet::new();
    selected.insert("files/a.txt".to_string());
    let report = format::extract(
        &archive,
        &out,
        &ExtractOptions {
            selection: Selection::Paths(selected),
            ..Default::default()
        },
        &JobCtl::new(),
    )
    .unwrap();
    assert_eq!(report.files, 1);
    assert!(out.join("files/a.txt").exists());
    assert!(!out.join("files/sub/b.bin").exists());
}

#[test]
fn tar_xz_round_trip() {
    roundtrip(FormatId::TarXz, "a.tar.xz");
}

#[test]
fn tar_zstd_round_trip() {
    roundtrip(FormatId::TarZstd, "a.tar.zst");
}

#[test]
fn single_xz_and_zstd_round_trip() {
    for (format_id, name, out_name) in [
        (FormatId::Xz, "one.txt.xz", "one.txt"),
        (FormatId::Zstd, "one.txt.zst", "one.txt"),
    ] {
        let t = Tree::new();
        let archive = t.path(name);
        create(
            &archive,
            format_id,
            &[Source {
                path: t.path("files/a.txt"),
                name: "a.txt".into(),
                kind: EntryKind::File,
            }],
            CreateOptions {
                level: Some(6),
                ..Default::default()
            },
        )
        .unwrap();
        let out = t.path("out");
        format::extract(&archive, &out, &ExtractOptions::default(), &JobCtl::new()).unwrap();
        assert_eq!(fs::read(out.join(out_name)).unwrap(), b"alpha\n", "{name}");
    }
}

#[test]
fn update_tar_xz() {
    update_case(FormatId::TarXz, "u.tar.xz");
}

#[test]
fn rar_is_read_only_and_extracts() {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/rar5_stored.rar");
    let info = format::list(&fixture, &OpenOptions::default()).unwrap();
    assert_eq!(info.format, FormatId::Rar);
    assert_eq!(info.entries.len(), 1);
    assert_eq!(info.entries[0].path, "helloworld.txt");

    let t = Tree::new();
    let out = t.path("rar-out");
    let report =
        format::extract(&fixture, &out, &ExtractOptions::default(), &JobCtl::new()).unwrap();
    assert_eq!(report.files, 1);
    assert_eq!(
        fs::read(out.join("helloworld.txt")).unwrap(),
        b"hello libarchive test suite!\n"
    );

    format::test(
        &fixture,
        &OpenOptions::default(),
        Limits::default(),
        &JobCtl::new(),
    )
    .unwrap();

    let err = create(
        &t.path("made.rar"),
        FormatId::Rar,
        &[Source {
            path: t.path("files/a.txt"),
            name: "a.txt".into(),
            kind: EntryKind::File,
        }],
        CreateOptions::default(),
    )
    .unwrap_err();
    assert!(matches!(err, Error::NotSupported(_)), "{err}");
}

#[test]
fn a_password_given_for_a_plain_archive_does_not_encrypt_new_entries() {
    for format_id in [FormatId::SevenZip, FormatId::Zip] {
        let t = Tree::new();
        let src = sources(&t.root);
        let name = format!("p{}", format_id.suffix());
        let archive = t.path(&name);
        create(
            &archive,
            format_id,
            &src,
            CreateOptions {
                level: Some(1),
                ..Default::default()
            },
        )
        .unwrap();

        let new_file = t.path("new.txt");
        fs::write(&new_file, b"gamma\n").unwrap();
        format::update(
            &archive,
            format_id,
            &[Change::Add(Source {
                path: new_file,
                name: "new.txt".into(),
                kind: EntryKind::File,
            })],
            &UpdateOptions {
                password: Some("unneeded".into()),
                level: Some(1),
                ..Default::default()
            },
            &JobCtl::new(),
        )
        .unwrap();

        // The archive must still open and extract without any password.
        let info = format::list(&archive, &OpenOptions::default()).unwrap();
        assert!(info.entries.iter().any(|e| e.path == "new.txt"), "{name}");
        let out = t.path("out");
        format::extract(
            &archive,
            &out,
            &ExtractOptions {
                overwrite: Overwrite::Replace,
                ..Default::default()
            },
            &JobCtl::new(),
        )
        .unwrap();
        assert_eq!(fs::read(out.join("new.txt")).unwrap(), b"gamma\n", "{name}");
    }
}

#[test]
fn long_tar_paths_survive_create_and_update() {
    let t = Tree::new();
    let long_dir = "d".repeat(90);
    let long_name = format!("{long_dir}/{}", "f".repeat(90));
    fs::create_dir_all(t.path("files").join(&long_dir)).unwrap();
    fs::write(
        t.path("files").join(&long_dir).join("f".repeat(90)),
        b"long\n",
    )
    .unwrap();

    let src = sources(&t.root);
    for format_id in [FormatId::Tar, FormatId::TarGz] {
        let name = format!("long{}", format_id.suffix());
        let archive = t.path(&name);
        create(
            &archive,
            format_id,
            &src,
            CreateOptions {
                level: Some(1),
                ..Default::default()
            },
        )
        .unwrap();
        let entry = format!("files/{long_name}");
        let info = format::list(&archive, &OpenOptions::default()).unwrap();
        assert!(
            info.entries.iter().any(|e| e.path == entry),
            "{name}: long path missing from listing"
        );

        let out = t.path(&format!("out-{}", format_id.name()));
        format::extract(
            &archive,
            &out,
            &ExtractOptions {
                overwrite: Overwrite::Replace,
                ..Default::default()
            },
            &JobCtl::new(),
        )
        .unwrap();
        assert_eq!(fs::read(out.join(&entry)).unwrap(), b"long\n", "{name}");

        let another = t.path("extra.txt");
        fs::write(&another, b"extra\n").unwrap();
        format::update(
            &archive,
            format_id,
            &[Change::Add(Source {
                path: another,
                name: format!("files/{long_dir}/extra.txt"),
                kind: EntryKind::File,
            })],
            &UpdateOptions::default(),
            &JobCtl::new(),
        )
        .unwrap();
        let info = format::list(&archive, &OpenOptions::default()).unwrap();
        assert!(
            info.entries
                .iter()
                .any(|e| e.path == format!("files/{long_dir}/extra.txt")),
            "{name}: long update name"
        );
    }
}

#[test]
fn creating_over_an_existing_archive_is_atomic() {
    let t = Tree::new();
    let src = sources(&t.root);
    let archive = t.path("replace.7z");
    create(
        &archive,
        FormatId::SevenZip,
        &src,
        CreateOptions {
            level: Some(1),
            ..Default::default()
        },
    )
    .unwrap();
    let old = fs::read(&archive).unwrap();

    // A cancelled creation must leave the old archive exactly as it was.
    let ctl = JobCtl::new();
    ctl.cancel();
    let err = format::create(
        &archive,
        FormatId::SevenZip,
        &src,
        &CreateOptions {
            level: Some(1),
            ..Default::default()
        },
        &ctl,
    )
    .unwrap_err();
    assert!(matches!(err, Error::Cancelled), "{err}");
    assert_eq!(fs::read(&archive).unwrap(), old);

    // A successful one replaces it and is readable.
    create(
        &archive,
        FormatId::SevenZip,
        &src,
        CreateOptions {
            level: Some(1),
            ..Default::default()
        },
    )
    .unwrap();
    let info = format::list(&archive, &OpenOptions::default()).unwrap();
    assert!(info.entries.len() > 3);
    assert_eq!(info.format, FormatId::SevenZip);
}

#[test]
fn iso_image_lists_tests_and_extracts() {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/test.iso");
    let info = format::list(&fixture, &OpenOptions::default()).unwrap();
    assert_eq!(info.format, FormatId::Iso);
    assert!(info.entries.len() >= 200, "{} entries", info.entries.len());
    assert!(info.entries.iter().any(|e| e.path == "A/B/C/1"));

    let ctl = JobCtl::new();
    let report = format::test(&fixture, &OpenOptions::default(), Limits::default(), &ctl).unwrap();
    assert!(report.files >= 200, "{report:?}");

    let t = Tree::new();
    let mut selected = BTreeSet::new();
    selected.insert("A/B/C/1".to_string());
    let out = t.path("iso-sel");
    let report = format::extract(
        &fixture,
        &out,
        &ExtractOptions {
            selection: Selection::Paths(selected),
            ..Default::default()
        },
        &ctl,
    )
    .unwrap();
    assert_eq!(report.files, 1);
    assert_eq!(fs::read(out.join("A/B/C/1")).unwrap().len(), 6);

    let all = t.path("iso-all");
    let report = format::extract(
        &fixture,
        &all,
        &ExtractOptions {
            overwrite: Overwrite::Replace,
            ..Default::default()
        },
        &ctl,
    )
    .unwrap();
    assert_eq!(report.files, report.files.max(200));
    format::test(
        &fixture,
        &OpenOptions::default(),
        Limits::default(),
        &JobCtl::new(),
    )
    .unwrap();
}

#[test]
fn cab_lists_tests_and_extracts() {
    use std::io::Write as _;

    let t = Tree::new();
    let cab_path = t.path("test.cab");
    let one: &[u8] = b"one\n";
    let two = vec![7u8; 4096];
    {
        let file = fs::File::create(&cab_path).unwrap();
        let mut builder = cab::CabinetBuilder::new();
        {
            let folder = builder.add_folder(cab::CompressionType::MsZip);
            folder.add_file("one.txt");
            folder.add_file("sub/two.bin");
        }
        let mut cabinet = builder.build(file).unwrap();
        while let Some(mut writer) = cabinet.next_file().unwrap() {
            let name = writer.file_name().to_string();
            let payload: &[u8] = if name == "one.txt" { one } else { &two };
            writer.write_all(payload).unwrap();
        }
        cabinet.finish().unwrap();
    }

    let info = format::list(&cab_path, &OpenOptions::default()).unwrap();
    assert_eq!(info.format, FormatId::Cab);
    assert!(info.entries.iter().any(|e| e.path == "one.txt"));
    assert!(info.entries.iter().any(|e| e.path == "sub/two.bin"));

    let ctl = JobCtl::new();
    let test = format::test(&cab_path, &OpenOptions::default(), Limits::default(), &ctl).unwrap();
    assert_eq!(test.files, 2);

    let out = t.path("cab-out");
    format::extract(
        &cab_path,
        &out,
        &ExtractOptions {
            overwrite: Overwrite::Replace,
            ..Default::default()
        },
        &ctl,
    )
    .unwrap();
    assert_eq!(fs::read(out.join("one.txt")).unwrap(), one);
    assert_eq!(fs::read(out.join("sub/two.bin")).unwrap(), two);

    let err = format::update(
        &cab_path,
        FormatId::Cab,
        &[Change::Remove("one.txt".into())],
        &UpdateOptions::default(),
        &ctl,
    )
    .unwrap_err();
    assert!(matches!(err, Error::NotSupported(_)), "{err}");
}

#[test]
fn self_extracting_archives_read_and_extract() {
    let t = Tree::new();
    let src = sources(&t.root);
    let archive = t.path("payload.7z");
    create(
        &archive,
        FormatId::SevenZip,
        &src,
        CreateOptions {
            level: Some(1),
            ..Default::default()
        },
    )
    .unwrap();
    let stub = t.path("stub.bin");
    fs::write(&stub, b"MZ-fake-stub").unwrap();
    let sfx = t.path("setup.exe");
    airpack_core::sfx::build(&stub, &archive, &sfx).unwrap();

    let payload = airpack_core::sfx::read_payload(&sfx).unwrap().unwrap();
    assert_eq!(payload.offset, b"MZ-fake-stub".len() as u64);
    let info = format::list(&sfx, &OpenOptions::default()).unwrap();
    assert_eq!(info.format, FormatId::SevenZip);
    assert!(info.entries.iter().any(|e| e.path == "files/a.txt"));

    let ctl = JobCtl::new();
    format::test(&sfx, &OpenOptions::default(), Limits::default(), &ctl).unwrap();
    let out = t.path("sfx-out");
    format::extract(
        &sfx,
        &out,
        &ExtractOptions {
            overwrite: Overwrite::Replace,
            ..Default::default()
        },
        &ctl,
    )
    .unwrap();
    assert_eq!(fs::read(out.join("files/a.txt")).unwrap(), b"alpha\n");

    let err = format::update(
        &sfx,
        FormatId::SevenZip,
        &[Change::Remove("files/a.txt".into())],
        &UpdateOptions::default(),
        &ctl,
    )
    .unwrap_err();
    assert!(matches!(err, Error::NotSupported(_)), "{err}");
}

#[test]
fn sevenz_dictionary_solid_and_threads_take_effect() {
    let t = Tree::new();
    let dir = t.path("big");
    fs::create_dir_all(&dir).unwrap();
    let mut x = 0x9e37_79b9u64;
    for i in 0..3 {
        let data: Vec<u8> = (0..2 * 1024 * 1024)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                (x >> 24) as u8
            })
            .collect();
        fs::write(dir.join(format!("f{i}.bin")), data).unwrap();
    }
    let sources: Vec<Source> = (0..3)
        .map(|i| Source {
            path: dir.join(format!("f{i}.bin")),
            name: format!("f{i}.bin"),
            kind: EntryKind::File,
        })
        .collect();

    let archive = t.path("opts.7z");
    create(
        &archive,
        FormatId::SevenZip,
        &sources,
        CreateOptions {
            level: Some(5),
            dictionary: Some(1 << 20),
            solid_block: Some(4 << 20),
            threads: Some(2),
            ..Default::default()
        },
    )
    .unwrap();
    {
        let reader =
            sevenz_rust2::ArchiveReader::open(&archive, sevenz_rust2::Password::empty()).unwrap();
        let info = reader.archive();
        assert_eq!(
            info.blocks.len(),
            2,
            "three 2 MiB files with a 4 MiB solid block make two blocks"
        );
        let coder = info.blocks[0]
            .coders
            .iter()
            .find(|c| c.encoder_method_id() == [0x21])
            .expect("LZMA2 coder");
        let prop = coder.properties()[0];
        let dict = (2 | u32::from(prop & 1)) << (prop / 2 + 11);
        assert_eq!(
            dict,
            1 << 20,
            "the dictionary size is stored in the archive"
        );
    }
    format::test(
        &archive,
        &OpenOptions::default(),
        Limits::default(),
        &JobCtl::new(),
    )
    .unwrap();
    let out = t.path("opts-out");
    format::extract(
        &archive,
        &out,
        &ExtractOptions {
            overwrite: Overwrite::Replace,
            ..Default::default()
        },
        &JobCtl::new(),
    )
    .unwrap();
    for i in 0..3 {
        assert_eq!(
            fs::read(out.join(format!("f{i}.bin"))).unwrap(),
            fs::read(dir.join(format!("f{i}.bin"))).unwrap()
        );
    }

    // A solid block of zero gives every file its own block.
    let separate = t.path("separate.7z");
    create(
        &separate,
        FormatId::SevenZip,
        &sources,
        CreateOptions {
            level: Some(5),
            solid_block: Some(0),
            ..Default::default()
        },
    )
    .unwrap();
    let reader =
        sevenz_rust2::ArchiveReader::open(&separate, sevenz_rust2::Password::empty()).unwrap();
    assert_eq!(reader.archive().blocks.len(), 3);
}

// ---------------------------------------------------------------------------
// CPIO, RPM and iOS package helpers and tests
// ---------------------------------------------------------------------------

fn cpio_pad4(out: &mut Vec<u8>) {
    while !out.len().is_multiple_of(4) {
        out.push(0);
    }
}

#[allow(clippy::too_many_arguments)]
fn push_newc(
    out: &mut Vec<u8>,
    magic: &[u8; 6],
    name: &str,
    mode: u32,
    data: &[u8],
    ino: u32,
    nlink: u32,
    check: u32,
) {
    let namesize = name.len() + 1;
    out.extend_from_slice(magic);
    let fields = [
        ino,
        mode,
        0,
        0,
        nlink,
        1_700_000_000,
        data.len() as u32,
        0,
        0,
        0,
        0,
        namesize as u32,
        check,
    ];
    for value in fields {
        out.extend_from_slice(format!("{value:08x}").as_bytes());
    }
    out.extend_from_slice(name.as_bytes());
    out.push(0);
    cpio_pad4(out);
    out.extend_from_slice(data);
    cpio_pad4(out);
}

fn newc_trailer(out: &mut Vec<u8>, magic: &[u8; 6]) {
    push_newc(out, magic, "TRAILER!!!", 0, b"", 0, 1, 0);
}

fn push_odc(out: &mut Vec<u8>, name: &str, mode: u32, data: &[u8], ino: u32, nlink: u32) {
    let namesize = name.len() + 1;
    out.extend_from_slice(b"070707");
    out.extend_from_slice(format!("{:06o}", 0).as_bytes());
    out.extend_from_slice(format!("{ino:06o}").as_bytes());
    out.extend_from_slice(format!("{mode:06o}").as_bytes());
    out.extend_from_slice(b"000000");
    out.extend_from_slice(b"000000");
    out.extend_from_slice(format!("{nlink:06o}").as_bytes());
    out.extend_from_slice(b"000000");
    out.extend_from_slice(format!("{:011o}", 1_700_000_000u64).as_bytes());
    out.extend_from_slice(format!("{namesize:06o}").as_bytes());
    out.extend_from_slice(format!("{:011o}", data.len()).as_bytes());
    out.extend_from_slice(name.as_bytes());
    out.push(0);
    out.extend_from_slice(data);
}

fn odc_trailer(out: &mut Vec<u8>) {
    push_odc(out, "TRAILER!!!", 0, b"", 0, 1);
}

fn push_bin(
    out: &mut Vec<u8>,
    big_endian: bool,
    name: &str,
    mode: u32,
    data: &[u8],
    ino: u32,
    nlink: u32,
) {
    let namesize = (name.len() + 1) as u16;
    let size = data.len() as u32;
    let words: [u16; 13] = [
        0o70707,
        0,
        ino as u16,
        mode as u16,
        0,
        0,
        nlink as u16,
        0,
        (1_700_000_000u32 >> 16) as u16,
        (1_700_000_000u32 & 0xffff) as u16,
        namesize,
        (size >> 16) as u16,
        (size & 0xffff) as u16,
    ];
    for word in words {
        if big_endian {
            out.extend_from_slice(&word.to_be_bytes());
        } else {
            out.extend_from_slice(&word.to_le_bytes());
        }
    }
    out.extend_from_slice(name.as_bytes());
    out.push(0);
    if !out.len().is_multiple_of(2) {
        out.push(0);
    }
    out.extend_from_slice(data);
    if !out.len().is_multiple_of(2) {
        out.push(0);
    }
}

fn bin_trailer(out: &mut Vec<u8>, big_endian: bool) {
    push_bin(out, big_endian, "TRAILER!!!", 0, b"", 0, 1);
}

fn cpio_sum(data: &[u8]) -> u32 {
    data.iter()
        .fold(0u32, |sum, byte| sum.wrapping_add(u32::from(*byte)))
}

fn sample_cpio() -> Vec<u8> {
    let mut out = Vec::new();
    push_newc(&mut out, b"070701", "./dir", 0o040755, b"", 1, 2, 0);
    push_newc(&mut out, b"070701", "./dir/a.txt", 0o100644, b"", 42, 2, 0);
    push_newc(
        &mut out,
        b"070701",
        "./dir/hard.txt",
        0o100644,
        b"linked\n",
        42,
        2,
        0,
    );
    push_newc(
        &mut out,
        b"070701",
        "./dir/b.txt",
        0o100644,
        b"beta\n",
        7,
        1,
        0,
    );
    push_newc(&mut out, b"070701", "./empty.txt", 0o100644, b"", 8, 1, 0);
    push_newc(
        &mut out,
        b"070701",
        "./link.txt",
        0o120777,
        b"dir/a.txt",
        9,
        1,
        0,
    );
    newc_trailer(&mut out, b"070701");
    out
}

fn gzip_bytes(data: &[u8]) -> Vec<u8> {
    use std::io::Write as _;
    let mut enc = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    enc.write_all(data).unwrap();
    enc.finish().unwrap()
}

fn bzip2_bytes(data: &[u8]) -> Vec<u8> {
    use std::io::Write as _;
    let mut enc = bzip2::write::BzEncoder::new(Vec::new(), bzip2::Compression::default());
    enc.write_all(data).unwrap();
    enc.finish().unwrap()
}

fn xz_bytes(data: &[u8]) -> Vec<u8> {
    use std::io::Write as _;
    let mut enc = liblzma::write::XzEncoder::new(Vec::new(), 1);
    enc.write_all(data).unwrap();
    enc.finish().unwrap()
}

fn zstd_bytes(data: &[u8]) -> Vec<u8> {
    use std::io::Write as _;
    let mut enc = zstd::stream::write::Encoder::new(Vec::new(), 1).unwrap();
    enc.write_all(data).unwrap();
    enc.finish().unwrap()
}

fn hex_bytes(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

type RpmTagSpec = (u32, u32, Vec<u8>, u32);

fn rpm_string_tag(tag: u32, value: &str) -> RpmTagSpec {
    let mut bytes = value.as_bytes().to_vec();
    bytes.push(0);
    (tag, 6, bytes, 1)
}

fn rpm_bin_tag(tag: u32, bytes: &[u8]) -> RpmTagSpec {
    (tag, 7, bytes.to_vec(), bytes.len() as u32)
}

fn build_rpm_header(tags: &[RpmTagSpec]) -> Vec<u8> {
    let mut sorted = tags.to_vec();
    sorted.sort_by_key(|tag| tag.0);
    let mut data = Vec::new();
    let mut index = Vec::new();
    for (tag, kind, bytes, count) in &sorted {
        index.extend_from_slice(&tag.to_be_bytes());
        index.extend_from_slice(&kind.to_be_bytes());
        index.extend_from_slice(&(data.len() as u32).to_be_bytes());
        index.extend_from_slice(&count.to_be_bytes());
        data.extend_from_slice(bytes);
    }
    let mut header = Vec::new();
    header.extend_from_slice(&[0x8e, 0xad, 0xe8, 0x01, 0, 0, 0, 0]);
    header.extend_from_slice(&(sorted.len() as u32).to_be_bytes());
    header.extend_from_slice(&(data.len() as u32).to_be_bytes());
    header.extend_from_slice(&index);
    header.extend_from_slice(&data);
    header
}

fn compress_payload(compressor: &str, payload: &[u8]) -> Vec<u8> {
    match compressor {
        "gzip" => gzip_bytes(payload),
        "bzip2" => bzip2_bytes(payload),
        "xz" => xz_bytes(payload),
        "zstd" => zstd_bytes(payload),
        "none" => payload.to_vec(),
        other => panic!("unknown test compressor {other}"),
    }
}

fn build_rpm(payload: &[u8], compressor: Option<&str>, digests: bool) -> Vec<u8> {
    let mut main_tags = vec![rpm_string_tag(1124, "cpio")];
    if let Some(name) = compressor {
        main_tags.push(rpm_string_tag(1125, name));
    }
    let main_header = build_rpm_header(&main_tags);
    let compressed = match compressor {
        Some(name) if name != "none" => compress_payload(name, payload),
        _ => payload.to_vec(),
    };
    let mut signature_tags = Vec::new();
    if digests {
        let sha1 = hex_bytes(&Sha1::digest(&main_header));
        let sha256 = hex_bytes(&Sha256::digest(&main_header));
        let mut md5_input = main_header.clone();
        md5_input.extend_from_slice(&compressed);
        let md5 = Md5::digest(&md5_input);
        signature_tags.push(rpm_string_tag(269, &sha1));
        signature_tags.push(rpm_string_tag(273, &sha256));
        signature_tags.push(rpm_bin_tag(1004, &md5));
    }
    let signature = build_rpm_header(&signature_tags);
    let mut file = vec![0u8; 96];
    file[..4].copy_from_slice(&[0xed, 0xab, 0xee, 0xdb]);
    file[4] = 3;
    file.extend_from_slice(&signature);
    while !file.len().is_multiple_of(8) {
        file.push(0);
    }
    file.extend_from_slice(&main_header);
    file.extend_from_slice(&compressed);
    file
}

fn synthetic_rpm_payload() -> Vec<u8> {
    let mut out = Vec::new();
    push_newc(
        &mut out,
        b"070701",
        "./hello.txt",
        0o100644,
        b"hello rpm\n",
        1,
        1,
        0,
    );
    push_newc(&mut out, b"070701", "./sub", 0o040755, b"", 2, 2, 0);
    push_newc(
        &mut out,
        b"070701",
        "./sub/data.bin",
        0o100644,
        &[5u8; 37],
        3,
        1,
        0,
    );
    newc_trailer(&mut out, b"070701");
    out
}

#[test]
fn cpio_newc_lists_tests_extracts_and_resolves_hardlinks() {
    let t = Tree::new();
    let archive = t.path("sample.cpio");
    fs::write(&archive, sample_cpio()).unwrap();

    let info = format::list(&archive, &OpenOptions::default()).unwrap();
    assert_eq!(info.format, FormatId::Cpio);
    assert!(
        !info.entries.iter().any(|e| e.path == "link.txt"),
        "symlinks are skipped like the tar backend"
    );
    let a = info.entries.iter().find(|e| e.path == "dir/a.txt").unwrap();
    assert_eq!(a.size, 7, "hard-link placeholder takes the data size");
    assert!(info.entries.iter().any(|e| e.path == "empty.txt"));
    assert!(info.entries.iter().any(|e| e.path == "dir"));

    let ctl = JobCtl::new();
    let tested = format::test(&archive, &OpenOptions::default(), Limits::default(), &ctl).unwrap();
    assert_eq!(tested.files, 4);
    assert_eq!(tested.bytes, 12);

    let out = t.path("cpio-out");
    let report = format::extract(
        &archive,
        &out,
        &ExtractOptions {
            overwrite: Overwrite::Replace,
            ..Default::default()
        },
        &ctl,
    )
    .unwrap();
    assert_eq!(report.files, 4);
    assert_eq!(report.bytes, 19);
    assert_eq!(fs::read(out.join("dir/a.txt")).unwrap(), b"linked\n");
    assert_eq!(fs::read(out.join("dir/hard.txt")).unwrap(), b"linked\n");
    assert_eq!(fs::read(out.join("dir/b.txt")).unwrap(), b"beta\n");
    assert_eq!(fs::read(out.join("empty.txt")).unwrap(), b"");
    assert!(!out.join("link.txt").exists());

    // Selecting only the hard-link placeholder still gets the data entry later.
    let selected = t.path("cpio-selected");
    let mut paths = BTreeSet::new();
    paths.insert("dir/a.txt".to_string());
    let report = format::extract(
        &archive,
        &selected,
        &ExtractOptions {
            selection: Selection::Paths(paths),
            ..Default::default()
        },
        &ctl,
    )
    .unwrap();
    assert_eq!(report.files, 1);
    assert_eq!(fs::read(selected.join("dir/a.txt")).unwrap(), b"linked\n");
    assert!(!selected.join("dir/hard.txt").exists());

    // Flatten mode puts every file directly under the destination.
    let flat = t.path("cpio-flat");
    format::extract(
        &archive,
        &flat,
        &ExtractOptions {
            overwrite: Overwrite::Replace,
            flatten: true,
            ..Default::default()
        },
        &ctl,
    )
    .unwrap();
    assert_eq!(fs::read(flat.join("a.txt")).unwrap(), b"linked\n");
    assert_eq!(fs::read(flat.join("b.txt")).unwrap(), b"beta\n");

    // A later entry overwriting the data file must not change what a pending hard link gets.
    let mut stale = Vec::new();
    push_newc(&mut stale, b"070701", "a.txt", 0o100644, b"hello", 42, 2, 0);
    push_newc(&mut stale, b"070701", "a.txt", 0o100644, b"OTHER", 99, 1, 0);
    push_newc(&mut stale, b"070701", "b.txt", 0o100644, b"", 42, 2, 0);
    newc_trailer(&mut stale, b"070701");
    let stale_path = t.path("stale.cpio");
    fs::write(&stale_path, stale).unwrap();
    let stale_out = t.path("stale-out");
    format::extract(
        &stale_path,
        &stale_out,
        &ExtractOptions {
            overwrite: Overwrite::Replace,
            ..Default::default()
        },
        &ctl,
    )
    .unwrap();
    assert_eq!(fs::read(stale_out.join("a.txt")).unwrap(), b"OTHER");
    assert_eq!(fs::read(stale_out.join("b.txt")).unwrap(), b"hello");

    // The data entry can also come before the selected placeholder.
    let mut data_first = Vec::new();
    push_newc(
        &mut data_first,
        b"070701",
        "data.txt",
        0o100644,
        b"first",
        7,
        2,
        0,
    );
    push_newc(
        &mut data_first,
        b"070701",
        "placeholder.txt",
        0o100644,
        b"",
        7,
        2,
        0,
    );
    newc_trailer(&mut data_first, b"070701");
    let data_first_path = t.path("data-first.cpio");
    fs::write(&data_first_path, data_first).unwrap();
    let mut only_placeholder = BTreeSet::new();
    only_placeholder.insert("placeholder.txt".to_string());
    let data_first_out = t.path("data-first-out");
    format::extract(
        &data_first_path,
        &data_first_out,
        &ExtractOptions {
            overwrite: Overwrite::Replace,
            selection: Selection::Paths(only_placeholder),
            ..Default::default()
        },
        &ctl,
    )
    .unwrap();
    assert_eq!(
        fs::read(data_first_out.join("placeholder.txt")).unwrap(),
        b"first"
    );
    assert!(!data_first_out.join("data.txt").exists());

    let err = format::update(
        &archive,
        FormatId::Cpio,
        &[Change::Remove("empty.txt".into())],
        &UpdateOptions::default(),
        &ctl,
    )
    .unwrap_err();
    assert!(matches!(err, Error::NotSupported(_)), "{err}");
    let err = create(
        &t.path("made.cpio"),
        FormatId::Cpio,
        &sources(&t.root),
        CreateOptions::default(),
    )
    .unwrap_err();
    assert!(matches!(err, Error::NotSupported(_)), "{err}");
}

#[test]
fn cpio_crc_odc_and_binary_variants_work() {
    let t = Tree::new();
    let ctl = JobCtl::new();

    let data = b"abc";
    let mut crc_archive = Vec::new();
    push_newc(
        &mut crc_archive,
        b"070702",
        "a.txt",
        0o100644,
        data,
        1,
        1,
        cpio_sum(data),
    );
    push_newc(
        &mut crc_archive,
        b"070702",
        "link.txt",
        0o120777,
        b"a.txt",
        2,
        1,
        0,
    );
    push_newc(&mut crc_archive, b"070702", "TRAILER!!!", 0, b"", 0, 1, 0);
    let crc_path = t.path("crc.cpio");
    fs::write(&crc_path, &crc_archive).unwrap();
    format::test(&crc_path, &OpenOptions::default(), Limits::default(), &ctl).unwrap();
    let out = t.path("crc-out");
    let report = format::extract(
        &crc_path,
        &out,
        &ExtractOptions {
            overwrite: Overwrite::Replace,
            ..Default::default()
        },
        &ctl,
    )
    .unwrap();
    assert_eq!(report.files, 1);
    assert_eq!(fs::read(out.join("a.txt")).unwrap(), data);

    let mut bad_crc = Vec::new();
    push_newc(&mut bad_crc, b"070702", "a.txt", 0o100644, data, 1, 1, 7);
    push_newc(&mut bad_crc, b"070702", "TRAILER!!!", 0, b"", 0, 1, 0);
    let bad_path = t.path("bad-crc.cpio");
    fs::write(&bad_path, bad_crc).unwrap();
    let err =
        format::test(&bad_path, &OpenOptions::default(), Limits::default(), &ctl).unwrap_err();
    assert!(matches!(err, Error::Corrupt(_)), "{err}");

    let mut odc = Vec::new();
    push_odc(&mut odc, "dir", 0o040755, b"", 1, 2);
    push_odc(&mut odc, "dir/a", 0o100644, b"hello\n", 5, 2);
    push_odc(&mut odc, "dir/b", 0o100644, b"hello\n", 5, 2);
    odc_trailer(&mut odc);
    let odc_path = t.path("odc.cpio");
    fs::write(&odc_path, odc).unwrap();
    let info = format::list(&odc_path, &OpenOptions::default()).unwrap();
    assert_eq!(info.format, FormatId::Cpio);
    assert!(
        info.entries
            .iter()
            .any(|e| e.path == "dir/a" && e.size == 6)
    );
    let out = t.path("odc-out");
    format::extract(
        &odc_path,
        &out,
        &ExtractOptions {
            overwrite: Overwrite::Replace,
            ..Default::default()
        },
        &ctl,
    )
    .unwrap();
    assert_eq!(fs::read(out.join("dir/a")).unwrap(), b"hello\n");
    assert_eq!(fs::read(out.join("dir/b")).unwrap(), b"hello\n");
    format::test(&odc_path, &OpenOptions::default(), Limits::default(), &ctl).unwrap();

    for big_endian in [false, true] {
        let mut bin = Vec::new();
        push_bin(&mut bin, big_endian, "dir", 0o040755, b"", 1, 2);
        push_bin(
            &mut bin,
            big_endian,
            "dir/a.txt",
            0o100644,
            b"binary\n",
            2,
            1,
        );
        bin_trailer(&mut bin, big_endian);
        let path = t.path(if big_endian {
            "bin-be.cpio"
        } else {
            "bin-le.cpio"
        });
        fs::write(&path, bin).unwrap();
        let info = format::list(&path, &OpenOptions::default()).unwrap();
        assert_eq!(info.format, FormatId::Cpio);
        assert!(
            info.entries
                .iter()
                .any(|e| e.path == "dir/a.txt" && e.size == 7)
        );
        let out = t.path(if big_endian {
            "bin-be-out"
        } else {
            "bin-le-out"
        });
        format::extract(
            &path,
            &out,
            &ExtractOptions {
                overwrite: Overwrite::Replace,
                ..Default::default()
            },
            &ctl,
        )
        .unwrap();
        assert_eq!(fs::read(out.join("dir/a.txt")).unwrap(), b"binary\n");
        format::test(&path, &OpenOptions::default(), Limits::default(), &ctl).unwrap();
    }
}

#[test]
fn compressed_cpio_variants_and_content_sniffing() {
    let t = Tree::new();
    let ctl = JobCtl::new();
    let raw = sample_cpio();
    type Compress = fn(&[u8]) -> Vec<u8>;
    let cases: [(&str, FormatId, Compress); 4] = [
        ("a.cpio.gz", FormatId::CpioGz, gzip_bytes),
        ("a.cpio.bz2", FormatId::CpioBz2, bzip2_bytes),
        ("a.cpio.xz", FormatId::CpioXz, xz_bytes),
        ("a.cpio.zst", FormatId::CpioZstd, zstd_bytes),
    ];
    for (name, expected, compress) in cases {
        let path = t.path(name);
        let mut compressed = compress(&raw);
        // Images are often padded to a block boundary after the compressed stream.
        compressed.extend_from_slice(&[0u8; 512]);
        fs::write(&path, compressed).unwrap();
        let info = format::list(&path, &OpenOptions::default()).unwrap();
        assert_eq!(info.format, expected, "{name}");
        assert!(info.entries.iter().any(|e| e.path == "dir/a.txt"), "{name}");
        format::test(&path, &OpenOptions::default(), Limits::default(), &ctl).unwrap();
        let out = t.path(&format!("out-{name}"));
        format::extract(
            &path,
            &out,
            &ExtractOptions {
                overwrite: Overwrite::Replace,
                ..Default::default()
            },
            &ctl,
        )
        .unwrap();
        assert_eq!(
            fs::read(out.join("dir/a.txt")).unwrap(),
            b"linked\n",
            "{name}"
        );
    }

    // A gzip stream with a .gz name is still recognized as CPIO by its contents.
    let sniffed = t.path("mystery.gz");
    fs::write(&sniffed, gzip_bytes(&raw)).unwrap();
    let info = format::list(&sniffed, &OpenOptions::default()).unwrap();
    assert_eq!(info.format, FormatId::CpioGz);
    assert!(info.entries.iter().any(|e| e.path == "dir/b.txt"));
}

#[test]
fn concatenated_cpio_and_initramfs_tails_are_read() {
    let t = Tree::new();
    let ctl = JobCtl::new();

    let mut first = Vec::new();
    push_newc(
        &mut first,
        b"070701",
        "early.txt",
        0o100644,
        b"early\n",
        1,
        1,
        0,
    );
    newc_trailer(&mut first, b"070701");
    let mut second = Vec::new();
    push_newc(
        &mut second,
        b"070701",
        "main.txt",
        0o100644,
        b"main\n",
        2,
        1,
        0,
    );
    newc_trailer(&mut second, b"070701");

    let mut plain = first.clone();
    plain.extend_from_slice(&[0u8; 12]);
    plain.extend_from_slice(&second);
    let plain_path = t.path("concat.cpio");
    fs::write(&plain_path, &plain).unwrap();
    let info = format::list(&plain_path, &OpenOptions::default()).unwrap();
    assert!(info.entries.iter().any(|e| e.path == "early.txt"));
    assert!(info.entries.iter().any(|e| e.path == "main.txt"));
    let out = t.path("concat-out");
    format::extract(
        &plain_path,
        &out,
        &ExtractOptions {
            overwrite: Overwrite::Replace,
            ..Default::default()
        },
        &ctl,
    )
    .unwrap();
    assert_eq!(fs::read(out.join("early.txt")).unwrap(), b"early\n");
    assert_eq!(fs::read(out.join("main.txt")).unwrap(), b"main\n");

    // Ubuntu-style initramfs: an uncompressed early cpio followed by a zstd-compressed cpio.
    let mut initramfs = first;
    initramfs.extend_from_slice(&zstd_bytes(&second));
    let initrd_path = t.path("initrd.cpio");
    fs::write(&initrd_path, &initramfs).unwrap();
    let info = format::list(&initrd_path, &OpenOptions::default()).unwrap();
    assert_eq!(info.format, FormatId::Cpio);
    assert!(info.entries.iter().any(|e| e.path == "early.txt"));
    assert!(info.entries.iter().any(|e| e.path == "main.txt"));
    format::test(
        &initrd_path,
        &OpenOptions::default(),
        Limits::default(),
        &ctl,
    )
    .unwrap();
    let out = t.path("initrd-out");
    format::extract(
        &initrd_path,
        &out,
        &ExtractOptions {
            overwrite: Overwrite::Replace,
            ..Default::default()
        },
        &ctl,
    )
    .unwrap();
    assert_eq!(fs::read(out.join("early.txt")).unwrap(), b"early\n");
    assert_eq!(fs::read(out.join("main.txt")).unwrap(), b"main\n");

    // A compressed stream whose second CPIO header starts right before a 64 KiB buffer
    // boundary must still be recognized.
    let mut early = Vec::new();
    push_newc(
        &mut early,
        b"070701",
        "early.txt",
        0o100644,
        b"early\n",
        1,
        1,
        0,
    );
    newc_trailer(&mut early, b"070701");
    let mut main_cpio = Vec::new();
    push_newc(
        &mut main_cpio,
        b"070701",
        "main.txt",
        0o100644,
        b"main\n",
        2,
        1,
        0,
    );
    newc_trailer(&mut main_cpio, b"070701");
    let mut boundary = early;
    boundary.resize(65534, 0);
    boundary.extend_from_slice(&main_cpio);
    let boundary_path = t.path("boundary.cpio.gz");
    fs::write(&boundary_path, gzip_bytes(&boundary)).unwrap();
    let info = format::list(&boundary_path, &OpenOptions::default()).unwrap();
    assert_eq!(info.format, FormatId::CpioGz);
    assert!(info.entries.iter().any(|e| e.path == "early.txt"));
    assert!(info.entries.iter().any(|e| e.path == "main.txt"));
    format::test(
        &boundary_path,
        &OpenOptions::default(),
        Limits::default(),
        &ctl,
    )
    .unwrap();
}

#[test]
fn cpio_refuses_unsafe_paths_and_bad_input() {
    let t = Tree::new();
    let ctl = JobCtl::new();
    let mut archive = Vec::new();
    push_newc(
        &mut archive,
        b"070701",
        "../evil.txt",
        0o100644,
        b"evil",
        1,
        1,
        0,
    );
    push_newc(
        &mut archive,
        b"070701",
        "/abs.txt",
        0o100644,
        b"abs",
        2,
        1,
        0,
    );
    push_newc(&mut archive, b"070701", "ok.txt", 0o100644, b"ok", 3, 1, 0);
    newc_trailer(&mut archive, b"070701");
    let path = t.path("unsafe.cpio");
    fs::write(&path, &archive).unwrap();
    let out = t.path("unsafe-out");
    let report = format::extract(
        &path,
        &out,
        &ExtractOptions {
            overwrite: Overwrite::Replace,
            ..Default::default()
        },
        &ctl,
    )
    .unwrap();
    assert!(report.unsafe_entries.contains(&"../evil.txt".to_string()));
    assert!(report.unsafe_entries.contains(&"/abs.txt".to_string()));
    assert!(!t.path("evil.txt").exists());
    assert!(!out.join("abs.txt").exists());
    assert_eq!(fs::read(out.join("ok.txt")).unwrap(), b"ok");

    // Missing trailer, truncated data and an embedded NUL in a name are corrupt.
    let missing = t.path("missing-trailer.cpio");
    let cut = archive[..archive.len() - 124].to_vec();
    fs::write(&missing, cut).unwrap();
    let err = format::list(&missing, &OpenOptions::default()).unwrap_err();
    assert!(matches!(err, Error::Corrupt(_)), "{err}");

    let truncated = t.path("truncated.cpio");
    fs::write(&truncated, &archive[..archive.len() - 130]).unwrap();
    let err = format::list(&truncated, &OpenOptions::default()).unwrap_err();
    assert!(matches!(err, Error::Corrupt(_)), "{err}");

    let mut embedded = Vec::new();
    push_newc(
        &mut embedded,
        b"070701",
        "a\0b.txt",
        0o100644,
        b"x",
        1,
        1,
        0,
    );
    newc_trailer(&mut embedded, b"070701");
    let embedded_path = t.path("embedded-nul.cpio");
    fs::write(&embedded_path, embedded).unwrap();
    let err = format::list(&embedded_path, &OpenOptions::default()).unwrap_err();
    assert!(matches!(err, Error::Corrupt(_)), "{err}");

    // Exuberant zero padding after the trailer is refused instead of decompressed forever.
    let mut padded = sample_cpio();
    padded.extend_from_slice(&vec![0u8; 128 * 1024]);
    let padded_path = t.path("padded.cpio.gz");
    fs::write(&padded_path, gzip_bytes(&padded)).unwrap();
    let err = format::test(
        &padded_path,
        &OpenOptions::default(),
        Limits {
            max_ratio: 10,
            ..Limits::default()
        },
        &ctl,
    )
    .unwrap_err();
    assert!(matches!(err, Error::LimitExceeded(_)), "{err}");

    // The trailer record itself must not declare data.
    let mut trailer_data = Vec::new();
    push_newc(&mut trailer_data, b"070701", "TRAILER!!!", 0, b"x", 0, 1, 0);
    let trailer_path = t.path("trailer-data.cpio");
    fs::write(&trailer_path, trailer_data).unwrap();
    let err = format::list(&trailer_path, &OpenOptions::default()).unwrap_err();
    assert!(matches!(err, Error::Corrupt(_)), "{err}");

    let err = format::extract(
        &path,
        &t.path("small"),
        &ExtractOptions {
            limits: Limits {
                max_total_size: 1,
                ..Limits::default()
            },
            ..Default::default()
        },
        &ctl,
    )
    .unwrap_err();
    assert!(matches!(err, Error::LimitExceeded(_)), "{err}");

    let cancel = JobCtl::new();
    cancel.cancel();
    let err = format::extract(
        &path,
        &t.path("cancelled"),
        &ExtractOptions::default(),
        &cancel,
    )
    .unwrap_err();
    assert!(matches!(err, Error::Cancelled), "{err}");
}

#[test]
fn rpm_v4_and_v6_fixtures_list_test_extract_and_refuse_updates() {
    let ctl = JobCtl::new();
    for fixture in ["hello-v4.rpm", "hello-v6.rpm", "hello-v6-raw.rpm"] {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(fixture);
        let info = format::list(&path, &OpenOptions::default()).unwrap();
        assert_eq!(info.format, FormatId::Rpm, "{fixture}");
        let b = info
            .entries
            .iter()
            .find(|e| e.path == "usr/share/hello/b.txt")
            .unwrap();
        assert_eq!(b.size, 7, "{fixture}");
        let a = info
            .entries
            .iter()
            .find(|e| e.path == "usr/share/hello/dir/a.txt")
            .unwrap();
        let hard = info
            .entries
            .iter()
            .find(|e| e.path == "usr/share/hello/dir/hard.txt")
            .unwrap();
        assert_eq!(a.size, 12, "{fixture}");
        assert_eq!(hard.size, 12, "{fixture}");
        assert!(
            !info.entries.iter().any(|e| e.path.ends_with("link.txt")),
            "{fixture}"
        );

        let tested = format::test(&path, &OpenOptions::default(), Limits::default(), &ctl).unwrap();
        assert_eq!(tested.files, 4, "{fixture}");

        let t = Tree::new();
        let out = t.path("rpm-out");
        let report = format::extract(
            &path,
            &out,
            &ExtractOptions {
                overwrite: Overwrite::Replace,
                ..Default::default()
            },
            &ctl,
        )
        .unwrap();
        assert_eq!(report.files, 4, "{fixture}");
        assert_eq!(report.dirs, 3, "{fixture}");
        assert_eq!(report.bytes, 31, "{fixture}");
        assert_eq!(
            fs::read(out.join("usr/share/hello/b.txt")).unwrap(),
            b"second\n"
        );
        assert_eq!(
            fs::read(out.join("usr/share/hello/dir/a.txt")).unwrap(),
            b"hello world\n"
        );
        assert_eq!(
            fs::read(out.join("usr/share/hello/dir/hard.txt")).unwrap(),
            b"hello world\n"
        );
        assert_eq!(
            fs::read(out.join("usr/share/hello/empty.txt")).unwrap(),
            b""
        );

        let err = format::update(
            &path,
            FormatId::Rpm,
            &[Change::Remove("usr/share/hello/b.txt".into())],
            &UpdateOptions::default(),
            &ctl,
        )
        .unwrap_err();
        assert!(matches!(err, Error::NotSupported(_)), "{fixture}: {err}");
    }
}

#[test]
fn rpm_synthetic_payloads_compression_digests_and_empty_payloads() {
    let t = Tree::new();
    let ctl = JobCtl::new();
    let payload = synthetic_rpm_payload();

    for compressor in ["none", "gzip", "bzip2", "xz", "zstd"] {
        let bytes = build_rpm(&payload, Some(compressor), true);
        let path = t.path(&format!("synth-{compressor}.rpm"));
        fs::write(&path, bytes).unwrap();
        let info = format::list(&path, &OpenOptions::default()).unwrap();
        assert_eq!(info.format, FormatId::Rpm, "{compressor}");
        assert!(info.entries.iter().any(|e| e.path == "hello.txt"));
        assert!(
            info.entries
                .iter()
                .any(|e| e.path == "sub/data.bin" && e.size == 37)
        );
        let tested = format::test(&path, &OpenOptions::default(), Limits::default(), &ctl).unwrap();
        assert_eq!(tested.files, 2, "{compressor}");
        let out = t.path(&format!("synth-out-{compressor}"));
        format::extract(
            &path,
            &out,
            &ExtractOptions {
                overwrite: Overwrite::Replace,
                ..Default::default()
            },
            &ctl,
        )
        .unwrap();
        assert_eq!(fs::read(out.join("hello.txt")).unwrap(), b"hello rpm\n");
        assert_eq!(fs::read(out.join("sub/data.bin")).unwrap(), vec![5u8; 37]);
    }

    // A missing compressor tag is resolved from the payload magic.
    let no_tag = build_rpm(&payload, None, true);
    let no_tag_path = t.path("synth-notag.rpm");
    fs::write(&no_tag_path, no_tag).unwrap();
    format::test(
        &no_tag_path,
        &OpenOptions::default(),
        Limits::default(),
        &ctl,
    )
    .unwrap();

    // Flipping a payload byte is caught by the signature MD5.
    let raw_bytes = build_rpm(&payload, Some("none"), true);
    let mut corrupt = raw_bytes.clone();
    let last = corrupt.len() - 5;
    corrupt[last] ^= 0xff;
    let corrupt_path = t.path("synth-corrupt.rpm");
    fs::write(&corrupt_path, corrupt).unwrap();
    let err = format::test(
        &corrupt_path,
        &OpenOptions::default(),
        Limits::default(),
        &ctl,
    )
    .unwrap_err();
    assert!(matches!(err, Error::Corrupt(_)), "{err}");

    // A wrong header digest is rejected too.
    let main_header =
        build_rpm_header(&[rpm_string_tag(1124, "cpio"), rpm_string_tag(1125, "gzip")]);
    let signature = build_rpm_header(&[rpm_string_tag(273, &"0".repeat(64))]);
    let mut rebuilt = vec![0u8; 96];
    rebuilt[..4].copy_from_slice(&[0xed, 0xab, 0xee, 0xdb]);
    rebuilt[4] = 4;
    rebuilt.extend_from_slice(&signature);
    while !rebuilt.len().is_multiple_of(8) {
        rebuilt.push(0);
    }
    rebuilt.extend_from_slice(&main_header);
    rebuilt.extend_from_slice(&gzip_bytes(&payload));
    let wrong_digest = rebuilt;
    let wrong_path = t.path("synth-bad-digest.rpm");
    fs::write(&wrong_path, wrong_digest).unwrap();
    let err = format::test(
        &wrong_path,
        &OpenOptions::default(),
        Limits::default(),
        &ctl,
    )
    .unwrap_err();
    assert!(matches!(err, Error::Corrupt(_)), "{err}");

    // Header-only packages have an empty payload.
    let empty = build_rpm(b"", Some("none"), true);
    let empty_path = t.path("synth-empty.rpm");
    fs::write(&empty_path, empty).unwrap();
    let info = format::list(&empty_path, &OpenOptions::default()).unwrap();
    assert!(info.entries.is_empty());
    let tested = format::test(
        &empty_path,
        &OpenOptions::default(),
        Limits::default(),
        &ctl,
    )
    .unwrap();
    assert_eq!(tested.files, 0);
    let out = t.path("empty-out");
    let report = format::extract(&empty_path, &out, &ExtractOptions::default(), &ctl).unwrap();
    assert_eq!(report.files, 0);

    // RPM 6 writes a trailer-only cpio for a package without files.
    let mut trailer_only = Vec::new();
    newc_trailer(&mut trailer_only, b"070701");
    let trailer_rpm = build_rpm(&trailer_only, Some("zstd"), true);
    let trailer_path = t.path("synth-trailer-only.rpm");
    fs::write(&trailer_path, trailer_rpm).unwrap();
    let info = format::list(&trailer_path, &OpenOptions::default()).unwrap();
    assert!(info.entries.is_empty());
    format::test(
        &trailer_path,
        &OpenOptions::default(),
        Limits::default(),
        &ctl,
    )
    .unwrap();

    // RPM accepts 070702 headers but ignores the checksum field (as rpm itself does).
    let mut crc_payload = synthetic_rpm_payload();
    let mut start = 0;
    while let Some(pos) = crc_payload[start..]
        .windows(6)
        .position(|window| window == b"070701")
    {
        let at = start + pos;
        crc_payload[at..at + 6].copy_from_slice(b"070702");
        start = at + 6;
    }
    let crc_rpm = build_rpm(&crc_payload, Some("xz"), true);
    let crc_rpm_path = t.path("synth-crc-payload.rpm");
    fs::write(&crc_rpm_path, crc_rpm).unwrap();
    format::test(
        &crc_rpm_path,
        &OpenOptions::default(),
        Limits::default(),
        &ctl,
    )
    .unwrap();

    let drpm = t.path("delta.rpm");
    fs::write(&drpm, b"drpm-not-really").unwrap();
    let err = format::list(&drpm, &OpenOptions::default()).unwrap_err();
    assert!(matches!(err, Error::NotSupported(_)), "{err}");
}

#[test]
fn ios_zip_packages_are_supported() {
    let t = Tree::new();
    let ctl = JobCtl::new();
    for (name, entries) in [
        (
            "Demo.ipa",
            vec![
                ("Payload/Demo.app/Info.plist", b"<plist/>".as_slice()),
                ("Payload/Demo.app/Demo", b"\xcf\xfa\xed\xfe".as_slice()),
            ],
        ),
        (
            "firmware.ipsw",
            vec![
                ("BuildManifest.plist", b"<plist/>".as_slice()),
                ("Firmware/dfu/iBEC.im4p", b"IM4P".as_slice()),
                ("Restore.plist", b"<plist/>".as_slice()),
            ],
        ),
    ] {
        let path = t.path(name);
        {
            let file = fs::File::create(&path).unwrap();
            let mut zip = zip::ZipWriter::new(file);
            let opts: zip::write::SimpleFileOptions = zip::write::SimpleFileOptions::default();
            for (entry, data) in &entries {
                zip.start_file(*entry, opts).unwrap();
                zip.write_all(data).unwrap();
            }
            zip.finish().unwrap();
        }
        assert_eq!(
            airpack_core::detect::by_suffix(Path::new(name)),
            Some(FormatId::Zip)
        );
        let info = format::list(&path, &OpenOptions::default()).unwrap();
        assert_eq!(info.format, FormatId::Zip, "{name}");
        for (entry, _) in &entries {
            assert!(info.entries.iter().any(|e| e.path == *entry), "{name}");
        }
        format::test(&path, &OpenOptions::default(), Limits::default(), &ctl).unwrap();
        let out = t.path(&format!("out-{name}"));
        format::extract(
            &path,
            &out,
            &ExtractOptions {
                overwrite: Overwrite::Replace,
                ..Default::default()
            },
            &ctl,
        )
        .unwrap();
        let (first, data) = &entries[0];
        assert_eq!(fs::read(out.join(first)).unwrap(), *data, "{name}");
    }
}

#[test]
fn detection_recognizes_new_formats_and_rejects_false_binary_magic() {
    use airpack_core::detect;
    assert_eq!(
        detect::by_magic(&[0xed, 0xab, 0xee, 0xdb]),
        Some(FormatId::Rpm)
    );
    assert_eq!(detect::by_magic(b"070701"), Some(FormatId::Cpio));
    assert_eq!(detect::by_magic(b"070702"), Some(FormatId::Cpio));
    assert_eq!(detect::by_magic(b"070707"), Some(FormatId::Cpio));
    assert_eq!(detect::by_magic(&[0xc7, 0x71]), Some(FormatId::Cpio));
    assert_eq!(detect::by_magic(&[0x71, 0xc7]), Some(FormatId::Cpio));
    // A valid binary CPIO mode word passes; random bytes after the magic do not.
    assert_eq!(
        detect::by_magic(&[0xc7, 0x71, 0, 0, 1, 0, 0xed, 0x41]),
        Some(FormatId::Cpio)
    );
    assert_eq!(
        detect::by_magic(&[0xc7, 0x71, 0, 0, 1, 0, 0x12, 0x34]),
        None
    );
    for (name, expected) in [
        ("a.rpm", Some(FormatId::Rpm)),
        ("a.cpio", Some(FormatId::Cpio)),
        ("a.cpio.gz", Some(FormatId::CpioGz)),
        ("a.cpio.bz2", Some(FormatId::CpioBz2)),
        ("a.cpio.xz", Some(FormatId::CpioXz)),
        ("a.cpio.zst", Some(FormatId::CpioZstd)),
        ("a.ipa", Some(FormatId::Zip)),
        ("a.ipsw", Some(FormatId::Zip)),
    ] {
        assert_eq!(detect::by_suffix(Path::new(name)), expected, "{name}");
    }

    // A tar archive whose first entry name begins with the CPIO magic is still a tar.
    let t = Tree::new();
    let tar_path = t.path("numbered.tar");
    {
        let mut builder = tar::Builder::new(Vec::new());
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Regular);
        header.set_mode(0o644);
        header.set_size(1);
        header.set_cksum();
        builder
            .append_data(&mut header, "070701.txt", b"x".as_slice())
            .unwrap();
        fs::write(&tar_path, builder.into_inner().unwrap()).unwrap();
    }
    let info = format::list(&tar_path, &OpenOptions::default()).unwrap();
    assert_eq!(info.format, FormatId::Tar);
    assert!(info.entries.iter().any(|e| e.path == "070701.txt"));
}

#[test]
fn format_names_and_capabilities_cover_new_formats() {
    for (format, name) in [
        (FormatId::Rpm, "rpm"),
        (FormatId::Cpio, "cpio"),
        (FormatId::CpioGz, "cpio.gz"),
        (FormatId::CpioBz2, "cpio.bz2"),
        (FormatId::CpioXz, "cpio.xz"),
        (FormatId::CpioZstd, "cpio.zst"),
    ] {
        assert_eq!(format.name(), name);
        assert!(!format.can_create());
        assert!(!format.capabilities().levels);
    }
    assert_eq!(FormatId::Rpm.suffix(), ".rpm");
    assert_eq!(FormatId::CpioGz.suffix(), ".cpio.gz");
}
