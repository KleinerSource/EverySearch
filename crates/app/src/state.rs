//! Shared application state: live index service, caches (icons, previews, dir sizes), settings,
//! filters, bookmarks, frecency ranking, and async workers.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::Read;
use std::num::NonZero;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use everysearch_engine::dirsize::dir_size;
use everysearch_engine::frecency::{Frecency, Visit};
use everysearch_engine::office::{self, office_kind};
use everysearch_engine::{
    BookmarkStore, Clock, FilterStore, IndexOptions, IndexService, RealFs, content, pdf_text,
};
use everysearch_indexd::client::ServiceJournal;
use everysearch_platform::paths;
use everysearch_platform::windows::icons::{IconPixels, discover_fixed_volumes, file_icon};
use everysearch_platform::windows::power::can_build_now;
use gpui::RenderImage;
use image::imageops::FilterType;
use parking_lot::{Mutex, RwLock};
use serde::{Deserialize, Serialize};

use crate::build_info;
use crate::settings::Settings;
use crate::update::{self, UpdateStatus};

/// Events delivered from background workers, tray icon, global hotkeys, and IPC pipe to GPUI.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum UiEvent {
    IndexChanged,
    ToggleMain,
    ShowMain,
    ShowMainWithQuery(String),
    ToggleLauncher,
    OpenSettings,
    RebuildIndex,
    IconReady,
    PreviewReady,
    DirSizesReady,
    UpdateChanged,
    Quit,
}

/// Asynchronous preview payload for the currently selected item.
#[derive(Clone)]
pub(crate) enum PreviewData {
    None,
    Loading(PathBuf),
    Image {
        image: Arc<RenderImage>,
        width: u32,
        height: u32,
    },
    Text {
        lines: Vec<String>,
        truncated: bool,
        match_line: Option<usize>,
    },
    Metadata {
        note: String,
    },
}

#[derive(Serialize, Deserialize)]
struct SavedVisit {
    path: PathBuf,
    is_dir: bool,
    weight: f64,
    last: u64,
}

#[derive(Clone)]
struct PreviewJob {
    seq: u64,
    path: PathBuf,
    is_dir: bool,
    needle: Option<String>,
}

/// Shared state across the Main Window, Quick Launcher, and IPC server.
pub(crate) struct AppState {
    pub(crate) index: IndexService,
    pub(crate) settings: RwLock<Settings>,
    pub(crate) filters: RwLock<FilterStore>,
    pub(crate) bookmarks: RwLock<BookmarkStore>,
    pub(crate) frecency: Mutex<Frecency>,
    pub(crate) ui_tx: flume::Sender<UiEvent>,
    icons: Mutex<HashMap<String, Option<Arc<RenderImage>>>>,
    icon_inflight: Mutex<HashSet<String>>,
    icon_tx: flume::Sender<(String, PathBuf)>,
    preview: RwLock<PreviewData>,
    preview_gen: AtomicU64,
    preview_tx: flume::Sender<PreviewJob>,
    dir_sizes: RwLock<HashMap<PathBuf, u64>>,
    dir_size_inflight: Mutex<HashSet<PathBuf>>,
    dir_size_cancel: Arc<AtomicBool>,
    dir_size_tx: flume::Sender<PathBuf>,
    update_status: RwLock<UpdateStatus>,
    update_busy: AtomicBool,
}

