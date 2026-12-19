//! AirPack's desktop application: an archive browser that follows the habits of a file manager.

#![warn(missing_docs)]

mod jobs;
pub mod settings;
mod state;
pub mod text;
pub mod theme;
mod updater;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::TryRecvError;
use std::time::Duration;

use airpack_core::format::{
    Change, CreateOptions, ExtractOptions, ExtractReport, Method, UpdateOptions,
};
use airpack_core::model::EntryKind;
use airpack_core::safety::Overwrite;
use airpack_core::update::LoadedManifest;
use airpack_core::{Error, FormatId, Limits, Selection, Source, sources};
#[cfg(windows)]
use cpui::accesskit::Role;
use cpui::{
    Align, App, Appearance, Bitmap, DragEnd, DragOut, FileDialog, FileDialogOutcome, IconName, Key,
    Locale, Options, Response, Shortcut, Sort, TableColumn, Tone, TreeUi, Ui, Waker,
};
#[cfg(windows)]
use cpui::{Place, Side, Widget};
use settings::{Settings, ThemeChoice};
use state::{Browser, Child, Totals, totals_of};
use text::{size_text, time_text, totals_text};
use updater::{UpdateDone, UpdateJob};

/// The PNG of the application's icon.
#[cfg(windows)]
const ICON_PNG: &[u8] = include_bytes!("../../../release/icons/airpack.png");

/// The application's icon, or `None` if the PNG that comes with it cannot be read.
#[cfg(windows)]
fn app_icon() -> Option<Bitmap> {
    Bitmap::from_png(ICON_PNG).ok()
}

/// The suffixes the open dialog offers.
const FILE_FILTERS: &[&str] = &[
    "7z", "zip", "ipa", "ipsw", "rar", "iso", "cab", "rpm", "cpio", "tar", "gz", "tgz", "bz2",
    "tbz2", "tbz", "xz", "txz", "zst", "tzst",
];
/// What to do with a file that is already at the destination, by index.
const OVERWRITE: [(usize, &str); 3] = [
    (0, "跳过已有文件"),
    (1, "重命名新文件"),
    (2, "覆盖已有文件"),
];
/// The formats the create dialog offers.
const FORMATS: [(FormatId, &str); 11] = [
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
/// The compression levels, by what they aim at.
const LEVELS: [&str; 10] = [
    "存储", "最快", "很快", "快", "较快", "标准", "较好", "好", "很好", "最好",
];
/// The compression methods offered by zip.
const ZIP_METHODS: [(Method, &str); 2] = [
    (Method::Deflate, "Deflate"),
    (Method::Store, "存储（不压缩）"),
];
/// The compression methods offered by 7z.
const SEVENZ_METHODS: [(Method, &str); 3] = [
    (Method::Lzma2, "LZMA2"),
    (Method::Lzma, "LZMA"),
    (Method::Store, "存储（不压缩）"),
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
const DIALOG_SETTINGS: &str = "settings";
const ADD_FILES_KEY: &str = "add files";
const ADD_FOLDER_KEY: &str = "add folder";
/// Every dialog this app opens.
const DIALOGS: [&str; 8] = [
    DIALOG_PASSWORD,
    DIALOG_EXTRACT,
    DIALOG_CREATE,
    DIALOG_ADD,
    DIALOG_RENAME,
    DIALOG_DELETE,
    DIALOG_SETTINGS,
    DIALOG_ERROR,
];

/// The height of a file list row.
const ROW_HEIGHT: f32 = 32.0;
/// The width of a button of the title bar Windows gets in place of the system's.
#[cfg(windows)]
const TITLE_BUTTON_WIDTH: f32 = 46.0;
/// The width of the folder pane when first shown, and the range it can be dragged to.
const TREE_WIDTH: f32 = 170.0;
const TREE_MIN: f32 = 130.0;
const TREE_MAX: f32 = 360.0;
/// The width of the details pane when first shown, and the range it can be dragged to.
const PANE_WIDTH: f32 = 260.0;
const PANE_MIN: f32 = 220.0;
const PANE_MAX: f32 = 480.0;
/// The least width left for the file list between the panes.
const LIST_MIN: f32 = 560.0;
/// The strip a list's scrollbar takes at its right edge.
const SCROLLBAR_WIDTH: f32 = 14.0;
/// How deep the folder tree follows nested folders.
const MAX_TREE_DEPTH: usize = 64;
/// How much of a file the preview reads.
const PREVIEW_BYTES: usize = 256 * 1024;
/// The largest file the preview extracts.
const PREVIEW_MAX_FILE: u64 = 16 * 1024 * 1024;
/// How many lines of text the preview shows.
const PREVIEW_LINES: usize = 200;
/// The most height a previewed picture takes.
const PREVIEW_HEIGHT: f32 = 320.0;
/// How many folders of files opened by other programs are kept.
const OPEN_DIRS_KEPT: usize = 8;
/// How long the status bar shows a message.
const NOTICE_SECONDS: Duration = Duration::from_secs(8);
/// How long preparing a drag must take before the status bar mentions it, so that a plain
/// click on a row does not flash the message.
const DRAG_NOTICE_AFTER: Duration = Duration::from_millis(250);
/// The shortest path bar's filter box.
const FILTER_WIDTH: f32 = 220.0;
/// The declared widths of the file list's columns, with the name column resized to fill the
/// table until the user drags a column edge.
const FILE_COLUMN_WIDTHS: [f32; 5] = [220.0, 76.0, 76.0, 92.0, 124.0];
/// The gap cpui's table leaves around and between its columns.
const TABLE_COLUMN_GAP: f32 = 12.0;
/// The table frame's inner padding on the left and right together.
const TABLE_FRAME_WIDTH: f32 = 2.0;
/// The narrowest width a column can be dragged to.
const COLUMN_MIN_WIDTH: f32 = 40.0;

/// The width the name column takes to fill a table `available` pixels wide, before the user
/// drags any column edge.
fn auto_name_width(available: f32) -> f32 {
    let fixed: f32 = FILE_COLUMN_WIDTHS[1..].iter().sum();
    let gaps = TABLE_COLUMN_GAP * (FILE_COLUMN_WIDTHS.len() + 1) as f32;
    (available - TABLE_FRAME_WIDTH - gaps - fixed).max(COLUMN_MIN_WIDTH)
}

/// What the main area shows when no archive is open.
enum Screen {
    /// Nothing open.
    Empty,
    /// An archive is loading, or a self-extracting archive is being unpacked.
    Loading,
}

/// What the preview shows.
enum PreviewState {
    /// No preview.
    None,
    /// The entry is being extracted.
    Pending,
    /// The first lines of the entry's text, and whether more were left out.
    Text { shown: String, cut: bool },
    /// A decoded image.
    Image(Bitmap),
    /// A short message instead of a preview.
    Notice(String),
    /// The preview failed.
    Failed(String),
}

/// What the update check or installation is doing.
enum UpdateState {
    /// No check has run yet.
    Idle,
    /// The manifest is being read.
    Checking,
    /// The running version is the latest.
    UpToDate,
    /// A newer version is offered and waits for the user.
    Available(LoadedManifest),
    /// The update is being downloaded, verified and installed.
    Installing(LoadedManifest),
    /// The check or installation failed.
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

/// What a dialog's buttons answer.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Answer {
    /// Nothing yet, or the dialog has closed.
    None,
    /// The main button, or Enter in a field.
    Ok,
    /// The cancel button.
    Cancel,
}

/// Extract dialog state.
#[derive(Default)]
struct ExtractState {
    dest: String,
    /// What to do with a file that is already at the destination; see [`OVERWRITE`].
    overwrite: usize,
    only_selected: bool,
    password: String,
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
    method: Method,
    password: String,
    encrypt_names: bool,
    dictionary: String,
    solid: String,
    threads: String,
    volume: String,
}

impl Default for CreateState {
    fn default() -> Self {
        let format = FormatId::SevenZip;
        Self {
            dest: String::new(),
            sources: Vec::new(),
            format,
            level: 5,
            method: default_method(format),
            password: String::new(),
            encrypt_names: false,
            dictionary: String::new(),
            solid: String::new(),
            threads: String::new(),
            volume: String::new(),
        }
    }
}

impl CreateState {
    /// Creates dialog state for compressing `sources` right away.
    fn for_sources(sources: Vec<PathBuf>) -> Self {
        let format = FormatId::SevenZip;
        let dest = default_archive_dest(&sources, format);
        Self {
            dest: dest.display().to_string(),
            sources,
            format,
            method: default_method(format),
            ..Self::default()
        }
    }
}

/// What the create dialog asked for when its main button was pressed.
struct CreateRequest {
    dest: PathBuf,
    format: FormatId,
    list: Vec<Source>,
    options: CreateOptions,
    volume: Option<u64>,
}

/// The method a format starts with when it offers a choice.
fn default_method(format: FormatId) -> Method {
    match format {
        FormatId::Zip => Method::Deflate,
        FormatId::SevenZip => Method::Lzma2,
        _ => Method::Auto,
    }
}

/// Replaces an archive suffix on `dest` with the one for `format`.
fn retarget_dest(dest: &str, format: FormatId) -> String {
    let dest = dest.trim();
    if dest.is_empty() {
        return String::new();
    }
    let mut suffixes: Vec<&str> = FORMATS.iter().map(|(fmt, _)| fmt.suffix()).collect();
    suffixes.sort_by_key(|suffix| std::cmp::Reverse(suffix.len()));
    for suffix in suffixes {
        if dest.len() >= suffix.len()
            && dest[dest.len() - suffix.len()..].eq_ignore_ascii_case(suffix)
        {
            return format!("{}{}", &dest[..dest.len() - suffix.len()], format.suffix());
        }
    }
    format!("{dest}{}", format.suffix())
}

/// The archive path a compression panel starts with for `sources`: next to the first source,
/// named after it (or after its folder when several are selected), without overwriting one of
/// the sources or an existing file.
fn default_archive_dest(sources: &[PathBuf], format: FormatId) -> PathBuf {
    let first = sources.first();
    let parent = first
        .and_then(|path| path.parent())
        .filter(|path| !path.as_os_str().is_empty());
    let stem = match sources {
        [one] => {
            let is_dir = std::fs::metadata(one)
                .map(|meta| meta.is_dir())
                .unwrap_or(false);
            if is_dir {
                one.file_name()
            } else {
                one.file_stem().or_else(|| one.file_name())
            }
            .map(|name| name.to_string_lossy().into_owned())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| "archive".into())
        }
        _ => parent
            .and_then(Path::file_name)
            .map(|name| name.to_string_lossy().into_owned())
            .or_else(|| {
                first
                    .and_then(|path| path.file_stem())
                    .map(|name| name.to_string_lossy().into_owned())
            })
            .unwrap_or_else(|| "archive".into()),
    };
    let mut index = 1u32;
    loop {
        let name = if index == 1 {
            format!("{stem}{}", format.suffix())
        } else {
            format!("{stem} ({index}){}", format.suffix())
        };
        let candidate = parent.unwrap_or_else(|| Path::new("")).join(name);
        if !candidate.exists() && !sources.iter().any(|source| source == &candidate) {
            return candidate;
        }
        index += 1;
    }
}

/// Something the user asked for from a button, a menu or a key.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Action {
    /// Choose an archive to open.
    OpenArchive,
    /// Create an archive.
    NewArchive,
    /// Extract with the dialog.
    ExtractDialog,
    /// Extract the selected entries with the dialog.
    ExtractSelected,
    /// Extract everything next to the archive.
    ExtractHere,
    /// Extract everything into a folder named after the archive.
    ExtractToFolder,
    /// Add files to the open archive.
    Add,
    /// Delete the selected entries.
    Delete,
    /// Rename the one selected entry.
    Rename,
    /// Open the one selected entry.
    OpenEntry,
    /// Select every row shown.
    SelectAll,
    /// Copy the names of the selected entries.
    CopyNames,
    /// Open the settings page.
    Settings,
}

/// Where the path bar's buttons go.
enum Step {
    /// To the place before.
    Back,
    /// To the place left by going back.
    Forward,
    /// To the folder above.
    Up,
    /// To a folder of the breadcrumb.
    To(String),
}

/// What the file list reported this frame.
#[derive(Default)]
struct TableOut {
    /// What to preview or open.
    picked: Option<Picked>,
    /// A folder to enter.
    go: Option<String>,
    /// What the context menu's chosen item asks for.
    action: Option<Action>,
}

/// What the file list's context menu needs to know.
struct MenuInfo {
    count: usize,
    one_file: bool,
    can_update: bool,
    ready: bool,
}

/// What the password dialog is open for.
#[derive(Clone)]
enum PasswordFor {
    /// An archive that could not be listed without a password.
    Open(PathBuf),
    /// The open archive, whose content is encrypted.
    Unlock,
}

/// An extraction that stopped at an entry needing a password, to be resumed with one.
#[derive(Clone, Copy)]
enum ExtractAsk {
    /// A one-step extraction: next to the archive, or into a folder named after it.
    Quick(bool),
    /// The extract dialog, with what the user chose.
    Dialog,
}

/// The archive and the top-level paths inside it that a drag out carries.
type DragKey = (PathBuf, Vec<String>);

/// Entries extracted into a temporary folder, ready to be dragged out to another program.
struct PreparedDrag {
    /// What was extracted.
    key: DragKey,
    /// The extracted top-level entries, each under the name it has in the archive.
    paths: Arc<[PathBuf]>,
    /// Keeps them until the drag is over; moved to `open_dirs` once another program took them.
    dir: tempfile::TempDir,
}

/// What one cell of the file list looks like as a drag source: its row's selection and hover,
/// the paths a drag from it would carry once they are ready, and whether its text is at the end.
#[derive(Clone, Copy)]
struct CellLook<'a> {
    row: usize,
    path: &'a str,
    ready: Option<&'a Arc<[PathBuf]>>,
    selected: bool,
    hovered: bool,
    align_end: bool,
    /// Whether this is the first or last column, whose background reaches the row's edge.
    first: bool,
    last: bool,
}

/// What the file list's cells reported in one frame. The cells are containers the pointer can
/// press, so that a drag can start from a row; the table's own handling of a click on a row is
/// then done from these, in `table_ui`.
#[derive(Default)]
struct CellEvents {
    /// The row of a cell pressed this frame.
    pressed: Option<usize>,
    /// Whether a cell is held down, on the press or a later frame of it.
    held: bool,
    /// The row of a cell clicked this frame, and whether it was a double click.
    clicked: Option<(usize, bool)>,
    /// The row of a cell right-clicked this frame, and the cell's response.
    secondary: Option<(usize, Response)>,
    /// The row of a cell hovered this frame.
    hovered: Option<usize>,
    /// Whether a cell click changed the selection.
    selection_changed: bool,
    /// Each visible cell's row and response, to keep a right-click menu on the cell it opened at.
    responses: Vec<(usize, Response)>,
    /// The paths a drag out that started this frame carries.
    drag: Option<Arc<[PathBuf]>>,
}

/// Which list the paths from the file dialog `key` go to: `true` for the add dialog's,
/// `false` for the create dialog's, `None` when the dialog fills something else.
fn sources_target(key: &str) -> Option<bool> {
    match key {
        ADD_FILES_KEY | ADD_FOLDER_KEY => Some(true),
        CREATE_FILES_KEY | CREATE_FOLDER_KEY => Some(false),
        _ => None,
    }
}

/// The application.
pub struct AirPack {
    browser: Option<Browser>,
    screen: Screen,
    job: Option<jobs::Job>,
    /// A message for the status bar, and the interface time it was shown at.
    notice: Option<(String, Tone, Duration)>,
    /// The interface time of the frame being drawn.
    now: Duration,
    error: Option<String>,
    /// What the password dialog is open for, if it should be.
    pending_password: Option<PasswordFor>,
    pwd_input: String,
    /// What is wrong with the password last offered, shown in the password dialog.
    pwd_error: Option<String>,
    extract: ExtractState,
    extract_error: Option<String>,
    create: CreateState,
    create_error: Option<String>,
    add: AddState,
    add_error: Option<String>,
    rename_from: Option<String>,
    rename_input: String,
    rename_error: Option<String>,
    delete_request: Option<(Vec<String>, String)>,
    sfx_checked: bool,
    sfx_temp: Option<tempfile::TempPath>,
    sfx_dest: Option<PathBuf>,
    preview: PreviewState,
    preview_entry: Option<String>,
    preview_file: Option<PathBuf>,
    preview_dir: Option<tempfile::TempDir>,
    /// Whether the previewed file was handed to another program, which goes on reading it.
    preview_opened: bool,
    preview_aux: Option<jobs::Job>,
    opening: Option<jobs::Job>,
    open_dirs: Vec<tempfile::TempDir>,
    /// Entries extracted for dragging out, and what they were extracted for.
    drag_ready: Option<PreparedDrag>,
    /// Extraction of entries for a drag, and what it is for.
    drag_job: Option<(DragKey, jobs::Job)>,
    /// Whether a drag out that carries extracted entries is in progress; its end is awaited.
    drag_in_flight: bool,
    /// The paths the last drag out handed the system, for tests.
    last_drag: Option<Vec<PathBuf>>,
    /// The row the pointer was over last frame, so every cell of it shows the row's hover.
    hover_row: Option<usize>,
    /// The cell response a right-click menu was opened on, while it is open.
    menu_cell: Option<cpui::Id>,
    start: Option<PathBuf>,
    /// Whether the compression dialog with the sources given on the command line opens on the
    /// first frame.
    open_compress_on_start: bool,
    job_fraction: f32,
    /// The user's preferences, kept in `settings_path` when there is one.
    settings: Settings,
    /// Where the settings are written, or `None` when they are not kept.
    settings_path: Option<PathBuf>,
    /// Why saving the settings last failed, shown in the settings page.
    settings_error: Option<String>,
    /// Where update manifests are read from.
    update_source: String,
    /// What the update check or installation is doing.
    update: UpdateState,
    /// The background update job, while one runs.
    update_job: Option<UpdateJob>,
    /// Whether the launch check should start on the next frame.
    auto_update_check: bool,
    /// How wide the folder pane and the details pane are.
    tree_width: f32,
    pane_width: f32,
    /// The folders open in the tree.
    tree_open: BTreeSet<String>,
    /// The folder the tree has selected, which follows the folder being viewed.
    tree_current: Option<String>,
    /// The extraction that stopped at an entry needing a password, if the extract dialog
    /// should open to ask for it.
    ask_password: Option<ExtractAsk>,
    /// The kind of extraction last started.
    extract_kind: ExtractAsk,
    /// Whether the first frame has set the language of the framework's own text.
    started: bool,
    /// Whether the dialog opened this frame gives the keyboard to its first field.
    dialog_focus: bool,
    /// The rows of the folder being viewed, kept until the place, the filter or the sort changes.
    rows: Vec<Child>,
    rows_key: Option<(String, String, Option<Sort>)>,
    /// The file list's scroll offset, kept across a restart of the list.
    list_offset: f32,
    /// How far the list is scrolled sideways, kept across a restart of the list.
    list_offset_x: f32,
    restore_offset: bool,
    /// The selection the totals were last computed for.
    sel_seen: BTreeSet<String>,
    /// Changes whenever the rows of the file list are not the same rows as before.
    table_epoch: u64,
    /// The file list as last drawn, to read where it is scrolled to before it is rebuilt.
    table_response: Option<Response>,
    /// Whether the file list had the keyboard when last drawn.
    table_focused: bool,
    filter_response: Option<Response>,
    /// Whether a menu of the toolbar is open.
    popup_open: bool,
    /// Whether the file list should take the keyboard this frame.
    refocus_table: bool,
    /// Whether the file list's context menu is open, and what it was opened on: a row's path,
    /// or the blank space.
    menu_open: bool,
    menu_target: Option<Option<String>>,
    /// Whether the list starts over once its context menu has closed.
    menu_restart: bool,
    /// The widths the user dragged the file list's columns to.
    column_widths: Vec<f32>,
    /// The folder to return to once an archive is listed again.
    place: Option<String>,
    /// Whether the archive shown is being listed again after a rewrite.
    reloading: bool,
    /// What the rows shown, and the selection, come to.
    shown: Totals,
    chosen: Totals,
    /// The icon of the title bar.
    #[cfg(windows)]
    icon: Option<Bitmap>,
    /// Whether the window was given the icons of the executable.
    #[cfg(windows)]
    icons_set: bool,
    /// The widget that had the keyboard when a press on the title bar took it away.
    #[cfg(windows)]
    keyboard: Option<Response>,
    /// Whether a press on the title bar has taken the keyboard away, to be given back.
    #[cfg(windows)]
    title_pressed: bool,
}

