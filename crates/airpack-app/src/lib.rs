//! AirPack's desktop application: a file-manager-shaped archive browser in the visual
//! language of modern Windows file managers, with an orange accent.

#![warn(missing_docs)]

mod jobs;
mod state;
pub mod theme;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::mpsc::TryRecvError;

use airpack_core::format::{Change, CreateOptions, ExtractOptions, UpdateOptions};
use airpack_core::model::EntryKind;
use airpack_core::safety::Overwrite;
use airpack_core::{Error, FormatId, Limits, Selection, sources};
use cpui::{Align, App, Appearance, Bitmap, IconName, Options, TableColumn, Ui, Waker};
use state::{Browser, size_text};

const FILE_FILTERS: &[&str] = &[
    "7z", "zip", "ipa", "ipsw", "rar", "iso", "cab", "rpm", "cpio", "tar", "gz", "tgz", "bz2",
    "tbz2", "tbz", "xz", "txz", "zst", "tzst",
];
const OPEN_KEY: &str = "open archive";
const EXTRACT_DEST_KEY: &str = "extract destination";
const CREATE_DEST_KEY: &str = "create destination";
const CREATE_FILES_KEY: &str = "create files";
const CREATE_FOLDER_KEY: &str = "create folder";
const DIALOG_PASSWORD: &str = "password";
const DIALOG_EXTRACT: &str = "extract";
const DIALOG_CREATE: &str = "create";
const DIALOG_ERROR: &str = "error";
const DIALOG_ADD: &str = "add to archive";
const DIALOG_RENAME: &str = "rename entry";
const DIALOG_DELETE: &str = "delete entries";
const ADD_FILES_KEY: &str = "add files";
const ADD_FOLDER_KEY: &str = "add folder";

/// What the main area shows when no archive is open.
enum Screen {
    /// Nothing open.
    Empty,
    /// An archive is loading.
    Loading,
}

/// What the preview panel shows.
enum PreviewState {
    /// No preview.
    None,
    /// The entry is being extracted.
    Pending,
    /// Text of the entry.
    Text(String),
    /// A decoded image.
    Image(Bitmap),
    /// A short message instead of a preview.
    Notice(String),
    /// The preview failed.
    Failed(String),
}

/// A row the user picked or a request to clear the preview.
enum Picked {
    /// An entry to preview or to open with another program.
    Entry {
        archive: PathBuf,
        entry: String,
        size: u64,
        password: Option<String>,
        open: bool,
    },
    /// Nothing previewable is selected.
    Clear,
}

/// Extract dialog state.
struct ExtractState {
    dest: String,
    overwrite: usize,
    only_selected: bool,
    password: String,
}

impl Default for ExtractState {
    fn default() -> Self {
        Self {
            dest: String::new(),
            overwrite: 0,
            only_selected: true,
            password: String::new(),
        }
    }
}

/// Add-to-archive dialog state.
#[derive(Default)]
struct AddState {
    sources: Vec<PathBuf>,
}

/// Create dialog state.
struct CreateState {
    dest: String,
    sources: Vec<PathBuf>,
    format: FormatId,
    level: u8,
    password: String,
    encrypt_names: bool,
    dictionary: String,
    solid: String,
    threads: String,
}

impl Default for CreateState {
    fn default() -> Self {
        Self {
            dest: String::new(),
            sources: Vec::new(),
            format: FormatId::SevenZip,
            level: 5,
            password: String::new(),
            encrypt_names: false,
            dictionary: String::new(),
            solid: String::new(),
            threads: String::new(),
        }
    }
}

/// The application.
pub struct AirPack {
    browser: Option<Browser>,
    screen: Screen,
    job: Option<jobs::Job>,
    dark: bool,
    toast: Option<(String, bool)>,
    error: Option<String>,
    pending_open: Option<PathBuf>,
    pwd_input: String,
    extract: ExtractState,
    create: CreateState,
    add: AddState,
    rename_input: String,
    delete_pending: bool,
    sfx_checked: bool,
    sfx_temp: Option<tempfile::TempPath>,
    sfx_dest: Option<PathBuf>,
    preview: PreviewState,
    preview_entry: Option<String>,
    preview_file: Option<PathBuf>,
    preview_dir: Option<tempfile::TempDir>,
    preview_aux: Option<jobs::Job>,
    open_dirs: Vec<tempfile::TempDir>,
    start: Option<PathBuf>,
    job_fraction: f32,
}

impl AirPack {
    /// Creates the app, optionally opening an archive given on the command line.
    pub fn new(start: Option<PathBuf>) -> Self {
        Self {
            browser: None,
            screen: Screen::Empty,
            job: None,
            dark: false,
            toast: None,
            error: None,
            pending_open: None,
            pwd_input: String::new(),
            extract: ExtractState::default(),
            create: CreateState::default(),
            add: AddState::default(),
            rename_input: String::new(),
            delete_pending: false,
            sfx_checked: false,
            sfx_temp: None,
            sfx_dest: None,
            preview: PreviewState::None,
            preview_entry: None,
            preview_file: None,
            preview_dir: None,
            preview_aux: None,
            open_dirs: Vec::new(),
            start,
            job_fraction: 0.0,
        }
    }

    fn start_list(&mut self, path: PathBuf, password: Option<String>, waker: Waker) {
        self.clear_preview();
        self.screen = Screen::Loading;
        self.browser = None;
        self.job = Some(jobs::spawn_list(path, password, waker));
    }

    fn poll_job(&mut self, waker: Waker) {
        let Some(job) = &self.job else { return };
        match job.rx.try_recv() {
            Ok(done) => {
                self.job = None;
                self.handle_done(done, waker);
            }
            Err(TryRecvError::Empty) => {
                let (_, _, bd, bt) = job.ctl.snapshot();
                self.job_fraction = if bt == 0 {
                    0.0
                } else {
                    (bd as f32 / bt as f32).clamp(0.0, 1.0)
                };
            }
            Err(TryRecvError::Disconnected) => {
                self.job = None;
                self.error = Some("后台任务异常结束".into());
            }
        }
    }

