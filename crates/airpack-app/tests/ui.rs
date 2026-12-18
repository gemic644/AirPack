//! Renders the interface offscreen, drives it, and records reference images.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use airpack_app::settings::{Settings, ThemeChoice};
use airpack_app::{AirPack, theme};
use airpack_core::FormatId;
use airpack_core::format::{self, CreateOptions, Source};
use airpack_core::job::JobCtl;
use airpack_core::model::EntryKind;
use cpui::{Key, Shortcut, Theme};
use cpui_test::{Harness, Role, Setup};

/// Compares with the reference image unless CI asked to skip pixel comparisons (fonts differ
/// between the recording machine and a runner).
fn snapshot(h: &Harness<AirPack>, name: &str) {
    // Only an explicit "1" or "true" skips the comparison; an empty value or "0" does not.
    let skip = std::env::var("AIRPACK_SKIP_SNAPSHOTS")
        .map(|value| matches!(value.as_str(), "1" | "true"))
        .unwrap_or(false);
    if !skip {
        h.assert_snapshot(name);
    }
}

/// Sets the modification time of a file or a folder.
fn set_modified(path: &Path, secs: u64) {
    let time = SystemTime::UNIX_EPOCH + Duration::from_secs(secs);
    #[cfg(windows)]
    let file = {
        use std::os::windows::fs::OpenOptionsExt;
        // Setting a folder's time needs a handle that asks to write its attributes and
        // bypasses the checks that make an ordinary open of a folder fail.
        const FILE_WRITE_ATTRIBUTES: u32 = 0x0000_0100;
        const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
        fs::OpenOptions::new()
            .access_mode(FILE_WRITE_ATTRIBUTES)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(path)
            .unwrap()
    };
    #[cfg(not(windows))]
    let file = fs::File::open(path).unwrap();
    file.set_modified(time).unwrap();
}

/// The names of the rows in `files/`, in the order they are shown without a sort.
const IN_FILES: [&str; 6] = [
    "empty",
    "sub",
    "data.bin",
    "notes.md",
    "readme.txt",
    "中文.txt",
];

/// Makes an archive with a fixed content and fixed modification times, so that every run
/// draws the same:
/// `files/` holding the folders `empty` and `sub`, and the files `data.bin`, `notes.md`,
/// `readme.txt`, `中文.txt`; `files/sub/` holds `inner.txt`.
fn fixture() -> (tempfile::TempDir, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let files = root.join("files");
    let sub = files.join("sub");
    let empty = files.join("empty");
    fs::create_dir_all(&sub).unwrap();
    fs::create_dir_all(&empty).unwrap();
    let mut sources = vec![
        Source {
            path: files.clone(),
            name: "files".into(),
            kind: EntryKind::Directory,
        },
        Source {
            path: empty.clone(),
            name: "files/empty".into(),
            kind: EntryKind::Directory,
        },
        Source {
            path: sub.clone(),
            name: "files/sub".into(),
            kind: EntryKind::Directory,
        },
    ];
    let content: [(PathBuf, Vec<u8>, u64); 5] = [
        (files.join("data.bin"), vec![7u8; 4096], 1_700_000_000),
        (files.join("notes.md"), b"# notes\n".to_vec(), 1_650_000_000),
        (
            files.join("readme.txt"),
            b"hello\nworld\n".to_vec(),
            1_600_000_000,
        ),
        (
            files.join("\u{4e2d}\u{6587}.txt"),
            "\u{4e2d}\u{6587}\n".as_bytes().to_vec(),
            1_720_000_000,
        ),
        (sub.join("inner.txt"), b"inner\n".to_vec(), 1_680_000_000),
    ];
    for (path, bytes, secs) in &content {
        fs::write(path, bytes).unwrap();
        set_modified(path, *secs);
        sources.push(Source {
            path: path.clone(),
            name: path
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/"),
            kind: EntryKind::File,
        });
    }
    set_modified(&files, 1_720_000_000);
    set_modified(&sub, 1_710_000_000);
    set_modified(&empty, 1_690_000_000);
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
    (tmp, archive)
}

/// A harness with `archive` open and listed, in the light or the dark theme.
fn opened(archive: &Path, size: (f32, f32), theme: Theme) -> Harness<AirPack> {
    let mut h = Harness::with(
        setup().size(size.0, size.1).theme(theme),
        AirPack::new(Some(archive.to_path_buf())),
    );
    wait(&mut h, |h| h.app.is_browsing());
    assert!(
        h.app.is_browsing(),
        "archive did not load: {:?}",
        h.app.last_error()
    );
    h.frame();
    h
}

