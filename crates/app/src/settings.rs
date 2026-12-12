//! Persistent application settings stored in `%APPDATA%\EverySearch\settings.json`.

use std::fs;
use std::path::{Path, PathBuf};

use everysearch_platform::paths;
use everysearch_platform::windows::drives::{is_network_path, normalize_volume_root};
use everysearch_ui::theme::ThemeMode;
use serde::{Deserialize, Serialize};

use crate::i18n::Language;

/// Saved column widths (in logical pixels) for the Classic Main Window result table.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct ColumnWidths {
    /// Name column width.
    pub(crate) name: f32,
    /// Path column width.
    pub(crate) path: f32,
    /// Extension column width.
    pub(crate) extension: f32,
    /// Size column width.
    pub(crate) size: f32,
    /// Date Modified column width.
    pub(crate) date_modified: f32,
}

/// Saved Classic Main Window position, size (logical pixels), and maximized state.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct SavedWindowPlacement {
    /// Left coordinate in logical pixels (normal restored position).
    pub(crate) x: f32,
    /// Top coordinate in logical pixels (normal restored position).
    pub(crate) y: f32,
    /// Width in logical pixels (normal restored width).
    pub(crate) width: f32,
    /// Height in logical pixels (normal restored height).
    pub(crate) height: f32,
    /// Whether the window was maximized.
    #[serde(default)]
    pub(crate) maximized: bool,
}

impl SavedWindowPlacement {
    pub(crate) fn is_valid(self) -> bool {
        self.x.is_finite()
            && self.y.is_finite()
            && self.width.is_finite()
            && self.height.is_finite()
            && self.width >= 320.0
            && self.height >= 240.0
            && self.width <= 16_384.0
            && self.height <= 16_384.0
    }

    pub(crate) fn approx_eq(self, other: Self) -> bool {
        (self.x - other.x).abs() < 0.5
            && (self.y - other.y).abs() < 0.5
            && (self.width - other.width).abs() < 0.5
            && (self.height - other.height).abs() < 0.5
            && self.maximized == other.maximized
    }
}

impl Default for ColumnWidths {
    fn default() -> Self {
        Self {
            name: 260.0,
            path: 360.0,
            extension: 76.0,
            size: 100.0,
            date_modified: 148.0,
        }
    }
}

/// Persistent user preferences for EverySearch.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
#[expect(clippy::struct_excessive_bools, reason = "independent user toggles")]
pub(crate) struct Settings {
    /// Indexed local volume roots (defaults to all fixed local drives discovered at first launch).
    pub(crate) volumes: Vec<PathBuf>,
    /// Automatically discover and index mapped Windows network drives / connected UNC shares.
    pub(crate) auto_index_network: bool,
    /// Manually added network drives or UNC shares (e.g. `Z:\`, `\\nas\share`).
    pub(crate) network_volumes: Vec<PathBuf>,
    /// Auto-discovered network drives explicitly disabled by the user.
    pub(crate) disabled_network_volumes: Vec<PathBuf>,
    /// Enable user directory/name exclusions during indexing & live watching.
    pub(crate) enable_exclusions: bool,
    /// Folder paths or path wildcards whose contents are excluded from indexing.
    pub(crate) exclusions: Vec<PathBuf>,
    /// Folder names or wildcards excluded across all volumes (omits folder and subtree).
    pub(crate) excluded_names: Vec<String>,
    /// Skip common build/package cache directories (`node_modules`, `target`, `.git`, etc.).
    pub(crate) skip_build_dirs: bool,
    /// Show hidden/system files in default query results.
    pub(crate) show_hidden: bool,
    /// Show collapsible right-side Preview Pane in Classic Main Window.
    pub(crate) show_preview: bool,
    /// Compute and display folder sizes using index tree / async child scan.
    pub(crate) show_folder_sizes: bool,
    /// Closing the Classic Main Window minimizes it to the notification area tray.
    pub(crate) minimize_to_tray: bool,
    /// UI color theme.
    pub(crate) theme: ThemeMode,
    /// UI display language (`system`, `en`, or `zh_cn`).
    pub(crate) language: Language,
    /// Automatically check GitHub Releases for updates every 24h.
    pub(crate) auto_check_updates: bool,
    /// Unix timestamp (seconds) of the last update check.
    pub(crate) last_update_check_secs: u64,
    /// Global hotkey chord to toggle/activate Classic Main Window.
    pub(crate) main_hotkey: String,
    /// Global hotkey chord to toggle/activate Quick Launcher.
    pub(crate) launcher_hotkey: String,
    /// Result table column widths.
    pub(crate) columns: ColumnWidths,
    /// Saved Classic Main Window geometry and maximized state.
    pub(crate) main_window: Option<SavedWindowPlacement>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            volumes: everysearch_platform::windows::icons::discover_fixed_volumes(),
            auto_index_network: true,
            network_volumes: Vec::new(),
            disabled_network_volumes: Vec::new(),
            enable_exclusions: true,
            exclusions: Vec::new(),
            excluded_names: Vec::new(),
            skip_build_dirs: true,
            show_hidden: false,
            show_preview: false,
            show_folder_sizes: true,
            minimize_to_tray: true,
            theme: ThemeMode::System,
            language: Language::System,
            auto_check_updates: true,
            last_update_check_secs: 0,
            main_hotkey: "ctrl-alt-f".to_owned(),
            launcher_hotkey: "alt-space".to_owned(),
            columns: ColumnWidths::default(),
            main_window: None,
        }
    }
}