    fn handle_done(&mut self, done: jobs::JobDone, waker: Waker) {
        match done {
            jobs::JobDone::Listed {
                path,
                password,
                result,
            } => match result {
                Ok(info) => {
                    let count = info.entries.len();
                    self.browser = Some(Browser::new(path, info, password));
                    self.screen = Screen::Empty;
                    self.toast = Some((format!("已打开，{count} 个条目"), true));
                }
                Err(Error::PasswordRequired) => {
                    self.pending_open = Some(path);
                    self.pwd_input.clear();
                    self.screen = Screen::Empty;
                }
                Err(e) => {
                    self.screen = Screen::Empty;
                    self.error = Some(e.to_string());
                }
            },
            jobs::JobDone::Extracted(result) => {
                let sfx_dest = self.sfx_dest.take();
                self.sfx_temp = None;
                match result {
                    Ok(r) => {
                        let message = match sfx_dest {
                            Some(dest) => format!("已解压到 {}", dest.display()),
                            None => format!("解压完成：{} 个文件，{}", r.files, size_text(r.bytes)),
                        };
                        self.toast = Some((message, true));
                    }
                    Err(Error::Cancelled) => self.toast = Some(("已取消".into(), true)),
                    Err(e) => self.error = Some(e.to_string()),
                }
            }
            jobs::JobDone::Created {
                path,
                password,
                result,
            } => match result {
                Ok(()) => {
                    self.toast = Some((format!("已创建 {}", path.display()), true));
                    self.start_list(path, password, waker);
                }
                Err(Error::Cancelled) => self.toast = Some(("已取消".into(), true)),
                Err(e) => self.error = Some(e.to_string()),
            },
            jobs::JobDone::Updated {
                path,
                password,
                result,
            } => match result {
                Ok(r) => {
                    self.toast = Some((
                        format!(
                            "已更新：+{} ~{} -{} →{}",
                            r.added, r.replaced, r.removed, r.renamed
                        ),
                        true,
                    ));
                    self.start_list(path, password, waker);
                }
                Err(Error::Cancelled) => self.toast = Some(("已取消".into(), true)),
                Err(e) => self.error = Some(e.to_string()),
            },
            jobs::JobDone::Preview { .. } | jobs::JobDone::OpenReady { .. } => {}
            jobs::JobDone::Tested(result) => match result {
                Ok(r) => {
                    self.toast = Some((
                        format!("完整性检查通过：{} 个文件，{}", r.files, size_text(r.bytes)),
                        true,
                    ));
                }
                Err(Error::Cancelled) => self.toast = Some(("已取消".into(), true)),
                Err(e) => self.error = Some(format!("测试失败：{e}")),
            },
        }
    }

    fn start_extract(&mut self, password: Option<String>, waker: Waker) {
        let Some(b) = &self.browser else { return };
        let dest = if self.extract.dest.trim().is_empty() {
            b.path
                .parent()
                .map_or_else(|| PathBuf::from("."), Path::to_path_buf)
        } else {
            PathBuf::from(self.extract.dest.trim())
        };
        let selection = if self.extract.only_selected {
            b.selection()
        } else {
            Selection::All
        };
        let overwrite = match self.extract.overwrite {
            1 => Overwrite::Skip,
            2 => Overwrite::Rename,
            _ => Overwrite::Replace,
        };
        let (bytes, files) = match &selection {
            Selection::All => (
                b.entries
                    .iter()
                    .filter(|e| e.kind == EntryKind::File)
                    .map(|e| e.size)
                    .sum(),
                b.entries
                    .iter()
                    .filter(|e| e.kind == EntryKind::File)
                    .count() as u64,
            ),
            Selection::Paths(paths) => (
                b.entries
                    .iter()
                    .filter(|e| paths.contains(&e.path))
                    .map(|e| e.size)
                    .sum(),
                paths.len() as u64,
            ),
        };
        let options = ExtractOptions {
            overwrite,
            limits: Limits::default(),
            selection,
            password,
            flatten: false,
        };
        let label = format!("解压到 {}", dest.display());
        self.job = Some(jobs::spawn_extract(
            b.path.clone(),
            dest,
            options,
            label,
            (bytes, files),
            waker,
        ));
    }

    fn start_create(&mut self, password: Option<String>, waker: Waker) {
        if self.create.dest.trim().is_empty() {
            self.error = Some("请先选择归档路径".into());
            return;
        }
        if self.create.sources.is_empty() {
            self.error = Some("请先添加要压缩的文件或文件夹".into());
            return;
        }
        let dest = PathBuf::from(self.create.dest.trim());
        let list = match sources::collect(&self.create.sources) {
            Ok(s) => s,
            Err(e) => {
                self.error = Some(e.to_string());
                return;
            }
        };
        let bytes = list
            .iter()
            .filter(|s| s.kind == EntryKind::File)
            .filter_map(|s| std::fs::metadata(&s.path).ok())
            .map(|m| m.len())
            .sum();
        let files = list.iter().filter(|s| s.kind == EntryKind::File).count() as u64;
        let parse = |text: &str, off: bool| -> Option<u64> {
            if text.trim().is_empty() {
                None
            } else if off {
                airpack_core::size::parse_or_off(text)
            } else {
                airpack_core::size::parse(text)
            }
        };
        let dictionary = match parse(&self.create.dictionary, false) {
            Some(v) => match u32::try_from(v) {
                Ok(d) => Some(d),
                Err(_) => {
                    self.error = Some("字典大小过大".into());
                    return;
                }
            },
            None if self.create.dictionary.trim().is_empty() => None,
            None => {
                self.error = Some("字典大小格式不正确，例如 32m".into());
                return;
            }
        };
        let solid_block = match parse(&self.create.solid, true) {
            Some(v) => Some(v),
            None if self.create.solid.trim().is_empty() => None,
            None => {
                self.error = Some("solid 块大小格式不正确，例如 64m 或 off".into());
                return;
            }
        };
        let threads = if self.create.threads.trim().is_empty() {
            None
        } else {
            match self.create.threads.trim().parse::<u32>() {
                Ok(t) => Some(t),
                Err(_) => {
                    self.error = Some("线程数必须是整数".into());
                    return;
                }
            }
        };
        let options = CreateOptions {
            password,
            encrypt_names: self.create.encrypt_names,
            level: Some(self.create.level),
            dictionary,
            solid_block,
            threads,
        };
        self.job = Some(jobs::spawn_create(
            dest,
            self.create.format,
            list,
            options,
            (bytes, files),
            waker,
        ));
    }

