//! The browser state: which archive is open, which directory inside it, where the user has
//! been, and the selection.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use airpack_core::{ArchiveInfo, Entry, EntryKind, FormatId};
use cpui::{IconName, Sort, SortDirection};

use crate::text::kind_of;

/// The file list's columns, by index.
pub const NAME: usize = 0;
/// Uncompressed size.
pub const SIZE: usize = 1;
/// Compressed size.
pub const PACKED: usize = 2;
/// Kind of entry.
pub const KIND: usize = 3;
/// Last modification time.
pub const MODIFIED: usize = 4;

/// One row of the current directory.
pub struct Child {
    /// The name within the directory.
    pub name: String,
    /// The full path inside the archive.
    pub path: String,
    /// Whether it is a directory.
    pub is_dir: bool,
    /// Size in bytes.
    pub size: u64,
    /// Compressed size.
    pub packed: u64,
    /// Display method.
    pub method: String,
    /// Whether the entry is encrypted.
    pub encrypted: bool,
    /// The icon for its type.
    pub icon: IconName,
    /// What it is, for the type column.
    pub kind: String,
    /// Last modification time, when the archive reports one.
    pub modified: Option<SystemTime>,
    /// Whether `modified` is an absolute instant rather than a wall clock without a time zone.
    pub zone_known: bool,
    /// CRC-32, when the format reports it.
    pub crc: Option<u32>,
    /// Position in the archive, which keeps files in archive order.
    order: usize,
}

/// Counts and sizes of a set of entries.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Totals {
    /// Number of files.
    pub files: u64,
    /// Number of folders.
    pub folders: u64,
    /// Uncompressed size in bytes.
    pub bytes: u64,
    /// Compressed size in bytes.
    pub packed: u64,
}

impl Totals {
    /// Adds one row.
    pub fn add(&mut self, row: &Child) {
        if row.is_dir {
            self.folders += 1;
        } else {
            self.files += 1;
            self.bytes = self.bytes.saturating_add(row.size);
            self.packed = self.packed.saturating_add(row.packed);
        }
    }

    /// Adds one entry of the archive.
    fn add_entry(&mut self, entry: &Entry) {
        if entry.kind == EntryKind::Directory {
            self.folders += 1;
        } else {
            self.files += 1;
            self.bytes = self.bytes.saturating_add(entry.size);
            self.packed = self.packed.saturating_add(entry.packed);
        }
    }
}

/// The totals of `rows`.
pub fn totals_of(rows: &[Child]) -> Totals {
    rows.iter().fold(Totals::default(), |mut totals, row| {
        totals.add(row);
        totals
    })
}

/// The time of a row as the list shows it, as seconds the list can order by: in the
/// machine's zone where the archive has one, as stored where it does not.
fn shown_key(row: &Child) -> Option<i64> {
    let secs = row.modified.and_then(airpack_core::time::unix_seconds)?;
    Some(match row.zone_known {
        true => airpack_core::time::Civil::local(secs).to_unix(),
        false => secs,
    })
}

/// Orders two names as a file manager does: letters alike whatever their case.
fn fold_cmp(a: &str, b: &str) -> Ordering {
    a.chars()
        .flat_map(char::to_lowercase)
        .cmp(b.chars().flat_map(char::to_lowercase))
}

/// An open archive.
pub struct Browser {
    /// The archive file.
    pub path: PathBuf,
    /// Its format.
    pub format: FormatId,
    /// All entries, in archive order.
    pub entries: Vec<Entry>,
    /// The current directory inside the archive, "" at the root.
    pub dir: String,
    /// The filter text.
    pub filter: String,
    /// The sort order.
    pub sort: Option<Sort>,
    /// Selected entries, by path.
    pub selected: BTreeSet<String>,
    /// The password used to open it, if any.
    pub password: Option<String>,
    /// The folders each folder holds, by name.
    dirs: BTreeMap<String, Vec<String>>,
    /// Every folder, by its path inside the archive.
    all_dirs: BTreeSet<String>,
    /// The folders visited, and which of them is current.
    history: Vec<String>,
    index: usize,
    can_update: bool,
    /// Whether any entry is encrypted.
    encrypted: bool,
    /// What the whole archive comes to.
    totals: Totals,
}

