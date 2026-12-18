//! End-to-end engine tests: every format through create, list, test and extract, plus the
//! update and safety rules. The same file runs on Linux and, through Wine, on Windows.

use std::collections::BTreeSet;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use md5::Md5;
use sha1::Sha1;
use sha2::{Digest, Sha256};

use airpack_core::format::{
    self, Change, CreateOptions, ExtractOptions, Method, OpenOptions, Selection, Source,
    UpdateOptions,
};
use airpack_core::job::JobCtl;
use airpack_core::limits::Limits;
use airpack_core::model::EntryKind;
use airpack_core::safety::Overwrite;
use airpack_core::time::{self, Civil};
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
fn updating_a_folder_renames_or_removes_its_own_entry() {
    for (format_id, name) in [
        (FormatId::Zip, "folders.zip"),
        (FormatId::SevenZip, "folders.7z"),
        (FormatId::Tar, "folders.tar"),
    ] {
        let t = Tree::new();
        let archive = t.path(name);
        create(
            &archive,
            format_id,
            &sources(&t.root),
            CreateOptions::default(),
        )
        .unwrap();
        let ctl = JobCtl::new();
        let names = |archive: &Path| -> Vec<String> {
            format::list(archive, &OpenOptions::default())
                .unwrap()
                .entries
                .iter()
                .map(|e| e.path.trim_end_matches('/').to_string())
                .collect()
        };

        // The folder's own entry is renamed, and keeps its name as a folder.
        format::update(
            &archive,
            format_id,
            &[Change::Rename {
                from: "files".into(),
                to: "renamed".into(),
            }],
            &UpdateOptions::default(),
            &ctl,
        )
        .unwrap_or_else(|e| panic!("{name}: rename folder: {e}"));
        let info = format::list(&archive, &OpenOptions::default()).unwrap();
        assert!(
            info.entries.iter().any(
                |e| e.path.trim_end_matches('/') == "renamed" && e.kind == EntryKind::Directory
            ),
            "{name}: the folder entry is renamed: {:?}",
            names(&archive)
        );
        assert!(!names(&archive).iter().any(|p| p == "files"), "{name}");
        // What lies under the folder keeps its own names.
        assert!(names(&archive).iter().any(|p| p == "files/a.txt"), "{name}");

        // Removing the folder's own entry leaves the entries under it, and only that one.
        format::update(
            &archive,
            format_id,
            &[Change::Remove("renamed".into())],
            &UpdateOptions::default(),
            &ctl,
        )
        .unwrap_or_else(|e| panic!("{name}: remove folder entry: {e}"));
        let left = names(&archive);
        assert!(!left.iter().any(|p| p == "renamed"), "{name}: {left:?}");
        assert!(left.iter().any(|p| p == "files/a.txt"), "{name}: {left:?}");
        assert!(
            left.iter().any(|p| p == "files/sub/b.bin"),
            "{name}: {left:?}"
        );
        format::test(&archive, &OpenOptions::default(), Limits::default(), &ctl).unwrap();
    }
}

#[test]
fn updating_a_folder_with_everything_under_it_moves_or_removes_it_all() {
    for (format_id, name) in [
        (FormatId::Zip, "tree.zip"),
        (FormatId::SevenZip, "tree.7z"),
        (FormatId::Tar, "tree.tar"),
    ] {
        let t = Tree::new();
        let archive = t.path(name);
        create(
            &archive,
            format_id,
            &sources(&t.root),
            CreateOptions::default(),
        )
        .unwrap();
        let ctl = JobCtl::new();
        let listed = |archive: &Path| format::list(archive, &OpenOptions::default()).unwrap();
        let before = listed(&archive);
        assert!(before.entries.len() >= 5, "{name}");

        // One change for each entry under the folder, as a file manager sends when a folder
        // is renamed.
        let (from, to) = ("files", "moved");
        let moves: Vec<Change> = before
            .entries
            .iter()
            .filter_map(|e| {
                let path = e.path.trim_end_matches('/');
                if path == from {
                    Some(Change::Rename {
                        from: path.into(),
                        to: to.into(),
                    })
                } else {
                    path.strip_prefix("files/").map(|rest| Change::Rename {
                        from: path.into(),
                        to: format!("{to}/{rest}"),
                    })
                }
            })
            .collect();
        assert_eq!(moves.len(), before.entries.len(), "{name}");
        format::update(&archive, format_id, &moves, &UpdateOptions::default(), &ctl)
            .unwrap_or_else(|e| panic!("{name}: rename folder with contents: {e}"));
        let moved: Vec<String> = listed(&archive)
            .entries
            .iter()
            .map(|e| e.path.trim_end_matches('/').to_string())
            .collect();
        assert!(
            moved.iter().all(|p| !p.starts_with("files")),
            "{name}: {moved:?}"
        );
        assert!(moved.iter().any(|p| p == "moved"), "{name}: {moved:?}");
        assert!(
            moved.iter().any(|p| p == "moved/sub/b.bin"),
            "{name}: {moved:?}"
        );
        assert_eq!(moved.len(), before.entries.len(), "{name}: {moved:?}");
        format::test(&archive, &OpenOptions::default(), Limits::default(), &ctl).unwrap();

        // The same for removal: nothing under the folder is left behind.
        let removes: Vec<Change> = listed(&archive)
            .entries
            .iter()
            .map(|e| Change::Remove(e.path.trim_end_matches('/').to_string()))
            .collect();
        format::update(
            &archive,
            format_id,
            &removes,
            &UpdateOptions::default(),
            &ctl,
        )
        .unwrap_or_else(|e| panic!("{name}: remove folder with contents: {e}"));
        assert!(listed(&archive).entries.is_empty(), "{name}");
    }
}