    fn cancel_preview(&mut self) {
        if let Some(job) = self.preview_aux.take() {
            job.ctl.cancel();
        }
    }

    fn clear_preview(&mut self) {
        self.cancel_preview();
        self.preview = PreviewState::None;
        self.preview_entry = None;
        self.preview_file = None;
        self.preview_dir = None;
    }

    fn poll_preview(&mut self, waker: Waker) {
        let Some(job) = &self.preview_aux else { return };
        match job.rx.try_recv() {
            Ok(jobs::JobDone::Preview { entry, result }) => {
                self.preview_aux = None;
                match result {
                    Ok(payload) => {
                        self.preview_file = Some(payload.file.clone());
                        self.preview_dir = Some(payload.dir);
                        let ext = entry.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
                        self.preview = if payload.truncated {
                            PreviewState::Notice(
                                "文件较大，只提取了前 256 KiB；可双击用其他程序打开".into(),
                            )
                        } else if ext == "png" {
                            match Bitmap::from_png(&payload.bytes) {
                                Ok(bitmap) => PreviewState::Image(bitmap),
                                Err(_) => PreviewState::Notice("无法解码这张 PNG 图片".into()),
                            }
                        } else if ext == "jpg" || ext == "jpeg" {
                            match Bitmap::from_jpeg(&payload.bytes) {
                                Ok(bitmap) => PreviewState::Image(bitmap),
                                Err(_) => PreviewState::Notice("无法解码这张 JPEG 图片".into()),
                            }
                        } else {
                            PreviewState::Text(String::from_utf8_lossy(&payload.bytes).into_owned())
                        };
                    }
                    Err(e) => self.preview = PreviewState::Failed(e.to_string()),
                }
            }
            Ok(jobs::JobDone::OpenReady { result, .. }) => {
                self.preview_aux = None;
                match result {
                    Ok((path, dir)) => {
                        self.open_dirs.push(dir);
                        if let Err(e) = open_with_os(&path) {
                            self.error = Some(format!("无法打开文件：{e}"));
                        }
                    }
                    Err(e) => self.error = Some(e.to_string()),
                }
            }
            Ok(_) => {}
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => {
                self.preview_aux = None;
                self.preview = PreviewState::Failed("预览任务异常结束".into());
            }
        }
        let _ = waker;
    }

    fn request_preview(
        &mut self,
        archive: PathBuf,
        entry: String,
        size: u64,
        password: Option<String>,
        waker: Waker,
    ) {
        if self.preview_entry.as_deref() == Some(entry.as_str()) {
            return;
        }
        self.cancel_preview();
        self.preview_entry = Some(entry.clone());
        self.preview_file = None;
        self.preview_dir = None;
        if size > 16 * 1024 * 1024 {
            self.preview = PreviewState::Notice("文件较大，双击可用其他程序打开".into());
            return;
        }
        self.preview = PreviewState::Pending;
        self.preview_aux = Some(jobs::spawn_preview(
            archive,
            entry,
            password,
            256 * 1024,
            waker,
        ));
    }

    fn request_open(
        &mut self,
        archive: PathBuf,
        entry: String,
        password: Option<String>,
        waker: Waker,
    ) {
        let cached = self.preview_file.clone();
        if self.preview_entry.as_deref() == Some(entry.as_str())
            && let Some(file) = cached
        {
            self.open_file(&file);
            return;
        }
        self.cancel_preview();
        self.preview_aux = Some(jobs::spawn_open(archive, entry, password, waker));
    }

    /// If this executable carries an appended archive, extract it next to itself.
    fn start_sfx(&mut self, waker: Waker) {
        let Ok(exe) = std::env::current_exe() else {
            return;
        };
        match airpack_core::sfx::read_payload(&exe) {
            Ok(Some(payload)) => match airpack_core::sfx::payload_to_temp(&exe, payload) {
                Ok(temp) => {
                    let dest = airpack_core::sfx::extraction_dir(&exe);
                    let options = ExtractOptions {
                        overwrite: Overwrite::Skip,
                        limits: Limits::default(),
                        selection: Selection::All,
                        password: None,
                        flatten: false,
                    };
                    self.job = Some(jobs::spawn_extract(
                        temp.to_path_buf(),
                        dest.clone(),
                        options,
                        "自解压".into(),
                        (0, 0),
                        waker,
                    ));
                    self.sfx_temp = Some(temp);
                    self.sfx_dest = Some(dest);
                }
                Err(e) => self.error = Some(e.to_string()),
            },
            Ok(None) => {}
            Err(e) => self.error = Some(e.to_string()),
        }
    }

    fn start_update(&mut self, changes: Vec<Change>, waker: Waker) {
        let Some(b) = &self.browser else { return };
        let path = b.path.clone();
        let format_id = b.format;
        let options = UpdateOptions {
            password: b.password.clone(),
            encrypt_names: false,
            level: None,
            dictionary: None,
            solid_block: None,
            threads: None,
        };
        self.job = Some(jobs::spawn_update(
            path,
            format_id,
            changes,
            options,
            "更新归档".into(),
            waker,
        ));
    }

