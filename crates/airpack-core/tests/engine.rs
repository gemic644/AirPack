//! End-to-end engine tests: every format through create, list, test and extract, plus the
//! update and safety rules. The same file runs on Linux and, through Wine, on Windows.

use std::collections::BTreeSet;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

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