impl AppState {
    /// Initializes persistent stores, starts [`IndexService`], and spawns background workers.
    pub(crate) fn new(ui_tx: flume::Sender<UiEvent>) -> Arc<Self> {
        let settings = Settings::load_default();
        let filters = paths::filters_file()
            .map_or_else(FilterStore::default, |p| FilterStore::load_or_default(&p));
        let bookmarks = paths::bookmarks_file()
            .map_or_else(BookmarkStore::default, |p| BookmarkStore::load_or_default(&p));
        let frecency = load_frecency();

        let roots = if settings.volumes.is_empty() {
            discover_fixed_volumes()
        } else {
            settings.volumes.clone()
        };
        let threads = std::thread::available_parallelism()
            .map_or(4, NonZero::get)
            .clamp(2, 8);
        let opts = IndexOptions {
            roots,
            cache: paths::index_cache_file(),
            threads,
            thread_init: Arc::new(|| {}),
            refresh_after: Duration::from_secs(3600),
            journal: Some(Arc::new(ServiceJournal::new())),
            can_build: Arc::new(can_build_now),
            skip_build_dirs: settings.skip_build_dirs,
            passive: false,
            excluded: settings.exclusions.clone(),
            max_items: None,
            incremental: false,
        };
        let index_tx = ui_tx.clone();
        let index = IndexService::start(Arc::new(RealFs), opts, move || {
            let _ = index_tx.send(UiEvent::IndexChanged);
        });

        let (icon_tx, icon_rx) = flume::bounded::<(String, PathBuf)>(128);
        let (preview_tx, preview_rx) = flume::unbounded::<PreviewJob>();
        let (dir_size_tx, dir_size_rx) = flume::bounded::<PathBuf>(64);

        let state = Arc::new(Self {
            index,
            settings: RwLock::new(settings),
            filters: RwLock::new(filters),
            bookmarks: RwLock::new(bookmarks),
            frecency: Mutex::new(frecency),
            ui_tx,
            icons: Mutex::new(HashMap::new()),
            icon_inflight: Mutex::new(HashSet::new()),
            icon_tx,
            preview: RwLock::new(PreviewData::None),
            preview_gen: AtomicU64::new(0),
            preview_tx,
            dir_sizes: RwLock::new(HashMap::new()),
            dir_size_inflight: Mutex::new(HashSet::new()),
            dir_size_cancel: Arc::new(AtomicBool::new(false)),
            dir_size_tx,
            update_status: RwLock::new(UpdateStatus::Idle),
            update_busy: AtomicBool::new(false),
        });

        spawn_icon_worker(&state, icon_rx);
        spawn_preview_worker(&state, preview_rx);
        spawn_dir_size_worker(&state, dir_size_rx);

        if state.settings.read().auto_check_updates {
            state.check_for_updates(false);
        }

        state
    }