impl AirPack {
    /// Creates the app, optionally opening an archive given on the command line.
    pub fn new(start: Option<PathBuf>) -> Self {
        Self::build(start, Settings::default(), None, false)
    }

    /// Creates the app with the settings kept in the default file, checking for updates on start
    /// when the settings allow it.
    pub fn open(start: Option<PathBuf>) -> Self {
        let path = Settings::default_path();
        let settings = path.as_deref().map(Settings::load).unwrap_or_default();
        Self::build(start, settings, path, true)
    }

    /// Creates the app with the compression panel open for `sources`.
    pub fn open_compress(sources: Vec<PathBuf>) -> Self {
        let path = Settings::default_path();
        let settings = path.as_deref().map(Settings::load).unwrap_or_default();
        Self::build(None, settings, path, true).with_compress_sources(sources)
    }

    /// Opens the compression panel with `sources` filled in on the first frame.
    pub fn with_compress_sources(mut self, sources: Vec<PathBuf>) -> Self {
        self.create = CreateState::for_sources(sources);
        self.open_compress_on_start = true;
        self
    }

    /// Creates the app with the given settings, saved to `settings_path` when it is `Some`, and
    /// checks for updates on start when the settings allow it.
    pub fn with_settings(
        start: Option<PathBuf>,
        settings: Settings,
        settings_path: Option<PathBuf>,
    ) -> Self {
        Self::build(start, settings, settings_path, true)
    }

    /// Uses `source`, a manifest path or URL, for update checks instead of the release URL.
    pub fn with_update_source(mut self, source: impl Into<String>) -> Self {
        self.update_source = source.into();
        self
    }

    fn build(
        start: Option<PathBuf>,
        settings: Settings,
        settings_path: Option<PathBuf>,
        auto_check: bool,
    ) -> Self {
        let auto_update_check = auto_check && settings.auto_update;
        let update_source = airpack_core::update::manifest_url()
            .unwrap_or_default()
            .to_string();
        Self {
            browser: None,
            screen: Screen::Empty,
            job: None,
            notice: None,
            now: Duration::ZERO,
            error: None,
            pending_password: None,
            pwd_input: String::new(),
            pwd_error: None,
            extract: ExtractState::default(),
            extract_error: None,
            create: CreateState::default(),
            create_error: None,
            add: AddState::default(),
            add_error: None,
            rename_from: None,
            rename_input: String::new(),
            rename_error: None,
            delete_request: None,
            sfx_checked: false,
            sfx_temp: None,
            sfx_dest: None,
            preview: PreviewState::None,
            preview_entry: None,
            preview_file: None,
            preview_dir: None,
            preview_opened: false,
            preview_aux: None,
            opening: None,
            open_dirs: Vec::new(),
            drag_ready: None,
            drag_job: None,
            drag_in_flight: false,
            last_drag: None,
            hover_row: None,
            menu_cell: None,
            start,
            open_compress_on_start: false,
            job_fraction: 0.0,
            settings,
            settings_path,
            settings_error: None,
            update_source,
            update: UpdateState::Idle,
            update_job: None,
            auto_update_check,
            tree_width: TREE_WIDTH,
            pane_width: PANE_WIDTH,
            tree_open: BTreeSet::from([String::new()]),
            tree_current: None,
            ask_password: None,
            extract_kind: ExtractAsk::Dialog,
            started: false,
            dialog_focus: false,
            rows: Vec::new(),
            rows_key: None,
            list_offset: 0.0,
            list_offset_x: 0.0,
            restore_offset: false,
            sel_seen: BTreeSet::new(),
            table_epoch: 0,
            table_response: None,
            table_focused: false,
            filter_response: None,
            popup_open: false,
            refocus_table: false,
            menu_open: false,
            menu_target: None,
            menu_restart: false,
            column_widths: Vec::new(),
            place: None,
            reloading: false,
            shown: Totals::default(),
            chosen: Totals::default(),
            #[cfg(windows)]
            icon: app_icon(),
            #[cfg(windows)]
            icons_set: false,
            #[cfg(windows)]
            keyboard: None,
            #[cfg(windows)]
            title_pressed: false,
        }
    }

    /// Saves the settings where they are kept, noting in the settings page why if that fails.
    fn save_settings(&mut self) {
        let Some(path) = self.settings_path.clone() else {
            return;
        };
        match self.settings.save(&path) {
            Ok(()) => self.settings_error = None,
            Err(error) => self.settings_error = Some(format!("无法保存设置：{error}")),
        }
    }

    /// The GitHub proxy configured in the settings, if any.
    fn update_proxy(&self) -> Option<String> {
        let proxy = self.settings.github_proxy.trim();
        (!proxy.is_empty()).then(|| proxy.to_string())
    }

    /// Starts reading the update manifest on its own thread.
    fn start_update_check(&mut self, ui: &mut Ui<'_>, auto: bool) {
        if self.update_job.is_some() || self.update_source.is_empty() {
            return;
        }
        self.update = UpdateState::Checking;
        self.update_job = Some(updater::spawn_check(
            self.update_source.clone(),
            self.update_proxy(),
            auto,
            ui.waker(),
        ));
    }

    /// Starts downloading, verifying and installing `loaded` on its own thread.
    fn start_update_install(&mut self, ui: &mut Ui<'_>, loaded: LoadedManifest) {
        if self.update_job.is_some() {
            return;
        }
        self.update = UpdateState::Installing(loaded.clone());
        self.update_job = Some(updater::spawn_install(
            loaded.manifest,
            self.update_source.clone(),
            self.update_proxy(),
            loaded.via_proxy,
            ui.waker(),
        ));
    }

    /// Takes in what the update job finished with, installing automatically what a launch check
    /// found when automatic updates are on.
    fn poll_update(&mut self, ui: &mut Ui<'_>) {
        let received = match &self.update_job {
            Some(job) => job.rx.try_recv(),
            None => return,
        };
        match received {
            Ok(UpdateDone::Checked { auto, result }) => {
                self.update_job = None;
                match result {
                    Ok(loaded) => {
                        if airpack_core::update::is_newer(
                            &loaded.manifest.version,
                            env!("CARGO_PKG_VERSION"),
                        ) {
                            if auto && self.settings.auto_update {
                                self.start_update_install(ui, loaded);
                            } else {
                                self.update = UpdateState::Available(loaded);
                            }
                        } else {
                            self.update = UpdateState::UpToDate;
                        }
                    }
                    Err(error) => self.update = UpdateState::Failed(update_error(&error)),
                }
            }
            Ok(UpdateDone::Installed { version, result }) => {
                self.update_job = None;
                match result {
                    Ok(_) => {
                        let _ = version;
                        // The Windows update helper replaces the programs and starts the app
                        // again once this one exits; elsewhere the new program is started here.
                        #[cfg(not(windows))]
                        if let Ok(exe) = std::env::current_exe() {
                            let _ = std::process::Command::new(exe).spawn();
                        }
                        ui.close_window();
                    }
                    Err(error) => {
                        self.update =
                            UpdateState::Failed(format!("安装更新失败：{}", update_error(&error)));
                    }
                }
            }
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => {
                self.update_job = None;
                self.update = UpdateState::Failed("更新任务异常结束".into());
            }
        }
    }

    /// Remembers the widget that has the keyboard, if it is `response`: a press on the title bar
    /// takes the keyboard away from it, and the pass after gives it back. Only Windows has a
    /// title bar of the app's own.
    fn keep(&mut self, response: Option<&Response>) {
        #[cfg(windows)]
        if let Some(response) = response.filter(|response| response.focused()) {
            self.keyboard = Some(*response);
        }
        #[cfg(not(windows))]
        let _ = response;
    }

    /// A press on the title bar takes the keyboard away from the widget that had it, as a press
    /// on anything else that takes none does. This gives it back in the pass after the press.
    #[cfg(windows)]
    fn keyboard_back(&mut self, ui: &mut Ui<'_>) {
        if ui.input().pressed {
            // What has the keyboard as the press lands is what it is taken from; the widgets
            // that have it tell so as they are drawn.
            self.keyboard = None;
            self.title_pressed = false;
        } else if std::mem::take(&mut self.title_pressed)
            && let Some(response) = self.keyboard.take()
        {
            ui.focus(&response);
        }
    }

    /// Gives the window the icons of the executable: the large one the taskbar and Alt+Tab
    /// show, and the small one. Done once, before the window shows.
    #[cfg(windows)]
    fn window_icons(&mut self, ui: &Ui<'_>) {
        use cpui::raw_window_handle::{HasWindowHandle, RawWindowHandle};
        use windows_sys::Win32::Foundation::{HINSTANCE, HWND};
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            ICON_BIG, ICON_SMALL, IMAGE_ICON, LoadImageW, SendMessageW, WM_SETICON,
        };