impl Browser {
    /// Opens a listed archive at its root.
    pub fn new(path: PathBuf, info: ArchiveInfo, password: Option<String>) -> Self {
        let mut links: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
        for e in &info.entries {
            let clean = e.path.trim_end_matches('/');
            if clean.is_empty() {
                continue;
            }
            if e.kind == EntryKind::Directory {
                let (parent, name) = clean.rsplit_once('/').unwrap_or(("", clean));
                links.entry(parent).or_default().insert(name);
            }
            // The folders above an entry exist whether or not the archive lists them.
            let mut at = clean.rsplit_once('/').map_or("", |(parent, _)| parent);
            while !at.is_empty() {
                let (up, name) = at.rsplit_once('/').unwrap_or(("", at));
                links.entry(up).or_default().insert(name);
                at = up;
            }
        }
        let dirs: BTreeMap<String, Vec<String>> = links
            .into_iter()
            .map(|(parent, names)| {
                let mut names: Vec<String> = names.into_iter().map(str::to_string).collect();
                names.sort_by(|a, b| fold_cmp(a, b));
                (parent.to_string(), names)
            })
            .collect();
        let all_dirs = dirs
            .iter()
            .flat_map(|(parent, names)| {
                names.iter().map(move |name| {
                    if parent.is_empty() {
                        name.clone()
                    } else {
                        format!("{parent}/{name}")
                    }
                })
            })
            .collect();
        let totals = info
            .entries
            .iter()
            .fold(Totals::default(), |mut totals, e| {
                totals.add_entry(e);
                totals
            });
        // The engine updates these formats only, and neither a self-extracting archive nor one
        // with duplicate names.
        let updatable = matches!(
            info.format,
            FormatId::Zip
                | FormatId::SevenZip
                | FormatId::Tar
                | FormatId::TarGz
                | FormatId::TarBz2
                | FormatId::TarXz
                | FormatId::TarZstd
        );
        let self_extracting = airpack_core::sfx::read_payload(&path).is_ok_and(|p| p.is_some());
        // A file and a folder of one name are one path: no selection could tell them apart,
        // and nothing could be removed or renamed without touching both.
        let mut files: BTreeSet<&str> = BTreeSet::new();
        let mut folders: BTreeSet<&str> = BTreeSet::new();
        for e in &info.entries {
            let clean = e.path.trim_end_matches('/');
            if clean.is_empty() {
                continue;
            }
            if e.kind == EntryKind::Directory {
                folders.insert(clean);
            } else {
                files.insert(clean);
            }
        }
        let ambiguous = !files.is_empty() && files.iter().any(|name| folders.contains(name));
        // Encrypted entries are listed without a password; reading or changing one needs it.
        let encrypted = info.entries.iter().any(|e| e.encrypted);
        Self {
            path,
            format: info.format,
            entries: info.entries,
            dir: String::new(),
            filter: String::new(),
            sort: Some(Sort::ascending(NAME)),
            selected: BTreeSet::new(),
            password,
            dirs,
            all_dirs,
            history: vec![String::new()],
            index: 0,
            can_update: updatable && !info.duplicate_names && !self_extracting && !ambiguous,
            encrypted,
            totals,
        }
    }

