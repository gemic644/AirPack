//! The browser state: which archive is open, which directory inside it, and the selection.

use std::collections::BTreeSet;
use std::path::PathBuf;

use airpack_core::{ArchiveInfo, Entry, EntryKind, FormatId};
use cpui::{Sort, SortDirection};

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
}

/// An open archive.
pub struct Browser {
    /// The archive file.
    pub path: PathBuf,
    /// Its format.
    pub format: FormatId,
    /// All entries, in archive order.
    pub entries: Vec<Entry>,
    /// Whether the archive had duplicate names (updates refused).
    pub duplicate_names: bool,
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
}

impl Browser {
    /// Opens a listed archive at its root.
    pub fn new(path: PathBuf, info: ArchiveInfo, password: Option<String>) -> Self {
        Self {
            path,
            format: info.format,
            entries: info.entries,
            duplicate_names: info.duplicate_names,
            dir: String::new(),
            filter: String::new(),
            sort: Some(Sort::ascending(0)),
            selected: BTreeSet::new(),
            password,
        }
    }

    /// The rows of the current directory, filtered and sorted.
    pub fn children(&self) -> Vec<Child> {
        let prefix = if self.dir.is_empty() {
            String::new()
        } else {
            format!("{}/", self.dir)
        };
        let mut dirs: BTreeSet<String> = BTreeSet::new();
        let mut files: Vec<Child> = Vec::new();
        for e in self.entries.iter() {
            let Some(rest) = e.path.strip_prefix(prefix.as_str()) else {
                continue;
            };
            if rest.is_empty() {
                continue;
            }
            let (name, is_dir) = match rest.split_once('/') {
                Some((name, _)) => (name, true),
                None => (rest, e.kind == EntryKind::Directory),
            };
            if is_dir {
                dirs.insert(name.to_string());
                continue;
            }
            let full = format!("{prefix}{name}");
            let method = e.method.clone().unwrap_or_default();
            files.push(Child {
                name: name.to_string(),
                path: full,
                is_dir: false,
                size: e.size,
                packed: e.packed,
                method,
                encrypted: e.encrypted,
            });
        }
        let needle = self.filter.to_lowercase();
        let matches = |name: &str| needle.is_empty() || name.to_lowercase().contains(&needle);
        let mut rows: Vec<Child> = dirs
            .into_iter()
            .filter(|d| matches(d))
            .map(|d| Child {
                path: format!("{prefix}{d}"),
                name: d,
                is_dir: true,
                size: 0,
                packed: 0,
                method: String::new(),
                encrypted: false,
            })
            .collect();
        rows.extend(files.into_iter().filter(|f| matches(&f.name)));

        let (column, descending) = match self.sort {
            Some(s) => (s.column, s.direction == SortDirection::Descending),
            None => (0, false),
        };
        let sort_key = |c: &Child| match column {
            1 => c.size,
            2 => c.packed,
            _ => 0,
        };
        rows.sort_by(|a, b| {
            // Directories keep their place above files, whatever the sort.
            b.is_dir.cmp(&a.is_dir).then_with(|| match column {
                1 | 2 => sort_key(a).cmp(&sort_key(b)),
                _ => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
            })
        });
        if descending && column != 0 {
            rows.sort_by(|a, b| {
                b.is_dir
                    .cmp(&a.is_dir)
                    .then_with(|| sort_key(b).cmp(&sort_key(a)))
            });
        }
        rows
    }

    /// Goes up one directory.
    pub fn up(&mut self) {
        if let Some((parent, _)) = self.dir.rsplit_once('/') {
            self.dir = parent.to_string();
        } else {
            self.dir.clear();
        }
        self.filter.clear();
    }

    /// Enters a directory.
    pub fn enter(&mut self, path: &str) {
        self.dir = path.to_string();
        self.filter.clear();
    }

    /// The breadcrumb as (label, directory) pairs, starting at the archive.
    pub fn breadcrumbs(&self) -> Vec<(String, String)> {
        let root = self
            .path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "archive".into());
        let mut out = vec![(root, String::new())];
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

    /// The selection as the engine's selection type.
    pub fn selection(&self) -> airpack_core::format::Selection {
        if self.selected.is_empty() {
            airpack_core::format::Selection::All
        } else {
            airpack_core::format::Selection::Paths(self.selected.clone())
        }
    }
}

/// Formats a byte count for display.
pub fn size_text(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}