    /// Current Unix timestamp + local UTC offset for date math in queries.
    pub(crate) fn clock_now() -> Clock {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX));
        let offset = jiff::Zoned::now().offset().seconds();
        Clock {
            now,
            utc_offset: i64::from(offset),
        }
    }

    /// Saves updated settings to disk and triggers index rebuild if volumes/exclusions changed.
    pub(crate) fn update_settings(&self, next: Settings) {
        let rebuild = {
            let mut cur = self.settings.write();
            let changed_index = cur.volumes != next.volumes
                || cur.exclusions != next.exclusions
                || cur.skip_build_dirs != next.skip_build_dirs;
            *cur = next;
            cur.save_default();
            changed_index
        };
        if rebuild {
            self.index.rebuild();
        }
    }

    /// Saves `filters` store to disk.
    pub(crate) fn save_filters(&self) {
        if let Some(path) = paths::filters_file() {
            let _ = self.filters.read().save(&path);
        }
    }

    /// Saves `bookmarks` store to disk.
    pub(crate) fn save_bookmarks(&self) {
        if let Some(path) = paths::bookmarks_file() {
            let _ = self.bookmarks.read().save(&path);
        }
    }

    /// Records a user launch/open into persistent frecency ranking.
    pub(crate) fn record_open(&self, path: &Path, is_dir: bool) {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let saved: Vec<SavedVisit> = {
            let mut f = self.frecency.lock();
            f.record(path, is_dir, now);
            f.visits()
                .map(|v| SavedVisit {
                    path: v.path.clone(),
                    is_dir: v.is_dir,
                    weight: v.weight,
                    last: v.last,
                })
                .collect()
        };
        if let Some(dst) = paths::frecency_file()
            && let Some(parent) = dst.parent()
        {
            let _ = fs::create_dir_all(parent);
            if let Ok(json) = serde_json::to_string(&saved) {
                let _ = fs::write(dst, json);
            }
        }
    }

    /// Looks up a cached icon or enqueues asynchronous extraction from Windows Shell.
    pub(crate) fn icon_or_request(
        self: &Arc<Self>,
        path: &Path,
        is_dir: bool,
    ) -> Option<Arc<RenderImage>> {
        let key = icon_cache_key(path, is_dir);
        if let Some(cached) = self.icons.lock().get(&key) {
            return cached.clone();
        }
        let inserted = self.icon_inflight.lock().insert(key.clone());
        if inserted {
            let _ = self.icon_tx.try_send((key, path.to_path_buf()));
        }
        None
    }

    /// Returns cached directory byte size or schedules background calculation.
    pub(crate) fn dir_size_or_request(&self, dir: &Path) -> Option<u64> {
        if let Some(&bytes) = self.dir_sizes.read().get(dir) {
            return Some(bytes);
        }
        let inserted = self.dir_size_inflight.lock().insert(dir.to_path_buf());
        if inserted {
            let _ = self.dir_size_tx.try_send(dir.to_path_buf());
        }
        None
    }

    /// Returns the active preview snapshot.
    pub(crate) fn current_preview(&self) -> PreviewData {
        self.preview.read().clone()
    }

    /// Clears cached folder sizes and asks workers to recompute visible items.
    pub(crate) fn clear_dir_size_cache(&self) {
        self.dir_sizes.write().clear();
        self.dir_size_inflight.lock().clear();
    }

    /// Requests asynchronous preview generation for `path`.
    pub(crate) fn request_preview(
        &self,
        path: PathBuf,
        is_dir: bool,
        needle: Option<String>,
    ) {
        let seq = self.preview_gen.fetch_add(1, Ordering::Relaxed) + 1;
        *self.preview.write() = PreviewData::Loading(path.clone());
        let _ = self.preview_tx.send(PreviewJob {
            seq,
            path,
            is_dir,
            needle,
        });
    }

    /// Snapshot of current auto-update state.
    pub(crate) fn update_status(&self) -> UpdateStatus {
        self.update_status.read().clone()
    }

    /// Checks GitHub Releases in the background (`manual = false` enforces a 24h cooldown).
    pub(crate) fn check_for_updates(self: &Arc<Self>, manual: bool) {
        if build_info::RELEASES_REPO.trim().is_empty() {
            if manual {
                *self.update_status.write() =
                    UpdateStatus::Error("Update source repository not configured.".to_owned());
                let _ = self.ui_tx.send(UiEvent::UpdateChanged);
            }
            return;
        }
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        if !manual {
            let last = self.settings.read().last_update_check_secs;
            if now.saturating_sub(last) < 24 * 3600 {
                return;
            }
        }
        if self.update_busy.swap(true, Ordering::AcqRel) {
            return;
        }
        *self.update_status.write() = UpdateStatus::Checking;
        let _ = self.ui_tx.send(UiEvent::UpdateChanged);

        let weak = Arc::downgrade(self);
        let _ = std::thread::Builder::new()
            .name("everysearch-update-check".into())
            .spawn(move || {
                let res =
                    update::check_latest_release(build_info::RELEASES_REPO, build_info::VERSION);
                let Some(state) = weak.upgrade() else {
                    return;
                };
                {
                    let mut s = state.settings.write();
                    s.last_update_check_secs = now;
                    s.save_default();
                }
                let next = match res {
                    Ok(Some(info)) => UpdateStatus::Available(info),
                    Ok(None) => UpdateStatus::UpToDate,
                    Err(err) => {
                        if manual {
                            UpdateStatus::Error(err)
                        } else {
                            log::debug!("background update check skipped/failed: {err}");
                            UpdateStatus::Idle
                        }
                    }
                };
                *state.update_status.write() = next;
                state.update_busy.store(false, Ordering::Release);
                let _ = state.ui_tx.send(UiEvent::UpdateChanged);
            });
    }

    /// Downloads, SHA-256 verifies, and launches the discovered Setup installer.
    pub(crate) fn download_and_install_update(self: &Arc<Self>) {
        let current_status = self.update_status.read().clone();
        let info = match current_status {
            UpdateStatus::Available(info) => info,
            UpdateStatus::ReadyToInstall(path) => {
                if let Err(err) = update::launch_installer_and_quit(Path::new(&path)) {
                    *self.update_status.write() = UpdateStatus::Error(err);
                    let _ = self.ui_tx.send(UiEvent::UpdateChanged);
                } else {
                    let _ = self.ui_tx.send(UiEvent::Quit);
                }
                return;
            }
            _ => return,
        };
        if self.update_busy.swap(true, Ordering::AcqRel) {
            return;
        }
        *self.update_status.write() = UpdateStatus::Downloading {
            version: info.version.clone(),
            done: 0,
            total: Some(info.setup_size),
        };
        let _ = self.ui_tx.send(UiEvent::UpdateChanged);

        let weak = Arc::downgrade(self);
        let _ = std::thread::Builder::new()
            .name("everysearch-update-dl".into())
            .spawn(move || {
                let cancel = AtomicBool::new(false);
                let mut last_notify = std::time::Instant::now();
                let dl = update::download_and_verify(&info, &cancel, |done, total| {
                    if last_notify.elapsed() >= Duration::from_millis(120)
                        && let Some(st) = weak.upgrade()
                    {
                        *st.update_status.write() = UpdateStatus::Downloading {
                            version: info.version.clone(),
                            done,
                            total,
                        };
                        let _ = st.ui_tx.send(UiEvent::UpdateChanged);
                        last_notify = std::time::Instant::now();
                    }
                });
                let Some(state) = weak.upgrade() else {
                    return;
                };
                match dl {
                    Ok(path) => {
                        *state.update_status.write() = UpdateStatus::Verifying(info.version);
                        let _ = state.ui_tx.send(UiEvent::UpdateChanged);
                        if let Err(err) = update::launch_installer_and_quit(&path) {
                            *state.update_status.write() = UpdateStatus::Error(err);
                        } else {
                            *state.update_status.write() =
                                UpdateStatus::ReadyToInstall(path.to_string_lossy().into_owned());
                            let _ = state.ui_tx.send(UiEvent::Quit);
                        }
                    }
                    Err(err) => {
                        *state.update_status.write() = UpdateStatus::Error(err);
                    }
                }
                state.update_busy.store(false, Ordering::Release);
                let _ = state.ui_tx.send(UiEvent::UpdateChanged);
            });
    }
}