/// Draws frames until `done` holds, or gives up after a few seconds.
fn wait(h: &mut Harness<AirPack>, done: impl Fn(&Harness<AirPack>) -> bool) {
    for _ in 0..300 {
        h.frame();
        if done(h) {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Waits for every background job to finish.
fn idle(h: &mut Harness<AirPack>) {
    wait(h, |h| !h.app.is_busy());
}

/// A point in the row named `name` of the file list.
fn row(h: &Harness<AirPack>, name: &str) -> (f32, f32) {
    // Once the row is selected its name shows in the details pane too; the first is the row.
    let text = h
        .all(Role::Label)
        .into_iter()
        .find(|label| label.name() == Some(name))
        .unwrap_or_else(|| panic!("no row is named {name:?}"))
        .rect();
    (text.x + 8.0, text.y + text.h / 2.0)
}

/// A point in the blank space under the last row of the file list, near its left edge.
fn blank(h: &Harness<AirPack>) -> (f32, f32) {
    let table = h.only(Role::Table).rect();
    (table.x + 80.0, table.bottom() - 24.0)
}

/// A point in the same blank space, far from where a menu opened at [`blank`] would lie.
fn blank_far(h: &Harness<AirPack>) -> (f32, f32) {
    let table = h.only(Role::Table).rect();
    (table.right() - 80.0, table.bottom() - 24.0)
}

/// Whether any text on screen reads `text`.
fn has_text(h: &Harness<AirPack>, text: &str) -> bool {
    h.all(Role::Label)
        .iter()
        .any(|label| label.name() == Some(text))
}

/// Whether a warning box on screen says `text`.
fn has_alert(h: &Harness<AirPack>, text: &str) -> bool {
    h.all(Role::Alert)
        .iter()
        .any(|alert| alert.node.value() == Some(text))
}

/// Whether a button with this name is offered and enabled.
fn enabled(h: &Harness<AirPack>, name: &str) -> bool {
    h.find(Role::Button, name)
        .is_some_and(|b| !b.node.is_disabled())
}

/// Names of the menu items shown, in order.
fn menu(h: &Harness<AirPack>) -> Vec<String> {
    h.all(Role::MenuItem)
        .iter()
        .filter_map(|m| m.name().map(str::to_string))
        .collect()
}

#[test]
fn browsing_snapshot() {
    let (_tmp, archive) = fixture();
    let mut h = opened(&archive, (1100.0, 720.0), theme::light());
    assert_eq!(h.app.entry_count(), 8);
    assert_eq!(h.app.current_dir(), "");
    assert_eq!(h.app.row_names(), ["files"]);
    // The folder tree shows the folders inside the archive.
    assert!(h.find(Role::TreeItem, "test.7z").is_some());
    assert!(h.find(Role::TreeItem, "files").is_some());
    // At the root the status bar and the details count what the archive holds.
    assert!(has_text(
        &h,
        "总计 5 个文件、3 个文件夹 (4.0 KiB, 4,129 字节)"
    ));
    assert!(has_text(&h, "格式"));
    assert!(has_text(&h, "7z"));
    snapshot(&h, "browser");

    h.app.enter_dir("files/sub");
    h.frame();
    assert_eq!(h.app.current_dir(), "files/sub");
    assert_eq!(h.app.row_names(), ["inner.txt"]);
    snapshot(&h, "subdir");
}

#[test]
fn preview_snapshot() {
    let (_tmp, archive) = fixture();
    let mut h = opened(&archive, (1100.0, 720.0), theme::light());
    h.app.enter_dir("files");
    h.frame();
    h.app.select_only("files/readme.txt");
    wait(&mut h, |h| h.app.preview_text().is_some());
    assert_eq!(h.app.preview_text(), Some("hello\nworld"));
    h.frame();
    snapshot(&h, "preview");
}

#[test]
fn a_long_file_name_wraps_in_the_details_pane() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let name = "a_very_long_file_name_without_breaks_0123456789_abcdefghijklmnopqrstuvwxyz_ABCDEFGHIJKLMNOPQRSTUVWXYZ.txt";
    fs::write(root.join(name), b"x\n").unwrap();
    let archive = root.join("long.7z");
    format::create(
        &archive,
        FormatId::SevenZip,
        &[Source {
            path: root.join(name),
            name: name.into(),
            kind: EntryKind::File,
        }],
        &CreateOptions {
            level: Some(1),
            ..Default::default()
        },
        &JobCtl::new(),
    )
    .unwrap();
    let mut h = opened(&archive, (1100.0, 720.0), theme::light());
    h.app.select_only(name);
    wait(&mut h, |h| h.app.preview_text().is_some());
    h.frame();
    // The details pane shows the name and its path.
    let labels: Vec<_> = h
        .all(Role::Label)
        .into_iter()
        .filter(|label| label.name() == Some(name) && label.rect().x > 800.0)
        .collect();
    assert_eq!(labels.len(), 2);
    for label in &labels {
        let rect = label.rect();
        assert!(
            rect.right() <= 1100.0,
            "the name reaches past the window edge: {rect:?}"
        );
        assert!(
            rect.h > 30.0,
            "the name should wrap onto more than one line: {rect:?}"
        );
    }
}

#[test]
fn dark_snapshot() {
    let (_tmp, archive) = fixture();
    let mut h = opened(&archive, (1100.0, 720.0), theme::light());
    assert!(!h.ctx.theme().is_dark());
    // The themes the application opens its window with, without animation here so that
    // every frame is final.
    let options = airpack_app::window_options();
    let still = |mut t: Theme| {
        t.motion = 0.0;
        t
    };
    h.ctx
        .set_themes(still(options.themes.0), still(options.themes.1));
    h.click(Role::Button, "设置");
    h.frame();
    h.click(Role::RadioButton, "深色");
    h.frame();
    h.click(Role::Button, "完成");
    h.frame();
    assert!(h.ctx.theme().is_dark());
    // The dialog closes and the list keeps its place.
    assert!(h.find(Role::Dialog, "设置").is_none());
    assert_eq!(h.app.row_names(), ["files"]);
    snapshot(&h, "browser-dark");
}

#[test]
fn empty_snapshot() {
    let mut h = Harness::with(
        setup().size(1100.0, 720.0).theme(theme::light()),
        AirPack::new(None),
    );
    h.frame();
    assert!(has_text(&h, "打开归档，或把文件拖进窗口"));
    snapshot(&h, "empty");
}

#[test]
fn settings_snapshot() {
    let mut h = Harness::with(
        setup().size(1100.0, 720.0).theme(theme::light()),
        AirPack::with_settings(
            None,
            Settings {
                auto_update: false,
                ..Default::default()
            },
            None,
        ),
    );
    h.frame();
    h.click(Role::Button, "设置");
    h.frame();
    assert!(h.find(Role::Dialog, "设置").is_some());
    assert!(h.find(Role::Switch, "自动更新").is_some());
    assert!(h.find(Role::Button, "检查更新").is_some());
    assert_eq!(
        h.only(Role::TextInput).node.value(),
        Some("https://gh-proxy.org/")
    );
    snapshot(&h, "settings");
}

#[test]
fn settings_page_changes_the_layout_and_is_saved() {
    let (_tmp, archive) = fixture();
    let config = tempfile::tempdir().unwrap();
    let path = config.path().join("settings.json");
    let mut h = Harness::with(
        setup().size(1100.0, 720.0).theme(theme::light()),
        AirPack::with_settings(
            Some(archive),
            Settings {
                auto_update: false,
                ..Default::default()
            },
            Some(path.clone()),
        ),
    );
    wait(&mut h, |h| h.app.is_browsing());
    h.frame();
    assert!(has_text(&h, "格式"));
    assert!(h.find(Role::TreeItem, "test.7z").is_some());
    h.click(Role::Button, "设置");
    h.frame();
    let proxy_input = h.only(Role::TextInput).center();
    h.click_at(proxy_input);
    h.shortcut(Shortcut::command('a'));
    h.type_text("https://proxy.example/");
    h.frame();
    h.click(Role::Switch, "显示文件夹树");
    h.frame();
    h.click(Role::Switch, "显示详细信息");
    h.frame();
    h.click(Role::RadioButton, "深色");
    h.frame();
    let saved = Settings::load(&path);
    assert!(!saved.show_tree);
    assert!(!saved.show_pane);
    assert_eq!(saved.appearance, ThemeChoice::Dark);
    assert_eq!(saved.github_proxy, "https://proxy.example/");
    h.click(Role::Button, "完成");
    h.frame();
    assert!(h.find(Role::Dialog, "设置").is_none());
    assert!(h.find(Role::TreeItem, "test.7z").is_none());
    assert!(!has_text(&h, "格式"));
}

#[test]
fn checking_for_updates_offers_a_newer_release() {
    let tmp = tempfile::tempdir().unwrap();
    let manifest = tmp.path().join("manifest.json");
    fs::write(
        &manifest,
        r#"{"version":"9999.1231.1","url":"AirPack.zip","sha256":"","notes":"修复若干问题"}"#,
    )
    .unwrap();
    let mut h = Harness::with(
        setup().size(1100.0, 720.0).theme(theme::light()),
        AirPack::with_settings(
            None,
            Settings {
                auto_update: false,
                ..Default::default()
            },
            None,
        )
        .with_update_source(manifest.to_string_lossy().into_owned()),
    );
    h.frame();
    h.click(Role::Button, "设置");
    h.frame();
    h.click(Role::Button, "检查更新");
    wait(&mut h, |h| h.find(Role::Button, "立即更新").is_some());
    assert!(has_text(&h, "发现新版本 9999.1231.1"));
    assert!(has_text(&h, "修复若干问题"));
}

#[test]
fn automatic_update_check_runs_on_start_when_enabled() {
    let tmp = tempfile::tempdir().unwrap();
    let manifest = tmp.path().join("manifest.json");
    fs::write(
        &manifest,
        r#"{"version":"0.0.1","url":"AirPack.zip","sha256":""}"#,
    )
    .unwrap();
    let mut h = Harness::with(
        setup().size(1100.0, 720.0).theme(theme::light()),
        AirPack::with_settings(None, Settings::default(), None)
            .with_update_source(manifest.to_string_lossy().into_owned()),
    );
    h.frame();
    h.click(Role::Button, "设置");
    h.frame();
    let up_to_date = format!("已是最新版本（{}）", env!("CARGO_PKG_VERSION"));
    wait(&mut h, |h| has_text(h, &up_to_date));
    assert!(has_text(&h, &up_to_date));
}

#[test]
fn automatic_update_installs_a_newer_release_on_start() {
    let tmp = tempfile::tempdir().unwrap();
    let manifest = tmp.path().join("manifest.json");
    fs::write(
        &manifest,
        format!(
            r#"{{"version":"9999.1231.1","url":"AirPack.zip","sha256":"{}"}}"#,
            "0".repeat(64)
        ),
    )
    .unwrap();
    let mut h = Harness::with(
        setup().size(1100.0, 720.0).theme(theme::light()),
        AirPack::with_settings(None, Settings::default(), None)
            .with_update_source(manifest.to_string_lossy().into_owned()),
    );
    h.frame();
    h.click(Role::Button, "设置");
    h.frame();
    wait(&mut h, |h| {
        h.all(Role::Alert).iter().any(|alert| {
            alert
                .node
                .value()
                .is_some_and(|text| text.contains("安装更新失败"))
        })
    });
    assert!(h.all(Role::Alert).iter().any(|alert| {
        alert
            .node
            .value()
            .is_some_and(|text| text.contains("安装更新失败"))
    }));
}

#[test]
fn dragging_a_column_edge_to_the_right_widens_the_column_to_the_right() {
    let (_tmp, archive) = fixture();
    let mut h = opened(&archive, (1100.0, 720.0), theme::light());
    h.frame();
    let name_before = h.get(Role::Splitter, "名称").rect();
    // The last column has no trailing resize handle that would look like an empty column.
    assert!(h.find(Role::Splitter, "修改时间").is_none());
    let kind_before = h.get(Role::Splitter, "类型").rect();
    let at = (
        kind_before.x + kind_before.w / 2.0,
        kind_before.y + kind_before.h / 2.0,
    );
    h.press_at(at);
    h.move_to((at.0 + 40.0, at.1));
    h.frame();
    let name_after = h.get(Role::Splitter, "名称").rect();
    let kind_after = h.get(Role::Splitter, "类型").rect();
    assert!(
        (name_after.x - name_before.x).abs() < 1.0,
        "the name column should keep its width"
    );
    assert!(
        (kind_after.x - (kind_before.x + 40.0)).abs() < 5.0,
        "the dragged edge should follow the pointer"
    );
    h.release_at((at.0 + 40.0, at.1));
    h.frame();
}

#[test]
fn the_toolbar_offers_what_the_state_allows() {
    let mut h = Harness::with(
        setup().size(1100.0, 720.0).theme(theme::light()),
        AirPack::new(None),
    );
    h.frame();
    let names: Vec<String> = h
        .all(Role::Button)
        .iter()
        .filter_map(|b| b.name().map(str::to_string))
        .collect();
    assert_eq!(
        &names[..7],
        [
            "打开",
            "解压到",
            "更多解压方式",
            "添加",
            "新建",
            "删除",
            "改名"
        ]
    );
    // Nothing is open: only opening an archive and creating one are offered.
    assert!(enabled(&h, "打开"));
    assert!(enabled(&h, "新建"));
    for name in ["解压到", "更多解压方式", "添加", "删除", "改名"] {
        assert!(!enabled(&h, name), "{name} should be disabled");
    }

    let (_tmp, archive) = fixture();
    let mut h = opened(&archive, (1100.0, 720.0), theme::light());
    h.app.enter_dir("files");
    h.frame();
    assert!(enabled(&h, "解压到"));
    assert!(enabled(&h, "添加"));
    // With nothing selected there is nothing to delete or rename.
    assert!(!enabled(&h, "删除"));
    assert!(!enabled(&h, "改名"));
    h.click_at(row(&h, "data.bin"));
    assert!(enabled(&h, "删除"));
    assert!(enabled(&h, "改名"));
}

#[test]
fn a_read_only_archive_offers_no_editing() {
    let iso = Path::new(env!("CARGO_MANIFEST_DIR")).join("../airpack-core/tests/fixtures/test.iso");
    let mut h = Harness::with(
        setup().size(1100.0, 720.0).theme(theme::light()),
        AirPack::new(Some(iso)),
    );
    wait(&mut h, |h| h.app.is_browsing());
    assert!(h.app.is_browsing(), "{:?}", h.app.last_error());
    assert!(enabled(&h, "解压到"));
    for name in ["添加", "删除", "改名"] {
        assert!(!enabled(&h, name), "{name} should be disabled");
    }
    assert!(has_text(&h, "只读"));
    assert!(has_text(&h, "这个归档只能读取，不能添加、删除或改名。"));
}

#[test]
fn selecting_rows_updates_the_status_bar_and_the_details() {
    let (_tmp, archive) = fixture();
    let mut h = opened(&archive, (1100.0, 720.0), theme::light());
    h.app.enter_dir("files");
    h.frame();
    assert_eq!(h.app.row_names(), IN_FILES);
    // The folder shows what it holds: two folders and four files.
    assert!(has_text(
        &h,
        "总计 4 个文件、2 个文件夹 (4.0 KiB, 4,123 字节)"
    ));

    h.click_at(row(&h, "data.bin"));
    assert_eq!(h.app.selected(), ["files/data.bin"]);
    // The details pane shows the file's properties, and the status bar its size.
    assert!(has_text(&h, "4.0 KiB"));
    assert!(has_text(&h, "CRC-32"));
    assert!(has_text(
        &h,
        "已选 1 项：总计 1 个文件 (4.0 KiB, 4,096 字节)"
    ));

    // Clicking the space under the rows clears the selection.
    h.click_at(blank(&h));
    assert_eq!(h.app.selected_count(), 0);

    // Ctrl+click adds a second row.
    h.click_at(row(&h, "data.bin"));
    h.hold_command(true);
    h.click_at(row(&h, "notes.md"));
    h.hold_command(false);
    assert_eq!(h.app.selected(), ["files/data.bin", "files/notes.md"]);
    // A Shift+click takes the rows from the one clicked last to the one it lands on.
    h.hold_shift(true);
    h.click_at(row(&h, "readme.txt"));
    h.hold_shift(false);
    assert_eq!(h.app.selected(), ["files/notes.md", "files/readme.txt"]);
    // After a plain click, a Shift+click takes the rows between.
    h.click_at(row(&h, "data.bin"));
    h.hold_shift(true);
    h.click_at(row(&h, "readme.txt"));
    h.hold_shift(false);
    assert_eq!(
        h.app.selected(),
        ["files/data.bin", "files/notes.md", "files/readme.txt"]
    );
    assert!(has_text(
        &h,
        "已选 3 项：总计 3 个文件 (4.0 KiB, 4,116 字节)"
    ));
    // A folder counts with what it holds.
    h.click_at(row(&h, "sub"));
    assert!(has_text(
        &h,
        "已选 1 项：总计 1 个文件、1 个文件夹 (6 B, 6 字节)"
    ));
    assert!(has_text(&h, "内容"));

    // Escape clears the selection.
    h.key(Key::Escape);
    assert_eq!(h.app.selected_count(), 0);
}

#[test]
fn a_click_on_the_blank_space_starts_the_selection_over() {
    let (_tmp, archive) = fixture();
    let mut h = opened(&archive, (1100.0, 720.0), theme::light());
    h.app.enter_dir("files");
    h.frame();
    h.click_at(row(&h, "data.bin"));
    h.hold_command(true);
    h.click_at(row(&h, "notes.md"));
    h.hold_command(false);
    assert_eq!(h.app.selected_count(), 2);
    h.click_at(blank(&h));
    assert_eq!(h.app.selected_count(), 0);
    // The next Shift+click takes the row it lands on, not a range from a row selected before.
    h.hold_shift(true);
    h.click_at(row(&h, "readme.txt"));
    h.hold_shift(false);
    assert_eq!(h.app.selected(), ["files/readme.txt"]);
    // After a plain click, a Shift+click does take the rows between.
    h.click_at(row(&h, "data.bin"));
    h.hold_shift(true);
    h.click_at(row(&h, "notes.md"));
    h.hold_shift(false);
    assert_eq!(h.app.selected(), ["files/data.bin", "files/notes.md"]);
}

#[test]
fn a_new_place_forgets_the_selection() {
    let (_tmp, archive) = fixture();
    let mut h = opened(&archive, (1100.0, 720.0), theme::light());
    h.app.enter_dir("files");
    h.frame();
    h.click_at(row(&h, "data.bin"));
    assert_eq!(h.app.selected_count(), 1);
    // Double-click enters the folder; nothing is selected in it.
    let at = row(&h, "sub");
    h.click_at(at);
    h.click_at(at);
    assert_eq!(h.app.current_dir(), "files/sub");
    assert_eq!(h.app.selected_count(), 0);
    // Backspace goes up; the selection is gone there too.
    h.click_at(row(&h, "inner.txt"));
    assert_eq!(h.app.selected_count(), 1);
    h.key(Key::Backspace);
    assert_eq!(h.app.current_dir(), "files");
    assert_eq!(h.app.selected_count(), 0);
    // The folder left behind is one step back in history.
    h.shortcut(Shortcut::new(Key::Left).alt());
    assert_eq!(h.app.current_dir(), "files/sub");
    h.shortcut(Shortcut::new(Key::Right).alt());
    assert_eq!(h.app.current_dir(), "files");
    // Alt+Up goes up from there, and the arrow keys then move through the list, not the tree.
    h.shortcut(Shortcut::new(Key::Up).alt());
    assert_eq!(h.app.current_dir(), "");
    assert_eq!(h.app.selected_count(), 0);
    h.key(Key::Down);
    assert_eq!(h.app.current_dir(), "");
    assert_eq!(h.app.selected(), ["files"]);
    // Enter opens the selected folder.
    h.key(Key::Enter);
    assert_eq!(h.app.current_dir(), "files");
}

#[test]
fn the_filter_sifts_the_rows_without_acting_on_them() {
    let (_tmp, archive) = fixture();
    let mut h = opened(&archive, (1100.0, 720.0), theme::light());
    h.app.enter_dir("files");
    h.frame();
    h.shortcut(Shortcut::command('f'));
    h.type_text("notex");
    h.frame();
    assert_eq!(h.app.row_names(), Vec::<&str>::new());
    assert!(has_text(&h, "没有匹配的条目"));
    // While the filter has the keyboard, Backspace edits the text and deletes nothing.
    h.key(Key::Backspace);
    h.frame();
    assert_eq!(h.app.row_names(), ["notes.md"]);
    assert!(has_text(&h, "筛选结果：总计 1 个文件 (8 B, 8 字节)"));
    assert!(h.all(Role::Dialog).is_empty());
    // Escape clears the filter, not the selection, and gives the keyboard back to the list.
    h.key(Key::Escape);
    h.frame();
    assert_eq!(h.app.row_names(), IN_FILES);
    h.key(Key::Down);
    assert_eq!(h.app.selected(), ["files/empty"]);
    // Ctrl+F from the list goes back to the filter; command shortcuts still work there.
    h.shortcut(Shortcut::command('f'));
    h.type_text("read");
    h.frame();
    assert_eq!(h.app.row_names(), ["readme.txt"]);
    h.shortcut(Shortcut::command('e'));
    h.frame();
    assert!(h.find(Role::Dialog, "解压").is_some());
    h.key(Key::Escape);
    h.frame();
    // The filter kept what was typed.
    assert_eq!(h.app.row_names(), ["readme.txt"]);
}

#[test]
fn a_row_hidden_by_the_filter_cannot_be_deleted() {
    let (_tmp, archive) = fixture();
    let mut h = opened(&archive, (1100.0, 720.0), theme::light());
    h.app.enter_dir("files");
    h.frame();
    h.click_at(row(&h, "notes.md"));
    assert_eq!(h.app.selected(), ["files/notes.md"]);
    h.shortcut(Shortcut::command('f'));
    h.type_text("readme");
    h.frame();
    assert_eq!(h.app.row_names(), ["readme.txt"]);
    // The selected row is hidden, so it leaves the selection.
    assert_eq!(h.app.selected_count(), 0);
    assert!(!enabled(&h, "删除"));
}

#[test]
fn right_click_acts_on_what_was_clicked() {
    let (_tmp, archive) = fixture();
    let mut h = opened(&archive, (1100.0, 720.0), theme::light());
    h.app.enter_dir("files");
    h.frame();
    h.secondary_click_at(row(&h, "data.bin"));
    // The row under the pointer is selected, and the menu offers what applies to it.
    assert_eq!(h.app.selected(), ["files/data.bin"]);
    assert_eq!(
        menu(&h)[..3],
        ["用系统程序打开", "解压所选 1 项…", "添加文件…"]
    );
    assert!(menu(&h).contains(&"重命名".to_string()));
    assert!(menu(&h).contains(&"删除".to_string()));
    assert!(!menu(&h).contains(&"测试归档".to_string()));
    // The arrow keys move through the menu, not the list.
    h.key(Key::Down);
    h.frame();
    assert_eq!(h.app.selected(), ["files/data.bin"]);
    h.key(Key::Escape);
    h.frame();
    assert!(menu(&h).is_empty());
    // The keys go back to the list once the menu has closed.
    h.key(Key::Down);
    assert_eq!(h.app.selected(), ["files/notes.md"]);

    // Right-click on another row switches to it.
    h.secondary_click_at(row(&h, "readme.txt"));
    assert_eq!(h.app.selected(), ["files/readme.txt"]);
    assert_eq!(menu(&h)[0], "用系统程序打开");
    h.key(Key::Escape);
    h.frame();

    // Right-click on a folder offers to open it.
    h.secondary_click_at(row(&h, "sub"));
    assert_eq!(h.app.selected(), ["files/sub"]);
    assert_eq!(menu(&h)[0], "打开");
    h.key(Key::Escape);
    h.frame();

    // Right-click on the blank space leaves nothing selected and offers what applies to the
    // whole list.
    h.secondary_click_at(blank(&h));
    assert_eq!(h.app.selected_count(), 0);
    assert_eq!(menu(&h)[0], "添加文件…");
    assert!(menu(&h).contains(&"全选".to_string()));
    assert!(!menu(&h).contains(&"删除".to_string()));
    // A click away from the menu closes it. (One where it opened would land on the menu.)
    h.click_at(blank_far(&h));
    h.frame();
    assert!(menu(&h).is_empty());
}

#[test]
fn delete_asks_first_and_the_cancel_button_is_the_default() {
    let (_tmp, archive) = fixture();
    let mut h = opened(&archive, (1100.0, 720.0), theme::light());
    h.app.enter_dir("files");
    h.frame();
    h.click_at(row(&h, "data.bin"));
    h.key(Key::Delete);
    assert!(h.find(Role::Dialog, "删除所选条目？").is_some());
    // One file: the description does not speak of files inside it.
    assert!(has_text(
        &h,
        "将从归档中删除“data.bin”。原归档在成功前不会被修改。"
    ));
    // Enter goes to the safe button: nothing is deleted and the archive is unchanged.
    let before = fs::metadata(&archive).unwrap().len();
    h.key(Key::Enter);
    idle(&mut h);
    assert!(h.all(Role::Dialog).is_empty());
    assert!(h.app.is_browsing());
    assert_eq!(fs::metadata(&archive).unwrap().len(), before);
    assert_eq!(h.app.row_names(), IN_FILES);

    // Escape leaves it too, and the selection stays.
    h.key(Key::Delete);
    h.key(Key::Escape);
    h.frame();
    assert!(h.all(Role::Dialog).is_empty());
    assert_eq!(h.app.selected(), ["files/data.bin"]);

    // Confirming removes the entry, and the list shows what is left.
    h.key(Key::Delete);
    h.click(Role::Button, "删除");
    idle(&mut h);
    assert!(h.app.is_browsing(), "{:?}", h.app.last_error());
    assert_eq!(h.app.row_names()[..3], ["empty", "sub", "notes.md"]);
    assert_eq!(h.app.selected_count(), 0);
}

#[test]
fn deleting_a_folder_takes_what_it_holds() {
    let (_tmp, archive) = fixture();
    let mut h = opened(&archive, (1100.0, 720.0), theme::light());
    h.app.enter_dir("files");
    h.frame();
    h.click_at(row(&h, "empty"));
    // An empty folder is one entry.
    h.key(Key::Delete);
    assert!(has_text(
        &h,
        "将从归档中删除“empty”。原归档在成功前不会被修改。"
    ));
    h.key(Key::Escape);
    h.frame();
    // A folder with a file in it says so.
    h.click_at(row(&h, "sub"));
    h.key(Key::Delete);
    assert!(has_text(
        &h,
        "将从归档中删除“sub”及其中的 1 个文件。原归档在成功前不会被修改。"
    ));
    h.click(Role::Button, "删除");
    idle(&mut h);
    assert!(h.app.is_browsing(), "{:?}", h.app.last_error());
    let left = ["empty", "data.bin", "notes.md", "readme.txt", "中文.txt"];
    assert_eq!(h.app.row_names(), left);
    // The folder is gone: it is neither in the list nor in the tree, and cannot be entered.
    assert!(h.find(Role::TreeItem, "sub").is_none());
    h.app.enter_dir("files/sub");
    h.frame();
    assert_eq!(h.app.current_dir(), "files");
    assert_eq!(h.app.row_names(), left);
}

#[test]
fn rename_checks_the_name_before_touching_the_archive() {
    let (_tmp, archive) = fixture();
    let mut h = opened(&archive, (1100.0, 720.0), theme::light());
    h.app.enter_dir("files");
    h.frame();
    h.click_at(row(&h, "data.bin"));
    h.key(Key::F2);
    // The one text box on screen is the name.
    assert_eq!(h.only(Role::TextInput).node.value(), Some("data.bin"));
    // An empty name is refused.
    h.shortcut(Shortcut::command('a'));
    h.key(Key::Backspace);
    h.key(Key::Enter);
    h.frame();
    assert!(has_alert(&h, "名称不能为空"));
    assert!(h.app.is_browsing());
    // Escape closes it and the file keeps its name.
    h.key(Key::Escape);
    h.frame();
    assert!(h.all(Role::Dialog).is_empty());
    assert_eq!(h.app.row_names(), IN_FILES);

    // A name that is taken is refused with the reason, and the dialog stays.
    h.key(Key::F2);
    h.shortcut(Shortcut::command('a'));
    h.type_text("notes.md");
    h.key(Key::Enter);
    h.frame();
    assert!(has_alert(&h, "同名条目已存在"));
    assert!(h.find(Role::Dialog, "重命名").is_some());
    h.shortcut(Shortcut::command('a'));
    h.type_text("archive.bin");
    h.key(Key::Enter);
    idle(&mut h);
    assert!(h.app.is_browsing(), "{:?}", h.app.last_error());
    assert_eq!(
        h.app.row_names(),
        [
            "empty",
            "sub",
            "archive.bin",
            "notes.md",
            "readme.txt",
            "中文.txt"
        ]
    );
    // The view stays in the folder the rename was made in.
    assert_eq!(h.app.current_dir(), "files");
}

#[test]
fn renaming_a_folder_moves_what_it_holds() {
    let (_tmp, archive) = fixture();
    let mut h = opened(&archive, (1100.0, 720.0), theme::light());
    h.app.enter_dir("files");
    h.frame();
    h.click_at(row(&h, "sub"));
    h.key(Key::F2);
    h.type_text("moved");
    h.key(Key::Enter);
    idle(&mut h);
    assert!(h.app.is_browsing(), "{:?}", h.app.last_error());
    assert_eq!(h.app.row_names()[..2], ["empty", "moved"]);
    assert!(h.find(Role::TreeItem, "moved").is_some());
    assert!(h.find(Role::TreeItem, "sub").is_none());
    // The file that was inside is in the folder under its new name.
    h.app.enter_dir("files/moved");
    h.frame();
    assert_eq!(h.app.row_names(), ["inner.txt"]);
    assert_eq!(h.app.current_dir(), "files/moved");
}

#[test]
fn a_dialog_keeps_the_keys_from_the_list() {
    let (_tmp, archive) = fixture();
    let mut h = opened(&archive, (1100.0, 720.0), theme::light());
    h.app.enter_dir("files");
    h.frame();
    h.shortcut(Shortcut::command('e'));
    h.frame();
    assert!(h.find(Role::Dialog, "解压").is_some());
    // The first field takes the keyboard, and a key for the list does nothing behind it.
    let dir = h.app.current_dir().to_string();
    h.key(Key::Backspace);
    h.frame();
    assert_eq!(h.app.current_dir(), dir);
    h.key(Key::Escape);
    h.frame();
    assert!(h.all(Role::Dialog).is_empty());
    // Closing it gives the keyboard back to the list.
    h.key(Key::Down);
    assert_eq!(h.app.selected(), ["files/empty"]);
}

#[test]
fn one_step_extraction_unpacks_next_to_the_archive() {
    let (tmp, archive) = fixture();
    let mut h = opened(&archive, (1100.0, 720.0), theme::light());
    // The archive was made in this folder, so this is where it lands. The files it was made
    // from are removed first, so that what is read afterwards was written by the extraction.
    let root = tmp.path();
    fs::remove_dir_all(root.join("files")).unwrap();
    h.click(Role::Button, "更多解压方式");
    h.frame();
    assert_eq!(menu(&h)[..2], ["解压到当前文件夹", "解压到“test”"]);
    h.click(Role::MenuItem, "解压到当前文件夹");
    idle(&mut h);
    assert!(h.app.last_error().is_none());
    assert_eq!(
        fs::read(root.join("files/readme.txt")).unwrap(),
        b"hello\nworld\n"
    );
    assert_eq!(
        fs::read(root.join("files/sub/inner.txt")).unwrap(),
        b"inner\n"
    );
    assert!(root.join("files/empty").is_dir());

    // Into a folder named after the archive, and nothing already there is replaced.
    h.click(Role::Button, "更多解压方式");
    h.frame();
    h.click(Role::MenuItem, "解压到“test”");
    idle(&mut h);
    assert!(h.app.last_error().is_none());
    assert_eq!(
        fs::read(root.join("test/files/readme.txt")).unwrap(),
        b"hello\nworld\n"
    );
    // A file that is already there keeps its content, and the status bar says what was skipped.
    fs::write(root.join("test/files/readme.txt"), b"mine\n").unwrap();
    h.click(Role::Button, "更多解压方式");
    h.frame();
    h.click(Role::MenuItem, "解压到“test”");
    idle(&mut h);
    assert!(h.app.last_error().is_none());
    assert_eq!(
        fs::read(root.join("test/files/readme.txt")).unwrap(),
        b"mine\n"
    );
    // Everything was already there from the step before: nothing was written, all was skipped.
    assert!(has_text(&h, "已解压 0 个文件，0 B；跳过 5 个已有文件"));
}

#[test]
fn the_folder_tree_follows_and_leads() {
    let (_tmp, archive) = fixture();
    let mut h = opened(&archive, (1100.0, 720.0), theme::light());
    // The tree opens down to the folder being viewed.
    h.app.enter_dir("files/sub");
    h.frame();
    assert!(h.find(Role::TreeItem, "empty").is_some());
    assert!(h.find(Role::TreeItem, "sub").is_some());
    assert_eq!(h.get(Role::TreeItem, "sub").node.is_selected(), Some(true));
    // Clicking a folder in the tree goes there.
    h.click(Role::TreeItem, "empty");
    h.frame();
    assert_eq!(h.app.current_dir(), "files/empty");
    h.click(Role::TreeItem, "test.7z");
    h.frame();
    assert_eq!(h.app.current_dir(), "");
    assert_eq!(h.app.row_names(), ["files"]);
}

#[test]
fn sorting_by_a_column_reorders_the_files_and_keeps_folders_first() {
    let (_tmp, archive) = fixture();
    let mut h = opened(&archive, (1100.0, 720.0), theme::light());
    h.app.enter_dir("files");
    h.frame();
    h.click(Role::ColumnHeader, "大小");
    h.frame();
    assert_eq!(
        h.app.row_names(),
        [
            "empty",
            "sub",
            "中文.txt",
            "notes.md",
            "readme.txt",
            "data.bin"
        ]
    );
    h.click(Role::ColumnHeader, "大小");
    h.frame();
    assert_eq!(
        h.app.row_names(),
        [
            "empty",
            "sub",
            "data.bin",
            "readme.txt",
            "notes.md",
            "中文.txt"
        ]
    );
    // The keyboard still moves through the list after sorting.
    h.key(Key::Down);
    assert_eq!(h.app.selected(), ["files/empty"]);
    h.click(Role::ColumnHeader, "名称");
    h.frame();
    assert_eq!(h.app.row_names(), IN_FILES);
}

#[test]
fn a_wrong_password_is_asked_for_again() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    fs::write(root.join("a.txt"), b"a\n").unwrap();
    let archive = root.join("secret.7z");
    format::create(
        &archive,
        FormatId::SevenZip,
        &[Source {
            path: root.join("a.txt"),
            name: "a.txt".into(),
            kind: EntryKind::File,
        }],
        &CreateOptions {
            level: Some(1),
            password: Some("right".into()),
            encrypt_names: true,
            ..Default::default()
        },
        &JobCtl::new(),
    )
    .unwrap();

    let mut h = Harness::with(
        setup().size(1100.0, 720.0).theme(theme::light()),
        AirPack::new(Some(archive.clone())),
    );
    wait(&mut h, |h| h.all(Role::Dialog).len() == 1);
    let dialog = h.only(Role::Dialog);
    assert_eq!(dialog.name(), Some("需要密码"));
    // Nothing says the password is missing before one is tried.
    assert!(!has_alert(&h, "密码不能为空"));
    // An empty password is refused with the reason, and the dialog stays.
    h.key(Key::Enter);
    h.frame();
    assert!(has_alert(&h, "密码不能为空"));
    assert!(h.find(Role::Dialog, "需要密码").is_some());
    // A wrong password comes back to the same dialog, which says why.
    h.type_text("wrong");
    h.key(Key::Enter);
    wait(&mut h, |h| has_alert(h, "密码错误，或归档已损坏"));
    assert!(h.find(Role::Dialog, "需要密码").is_some());
    assert!(!h.app.is_browsing());
    // Escape gives up without an error left behind.
    h.key(Key::Escape);
    h.frame();
    assert!(h.all(Role::Dialog).is_empty());
    assert!(!h.app.is_browsing());
    assert!(h.app.last_error().is_none());

    // The right password opens it.
    let mut h = Harness::with(
        setup().size(1100.0, 720.0).theme(theme::light()),
        AirPack::new(Some(archive)),
    );
    wait(&mut h, |h| h.all(Role::Dialog).len() == 1);
    h.type_text("right");
    h.key(Key::Enter);
    wait(&mut h, |h| h.app.is_browsing());
    assert!(h.app.is_browsing(), "{:?}", h.app.last_error());
    assert_eq!(h.app.row_names(), ["a.txt"]);
}

/// The setup the tests draw with: the glyph language is fixed, so that the reference images
/// do not depend on the locale of the machine that draws them.
fn setup() -> Setup {
    let mut fonts = cpui_test::fonts();
    fonts.cjk_language = Some("zh-CN".into());
    Setup::new().fonts(fonts)
}

/// Makes a zip whose content is encrypted and whose names are visible: it lists without a
/// password and needs one to read anything.
fn encrypted_zip(password: &str) -> (tempfile::TempDir, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    fs::write(root.join("a.txt"), b"alpha\n").unwrap();
    let archive = root.join("secret.zip");
    format::create(
        &archive,
        FormatId::Zip,
        &[Source {
            path: root.join("a.txt"),
            name: "a.txt".into(),
            kind: EntryKind::File,
        }],
        &CreateOptions {
            level: Some(1),
            password: Some(password.into()),
            ..Default::default()
        },
        &JobCtl::new(),
    )
    .unwrap();
    (tmp, archive)
}

#[test]
fn an_encrypted_archive_asks_for_the_password_before_reading() {
    let (_tmp, archive) = encrypted_zip("right");
    let mut h = opened(&archive, (1100.0, 720.0), theme::light());
    // The names are visible, so it lists; nothing can be read or changed yet.
    assert_eq!(h.app.row_names(), ["a.txt"]);
    assert!(has_text(
        &h,
        "这个归档的内容已加密：输入密码后才能读取、添加、删除或改名。"
    ));
    assert!(!enabled(&h, "添加"));
    assert!(enabled(&h, "输入密码"));

    // The preview says where to give the password instead of failing.
    h.click_at(row(&h, "a.txt"));
    h.frame();
    assert!(has_text(&h, "这个文件已加密，请先在状态栏输入密码"));
    assert!(h.app.preview_text().is_none());

    // A wrong password does not open anything; it can be given again.
    h.click(Role::Button, "输入密码");
    wait(&mut h, |h| h.find(Role::Dialog, "需要密码").is_some());
    h.type_text("wrong");
    h.key(Key::Enter);
    idle(&mut h);
    assert!(h.all(Role::Dialog).is_empty());
    assert!(enabled(&h, "重新输入密码"));
    assert!(h.app.preview_text().is_none());

    // The right password: the entry is read, and the archive can be changed.
    h.click(Role::Button, "重新输入密码");
    wait(&mut h, |h| h.find(Role::Dialog, "需要密码").is_some());
    h.type_text("right");
    h.key(Key::Enter);
    wait(&mut h, |h| h.app.preview_text().is_some());
    assert_eq!(h.app.preview_text(), Some("alpha"));
    assert!(enabled(&h, "添加"));
    assert!(!enabled(&h, "输入密码"));
}

#[test]
fn one_step_extraction_keeps_its_destination_when_a_password_is_needed() {
    let (tmp, archive) = encrypted_zip("right");
    let root = tmp.path();
    // The file the archive was made from goes, so that nothing in the folder is the source.
    fs::remove_file(root.join("a.txt")).unwrap();
    // A file is already where the one-step extraction goes.
    fs::create_dir_all(root.join("secret")).unwrap();
    fs::write(root.join("secret/a.txt"), b"mine\n").unwrap();
    let mut h = opened(&archive, (1100.0, 720.0), theme::light());
    h.click(Role::Button, "更多解压方式");
    h.frame();
    h.click(Role::MenuItem, "解压到“secret”");
    wait(&mut h, |h| h.find(Role::Dialog, "解压").is_some());
    // The dialog opens on the password, with the one-step destination and its rule.
    assert!(
        h.only(Role::TextInput)
            .node
            .value()
            .is_some_and(|dest| dest.ends_with("secret"))
    );
    assert_eq!(h.only(Role::ComboBox).node.value(), Some("跳过已有文件"));
    h.type_text("right");
    h.key(Key::Enter);
    idle(&mut h);
    assert!(h.app.last_error().is_none());
    // It went to the named folder, not next to the archive, and replaced nothing.
    assert!(!root.join("a.txt").exists());
    assert_eq!(fs::read(root.join("secret/a.txt")).unwrap(), b"mine\n");
    assert!(has_text(&h, "已解压 0 个文件，0 B；跳过 1 个已有文件"));
}

#[test]
fn clearing_the_filter_with_escape_leaves_the_keyboard_on_the_list() {
    let (_tmp, archive) = fixture();
    let mut h = opened(&archive, (1100.0, 720.0), theme::light());
    h.app.enter_dir("files");
    h.frame();
    h.shortcut(Shortcut::command('f'));
    h.type_text("note");
    h.key(Key::Enter);
    h.frame();
    assert_eq!(h.app.row_names(), ["notes.md"]);
    // From the list, Escape clears the filter.
    h.key(Key::Escape);
    h.frame();
    assert_eq!(h.app.row_names(), IN_FILES);
    // The keyboard is still on the list: the arrows move, and F2 renames.
    h.key(Key::Down);
    assert_eq!(h.app.selected(), ["files/empty"]);
    h.key(Key::F2);
    assert!(h.find(Role::Dialog, "重命名").is_some());
}

#[test]
fn a_toolbar_dialog_used_with_the_pointer_hands_the_keyboard_to_the_list() {
    let (_tmp, archive) = fixture();
    let mut h = opened(&archive, (1100.0, 720.0), theme::light());
    h.app.enter_dir("files");
    h.frame();
    h.click_at(row(&h, "data.bin"));
    h.click(Role::Button, "设置");
    h.frame();
    h.click(Role::Button, "完成");
    h.frame();
    // The keys go to the list at once: F2 renames the selected row.
    h.key(Key::F2);
    assert!(h.find(Role::Dialog, "重命名").is_some());
}

#[test]
fn a_right_click_on_the_blank_space_starts_the_selection_over_once_the_menu_closes() {
    let (_tmp, archive) = fixture();
    let mut h = opened(&archive, (1100.0, 720.0), theme::light());
    h.app.enter_dir("files");
    h.frame();
    h.click_at(row(&h, "data.bin"));
    assert_eq!(h.app.selected(), ["files/data.bin"]);
    h.secondary_click_at(blank(&h));
    assert_eq!(h.app.selected_count(), 0);
    assert!(!menu(&h).is_empty());
    h.key(Key::Escape);
    h.frame();
    assert!(menu(&h).is_empty());
    // The arrow keys start from the first row, not from where the selection was.
    h.key(Key::Down);
    assert_eq!(h.app.selected(), ["files/empty"]);
}

/// The file name of each dragged path, in order.
fn dragged_names(h: &Harness<AirPack>) -> Vec<String> {
    h.app
        .last_drag()
        .unwrap_or(&[])
        .iter()
        .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
        .collect()
}

/// Drags `from` to a point away from it, holding the button down while `ready` is waited for, as
/// a person does while the entries are extracted.
fn drag_from(h: &mut Harness<AirPack>, from: (f32, f32)) {
    h.press_at(from);
    wait(h, |h| h.app.drag_ready());
    assert!(
        h.app.drag_ready(),
        "entries were not prepared: {:?}",
        h.app.last_error()
    );
    h.move_to((from.0 + 24.0, from.1 + 24.0));
}

#[test]
fn a_row_drags_the_file_out_for_extraction() {
    let (_tmp, archive) = fixture();
    let mut h = opened(&archive, (1100.0, 720.0), theme::light());
    h.app.enter_dir("files");
    h.frame();
    let from = row(&h, "readme.txt");
    drag_from(&mut h, from);
    // The framework is handed the extracted file, named as it is in the archive.
    let paths = h.app.last_drag().expect("a drag out was started");
    assert_eq!(dragged_names(&h), ["readme.txt"]);
    assert_eq!(fs::read(&paths[0]).unwrap(), b"hello\nworld\n");
    let offered = h
        .output()
        .drag_out
        .as_ref()
        .expect("the system was asked to drag");
    assert_eq!(offered.as_files(), paths);
    assert_eq!(offered.label(), "readme.txt");
}

#[test]
fn a_row_drags_the_whole_selection_including_folders() {
    let (_tmp, archive) = fixture();
    let mut h = opened(&archive, (1100.0, 720.0), theme::light());
    h.app.enter_dir("files");
    h.frame();
    h.click_at(row(&h, "readme.txt"));
    h.hold_command(true);
    h.click_at(row(&h, "sub"));
    h.hold_command(false);
    assert_eq!(h.app.selected(), ["files/readme.txt", "files/sub"]);
    let from = row(&h, "readme.txt");
    drag_from(&mut h, from);
    let paths = h.app.last_drag().expect("a drag out was started");
    assert_eq!(dragged_names(&h), ["readme.txt", "sub"]);
    assert_eq!(fs::read(&paths[0]).unwrap(), b"hello\nworld\n");
    assert!(paths[1].is_dir());
    assert_eq!(fs::read(paths[1].join("inner.txt")).unwrap(), b"inner\n");
    let offered = h
        .output()
        .drag_out
        .as_ref()
        .expect("the system was asked to drag");
    assert_eq!(offered.label(), "2 files");
}

#[test]
fn a_folder_with_nothing_in_it_can_be_dragged() {
    let (_tmp, archive) = fixture();
    let mut h = opened(&archive, (1100.0, 720.0), theme::light());
    h.app.enter_dir("files");
    h.frame();
    let from = row(&h, "empty");
    drag_from(&mut h, from);
    let paths = h.app.last_drag().expect("a drag out was started");
    assert_eq!(dragged_names(&h), ["empty"]);
    assert!(paths[0].is_dir());
    assert_eq!(fs::read_dir(&paths[0]).unwrap().count(), 0);
}

#[test]
fn a_drag_waits_for_the_entries_to_be_extracted_while_the_button_is_held() {
    let (_tmp, archive) = fixture();
    let mut h = opened(&archive, (1100.0, 720.0), theme::light());
    h.app.enter_dir("files");
    h.frame();
    // Press and move away at once, before waiting for the extraction: the press is kept until
    // the entries are ready, and the drag starts then while the button is still held.
    let from = row(&h, "notes.md");
    h.press_at(from);
    h.move_to((from.0 + 24.0, from.1 + 24.0));
    wait(&mut h, |h| h.app.last_drag().is_some());
    let paths = h
        .app
        .last_drag()
        .expect("the drag starts once the entries are ready");
    assert_eq!(dragged_names(&h), ["notes.md"]);
    assert_eq!(fs::read(&paths[0]).unwrap(), b"# notes\n");
}

#[test]
fn a_press_released_before_the_entries_are_ready_leaves_no_drag() {
    let (_tmp, archive) = fixture();
    let mut h = opened(&archive, (1100.0, 720.0), theme::light());
    h.app.enter_dir("files");
    h.frame();
    let at = row(&h, "data.bin");
    h.press_at(at);
    h.release_at(at);
    idle(&mut h);
    assert!(h.app.last_drag().is_none());
    assert_eq!(h.app.selected(), ["files/data.bin"]);
}

#[test]
fn the_details_pane_drags_the_selection_out() {
    let (_tmp, archive) = fixture();
    let mut h = opened(&archive, (1100.0, 720.0), theme::light());
    h.app.enter_dir("files");
    h.frame();
    h.click_at(row(&h, "readme.txt"));
    h.hold_command(true);
    h.click_at(row(&h, "sub"));
    h.hold_command(false);
    h.frame();
    assert!(has_text(&h, "已选 2 项"));
    let at = h.get(Role::Label, "内容").center();
    drag_from(&mut h, at);
    let paths = h.app.last_drag().expect("a drag out was started");
    assert_eq!(dragged_names(&h), ["readme.txt", "sub"]);
    assert_eq!(fs::read(&paths[0]).unwrap(), b"hello\nworld\n");
    assert_eq!(fs::read(paths[1].join("inner.txt")).unwrap(), b"inner\n");
}

#[test]
fn the_preview_card_drags_its_file_out_as_before() {
    let (_tmp, archive) = fixture();
    let mut h = opened(&archive, (1100.0, 720.0), theme::light());
    h.app.enter_dir("files");
    h.frame();
    h.click_at(row(&h, "readme.txt"));
    wait(&mut h, |h| h.app.preview_text().is_some());
    h.frame();
    let at = h.get(Role::Label, "hello\nworld").center();
    h.press_at(at);
    h.move_to((at.0 + 24.0, at.1 + 24.0));
    let paths = h.app.last_drag().expect("a drag out was started");
    assert_eq!(dragged_names(&h), ["readme.txt"]);
    assert_eq!(fs::read(&paths[0]).unwrap(), b"hello\nworld\n");
}

/// A point in the title bar's empty space, between its title and its buttons.
#[cfg(windows)]
fn title_bar(h: &Harness<AirPack>) -> (f32, f32) {
    let minimize = h.get(Role::Button, "最小化").rect();
    (minimize.x / 2.0, minimize.y + minimize.h / 2.0)
}

/// An app with nothing open, in a window of the size the reference images have.
fn closed() -> Harness<AirPack> {
    let mut h = Harness::with(
        setup().size(1100.0, 720.0).theme(theme::light()),
        AirPack::new(None),
    );
    h.frame();
    h
}

#[test]
fn the_title_bar_is_drawn_only_on_windows() {
    let h = closed();
    for name in ["窗口菜单", "最小化", "最大化", "关闭"] {
        assert_eq!(
            h.find(Role::Button, name).is_some(),
            cfg!(windows),
            "{name}"
        );
    }
}

#[cfg(windows)]
#[test]
fn the_buttons_of_the_title_bar_do_what_they_say() {
    let mut h = closed();
    assert!(h.click(Role::Button, "最小化").minimize_window);
    assert_eq!(h.click(Role::Button, "最大化").window_maximized, Some(true));
    assert!(h.click(Role::Button, "关闭").request_close);
    // The icon opens the window menu under the pointer.
    let icon = h.get(Role::Button, "窗口菜单").rect();
    let menu = h.click_at((icon.x + icon.w / 2.0, icon.y + icon.h / 2.0));
    assert!(menu.window_menu.is_some());
    // None of them takes the keyboard, as on the system's title bar: Enter, which activates
    // a button that has it, does nothing.
    assert!(h.focused().is_none());
    let enter = h.key(Key::Enter);
    assert!(!enter.request_close && !enter.minimize_window);
}

#[cfg(windows)]
#[test]
fn the_title_bar_moves_and_maximizes_the_window_as_the_system_one_does() {
    let mut h = closed();
    let at = title_bar(&h);
    // Dragging its empty space moves the window. The press starts elsewhere than the clicks
    // below, which otherwise count towards them.
    let from = (at.0 - 40.0, at.1);
    h.press_at(from);
    assert!(h.move_to(at).drag_window);
    h.release_at(at);
    // A double click there maximizes or restores it.
    h.click_at(at);
    assert!(h.click_at(at).title_bar_double_click);
    // A right click there shows the window menu.
    assert!(h.secondary_click_at(at).window_menu.is_some());
}

#[cfg(windows)]
#[test]
fn a_press_on_the_title_bar_keeps_the_keyboard_on_the_list() {
    let (_tmp, archive) = fixture();
    let mut h = opened(&archive, (1100.0, 720.0), theme::light());
    h.app.enter_dir("files");
    h.frame();
    h.click_at(row(&h, "data.bin"));
    h.click_at(title_bar(&h));
    // The keys still go to the list: F2 renames the selected row.
    h.key(Key::F2);
    assert!(h.find(Role::Dialog, "重命名").is_some());
}

#[cfg(windows)]
#[test]
fn a_press_on_the_title_bar_keeps_the_keyboard_in_a_dialog() {
    let (_tmp, archive) = fixture();
    let mut h = opened(&archive, (1100.0, 720.0), theme::light());
    h.app.enter_dir("files");
    h.frame();
    h.click_at(row(&h, "data.bin"));
    h.key(Key::F2);
    assert!(h.find(Role::Dialog, "重命名").is_some());
    // The bar is above the dialog's backdrop: the press neither closes it nor takes the
    // keyboard from its text box.
    h.click_at(title_bar(&h));
    assert!(h.find(Role::Dialog, "重命名").is_some());
    h.shortcut(Shortcut::command('a'));
    h.type_text("archive.bin");
    assert_eq!(h.only(Role::TextInput).node.value(), Some("archive.bin"));
}

#[cfg(windows)]
#[test]
fn a_press_on_the_title_bar_keeps_the_keyboard_in_the_filter() {
    let (_tmp, archive) = fixture();
    let mut h = opened(&archive, (1100.0, 720.0), theme::light());
    h.app.enter_dir("files");
    h.frame();
    h.shortcut(Shortcut::command('f'));
    h.click_at(title_bar(&h));
    // The filter still takes what is typed, and Backspace edits it.
    h.type_text("notex");
    h.frame();
    assert_eq!(h.app.row_names(), Vec::<&str>::new());
    h.key(Key::Backspace);
    h.frame();
    assert_eq!(h.app.row_names(), ["notes.md"]);
}

#[cfg(windows)]
#[test]
fn a_press_on_the_title_bar_keeps_the_keyboard_in_the_tree() {
    let (_tmp, archive) = fixture();
    let mut h = opened(&archive, (1100.0, 720.0), theme::light());
    h.app.enter_dir("files/sub");
    h.frame();
    h.click(Role::TreeItem, "empty");
    h.frame();
    assert_eq!(h.app.current_dir(), "files/empty");
    h.click_at(title_bar(&h));
    // The keys still go to the tree: Down goes to the folder below, which the list would
    // not do.
    h.key(Key::Down);
    assert_eq!(h.app.current_dir(), "files/sub");
}

#[test]
fn compress_sources_open_the_create_dialog_prefilled() {
    let tmp = tempfile::tempdir().unwrap();
    let exe = tmp.path().join("app.exe");
    fs::write(&exe, b"exe").unwrap();
    let expected_dest = tmp.path().join("app.7z");
    let mut h = Harness::with(
        setup().size(1100.0, 720.0).theme(theme::light()),
        AirPack::with_settings(
            None,
            Settings {
                auto_update: false,
                ..Default::default()
            },
            None,
        )
        .with_compress_sources(vec![exe.clone()]),
    );
    h.frame();
    assert!(h.find(Role::Dialog, "新建归档").is_some());
    assert!(has_text(&h, &exe.display().to_string()));
    let values: Vec<String> = h
        .all(Role::TextInput)
        .iter()
        .filter_map(|input| input.node.value().map(str::to_string))
        .collect();
    assert!(
        values
            .iter()
            .any(|value| value == &expected_dest.display().to_string()),
        "{values:?}"
    );
    let dest_input = h
        .all(Role::TextInput)
        .into_iter()
        .find(|input| input.node.value() == Some(expected_dest.display().to_string().as_str()))
        .unwrap();
    assert!(
        dest_input.rect().w > 200.0,
        "the destination field is too narrow: {}",
        dest_input.rect().w
    );
    // The last text field is the split-volume size; 100 bytes splits this small archive.
    let volume = h.all(Role::TextInput).last().unwrap().center();
    h.click_at(volume);
    h.type_text("100");
    h.frame();
    h.click(Role::Button, "创建");
    h.frame();
    let first = tmp.path().join("app.7z.001");
    wait(&mut h, |h| first.exists() && !h.app.is_busy());
    assert!(first.exists(), "{:?}", h.app.last_error());
    assert!(h.find(Role::Dialog, "新建归档").is_none());
    let (joined, _guard) = airpack_core::volumes::join(&first).unwrap();
    let info =
        airpack_core::format::list(&joined, &airpack_core::format::OpenOptions::default()).unwrap();
    assert!(info.entries.iter().any(|entry| entry.path == "app.exe"));
}

#[test]
fn compression_panel_creates_tar_gz_and_updates_the_destination() {
    let tmp = tempfile::tempdir().unwrap();
    let exe = tmp.path().join("app.exe");
    fs::write(&exe, b"exe").unwrap();
    let mut h = Harness::with(
        setup().size(1100.0, 720.0).theme(theme::light()),
        AirPack::with_settings(
            None,
            Settings {
                auto_update: false,
                ..Default::default()
            },
            None,
        )
        .with_compress_sources(vec![exe]),
    );
    h.frame();
    let format = h.all(Role::ComboBox)[0].center();
    h.click_at(format);
    h.frame();
    h.click(Role::ListBoxOption, "tar.gz");
    h.frame();
    assert_eq!(h.only(Role::ComboBox).node.value(), Some("tar.gz"));
    let expected = tmp.path().join("app.tar.gz");
    let values: Vec<String> = h
        .all(Role::TextInput)
        .iter()
        .filter_map(|input| input.node.value().map(str::to_string))
        .collect();
    assert!(
        values
            .iter()
            .any(|value| value == &expected.display().to_string()),
        "{values:?}"
    );
    h.click(Role::Button, "创建");
    h.frame();
    wait(&mut h, |h| expected.exists() && !h.app.is_busy());
    assert!(expected.exists(), "{:?}", h.app.last_error());
    let info = airpack_core::format::list(&expected, &airpack_core::format::OpenOptions::default())
        .unwrap();
    assert_eq!(info.format, FormatId::TarGz);
    assert!(info.entries.iter().any(|entry| entry.path == "app.exe"));
}