        if self.icons_set {
            return;
        }
        let Ok(handle) = ui.window_handle() else {
            return;
        };
        let RawWindowHandle::Win32(window) = handle.as_raw() else {
            return;
        };
        self.icons_set = true;
        let (Some(module), hwnd) = (window.hinstance, window.hwnd.get() as HWND) else {
            return;
        };
        // The icon has a frame for every size the system asks for at 100%, 150% and 200%: 16,
        // 24, 32, 48 and 64 pixels.
        let scale = ui.scale_factor();
        // SAFETY: `hwnd` is the window being drawn and `module` the executable it belongs to,
        // which holds the icon as resource 1. The icons are not shared, so they belong to the
        // window for as long as it lives; the system frees them when the process ends.
        unsafe {
            for (kind, logical) in [(ICON_BIG, 32.0), (ICON_SMALL, 16.0)] {
                let size = (scale * logical).round() as i32;
                let icon = LoadImageW(
                    module.get() as HINSTANCE,
                    std::ptr::without_provenance::<u16>(1),
                    IMAGE_ICON,
                    size,
                    size,
                    0,
                );
                if !icon.is_null() {
                    SendMessageW(hwnd, WM_SETICON, kind as usize, icon as isize);
                }
            }
        }
    }

    /// The title bar Windows gets in place of the system's: the icon, the title and the window's
    /// buttons, over everything else so that a dialog does not take them. Dragging its empty
    /// space moves the window, a double click there maximizes or restores it, and a right click
    /// shows the window menu, as on the system's.
    #[cfg(windows)]
    fn title_bar(&mut self, ui: &mut Ui<'_>, title: &str) {
        let theme = ui.theme();
        let (width, _) = ui.window_size();
        let maximized = ui.window_maximized();
        // The row answers for everything in it; the layer around it answers only for itself.
        let ((_, bar), _) = ui
            .overlay(Place::Edge(Side::Top))
            .w(width)
            .h(theme.control_height)
            .bg(theme.background)
            .children_with_response(|ui| {
                ui.row()
                    .w_fill()
                    .h_fill()
                    .drag_window()
                    .children_with_response(|ui| {
                        if let Some(icon) = &self.icon {
                            let menu = ui
                                .add(TitleButton::Icon(icon))
                                .tooltip("窗口菜单")
                                .aria_role(Role::Button)
                                .aria_label("窗口菜单")
                                .response();
                            if menu.clicked() {
                                let at = menu.rect();
                                ui.show_window_menu(at.x, at.bottom());
                            }
                        }
                        ui.text(title).text_sm().truncate().w_fill().ml(4);
                        if ui
                            .add(TitleButton::Named(IconName::Minus))
                            .tooltip("最小化")
                            .aria_role(Role::Button)
                            .aria_label("最小化")
                            .response()
                            .clicked()
                        {
                            ui.minimize_window();
                        }
                        let (name, icon) = if maximized {
                            ("向下还原", IconName::WindowRestore)
                        } else {
                            ("最大化", IconName::WindowMaximize)
                        };
                        if ui
                            .add(TitleButton::Named(icon))
                            .tooltip(name)
                            .aria_role(Role::Button)
                            .aria_label(name)
                            .maximize_button()
                            .response()
                            .clicked()
                        {
                            ui.set_window_maximized(!maximized);
                        }
                        if ui
                            .add(TitleButton::Named(IconName::Close))
                            .tooltip("关闭")
                            .aria_role(Role::Button)
                            .aria_label("关闭")
                            .response()
                            .clicked()
                        {
                            ui.request_close();
                        }
                    })
            });
        // A press anywhere on the bar takes the keyboard away; `keyboard_back` gives it back.
        self.title_pressed |= bar.pressed() && ui.input().pressed;
    }

    /// Shows a message in the status bar for a while.
    fn notify(&mut self, message: String, tone: Tone) {
        self.notice = Some((message, tone, self.now));
    }

    /// The window title: the archive, and the folder inside it.
    fn title(&self) -> String {
        match &self.browser {
            Some(b) if !b.dir.is_empty() => {
                format!(
                    "{} / {} - AirPack",
                    b.name(),
                    b.dir.rsplit('/').next().unwrap_or(&b.dir)
                )
            }
            Some(b) => format!("{} - AirPack", b.name()),
            None => "AirPack".into(),
        }
    }

    fn poll_job(&mut self, waker: Waker) {
        let Some(job) = &self.job else {
            self.job_fraction = 0.0;
            return;
        };
        match job.rx.try_recv() {
            Ok(done) => {
                self.job = None;
                self.job_fraction = 0.0;
                self.handle_done(done, waker);
            }
            Err(TryRecvError::Empty) => {
                let (_, _, done, total) = job.ctl.snapshot();
                self.job_fraction = if total == 0 {
                    0.0
                } else {
                    (done as f32 / total as f32).clamp(0.0, 1.0)
                };
            }
            Err(TryRecvError::Disconnected) => {
                self.job = None;
                self.job_fraction = 0.0;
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
            } => {
                let reloading = std::mem::take(&mut self.reloading);
                match result {
                    Ok(info) => {
                        self.clear_preview();
                        let count = info.entries.len();
                        let mut browser = Browser::new(path, info, password);
                        if let Some(dir) = self.place.take() {
                            browser.restore_place(&dir);
                        }
                        self.tree_current = Some(browser.dir.clone());
                        self.browser = Some(browser);
                        self.screen = Screen::Empty;
                        self.rows_key = None;
                        self.sel_seen.clear();
                        self.table_epoch += 1;
                        self.refocus_table = true;
                        self.expand_tree();
                        // A rewrite of the archive that was open has its own message.
                        if !reloading {
                            self.notify(format!("已打开，{count} 个条目"), Tone::Success);
                        }
                    }
                    Err(Error::PasswordRequired) => {
                        self.clear_view();
                        self.pending_password = Some(PasswordFor::Open(path));
                        self.pwd_input.clear();
                        self.pwd_error = None;
                        self.screen = Screen::Empty;
                    }
                    // A wrong password is worth another try at the same dialog, which says why.
                    Err(Error::WrongPasswordOrCorrupt) if password.is_some() => {
                        self.clear_view();
                        self.pending_password = Some(PasswordFor::Open(path));
                        self.pwd_input.clear();
                        self.pwd_error = Some(message(&Error::WrongPasswordOrCorrupt));
                        self.screen = Screen::Empty;
                    }
                    Err(e) => {
                        self.clear_view();
                        self.screen = Screen::Empty;
                        self.error = Some(message(&e));
                    }
                }
            }
            jobs::JobDone::Extracted(result) => {
                let sfx_dest = self.sfx_dest.take();
                self.sfx_temp = None;
                self.screen = Screen::Empty;
                match result {
                    Ok(r) => {
                        let tone = if r.unsafe_entries.is_empty() {
                            Tone::Success
                        } else {
                            Tone::Warning
                        };
                        let text = match sfx_dest {
                            Some(dest) => format!("已解压到 {}", dest.display()),
                            None => extract_summary(&r),
                        };
                        self.notify(text, tone);
                    }
                    Err(Error::Cancelled) => self.notify("已取消".into(), Tone::Neutral),
                    // A one-step extraction met an entry that needs a password: the dialog
                    // has a field for it.
                    Err(Error::PasswordRequired) if self.browser.is_some() => {
                        self.ask_password = Some(self.extract_kind);
                    }
                    Err(e) => self.error = Some(message(&e)),
                }
            }
            jobs::JobDone::Created {
                path,
                password,
                split,
                result,
            } => match result {
                Ok(()) => {
                    if split {
                        self.notify(format!("已创建分卷 {}", path.display()), Tone::Success);
                    } else {
                        self.notify(format!("已创建 {}", path.display()), Tone::Success);
                        self.clear_view();
                        self.screen = Screen::Loading;
                        self.reload(path, password, None, waker);
                    }
                }
                Err(Error::Cancelled) => self.notify("已取消".into(), Tone::Neutral),
                Err(e) => self.error = Some(message(&e)),
            },
            jobs::JobDone::Updated {
                path,
                password,
                result,
            } => match result {
                Ok(r) => {
                    self.notify(
                        format!(
                            "已更新：新增 {}，替换 {}，删除 {}，改名 {}",
                            r.added, r.replaced, r.removed, r.renamed
                        ),
                        Tone::Success,
                    );
                    let place = self.place.take();
                    self.reload(path, password, place, waker);
                }
                Err(Error::Cancelled) => self.notify("已取消".into(), Tone::Neutral),
                Err(e) => self.error = Some(message(&e)),
            },
            jobs::JobDone::Preview { .. }
            | jobs::JobDone::OpenReady { .. }
            | jobs::JobDone::DragReady { .. } => {}
        }
    }

    /// Opens an archive, replacing the one shown.
    fn start_list(&mut self, path: PathBuf, password: Option<String>, waker: Waker) {
        if self.job.is_some() {
            return;
        }
        self.tree_open = BTreeSet::from([String::new()]);
        self.extract.dest.clear();
        self.extract.password.clear();
        self.clear_view();
        self.screen = Screen::Loading;
        self.place = None;
        self.reloading = false;
        self.job = Some(jobs::spawn_list(path, password, waker));
    }

    /// Lists an archive again after it was written, returning to `place` when it still exists.
    /// What is shown stays until the new listing is in, so that an update does not empty the
    /// window meanwhile.
    fn reload(
        &mut self,
        path: PathBuf,
        password: Option<String>,
        place: Option<String>,
        waker: Waker,
    ) {
        self.place = place;
        self.reloading = true;
        self.clear_drag();
        if self.browser.is_none() {
            self.screen = Screen::Loading;
        }
        self.job = Some(jobs::spawn_list(path, password, waker));
    }

    /// Forgets what is shown.
    /// Stops an entry being opened for another program: its file must not open later, for
    /// an archive that is no longer shown.
    fn cancel_opening(&mut self) {
        if let Some(job) = self.opening.take() {
            job.ctl.cancel();
        }
    }

    fn clear_view(&mut self) {
        self.clear_preview();
        self.cancel_opening();
        self.clear_drag();
        self.browser = None;
        self.rows_key = None;
        self.rows.clear();
        self.shown = Totals::default();
        self.chosen = Totals::default();
        self.table_response = None;
        self.table_focused = false;
        self.filter_response = None;
        self.tree_current = None;
        self.menu_open = false;
        self.menu_target = None;
        self.menu_cell = None;
        self.hover_row = None;
    }

    fn cancel_preview(&mut self) {
        if let Some(job) = self.preview_aux.take() {
            job.ctl.cancel();
        }
    }

    fn clear_preview(&mut self) {
        self.cancel_preview();
        if let Some(dir) = self.preview_dir.take()
            && self.preview_opened
        {
            // Another program is still reading the file; keep its folder.
            self.keep_open_dir(dir);
        }
        self.preview = PreviewState::None;
        self.preview_entry = None;
        self.preview_file = None;
        self.preview_opened = false;
    }

    /// Keeps the folder a file was opened from, so that the other program can go on reading it.
    fn keep_open_dir(&mut self, dir: tempfile::TempDir) {
        self.open_dirs.push(dir);
        if self.open_dirs.len() > OPEN_DIRS_KEPT {
            self.open_dirs.remove(0);
        }
    }

    fn poll_preview(&mut self) {
        let Some(job) = &self.preview_aux else { return };
        match job.rx.try_recv() {
            Ok(jobs::JobDone::Preview { entry, result }) => {
                self.preview_aux = None;
                if self.preview_entry.as_deref() != Some(entry.as_str()) {
                    return;
                }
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
                        } else if payload.bytes.contains(&0) {
                            PreviewState::Notice("这是二进制文件，双击可用其他程序打开".into())
                        } else {
                            let text = String::from_utf8_lossy(&payload.bytes);
                            let cut = text.lines().count() > PREVIEW_LINES;
                            let shown = text
                                .lines()
                                .take(PREVIEW_LINES)
                                .collect::<Vec<_>>()
                                .join("\n");
                            PreviewState::Text { shown, cut }
                        };
                    }
                    Err(Error::PasswordRequired) if self.needs_password() => {
                        self.preview =
                            PreviewState::Notice("这个文件已加密，请先在状态栏输入密码".into());
                    }
                    Err(e) => self.preview = PreviewState::Failed(message(&e)),
                }
            }
            Ok(_) => {}
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => {
                self.preview_aux = None;
                self.preview = PreviewState::Failed("预览任务异常结束".into());
            }
        }
    }

    fn poll_open(&mut self) {
        let Some(job) = &self.opening else { return };
        match job.rx.try_recv() {
            Ok(jobs::JobDone::OpenReady { result }) => {
                self.opening = None;
                match result {
                    Ok((path, dir)) => {
                        self.keep_open_dir(dir);
                        self.open_file(&path);
                    }
                    Err(Error::PasswordRequired) if self.needs_password() => {
                        self.pending_password = Some(PasswordFor::Unlock);
                    }
                    Err(e) => self.error = Some(message(&e)),
                }
            }
            Ok(_) => {}
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => {
                self.opening = None;
                self.error = Some("打开任务异常结束".into());
            }
        }
    }

    /// Cancels extracting entries for a drag, if one is running.
    fn cancel_drag_job(&mut self) {
        if let Some((_, job)) = self.drag_job.take() {
            job.ctl.cancel();
        }
    }

    /// Drops the entries prepared for a drag. Their folder is kept when a drag is in progress.
    fn drop_drag_ready(&mut self) {
        if let Some(ready) = self.drag_ready.take()
            && self.drag_in_flight
        {
            self.keep_open_dir(ready.dir);
        }
    }

    /// Forgets everything prepared for a drag.
    fn clear_drag(&mut self) {
        self.cancel_drag_job();
        self.drop_drag_ready();
    }

    /// Handles the end of a drag out: another program took the entries, or the drag was
    /// cancelled. A folder that was taken is kept for a while, as for an opened file, since the
    /// other program may copy from it after the drop.
    fn finish_drag_out(&mut self, end: DragEnd) {
        if std::mem::take(&mut self.drag_in_flight) {
            if let Some(ready) = self.drag_ready.take()
                && matches!(end, DragEnd::Dropped)
            {
                self.keep_open_dir(ready.dir);
            }
            self.cancel_drag_job();
        }
    }

    /// Reads what the drag preparation finished with.
    fn poll_drag(&mut self) {
        let Some((_, job)) = &self.drag_job else {
            return;
        };
        match job.rx.try_recv() {
            Ok(jobs::JobDone::DragReady { result }) => {
                let Some((key, _)) = self.drag_job.take() else {
                    return;
                };
                match result {
                    Ok(payload) => {
                        self.drop_drag_ready();
                        self.drag_ready = Some(PreparedDrag {
                            key,
                            paths: payload.paths.into(),
                            dir: payload.dir,
                        });
                    }
                    Err(Error::Cancelled) => {}
                    Err(e) => {
                        self.notice = Some((
                            format!("无法准备拖出：{}", message(&e)),
                            Tone::Warning,
                            self.now,
                        ));
                    }
                }
            }
            Ok(_) => {}
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => {
                self.drag_job = None;
            }
        }
    }

    /// Drops prepared entries that are no longer what the selection would drag, once neither a
    /// press nor a drag is using them.
    fn settle_drag(&mut self) {
        let (ready_stale, job_stale) = {
            let browser = self
                .browser
                .as_ref()
                .filter(|b| !b.selected.is_empty() && !b.needs_password());
            let current = |key: &DragKey| {
                browser.is_some_and(|b| drag_key_matches(key, &b.path, &b.selected))
            };
            (
                self.drag_ready.as_ref().is_some_and(|r| !current(&r.key)),
                self.drag_job.as_ref().is_some_and(|(key, _)| !current(key)),
            )
        };
        if ready_stale {
            self.drop_drag_ready();
        }
        if job_stale {
            self.cancel_drag_job();
        }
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
        self.clear_preview();
        self.preview_entry = Some(entry.clone());
        if self.needs_password() {
            self.preview = PreviewState::Notice("这个文件已加密，请先在状态栏输入密码".into());
            return;
        }
        if size > PREVIEW_MAX_FILE {
            self.preview = PreviewState::Notice("文件较大，双击可用其他程序打开".into());
            return;
        }
        self.preview = PreviewState::Pending;
        self.preview_aux = Some(jobs::spawn_preview(
            archive,
            entry,
            password,
            PREVIEW_BYTES,
            waker,
        ));
    }

    /// Opens an entry with the system's default program.
    fn request_open(
        &mut self,
        archive: PathBuf,
        entry: String,
        password: Option<String>,
        waker: Waker,
    ) {
        // Whatever was being opened is dropped: only the latest request is acted on.
        self.cancel_opening();
        if self.needs_password() {
            // Opening waits for the password; the status bar says where to give it.
            self.notify("这个文件已加密，请先在状态栏输入密码".into(), Tone::Warning);
            return;
        }
        if self.preview_entry.as_deref() == Some(entry.as_str())
            && let Some(file) = self.preview_file.clone()
        {
            // The file is already extracted for the preview: hand that one over.
            self.preview_opened = true;
            self.open_file(&file);
            return;
        }
        self.opening = Some(jobs::spawn_open(archive, entry, password, waker));
    }

    fn open_file(&mut self, file: &Path) {
        if let Err(e) = open_with_os(file) {
            self.error = Some(format!("无法打开文件：{e}"));
        }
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
                    self.screen = Screen::Loading;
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
                Err(e) => self.error = Some(message(&e)),
            },
            Ok(None) => {}
            Err(e) => self.error = Some(message(&e)),
        }
    }

    /// Extracts what the extract dialog asks for.
    fn start_extract(&mut self, password: Option<String>, waker: Waker) {
        let Some(b) = &self.browser else { return };
        self.extract_kind = ExtractAsk::Dialog;
        let dest = PathBuf::from(self.extract.dest.trim());
        let (selection, totals) = if self.extract.only_selected && !b.selected.is_empty() {
            (Selection::Paths(b.expand_selection()), b.selection_totals())
        } else {
            (Selection::All, b.totals())
        };
        let overwrite = match self.extract.overwrite {
            1 => Overwrite::Rename,
            2 => Overwrite::Replace,
            _ => Overwrite::Skip,
        };
        self.spawn_extract(
            b.path.clone(),
            dest,
            selection,
            totals,
            overwrite,
            password,
            waker,
        );
    }

    /// Extracts the whole archive in one step: next to it, or into a folder named after it.
    fn extract_quick(&mut self, subfolder: bool, waker: Waker) {
        let Some(b) = &self.browser else { return };
        if self.job.is_some() {
            return;
        }
        self.extract_kind = ExtractAsk::Quick(subfolder);
        // One step never replaces what is already there.
        self.spawn_extract(
            b.path.clone(),
            b.extract_dest(subfolder),
            Selection::All,
            b.totals(),
            Overwrite::Skip,
            b.password.clone(),
            waker,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn spawn_extract(
        &mut self,
        archive: PathBuf,
        dest: PathBuf,
        selection: Selection,
        totals: Totals,
        overwrite: Overwrite,
        password: Option<String>,
        waker: Waker,
    ) {
        let label = format!("解压到 {}", dest.display());
        let options = ExtractOptions {
            overwrite,
            limits: Limits::default(),
            selection,
            password,
            flatten: false,
        };
        self.job = Some(jobs::spawn_extract(
            archive,
            dest,
            options,
            label,
            (totals.bytes, totals.files),
            waker,
        ));
    }

    /// Checks what the create dialog says, and returns what the job needs.
    fn create_request(&self) -> Result<CreateRequest, String> {
        let dest = self.create.dest.trim();
        if dest.is_empty() {
            return Err("请先选择归档路径".into());
        }
        if self.create.sources.is_empty() {
            return Err("请先添加要压缩的文件或文件夹".into());
        }
        let format = self.create.format;
        let list = sources::collect(&self.create.sources).map_err(|e| message(&e))?;
        let single = matches!(
            format,
            FormatId::Gz | FormatId::Bz2 | FormatId::Xz | FormatId::Zstd
        );
        if single && (list.len() != 1 || list[0].kind != EntryKind::File) {
            return Err(format!("{} 只能压缩一个文件", format.name()));
        }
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
                Err(_) => return Err("字典大小过大".into()),
            },
            None if self.create.dictionary.trim().is_empty() => None,
            None => return Err("字典大小格式不正确，例如 32m".into()),
        };
        let solid_block = match parse(&self.create.solid, true) {
            Some(v) => Some(v),
            None if self.create.solid.trim().is_empty() => None,
            None => return Err("solid 块大小格式不正确，例如 64m 或 off".into()),
        };
        let threads = if self.create.threads.trim().is_empty() {
            None
        } else {
            match self.create.threads.trim().parse::<u32>() {
                Ok(t) => Some(t),
                Err(_) => return Err("线程数必须是整数".into()),
            }
        };
        if !self.create.method.supported_by(format) {
            return Err("当前格式不支持所选的压缩算法".into());
        }
        let volume = if self.create.volume.trim().is_empty() {
            None
        } else {
            match airpack_core::size::parse(&self.create.volume) {
                Some(size) => Some(size),
                None => return Err("分卷大小格式不正确，例如 100m".into()),
            }
        };
        let options = CreateOptions {
            password: None,
            encrypt_names: self.create.encrypt_names,
            level: Some(self.create.level),
            method: self.create.method,
            dictionary,
            solid_block,
            threads,
        };
        Ok(CreateRequest {
            dest: PathBuf::from(dest),
            format,
            list,
            options,
            volume,
        })
    }

    fn start_create(&mut self, request: CreateRequest, password: Option<String>, waker: Waker) {
        let bytes = request
            .list
            .iter()
            .filter(|s| s.kind == EntryKind::File)
            .filter_map(|s| std::fs::metadata(&s.path).ok())
            .map(|m| m.len())
            .sum();
        let files = request
            .list
            .iter()
            .filter(|s| s.kind == EntryKind::File)
            .count() as u64;
        let options = CreateOptions {
            password,
            ..request.options
        };
        self.job = Some(jobs::spawn_create(
            request.dest,
            request.format,
            request.list,
            options,
            request.volume,
            (bytes, files),
            waker,
        ));
    }

    /// The changes that add the picked files to the folder being viewed.
    fn add_changes(&self) -> Result<Vec<Change>, String> {
        if self.add.sources.is_empty() {
            return Err("请先选择要添加的文件或文件夹".into());
        }
        let dir = self.browser.as_ref().map(|b| b.dir.as_str()).unwrap_or("");
        let list = sources::collect(&self.add.sources).map_err(|e| message(&e))?;
        Ok(list
            .into_iter()
            .map(|mut src| {
                let name = src.name.trim_start_matches('/').to_string();
                src.name = if dir.is_empty() {
                    name
                } else {
                    format!("{dir}/{name}")
                };
                Change::Add(src)
            })
            .collect())
    }

    fn start_update(&mut self, changes: Vec<Change>, waker: Waker) {
        let Some(b) = &self.browser else { return };
        if self.job.is_some() || !b.can_update() {
            return;
        }
        let options = UpdateOptions {
            password: b.password.clone(),
            ..Default::default()
        };
        self.place = Some(b.dir.clone());
        // The files being added are counted as they go; removing and renaming have no size
        // of their own to show.
        let files = changes
            .iter()
            .filter(|c| matches!(c, Change::Add(src) if src.kind == EntryKind::File))
            .count() as u64;
        self.job = Some(jobs::spawn_update(
            b.path.clone(),
            b.format,
            changes,
            options,
            "更新归档".into(),
            (0, files),
            waker,
        ));
    }

    /// Whether the open archive has encrypted entries and no password to read them with.
    fn needs_password(&self) -> bool {
        self.browser.as_ref().is_some_and(Browser::needs_password)
    }

    /// Asks before deleting the selected entries, a selected folder with everything in it.
    fn request_delete(&mut self) {
        let Some(b) = &self.browser else { return };
        if self.job.is_some() || !b.can_update() || b.selected.is_empty() {
            return;
        }
        let paths = b.expand_selection();
        if paths.is_empty() {
            return;
        }
        let totals = b.selection_totals();
        let description = match b.selected.iter().next() {
            Some(name) if b.selected.len() == 1 => {
                let short = name.rsplit('/').next().unwrap_or(name);
                match (b.has_dir(name), totals.files) {
                    (true, n) if n > 0 => {
                        format!("将从归档中删除“{short}”及其中的 {n} 个文件")
                    }
                    _ => format!("将从归档中删除“{short}”"),
                }
            }
            _ => format!("将从归档中删除 {} 个条目", paths.len()),
        };
        self.delete_request = Some((
            paths.into_iter().collect(),
            format!("{description}。原归档在成功前不会被修改。"),
        ));
    }

    /// Opens the rename dialog on the one selected entry.
    fn request_rename(&mut self) {
        let Some(b) = &self.browser else { return };
        if self.job.is_some() || !b.can_update() || b.selected.len() != 1 {
            return;
        }
        let Some(path) = b.selected.iter().next().cloned() else {
            return;
        };
        self.rename_input = path.rsplit('/').next().unwrap_or(&path).to_string();
        self.rename_error = None;
        self.rename_from = Some(path);
        self.dialog_focus = true;
    }

    /// The changes that rename an entry to `name`, taking everything under a folder with it.
    fn rename_changes(&self, from: &str, name: &str) -> Result<Vec<Change>, String> {
        let name = name.trim();
        if name.is_empty() {
            return Err("名称不能为空".into());
        }
        if name.contains('/') || name.contains('\\') {
            return Err("名称不能包含路径分隔符".into());
        }
        if airpack_core::safety::validate(name).is_err() {
            return Err("名称含有不允许的字符".into());
        }
        let (parent, old) = from.rsplit_once('/').unwrap_or(("", from));
        if name == old {
            return Err("名称没有变化".into());
        }
        let to = if parent.is_empty() {
            name.to_string()
        } else {
            format!("{parent}/{name}")
        };
        let Some(b) = &self.browser else {
            return Err("没有打开的归档".into());
        };
        let inside = format!("{to}/");
        if b.entries
            .iter()
            .any(|e| e.path == to || e.path.starts_with(&inside))
        {
            return Err("同名条目已存在".into());
        }
        let mut changes = vec![Change::Rename {
            from: from.to_string(),
            to: to.clone(),
        }];
        let under = format!("{from}/");
        for entry in &b.entries {
            if let Some(rest) = entry.path.strip_prefix(&under) {
                changes.push(Change::Rename {
                    from: entry.path.clone(),
                    to: format!("{to}/{rest}"),
                });
            }
        }
        Ok(changes)
    }

    /// Goes to another folder of the open archive; `keep_focus` leaves the keyboard with the
    /// file list afterwards.
    fn navigate(&mut self, to: &str, keep_focus: bool) {
        let Some(b) = &mut self.browser else { return };
        if !b.go(to) {
            return;
        }
        self.arrived(keep_focus);
    }

    fn go_back(&mut self) {
        if let Some(b) = &mut self.browser
            && b.back()
        {
            self.arrived(true);
        }
    }

    fn go_forward(&mut self) {
        if let Some(b) = &mut self.browser
            && b.forward()
        {
            self.arrived(true);
        }
    }

    fn go_up(&mut self) {
        if let Some(b) = &mut self.browser
            && b.up()
        {
            self.arrived(true);
        }
    }

    /// Follows a change of place: nothing stays selected or previewed, and the file list
    /// starts afresh.
    fn arrived(&mut self, keep_focus: bool) {
        self.clear_preview();
        self.table_epoch += 1;
        self.refocus_table = keep_focus;
        self.tree_current = self.browser.as_ref().map(|b| b.dir.clone());
        self.expand_tree();
    }

    /// Starts the file list afresh in the same place: no anchor left from the rows before,
    /// where it was scrolled to, and the keyboard still on it.
    fn restart_list(&mut self) {
        self.table_epoch += 1;
        self.restore_offset = true;
        self.refocus_table = true;
    }

    /// Opens the tree down to the folder being viewed.
    fn expand_tree(&mut self) {
        let Some(b) = &self.browser else { return };
        let mut open = vec![String::new()];
        open.extend(b.ancestors(&b.dir));
        open.push(b.dir.clone());
        self.tree_open.extend(open);
    }

    /// Selects every row shown.
    fn select_all(&mut self) {
        let Some(b) = &mut self.browser else { return };
        b.selected = self.rows.iter().map(|row| row.path.clone()).collect();
    }

    /// Opens the one selected entry: enters a folder, or hands a file to the system.
    fn open_selected(&mut self, waker: Waker) {
        let Some(b) = &self.browser else { return };
        if b.selected.len() != 1 {
            return;
        }
        let Some(path) = b.selected.iter().next().cloned() else {
            return;
        };
        if b.has_dir(&path) {
            self.navigate(&path, true);
            return;
        }
        // A selected path that is not a folder is one of the rows, so it is a file in the
        // archive.
        let (archive, password) = (b.path.clone(), b.password.clone());
        self.request_open(archive, path, password, waker);
    }

    /// Copies the names of the selected entries.
    fn copy_names(&mut self, ui: &mut Ui<'_>) {
        let Some(b) = &self.browser else { return };
        let names: Vec<&str> = b
            .selected
            .iter()
            .map(|path| path.rsplit('/').next().unwrap_or(path))
            .collect();
        if names.is_empty() {
            return;
        }
        let count = names.len();
        ui.copy_text(names.join("\n"));
        self.notify(format!("已复制 {count} 个名称"), Tone::Neutral);
    }

    /// Escape: first the filter, then the selection.
    fn escape(&mut self) {
        let Some(b) = &mut self.browser else { return };
        if !b.filter.is_empty() {
            b.filter.clear();
            // The list is built anew for the rows without the filter, and takes the keyboard.
            self.refocus_table = true;
        } else if !b.selected.is_empty() {
            b.selected.clear();
            self.restart_list();
        }
    }

    /// Opens an archive dropped on the window.
    fn open_dropped(&mut self, path: PathBuf, waker: Waker) {
        if path.is_dir() {
            self.error = Some("请拖入归档文件，而不是文件夹".into());
            return;
        }
        self.start_list(path, None, waker);
    }

    /// Carries out what a button, a menu or a key asked for.
    fn apply(&mut self, action: Action, ui: &mut Ui<'_>) {
        let waker = ui.waker();
        match action {
            Action::OpenArchive => self.ask_open(ui),
            Action::NewArchive => self.open_create(ui),
            Action::ExtractDialog => self.open_extract(ui, false),
            Action::ExtractSelected => self.open_extract(ui, true),
            Action::ExtractHere => self.extract_quick(false, waker),
            Action::ExtractToFolder => self.extract_quick(true, waker),
            Action::Add => self.open_add(ui),
            Action::Delete => self.request_delete(),
            Action::Rename => self.request_rename(),
            Action::OpenEntry => self.open_selected(waker),
            Action::SelectAll => self.select_all(),
            Action::CopyNames => self.copy_names(ui),
            Action::Settings => ui.open_dialog(DIALOG_SETTINGS),
        }
        // A button or a menu of the toolbar used with the pointer hands the keyboard back to
        // the list, unless a dialog opened. One reached with the keyboard keeps it.
        if (ui.input().pressed || ui.input().released) && self.browser.is_some() && !self.modal(ui)
        {
            self.refocus_table = true;
        }
    }

    fn ask_open(&mut self, ui: &mut Ui<'_>) {
        if self.job.is_some() {
            return;
        }
        ui.show_file_dialog(
            OPEN_KEY,
            FileDialog::open_file()
                .title("打开归档")
                .filter("归档", FILE_FILTERS),
        );
    }

    fn open_create(&mut self, ui: &mut Ui<'_>) {
        if self.job.is_some() {
            return;
        }
        self.create_error = None;
        self.dialog_focus = true;
        ui.open_dialog(DIALOG_CREATE);
    }

    fn open_extract(&mut self, ui: &mut Ui<'_>, only_selected: bool) {
        let Some(b) = &self.browser else { return };
        if self.job.is_some() {
            return;
        }
        if self.extract.dest.trim().is_empty() {
            self.extract.dest = b.extract_dest(false).display().to_string();
        }
        self.extract.only_selected = only_selected && !b.selected.is_empty();
        self.extract_error = None;
        self.dialog_focus = true;
        ui.open_dialog(DIALOG_EXTRACT);
    }

    fn open_add(&mut self, ui: &mut Ui<'_>) {
        if self.job.is_some() || !self.browser.as_ref().is_some_and(Browser::can_update) {
            return;
        }
        self.add.sources.clear();
        self.add_error = None;
        self.dialog_focus = true;
        ui.open_dialog(DIALOG_ADD);
    }

    fn top_bar(&mut self, ui: &mut Ui<'_>) {
        let browsing = self.browser.is_some();
        let ready = browsing && self.job.is_none();
        let can_edit = ready && self.browser.as_ref().is_some_and(Browser::can_update);
        let selected = self.browser.as_ref().map_or(0, |b| b.selected.len());
        let folder = self
            .browser
            .as_ref()
            .map(Browser::folder_name)
            .unwrap_or_default();
        self.popup_open = false;
        ui.row().w_fill().px(12).py(8).gap(4).children(|ui| {
            if ui
                .button("打开")
                .icon(IconName::FolderOpen)
                .tooltip("打开归档 (Ctrl+O)")
                .disabled(self.job.is_some())
                .when(!browsing, |b| b.primary())
                .clicked()
            {
                self.apply(Action::OpenArchive, ui);
            }
            // The main action while an archive is open; the arrow beside it offers the one-step
            // ways of extracting.
            ui.row().gap(0).children(|ui| {
                let main_clicked = ui
                    .button("解压到")
                    .icon(IconName::Download)
                    .tooltip("选择位置并解压 (Ctrl+E)")
                    .disabled(!ready)
                    .when(browsing, |b| b.primary())
                    .clicked();
                let split = ui
                    .button("更多解压方式")
                    .icon(IconName::ChevronDown)
                    .icon_only()
                    .tooltip("更多解压方式")
                    .disabled(!ready)
                    .response();
                if main_clicked {
                    self.apply(Action::ExtractDialog, ui);
                }
                let chosen = ui.dropdown_menu(&split).children(|ui| {
                    if ui
                        .menu_item("解压到当前文件夹")
                        .icon(IconName::Download)
                        .clicked()
                    {
                        return Some(Action::ExtractHere);
                    }
                    if ui
                        .menu_item(format!("解压到“{folder}”"))
                        .icon(IconName::FolderPlus)
                        .clicked()
                    {
                        return Some(Action::ExtractToFolder);
                    }
                    if selected > 0 {
                        ui.menu_separator();
                        if ui
                            .menu_item(format!("解压所选 {selected} 项…"))
                            .icon(IconName::Download)
                            .clicked()
                        {
                            return Some(Action::ExtractSelected);
                        }
                    }
                    None
                });
                self.popup_open |= chosen.is_some();
                if let Some(Some(action)) = chosen {
                    self.apply(action, ui);
                }
            });
            ui.vertical_separator();
            if ui
                .button("添加")
                .icon(IconName::Upload)
                .ghost()
                .tooltip("向归档添加文件")
                .disabled(!can_edit)
                .clicked()
            {
                self.apply(Action::Add, ui);
            }
            if ui
                .button("新建")
                .icon(IconName::FilePlus)
                .ghost()
                .tooltip("新建归档 (Ctrl+N)")
                .disabled(self.job.is_some())
                .clicked()
            {
                self.apply(Action::NewArchive, ui);
            }
            ui.vertical_separator();
            if ui
                .button("删除")
                .icon(IconName::Trash)
                .ghost()
                .tooltip("从归档中删除所选 (Delete)")
                .disabled(!can_edit || selected == 0)
                .clicked()
            {
                self.apply(Action::Delete, ui);
            }
            if ui
                .button("改名")
                .icon(IconName::Edit)
                .ghost()
                .tooltip("重命名所选 (F2)")
                .disabled(!can_edit || selected != 1)
                .clicked()
            {
                self.apply(Action::Rename, ui);
            }
            ui.spacer();
            if ui
                .button("设置")
                .icon(IconName::Gear)
                .ghost()
                .icon_only()
                .tooltip("设置 (Ctrl+,)")
                .clicked()
            {
                self.apply(Action::Settings, ui);
            }
        });
    }

    fn path_bar(&mut self, ui: &mut Ui<'_>) {
        let Some(browser) = &mut self.browser else {
            return;
        };
        let crumbs = browser.breadcrumbs();
        let last = crumbs.len() - 1;
        let mut step = None;
        let mut filter = None;
        ui.row().w_fill().px(12).py(6).gap(4).children(|ui| {
            if ui
                .button("后退")
                .icon(IconName::ArrowLeft)
                .ghost()
                .small()
                .icon_only()
                .tooltip("后退 (Alt+←)")
                .disabled(!browser.can_back())
                .clicked()
            {
                step = Some(Step::Back);
            }
            if ui
                .button("前进")
                .icon(IconName::ArrowRight)
                .ghost()
                .small()
                .icon_only()
                .tooltip("前进 (Alt+→)")
                .disabled(!browser.can_forward())
                .clicked()
            {
                step = Some(Step::Forward);
            }
            if ui
                .button("上一级")
                .icon(IconName::ArrowUp)
                .ghost()
                .small()
                .icon_only()
                .tooltip("上一级 (Backspace)")
                .disabled(browser.dir.is_empty())
                .clicked()
            {
                step = Some(Step::Up);
            }
            ui.vertical_separator();
            ui.breadcrumb().children(|path| {
                for (i, (label, dir)) in crumbs.iter().enumerate() {
                    let icon = if i == 0 {
                        IconName::FileArchive
                    } else {
                        IconName::Folder
                    };
                    if i == last {
                        path.current(label).icon(icon);
                    } else if path.item(label).icon(icon).clicked() {
                        step = Some(Step::To(dir.clone()));
                    }
                }
            });
            ui.spacer();
            filter = Some(
                ui.text_input(&mut browser.filter)
                    .placeholder("筛选")
                    .icon(IconName::Search)
                    .clearable()
                    .w(FILTER_WIDTH)
                    .response(),
            );
        });
        self.filter_response = filter;
        self.keep(filter.as_ref());
        match step {
            Some(Step::Back) => self.go_back(),
            Some(Step::Forward) => self.go_forward(),
            Some(Step::Up) => self.go_up(),
            Some(Step::To(dir)) => self.navigate(&dir, true),
            None => {}
        }
    }

    fn tree_ui(&mut self, ui: &mut Ui<'_>) {
        let Some(browser) = &self.browser else {
            return;
        };
        let current = browser.dir.clone();
        let name = browser.name();
        let mut held = None;
        ui.scroll().h_fill().children(|ui| {
            ui.column().w_fill().p(6).children(|ui| {
                ui.tree(&mut self.tree_current)
                    .expanded(&mut self.tree_open)
                    .children(|tree| {
                        let root = tree
                            .item(String::new(), name)
                            .icon(IconName::FileArchive)
                            .children(|tree| tree_items(tree, browser, "", 1, &mut held));
                        if root.focused() {
                            held = Some(root);
                        }
                    });
            });
        });
        self.keep(held.as_ref());
        if let Some(dir) = self.tree_current.clone()
            && dir != current
        {
            // The keyboard stays in the tree, where the next arrow press belongs.
            self.navigate(&dir, false);
        }
    }

    fn table_ui(&mut self, ui: &mut Ui<'_>, out: &mut TableOut) {
        let have_table = self.table_response.is_some();
        let Some(browser) = &mut self.browser else {
            return;
        };
        // The rows are rebuilt only when the place, the filter or the sort changes.
        let key = (browser.dir.clone(), browser.filter.clone(), browser.sort);
        if self.rows_key.as_ref() != Some(&key) {
            let (same_place, same_sort) = match &self.rows_key {
                Some((dir, _, sort)) => (*dir == key.0, *sort == key.2),
                None => (false, false),
            };
            self.rows = browser.children();
            browser.retain_visible(&self.rows);
            self.rows_key = Some(key);
            self.shown = totals_of(&self.rows);
            self.chosen = browser.selection_totals();
            self.sel_seen = browser.selected.clone();
            if same_place && same_sort {
                // Only the filter changed: the list starts afresh.
                self.table_epoch += 1;
            } else if same_place {
                // Only the sort changed: the list stays where it was scrolled to, and keeps
                // the keyboard.
                self.list_offset = self.table_response.map_or(0.0, |r| ui.scroll_offset(&r));
                self.list_offset_x = self.table_response.map_or(0.0, |r| ui.scroll_offset_x(&r));
                self.restore_offset = true;
                self.table_epoch += 1;
                self.refocus_table = true;
            }
        } else if browser.selected != self.sel_seen {
            self.chosen = browser.selection_totals();
            self.sel_seen = browser.selected.clone();
        }

        let rows = &self.rows;
        let mut selected: BTreeSet<usize> = rows
            .iter()
            .enumerate()
            .filter(|(_, c)| browser.selected.contains(&c.path))
            .map(|(i, _)| i)
            .collect();
        let mut sort = browser.sort;
        let mut widths = std::mem::take(&mut self.column_widths);
        let auto_widths = widths.is_empty();
        let mut auto_before = None;
        let theme = ui.theme();
        let (muted, accent) = (theme.muted_foreground, theme.accent);

        // What a press on a row drags: the selection when the row is part of it, otherwise the
        // row alone. Its entries are extracted to a temporary folder before the system drag
        // starts; the cells pick them up once they are ready while the button is still down.
        let archive = browser.path.clone();
        let selected_paths = &browser.selected;
        let ready_key = self
            .drag_ready
            .as_ref()
            .filter(|_| self.job.is_none())
            .map(|r| r.key.clone());
        let ready_paths = self
            .drag_ready
            .as_ref()
            .filter(|_| self.job.is_none())
            .map(|r| r.paths.clone());
        let selection_ready = match (&ready_key, &ready_paths) {
            (Some(key), Some(paths))
                if key.0 == archive && key.1.iter().eq(selected_paths.iter()) =>
            {
                Some(paths.clone())
            }
            _ => None,
        };
        let hover_row = self.hover_row;
        let mut events = CellEvents::default();

        let (response, hovered, activated, sort_changed) = if rows.is_empty() {
            let filtered = !browser.filter.is_empty();
            let (_, response) = ui.column().fill().children_with_response(|ui| {
                ui.empty(if filtered {
                    "没有匹配的条目"
                } else {
                    "这个文件夹是空的"
                })
                .icon(IconName::FolderOpen)
                .description(if filtered {
                    "换个关键词，或按 Esc 清除筛选"
                } else {
                    "可以用“添加”把文件放进这个文件夹"
                });
            });
            (response, None, None, false)
        } else {
            let columns = [
                TableColumn::new("名称")
                    .w(FILE_COLUMN_WIDTHS[0])
                    .sortable()
                    .resizable(),
                TableColumn::new("大小")
                    .w(FILE_COLUMN_WIDTHS[1])
                    .align(Align::End)
                    .sortable()
                    .resizable(),
                TableColumn::new("压缩后")
                    .w(FILE_COLUMN_WIDTHS[2])
                    .align(Align::End)
                    .sortable()
                    .resizable(),
                TableColumn::new("类型")
                    .w(FILE_COLUMN_WIDTHS[3])
                    .sortable()
                    .resizable(),
                TableColumn::new("修改时间")
                    .w(FILE_COLUMN_WIDTHS[4])
                    .sortable(),
            ];
            let (table, response) = ui.key(self.table_epoch, |ui| {
                if auto_widths {
                    let name = if have_table {
                        auto_name_width(ui.available_width())
                    } else {
                        FILE_COLUMN_WIDTHS[0]
                    };
                    widths = vec![name, -1.0, -1.0, -1.0, -1.0];
                    auto_before = Some(widths.clone());
                }
                let table = ui
                    .table(&columns, rows.len())
                    .row_height(ROW_HEIGHT)
                    .h_fill()
                    .selection(&mut selected)
                    .sort(&mut sort)
                    .column_widths(&mut widths)
                    .show(|row, i| {
                        let child = &rows[i];
                        let selected_here = selected_paths.contains(&child.path);
                        let ready = if selected_here {
                            selection_ready.clone()
                        } else if let (Some(key), Some(paths)) = (&ready_key, &ready_paths)
                            && key.0 == archive
                            && key.1.len() == 1
                            && key.1[0] == child.path
                        {
                            Some(paths.clone())
                        } else {
                            None
                        };
                        let look = CellLook {
                            row: i,
                            path: &child.path,
                            ready: ready.as_ref(),
                            selected: selected_here,
                            hovered: hover_row == Some(i),
                            align_end: false,
                            first: false,
                            last: false,
                        };
                        let first = CellLook {
                            first: true,
                            ..look
                        };
                        let end = CellLook {
                            align_end: true,
                            ..look
                        };
                        let last = CellLook { last: true, ..look };
                        row.cell(|ui| {
                            drag_cell(ui, &first, &mut events, |ui| {
                                ui.row().gap(8).w_fill().children(|ui| {
                                    let color = if child.is_dir { accent } else { muted };
                                    ui.icon(child.icon).size(16).text_color(color);
                                    ui.text(&child.name).truncate();
                                    if child.encrypted {
                                        ui.icon(IconName::Lock).size(12).text_color(muted);
                                    }
                                });
                            });
                        });
                        let size = if child.is_dir {
                            String::new()
                        } else {
                            size_text(child.size)
                        };
                        row.cell(|ui| {
                            drag_cell(ui, &end, &mut events, |ui| {
                                ui.text(size);
                            });
                        });
                        let packed = if child.is_dir {
                            String::new()
                        } else if child.packed == 0 {
                            "—".to_string()
                        } else {
                            size_text(child.packed)
                        };
                        row.cell(|ui| {
                            drag_cell(ui, &end, &mut events, |ui| {
                                ui.text(packed);
                            });
                        });
                        row.cell(|ui| {
                            drag_cell(ui, &look, &mut events, |ui| {
                                ui.text(&child.kind);
                            });
                        });
                        let modified = match child.modified {
                            Some(time) => time_text(time, child.zone_known, false),
                            None => String::new(),
                        };
                        row.cell(|ui| {
                            drag_cell(ui, &last, &mut events, |ui| {
                                ui.text(modified);
                            });
                        });
                        row.tooltip(&child.path);
                    });
                let response = table.response();
                // The cells took the click the table would have seen on the row. Its selection
                // rules are applied here, and its anchor and current row are kept in step so
                // that Shift+click and the arrow keys go on from the same row.
                let (command, shift) = (ui.input().command, ui.input().shift);
                if let Some((row, _)) = events.clicked {
                    let anchor = ui.local((response.id(), "anchor"), || None::<usize>);
                    if command {
                        if !selected.remove(&row) {
                            selected.insert(row);
                        }
                        ui.local_mut(
                            (response.id(), "anchor"),
                            || None::<usize>,
                            |a| {
                                *a = Some(row);
                            },
                        );
                    } else if shift {
                        let from = anchor.unwrap_or(row);
                        let (first, last) = (from.min(row), from.max(row));
                        selected.clear();
                        selected.extend(first..=last);
                    } else {
                        selected.clear();
                        selected.insert(row);
                        ui.local_mut(
                            (response.id(), "anchor"),
                            || None::<usize>,
                            |a| {
                                *a = Some(row);
                            },
                        );
                    }
                    ui.local_mut(
                        (response.id(), "selected"),
                        || None::<usize>,
                        |s| {
                            *s = Some(row);
                        },
                    );
                    events.selection_changed = true;
                }
                if let Some((row, _)) = events.secondary {
                    if !selected.contains(&row) {
                        selected.clear();
                        selected.insert(row);
                        ui.local_mut(
                            (response.id(), "anchor"),
                            || None::<usize>,
                            |a| {
                                *a = Some(row);
                            },
                        );
                        events.selection_changed = true;
                    }
                    ui.local_mut(
                        (response.id(), "selected"),
                        || None::<usize>,
                        |s| {
                            *s = Some(row);
                        },
                    );
                }
                (table, response)
            });
            (
                response,
                table.hovered(),
                table.activated(),
                table.sort_changed(),
            )
        };
        if auto_widths && auto_before.as_ref() == Some(&widths) {
            // The user has not dragged a column edge yet; keep the name column filling the table.
            self.column_widths.clear();
        } else if widths.iter().all(|&width| width < 0.0) {
            self.column_widths.clear();
        } else {
            self.column_widths = widths;
        }
        self.table_response = Some(response);
        self.table_focused = response.focused();

        if !rows.is_empty() && (response.changed() || events.selection_changed) {
            browser.selected = selected.iter().map(|&i| rows[i].path.clone()).collect();
        }
        if !rows.is_empty() {
            if sort_changed {
                browser.sort = sort;
            }
            if self.restore_offset {
                ui.set_scroll_offset(&response, self.list_offset);
                ui.set_scroll_offset_x(&response, self.list_offset_x);
                self.restore_offset = false;
            } else {
                self.list_offset = ui.scroll_offset(&response);
                self.list_offset_x = ui.scroll_offset_x(&response);
            }
            if self.refocus_table
                || events.pressed.is_some()
                || events.held
                || events.clicked.is_some()
                || events.secondary.is_some()
            {
                ui.focus(&response);
                // The keys that act on the list are read before the list is drawn, so it
                // counts as having the keyboard from this frame on.
                self.table_focused = true;
            }
        }
        self.refocus_table = false;

        // A drag that got its paths this frame is now in the system's hands.
        if let Some(paths) = events.drag.take() {
            self.drag_in_flight = true;
            self.last_drag = Some(paths.iter().cloned().collect());
        }
        // A press on a row asks for what it would drag to be extracted. The drag starts on the
        // frame the entries are ready, while the button is still down.
        if let Some(i) = events.pressed
            && let Some(child) = rows.get(i)
        {
            let tops: BTreeSet<String> = if browser.selected.contains(&child.path) {
                browser.selected.clone()
            } else {
                BTreeSet::from([child.path.clone()])
            };
            if browser.needs_password() {
                self.notice = Some((
                    "这个文件已加密，请先在状态栏输入密码".into(),
                    Tone::Warning,
                    self.now,
                ));
            } else if self.job.is_none() {
                let waker = ui.waker();
                prepare_drag_entries(
                    &mut self.drag_ready,
                    &mut self.drag_job,
                    browser,
                    &tops,
                    waker,
                );
            }
        }

        // The row under the pointer, whether the pointer is over one of its cells or between
        // them; every cell of the row shows the hover on the next frame.
        let hovered = hovered.or(events.hovered);
        if self.hover_row != hovered {
            self.hover_row = hovered;
            ui.request_repaint();
        }
        let activated = activated.or_else(|| {
            events
                .clicked
                .filter(|(_, double)| *double)
                .map(|(row, _)| row)
        });

        // Clicking the space below the rows clears the selection, as in a file manager.
        let mut restart = false;
        let pointer = ui.pointer();
        let rect = response.rect();
        let blank = hovered.is_none()
            && pointer.is_some_and(|(x, y)| {
                // Below the header, whose height grows with the text size as the rows do.
                y > rect.y + ui.theme().row_height + 4.0 && x < rect.right() - SCROLLBAR_WIDTH
            });
        if blank
            && (response.clicked() || response.secondary_clicked())
            && !browser.selected.is_empty()
        {
            browser.selected.clear();
            // The list starts over: the next Shift+click or arrow key counts from the row it
            // lands on, not from one selected before. A right-click opens its menu first, so
            // the list waits until the menu has closed.
            restart = response.clicked();
            self.menu_restart = response.secondary_clicked();
        }

        // The row or the blank space that was right-clicked, remembered from the frame the menu
        // opened on: afterwards the pointer rests on the menu, not on the list.
        let cell_menu = match &events.secondary {
            Some((_, resp)) => Some(*resp),
            None => self.menu_cell.and_then(|id| {
                events
                    .responses
                    .iter()
                    .find(|(_, r)| r.id() == id)
                    .map(|(_, r)| *r)
            }),
        };
        if let Some((row, resp)) = events.secondary {
            self.menu_target = Some(rows.get(row).map(|r| r.path.clone()));
            self.menu_cell = Some(resp.id());
            if !self.menu_open {
                // While the menu is up the arrow keys belong to it, not to the list.
                ui.clear_focus();
            }
        } else if response.secondary_clicked() {
            self.menu_target = Some(hovered.map(|i| rows[i].path.clone()));
            self.menu_cell = None;
            if !self.menu_open {
                ui.clear_focus();
            }
        }
        let single = match browser.selected.len() {
            1 => browser
                .selected
                .iter()
                .next()
                .and_then(|path| rows.iter().find(|row| &row.path == path)),
            _ => None,
        };
        let info = MenuInfo {
            count: browser.selected.len(),
            one_file: single.is_some_and(|row| !row.is_dir),
            can_update: browser.can_update() && self.job.is_none(),
            ready: self.job.is_none(),
        };
        let on_row = matches!(&self.menu_target, Some(Some(_)));
        let menu_response = cell_menu.unwrap_or(response);
        let chosen = ui
            .context_menu(&menu_response)
            .children(|ui| list_menu(ui, &info, on_row));
        let open = chosen.is_some();
        if self.menu_open && !open && !rows.is_empty() && !ui.input().pressed {
            // The keys go back to the list at once, once the menu has let go of them. A press
            // that closed the menu decides for itself where the keyboard goes.
            ui.focus(&response);
            self.table_focused = true;
        }
        self.menu_open = open;
        if !open {
            self.menu_target = None;
            self.menu_cell = None;
            if self.menu_restart {
                self.menu_restart = false;
                restart = true;
            }
        }
        out.action = chosen.flatten();

        if open {
            return;
        }
        if let Some(i) = activated {
            let child = &rows[i];
            if child.is_dir {
                out.go = Some(child.path.clone());
            } else {
                out.picked = Some(Picked::Entry {
                    archive: browser.path.clone(),
                    entry: child.path.clone(),
                    size: child.size,
                    password: browser.password.clone(),
                    open: true,
                });
            }
        } else if let Some(row) = single {
            out.picked = Some(if row.is_dir {
                Picked::Clear
            } else {
                Picked::Entry {
                    archive: browser.path.clone(),
                    entry: row.path.clone(),
                    size: row.size,
                    password: browser.password.clone(),
                    open: false,
                }
            });
        } else {
            out.picked = Some(Picked::Clear);
        }
        self.keep(Some(&response));
        if restart {
            self.restart_list();
        }
    }

    /// The folder tree beside the file list, with a draggable divider.
    fn file_area(&mut self, ui: &mut Ui<'_>, out: &mut TableOut) {
        if self.settings.show_tree {
            let mut width = self.tree_width;
            ui.resizable(&mut width)
                .min(TREE_MIN)
                .max(TREE_MAX)
                .min_rest(LIST_MIN)
                .first(|ui| self.tree_ui(ui))
                .second(|ui| self.table_ui(ui, out));
            self.tree_width = width;
        } else {
            self.table_ui(ui, out);
        }
    }

    fn browser_area(&mut self, ui: &mut Ui<'_>) {
        let mut out = TableOut::default();
        if self.settings.show_pane {
            let mut width = self.pane_width;
            let rest = if self.settings.show_tree {
                TREE_MIN + LIST_MIN + 5.0
            } else {
                LIST_MIN
            };
            ui.resizable(&mut width)
                .size_second()
                .min(PANE_MIN)
                .max(PANE_MAX)
                .min_rest(rest)
                .first(|ui| self.file_area(ui, &mut out))
                .second(|ui| self.pane_ui(ui));
            self.pane_width = width;
        } else {
            self.file_area(ui, &mut out);
        }
        if let Some(action) = out.action {
            self.apply(action, ui);
        }
        if let Some(dir) = out.go {
            self.navigate(&dir, true);
        }
        match out.picked {
            Some(Picked::Entry {
                archive,
                entry,
                size,
                password,
                open,
            }) => {
                let waker = ui.waker();
                if open {
                    self.request_open(archive, entry, password, waker);
                } else {
                    self.request_preview(archive, entry, size, password, waker);
                }
            }
            Some(Picked::Clear) => self.clear_preview(),
            None => {}
        }
    }

    /// The details pane: what is selected, and a preview of a single file.
    fn pane_ui(&mut self, ui: &mut Ui<'_>) {
        let Some(browser) = &self.browser else {
            return;
        };
        let chosen: Vec<&Child> = self
            .rows
            .iter()
            .filter(|row| browser.selected.contains(&row.path))
            .collect();
        let room = (self.pane_width - 24.0).max(40.0);
        let (archive, password) = (browser.path.clone(), browser.password.clone());
        // What a drag from the details pane carries: the selection, extracted to a temporary
        // folder unless a single previewed file is already there. The whole pane is the drag
        // source for a folder or several entries; for one file it is the preview card.
        let selected: BTreeSet<String> = browser.selected.clone();
        let needs_password = browser.needs_password();
        let can_drag = !selected.is_empty() && self.job.is_none() && !needs_password;
        let selection_ready: Option<Arc<[PathBuf]>> = self
            .drag_ready
            .as_ref()
            .filter(|r| drag_key_matches(&r.key, &archive, &selected))
            .map(|r| r.paths.clone());
        let single_file = matches!(chosen.as_slice(), [one] if !one.is_dir);
        let mut start_prep = false;
        let mut warn_password = false;
        let mut open_path = None;
        ui.scroll().w_fill().h_fill().children(|ui| {
            let (_, pane) = ui
                .column()
                .w_fill()
                .p(12)
                .gap(10)
                .children_with_response(|ui| {
                    match chosen.as_slice() {
                        [] => {
                            let inside = !browser.dir.is_empty();
                            let title = match browser.dir.rsplit('/').next() {
                                Some(folder) if inside => folder.to_string(),
                                _ => browser.name(),
                            };
                            ui.text(title).font_semibold().w_fill();
                            if inside {
                                ui.text(&browser.dir).muted().text_sm().mono().w_fill();
                            } else {
                                field(ui, "格式", browser.format.name());
                            }
                            let counts = if inside { self.shown } else { browser.totals() };
                            field(
                                ui,
                                if inside { "此文件夹" } else { "归档" },
                                totals_text(counts.files, counts.folders, counts.bytes),
                            );
                            if browser.needs_password() {
                                ui.text(
                                    "这个归档的内容已加密：输入密码后才能读取、添加、删除或改名。",
                                )
                                .muted()
                                .text_sm();
                            } else if !browser.can_update() {
                                ui.text("这个归档只能读取，不能添加、删除或改名。")
                                    .muted()
                                    .text_sm();
                            }
                        }
                        [one] if one.is_dir => {
                            ui.text(&one.name).font_semibold().w_fill();
                            ui.text(&one.path).muted().text_sm().mono().w_fill();
                            field(ui, "类型", "文件夹");
                            field(
                                ui,
                                "内容",
                                totals_text(
                                    self.chosen.files,
                                    self.chosen.folders,
                                    self.chosen.bytes,
                                ),
                            );
                            field(ui, "修改时间", modified_text(one));
                        }
                        [one] => {
                            ui.text(&one.name).font_semibold().w_fill();
                            ui.text(&one.path).muted().text_sm().mono().w_fill();
                            field(ui, "类型", &one.kind);
                            field(ui, "大小", size_text(one.size));
                            field(
                                ui,
                                "压缩后",
                                if one.packed > 0 {
                                    size_text(one.packed)
                                } else {
                                    "—".to_string()
                                },
                            );
                            field(ui, "压缩率", ratio_text(one.size, one.packed));
                            field(ui, "修改时间", modified_text(one));
                            if let Some(crc) = one.crc {
                                field(ui, "CRC-32", format!("{crc:08X}"));
                            }
                            if !one.method.is_empty() {
                                field(ui, "方法", &one.method);
                            }
                            if one.encrypted {
                                field(ui, "加密", "是");
                            }
                            ui.separator();
                            let file = self.preview_file.clone();
                            let (_, card) = ui.column().w_fill().gap(8).children_with_response(
                                |ui| match &self.preview {
                                    PreviewState::Pending => {
                                        ui.row().gap(8).children(|ui| {
                                            ui.spinner();
                                            ui.text("正在提取…").muted();
                                        });
                                    }
                                    PreviewState::Text { shown, cut } => {
                                        ui.text(shown).mono().text_sm().w_fill();
                                        if *cut {
                                            ui.text(format!("只显示前 {PREVIEW_LINES} 行"))
                                                .muted()
                                                .text_sm();
                                        }
                                    }
                                    PreviewState::Image(bitmap) => {
                                        let (w, h) = bitmap.size();
                                        let size = fit_picture(w, h, room);
                                        ui.image(bitmap).size(size.0, size.1).alt(&one.name);
                                    }
                                    PreviewState::Notice(text) | PreviewState::Failed(text) => {
                                        ui.text(text).muted();
                                    }
                                    PreviewState::None => {}
                                },
                            );
                            // Dragging the preview out hands the file to another program. The file
                            // is already extracted for the preview; a preview that was not extracted
                            // takes the same path as the list: its entries are extracted until ready.
                            let ready: Option<Vec<PathBuf>> = file
                                .clone()
                                .map(|f| vec![f])
                                .or_else(|| selection_ready.as_ref().map(|p| p.to_vec()));
                            if let Some(paths) = ready {
                                let from_preview = file.is_some();
                                let started = std::cell::Cell::new(false);
                                let dropped = ui.drag_out(&card, || {
                                    started.set(true);
                                    DragOut::files(paths.iter().cloned())
                                });
                                if started.get() {
                                    self.drag_in_flight = true;
                                    self.last_drag = Some(paths.clone());
                                }
                                if matches!(dropped, Some(DragEnd::Dropped)) && from_preview {
                                    // Another program took the file: its folder is kept when the
                                    // selection moves on, as for a file opened here.
                                    self.preview_opened = true;
                                }
                            } else if ui.input().pressed && card.pressed() {
                                if needs_password {
                                    warn_password = true;
                                } else if can_drag {
                                    let _ = ui.drag_out(&card, DragOut::default);
                                    start_prep = true;
                                }
                            }
                            if file.is_some() && cfg!(any(windows, target_os = "macos")) {
                                ui.text("可以把预览拖到其他程序").muted().text_sm();
                            }
                            if ui
                                .button("用系统程序打开")
                                .icon(IconName::ExternalLink)
                                .small()
                                .clicked()
                            {
                                open_path = Some(one.path.clone());
                            }
                        }
                        many => {
                            ui.text(format!("已选 {} 项", many.len()))
                                .font_semibold()
                                .w_fill();
                            field(
                                ui,
                                "内容",
                                totals_text(
                                    self.chosen.files,
                                    self.chosen.folders,
                                    self.chosen.bytes,
                                ),
                            );
                        }
                    }
                    if !single_file
                        && !chosen.is_empty()
                        && !needs_password
                        && cfg!(any(windows, target_os = "macos"))
                    {
                        ui.text("可以把所选拖到文件夹解压").muted().text_sm();
                    }
                });
            if !single_file {
                if let Some(paths) = &selection_ready {
                    let started = std::cell::Cell::new(false);
                    let _ = ui.drag_out(&pane, || {
                        started.set(true);
                        DragOut::files(paths.iter().cloned())
                    });
                    if started.get() {
                        self.drag_in_flight = true;
                        self.last_drag = Some(paths.iter().cloned().collect());
                    }
                } else if !chosen.is_empty() && ui.input().pressed && pane.pressed() {
                    if needs_password {
                        warn_password = true;
                    } else if can_drag {
                        let _ = ui.drag_out(&pane, DragOut::default);
                        start_prep = true;
                    }
                }
            }
        });
        if start_prep && let Some(browser) = self.browser.as_ref() {
            let waker = ui.waker();
            prepare_drag_entries(
                &mut self.drag_ready,
                &mut self.drag_job,
                browser,
                &selected,
                waker,
            );
        }
        if warn_password {
            self.notice = Some((
                "这个文件已加密，请先在状态栏输入密码".into(),
                Tone::Warning,
                self.now,
            ));
        }
        if let Some(path) = open_path {
            let waker = ui.waker();
            self.request_open(archive, path, password, waker);
        }
    }

    fn empty_ui(&mut self, ui: &mut Ui<'_>) {
        let loading = matches!(self.screen, Screen::Loading);
        ui.column().w_fill().h_fill().children(|ui| {
            if loading {
                ui.column()
                    .w_fill()
                    .h_fill()
                    .center()
                    .gap(12)
                    .children(|ui| {
                        ui.spinner();
                        ui.text("正在读取归档…").muted();
                    });
            } else {
                ui.empty("打开归档，或把文件拖进窗口")
                    .icon(IconName::Archive)
                    .description("支持 7z、zip、ipa、ipsw、rar、iso、cab、rpm、cpio、cpio.gz、tar 系列、gz、bz2、xz、zst")
                    .children(|ui| {
                        if ui
                            .button("打开归档")
                            .primary()
                            .icon(IconName::FolderOpen)
                            .clicked()
                        {
                            self.apply(Action::OpenArchive, ui);
                        }
                        if ui
                            .button("新建归档")
                            .outline()
                            .icon(IconName::FilePlus)
                            .clicked()
                        {
                            self.apply(Action::NewArchive, ui);
                        }
                    });
            }
        });
    }

    fn status_bar(&mut self, ui: &mut Ui<'_>) {
        let expired = self
            .notice
            .as_ref()
            .is_some_and(|(_, _, at)| self.now.saturating_sub(*at) >= NOTICE_SECONDS);
        if expired {
            self.notice = None;
        }
        ui.row().w_fill().px(12).py(5).gap(12).children(|ui| {
            match &self.browser {
                Some(b) => {
                    if !b.selected.is_empty() {
                        ui.text(format!(
                            "已选 {} 项：{}",
                            b.selected.len(),
                            totals_text(self.chosen.files, self.chosen.folders, self.chosen.bytes)
                        ));
                    } else if !b.filter.is_empty() {
                        ui.text(format!(
                            "筛选结果：{}",
                            totals_text(self.shown.files, self.shown.folders, self.shown.bytes)
                        ));
                    } else if b.dir.is_empty() {
                        // The root's rows are the archive's top-level entries alone; what the
                        // user wants to know there is what the archive holds.
                        let all = b.totals();
                        ui.text(totals_text(all.files, all.folders, all.bytes));
                    } else {
                        ui.text(totals_text(
                            self.shown.files,
                            self.shown.folders,
                            self.shown.bytes,
                        ));
                    }
                    ui.spacer();
                    if b.is_encrypted() {
                        let label = if b.password.is_some() {
                            "重新输入密码"
                        } else {
                            "输入密码"
                        };
                        if ui.button(label).small().ghost().clicked() {
                            self.pending_password = Some(PasswordFor::Unlock);
                        }
                    }
                    if !b.can_update() {
                        ui.text("只读").muted();
                    }
                    ui.text(format!("{} · {}", b.name(), b.format.name()))
                        .muted();
                }
                None => {
                    ui.text("未打开归档").muted();
                    ui.spacer();
                }
            }
            // What just happened, where it covers nothing.
            if let Some((text, tone, at)) = &self.notice {
                let theme = ui.theme();
                let (icon, color) = match tone {
                    Tone::Success => (IconName::Success, theme.success),
                    Tone::Warning => (IconName::Warning, theme.warning),
                    Tone::Danger => (IconName::Error, theme.danger),
                    _ => (IconName::Info, theme.muted_foreground),
                };
                ui.row().max_w(460.0).gap(6).children(|ui| {
                    ui.icon(icon).size(14).text_color(color);
                    ui.text(text).truncate();
                });
                ui.request_repaint_after(
                    NOTICE_SECONDS.saturating_sub(self.now.saturating_sub(*at)),
                );
            }
            if let Some(job) = &self.job {
                ui.text(&job.label).muted();
                if self.job_fraction > 0.0 {
                    ui.progress(f64::from(self.job_fraction)).w(120);
                } else {
                    ui.spinner();
                }
                let (files_done, files_total, _, _) = job.ctl.snapshot();
                if files_total > 0 {
                    ui.text(format!("{files_done}/{files_total}")).muted();
                }
                ui.text(format!("{}s", job.started.elapsed().as_secs()))
                    .muted();
                if job.cancellable && ui.button("取消").small().clicked() {
                    job.ctl.cancel();
                }
            }
            if let Some((_, job)) = &self.drag_job
                && job.started.elapsed() >= DRAG_NOTICE_AFTER
            {
                ui.row().gap(6).children(|ui| {
                    ui.spinner();
                    ui.text("正在准备拖出…").muted();
                });
            }
        });
    }

    /// Whether a dialog is open; keys and drops wait until it closes.
    fn modal(&self, ui: &Ui<'_>) -> bool {
        DIALOGS.iter().any(|key| ui.is_dialog_open(key))
    }

    /// The keys that stand in for the buttons. None of them act while a dialog or a menu is
    /// open, or while a text box has the keyboard.
    fn keys(&mut self, ui: &mut Ui<'_>) {
        if !self.modal(ui) && command_key(ui, ',') {
            ui.open_dialog(DIALOG_SETTINGS);
            return;
        }
        if self.menu_open || self.popup_open || self.modal(ui) || self.reloading {
            return;
        }
        let open = command_key(ui, 'o');
        let new = command_key(ui, 'n');
        if self.browser.is_none() {
            if open {
                self.apply(Action::OpenArchive, ui);
            } else if new {
                self.apply(Action::NewArchive, ui);
            }
            return;
        }
        if command_key(ui, 'f') {
            if let Some(response) = self.filter_response {
                ui.focus(&response);
            }
            return;
        }
        let extract = command_key(ui, 'e');
        let filter = self.filter_response;
        if filter.is_some_and(|r| r.focused()) {
            if ui.key_pressed(Key::Escape) {
                self.escape();
                self.refocus_table = true;
            } else if filter.is_some_and(|r| r.submitted()) {
                // Enter leaves the filter for the list.
                self.refocus_table = true;
            } else if open {
                self.apply(Action::OpenArchive, ui);
            } else if new {
                self.apply(Action::NewArchive, ui);
            } else if extract {
                self.apply(Action::ExtractDialog, ui);
            }
            return;
        }
        let back = alt_arrow(ui, Key::Left) || ui.back_pressed();
        let forward = alt_arrow(ui, Key::Right) || ui.forward_pressed();
        let up = alt_arrow(ui, Key::Up) || ui.key_pressed(Key::Backspace);
        // The rest belong to the list, and only when it has the keyboard. It takes Enter and
        // Ctrl+A for itself, so those are taken before it sees them and answered here, on what
        // is selected.
        let list = self.table_focused;
        let all = list && arrived(ui, Shortcut::command('a')) && ui.take_key(Key::SelectAll);
        let enter = list && arrived(ui, Shortcut::new(Key::Enter)) && ui.take_key(Key::Enter);
        let delete = list && ui.key_pressed(Key::Delete);
        let rename = list && ui.key_pressed(Key::F2);
        let escape = list && ui.key_pressed(Key::Escape);
        if open {
            self.apply(Action::OpenArchive, ui);
        } else if new {
            self.apply(Action::NewArchive, ui);
        } else if extract {
            self.apply(Action::ExtractDialog, ui);
        } else if all {
            self.apply(Action::SelectAll, ui);
        } else if delete {
            self.apply(Action::Delete, ui);
        } else if rename {
            self.apply(Action::Rename, ui);
        } else if enter {
            self.apply(Action::OpenEntry, ui);
        } else if back {
            self.go_back();
        } else if forward {
            self.go_forward();
        } else if up {
            self.go_up();
        } else if escape {
            self.escape();
        }
    }

    fn dialogs(&mut self, ui: &mut Ui<'_>) {
        let had = self.modal(ui);
        self.password_dialog(ui);
        self.extract_dialog(ui);
        self.create_dialog(ui);
        self.add_dialog(ui);
        self.rename_dialog(ui);
        self.delete_dialog(ui);
        self.settings_dialog(ui);
        self.error_dialog(ui);
        // Closing a dialog hands the keyboard back to the file list.
        if had && !self.modal(ui) && self.browser.is_some() {
            self.refocus_table = true;
        }
        self.dialog_focus = false;
    }

    fn password_dialog(&mut self, ui: &mut Ui<'_>) {
        let Some(pending) = self.pending_password.clone() else {
            return;
        };
        if !ui.is_dialog_open(DIALOG_PASSWORD) {
            ui.open_dialog(DIALOG_PASSWORD);
            self.dialog_focus = true;
        }
        let first = std::mem::take(&mut self.dialog_focus);
        let mut answer = Answer::None;
        let mut held = None;
        let unlock = matches!(pending, PasswordFor::Unlock);
        ui.dialog(DIALOG_PASSWORD).title("需要密码").children(|ui| {
            ui.text(if unlock {
                "这个归档的内容已加密，请输入密码。"
            } else {
                "这个归档已加密，请输入密码。"
            })
            .muted();
            let field = ui.text_input(&mut self.pwd_input).password().response();
            if first {
                ui.focus(&field);
            }
            held = field.focused().then_some(field);
            if field.submitted() {
                answer = Answer::Ok;
            }
            if let Some(error) = &self.pwd_error {
                ui.alert(error).danger();
            }
            ui.row().gap(8).justify_end().children(|ui| {
                if ui.button("取消").clicked() {
                    answer = Answer::Cancel;
                }
                let label = if unlock { "确定" } else { "打开" };
                if ui.button(label).primary().clicked() {
                    answer = Answer::Ok;
                }
            });
        });
        self.keep(held.as_ref());
        let dismissed = ui.dialog_dismissed(DIALOG_PASSWORD);
        match answer {
            Answer::Ok if self.pwd_input.is_empty() => {
                self.pwd_error = Some("密码不能为空".into());
            }
            Answer::Ok => {
                let password = Some(self.pwd_input.clone());
                self.pwd_input.clear();
                self.pwd_error = None;
                self.pending_password = None;
                ui.close_dialog(DIALOG_PASSWORD);
                match pending {
                    PasswordFor::Open(path) => {
                        let waker = ui.waker();
                        self.start_list(path, password, waker);
                    }
                    PasswordFor::Unlock => {
                        if let Some(b) = &mut self.browser {
                            b.set_password(password);
                        }
                        // The entry shown is tried again, now with the password.
                        self.clear_preview();
                    }
                }
            }
            Answer::Cancel => {
                self.pending_password = None;
                self.pwd_input.clear();
                self.pwd_error = None;
                ui.close_dialog(DIALOG_PASSWORD);
            }
            Answer::None if dismissed => {
                self.pending_password = None;
                self.pwd_input.clear();
                self.pwd_error = None;
            }
            _ => {}
        }
    }

    fn extract_dialog(&mut self, ui: &mut Ui<'_>) {
        // A one-step extraction met an entry that needs a password: ask for it here.
        let ask = std::mem::take(&mut self.ask_password);
        if !ui.is_dialog_open(DIALOG_EXTRACT) {
            let Some(ask) = ask else { return };
            if let ExtractAsk::Quick(subfolder) = ask {
                // A one-step extraction keeps its own destination and rule: nothing that is
                // already there is replaced.
                if let Some(b) = &self.browser {
                    self.extract.dest = b.extract_dest(subfolder).display().to_string();
                }
                self.extract.overwrite = 0;
                self.extract.only_selected = false;
            } else if let Some(b) = &self.browser
                && self.extract.dest.trim().is_empty()
            {
                self.extract.dest = b.extract_dest(false).display().to_string();
            }
            self.extract_error = None;
            self.dialog_focus = true;
            ui.open_dialog(DIALOG_EXTRACT);
        }
        let quick = matches!(ask, Some(ExtractAsk::Quick(_)));
        let first = std::mem::take(&mut self.dialog_focus);
        let selected = self.browser.as_ref().map_or(0, |b| b.selected.len());
        let mut answer = Answer::None;
        let mut held = None;
        ui.dialog(DIALOG_EXTRACT).title("解压").children(|ui| {
            ui.text("解压到").muted();
            ui.row().gap(8).children(|ui| {
                let dest = ui.text_input(&mut self.extract.dest).w_fill().response();
                if first && !quick {
                    ui.focus(&dest);
                }
                held = dest.focused().then_some(dest);
                if dest.submitted() {
                    answer = Answer::Ok;
                }
                if ui.button("浏览…").clicked() {
                    ui.show_file_dialog(
                        EXTRACT_DEST_KEY,
                        FileDialog::open_folder().title("选择解压目录"),
                    );
                }
            });
            ui.text("已有文件").muted();
            ui.select(&mut self.extract.overwrite, &OVERWRITE);
            if selected > 0 {
                ui.checkbox(
                    &mut self.extract.only_selected,
                    format!("仅解压所选（{selected} 项）"),
                );
            }
            ui.text("密码（仅加密归档需要）").muted();
            let secret = ui
                .text_input(&mut self.extract.password)
                .password()
                .response();
            if first && quick {
                ui.focus(&secret);
            }
            held = secret.focused().then_some(secret).or(held);
            if secret.submitted() {
                answer = Answer::Ok;
            }
            if let Some(error) = &self.extract_error {
                ui.alert(error).danger();
            }
            ui.row().gap(8).justify_end().children(|ui| {
                if ui.button("取消").clicked() {
                    answer = Answer::Cancel;
                }
                if ui
                    .button("解压")
                    .primary()
                    .icon(IconName::Download)
                    .clicked()
                {
                    answer = Answer::Ok;
                }
            });
        });
        self.keep(held.as_ref());
        let dismissed = ui.dialog_dismissed(DIALOG_EXTRACT);
        match answer {
            Answer::Ok if self.extract.dest.trim().is_empty() => {
                self.extract_error = Some("请先选择解压目录".into());
            }
            Answer::Ok => {
                self.extract_error = None;
                let password = if self.extract.password.is_empty() {
                    self.browser.as_ref().and_then(|b| b.password.clone())
                } else {
                    Some(self.extract.password.clone())
                };
                self.extract.password.clear();
                ui.close_dialog(DIALOG_EXTRACT);
                let waker = ui.waker();
                self.start_extract(password, waker);
            }
            Answer::Cancel => {
                self.extract.password.clear();
                self.extract_error = None;
                ui.close_dialog(DIALOG_EXTRACT);
            }
            Answer::None if dismissed => {
                self.extract.password.clear();
                self.extract_error = None;
            }
            _ => {}
        }
    }

    fn create_dialog(&mut self, ui: &mut Ui<'_>) {
        if !ui.is_dialog_open(DIALOG_CREATE) {
            return;
        }
        let first = std::mem::take(&mut self.dialog_focus);
        let caps = self.create.format.capabilities();
        let level = usize::from(self.create.level.min(9));
        let suffix = self.create.format.suffix();
        let mut answer = Answer::None;
        let mut held = None;
        ui.dialog(DIALOG_CREATE).title("新建归档").children(|ui| {
            ui.column().w_fill().gap(10).children(|ui| {
                ui.text("归档文件").muted();
                ui.row().w_fill().gap(8).children(|ui| {
                    let dest = ui.text_input(&mut self.create.dest).w_fill().response();
                    if first {
                        ui.focus(&dest);
                    }
                    held = dest.focused().then_some(dest);
                    if dest.submitted() {
                        answer = Answer::Ok;
                    }
                    if ui.button("浏览…").clicked() {
                        ui.show_file_dialog(
                            CREATE_DEST_KEY,
                            FileDialog::save_file()
                                .title("保存归档")
                                .file_name(format!("archive{suffix}")),
                        );
                    }
                });
                ui.text("要压缩的内容").muted();
                ui.row().gap(8).children(|ui| {
                    if ui.button("添加文件…").icon(IconName::FilePlus).clicked() {
                        ui.show_file_dialog(
                            CREATE_FILES_KEY,
                            FileDialog::open_files().title("选择文件"),
                        );
                    }
                    if ui
                        .button("添加文件夹…")
                        .icon(IconName::FolderPlus)
                        .clicked()
                    {
                        ui.show_file_dialog(
                            CREATE_FOLDER_KEY,
                            FileDialog::open_folder().title("选择文件夹"),
                        );
                    }
                    if !self.create.sources.is_empty() && ui.button("清空").ghost().clicked() {
                        self.create.sources.clear();
                    }
                });
                for path in self.create.sources.iter().take(3) {
                    ui.text(path.display().to_string())
                        .muted()
                        .mono()
                        .truncate();
                }
                if self.create.sources.len() > 3 {
                    ui.text(format!("…以及另外 {} 项", self.create.sources.len() - 3))
                        .muted();
                }
                let old_format = self.create.format;
                let methods = match self.create.format {
                    FormatId::Zip => Some(ZIP_METHODS.as_slice()),
                    FormatId::SevenZip => Some(SEVENZ_METHODS.as_slice()),
                    _ => None,
                };
                if let Some(methods) = methods {
                    ui.row().gap(12).w_fill().children(|ui| {
                        ui.column().w_fill().gap(4).children(|ui| {
                            ui.text("格式").muted();
                            if ui.select(&mut self.create.format, &FORMATS).changed()
                                && self.create.format != old_format
                            {
                                self.create.dest =
                                    retarget_dest(&self.create.dest, self.create.format);
                                self.create.method = default_method(self.create.format);
                            }
                        });
                        ui.column().w_fill().gap(4).children(|ui| {
                            ui.text("压缩算法").muted();
                            if matches!(self.create.format, FormatId::Zip | FormatId::SevenZip) {
                                ui.select(&mut self.create.method, methods);
                            }
                        });
                    });
                } else {
                    ui.text("格式").muted();
                    if ui.select(&mut self.create.format, &FORMATS).changed()
                        && self.create.format != old_format
                    {
                        self.create.dest = retarget_dest(&self.create.dest, self.create.format);
                        self.create.method = default_method(self.create.format);
                    }
                }
                if caps.levels {
                    ui.text(format!("压缩级别：{}（{}）", level, LEVELS[level]))
                        .muted();
                    ui.slider(&mut self.create.level, 0..=9);
                }
                if caps.dictionary || caps.solid || caps.threads {
                    ui.row().gap(12).w_fill().items_start().children(|ui| {
                        if caps.dictionary {
                            ui.column().w_fill().gap(4).children(|ui| {
                                ui.text("字典大小").muted();
                                let field = ui
                                    .text_input(&mut self.create.dictionary)
                                    .placeholder("自动")
                                    .w_fill()
                                    .response();
                                held = field.focused().then_some(field).or(held);
                                if field.submitted() {
                                    answer = Answer::Ok;
                                }
                            });
                        }
                        if caps.solid {
                            ui.column().w_fill().gap(4).children(|ui| {
                                ui.text("solid 块大小").muted();
                                let field = ui
                                    .text_input(&mut self.create.solid)
                                    .placeholder("64m 或 off")
                                    .w_fill()
                                    .response();
                                held = field.focused().then_some(field).or(held);
                                if field.submitted() {
                                    answer = Answer::Ok;
                                }
                            });
                        }
                        if caps.threads {
                            ui.column().w_fill().gap(4).children(|ui| {
                                ui.text("编码线程").muted();
                                let field = ui
                                    .text_input(&mut self.create.threads)
                                    .placeholder("自动")
                                    .w_fill()
                                    .response();
                                held = field.focused().then_some(field).or(held);
                                if field.submitted() {
                                    answer = Answer::Ok;
                                }
                            });
                        }
                    });
                }
                if caps.encryption {
                    ui.text("密码（留空则不加密）").muted();
                    let field = ui
                        .text_input(&mut self.create.password)
                        .password()
                        .w_fill()
                        .response();
                    held = field.focused().then_some(field).or(held);
                    if field.submitted() {
                        answer = Answer::Ok;
                    }
                }
                ui.checkbox(&mut self.create.encrypt_names, "加密文件名（仅 7z）")
                    .disabled(!caps.encrypt_names);
                ui.text("分卷大小（留空则不分卷，例如 100m）").muted();
                let field = ui
                    .text_input(&mut self.create.volume)
                    .placeholder("100m")
                    .w_fill()
                    .response();
                held = field.focused().then_some(field).or(held);
                if field.submitted() {
                    answer = Answer::Ok;
                }
                if let Some(error) = &self.create_error {
                    ui.alert(error).danger();
                }
            });
            ui.row().w_fill().gap(8).justify_end().children(|ui| {
                if ui.button("取消").clicked() {
                    answer = Answer::Cancel;
                }
                if ui.button("创建").primary().icon(IconName::Check).clicked() {
                    answer = Answer::Ok;
                }
            });
        });
        self.keep(held.as_ref());
        let dismissed = ui.dialog_dismissed(DIALOG_CREATE);
        match answer {
            Answer::Ok => match self.create_request() {
                Ok(request) => {
                    let secret =
                        (!self.create.password.is_empty()).then(|| self.create.password.clone());
                    self.create = CreateState::default();
                    ui.close_dialog(DIALOG_CREATE);
                    let waker = ui.waker();
                    self.start_create(request, secret, waker);
                }
                Err(error) => self.create_error = Some(error),
            },
            Answer::Cancel => {
                self.create = CreateState::default();
                ui.close_dialog(DIALOG_CREATE);
            }
            Answer::None if dismissed => self.create = CreateState::default(),
            _ => {}
        }
    }

    fn add_dialog(&mut self, ui: &mut Ui<'_>) {
        if !ui.is_dialog_open(DIALOG_ADD) {
            return;
        }
        let first = std::mem::take(&mut self.dialog_focus);
        let mut answer = Answer::None;
        let mut held = None;
        ui.dialog(DIALOG_ADD).title("添加到归档").children(|ui| {
            ui.text("选择要添加的文件或文件夹。").muted();
            ui.row().gap(8).children(|ui| {
                if ui.button("添加文件…").icon(IconName::FilePlus).clicked() {
                    ui.show_file_dialog(ADD_FILES_KEY, FileDialog::open_files().title("选择文件"));
                }
                if ui
                    .button("添加文件夹…")
                    .icon(IconName::FolderPlus)
                    .clicked()
                {
                    ui.show_file_dialog(
                        ADD_FOLDER_KEY,
                        FileDialog::open_folder().title("选择文件夹"),
                    );
                }
                if !self.add.sources.is_empty() && ui.button("清空").ghost().clicked() {
                    self.add.sources.clear();
                }
            });
            for path in self.add.sources.iter().take(5) {
                ui.text(path.display().to_string())
                    .muted()
                    .mono()
                    .truncate();
            }
            if self.add.sources.len() > 5 {
                ui.text(format!("…以及另外 {} 项", self.add.sources.len() - 5))
                    .muted();
            }
            if let Some(error) = &self.add_error {
                ui.alert(error).danger();
            }
            ui.row().gap(8).justify_end().children(|ui| {
                if ui.button("取消").clicked() {
                    answer = Answer::Cancel;
                }
                let confirm = ui.button("添加").primary().icon(IconName::Check).response();
                if first {
                    // Enter confirms once the dialog is open.
                    ui.focus(&confirm);
                }
                held = confirm.focused().then_some(confirm);
                if confirm.clicked() {
                    answer = Answer::Ok;
                }
            });
        });
        self.keep(held.as_ref());
        let dismissed = ui.dialog_dismissed(DIALOG_ADD);
        match answer {
            Answer::Ok => match self.add_changes() {
                Ok(changes) => {
                    self.add_error = None;
                    ui.close_dialog(DIALOG_ADD);
                    let waker = ui.waker();
                    self.start_update(changes, waker);
                }
                Err(error) => self.add_error = Some(error),
            },
            Answer::Cancel => {
                self.add_error = None;
                ui.close_dialog(DIALOG_ADD);
            }
            Answer::None if dismissed => self.add_error = None,
            _ => {}
        }
    }

    fn rename_dialog(&mut self, ui: &mut Ui<'_>) {
        let Some(from) = self.rename_from.clone() else {
            return;
        };
        if !ui.is_dialog_open(DIALOG_RENAME) {
            ui.open_dialog(DIALOG_RENAME);
            self.dialog_focus = true;
        }
        let first = std::mem::take(&mut self.dialog_focus);
        let mut answer = Answer::None;
        let mut held = None;
        ui.dialog(DIALOG_RENAME).title("重命名").children(|ui| {
            let field = ui.text_input(&mut self.rename_input).response();
            if first {
                // As in a file manager: the name without its extension is selected.
                let stem = self
                    .rename_input
                    .rfind('.')
                    .filter(|&at| at > 0)
                    .unwrap_or(self.rename_input.len());
                ui.focus(&field);
                ui.select_text(&field, 0..stem);
            }
            held = field.focused().then_some(field);
            if field.submitted() {
                answer = Answer::Ok;
            }
            if let Some(error) = &self.rename_error {
                ui.alert(error).danger();
            }
            ui.row().gap(8).justify_end().children(|ui| {
                if ui.button("取消").clicked() {
                    answer = Answer::Cancel;
                }
                if ui.button("重命名").primary().clicked() {
                    answer = Answer::Ok;
                }
            });
        });
        self.keep(held.as_ref());
        let dismissed = ui.dialog_dismissed(DIALOG_RENAME);
        match answer {
            Answer::Ok => match self.rename_changes(&from, &self.rename_input) {
                Ok(changes) => {
                    self.rename_from = None;
                    self.rename_error = None;
                    ui.close_dialog(DIALOG_RENAME);
                    let waker = ui.waker();
                    self.start_update(changes, waker);
                }
                Err(error) => self.rename_error = Some(error),
            },
            Answer::Cancel => {
                self.rename_from = None;
                self.rename_error = None;
                ui.close_dialog(DIALOG_RENAME);
            }
            Answer::None if dismissed => {
                self.rename_from = None;
                self.rename_error = None;
            }
            _ => {}
        }
    }

    fn delete_dialog(&mut self, ui: &mut Ui<'_>) {
        let Some((paths, description)) = self.delete_request.clone() else {
            return;
        };
        if !ui.is_dialog_open(DIALOG_DELETE) {
            ui.open_dialog(DIALOG_DELETE);
        }
        // The default button is "取消": deleting takes a deliberate choice.
        let confirmed = ui
            .alert_dialog(DIALOG_DELETE, "删除所选条目？")
            .description(description)
            .confirm("删除")
            .danger()
            .confirmed();
        if confirmed {
            self.delete_request = None;
            let changes = paths.into_iter().map(Change::Remove).collect();
            let waker = ui.waker();
            self.start_update(changes, waker);
        } else if ui.dialog_dismissed(DIALOG_DELETE) {
            self.delete_request = None;
        }
    }

    fn settings_dialog(&mut self, ui: &mut Ui<'_>) {
        if !ui.is_dialog_open(DIALOG_SETTINGS) {
            return;
        }
        let auto_was = self.settings.auto_update;
        let mut changed = false;
        let mut check = false;
        let mut install = false;
        let mut close = false;
        ui.dialog(DIALOG_SETTINGS).title("设置").children(|ui| {
            ui.text("外观").font_semibold();
            let appearance_changed = {
                let choice = &mut self.settings.appearance;
                ui.segmented(choice)
                    .w_fill()
                    .aria_label("外观")
                    .children(|group| {
                        group.item(ThemeChoice::System, "跟随系统");
                        group.item(ThemeChoice::Light, "浅色");
                        group.item(ThemeChoice::Dark, "深色");
                    })
            };
            if appearance_changed {
                ui.set_appearance(self.settings.appearance.appearance());
                changed = true;
            }
            ui.separator();
            ui.text("界面").font_semibold();
            if ui
                .switch(&mut self.settings.show_tree, "显示文件夹树")
                .changed()
            {
                changed = true;
            }
            if ui
                .switch(&mut self.settings.show_pane, "显示详细信息")
                .changed()
            {
                changed = true;
            }
            ui.separator();
            ui.text("更新").font_semibold();
            ui.text(format!("当前版本：{}", env!("CARGO_PKG_VERSION")))
                .muted()
                .text_sm();
            if ui
                .switch(&mut self.settings.auto_update, "自动更新")
                .changed()
            {
                changed = true;
            }
            ui.text("启动时自动检查更新，发现新版本后下载、校验并安装，完成后自动重启。")
                .muted()
                .text_sm();
            ui.text("GitHub 代理").muted().text_sm();
            if ui
                .text_input(&mut self.settings.github_proxy)
                .placeholder("https://gh-proxy.org/")
                .w_fill()
                .changed()
            {
                changed = true;
            }
            ui.text("GitHub 直连失败时自动改用该代理地址；留空则只直连。")
                .muted()
                .text_sm();
            let busy = matches!(
                self.update,
                UpdateState::Checking | UpdateState::Installing(_)
            );
            match &self.update {
                UpdateState::Idle => {
                    ui.text("尚未检查更新").muted().text_sm();
                }
                UpdateState::Checking => {
                    ui.row().gap(8).children(|ui| {
                        ui.spinner();
                        ui.text("正在检查更新…").muted();
                    });
                }
                UpdateState::UpToDate => {
                    ui.text(format!("已是最新版本（{}）", env!("CARGO_PKG_VERSION")))
                        .muted();
                }
                UpdateState::Available(loaded) => {
                    let manifest = &loaded.manifest;
                    ui.text(format!("发现新版本 {}", manifest.version))
                        .font_semibold();
                    if !manifest.notes.is_empty() {
                        ui.text(&manifest.notes).muted().text_sm();
                    }
                }
                UpdateState::Installing(loaded) => {
                    ui.row().gap(8).children(|ui| {
                        ui.spinner();
                        ui.text(format!("正在下载并安装 {}…", loaded.manifest.version))
                            .muted();
                    });
                }
                UpdateState::Failed(error) => {
                    ui.alert(error).danger();
                }
            }
            ui.row().gap(8).children(|ui| {
                let can_check = !busy && !self.update_source.is_empty();
                if ui
                    .button("检查更新")
                    .icon(IconName::Refresh)
                    .disabled(!can_check)
                    .clicked()
                {
                    check = true;
                }
                if matches!(self.update, UpdateState::Available(_))
                    && ui
                        .button("立即更新")
                        .primary()
                        .icon(IconName::Download)
                        .clicked()
                {
                    install = true;
                }
            });
            if self.update_source.is_empty() {
                ui.text("当前平台不支持自动更新。").muted().text_sm();
            }
            if let Some(error) = &self.settings_error {
                ui.alert(error).danger();
            }
            ui.row().w_fill().gap(8).justify_end().children(|ui| {
                if ui.button("完成").primary().clicked() {
                    close = true;
                }
            });
        });
        if close || ui.dialog_dismissed(DIALOG_SETTINGS) {
            ui.close_dialog(DIALOG_SETTINGS);
        }
        if changed {
            self.save_settings();
            if !auto_was
                && self.settings.auto_update
                && self.update_job.is_none()
                && !self.update_source.is_empty()
                && matches!(self.update, UpdateState::Idle | UpdateState::Failed(_))
            {
                self.start_update_check(ui, true);
            }
        }
        if check {
            self.start_update_check(ui, false);
        }
        if install && let UpdateState::Available(loaded) = &self.update {
            let loaded = loaded.clone();
            self.start_update_install(ui, loaded);
        }
    }

    fn error_dialog(&mut self, ui: &mut Ui<'_>) {
        let Some(text) = self.error.clone() else {
            return;
        };
        if !ui.is_dialog_open(DIALOG_ERROR) {
            ui.open_dialog(DIALOG_ERROR);
        }
        let confirmed = ui
            .alert_dialog(DIALOG_ERROR, "操作失败")
            .description(text)
            .confirm("确定")
            .confirmed();
        // Escape and "取消" close it too; what it said is not kept to show again.
        if confirmed || ui.dialog_dismissed(DIALOG_ERROR) {
            self.error = None;
        }
    }

    /// The paths a file dialog returned, if the system could show it.
    fn chosen(&mut self, ui: &Ui<'_>, key: &str) -> Option<Vec<PathBuf>> {
        match ui.file_dialog_outcome(key) {
            Some(FileDialogOutcome::Chosen(paths)) => Some(paths.to_vec()),
            Some(FileDialogOutcome::Unavailable) => {
                self.error = Some("系统无法显示文件对话框".into());
                None
            }
            _ => None,
        }
    }

    fn poll_dialogs(&mut self, ui: &Ui<'_>, waker: &Waker) {
        if let Some(path) = self
            .chosen(ui, OPEN_KEY)
            .and_then(|paths| paths.first().cloned())
        {
            self.start_list(path, None, waker.clone());
        }
        if let Some(path) = self
            .chosen(ui, EXTRACT_DEST_KEY)
            .and_then(|paths| paths.first().cloned())
        {
            self.extract.dest = path.display().to_string();
        }
        if let Some(path) = self
            .chosen(ui, CREATE_DEST_KEY)
            .and_then(|paths| paths.first().cloned())
        {
            self.create.dest = path.display().to_string();
            if let Some(format) =
                airpack_core::detect::by_suffix(&path).filter(|format| format.can_create())
            {
                self.create.format = format;
                self.create.method = default_method(format);
            }
        }
        for key in [
            ADD_FILES_KEY,
            ADD_FOLDER_KEY,
            CREATE_FILES_KEY,
            CREATE_FOLDER_KEY,
        ] {
            if let Some(paths) = self.chosen(ui, key)
                && let Some(add) = sources_target(key)
            {
                if add {
                    self.add.sources.extend(paths);
                } else {
                    self.create.sources.extend(paths);
                }
            }
        }
    }
}
/// Draws one cell of the file list inside a container that fills the row's height and takes
/// the pointer. A cell that is pressed records the press, so the entries it would drag can be
/// extracted; once they are ready, the cell starts the drag out. Clicks and right-clicks are
/// recorded too, for `table_ui` to apply the selection rules the table itself would have.
fn drag_cell<R>(
    ui: &mut Ui<'_>,
    look: &CellLook<'_>,
    events: &mut CellEvents,
    content: impl FnOnce(&mut Ui<'_>) -> R,
) -> Response {
    let theme = ui.theme();
    // The table's row no longer sees the pointer over a cell, so the row's hover is drawn on
    // its cells, with the same fade.
    let hover = ui.animate(
        ("row hover", look.row),
        if look.hovered { 1.0 } else { 0.0 },
    );
    // Stretch the hover background into the gaps around the cell, reaching the row's edge on
    // the outer columns, so a hovered row is one continuous band. The padding restores the
    // content box to the cell's own width.
    let left = if look.first {
        TABLE_COLUMN_GAP
    } else {
        TABLE_COLUMN_GAP / 2.0
    };
    let right = if look.last {
        TABLE_COLUMN_GAP
    } else {
        TABLE_COLUMN_GAP / 2.0
    };
    let mut cell = ui
        .row()
        .w_fill()
        .h(ROW_HEIGHT)
        .ml(-left)
        .mr(-right)
        .pl(left)
        .pr(right);
    if look.align_end {
        cell = cell.justify_end();
    }
    if !look.selected && hover > 0.0 {
        cell = cell.bg(theme.muted.alpha(hover));
    }
    let (_, response) = cell.children_with_response(content);
    if response.hovered() {
        events.hovered = Some(look.row);
        ui.tooltip(&response, look.path);
    }
    if response.pressed() {
        events.held = true;
    }
    let pressed_now = ui.input().pressed && response.pressed();
    if pressed_now {
        events.pressed = Some(look.row);
    }
    if response.clicked() {
        events.clicked = Some((look.row, response.double_clicked()));
    }
    if response.secondary_clicked() {
        events.secondary = Some((look.row, response));
    }
    events.responses.push((look.row, response));
    if let Some(paths) = look.ready {
        let offered = paths.clone();
        let _ = ui.drag_out(&response, || {
            events.drag = Some(offered.clone());
            DragOut::files(offered.iter().cloned())
        });
    } else if pressed_now {
        // The press must reach the framework's drag handling now, so that moving the pointer
        // far enough later starts the drag out once the entries are ready.
        let _ = ui.drag_out(&response, DragOut::default);
    }
    response
}

/// Declares the folders under `dir` in the tree, deepest first.
fn tree_items<'t, 'a>(
    tree: &mut TreeUi<'t, 'a, String>,
    browser: &Browser,
    dir: &str,
    depth: usize,
    held: &mut Option<Response>,
) {
    if depth > MAX_TREE_DEPTH {
        return;
    }
    for name in browser.subdirs(dir) {
        let path = if dir.is_empty() {
            name.clone()
        } else {
            format!("{dir}/{name}")
        };
        let item = tree.item(path.clone(), name).icon(IconName::Folder);
        let response = if browser.subdirs(&path).is_empty() {
            item.show()
        } else {
            item.children(|tree| tree_items(tree, browser, &path, depth + 1, held))
        };
        if response.focused() {
            *held = Some(response);
        }
    }
}

/// What a button of the title bar shows: one of the framework's icons or the window's own. The
/// button takes no keyboard focus, as the buttons of the system's title bar do not.
#[cfg(windows)]
enum TitleButton<'a> {
    /// One of the framework's icons.
    Named(IconName),
    /// The window's icon.
    Icon(&'a Bitmap),
}

#[cfg(windows)]
impl Widget for TitleButton<'_> {
    fn show(self, ui: &mut Ui<'_>) -> Response {
        let theme = ui.theme();
        let height = theme.control_height;
        let width = match self {
            TitleButton::Named(_) => TITLE_BUTTON_WIDTH,
            TitleButton::Icon(_) => height,
        };
        let (_, response) = ui
            .row()
            .size(width, height)
            .center()
            .hover(|style| style.bg(theme.muted))
            .active(|style| style.bg(theme.border))
            .children_with_response(|ui| match self {
                TitleButton::Named(name) => {
                    ui.icon(name).size(16);
                }
                TitleButton::Icon(bitmap) => {
                    ui.image(bitmap).size(16.0, 16.0);
                }
            });
        response
    }
}

