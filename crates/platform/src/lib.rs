//! `everysearch-platform`: Windows OS integration for EverySearch.

#![cfg_attr(
    test,
    expect(
        clippy::unwrap_used,
        reason = "a failing test should stop right there"
    )
)]

pub mod hotkey;
pub mod http;
pub mod ipc;
pub mod paths;
pub mod tray;

#[cfg(windows)]
pub mod windows;

/// Spawns a named background thread, logging any failure to start it.
pub fn spawn_thread(name: &str, f: impl FnOnce() + Send + 'static) {
    if let Err(err) = std::thread::Builder::new().name(name.into()).spawn(f) {
        log::error!("failed to spawn thread {name}: {err}");
    }
}
