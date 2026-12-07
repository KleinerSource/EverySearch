//! Compile-time version, build channel, commit hash, and GitHub Releases coordinates.

/// Full semantic version baked at compile time (e.g. `0.1.0`, `0.1.0-rc.1`).
pub(crate) const VERSION: &str = env!("EVERYSEARCH_VERSION");
/// Release channel (`dev`, `stable`, `rc`, `nightly`).
pub(crate) const CHANNEL: &str = env!("EVERYSEARCH_CHANNEL");
/// Short Git commit hash (empty if built outside a git checkout).
pub(crate) const COMMIT: &str = env!("EVERYSEARCH_COMMIT");
/// GitHub `owner/repo` queried by the built-in updater (empty disables checks).
pub(crate) const RELEASES_REPO: &str = env!("EVERYSEARCH_RELEASES_REPO");
/// Project releases web URL.
pub(crate) const RELEASES_URL: &str = "https://github.com/KleinerSource/EverySearch/releases";

/// Formatted version summary for CLI `--version` and Settings UI (e.g. `0.1.0 · dev · a1b2c3d4`).
pub(crate) fn describe() -> String {
    let mut parts = vec![format!("v{VERSION}"), CHANNEL.to_owned()];
    if !COMMIT.is_empty() {
        parts.push(COMMIT.to_owned());
    }
    parts.join(" · ")
}