#[test]
fn updating_a_tar_whose_folder_names_end_with_a_slash() {
    // GNU tar writes folder entries as "src/dir/". The update plan names folders without the
    // slash, and has to meet them either way.
    let t = Tree::new();
    let archive = t.path("slashed.tar");
    {
        let file = fs::File::create(&archive).unwrap();
        let mut builder = tar::Builder::new(file);
        for name in ["src/", "src/sub/"] {
            let mut header = tar::Header::new_gnu();
            header.set_entry_type(tar::EntryType::Directory);
            header.set_size(0);
            header.set_mode(0o755);
            header.set_mtime(1_700_000_000);
            builder
                .append_data(&mut header, name, std::io::empty())
                .unwrap();
        }
        builder
            .append_path_with_name(t.root.join("files/a.txt"), "src/a.txt")
            .unwrap();
        builder
            .append_path_with_name(t.root.join("files/sub/b.bin"), "src/sub/b.bin")
            .unwrap();
        builder.finish().unwrap();
    }
    let ctl = JobCtl::new();
    let listed = |archive: &Path| format::list(archive, &OpenOptions::default()).unwrap();
    let names = |archive: &Path| -> Vec<String> {
        listed(archive)
            .entries
            .iter()
            .map(|e| e.path.clone())
            .collect()
    };
    assert!(
        names(&archive).contains(&"src/".to_string()),
        "the folder entry is stored with its slash: {:?}",
        names(&archive)
    );

    format::update(
        &archive,
        FormatId::Tar,
        &[
            Change::Rename {
                from: "src/sub".into(),
                to: "src/moved".into(),
            },
            Change::Rename {
                from: "src/sub/b.bin".into(),
                to: "src/moved/b.bin".into(),
            },
        ],
        &UpdateOptions::default(),
        &ctl,
    )
    .unwrap();
    let after = names(&archive);
    assert!(after.contains(&"src/moved/".to_string()), "{after:?}");
    assert!(after.contains(&"src/moved/b.bin".to_string()), "{after:?}");
    assert!(!after.iter().any(|n| n.starts_with("src/sub")), "{after:?}");

    format::update(
        &archive,
        FormatId::Tar,
        &[
            Change::Remove("src/moved".into()),
            Change::Remove("src/moved/b.bin".into()),
        ],
        &UpdateOptions::default(),
        &ctl,
    )
    .unwrap();
    let after = names(&archive);
    assert!(
        !after.iter().any(|n| n.starts_with("src/moved")),
        "{after:?}"
    );
    assert!(after.contains(&"src/a.txt".to_string()), "{after:?}");
    format::test(&archive, &OpenOptions::default(), Limits::default(), &ctl).unwrap();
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
    assert!(info.entries[0].mtime.is_some(), "rar entry time");
    assert!(info.entries[0].mtime_zone_known, "RAR 5 time is UTC");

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
    let iso_entry = info
        .entries
        .iter()
        .find(|e| e.path == "A/B/C/1")
        .expect("ISO entry");
    assert!(iso_entry.mtime.is_some(), "iso entry time");
    assert!(iso_entry.mtime_zone_known, "iso time has a zone");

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
    for entry in &info.entries {
        assert!(entry.mtime.is_some(), "cab entry time");
        assert!(!entry.mtime_zone_known, "cab time is a local wall clock");
    }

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

fn fixed_time(secs: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(secs)
}

fn set_mtime(path: &Path, time: SystemTime) {
    let file = fs::OpenOptions::new().write(true).open(path).unwrap();
    file.set_modified(time).unwrap();
}

fn entry_seconds(entry: &airpack_core::Entry) -> i64 {
    let mtime = entry.mtime.expect("entry has a modification time");
    time::unix_seconds(mtime).expect("modification time is after the epoch")
}

#[test]
fn created_archives_report_source_mtime() {
    const SOURCE_SECS: u64 = 1_709_164_800; // 2024-02-29 00:00:00 UTC
    let t = Tree::new();
    let root = t.path("mtime");
    fs::create_dir_all(&root).unwrap();
    let file = root.join("fixed.txt");
    fs::write(&file, b"time\n").unwrap();
    set_mtime(&file, fixed_time(SOURCE_SECS));
    let source = Source {
        path: file,
        name: "fixed.txt".into(),
        kind: EntryKind::File,
    };

    for (format_id, name, tolerance) in [
        (FormatId::SevenZip, "time.7z", 0i64),
        (FormatId::Tar, "time.tar", 1),
        (FormatId::Zip, "time.zip", 2),
    ] {
        let archive = root.join(name);
        create(
            &archive,
            format_id,
            std::slice::from_ref(&source),
            CreateOptions {
                level: Some(1),
                ..Default::default()
            },
        )
        .unwrap();
        let info = format::list(&archive, &OpenOptions::default()).unwrap();
        let entry = info
            .entries
            .iter()
            .find(|e| e.path == "fixed.txt")
            .expect("entry listed");
        assert!(entry.mtime_zone_known, "{name}: zone must be known");
        let diff = (entry_seconds(entry) - SOURCE_SECS as i64).abs();
        assert!(diff <= tolerance, "{name}: time differs by {diff}s");
        assert_eq!(
            time::civil(entry.mtime.unwrap(), entry.mtime_zone_known),
            Some(Civil::local(SOURCE_SECS as i64)),
            "{name}: civil time"
        );
    }

    // The DOS field carries the source's local wall clock, which is what Windows displays.
    let zip_file = fs::File::open(root.join("time.zip")).unwrap();
    let mut zip = zip::ZipArchive::new(zip_file).unwrap();
    let raw = zip.by_index_raw(0).unwrap();
    let dos = raw.last_modified().expect("DOS timestamp");
    let dos = Civil {
        year: i32::from(dos.year()),
        month: u32::from(dos.month()),
        day: u32::from(dos.day()),
        hour: u32::from(dos.hour()),
        minute: u32::from(dos.minute()),
        second: u32::from(dos.second()),
    };
    let local = Civil::local(SOURCE_SECS as i64);
    let expected = Civil {
        second: local.second - local.second % 2,
        ..local
    };
    assert_eq!(dos, expected, "zip DOS field must be the local wall clock");
}

#[test]
fn update_keeps_old_entry_mtime_and_sets_new_entry_mtime() {
    const FIRST_SECS: u64 = 1_709_164_800;
    const SECOND_SECS: u64 = 1_600_000_000;
    for (format_id, suffix, tolerance) in [
        (FormatId::SevenZip, ".7z", 0i64),
        (FormatId::Tar, ".tar", 1),
        (FormatId::Zip, ".zip", 2),
    ] {
        let t = Tree::new();
        let first_path = t.path("first.txt");
        fs::write(&first_path, b"first\n").unwrap();
        set_mtime(&first_path, fixed_time(FIRST_SECS));
        let second_path = t.path("second.txt");
        fs::write(&second_path, b"second\n").unwrap();
        set_mtime(&second_path, fixed_time(SECOND_SECS));
        let archive = t.path(&format!("updated{suffix}"));
        create(
            &archive,
            format_id,
            &[Source {
                path: first_path,
                name: "first.txt".into(),
                kind: EntryKind::File,
            }],
            CreateOptions {
                level: Some(1),
                ..Default::default()
            },
        )
        .unwrap();
        let before = format::list(&archive, &OpenOptions::default()).unwrap();
        let before_first = before
            .entries
            .iter()
            .find(|e| e.path == "first.txt")
            .expect("first entry before update");
        assert!(
            (entry_seconds(before_first) - FIRST_SECS as i64).abs() <= tolerance,
            "{format_id:?}: initial time"
        );

        format::update(
            &archive,
            format_id,
            &[Change::Add(Source {
                path: second_path,
                name: "second.txt".into(),
                kind: EntryKind::File,
            })],
            &UpdateOptions::default(),
            &JobCtl::new(),
        )
        .unwrap();

        let info = format::list(&archive, &OpenOptions::default()).unwrap();
        let first = info
            .entries
            .iter()
            .find(|e| e.path == "first.txt")
            .expect("first entry after update");
        let second = info
            .entries
            .iter()
            .find(|e| e.path == "second.txt")
            .expect("second entry after update");
        assert_eq!(
            entry_seconds(first),
            entry_seconds(before_first),
            "{format_id:?}: untouched entry changed time"
        );
        assert!(first.mtime_zone_known, "{format_id:?}: first zone");
        assert!(
            (entry_seconds(second) - SECOND_SECS as i64).abs() <= tolerance,
            "{format_id:?}: second entry time"
        );
        assert!(second.mtime_zone_known, "{format_id:?}: second zone");
    }
}

#[test]
fn zip_listing_prefers_ntfs_then_extended_timestamp_then_dos() {
    let t = Tree::new();
    let archive = t.path("times.zip");
    let dos = zip::DateTime::from_date_and_time(2001, 2, 3, 4, 5, 6).unwrap();
    {
        let file = fs::File::create(&archive).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        zip.start_file("dos.txt", zip::write::SimpleFileOptions::DEFAULT)
            .unwrap();
        zip.write_all(b"x").unwrap();
        let ext = zip::write::SimpleFileOptions::default()
            .last_modified_time(dos)
            .with_extended_timestamp(Some(1_700_000_000), None, None)
            .unwrap();
        zip.start_file("ext.txt", ext).unwrap();
        zip.write_all(b"x").unwrap();
        let ntfs_time = (1_600_000_000u64 + 11_644_473_600) * 10_000_000;
        let ntfs = zip::write::SimpleFileOptions::default()
            .last_modified_time(dos)
            .with_extended_timestamp(Some(1_700_000_000), None, None)
            .unwrap()
            .with_ntfs_times(ntfs_time, 0, 0)
            .unwrap();
        zip.start_file("ntfs.txt", ntfs).unwrap();
        zip.write_all(b"x").unwrap();
        zip.finish().unwrap();
    }
    let info = format::list(&archive, &OpenOptions::default()).unwrap();
    let dos_entry = info
        .entries
        .iter()
        .find(|e| e.path == "dos.txt")
        .expect("dos entry");
    assert!(!dos_entry.mtime_zone_known);
    assert_eq!(entry_seconds(dos_entry), 315_532_800); // 1980-01-01 00:00:00
    let ext_entry = info
        .entries
        .iter()
        .find(|e| e.path == "ext.txt")
        .expect("ext entry");
    assert!(ext_entry.mtime_zone_known);
    assert_eq!(entry_seconds(ext_entry), 1_700_000_000);
    let ntfs_entry = info
        .entries
        .iter()
        .find(|e| e.path == "ntfs.txt")
        .expect("ntfs entry");
    assert!(ntfs_entry.mtime_zone_known);
    assert_eq!(entry_seconds(ntfs_entry), 1_600_000_000);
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

// ---------------------------------------------------------------------------
// Regression tests for the reviewed engine defects
// ---------------------------------------------------------------------------

fn system_time_from_secs(secs: i64) -> SystemTime {
    if secs >= 0 {
        fixed_time(secs as u64)
    } else {
        UNIX_EPOCH
            .checked_sub(Duration::from_secs(secs.unsigned_abs()))
            .expect("time is representable")
    }
}

fn append_raw_tar<W: Write>(
    builder: &mut tar::Builder<W>,
    name: &str,
    kind: tar::EntryType,
    data: &[u8],
) {
    let mut header = tar::Header::new_gnu();
    header.set_entry_type(kind);
    header.set_size(data.len() as u64);
    header.set_mode(0o755);
    header.set_mtime(1_700_000_000);
    let raw = header.as_mut_bytes();
    raw[..name.len()].copy_from_slice(name.as_bytes());
    header.set_cksum();
    builder.append(&header, data).unwrap();
}

fn set_raw_tar_mtime(header: &mut tar::Header, secs: i64) {
    let field = header.as_mut_bytes().get_mut(136..148).unwrap();
    let mut value = i128::from(secs);
    for slot in field.iter_mut().rev() {
        *slot = (value & 0xFF) as u8;
        value >>= 8;
    }
    field[0] |= 0x80;
}

fn iso_record(name: &[u8], extent: u32, size: u32, flags: u8, date: [u8; 7]) -> Vec<u8> {
    let mut record = Vec::new();
    record.push(0);
    record.push(0);
    record.extend_from_slice(&extent.to_le_bytes());
    record.extend_from_slice(&extent.to_be_bytes());
    record.extend_from_slice(&size.to_le_bytes());
    record.extend_from_slice(&size.to_be_bytes());
    record.extend_from_slice(&date);
    record.push(flags);
    record.push(0);
    record.push(0);
    record.extend_from_slice(&1u16.to_le_bytes());
    record.extend_from_slice(&1u16.to_be_bytes());
    record.push(name.len() as u8);
    record.extend_from_slice(name);
    if record.len() % 2 == 1 {
        record.push(0);
    }
    let length = record.len() as u8;
    record[0] = length;
    record
}

fn minimal_iso(date: [u8; 7]) -> Vec<u8> {
    let sector = 2048usize;
    let mut image = vec![0u8; 22 * sector];
    let pvd_start = 16 * sector;
    let pvd = &mut image[pvd_start..pvd_start + sector];
    pvd[0] = 1;
    pvd[1..6].copy_from_slice(b"CD001");
    pvd[6] = 1;
    pvd[128..130].copy_from_slice(&2048u16.to_le_bytes());
    pvd[130..132].copy_from_slice(&2048u16.to_be_bytes());
    let root = iso_record(&[0], 20, sector as u32, 2, [124, 1, 1, 0, 0, 0, 0]);
    pvd[156..156 + root.len()].copy_from_slice(&root);
    let term_start = 17 * sector;
    let term = &mut image[term_start..term_start + sector];
    term[0] = 255;
    term[1..6].copy_from_slice(b"CD001");
    term[6] = 1;
    let dir_start = 20 * sector;
    let mut pos = dir_start;
    for record in [
        iso_record(&[0], 20, sector as u32, 2, [124, 1, 1, 0, 0, 0, 0]),
        iso_record(&[1], 20, sector as u32, 2, [124, 1, 1, 0, 0, 0, 0]),
        iso_record(b"A.TXT;1", 21, 3, 0, date),
    ] {
        image[pos..pos + record.len()].copy_from_slice(&record);
        pos += record.len();
    }
    let data_start = 21 * sector;
    image[data_start..data_start + 3].copy_from_slice(b"abc");
    image
}

#[test]
fn tar_root_entry_does_not_break_listing_or_updates() {
    let t = Tree::new();
    let archive = t.path("rooted.tar");
    {
        let file = fs::File::create(&archive).unwrap();
        let mut builder = tar::Builder::new(file);
        append_raw_tar(&mut builder, "./", tar::EntryType::Directory, b"");
        append_raw_tar(&mut builder, "./a.txt", tar::EntryType::Regular, b"alpha\n");
        append_raw_tar(&mut builder, "./sub/", tar::EntryType::Directory, b"");
        append_raw_tar(
            &mut builder,
            "./sub/b.txt",
            tar::EntryType::Regular,
            b"beta\n",
        );
        builder.finish().unwrap();
    }
    let ctl = JobCtl::new();
    let info = format::list(&archive, &OpenOptions::default()).unwrap();
    assert!(
        info.entries
            .iter()
            .all(|e| !e.path.trim_matches('/').is_empty()),
        "no entry may have an empty name: {:?}",
        info.entries.iter().map(|e| &e.path).collect::<Vec<_>>()
    );
    assert!(info.entries.iter().any(|e| e.path == "a.txt"));
    assert!(info.entries.iter().any(|e| e.path == "sub/b.txt"));

    let new_file = t.path("new.txt");
    fs::write(&new_file, b"gamma\n").unwrap();
    format::update(
        &archive,
        FormatId::Tar,
        &[
            Change::Add(Source {
                path: new_file,
                name: "new.txt".into(),
                kind: EntryKind::File,
            }),
            Change::Rename {
                from: "sub".into(),
                to: "moved".into(),
            },
            Change::Rename {
                from: "sub/b.txt".into(),
                to: "moved/b.txt".into(),
            },
        ],
        &UpdateOptions::default(),
        &ctl,
    )
    .unwrap();
    let after = format::list(&archive, &OpenOptions::default()).unwrap();
    let names: Vec<&str> = after.entries.iter().map(|e| e.path.as_str()).collect();
    assert!(names.contains(&"a.txt"), "{names:?}");
    assert!(names.contains(&"moved/b.txt"), "{names:?}");
    assert!(names.contains(&"new.txt"), "{names:?}");
    assert!(!names.iter().any(|n| n.starts_with("sub")), "{names:?}");
    format::test(&archive, &OpenOptions::default(), Limits::default(), &ctl).unwrap();
}

#[test]
fn renaming_a_folder_without_its_own_entry_ignores_the_missing_source() {
    let t = Tree::new();
    let archive = t.path("nofolder.zip");
    create(
        &archive,
        FormatId::Zip,
        &[Source {
            path: t.path("files/a.txt"),
            name: "a/b.txt".into(),
            kind: EntryKind::File,
        }],
        CreateOptions::default(),
    )
    .unwrap();
    let ctl = JobCtl::new();
    let report = format::update(
        &archive,
        FormatId::Zip,
        &[
            Change::Rename {
                from: "a".into(),
                to: "c".into(),
            },
            Change::Rename {
                from: "a/b.txt".into(),
                to: "c/b.txt".into(),
            },
        ],
        &UpdateOptions::default(),
        &ctl,
    )
    .unwrap();
    assert_eq!(report.renamed, 1, "{report:?}");
    assert_eq!(report.added, 0, "{report:?}");
    assert_eq!(report.removed, 0, "{report:?}");
    assert_eq!(report.replaced, 0, "{report:?}");
    assert_eq!(report.entries, 1, "{report:?}");
    let info = format::list(&archive, &OpenOptions::default()).unwrap();
    assert_eq!(info.entries.len(), 1);
    assert_eq!(info.entries[0].path, "c/b.txt");

    let report = format::update(
        &archive,
        FormatId::Zip,
        &[Change::Rename {
            from: "ghost".into(),
            to: "x".into(),
        }],
        &UpdateOptions::default(),
        &ctl,
    )
    .unwrap();
    assert_eq!(report.renamed, 0, "{report:?}");
    assert_eq!(report.entries, 1, "{report:?}");
    format::test(&archive, &OpenOptions::default(), Limits::default(), &ctl).unwrap();
}

#[test]
fn sevenz_update_matches_directory_names_with_trailing_slashes() {
    let t = Tree::new();
    let archive = t.path("slashed.7z");
    {
        let mut writer = sevenz_rust2::ArchiveWriter::create(&archive).unwrap();
        writer.set_encrypt_header(false);
        writer
            .push_archive_entry(
                sevenz_rust2::ArchiveEntry::new_directory("dir/"),
                None::<fs::File>,
            )
            .unwrap();
        let file = fs::File::open(t.path("files/a.txt")).unwrap();
        writer
            .push_archive_entry(
                sevenz_rust2::ArchiveEntry::new_file("dir/a.txt"),
                Some(file),
            )
            .unwrap();
        writer.finish().unwrap();
    }
    let ctl = JobCtl::new();
    let before = format::list(&archive, &OpenOptions::default()).unwrap();
    assert!(
        before
            .entries
            .iter()
            .any(|e| e.path == "dir/" && e.kind == EntryKind::Directory),
        "{:?}",
        before.entries.iter().map(|e| &e.path).collect::<Vec<_>>()
    );

    format::update(
        &archive,
        FormatId::SevenZip,
        &[Change::Rename {
            from: "dir".into(),
            to: "moved".into(),
        }],
        &UpdateOptions::default(),
        &ctl,
    )
    .unwrap();
    let after = format::list(&archive, &OpenOptions::default()).unwrap();
    assert!(
        after
            .entries
            .iter()
            .any(|e| e.path == "moved" && e.kind == EntryKind::Directory),
        "{:?}",
        after.entries.iter().map(|e| &e.path).collect::<Vec<_>>()
    );
    assert!(
        !after
            .entries
            .iter()
            .any(|e| e.path.trim_end_matches('/') == "dir" && e.kind == EntryKind::Directory)
    );
    assert!(after.entries.iter().any(|e| e.path == "dir/a.txt"));

    format::update(
        &archive,
        FormatId::SevenZip,
        &[Change::Remove("moved".into())],
        &UpdateOptions::default(),
        &ctl,
    )
    .unwrap();
    let after = format::list(&archive, &OpenOptions::default()).unwrap();
    assert!(!after.entries.iter().any(|e| e.path == "moved"));
    assert!(after.entries.iter().any(|e| e.path == "dir/a.txt"));
    format::test(&archive, &OpenOptions::default(), Limits::default(), &ctl).unwrap();
}

#[test]
fn sevenz_update_preserves_encrypted_header_and_content() {
    let t = Tree::new();
    let archive = t.path("mhe.7z");
    create(
        &archive,
        FormatId::SevenZip,
        &sources(&t.root),
        CreateOptions {
            password: Some("secret".into()),
            encrypt_names: true,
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

    let err = format::list(&archive, &OpenOptions::default()).unwrap_err();
    assert!(matches!(err, Error::PasswordRequired), "{err}");
    let info = format::list(
        &archive,
        &OpenOptions {
            password: Some("secret".into()),
        },
    )
    .unwrap();
    assert!(info.entries.iter().any(|e| e.path == "new.txt"));
    assert!(info.entries.iter().any(|e| e.path == "files/a.txt"));
    let out = t.path("out");
    format::extract(
        &archive,
        &out,
        &ExtractOptions {
            password: Some("secret".into()),
            overwrite: Overwrite::Replace,
            ..Default::default()
        },
        &ctl,
    )
    .unwrap();
    assert_eq!(fs::read(out.join("new.txt")).unwrap(), b"gamma\n");
}

#[test]
fn sevenz_update_keeps_directory_only_encrypted_archive_encrypted() {
    let t = Tree::new();
    let archive = t.path("empty-enc.7z");
    let empty_file = t.path("empty.txt");
    fs::write(&empty_file, b"").unwrap();
    create(
        &archive,
        FormatId::SevenZip,
        &[
            Source {
                path: t.path("files/empty_dir"),
                name: "empty_dir".into(),
                kind: EntryKind::Directory,
            },
            Source {
                path: empty_file,
                name: "empty.txt".into(),
                kind: EntryKind::File,
            },
        ],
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
    let err = format::list(&archive, &OpenOptions::default()).unwrap_err();
    assert!(matches!(err, Error::PasswordRequired), "{err}");
    let info = format::list(
        &archive,
        &OpenOptions {
            password: Some("secret".into()),
        },
    )
    .unwrap();
    assert!(info.entries.iter().any(|e| e.path == "new.txt"));
    assert!(info.entries.iter().any(|e| e.path == "empty_dir"));
    assert!(info.entries.iter().any(|e| e.path == "empty.txt"));
    let out = t.path("out");
    format::extract(
        &archive,
        &out,
        &ExtractOptions {
            password: Some("secret".into()),
            overwrite: Overwrite::Replace,
            ..Default::default()
        },
        &ctl,
    )
    .unwrap();
    assert_eq!(fs::read(out.join("new.txt")).unwrap(), b"gamma\n");

    let reader =
        sevenz_rust2::ArchiveReader::open(&archive, sevenz_rust2::Password::from("secret"))
            .unwrap();
    assert!(
        reader.archive().blocks.iter().any(|b| b
            .coders
            .iter()
            .any(|c| c.encoder_method_id() == [0x06, 0xF1, 0x07, 0x01])),
        "the updated content must still be encrypted"
    );
}

#[test]
fn selected_empty_folder_is_created_with_either_slash_spelling() {
    let t = Tree::new();
    let ctl = JobCtl::new();
    let mut selected = BTreeSet::new();
    selected.insert("empty".to_string());

    let zip_path = t.path("empty.zip");
    create(
        &zip_path,
        FormatId::Zip,
        &[Source {
            path: t.path("files/empty_dir"),
            name: "empty".into(),
            kind: EntryKind::Directory,
        }],
        CreateOptions::default(),
    )
    .unwrap();
    let zip_out = t.path("zip-out");
    let report = format::extract(
        &zip_path,
        &zip_out,
        &ExtractOptions {
            selection: Selection::Paths(selected.clone()),
            ..Default::default()
        },
        &ctl,
    )
    .unwrap();
    assert_eq!(report.dirs, 1);
    assert!(zip_out.join("empty").is_dir());

    let tar_path = t.path("empty.tar");
    {
        let file = fs::File::create(&tar_path).unwrap();
        let mut builder = tar::Builder::new(file);
        append_raw_tar(&mut builder, "empty/", tar::EntryType::Directory, b"");
        builder.finish().unwrap();
    }
    let tar_out = t.path("tar-out");
    let report = format::extract(
        &tar_path,
        &tar_out,
        &ExtractOptions {
            selection: Selection::Paths(selected),
            ..Default::default()
        },
        &ctl,
    )
    .unwrap();
    assert_eq!(report.dirs, 1);
    assert!(tar_out.join("empty").is_dir());
}

#[test]
fn pre_epoch_mtime_survives_tar_and_zip() {
    let t = Tree::new();
    let source_path = t.path("old.txt");
    fs::write(&source_path, b"old\n").unwrap();
    let secs: i64 = -86_400;
    set_mtime(&source_path, system_time_from_secs(secs));
    let source = Source {
        path: source_path,
        name: "old.txt".into(),
        kind: EntryKind::File,
    };
    for (format_id, archive_name) in [(FormatId::Tar, "old.tar"), (FormatId::Zip, "old.zip")] {
        let archive = t.path(archive_name);
        create(
            &archive,
            format_id,
            std::slice::from_ref(&source),
            CreateOptions {
                level: Some(1),
                ..Default::default()
            },
        )
        .unwrap();
        let info = format::list(&archive, &OpenOptions::default()).unwrap();
        let entry = info
            .entries
            .iter()
            .find(|e| e.path == "old.txt")
            .expect("entry listed");
        assert!(entry.mtime_zone_known, "{archive_name}: zone known");
        assert_eq!(entry_seconds(entry), secs, "{archive_name}: seconds");
        assert_eq!(
            time::civil(entry.mtime.unwrap(), false),
            Some(Civil::from_unix(secs)),
            "{archive_name}: civil"
        );
    }
}

#[test]
fn zip_listing_reads_signed_extended_timestamp_and_ignores_zero_ntfs() {
    let t = Tree::new();
    let archive = t.path("times.zip");
    let dos = zip::DateTime::from_date_and_time(2001, 2, 3, 4, 5, 6).unwrap();
    let negative = u32::from_ne_bytes((-86_400i32).to_ne_bytes());
    {
        let file = fs::File::create(&archive).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        let opts = zip::write::SimpleFileOptions::default()
            .last_modified_time(dos)
            .with_extended_timestamp(Some(negative), None, None)
            .unwrap();
        zip.start_file("neg.txt", opts).unwrap();
        zip.write_all(b"x").unwrap();
        let opts = zip::write::SimpleFileOptions::default()
            .last_modified_time(dos)
            .with_extended_timestamp(Some(1_700_000_000), None, None)
            .unwrap()
            .with_ntfs_times(0, 0, 0)
            .unwrap();
        zip.start_file("ntfs0.txt", opts).unwrap();
        zip.write_all(b"x").unwrap();
        let opts = zip::write::SimpleFileOptions::default()
            .last_modified_time(dos)
            .with_ntfs_times(0, 0, 0)
            .unwrap();
        zip.start_file("ntfs0dos.txt", opts).unwrap();
        zip.write_all(b"x").unwrap();
        zip.finish().unwrap();
    }
    let info = format::list(&archive, &OpenOptions::default()).unwrap();
    let neg = info.entries.iter().find(|e| e.path == "neg.txt").unwrap();
    assert!(neg.mtime_zone_known);
    assert_eq!(entry_seconds(neg), -86_400);
    let ntfs0 = info.entries.iter().find(|e| e.path == "ntfs0.txt").unwrap();
    assert!(ntfs0.mtime_zone_known);
    assert_eq!(entry_seconds(ntfs0), 1_700_000_000);
    let ntfs0dos = info
        .entries
        .iter()
        .find(|e| e.path == "ntfs0dos.txt")
        .unwrap();
    assert!(!ntfs0dos.mtime_zone_known);
    let expected_dos = Civil {
        year: 2001,
        month: 2,
        day: 3,
        hour: 4,
        minute: 5,
        second: 6,
    }
    .to_unix();
    assert_eq!(entry_seconds(ntfs0dos), expected_dos);
}

#[test]
fn iso_fixture_uses_signed_gmt_offset_and_impossible_dates_are_ignored() {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/test.iso");
    let info = format::list(&fixture, &OpenOptions::default()).unwrap();
    let entry = info
        .entries
        .iter()
        .find(|e| e.path == "A/B/C/1")
        .expect("ISO entry");
    assert!(entry.mtime_zone_known);
    assert_eq!(entry_seconds(entry), 1_521_581_040);

    let t = Tree::new();
    let good = t.path("good.iso");
    fs::write(&good, minimal_iso([118, 3, 20, 14, 24, 0, 0xE4])).unwrap();
    let info = format::list(&good, &OpenOptions::default()).unwrap();
    let entry = info
        .entries
        .iter()
        .find(|e| e.path == "A.TXT")
        .expect("synthetic ISO entry");
    assert!(entry.mtime_zone_known);
    assert_eq!(entry_seconds(entry), 1_521_581_040);

    for (label, date) in [
        ("month", [118, 13, 20, 14, 24, 0, 0]),
        ("day", [118, 2, 30, 14, 24, 0, 0]),
        ("hour", [118, 3, 20, 24, 24, 0, 0]),
        ("offset", [118, 3, 20, 14, 24, 0, 0x80u8]),
    ] {
        let archive = t.path(&format!("bad-{label}.iso"));
        fs::write(&archive, minimal_iso(date)).unwrap();
        let info = format::list(&archive, &OpenOptions::default()).unwrap();
        let entry = info
            .entries
            .iter()
            .find(|e| e.path == "A.TXT")
            .expect("synthetic ISO entry");
        assert!(
            entry.mtime.is_none(),
            "{label}: impossible date must be ignored"
        );
        assert!(!entry.mtime_zone_known, "{label}: no zone without a date");
    }
}

#[test]
fn tar_reads_pax_and_negative_base256_mtime() {
    let t = Tree::new();
    let archive = t.path("times.tar");
    {
        let file = fs::File::create(&archive).unwrap();
        let mut builder = tar::Builder::new(file);
        builder
            .append_pax_extensions([("mtime", b"1700000000.25".as_slice())])
            .unwrap();
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Regular);
        header.set_mode(0o644);
        header.set_size(4);
        header.set_mtime(123);
        builder
            .append_data(&mut header, "pax.txt", b"pax\n".as_slice())
            .unwrap();

        builder
            .append_pax_extensions([("mtime", b"-1.25".as_slice())])
            .unwrap();
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Regular);
        header.set_mode(0o644);
        header.set_size(4);
        header.set_mtime(0);
        builder
            .append_data(&mut header, "paxneg.txt", b"neg\n".as_slice())
            .unwrap();

        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Regular);
        header.set_mode(0o644);
        header.set_size(4);
        set_raw_tar_mtime(&mut header, -86_400);
        builder
            .append_data(&mut header, "neg.txt", b"old\n".as_slice())
            .unwrap();
        builder.finish().unwrap();
    }
    let info = format::list(&archive, &OpenOptions::default()).unwrap();
    let pax = info.entries.iter().find(|e| e.path == "pax.txt").unwrap();
    assert!(pax.mtime_zone_known);
    assert_eq!(
        pax.mtime.unwrap().duration_since(UNIX_EPOCH).unwrap(),
        Duration::new(1_700_000_000, 250_000_000)
    );
    let paxneg = info
        .entries
        .iter()
        .find(|e| e.path == "paxneg.txt")
        .unwrap();
    assert!(paxneg.mtime_zone_known);
    assert_eq!(
        UNIX_EPOCH.duration_since(paxneg.mtime.unwrap()).unwrap(),
        Duration::new(1, 250_000_000)
    );
    let neg = info.entries.iter().find(|e| e.path == "neg.txt").unwrap();
    assert!(neg.mtime_zone_known);
    assert_eq!(entry_seconds(neg), -86_400);
}

#[test]
fn tar_update_keeps_pax_records_and_updates_pax_path_on_rename() {
    let t = Tree::new();
    let archive = t.path("pax-update.tar");
    {
        let file = fs::File::create(&archive).unwrap();
        let mut builder = tar::Builder::new(file);
        builder
            .append_pax_extensions([
                ("mtime", b"1700000000.25".as_slice()),
                ("SCHILY.xattr.user.note", b"kept".as_slice()),
            ])
            .unwrap();
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Regular);
        header.set_mode(0o644);
        header.set_size(5);
        header.set_mtime(123);
        builder
            .append_data(&mut header, "old.txt", b"alpha".as_slice())
            .unwrap();

        builder
            .append_pax_extensions([("path", b"long/from-pax.txt".as_slice())])
            .unwrap();
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Regular);
        header.set_mode(0o644);
        header.set_size(4);
        header.set_mtime(0);
        builder
            .append_data(&mut header, "short.txt", b"pax\n".as_slice())
            .unwrap();
        builder.finish().unwrap();
    }
    let new_file = t.path("new.txt");
    fs::write(&new_file, b"gamma\n").unwrap();
    let ctl = JobCtl::new();
    format::update(
        &archive,
        FormatId::Tar,
        &[
            Change::Rename {
                from: "old.txt".into(),
                to: "renamed.txt".into(),
            },
            Change::Rename {
                from: "long/from-pax.txt".into(),
                to: "moved/pax.txt".into(),
            },
            Change::Add(Source {
                path: new_file,
                name: "new.txt".into(),
                kind: EntryKind::File,
            }),
        ],
        &UpdateOptions::default(),
        &ctl,
    )
    .unwrap();
    let info = format::list(&archive, &OpenOptions::default()).unwrap();
    let names: Vec<&str> = info.entries.iter().map(|e| e.path.as_str()).collect();
    assert!(names.contains(&"renamed.txt"), "{names:?}");
    assert!(names.contains(&"moved/pax.txt"), "{names:?}");
    assert!(names.contains(&"new.txt"), "{names:?}");
    assert!(!names.contains(&"old.txt"), "{names:?}");
    assert!(!names.contains(&"long/from-pax.txt"), "{names:?}");
    let renamed = info
        .entries
        .iter()
        .find(|e| e.path == "renamed.txt")
        .unwrap();
    assert_eq!(
        renamed.mtime.unwrap().duration_since(UNIX_EPOCH).unwrap(),
        Duration::new(1_700_000_000, 250_000_000)
    );

    let mut reader = tar::Archive::new(fs::File::open(&archive).unwrap());
    let mut found_note = false;
    for entry in reader.entries().unwrap() {
        let mut entry = entry.unwrap();
        if entry.path().unwrap() == Path::new("renamed.txt") {
            let extensions = entry.pax_extensions().unwrap().expect("pax records");
            for ext in extensions {
                let ext = ext.unwrap();
                if ext.key_bytes() == b"SCHILY.xattr.user.note" {
                    assert_eq!(ext.value_bytes(), b"kept");
                    found_note = true;
                }
            }
        }
    }
    assert!(found_note, "custom PAX record must survive the update");
}