    fn start_test(&mut self, waker: Waker) {
        let Some(b) = &self.browser else { return };
        let totals = (
            b.entries.iter().map(|e| e.size).sum(),
            b.entries
                .iter()
                .filter(|e| e.kind == EntryKind::File)
                .count() as u64,
        );
        self.job = Some(jobs::spawn_test(
            b.path.clone(),
            b.password.clone(),
            totals,
            waker,
        ));
    }

    fn top_bar(&mut self, ui: &mut Ui<'_>) {
        ui.row().w_fill().p(12).gap(8).children(|ui| {
            ui.heading("AirPack");
            ui.spacer();
            if ui
                .button("打开")
                .icon(IconName::FolderOpen)
                .primary()
                .clicked()
            {
                ui.show_file_dialog(
                    OPEN_KEY,
                    cpui::FileDialog::open_file()
                        .title("打开归档")
                        .filter("归档", FILE_FILTERS),
                );
            }
            let ready = self.browser.is_some() && self.job.is_none();
            if ui
                .button("解压")
                .icon(IconName::Download)
                .ghost()
                .disabled(!ready)
                .clicked()
            {
                if let Some(b) = &self.browser
                    && self.extract.dest.is_empty()
                {
                    self.extract.dest = b
                        .path
                        .parent()
                        .map_or_else(|| ".".into(), |p| p.display().to_string());
                }
                ui.open_dialog(DIALOG_EXTRACT);
            }
            if ui
                .button("新建")
                .icon(IconName::FilePlus)
                .ghost()
                .disabled(self.job.is_some())
                .clicked()
            {
                ui.open_dialog(DIALOG_CREATE);
            }
            let can_edit = self.browser.is_some() && self.job.is_none();
            let selected = self.browser.as_ref().map_or(0, |b| b.selected.len());
            if ui
                .button("添加")
                .icon(IconName::FilePlus)
                .ghost()
                .disabled(!can_edit)
                .clicked()
            {
                self.add.sources.clear();
                ui.open_dialog(DIALOG_ADD);
            }
            if ui
                .button("删除")
                .icon(IconName::Trash)
                .ghost()
                .disabled(!can_edit || selected == 0)
                .clicked()
            {
                self.delete_pending = true;
            }
            if ui
                .button("改名")
                .ghost()
                .disabled(!can_edit || selected != 1)
                .clicked()
            {
                if let Some(b) = &self.browser
                    && let Some(path) = b.selected.iter().next()
                {
                    self.rename_input = path.rsplit('/').next().unwrap_or(path).to_string();
                }
                ui.open_dialog(DIALOG_RENAME);
            }
            if ui
                .button("测试")
                .icon(IconName::Check)
                .ghost()
                .disabled(!ready)
                .clicked()
            {
                let waker = ui.waker();
                self.start_test(waker);
            }
            let label = if self.dark { "浅色" } else { "深色" };
            if ui.button(label).ghost().tooltip("切换外观").clicked() {
                self.dark = !self.dark;
                ui.set_appearance(if self.dark {
                    Appearance::Dark
                } else {
                    Appearance::Light
                });
            }
        });
    }

    fn path_bar(&mut self, ui: &mut Ui<'_>) {
        let Some(browser) = &mut self.browser else {
            return;
        };
        let crumbs = browser.breadcrumbs();
        let at_root = browser.dir.is_empty();
        ui.row().w_fill().px(12).py(6).gap(4).children(|ui| {
            if ui
                .button("上一级")
                .icon(IconName::ArrowUp)
                .ghost()
                .small()
                .disabled(at_root)
                .clicked()
            {
                browser.up();
            }
            for (label, dir) in &crumbs {
                let here = &browser.dir == dir;
                if ui.button(label).ghost().small().disabled(here).clicked() {
                    browser.enter(dir);
                }
            }
            ui.spacer();
            ui.text_input(&mut browser.filter)
                .placeholder("筛选")
                .icon(IconName::Search)
                .w(240);
        });
    }

    fn table_ui(&mut self, ui: &mut Ui<'_>) -> Option<Picked> {
        let Some(browser) = &mut self.browser else {
            return None;
        };
        let rows = browser.children();
        if rows.is_empty() {
            if browser.filter.is_empty() {
                ui.empty("这个目录是空的");
            } else {
                ui.empty("没有匹配的条目");
            }
            return None;
        }
        let mut selected: BTreeSet<usize> = rows
            .iter()
            .enumerate()
            .filter(|(_, c)| browser.selected.contains(&c.path))
            .map(|(i, _)| i)
            .collect();
        let mut sort = browser.sort;
        let columns = [
            TableColumn::new("名称").w_fill().sortable().resizable(),
            TableColumn::new("大小").w(110).align(Align::End).sortable(),
            TableColumn::new("压缩后")
                .w(110)
                .align(Align::End)
                .sortable(),
            TableColumn::new("方法").w(130),
        ];
        let response = ui
            .table(&columns, rows.len())
            .row_height(32)
            .h_fill()
            .selection(&mut selected)
            .sort(&mut sort)
            .show(|row, i| {
                let child = &rows[i];
                let icon = if child.is_dir {
                    IconName::Folder
                } else {
                    file_icon(&child.name)
                };
                row.cell(|ui| {
                    ui.row().gap(8).children(|ui| {
                        ui.icon(icon).size(16);
                        ui.text(&child.name);
                    });
                });
                row.text(if child.is_dir {
                    String::new()
                } else {
                    size_text(child.size)
                });
                row.text(if child.is_dir || child.packed == 0 {
                    String::new()
                } else {
                    size_text(child.packed)
                });
                row.text(if child.is_dir {
                    "文件夹".to_string()
                } else if child.encrypted {
                    "加密".to_string()
                } else if child.method.is_empty() {
                    String::new()
                } else {
                    child.method.clone()
                });
            });
        if response.changed() {
            browser.selected = selected.iter().map(|i| rows[*i].path.clone()).collect();
        }
        if response.sort_changed() {
            browser.sort = sort;
        }
        let activated = response.activated();
        let mut picked = None;
        if let Some(i) = activated {
            if rows[i].is_dir {
                browser.enter(&rows[i].path);
            } else {
                picked = Some(Picked::Entry {
                    archive: browser.path.clone(),
                    entry: rows[i].path.clone(),
                    size: rows[i].size,
                    password: browser.password.clone(),
                    open: true,
                });
            }
        } else if selected.len() == 1 {
            let i = *selected.iter().next().expect("one index");
            if rows[i].is_dir {
                picked = Some(Picked::Clear);
            } else {
                picked = Some(Picked::Entry {
                    archive: browser.path.clone(),
                    entry: rows[i].path.clone(),
                    size: rows[i].size,
                    password: browser.password.clone(),
                    open: false,
                });
            }
        } else {
            picked = Some(Picked::Clear);
        }
        if let Some(file) = self.preview_file.clone() {
            let table_response = response.response();
            let _ = ui.drag_out(&table_response, || cpui::DragOut::files([file]));
        }
        picked
    }