impl Settings {
    /// Active path exclusions respecting [`Self::enable_exclusions`].
    pub(crate) fn effective_excluded_paths(&self) -> Vec<PathBuf> {
        if self.enable_exclusions {
            self.exclusions.clone()
        } else {
            Vec::new()
        }
    }

    /// Active folder-name exclusions respecting [`Self::enable_exclusions`].
    pub(crate) fn effective_excluded_names(&self) -> Vec<String> {
        if self.enable_exclusions {
            self.excluded_names.clone()
        } else {
            Vec::new()
        }
    }

    /// Loads settings from `path`, returning defaults when missing or malformed.
    pub(crate) fn load_from(path: &Path) -> Self {
        let Ok(raw) = fs::read_to_string(path) else {
            return Self::default();
        };
        let mut parsed: Self = serde_json::from_str(&raw).unwrap_or_default();
        // Migrate any legacy network roots stored in `volumes` into `network_volumes`.
        let mut local_only = Vec::with_capacity(parsed.volumes.len());
        for v in parsed.volumes.drain(..) {
            let norm = normalize_volume_root(&v);
            if norm.as_os_str().is_empty() {
                continue;
            }
            if is_network_path(&norm) {
                if !parsed.network_volumes.contains(&norm) {
                    parsed.network_volumes.push(norm);
                }
            } else if !local_only.contains(&norm) {
                local_only.push(norm);
            }
        }
        parsed.volumes = local_only;
        if parsed.volumes.is_empty() {
            parsed.volumes = everysearch_platform::windows::icons::discover_fixed_volumes();
        }
        parsed
    }

    /// Loads settings from the platform settings path.
    pub(crate) fn load_default() -> Self {
        paths::settings_file().map_or_else(Self::default, |p| Self::load_from(&p))
    }

    /// Saves settings atomically to `path`.
    pub(crate) fn save_to(&self, path: &Path) {
        let Some(parent) = path.parent() else {
            return;
        };
        if let Err(err) = fs::create_dir_all(parent) {
            log::warn!("failed creating settings dir {}: {err}", parent.display());
            return;
        }
        if let Ok(json) = serde_json::to_string_pretty(self)
            && let Err(err) = fs::write(path, json)
        {
            log::warn!("failed saving settings {}: {err}", path.display());
        }
    }

    /// Saves settings to the default platform settings path.
    pub(crate) fn save_default(&self) {
        if let Some(path) = paths::settings_file() {
            self.save_to(&path);
        }
    }
}