/// The items of the file list's context menu, and the action one of them asks for.
fn list_menu(ui: &mut Ui<'_>, info: &MenuInfo, on_row: bool) -> Option<Action> {
    let one = info.count == 1;
    if on_row && one {
        let open = if info.one_file {
            "用系统程序打开"
        } else {
            "打开"
        };
        if ui
            .menu_item(open)
            .icon(IconName::ExternalLink)
            .shortcut(Shortcut::new(Key::Enter))
            .clicked()
        {
            return Some(Action::OpenEntry);
        }
        ui.menu_separator();
    }
    if info.count > 0 && info.ready {
        if ui
            .menu_item(format!("解压所选 {} 项…", info.count))
            .icon(IconName::Download)
            .clicked()
        {
            return Some(Action::ExtractSelected);
        }
        ui.menu_separator();
    }
    if info.can_update {
        if ui.menu_item("添加文件…").icon(IconName::Upload).clicked() {
            return Some(Action::Add);
        }
        if one
            && ui
                .menu_item("重命名")
                .icon(IconName::Edit)
                .shortcut(Shortcut::new(Key::F2))
                .clicked()
        {
            return Some(Action::Rename);
        }
        if info.count > 0
            && ui
                .menu_item("删除")
                .icon(IconName::Trash)
                .shortcut(Shortcut::new(Key::Delete))
                .danger()
                .clicked()
        {
            return Some(Action::Delete);
        }
        ui.menu_separator();
    }
    if info.count > 0 && ui.menu_item("复制名称").icon(IconName::Copy).clicked() {
        return Some(Action::CopyNames);
    }
    if ui
        .menu_item("全选")
        .shortcut(Shortcut::command('a'))
        .clicked()
    {
        return Some(Action::SelectAll);
    }
    None
}

