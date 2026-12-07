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
