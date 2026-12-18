//! The preferences kept between runs of the app.

use std::path::{Path, PathBuf};

use cpui::Appearance;
use serde::{Deserialize, Serialize};

/// The appearance the user chose.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemeChoice {
    /// Follow the system's light or dark setting.
    #[default]
    System,
    /// Always light.
    Light,
    /// Always dark.
    Dark,
}

impl ThemeChoice {
    /// The appearance setting of the framework.
    pub fn appearance(self) -> Appearance {
        match self {
            Self::System => Appearance::System,
            Self::Light => Appearance::Light,
            Self::Dark => Appearance::Dark,
        }
    }
}

/// The GitHub proxy used when GitHub cannot be reached directly.
pub const DEFAULT_GITHUB_PROXY: &str = "https://gh-proxy.org/";

/// The user's preferences.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Whether the folder tree is shown.
    pub show_tree: bool,
    /// Whether the details pane is shown.
    pub show_pane: bool,
    /// Light, dark or the system's appearance.
    pub appearance: ThemeChoice,
    /// Whether updates are checked and installed on start.
    pub auto_update: bool,
    /// The GitHub proxy prefix or `{url}` template used when direct fetching fails.
    pub github_proxy: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            show_tree: true,
            show_pane: true,
            appearance: ThemeChoice::System,
            auto_update: true,
            github_proxy: DEFAULT_GITHUB_PROXY.to_string(),
        }
    }
}

impl Settings {
    /// Loads the settings from `path`, or the defaults when the file is missing or unreadable.
    pub fn load(path: &Path) -> Self {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    /// Writes the settings to `path`, replacing it in one step.
    pub fn save(&self, path: &Path) -> Result<(), String> {
        let parent = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        let data = serde_json::to_vec_pretty(self).map_err(|e| e.to_string())?;
        let temp = airpack_core::atomic::temp_sibling(path).map_err(|e| e.to_string())?;
        if let Err(e) = std::fs::write(&temp, data) {
            airpack_core::atomic::cleanup(&temp);
            return Err(format!("{}: {e}", temp.display()));
        }
        if let Err(e) = airpack_core::atomic::replace(&temp, path) {
            airpack_core::atomic::cleanup(&temp);
            return Err(format!("{}: {e}", path.display()));
        }
        Ok(())
    }

    /// Where the settings live: `%APPDATA%\AirPack\settings.json` on Windows and
    /// `$XDG_CONFIG_HOME/airpack/settings.json` (or `~/.config/airpack/settings.json`) elsewhere.
    /// `AIRPACK_CONFIG_DIR` overrides the folder.
    pub fn default_path() -> Option<PathBuf> {
        if let Some(dir) = std::env::var_os("AIRPACK_CONFIG_DIR") {
            return Some(PathBuf::from(dir).join("settings.json"));
        }
        #[cfg(windows)]
        {
            std::env::var_os("APPDATA")
                .map(PathBuf::from)
                .map(|dir| dir.join("AirPack").join("settings.json"))
        }
        #[cfg(not(windows))]
        {
            std::env::var_os("XDG_CONFIG_HOME")
                .map(PathBuf::from)
                .or_else(|| {
                    std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config"))
                })
                .map(|dir| dir.join("airpack").join("settings.json"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_round_trip_and_fall_back_to_defaults() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("nested/settings.json");
        let settings = Settings {
            show_tree: false,
            show_pane: false,
            appearance: ThemeChoice::Dark,
            auto_update: false,
            github_proxy: "https://proxy.example/{url}".into(),
        };
        settings.save(&path).unwrap();
        assert_eq!(Settings::load(&path), settings);
        std::fs::write(
            &path,
            r#"{"show_tree":true,"show_pane":true,"appearance":"system","auto_update":true}"#,
        )
        .unwrap();
        assert_eq!(Settings::load(&path), Settings::default());
        assert_eq!(Settings::load(&path).github_proxy, DEFAULT_GITHUB_PROXY);
        std::fs::write(&path, "not json").unwrap();
        assert_eq!(Settings::load(&path), Settings::default());
        assert_eq!(
            Settings::load(&tmp.path().join("missing.json")),
            Settings::default()
        );
    }
}