fn load_frecency() -> Frecency {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let Some(path) = paths::frecency_file() else {
        return Frecency::default();
    };
    let Ok(raw) = fs::read_to_string(path) else {
        return Frecency::default();
    };
    let Ok(visits) = serde_json::from_str::<Vec<SavedVisit>>(&raw) else {
        return Frecency::default();
    };
    Frecency::from_visits(
        visits.into_iter().map(|v| Visit {
            path: v.path,
            is_dir: v.is_dir,
            weight: v.weight,
            last: v.last,
        }),
        now,
    )
}

fn icon_cache_key(path: &Path, is_dir: bool) -> String {
    if is_dir {
        return "__DIR__".to_owned();
    }
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map_or_else(String::new, str::to_ascii_lowercase);
    if matches!(ext.as_str(), "exe" | "ico" | "lnk") {
        path.to_string_lossy().to_ascii_lowercase()
    } else if ext.is_empty() {
        "__NOEXT__".to_owned()
    } else {
        format!(".{ext}")
    }
}

fn pixels_to_render_image(px: IconPixels) -> Option<Arc<RenderImage>> {
    let mut bgra = px.rgba;
    for chunk in bgra.as_chunks_mut::<4>().0 {
        chunk.swap(0, 2);
    }
    let buf = image::RgbaImage::from_raw(px.width, px.height, bgra)?;
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(buf)])))
}