#[test]
fn zip_writing_clamps_dos_time_and_keeps_true_time_in_extra_field() {
    let t = Tree::new();
    let source_path = t.path("time-source.txt");
    fs::write(&source_path, b"time\n").unwrap();
    let cases = [
        (86_400i64, 1980u16),
        (
            Civil {
                year: 2100,
                month: 1,
                day: 1,
                hour: 0,
                minute: 0,
                second: 0,
            }
            .to_unix(),
            2100,
        ),
        (
            Civil {
                year: 2200,
                month: 1,
                day: 2,
                hour: 3,
                minute: 4,
                second: 5,
            }
            .to_unix(),
            2107,
        ),
    ];
    for (index, (secs, expected_dos_year)) in cases.into_iter().enumerate() {
        set_mtime(&source_path, system_time_from_secs(secs));
        let archive = t.path(&format!("clamped-{index}.zip"));
        create(
            &archive,
            FormatId::Zip,
            &[Source {
                path: source_path.clone(),
                name: "time.txt".into(),
                kind: EntryKind::File,
            }],
            CreateOptions::default(),
        )
        .unwrap();
        let info = format::list(&archive, &OpenOptions::default()).unwrap();
        let entry = info.entries.iter().find(|e| e.path == "time.txt").unwrap();
        assert!(entry.mtime_zone_known, "secs {secs}");
        assert_eq!(entry_seconds(entry), secs, "secs {secs}");
        let file = fs::File::open(&archive).unwrap();
        let mut zip = zip::ZipArchive::new(file).unwrap();
        let raw = zip.by_index_raw(0).unwrap();
        let dos = raw.last_modified().expect("DOS time");
        assert_eq!(
            dos.year(),
            expected_dos_year,
            "secs {secs}: DOS field must be clamped, not now"
        );
        if expected_dos_year == 2107 {
            assert_eq!(dos.month(), 12);
            assert_eq!(dos.day(), 31);
        }
    }
}