    /// The rows of the current directory, filtered and sorted.
    pub fn children(&self) -> Vec<Child> {
        let prefix = if self.dir.is_empty() {
            String::new()
        } else {
            format!("{}/", self.dir)
        };
        // The names that are folders here: anything with something under it, and anything
        // the archive lists as a folder.
        let mut folder_names: BTreeSet<&str> = BTreeSet::new();
        for e in &self.entries {
            let Some(rest) = e.path.strip_prefix(prefix.as_str()) else {
                continue;
            };
            let rest = rest.trim_end_matches('/');
            if rest.is_empty() {
                continue;
            }
            if let Some((name, _)) = rest.split_once('/') {
                folder_names.insert(name);
            } else if e.kind == EntryKind::Directory {
                folder_names.insert(rest);
            }
        }
        let mut folders: BTreeMap<&str, (Option<SystemTime>, bool)> = BTreeMap::new();
        let mut files: Vec<Child> = Vec::new();
        for (order, e) in self.entries.iter().enumerate() {
            let Some(rest) = e.path.strip_prefix(prefix.as_str()) else {
                continue;
            };
            let rest = rest.trim_end_matches('/');
            if rest.is_empty() {
                continue;
            }
            if let Some((name, _)) = rest.split_once('/') {
                folders.entry(name).or_default();
            } else if e.kind == EntryKind::Directory {
                folders.insert(rest, (e.mtime, e.mtime_zone_known));
            } else if folder_names.contains(rest) {
                // A file with the same name as a folder. The folder row stands for the name:
                // two rows of one path could not be selected apart.
                continue;
            } else {
                let (icon, kind) = kind_of(rest);
                files.push(Child {
                    name: rest.to_string(),
                    path: format!("{prefix}{rest}"),
                    is_dir: false,
                    size: e.size,
                    packed: e.packed,
                    method: e.method.clone().unwrap_or_default(),
                    encrypted: e.encrypted,
                    icon,
                    kind,
                    modified: e.mtime,
                    zone_known: e.mtime_zone_known,
                    crc: e.crc,
                    order,
                });
            }
        }

        let needle = self.filter.to_lowercase();
        let matches = |name: &str| needle.is_empty() || name.to_lowercase().contains(&needle);
        let mut rows: Vec<Child> = folders
            .into_iter()
            .filter(|(name, _)| matches(name))
            .map(|(name, (modified, zone_known))| Child {
                name: name.to_string(),
                path: format!("{prefix}{name}"),
                is_dir: true,
                size: 0,
                packed: 0,
                method: String::new(),
                encrypted: false,
                icon: IconName::Folder,
                kind: "文件夹".into(),
                modified,
                zone_known,
                crc: None,
                order: 0,
            })
            .collect();
        // Folders keep to their names above the files, whatever the sort.
        rows.sort_by(|a, b| fold_cmp(&a.name, &b.name));

        files.retain(|f| matches(&f.name));
        let (column, descending) = match self.sort {
            Some(s) => (s.column, s.direction == SortDirection::Descending),
            None => (usize::MAX, false),
        };
        if column == MODIFIED {
            // The time each row shows, worked out once per row.
            let keys: Vec<Option<i64>> = files.iter().map(shown_key).collect();
            let mut order: Vec<usize> = (0..files.len()).collect();
            order.sort_by(|&i, &j| {
                let by = keys[i]
                    .cmp(&keys[j])
                    .then_with(|| fold_cmp(&files[i].name, &files[j].name))
                    .then_with(|| files[i].order.cmp(&files[j].order));
                let by = if descending { by.reverse() } else { by };
                // Rows without a time come last, whichever way the column is sorted.
                keys[i].is_none().cmp(&keys[j].is_none()).then(by)
            });
            let mut slots: Vec<Option<Child>> = files.into_iter().map(Some).collect();
            files = order
                .into_iter()
                .map(|i| slots[i].take().expect("each row is placed once"))
                .collect();
        } else {
            files.sort_by(|a, b| {
                let order = match column {
                    NAME => fold_cmp(&a.name, &b.name),
                    SIZE => a.size.cmp(&b.size),
                    PACKED => a.packed.cmp(&b.packed),
                    KIND => fold_cmp(&a.kind, &b.kind),
                    _ => a.order.cmp(&b.order),
                }
                .then_with(|| fold_cmp(&a.name, &b.name))
                .then_with(|| a.order.cmp(&b.order));
                if descending { order.reverse() } else { order }
            });
        }
        rows.extend(files);
        rows
    }