    fn browser_area(&mut self, ui: &mut Ui<'_>) {
        let show = self.preview_entry.is_some() && !matches!(self.preview, PreviewState::None);
        let mut picked = None;
        ui.row().w_fill().h_fill().children(|ui| {
            ui.column().w_fill().h_fill().children(|ui| {
                picked = self.table_ui(ui);
            });
            if show {
                ui.vertical_separator();
                ui.column()
                    .w(320)
                    .h_fill()
                    .children(|ui| self.preview_ui(ui));
            }
        });
        match picked {
            Some(Picked::Entry {
                archive,
                entry,
                size,
                password,
                open,
            }) => {
                if open {
                    self.request_open(archive, entry, password, ui.waker());
                } else {
                    self.request_preview(archive, entry, size, password, ui.waker());
                }
            }
            Some(Picked::Clear) => self.clear_preview(),
            None => {}
        }
    }

    fn preview_ui(&mut self, ui: &mut Ui<'_>) {
        let entry = self.preview_entry.clone().unwrap_or_default();
        let file = self.preview_file.clone();
        let mut open_clicked = false;
        let name = entry.rsplit('/').next().unwrap_or(&entry).to_string();
        let _keep_alive = self.preview_dir.as_ref();
        ui.column().w_fill().h_fill().p(12).gap(6).children(|ui| {
            ui.text(&name);
            ui.text(&entry).muted().mono();
            match &self.preview {
                PreviewState::Pending => {
                    ui.row().gap(8).children(|ui| {
                        ui.spinner();
                        ui.text("正在提取…").muted();
                    });
                }
                PreviewState::Text(text) => {
                    ui.scroll().w_fill().h_fill().children(|ui| {
                        ui.text(text).mono();
                    });
                }
                PreviewState::Image(bitmap) => {
                    ui.image(bitmap).w(280);
                    ui.text("可从列表把文件拖到其他程序").muted();
                }
                PreviewState::Notice(message) | PreviewState::Failed(message) => {
                    ui.text(message).muted();
                }
                PreviewState::None => {}
            }
            if file.is_some() && ui.button("用其他程序打开").small().clicked() {
                open_clicked = true;
            }
        });
        if open_clicked && let Some(file) = file {
            self.open_file(&file);
        }
    }

    fn empty_ui(&mut self, ui: &mut Ui<'_>) {
        ui.column()
            .w_fill()
            .h_fill()
            .p(24)
            .gap(12)
            .children(|ui| match &self.screen {
                Screen::Loading => {
                    ui.spinner();
                    ui.text("正在读取归档…").muted();
                }
                Screen::Empty => {
                    ui.heading("打开归档，或把文件拖进窗口");
                    ui.text(
                        "支持 7z、zip、ipa、ipsw、rar、iso、cab、rpm、cpio、cpio.gz、tar、tar.gz、tar.bz2、tar.xz、tar.zst、gz、bz2、xz、zst",
                    )
                    .muted();
                    if ui
                        .button("打开归档")
                        .primary()
                        .icon(IconName::FolderOpen)
                        .clicked()
                    {
                        ui.show_file_dialog(
                            OPEN_KEY,
                            cpui::FileDialog::open_file()
                                .title("打开归档")
                                .filter("归档", FILE_FILTERS),
                        );
                    }
                    if ui
                        .button("新建归档")
                        .outline()
                        .icon(IconName::FilePlus)
                        .clicked()
                    {
                        ui.open_dialog(DIALOG_CREATE);
                    }
                }
            });
    }

    fn status_bar(&mut self, ui: &mut Ui<'_>) {
        ui.row().w_fill().px(12).py(6).gap(12).children(|ui| {
            if let Some(b) = &self.browser {
                let name = b
                    .path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                ui.text(format!("{name} · {}", b.format.name())).muted();
                ui.text(format!("{} 个条目", b.entries.len())).muted();
                if !b.selected.is_empty() {
                    ui.text(format!("已选 {}", b.selected.len())).muted();
                }
                if b.duplicate_names {
                    ui.text("含重名条目，无法更新").muted();
                }
            } else {
                ui.text("未打开归档").muted();
            }
            ui.spacer();
            if let Some(job) = &self.job {
                let (files_done, files_total, _, _) = job.ctl.snapshot();
                ui.text(&job.label).muted();
                if self.job_fraction > 0.0 {
                    ui.progress(f64::from(self.job_fraction));
                } else {
                    ui.spinner();
                }
                if files_total > 0 {
                    ui.text(format!("{files_done}/{files_total}")).muted();
                }
                ui.text(format!("{}s", job.started.elapsed().as_secs()))
                    .muted();
                if ui.button("取消").small().clicked() {
                    job.ctl.cancel();
                }
            }
        });
    }