/// One line of the details pane: a label and what it says.
fn field(ui: &mut Ui<'_>, label: &str, value: impl std::fmt::Display) {
    ui.row().gap(8).w_fill().items_start().children(|ui| {
        ui.text(label).muted().w(64);
        ui.text(value).w_fill();
    });
}

/// The modification time of a row, or a dash when the archive has none.
fn modified_text(row: &Child) -> String {
    match row.modified {
        Some(time) => time_text(time, row.zone_known, true),
        None => "—".to_string(),
    }
}

/// How much of the original size a file takes in the archive, or a dash when unknown.
fn ratio_text(size: u64, packed: u64) -> String {
    if size == 0 || packed == 0 {
        return "—".to_string();
    }
    let percent = (packed as f64 / size as f64 * 100.0).round();
    if percent > 100.0 {
        format!("{percent:.0}%（比原文件大）")
    } else {
        format!("{percent:.0}%")
    }
}

/// The size a previewed picture is drawn at: as large as fits the pane's width and the height
/// allowed for pictures, and never larger than the picture itself.
fn fit_picture(width: u32, height: u32, room: f32) -> (f32, f32) {
    let (w, h) = (width.max(1) as f32, height.max(1) as f32);
    let scale = (room / w).min(PREVIEW_HEIGHT / h).min(1.0);
    (w * scale, h * scale)
}