    /// Goes to a folder of the archive. Returns whether the place changed.
    pub fn go(&mut self, dir: &str) -> bool {
        let dir = dir.trim_end_matches('/');
        if dir == self.dir || !self.has_dir(dir) {
            return false;
        }
        // A new place forgets the way forward, as in a browser.
        self.history.truncate(self.index + 1);
        self.history.push(dir.to_string());
        self.index = self.history.len() - 1;
        self.arrive();
        true
    }

    /// Goes up one folder. Returns whether the place changed.
    pub fn up(&mut self) -> bool {
        let parent = match self.dir.rsplit_once('/') {
            Some((parent, _)) => parent.to_string(),
            None => String::new(),
        };
        self.go(&parent)
    }

    /// Goes back to the previous place. Returns whether the place changed.
    pub fn back(&mut self) -> bool {
        if self.index == 0 {
            return false;
        }
        self.index -= 1;
        self.arrive();
        true
    }

    /// Goes forward to the place left by going back. Returns whether the place changed.
    pub fn forward(&mut self) -> bool {
        if self.index + 1 >= self.history.len() {
            return false;
        }
        self.index += 1;
        self.arrive();
        true
    }

    /// Whether there is a place to go back to.
    pub fn can_back(&self) -> bool {
        self.index > 0
    }

    /// Whether there is a place to go forward to.
    pub fn can_forward(&self) -> bool {
        self.index + 1 < self.history.len()
    }

    /// A new place shows everything again: nothing stays selected or filtered.
    fn arrive(&mut self) {
        self.dir = self.history[self.index].clone();
        self.selected.clear();
        self.filter.clear();
    }

    /// Whether `dir` is a folder of the archive; the root always is.
    pub fn has_dir(&self, dir: &str) -> bool {
        dir.is_empty() || self.all_dirs.contains(dir)
    }

    /// The names of the folders directly inside `dir`.
    pub fn subdirs(&self, dir: &str) -> &[String] {
        self.dirs.get(dir).map_or(&[], Vec::as_slice)
    }

    /// The folders above `dir`, nearest first.
    pub fn ancestors(&self, dir: &str) -> Vec<String> {
        let mut out = Vec::new();
        let mut at = dir;
        while let Some((parent, _)) = at.rsplit_once('/') {
            out.push(parent.to_string());
            at = parent;
        }
        out
    }

    /// Whether entries can be added, removed or renamed in this archive: its format allows
    /// it, and no entry is encrypted without the password to read it.
    pub fn can_update(&self) -> bool {
        self.can_update && !(self.encrypted && self.password.is_none())
    }

    /// Whether any entry is encrypted.
    pub fn is_encrypted(&self) -> bool {
        self.encrypted
    }

    /// Whether a password is needed before the entries can be read.
    pub fn needs_password(&self) -> bool {
        self.encrypted && self.password.is_none()
    }

    /// Sets the password used to read the entries.
    pub fn set_password(&mut self, password: Option<String>) {
        self.password = password;
    }