    fn dialogs(&mut self, ui: &mut Ui<'_>) {
        if self.pending_open.is_some() && !ui.is_dialog_open(DIALOG_PASSWORD) {
            ui.open_dialog(DIALOG_PASSWORD);
        }
        if self.pending_open.is_some() {
            let mut ok = false;
            let mut cancel = false;
            ui.dialog(DIALOG_PASSWORD).title("需要密码").children(|ui| {
                ui.text("这个归档已加密，请输入密码。").muted();
                ui.text_input(&mut self.pwd_input).password().autofocus();
                ui.row().gap(8).children(|ui| {
                    if ui.button("取消").clicked() {
                        cancel = true;
                    }
                    if ui.button("打开").primary().clicked() {
                        ok = true;
                    }
                });
            });
            if cancel {
                self.pending_open = None;
                ui.close_dialog(DIALOG_PASSWORD);
            } else if ok && let Some(path) = self.pending_open.take() {
                let pwd = if self.pwd_input.is_empty() {
                    None
                } else {
                    Some(self.pwd_input.clone())
                };
                ui.close_dialog(DIALOG_PASSWORD);
                let waker = ui.waker();
                self.start_list(path, pwd, waker);
            }
        }

        if ui.is_dialog_open(DIALOG_EXTRACT) {
            let mut close = false;
            let mut run = false;
            let selected = self.browser.as_ref().map_or(0, |b| b.selected.len());
            ui.dialog(DIALOG_EXTRACT).title("解压").children(|ui| {
                ui.text("解压到").muted();
                ui.row().gap(8).children(|ui| {
                    ui.text_input(&mut self.extract.dest).w_fill();
                    if ui.button("浏览…").clicked() {
                        ui.show_file_dialog(
                            EXTRACT_DEST_KEY,
                            cpui::FileDialog::open_folder().title("选择解压目录"),
                        );
                    }
                });
                let overwrite_options = ["覆盖已有文件", "跳过已有文件", "重命名新文件"];
                ui.select(
                    &mut self.extract.overwrite,
                    &[
                        (0usize, overwrite_options[0]),
                        (1, overwrite_options[1]),
                        (2, overwrite_options[2]),
                    ],
                );
                ui.checkbox(
                    &mut self.extract.only_selected,
                    format!("仅解压所选（{selected} 项）"),
                );
                if self.browser.as_ref().is_some_and(|b| b.selected.is_empty()) {
                    self.extract.only_selected = false;
                }
                ui.text("密码（仅加密归档需要）").muted();
                ui.text_input(&mut self.extract.password).password();
                ui.row().gap(8).children(|ui| {
                    if ui.button("取消").clicked() {
                        close = true;
                    }
                    if ui
                        .button("解压")
                        .primary()
                        .icon(IconName::Download)
                        .clicked()
                    {
                        run = true;
                    }
                });
            });
            if close {
                ui.close_dialog(DIALOG_EXTRACT);
            } else if run {
                let pwd = if self.extract.password.is_empty() {
                    self.browser.as_ref().and_then(|b| b.password.clone())
                } else {
                    Some(self.extract.password.clone())
                };
                ui.close_dialog(DIALOG_EXTRACT);
                let waker = ui.waker();
                self.start_extract(pwd, waker);
            }
        }

        if ui.is_dialog_open(DIALOG_CREATE) {
            let mut close = false;
            let mut run = false;
            ui.dialog(DIALOG_CREATE).title("新建归档").children(|ui| {
                ui.text("归档文件").muted();
                ui.row().gap(8).children(|ui| {
                    ui.text_input(&mut self.create.dest).w_fill();
                    if ui.button("浏览…").clicked() {
                        ui.show_file_dialog(
                            CREATE_DEST_KEY,
                            cpui::FileDialog::save_file()
                                .title("保存归档")
                                .file_name("archive.7z"),
                        );
                    }
                });
                ui.text("要压缩的内容").muted();
                ui.row().gap(8).children(|ui| {
                    if ui.button("添加文件…").icon(IconName::FilePlus).clicked() {
                        ui.show_file_dialog(
                            CREATE_FILES_KEY,
                            cpui::FileDialog::open_files().title("选择文件"),
                        );
                    }
                    if ui
                        .button("添加文件夹…")
                        .icon(IconName::FolderPlus)
                        .clicked()
                    {
                        ui.show_file_dialog(
                            CREATE_FOLDER_KEY,
                            cpui::FileDialog::open_folder().title("选择文件夹"),
                        );
                    }
                    if !self.create.sources.is_empty() && ui.button("清空").ghost().clicked() {
                        self.create.sources.clear();
                    }
                });
                for path in self.create.sources.iter().take(5) {
                    ui.text(path.display().to_string()).muted().mono();
                }
                if self.create.sources.len() > 5 {
                    ui.text(format!("…以及另外 {} 项", self.create.sources.len() - 5))
                        .muted();
                }
                let formats: [(FormatId, &str); 11] = [
                    (FormatId::SevenZip, "7z"),
                    (FormatId::Zip, "zip"),
                    (FormatId::Tar, "tar"),
                    (FormatId::TarGz, "tar.gz"),
                    (FormatId::TarBz2, "tar.bz2"),
                    (FormatId::TarXz, "tar.xz"),
                    (FormatId::TarZstd, "tar.zst"),
                    (FormatId::Gz, "gz（单个文件）"),
                    (FormatId::Bz2, "bz2（单个文件）"),
                    (FormatId::Xz, "xz（单个文件）"),
                    (FormatId::Zstd, "zst（单个文件）"),
                ];
                ui.text("格式").muted();
                ui.select(&mut self.create.format, &formats);
                ui.text(format!("压缩级别：{}", self.create.level)).muted();
                ui.slider(&mut self.create.level, 0..=9);
                let caps = self.create.format.capabilities();
                if caps.dictionary {
                    ui.text("字典大小（留空为自动）").muted();
                    ui.text_input(&mut self.create.dictionary)
                        .placeholder("32m");
                }
                if caps.solid {
                    ui.text("solid 块大小（留空为 64m，off 为每个文件单独一块）")
                        .muted();
                    ui.text_input(&mut self.create.solid)
                        .placeholder("64m 或 off");
                }
                if caps.threads {
                    ui.text("编码线程（留空为自动）").muted();
                    ui.text_input(&mut self.create.threads).placeholder("自动");
                }
                ui.text("密码（留空则不加密）").muted();
                ui.text_input(&mut self.create.password).password();
                let caps = self.create.format.capabilities();
                ui.checkbox(&mut self.create.encrypt_names, "加密文件名（仅 7z）")
                    .disabled(!caps.encrypt_names);
                ui.row().gap(8).children(|ui| {
                    if ui.button("取消").clicked() {
                        close = true;
                    }
                    if ui.button("创建").primary().icon(IconName::Check).clicked() {
                        run = true;
                    }
                });
            });
            if close {
                ui.close_dialog(DIALOG_CREATE);
            } else if run {
                let pwd = if self.create.password.is_empty() {
                    None
                } else {
                    Some(self.create.password.clone())
                };
                ui.close_dialog(DIALOG_CREATE);
                let waker = ui.waker();
                self.start_create(pwd, waker);
            }
        }

        if ui.is_dialog_open(DIALOG_ADD) {
            let mut close = false;
            let mut run = false;
            ui.dialog(DIALOG_ADD).title("添加到归档").children(|ui| {
                ui.text("选择要添加的文件或文件夹。").muted();
                ui.row().gap(8).children(|ui| {
                    if ui.button("添加文件…").icon(IconName::FilePlus).clicked() {
                        ui.show_file_dialog(
                            ADD_FILES_KEY,
                            cpui::FileDialog::open_files().title("选择文件"),
                        );
                    }
                    if ui
                        .button("添加文件夹…")
                        .icon(IconName::FolderPlus)
                        .clicked()
                    {
                        ui.show_file_dialog(
                            ADD_FOLDER_KEY,
                            cpui::FileDialog::open_folder().title("选择文件夹"),
                        );
                    }
                    if !self.add.sources.is_empty() && ui.button("清空").ghost().clicked() {
                        self.add.sources.clear();
                    }
                });
                for path in self.add.sources.iter().take(5) {
                    ui.text(path.display().to_string()).muted().mono();
                }
                if self.add.sources.len() > 5 {
                    ui.text(format!("…以及另外 {} 项", self.add.sources.len() - 5))
                        .muted();
                }
                ui.row().gap(8).children(|ui| {
                    if ui.button("取消").clicked() {
                        close = true;
                    }
                    if ui.button("添加").primary().icon(IconName::Check).clicked() {
                        run = true;
                    }
                });
            });
            if close {
                ui.close_dialog(DIALOG_ADD);
            } else if run {
                match sources::collect(&self.add.sources) {
                    Ok(list) => {
                        let changes: Vec<Change> = list.into_iter().map(Change::Add).collect();
                        ui.close_dialog(DIALOG_ADD);
                        let waker = ui.waker();
                        self.start_update(changes, waker);
                    }
                    Err(e) => self.error = Some(e.to_string()),
                }
            }
        }

        if ui.is_dialog_open(DIALOG_RENAME) {
            let mut close = false;
            let mut run = false;
            ui.dialog(DIALOG_RENAME).title("重命名").children(|ui| {
                ui.text_input(&mut self.rename_input).autofocus();
                ui.row().gap(8).children(|ui| {
                    if ui.button("取消").clicked() {
                        close = true;
                    }
                    if ui.button("重命名").primary().clicked() {
                        run = true;
                    }
                });
            });
            if close {
                ui.close_dialog(DIALOG_RENAME);
            } else if run
                && let Some(b) = &self.browser
                && let Some(from) = b.selected.iter().next().cloned()
            {
                let parent = from.rsplit_once('/').map_or("", |(p, _)| p);
                let to = if parent.is_empty() {
                    self.rename_input.trim().to_string()
                } else {
                    format!("{parent}/{}", self.rename_input.trim())
                };
                if !self.rename_input.trim().is_empty() && to != from {
                    ui.close_dialog(DIALOG_RENAME);
                    let waker = ui.waker();
                    self.start_update(vec![Change::Rename { from, to }], waker);
                }
            }
        }

        let selected_paths: Vec<String> = self
            .browser
            .as_ref()
            .map(|b| b.selected.iter().cloned().collect())
            .unwrap_or_default();
        if !selected_paths.is_empty() && !ui.is_dialog_open(DIALOG_DELETE) && self.delete_pending {
            ui.open_dialog(DIALOG_DELETE);
        }
        if ui.is_dialog_open(DIALOG_DELETE) {
            let count = selected_paths.len();
            let mut run = false;
            if ui
                .alert_dialog(DIALOG_DELETE, "删除所选条目？")
                .description(format!(
                    "将从归档中删除 {count} 个条目。原归档在成功前不会被修改。"
                ))
                .confirm("删除")
                .danger()
                .confirmed()
            {
                run = true;
            }
            if run {
                self.delete_pending = false;
                let changes: Vec<Change> = selected_paths.into_iter().map(Change::Remove).collect();
                let waker = ui.waker();
                self.start_update(changes, waker);
            }
            if !ui.is_dialog_open(DIALOG_DELETE) {
                self.delete_pending = false;
            }
        }

        if let Some(message) = self.error.clone() {
            if !ui.is_dialog_open(DIALOG_ERROR) {
                ui.open_dialog(DIALOG_ERROR);
            }
            if ui
                .alert_dialog(DIALOG_ERROR, "操作失败")
                .description(message)
                .confirm("确定")
                .confirmed()
            {
                self.error = None;
            }
        }
    }