impl App for AirPack {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        self.now = ui.elapsed();
        #[cfg(windows)]
        self.window_icons(ui);
        if !self.started {
            self.started = true;
            // The framework's own text (Cancel, Clear, the titles of file dialogs) follows the
            // application's language.
            ui.set_locale(Locale::zh_cn());
            ui.set_appearance(self.settings.appearance.appearance());
        }
        if std::mem::take(&mut self.open_compress_on_start) {
            self.dialog_focus = true;
            ui.open_dialog(DIALOG_CREATE);
        }
        if self.auto_update_check {
            self.auto_update_check = false;
            if self.settings.auto_update {
                self.start_update_check(ui, true);
            }
        }
        let waker = ui.waker();
        if !self.sfx_checked {
            self.sfx_checked = true;
            self.start_sfx(waker.clone());
        }
        self.poll_job(waker.clone());
        self.poll_update(ui);
        self.poll_preview();
        self.poll_open();
        if let Some(end) = ui.input().drag_ended {
            self.finish_drag_out(end);
        }
        self.poll_drag();
        if !ui.input().down && !self.drag_in_flight {
            // The press that asked for entries to be extracted is over without a drag.
            self.cancel_drag_job();
        }
        self.poll_dialogs(ui, &waker);

        if self.job.is_none() && !self.modal(ui) {
            if self.screen_is_empty()
                && let Some(path) = self.start.take()
            {
                self.start_list(path, None, waker.clone());
            }
            if let Some(path) = ui.dropped_files().first().cloned() {
                self.open_dropped(path, waker.clone());
            }
        }
        #[cfg(windows)]
        self.keyboard_back(ui);
        self.keys(ui);