    /// The archive's file name.
    pub fn name(&self) -> String {
        self.path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "archive".into())
    }

    /// Where a one-step extraction goes: next to the archive, or into a folder named after it.
    pub fn extract_dest(&self, subfolder: bool) -> PathBuf {
        let parent = self
            .path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        if subfolder {
            parent.join(self.folder_name())
        } else {
            parent.to_path_buf()
        }
    }

    /// The name of the folder a one-step extraction into a named folder makes: the archive's
    /// name without its last extension, and never a name that would be the archive itself or
    /// lead out of the folder it is in.
    pub fn folder_name(&self) -> String {
        let name = self
            .path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "archive".into());
        let stem = self
            .path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        // "..zip" has the stem ".." and "...zip" the stem "...", which are not folder names
        // a system can be trusted with; a stem that ends in a dot or a space is no better.
        let usable = !stem.is_empty()
            && stem != "."
            && stem != ".."
            && !stem.ends_with('.')
            && !stem.ends_with(' ');
        let base = if usable { stem } else { name.clone() };
        if base == name {
            format!("{base} (解压)")
        } else {
            base
        }
    }

    /// The breadcrumb as (label, directory) pairs, starting at the archive.
    pub fn breadcrumbs(&self) -> Vec<(String, String)> {
        let mut out = vec![(self.name(), String::new())];
        if self.dir.is_empty() {
            return out;
        }
        let mut acc = String::new();
        for part in self.dir.split('/') {
            if !acc.is_empty() {
                acc.push('/');
            }
            acc.push_str(part);
            out.push((part.to_string(), acc.clone()));
        }
        out
    }

    /// Drops selected paths that `rows` does not show, so that nothing acts on what is hidden.
    pub fn retain_visible(&mut self, rows: &[Child]) {
        let shown: BTreeSet<&str> = rows.iter().map(|r| r.path.as_str()).collect();
        self.selected.retain(|path| shown.contains(path.as_str()));
    }

    /// Every entry the selection covers: a selected folder stands for itself and everything
    /// under it, which is what the engine needs to act on it.
    pub fn expand_selection(&self) -> BTreeSet<String> {
        self.expand_paths(&self.selected)
    }

    /// Every entry `paths` cover, counting a folder with everything under it.
    pub fn expand_paths(&self, paths: &BTreeSet<String>) -> BTreeSet<String> {
        self.entries
            .iter()
            .map(|e| e.path.trim_end_matches('/'))
            .filter(|path| covered_by(paths, path))
            .map(str::to_string)
            .collect()
    }

    /// What the selection comes to once folders are counted with what they hold.
    pub fn selection_totals(&self) -> Totals {
        self.paths_totals(&self.selected)
    }

    /// What `paths` cover once folders are counted with what they hold.
    pub fn paths_totals(&self, paths: &BTreeSet<String>) -> Totals {
        self.entries
            .iter()
            .filter(|e| covered_by(paths, e.path.trim_end_matches('/')))
            .fold(Totals::default(), |mut totals, e| {
                totals.add_entry(e);
                totals
            })
    }

    /// What the whole archive comes to.
    pub fn totals(&self) -> Totals {
        self.totals
    }

    /// Returns to `dir` after the archive was rewritten, when it still exists.
    pub fn restore_place(&mut self, dir: &str) {
        if self.dir == dir || !self.has_dir(dir) {
            return;
        }
        self.history = vec![String::new(), dir.to_string()];
        self.index = 1;
        self.dir = dir.to_string();
        self.selected.clear();
        self.filter.clear();
    }
}

