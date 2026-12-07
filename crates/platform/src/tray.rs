//! Tray icon commands.

/// Actions dispatched from the notification area icon and its menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayCommand {
    /// Show/activate the Classic Main Window.
    OpenMain,
    /// Show/activate the Quick Launcher floating window.
    OpenLauncher,
    /// Trigger a full index rebuild.
    RebuildIndex,
    /// Open Settings dialog.
    OpenSettings,
    /// Exit EverySearch.
    Quit,
}

/// Localized labels for the notification area tray icon popup menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrayLabels {
    /// Open Main Window menu label.
    pub open_main: String,
    /// Open Quick Launcher menu label.
    pub open_launcher: String,
    /// Rebuild Index menu label.
    pub rebuild_index: String,
    /// Open Settings menu label.
    pub settings: String,
    /// Quit menu label.
    pub quit: String,
}

impl Default for TrayLabels {
    fn default() -> Self {
        Self {
            open_main: "Open EverySearch".to_owned(),
            open_launcher: "Quick Launcher".to_owned(),
            rebuild_index: "Rebuild Index".to_owned(),
            settings: "Settings...".to_owned(),
            quit: "Quit".to_owned(),
        }
    }
}