fn spawn_icon_worker(state: &Arc<AppState>, rx: flume::Receiver<(String, PathBuf)>) {
    let weak = Arc::downgrade(state);
    let _ = std::thread::Builder::new()
        .name("everysearch-icons".into())
        .spawn(move || {
            while let Ok((key, path)) = rx.recv() {
                let Some(state) = weak.upgrade() else {
                    break;
                };
                let img = file_icon(&path, 20).and_then(pixels_to_render_image);
                {
                    let mut cache = state.icons.lock();
                    if cache.len() > 2048 {
                        cache.clear();
                    }
                    cache.insert(key.clone(), img);
                }
                state.icon_inflight.lock().remove(&key);
                let _ = state.ui_tx.send(UiEvent::IconReady);
            }
        });
}

fn spawn_dir_size_worker(state: &Arc<AppState>, rx: flume::Receiver<PathBuf>) {
    let weak = Arc::downgrade(state);
    let _ = std::thread::Builder::new()
        .name("everysearch-dirsize".into())
        .spawn(move || {
            while let Ok(dir) = rx.recv() {
                let Some(state) = weak.upgrade() else {
                    break;
                };
                let cancel = Arc::clone(&state.dir_size_cancel);
                if let Some(parent) = dir.parent()
                    && let Some(children) = state.index.child_dir_sizes(parent, &cancel)
                {
                    {
                        let mut map = state.dir_sizes.write();
                        for (name, sz) in children {
                            map.insert(parent.join(name), sz.bytes);
                        }
                    }
                    state.dir_size_inflight.lock().remove(&dir);
                    let _ = state.ui_tx.send(UiEvent::DirSizesReady);
                    continue;
                }
                if let Some(sz) = dir_size(&RealFs, &dir, &cancel) {
                    {
                        let mut map = state.dir_sizes.write();
                        if map.len() > 4096 {
                            map.clear();
                        }
                        map.insert(dir.clone(), sz.bytes);
                    }
                    let _ = state.ui_tx.send(UiEvent::DirSizesReady);
                }
                state.dir_size_inflight.lock().remove(&dir);
            }
        });
}

fn spawn_preview_worker(state: &Arc<AppState>, rx: flume::Receiver<PreviewJob>) {
    let weak = Arc::downgrade(state);
    let _ = std::thread::Builder::new()
        .name("everysearch-preview".into())
        .spawn(move || {
            while let Ok(mut job) = rx.recv() {
                // Drain newer jobs if the user scrolled quickly.
                while let Ok(newer) = rx.try_recv() {
                    job = newer;
                }
                let Some(state) = weak.upgrade() else {
                    break;
                };
                if state.preview_gen.load(Ordering::Relaxed) != job.seq {
                    continue;
                }
                let data = build_preview(&state, &job);
                if state.preview_gen.load(Ordering::Relaxed) == job.seq {
                    *state.preview.write() = data;
                    let _ = state.ui_tx.send(UiEvent::PreviewReady);
                }
            }
        });
}