/// Whether the entry at `path` is one of `paths` or lies inside a folder of them.
fn covered_by(paths: &BTreeSet<String>, path: &str) -> bool {
    let mut at = path;
    loop {
        if paths.contains(at) {
            return true;
        }
        match at.rsplit_once('/') {
            Some((parent, _)) => at = parent,
            None => return false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(path: &str, kind: EntryKind, size: u64, packed: u64) -> Entry {
        Entry {
            path: path.into(),
            kind,
            size,
            packed,
            crc: None,
            encrypted: false,
            method: None,
            mtime: None,
            mtime_zone_known: false,
        }
    }

    fn browser(format: FormatId, duplicate_names: bool) -> Browser {
        let entries = vec![
            entry("docs", EntryKind::Directory, 0, 0),
            entry("docs/zeta.txt", EntryKind::File, 300, 40),
            entry("docs/sub", EntryKind::Directory, 0, 0),
            entry("docs/sub/b.txt", EntryKind::File, 20, 8),
            entry("docs/Alpha.md", EntryKind::File, 100, 30),
            entry("docs/beta.bin", EntryKind::File, 200, 5),
            entry("readme.txt", EntryKind::File, 3, 3),
        ];
        Browser::new(
            PathBuf::from("/tmp/test.7z"),
            ArchiveInfo {
                format,
                entries,
                duplicate_names,
            },
            None,
        )
    }

    fn names(b: &Browser) -> Vec<String> {
        b.children().into_iter().map(|r| r.name).collect()
    }

    #[test]
    fn folders_stay_above_files_and_every_column_sorts() {
        let mut b = browser(FormatId::SevenZip, false);
        assert_eq!(names(&b), ["docs", "readme.txt"]);
        b.go("docs");
        // The folder comes first, then the files by name, letters alike whatever their case.
        assert_eq!(names(&b), ["sub", "Alpha.md", "beta.bin", "zeta.txt"]);
        b.sort = Some(Sort::descending(NAME));
        assert_eq!(names(&b), ["sub", "zeta.txt", "beta.bin", "Alpha.md"]);
        // Sizes and packed sizes order differently here, and the folder keeps its place.
        b.sort = Some(Sort::ascending(SIZE));
        assert_eq!(names(&b), ["sub", "Alpha.md", "beta.bin", "zeta.txt"]);
        b.sort = Some(Sort::descending(SIZE));
        assert_eq!(names(&b), ["sub", "zeta.txt", "beta.bin", "Alpha.md"]);
        b.sort = Some(Sort::ascending(PACKED));
        assert_eq!(names(&b), ["sub", "beta.bin", "Alpha.md", "zeta.txt"]);
        b.sort = Some(Sort::descending(PACKED));
        assert_eq!(names(&b), ["sub", "zeta.txt", "Alpha.md", "beta.bin"]);
        b.sort = Some(Sort::ascending(KIND));
        assert_eq!(names(&b), ["sub", "beta.bin", "Alpha.md", "zeta.txt"]);
        // Without a sort the files keep the archive's order.
        b.sort = None;
        assert_eq!(names(&b), ["sub", "zeta.txt", "Alpha.md", "beta.bin"]);
        // Equal keys fall back to the name.
        let mut same = browser(FormatId::SevenZip, false);
        same.go("docs");
        same.entries[1].size = 100;
        same.entries[4].size = 100;
        same.sort = Some(Sort::ascending(SIZE));
        assert_eq!(names(&same), ["sub", "Alpha.md", "zeta.txt", "beta.bin"]);
    }

    #[test]
    fn a_path_selection_covers_folders_and_what_they_hold() {
        let b = browser(FormatId::SevenZip, false);
        let tops = BTreeSet::from(["docs/sub".to_string()]);
        assert_eq!(
            b.expand_paths(&tops),
            BTreeSet::from(["docs/sub".to_string(), "docs/sub/b.txt".to_string()])
        );
        let totals = b.paths_totals(&tops);
        assert_eq!((totals.files, totals.folders, totals.bytes), (1, 1, 20));
    }

    #[test]
    fn a_new_place_forgets_the_selection_and_the_filter() {
        let mut b = browser(FormatId::SevenZip, false);
        b.go("docs");
        b.selected.insert("docs/a.txt".into());
        b.filter = "a".into();
        assert!(b.go("docs/sub"));
        assert_eq!(b.dir, "docs/sub");
        assert!(b.selected.is_empty());
        assert!(b.filter.is_empty());
        // Going where one already is changes nothing.
        assert!(!b.go("docs/sub"));
        assert!(!b.go("docs/missing"));
    }

    #[test]
    fn history_goes_back_and_forward_and_a_new_place_cuts_the_way_forward() {
        let mut b = browser(FormatId::SevenZip, false);
        assert!(!b.can_back() && !b.can_forward());
        b.go("docs");
        b.go("docs/sub");
        assert!(b.back());
        assert_eq!(b.dir, "docs");
        assert!(b.back());
        assert_eq!(b.dir, "");
        assert!(!b.back());
        assert!(b.forward());
        assert!(b.forward());
        assert_eq!(b.dir, "docs/sub");
        assert!(!b.forward());
        b.back();
        b.go("docs/sub");
        assert!(!b.can_forward());
        assert!(b.up());
        assert_eq!(b.dir, "docs");
        assert!(b.up());
        assert_eq!(b.dir, "");
        assert!(!b.up());
    }

    #[test]
    fn nothing_hidden_by_the_filter_stays_selected() {
        let mut b = browser(FormatId::SevenZip, false);
        b.go("docs");
        b.selected.insert("docs/zeta.txt".into());
        b.selected.insert("docs/sub/b.txt".into());
        b.filter = "a".into();
        let rows = b.children();
        assert_eq!(
            rows.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(),
            ["Alpha.md", "beta.bin", "zeta.txt"]
        );
        b.retain_visible(&rows);
        assert_eq!(
            b.selected.iter().map(String::as_str).collect::<Vec<_>>(),
            ["docs/zeta.txt"]
        );
        // The folder is not shown either, so it goes as well.
        b.selected.insert("docs/sub".into());
        b.retain_visible(&rows);
        assert_eq!(
            b.selected.iter().map(String::as_str).collect::<Vec<_>>(),
            ["docs/zeta.txt"]
        );
    }

    #[test]
    fn a_selected_folder_stands_for_what_it_holds() {
        let mut b = browser(FormatId::SevenZip, false);
        b.selected.insert("docs".into());
        assert_eq!(
            b.expand_selection()
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            [
                "docs",
                "docs/Alpha.md",
                "docs/beta.bin",
                "docs/sub",
                "docs/sub/b.txt",
                "docs/zeta.txt"
            ]
        );
        let totals = Totals {
            files: 4,
            folders: 2,
            bytes: 620,
            packed: 83,
        };
        assert_eq!(b.selection_totals(), totals);
        // A name that merely starts alike is not a folder above or below anything.
        b.selected.clear();
        b.selected.insert("docs-2".into());
        assert!(b.expand_selection().is_empty());
        assert_eq!(b.selection_totals(), Totals::default());
        b.selected.clear();
        b.selected.insert("docs/sub".into());
        assert_eq!(
            b.expand_selection()
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            ["docs/sub", "docs/sub/b.txt"]
        );
    }

    #[test]
    fn only_formats_the_engine_can_rewrite_are_updatable() {
        assert!(browser(FormatId::SevenZip, false).can_update());
        assert!(browser(FormatId::Zip, false).can_update());
        assert!(browser(FormatId::TarGz, false).can_update());
        assert!(!browser(FormatId::Rar, false).can_update());
        assert!(!browser(FormatId::Iso, false).can_update());
        assert!(!browser(FormatId::Cab, false).can_update());
        assert!(!browser(FormatId::SevenZip, true).can_update());
    }

    #[test]
    fn one_step_extraction_goes_next_to_the_archive() {
        let mut b = browser(FormatId::SevenZip, false);
        b.path = PathBuf::from("x/photos.tar.gz");
        assert_eq!(b.extract_dest(false), PathBuf::from("x"));
        assert_eq!(b.extract_dest(true), PathBuf::from("x/photos.tar"));
        assert_eq!(b.folder_name(), "photos.tar");
        // A bare file name has no folder to go next to.
        b.path = PathBuf::from("photos.7z");
        assert_eq!(b.extract_dest(false), PathBuf::from("."));
        assert_eq!(b.extract_dest(true), PathBuf::from("./photos"));
        assert_eq!(b.folder_name(), "photos");
    }

    #[test]
    fn returning_to_a_folder_after_a_rewrite_keeps_the_place() {
        let mut b = browser(FormatId::SevenZip, false);
        b.go("docs");
        b.go("docs/sub");
        b.restore_place("docs");
        assert_eq!(b.dir, "docs");
        assert!(b.back());
        assert_eq!(b.dir, "");
        // A folder the rewritten archive no longer has leaves the user at the root.
        b.restore_place("docs/missing");
        assert_eq!(b.dir, "");
    }

    #[test]
    fn a_file_and_a_folder_of_one_name_are_listed_once_and_not_changed() {
        let entries = vec![
            entry("docs", EntryKind::Directory, 0, 0),
            entry("docs/sub", EntryKind::Directory, 0, 0),
            entry("docs/sub/b.txt", EntryKind::File, 20, 8),
            entry("docs/sub", EntryKind::File, 5, 5),
        ];
        let mut b = Browser::new(
            PathBuf::from("/tmp/test.7z"),
            ArchiveInfo {
                format: FormatId::SevenZip,
                entries,
                duplicate_names: false,
            },
            None,
        );
        b.go("docs");
        // One row for the name, and the archive is left alone.
        assert_eq!(names(&b), ["sub"]);
        assert!(!b.can_update());
    }

    #[test]
    fn an_encrypted_archive_without_a_password_is_read_only() {
        let mut e = entry("secret.txt", EntryKind::File, 10, 10);
        e.encrypted = true;
        let info = ArchiveInfo {
            format: FormatId::Zip,
            entries: vec![e],
            duplicate_names: false,
        };
        let mut b = Browser::new(PathBuf::from("/tmp/a.zip"), info, None);
        assert!(b.is_encrypted());
        assert!(b.needs_password());
        assert!(!b.can_update());
        b.set_password(Some("p".into()));
        assert!(!b.needs_password());
        assert!(b.can_update());
    }

    #[test]
    fn one_step_extraction_never_targets_the_archive_itself() {
        let mut b = browser(FormatId::SevenZip, false);
        // Without an extension the folder would be the archive's own name.
        b.path = PathBuf::from("x/photos");
        assert_eq!(b.folder_name(), "photos (解压)");
        assert_eq!(b.extract_dest(true), PathBuf::from("x/photos (解压)"));
        // A stem of "." or ".." would lead out of the folder the archive is in.
        for name in ["..zip", "...zip", ".zip", "x..zip"] {
            b.path = PathBuf::from("x").join(name);
            assert_eq!(b.folder_name(), format!("{name} (解压)"));
            assert_eq!(
                b.extract_dest(true),
                PathBuf::from("x").join(format!("{name} (解压)"))
            );
        }
        // An ordinary name loses its last extension, as before.
        b.path = PathBuf::from("x/photos.tar.gz");
        assert_eq!(b.folder_name(), "photos.tar");
        b.path = PathBuf::from("x/photos.7z");
        assert_eq!(b.folder_name(), "photos");
    }

    #[test]
    fn the_modified_column_orders_rows_as_they_read() {
        let at = |secs: u64| SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(secs);
        let mut entries = Vec::new();
        for (name, time, zone) in [
            ("c.txt", Some(at(1_700_000_000)), true),
            ("a.txt", Some(at(1_700_000_000)), false),
            ("d.txt", None, false),
            ("b.txt", Some(at(1_600_000_000)), false),
        ] {
            let mut e = entry(name, EntryKind::File, 1, 1);
            e.mtime = time;
            e.mtime_zone_known = zone;
            entries.push(e);
        }
        let mut b = Browser::new(
            PathBuf::from("/tmp/test.7z"),
            ArchiveInfo {
                format: FormatId::SevenZip,
                entries,
                duplicate_names: false,
            },
            None,
        );
        let shown = |rows: &[Child]| -> Vec<String> {
            rows.iter()
                .filter_map(|r| {
                    r.modified
                        .map(|time| crate::text::time_text(time, r.zone_known, false))
                })
                .collect()
        };
        b.sort = Some(Sort::ascending(MODIFIED));
        let rows = b.children();
        // The row without a time comes last; the others are in the order their cells read.
        assert_eq!(rows.last().map(|r| r.name.as_str()), Some("d.txt"));
        let cells = shown(&rows);
        let mut sorted = cells.clone();
        sorted.sort();
        assert_eq!(cells, sorted);
        // Descending keeps the row without a time last.
        b.sort = Some(Sort::descending(MODIFIED));
        let rows = b.children();
        assert_eq!(rows.last().map(|r| r.name.as_str()), Some("d.txt"));
        let cells = shown(&rows);
        let mut sorted = cells.clone();
        sorted.sort_by(|a, b| b.cmp(a));
        assert_eq!(cells, sorted);
    }
}