    fn poll_dialogs(&mut self, ui: &mut Ui<'_>, waker: &Waker) {
        if let Some(paths) = ui.file_dialog_result(OPEN_KEY)
            && let Some(path) = paths.first()
        {
            let path = path.clone();
            self.start_list(path, None, waker.clone());
        }
        if let Some(paths) = ui.file_dialog_result(EXTRACT_DEST_KEY)
            && let Some(path) = paths.first()
        {
            self.extract.dest = path.display().to_string();
        }
        if let Some(paths) = ui.file_dialog_result(CREATE_DEST_KEY)
            && let Some(path) = paths.first()
        {
            self.create.dest = path.display().to_string();
            if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
                if let Some(f) = airpack_core::detect::by_suffix(path)
                    && f.can_create()
                {
                    self.create.format = f;
                }
                let _ = ext;
            }
        }
        if let Some(paths) = ui.file_dialog_result(ADD_FILES_KEY) {
            self.add.sources.extend(paths.iter().cloned());
        }
        if let Some(paths) = ui.file_dialog_result(ADD_FOLDER_KEY) {
            self.add.sources.extend(paths.iter().cloned());
        }
        if let Some(paths) = ui.file_dialog_result(CREATE_FILES_KEY) {
            self.create.sources.extend(paths.iter().cloned());
        }
        if let Some(paths) = ui.file_dialog_result(CREATE_FOLDER_KEY) {
            self.create.sources.extend(paths.iter().cloned());
        }
    }
}