#[expect(
    clippy::too_many_lines,
    reason = "preview builder handles dir, image, office, pdf, and text in priority order"
)]
fn build_preview(state: &AppState, job: &PreviewJob) -> PreviewData {
    const MAX_PREVIEW_BYTES: usize = 128 * 1024;
    let path = &job.path;
    if job.is_dir {
        let mut lines = Vec::new();
        if let Some(children) = state
            .index
            .child_dir_sizes(path, &AtomicBool::new(false))
        {
            for (name, sz) in children.into_iter().take(24) {
                lines.push(format!("[DIR]  {name:<36}  {} bytes", sz.bytes));
            }
        } else if let Ok(rd) = fs::read_dir(path) {
            for ent in rd.flatten().take(24) {
                let kind = if ent.file_type().is_ok_and(|t| t.is_dir()) {
                    "[DIR] "
                } else {
                    "      "
                };
                lines.push(format!("{kind}{}", ent.file_name().to_string_lossy()));
            }
        }
        return if lines.is_empty() {
            PreviewData::Metadata {
                note: "Empty folder (or contents inaccessible).".to_owned(),
            }
        } else {
            PreviewData::Text {
                lines,
                truncated: false,
                match_line: None,
            }
        };
    }

    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map_or_else(String::new, str::to_ascii_lowercase);

    if matches!(
        ext.as_str(),
        "png" | "jpg" | "jpeg" | "gif" | "bmp" | "webp" | "ico" | "tif" | "tiff"
    ) && fs::metadata(path).is_ok_and(|m| m.len() <= 20 * 1024 * 1024)
        && let Ok(img) = image::open(path)
    {
        let width = img.width();
        let height = img.height();
        let scaled = if width > 460 || height > 460 {
            img.resize(460, 460, FilterType::Triangle)
        } else {
            img
        };
        let mut rgba = scaled.to_rgba8();
        for p in rgba.as_chunks_mut::<4>().0 {
            p.swap(0, 2);
        }
        let render = Arc::new(RenderImage::new(vec![image::Frame::new(rgba)]));
        return PreviewData::Image {
            image: render,
            width,
            height,
        };
    }

    if let Some(name) = path.file_name().and_then(|n| n.to_str())
        && let Some(kind) = office_kind(name)
        && let Ok(file) = File::open(path)
    {
        let mut lines = Vec::new();
        let _ = office::search_text(file, kind, &mut || false, &mut |line| {
            let trimmed = line.trim();
            if !trimmed.is_empty() {
                lines.push(trimmed.to_owned());
                if lines.len() >= 80 {
                    return Some(());
                }
            }
            None
        });
        if !lines.is_empty() {
            let match_line = find_match_line(&lines, job.needle.as_deref());
            return PreviewData::Text {
                truncated: lines.len() >= 80,
                lines,
                match_line,
            };
        }
    }

    if ext == "pdf"
        && let Ok(file) = File::open(path)
    {
        let mut lines = Vec::new();
        let _ = pdf_text::search_text(file, &mut || false, &mut |line| {
            let trimmed = line.trim();
            if !trimmed.is_empty() {
                lines.push(trimmed.to_owned());
                if lines.len() >= 80 {
                    return Some(());
                }
            }
            None
        });
        if !lines.is_empty() {
            let match_line = find_match_line(&lines, job.needle.as_deref());
            return PreviewData::Text {
                truncated: lines.len() >= 80,
                lines,
                match_line,
            };
        }
    }

    let Ok(mut file) = File::open(path) else {
        return PreviewData::Metadata {
            note: "Unable to open file for preview.".to_owned(),
        };
    };
    let mut buf = vec![0u8; MAX_PREVIEW_BYTES];
    let n = file.read(&mut buf).unwrap_or(0);
    buf.truncate(n);
    if buf.is_empty() {
        return PreviewData::Metadata {
            note: "0-byte empty file.".to_owned(),
        };
    }
    let probe = &buf[..buf.len().min(8192)];
    if probe.contains(&0) {
        return PreviewData::Metadata {
            note: format!("Binary file ({n} bytes read)."),
        };
    }
    let text = String::from_utf8_lossy(&buf);
    let mut lines: Vec<String> = text.lines().take(350).map(str::to_owned).collect();
    let truncated = n == MAX_PREVIEW_BYTES || text.lines().nth(350).is_some();
    let match_line = find_match_line(&lines, job.needle.as_deref());
    if lines.is_empty() {
        lines.push(String::new());
    }
    PreviewData::Text {
        lines,
        truncated,
        match_line,
    }
}

fn find_match_line(lines: &[String], needle: Option<&str>) -> Option<usize> {
    let needle = needle?.trim();
    if needle.is_empty() {
        return None;
    }
    let low = needle.to_ascii_lowercase();
    lines
        .iter()
        .position(|line| line.to_ascii_lowercase().contains(&low))
}

/// Extracts active `content:...` term from a raw query string for preview highlighting.
pub(crate) fn extract_content_needle(query: &str) -> Option<String> {
    for tok in query.split_whitespace() {
        if let Some(rest) = tok
            .strip_prefix("content:")
            .or_else(|| tok.strip_prefix("CONTENT:"))
        {
            let cleaned = rest.trim_matches('"');
            if !cleaned.is_empty() {
                return Some(cleaned.to_owned());
            }
        }
    }
    let _ = content::ContentMatcher::new("");
    None
}