        let title = self.title();
        ui.set_title(&title);
        #[cfg(windows)]
        let bar_height = ui.theme().control_height;
        ui.column().w_fill().h_fill().children(|ui| {
            // The title bar is drawn over this space.
            #[cfg(windows)]
            ui.row().h(bar_height).children(|_| {});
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
        #[cfg(windows)]
        self.title_bar(ui, &title);

        if !ui.input().down && !self.drag_in_flight {
            self.settle_drag();
        }
        if self.job.is_some()
            || self.preview_aux.is_some()
            || self.opening.is_some()
            || self.drag_job.is_some()
        {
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

    /// The names of the rows shown, in order, for tests.
    pub fn row_names(&self) -> Vec<&str> {
        self.rows.iter().map(|row| row.name.as_str()).collect()
    }

    /// How many entries are selected, for tests.
    pub fn selected_count(&self) -> usize {
        self.browser.as_ref().map_or(0, |b| b.selected.len())
    }

    /// The paths of the selected entries, for tests.
    pub fn selected(&self) -> Vec<&str> {
        self.browser
            .as_ref()
            .map(|b| b.selected.iter().map(String::as_str).collect())
            .unwrap_or_default()
    }

    /// The text currently shown in the preview panel, for tests.
    pub fn preview_text(&self) -> Option<&str> {
        match &self.preview {
            PreviewState::Text { shown, .. } => Some(shown.as_str()),
            _ => None,
        }
    }

    /// Whether a background job is running, for tests.
    pub fn is_busy(&self) -> bool {
        self.job.is_some()
            || self.preview_aux.is_some()
            || self.opening.is_some()
            || self.drag_job.is_some()
    }

    /// The paths the last drag out handed the system, for tests.
    pub fn last_drag(&self) -> Option<&[PathBuf]> {
        self.last_drag.as_deref()
    }

    /// Whether entries are ready to be dragged out, for tests.
    pub fn drag_ready(&self) -> bool {
        self.drag_ready.is_some()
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
        self.navigate(path, true);
    }

    fn screen_is_empty(&self) -> bool {
        matches!(self.screen, Screen::Empty) && self.browser.is_none()
    }
}

/// The options the application opens its window with.
pub fn window_options() -> Options {
    Options::new("AirPack")
        .size(1100, 720)
        .min_size(920, 520)
        .themes(theme::light(), theme::dark())
        .appearance(Appearance::System)
        // Windows draws a title bar of the app's own over the window instead of the system's;
        // the other platforms keep the system's.
        .decorations(!cfg!(windows))
}

/// The current release's file-menu CLSID, matching `airpack_shell::menu_guid(Scope::File)`.
#[cfg(windows)]
fn shell_menu_guid() -> String {
    let mut parts = env!("CARGO_PKG_VERSION").split('.');
    let mut next = || {
        parts
            .next()
            .and_then(|part| part.parse::<u128>().ok())
            .unwrap_or(0)
            & 0xffff
    };
    let bits = (next() << 32) | (next() << 16) | next();
    format!("{{23273a81-8ecf-4365-9ff1-{bits:012x}}}")
}

/// After an update that could not register the new shell classes itself (older releases did not
/// run `airpack integrate` during self-update), the versioned classes are missing while the
/// pre-versioned ones remain; run the sibling CLI to register the current release. The CLI's
/// `integrate` picks up a staged `airpack_shell.dll.new` when the fixed DLL was locked by Explorer.
#[cfg(windows)]
fn repair_shell_integration() {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::System::Registry::{
        HKEY_CURRENT_USER, KEY_READ, RegCloseKey, RegOpenKeyExW,
    };

    fn exists(key: &str) -> bool {
        let wide = |text: &str| {
            std::ffi::OsStr::new(text)
                .encode_wide()
                .chain(std::iter::once(0))
                .collect::<Vec<u16>>()
        };
        let sub = wide(key);
        let mut handle = std::ptr::null_mut();
        let status =
            unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, sub.as_ptr(), 0, KEY_READ, &mut handle) };
        if status == 0 {
            unsafe { RegCloseKey(handle) };
            true
        } else {
            false
        }
    }

    let Some(cli) = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join("airpack.exe")))
        .filter(|cli| cli.exists())
    else {
        return;
    };
    // While the CLI itself is staged, the fixed `airpack.exe` is still the previous release.
    if cli.with_file_name("airpack.exe.new").exists() {
        return;
    }
    let current = format!("Software\\Classes\\CLSID\\{}", shell_menu_guid());
    let old = "Software\\Classes\\CLSID\\{23273a81-8ecf-4365-9ff1-879d62a8ceb0}";
    if !exists(&current) && exists(old) {
        use std::os::windows::process::CommandExt;
        let _ = std::process::Command::new(cli)
            .arg("integrate")
            .creation_flags(0x0800_0000)
            .spawn();
    }
}