impl App for AirPack {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        let waker = ui.waker();
        if !self.sfx_checked {
            self.sfx_checked = true;
            self.start_sfx(waker.clone());
        }
        self.poll_job(waker.clone());
        self.poll_preview(waker.clone());
        self.poll_dialogs(ui, &waker);

        if self.job.is_none() && self.screen_is_empty() {
            if let Some(path) = self.start.take() {
                self.start_list(path, None, waker.clone());
            }
            if let Some(path) = ui.dropped_files().first().cloned() {
                self.start_list(path, None, waker.clone());
            }
        }

        ui.column().w_fill().h_fill().children(|ui| {
            self.top_bar(ui);
            ui.separator();
            if self.browser.is_some() {
                self.path_bar(ui);
                self.browser_area(ui);
            } else {
                self.empty_ui(ui);
            }
        });
        ui.separator();
        self.status_bar(ui);
        self.dialogs(ui);

        if let Some((message, success)) = self.toast.take() {
            if success {
                ui.toast(message).success();
            } else {
                ui.toast(message).danger();
            }
        }
        if self.job.is_some() {
            ui.request_repaint_after(airpack_core::job::PROGRESS_INTERVAL);
        }
    }
}

impl AirPack {
    /// Whether an archive is open and listed.
    pub fn is_browsing(&self) -> bool {
        self.browser.is_some()
    }

    /// The number of entries in the open archive.
    pub fn entry_count(&self) -> usize {
        self.browser.as_ref().map_or(0, |b| b.entries.len())
    }

    /// The last error shown, for tests.
    pub fn last_error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// The current directory inside the archive, for tests.
    pub fn current_dir(&self) -> &str {
        self.browser.as_ref().map_or("", |b| b.dir.as_str())
    }

    /// The text currently shown in the preview panel, for tests.
    pub fn preview_text(&self) -> Option<&str> {
        match &self.preview {
            PreviewState::Text(text) => Some(text),
            _ => None,
        }
    }

    /// Selects one path in the open archive, for tests.
    pub fn select_only(&mut self, path: &str) {
        if let Some(b) = &mut self.browser {
            b.selected.clear();
            b.selected.insert(path.to_string());
        }
    }

    /// Enters a directory by path, for tests.
    pub fn enter_dir(&mut self, path: &str) {
        if let Some(b) = &mut self.browser {
            b.enter(path);
        }
    }

    fn open_file(&mut self, file: &Path) {
        if let Err(e) = open_with_os(file) {
            self.error = Some(format!("无法打开文件：{e}"));
        }
    }

    fn screen_is_empty(&self) -> bool {
        matches!(self.screen, Screen::Empty) && self.browser.is_none()
    }
}

fn file_icon(name: &str) -> IconName {
    let ext = name.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    match ext.as_str() {
        "7z" | "zip" | "ipa" | "ipsw" | "rar" | "iso" | "cab" | "tar" | "gz" | "tgz" | "bz2"
        | "tbz2" | "tbz" | "xz" | "txz" | "zst" | "tzst" | "cpio" | "rpm" => IconName::FileArchive,
        "txt" | "md" | "log" | "csv" => IconName::FileText,
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "svg" => IconName::FileImage,
        "rs" | "c" | "h" | "cpp" | "js" | "ts" | "py" | "go" | "json" | "toml" | "yaml" | "yml" => {
            IconName::FileCode
        }
        _ => IconName::File,
    }
}

/// Runs the application, opening `start` if the command line gave one.
pub fn run(start: Option<PathBuf>) -> Result<(), cpui::Error> {
    let options = Options::new("AirPack")
        .size(1100, 720)
        .min_size(720, 480)
        .theme(theme::light());
    cpui::run(options, AirPack::new(start))
}

/// Opens a file with the system's default program.
fn open_with_os(path: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::UI::Shell::ShellExecuteW;
        use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
        let wide = |s: &std::ffi::OsStr| {
            s.encode_wide()
                .chain(std::iter::once(0))
                .collect::<Vec<u16>>()
        };
        let op = wide(std::ffi::OsStr::new("open"));
        let file = wide(path.as_os_str());
        let result = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                op.as_ptr(),
                file.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                SW_SHOWNORMAL,
            )
        };
        if (result as isize) <= 32 {
            return Err(std::io::Error::other("ShellExecuteW failed"));
        }
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(path)
            .spawn()
            .map(|_| ())
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        std::process::Command::new("xdg-open")
            .arg(path)
            .spawn()
            .map(|_| ())
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = path;
        Ok(())
    }
}