#[test]
fn zip_update_keeps_invalid_dos_time() {
    let t = Tree::new();
    let archive = t.path("invalid-dos.zip");
    {
        let file = fs::File::create(&archive).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        zip.start_file("untouched.txt", zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(b"data").unwrap();
        zip.finish().unwrap();
    }
    let (local, central) = {
        let mut zip = zip::ZipArchive::new(fs::File::open(&archive).unwrap()).unwrap();
        let entry = zip.by_index_raw(0).unwrap();
        (
            entry.header_start() as usize,
            entry.central_header_start() as usize,
        )
    };
    let mut bytes = fs::read(&archive).unwrap();
    bytes[local + 10..local + 14].fill(0);
    bytes[central + 12..central + 16].fill(0);
    fs::write(&archive, &bytes).unwrap();
    let before = format::list(&archive, &OpenOptions::default()).unwrap();
    assert!(before.entries[0].mtime.is_none());
    assert!(!before.entries[0].mtime_zone_known);

    let new_file = t.path("new.txt");
    fs::write(&new_file, b"gamma\n").unwrap();
    let ctl = JobCtl::new();
    format::update(
        &archive,
        FormatId::Zip,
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
    let untouched = info
        .entries
        .iter()
        .find(|e| e.path == "untouched.txt")
        .unwrap();
    assert!(
        untouched.mtime.is_none(),
        "invalid DOS time must stay invalid"
    );
    assert!(!untouched.mtime_zone_known);
    assert!(info.entries.iter().any(|e| e.path == "new.txt"));
    format::test(&archive, &OpenOptions::default(), Limits::default(), &ctl).unwrap();
}

#[test]
fn update_plan_rejects_add_that_collides_with_rename_target_after_slash_normalisation() {
    let t = Tree::new();
    let archive = t.path("collision.zip");
    create(
        &archive,
        FormatId::Zip,
        &[Source {
            path: t.path("files/a.txt"),
            name: "a.txt".into(),
            kind: EntryKind::File,
        }],
        CreateOptions::default(),
    )
    .unwrap();
    let old = fs::read(&archive).unwrap();
    let err = format::update(
        &archive,
        FormatId::Zip,
        &[
            Change::Rename {
                from: "a.txt".into(),
                to: "target".into(),
            },
            Change::Add(Source {
                path: t.path("files/empty_dir"),
                name: "target/".into(),
                kind: EntryKind::Directory,
            }),
        ],
        &UpdateOptions::default(),
        &JobCtl::new(),
    )
    .unwrap_err();
    assert!(matches!(err, Error::DuplicateNames), "{err}");
    assert_eq!(fs::read(&archive).unwrap(), old);
}

#[test]
fn zip_update_keeps_untouched_directory_name_spelling() {
    let t = Tree::new();
    let archive = t.path("spelling.zip");
    {
        let file = fs::File::create(&archive).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        let opts = zip::write::SimpleFileOptions::default();
        zip.add_directory("dir//", opts).unwrap();
        zip.add_directory("back\\", opts).unwrap();
        zip.start_file("keep.txt", opts).unwrap();
        zip.write_all(b"keep").unwrap();
        zip.finish().unwrap();
    }
    let new_file = t.path("new.txt");
    fs::write(&new_file, b"gamma\n").unwrap();
    format::update(
        &archive,
        FormatId::Zip,
        &[Change::Add(Source {
            path: new_file,
            name: "new.txt".into(),
            kind: EntryKind::File,
        })],
        &UpdateOptions::default(),
        &JobCtl::new(),
    )
    .unwrap();
    let zip = zip::ZipArchive::new(fs::File::open(&archive).unwrap()).unwrap();
    let names: Vec<String> = zip
        .file_names_raw()
        .map(|n| String::from_utf8_lossy(n).into_owned())
        .collect();
    assert!(names.contains(&"dir//".to_string()), "{names:?}");
    assert!(names.contains(&"back\\".to_string()), "{names:?}");
    assert!(names.contains(&"keep.txt".to_string()), "{names:?}");
    assert!(names.contains(&"new.txt".to_string()), "{names:?}");
}

#[test]
fn zip_rejects_file_source_ending_with_slash() {
    let t = Tree::new();
    let archive = t.path("bad-name.zip");
    let err = create(
        &archive,
        FormatId::Zip,
        &[Source {
            path: t.path("files/a.txt"),
            name: "bad/".into(),
            kind: EntryKind::File,
        }],
        CreateOptions::default(),
    )
    .unwrap_err();
    assert!(matches!(err, Error::UnsafePath(_)), "{err}");
    assert!(!archive.exists());

    let good = t.path("good.zip");
    create(
        &good,
        FormatId::Zip,
        &[Source {
            path: t.path("files/a.txt"),
            name: "ok.txt".into(),
            kind: EntryKind::File,
        }],
        CreateOptions::default(),
    )
    .unwrap();
    let old = fs::read(&good).unwrap();
    let err = format::update(
        &good,
        FormatId::Zip,
        &[Change::Add(Source {
            path: t.path("files/a.txt"),
            name: "bad/".into(),
            kind: EntryKind::File,
        })],
        &UpdateOptions::default(),
        &JobCtl::new(),
    )
    .unwrap_err();
    assert!(matches!(err, Error::UnsafePath(_)), "{err}");
    assert_eq!(fs::read(&good).unwrap(), old);
}

#[test]
fn tar_update_empty_archive_must_stay_detectable() {
    let t = Tree::new();
    let archive = t.path("archive.bin");
    create(
        &archive,
        FormatId::Tar,
        &[Source {
            path: t.path("files/a.txt"),
            name: "a.txt".into(),
            kind: EntryKind::File,
        }],
        CreateOptions::default(),
    )
    .unwrap();
    let old = fs::read(&archive).unwrap();
    let err = format::update(
        &archive,
        FormatId::Tar,
        &[Change::Remove("a.txt".into())],
        &UpdateOptions::default(),
        &JobCtl::new(),
    )
    .unwrap_err();
    assert!(matches!(err, Error::VerificationFailed(_)), "{err}");
    assert_eq!(fs::read(&archive).unwrap(), old);
    let info = format::list(&archive, &OpenOptions::default()).unwrap();
    assert!(info.entries.iter().any(|e| e.path == "a.txt"));
}

#[test]
fn sevenz_update_uses_private_temp_directory() {
    let t = Tree::new();
    let archive = t.path("solid.7z");
    create(
        &archive,
        FormatId::SevenZip,
        &[
            Source {
                path: t.path("files/a.txt"),
                name: "a.txt".into(),
                kind: EntryKind::File,
            },
            Source {
                path: t.path("files/sub/b.bin"),
                name: "b.bin".into(),
                kind: EntryKind::File,
            },
        ],
        CreateOptions {
            level: Some(1),
            ..Default::default()
        },
    )
    .unwrap();
    let tmp = airpack_core::atomic::temp_sibling(&archive).unwrap();
    let sentinel = tmp.with_extension("part1");
    fs::write(&sentinel, b"sentinel\n").unwrap();
    format::update(
        &archive,
        FormatId::SevenZip,
        &[Change::Remove("a.txt".into())],
        &UpdateOptions {
            level: Some(1),
            ..Default::default()
        },
        &JobCtl::new(),
    )
    .unwrap();
    assert_eq!(fs::read(&sentinel).unwrap(), b"sentinel\n");
    let info = format::list(&archive, &OpenOptions::default()).unwrap();
    assert!(info.entries.iter().any(|e| e.path == "b.bin"));
    assert!(!info.entries.iter().any(|e| e.path == "a.txt"));
}

#[test]
fn sevenz_create_and_update_report_file_progress() {
    let t = Tree::new();
    let sources = sources(&t.root);
    let expected_files = sources.iter().filter(|s| s.kind == EntryKind::File).count() as u64;
    assert!(expected_files >= 4);
    for (index, solid_block) in [None, Some(0)].into_iter().enumerate() {
        let archive = t.path(&format!("progress-{index}.7z"));
        let ctl = JobCtl::new();
        format::create(
            &archive,
            FormatId::SevenZip,
            &sources,
            &CreateOptions {
                level: Some(1),
                solid_block,
                ..Default::default()
            },
            &ctl,
        )
        .unwrap();
        assert_eq!(
            ctl.files_done(),
            expected_files,
            "create progress with solid_block {solid_block:?}"
        );
    }

    let archive = t.path("progress-update.7z");
    create(
        &archive,
        FormatId::SevenZip,
        &sources,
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
        FormatId::SevenZip,
        &[
            Change::Add(Source {
                path: new_file,
                name: "new.txt".into(),
                kind: EntryKind::File,
            }),
            Change::Add(Source {
                path: t.path("files/empty.txt"),
                name: "added-empty.txt".into(),
                kind: EntryKind::File,
            }),
        ],
        &UpdateOptions {
            level: Some(1),
            ..Default::default()
        },
        &ctl,
    )
    .unwrap();
    assert_eq!(ctl.files_done(), 2);
}

#[test]
fn sevenz_list_reports_content_encryption_without_password() {
    let t = Tree::new();
    let archive = t.path("content-enc.7z");
    create(
        &archive,
        FormatId::SevenZip,
        &sources(&t.root),
        CreateOptions {
            password: Some("secret".into()),
            level: Some(1),
            ..Default::default()
        },
    )
    .unwrap();
    let info = format::list(&archive, &OpenOptions::default()).unwrap();
    assert!(!info.entries.is_empty());
    assert!(
        info.entries.iter().all(|e| e.encrypted),
        "entries of a content-encrypted archive must report encryption"
    );
    let err = format::extract(
        &archive,
        &t.path("out-no-pass"),
        &ExtractOptions::default(),
        &JobCtl::new(),
    )
    .unwrap_err();
    assert!(matches!(err, Error::PasswordRequired), "{err}");
}

#[test]
fn zip_missing_or_wrong_password_errors() {
    let t = Tree::new();
    let archive = t.path("pass.zip");
    create(
        &archive,
        FormatId::Zip,
        &sources(&t.root),
        CreateOptions {
            password: Some("secret".into()),
            level: Some(1),
            ..Default::default()
        },
    )
    .unwrap();
    let ctl = JobCtl::new();
    let err = format::extract(
        &archive,
        &t.path("no-pass"),
        &ExtractOptions::default(),
        &ctl,
    )
    .unwrap_err();
    assert!(matches!(err, Error::PasswordRequired), "{err}");
    let err = format::extract(
        &archive,
        &t.path("wrong-pass"),
        &ExtractOptions {
            password: Some("wrong".into()),
            ..Default::default()
        },
        &ctl,
    )
    .unwrap_err();
    assert!(matches!(err, Error::WrongPasswordOrCorrupt), "{err}");
}

#[test]
fn source_names_with_dot_components_are_rejected() {
    for bad in [".", "..", "./a", "a/./b", "a/.", "a/../b", "a/./"] {
        assert!(
            airpack_core::safety::validate_source(bad).is_err(),
            "{bad:?} should be rejected"
        );
    }
    let t = Tree::new();
    let archive = t.path("dots.zip");
    let err = create(
        &archive,
        FormatId::Zip,
        &[Source {
            path: t.path("files/a.txt"),
            name: "a/./b".into(),
            kind: EntryKind::File,
        }],
        CreateOptions::default(),
    )
    .unwrap_err();
    assert!(matches!(err, Error::UnsafePath(_)), "{err}");
    assert!(!archive.exists());

    create(
        &archive,
        FormatId::Zip,
        &[Source {
            path: t.path("files/a.txt"),
            name: "a.txt".into(),
            kind: EntryKind::File,
        }],
        CreateOptions::default(),
    )
    .unwrap();
    let old = fs::read(&archive).unwrap();
    let err = format::update(
        &archive,
        FormatId::Zip,
        &[Change::Add(Source {
            path: t.path("files/a.txt"),
            name: "a/./b".into(),
            kind: EntryKind::File,
        })],
        &UpdateOptions::default(),
        &JobCtl::new(),
    )
    .unwrap_err();
    assert!(matches!(err, Error::UnsafePath(_)), "{err}");
    let err = format::update(
        &archive,
        FormatId::Zip,
        &[Change::Rename {
            from: "a.txt".into(),
            to: "a/./b".into(),
        }],
        &UpdateOptions::default(),
        &JobCtl::new(),
    )
    .unwrap_err();
    assert!(matches!(err, Error::UnsafePath(_)), "{err}");
    assert_eq!(fs::read(&archive).unwrap(), old);
}

#[test]
fn entries_written_with_a_leading_dot_still_list_and_extract() {
    // Entry names in the wild are often written with a leading "./" or with a "." inside;
    // reading them must not treat them as unsafe.
    let t = Tree::new();
    let archive = t.path("dots-read.zip");
    {
        let file = fs::File::create(&archive).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        let options = zip::write::SimpleFileOptions::default();
        zip.start_file("./a.txt", options).unwrap();
        std::io::Write::write_all(&mut zip, b"alpha\n").unwrap();
        zip.start_file("dir/./b.txt", options).unwrap();
        std::io::Write::write_all(&mut zip, b"beta\n").unwrap();
        zip.add_directory("dir/", options).unwrap();
        zip.finish().unwrap();
    }
    let info = format::list(&archive, &OpenOptions::default()).unwrap();
    assert!(info.entries.iter().any(|e| e.path == "./a.txt"), "{info:?}");

    let out = t.path("dots-out");
    let report =
        format::extract(&archive, &out, &ExtractOptions::default(), &JobCtl::new()).unwrap();
    assert!(report.unsafe_entries.is_empty(), "{report:?}");
    assert_eq!(report.files, 2, "{report:?}");
    assert_eq!(fs::read(out.join("a.txt")).unwrap(), b"alpha\n");
    assert_eq!(fs::read(out.join("dir/b.txt")).unwrap(), b"beta\n");
}

#[test]
fn two_entries_that_differ_only_by_a_trailing_slash_refuse_updates() {
    // A folder stored as `dir/` and a file stored as `dir` are two entries, not one. Reading
    // lists both; updating must refuse the archive instead of losing one of them.
    let t = Tree::new();
    let archive = t.path("slash-dup.tar");
    {
        let file = fs::File::create(&archive).unwrap();
        let mut builder = tar::Builder::new(file);
        append_raw_tar(&mut builder, "dir/", tar::EntryType::Directory, b"");
        append_raw_tar(
            &mut builder,
            "dir",
            tar::EntryType::Regular,
            b"not a folder\n",
        );
        append_raw_tar(&mut builder, "a.txt", tar::EntryType::Regular, b"alpha\n");
        builder.finish().unwrap();
    }
    let info = format::list(&archive, &OpenOptions::default()).unwrap();
    let names: Vec<&str> = info.entries.iter().map(|e| e.path.as_str()).collect();
    assert!(names.contains(&"dir/"), "{names:?}");
    assert!(names.contains(&"dir"), "{names:?}");

    let old = fs::read(&archive).unwrap();
    let new_file = t.path("new.txt");
    fs::write(&new_file, b"gamma\n").unwrap();
    let err = format::update(
        &archive,
        FormatId::Tar,
        &[Change::Add(Source {
            path: new_file,
            name: "new.txt".into(),
            kind: EntryKind::File,
        })],
        &UpdateOptions::default(),
        &JobCtl::new(),
    )
    .unwrap_err();
    assert!(matches!(err, Error::DuplicateNames), "{err}");
    assert_eq!(fs::read(&archive).unwrap(), old);
}

#[test]
fn creates_archives_with_selected_methods() {
    let t = Tree::new();
    let src = sources(&t.root);

    let stored = t.path("stored.zip");
    create(
        &stored,
        FormatId::Zip,
        &src,
        CreateOptions {
            method: Method::Store,
            ..Default::default()
        },
    )
    .unwrap();
    let info = format::list(&stored, &OpenOptions::default()).unwrap();
    assert!(
        info.entries
            .iter()
            .filter(|entry| entry.kind == EntryKind::File)
            .all(|entry| entry.method.as_deref() == Some("Stored"))
    );

    let deflated = t.path("deflated.zip");
    create(
        &deflated,
        FormatId::Zip,
        &src,
        CreateOptions {
            method: Method::Deflate,
            ..Default::default()
        },
    )
    .unwrap();
    let info = format::list(&deflated, &OpenOptions::default()).unwrap();
    assert!(
        info.entries
            .iter()
            .filter(|entry| entry.kind == EntryKind::File)
            .any(|entry| entry.method.as_deref() == Some("Deflated"))
    );

    for (name, method) in [("lzma.7z", Method::Lzma), ("store.7z", Method::Store)] {
        let archive = t.path(name);
        create(
            &archive,
            FormatId::SevenZip,
            &src,
            CreateOptions {
                level: Some(5),
                method,
                ..Default::default()
            },
        )
        .unwrap();
        format::test(
            &archive,
            &OpenOptions::default(),
            Limits::default(),
            &JobCtl::new(),
        )
        .unwrap();
    }

    let bad = t.path("bad.tar.gz");
    let err = create(
        &bad,
        FormatId::TarGz,
        &src,
        CreateOptions {
            method: Method::Lzma,
            ..Default::default()
        },
    )
    .unwrap_err();
    assert!(matches!(err, Error::NotSupported(_)), "{err}");
}