/// Runs the application, opening `start` if the command line gave one.
pub fn run(start: Option<PathBuf>) -> Result<(), cpui::Error> {
    #[cfg(windows)]
    repair_shell_integration();
    cpui::run(window_options(), AirPack::open(start))
}

/// Runs the application from its command line arguments: either `--compress <paths...>` to open
/// the compression panel, or an archive path to open.
pub fn run_with_args(args: Vec<PathBuf>) -> Result<(), cpui::Error> {
    #[cfg(windows)]
    repair_shell_integration();
    let mut args = args.into_iter();
    let first = args.next();
    let app = if first.as_deref() == Some(Path::new("--compress")) {
        AirPack::open_compress(args.collect())
    } else {
        AirPack::open(first)
    };
    cpui::run(window_options(), app)
}

/// Whether Command (Control outside macOS) and `key` were pressed, and nothing has taken it.
fn command_key(ui: &Ui<'_>, key: char) -> bool {
    ui.shortcut_pressed(Shortcut::command(key))
}

/// Whether a key combination arrived. `Ui::key_pressed` and `Ui::shortcut_pressed` answer no
/// for keys the focused widget claims whether or not they are pressed, as the file list does
/// while it has the keyboard, so the keys it would take for itself are read here instead.
fn arrived(ui: &Ui<'_>, shortcut: Shortcut) -> bool {
    ui.input().shortcuts.contains(&shortcut)
}

/// Whether Alt and an arrow were pressed. The list and the tree take a plain arrow for
/// themselves when they have the keyboard, so it is taken before they see it.
fn alt_arrow(ui: &mut Ui<'_>, key: Key) -> bool {
    let pressed = arrived(ui, Shortcut::new(key).alt());
    if pressed {
        ui.take_key(key);
    }
    pressed
}

/// Whether `key` is what dragging the selection `selected` of the archive at `archive` carries.
fn drag_key_matches(key: &DragKey, archive: &Path, selected: &BTreeSet<String>) -> bool {
    key.0 == archive && key.1.len() == selected.len() && key.1.iter().eq(selected.iter())
}

/// Starts extracting the top-level entries `tops` of `browser` so that they can be dragged out,
/// unless they are already prepared or being extracted.
fn prepare_drag_entries(
    drag_ready: &mut Option<PreparedDrag>,
    drag_job: &mut Option<(DragKey, jobs::Job)>,
    browser: &Browser,
    tops: &BTreeSet<String>,
    waker: Waker,
) {
    let key: DragKey = (browser.path.clone(), tops.iter().cloned().collect());
    if drag_ready.as_ref().is_some_and(|r| r.key == key)
        || drag_job.as_ref().is_some_and(|(k, _)| *k == key)
    {
        return;
    }
    if let Some((_, job)) = drag_job.take() {
        job.ctl.cancel();
    }
    *drag_ready = None;
    let selection = Selection::Paths(browser.expand_paths(tops));
    let totals = browser.paths_totals(tops);
    let entries: Vec<String> = tops.iter().cloned().collect();
    let job = jobs::spawn_drag(
        browser.path.clone(),
        selection,
        entries,
        browser.password.clone(),
        (totals.bytes, totals.files),
        waker,
    );
    *drag_job = Some((key, job));
}

/// What to tell the user about an error from the engine.
fn message(e: &Error) -> String {
    match e {
        Error::UnsupportedFormat => "不支持的归档格式".into(),
        Error::PasswordRequired => "这个归档需要密码".into(),
        Error::WrongPasswordOrCorrupt => "密码错误，或归档已损坏".into(),
        Error::Cancelled => "已取消".into(),
        Error::DuplicateNames => "归档里有重名条目，无法安全更新".into(),
        Error::UnsafePath(_) => "归档里有不安全的条目路径，已拒绝".into(),
        other => other.to_string(),
    }
}

/// What to tell the user about a failed update check or installation.
fn update_error(error: &Error) -> String {
    match error {
        Error::VerificationFailed(message) => format!("更新校验失败：{message}"),
        Error::NotSupported(message) => format!("无法获取更新：{message}"),
        Error::Corrupt(message) => format!("更新清单格式错误：{message}"),
        Error::Io { path, source } => format!("无法访问 {}：{source}", path.display()),
        other => format!("更新失败：{other}"),
    }
}

/// What an extraction did, in a sentence.
fn extract_summary(r: &ExtractReport) -> String {
    let mut text = format!("已解压 {} 个文件，{}", r.files, size_text(r.bytes));
    if r.skipped > 0 {
        text.push_str(&format!("；跳过 {} 个已有文件", r.skipped));
    }
    if r.renamed > 0 {
        text.push_str(&format!("；重命名 {} 个", r.renamed));
    }
    if !r.unsafe_entries.is_empty() {
        text.push_str(&format!("；拒绝 {} 个不安全的条目", r.unsafe_entries.len()));
    }
    text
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_previewed_picture_fits_the_pane_and_is_not_enlarged() {
        // Smaller than the pane: drawn as it is.
        assert_eq!(fit_picture(100, 50, 300.0), (100.0, 50.0));
        // Wider than the pane: scaled to the pane's width, keeping its shape.
        assert_eq!(fit_picture(1200, 600, 300.0), (300.0, 150.0));
        // Narrow but tall: limited by the height allowed for pictures.
        let (w, h) = fit_picture(100, 4000, 300.0);
        assert!((w - 8.0).abs() < 0.01 && (h - PREVIEW_HEIGHT).abs() < 0.01);
        // A picture with no size is taken for a pixel, so that nothing divides by zero.
        assert_eq!(fit_picture(0, 0, 300.0), (1.0, 1.0));
    }

    #[test]
    fn a_compression_ratio_reads_as_a_share_of_the_original() {
        assert_eq!(ratio_text(1000, 250), "25%");
        assert_eq!(ratio_text(1000, 1000), "100%");
        assert_eq!(ratio_text(1000, 1200), "120%（比原文件大）");
        // A folder, a file that is not compressed, and a file with no content have none.
        assert_eq!(ratio_text(0, 0), "—");
        assert_eq!(ratio_text(1000, 0), "—");
        assert_eq!(ratio_text(0, 10), "—");
    }

    #[test]
    fn an_extraction_summary_says_what_was_skipped_or_refused() {
        let done = ExtractReport {
            files: 3,
            dirs: 1,
            skipped: 0,
            renamed: 0,
            bytes: 2048,
            unsafe_entries: vec![],
        };
        assert_eq!(extract_summary(&done), "已解压 3 个文件，2.0 KiB");
        let mixed = ExtractReport {
            skipped: 2,
            renamed: 1,
            unsafe_entries: vec!["../x".into()],
            ..done
        };
        assert_eq!(
            extract_summary(&mixed),
            "已解压 3 个文件，2.0 KiB；跳过 2 个已有文件；重命名 1 个；拒绝 1 个不安全的条目"
        );
    }

    #[test]
    fn each_file_dialog_fills_its_own_list() {
        assert_eq!(sources_target(ADD_FILES_KEY), Some(true));
        assert_eq!(sources_target(ADD_FOLDER_KEY), Some(true));
        assert_eq!(sources_target(CREATE_FILES_KEY), Some(false));
        assert_eq!(sources_target(CREATE_FOLDER_KEY), Some(false));
        assert_eq!(sources_target(OPEN_KEY), None);
    }

    #[test]
    fn the_window_is_opened_with_a_light_and_a_dark_theme() {
        let options = window_options();
        assert!(!options.themes.0.is_dark());
        assert!(options.themes.1.is_dark());
    }

    #[test]
    fn changing_archive_format_retargets_the_destination() {
        assert_eq!(
            retarget_dest("/tmp/report.7z", FormatId::TarGz),
            "/tmp/report.tar.gz"
        );
        assert_eq!(
            retarget_dest("/tmp/report.tar.gz", FormatId::Zip),
            "/tmp/report.zip"
        );
        assert_eq!(
            retarget_dest("/tmp/no-suffix", FormatId::Zip),
            "/tmp/no-suffix.zip"
        );
        assert_eq!(retarget_dest("", FormatId::Zip), "");
    }

    #[test]
    fn the_create_dialog_accepts_split_volumes_and_methods() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("a.txt");
        std::fs::write(&file, b"hello").unwrap();
        let mut app = AirPack::new(None);
        app.create = CreateState::for_sources(vec![file]);
        assert_eq!(
            app.create.dest,
            tmp.path().join("a.7z").display().to_string()
        );
        app.create.method = Method::Lzma;
        app.create.volume = "10k".into();
        let request = app.create_request().unwrap();
        assert_eq!(request.options.method, Method::Lzma);
        assert_eq!(request.volume, Some(10 * 1024));
        app.create.volume = "bad".into();
        assert!(app.create_request().is_err());
    }

    #[test]
    fn the_window_is_opened_with_the_system_title_bar_only_off_windows() {
        assert_eq!(window_options().decorations, !cfg!(windows));
    }
}
