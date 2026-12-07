//! Shared application state: live local & network index services, caches (icons, previews, dir
//! sizes), settings, filters, bookmarks, frecency ranking, auto-updater, and async workers.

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
    BookmarkStore, Clock, FilterStore, IndexHit, IndexOptions, IndexService, MultiResultSet,
    NameMatch, OrPrecedence, QueryModifiers, RealFs, ResultSet, SortSpec, content, pdf_text,
};
use everysearch_indexd::client::ServiceJournal;
use everysearch_platform::paths;
use everysearch_platform::windows::drives::{
    VolumeInfo, VolumeKind, discover_all_volumes, is_network_path, is_root_reachable,
    logical_drive_mask, mapped_unc_target, normalize_volume_root,
};
use everysearch_platform::windows::icons::{IconPixels, discover_fixed_volumes, file_icon};
use everysearch_platform::windows::power::can_build_now;
use gpui::RenderImage;
use image::imageops::FilterType;
use parking_lot::{Mutex, RwLock};
use serde::{Deserialize, Serialize};

use crate::build_info;
use crate::settings::Settings;
use crate::update::{self, UpdateStatus};

/// Maximum indexed items per network share/drive to keep SMB/NAS scans bounded.
const NET_MAX_ITEMS: usize = 500_000;
/// Concurrent directory-walking threads per network drive (gentle on NAS).
const NET_THREADS: usize = 4;

/// Events delivered from background workers, tray icon, global hotkeys, and IPC pipe to GPUI.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum UiEvent {
    IndexChanged,
    DrivesChanged,
    LanguageChanged,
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

/// Non-textual preview status notes rendered in active UI language.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PreviewNote {
    EmptyFolder,
    CannotOpen,
    EmptyFile,
    Binary(usize),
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
    Metadata(PreviewNote),
}

/// Aggregated index status across local volumes and mounted/configured network drives.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct CombinedIndexStatus {
    pub(crate) count: Option<usize>,
    pub(crate) scanning: Option<usize>,
    pub(crate) live: bool,
    pub(crate) network_total: usize,
    pub(crate) network_online: usize,
    pub(crate) network_offline: usize,
}

/// Per-network-root status snapshot rendered in Settings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct NetworkVolumeState {
    pub(crate) root: PathBuf,
    pub(crate) unc_target: Option<String>,
    pub(crate) online: bool,
    pub(crate) count: Option<usize>,
    pub(crate) scanning: Option<usize>,
}

struct NetworkIndexEntry {
    root: PathBuf,
    unc_target: Option<String>,
    skip_build_dirs: bool,
    exclusions: Vec<PathBuf>,
    excluded_names: Vec<String>,
    online: bool,
    service: Arc<IndexService>,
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
    local_index: RwLock<Arc<IndexService>>,
    network_indexes: RwLock<Vec<NetworkIndexEntry>>,
    detected_volumes: RwLock<Vec<VolumeInfo>>,
    network_reconcile_gen: AtomicU64,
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
    /// Initializes persistent stores, starts local & network [`IndexService`]s, and spawns workers.
    pub(crate) fn new(ui_tx: flume::Sender<UiEvent>) -> Arc<Self> {
        let settings = Settings::load_default();
        let filters = paths::filters_file()
            .map_or_else(FilterStore::default, |p| FilterStore::load_or_default(&p));
        let bookmarks = paths::bookmarks_file()
            .map_or_else(BookmarkStore::default, |p| BookmarkStore::load_or_default(&p));
        let frecency = load_frecency();
        let detected = discover_all_volumes();

        let local_svc = Self::start_local_index(&settings, &ui_tx);

        let (icon_tx, icon_rx) = flume::bounded::<(String, PathBuf)>(128);
        let (preview_tx, preview_rx) = flume::unbounded::<PreviewJob>();
        let (dir_size_tx, dir_size_rx) = flume::bounded::<PathBuf>(64);

        let state = Arc::new(Self {
            local_index: RwLock::new(local_svc),
            network_indexes: RwLock::new(Vec::new()),
            detected_volumes: RwLock::new(detected),
            network_reconcile_gen: AtomicU64::new(0),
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
        spawn_drive_watcher(&state);

        state.reconcile_network_indexes(false);

        if state.settings.read().auto_check_updates {
            state.check_for_updates(false);
        }

        state
    }

    fn start_local_index(settings: &Settings, ui_tx: &flume::Sender<UiEvent>) -> Arc<IndexService> {
        let mut roots: Vec<PathBuf> = settings
            .volumes
            .iter()
            .map(|p| normalize_volume_root(p))
            .filter(|p| !p.as_os_str().is_empty() && !is_network_path(p))
            .collect();
        if roots.is_empty() {
            roots = discover_fixed_volumes();
        }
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
            excluded: settings.effective_excluded_paths(),
            excluded_names: settings.effective_excluded_names(),
            max_items: None,
            incremental: false,
        };
        let index_tx = ui_tx.clone();
        Arc::new(IndexService::start(Arc::new(RealFs), opts, move || {
            let _ = index_tx.send(UiEvent::IndexChanged);
        }))
    }

    /// Computes active `(normalized_root, unc_target)` network roots from user settings & detected volumes.
    pub(crate) fn effective_network_roots(
        settings: &Settings,
        detected: &[VolumeInfo],
    ) -> Vec<(PathBuf, Option<String>)> {
        let disabled: HashSet<String> = settings
            .disabled_network_volumes
            .iter()
            .map(|p| path_norm_key(&normalize_volume_root(p)))
            .collect();

        let mut out: Vec<(PathBuf, Option<String>)> = Vec::new();
        let mut seen_roots: HashSet<String> = HashSet::new();
        let mut seen_uncs: HashSet<String> = HashSet::new();

        let unc_for = |root: &Path| -> Option<String> {
            let rk = path_norm_key(root);
            detected
                .iter()
                .find(|v| path_norm_key(&v.root) == rk)
                .and_then(|v| v.unc_target.clone())
                .or_else(|| mapped_unc_target(root).map(|(u, _)| u))
                .or_else(|| {
                    let s = root.to_string_lossy();
                    s.starts_with(r"\\").then(|| s.into_owned())
                })
        };

        for manual in &settings.network_volumes {
            let norm = normalize_volume_root(manual);
            if norm.as_os_str().is_empty() {
                continue;
            }
            let rk = path_norm_key(&norm);
            if disabled.contains(&rk) || !seen_roots.insert(rk) {
                continue;
            }
            let unc = unc_for(&norm);
            if let Some(u) = &unc {
                seen_uncs.insert(path_norm_key(Path::new(u)));
            }
            out.push((norm, unc));
        }

        if settings.auto_index_network {
            for vol in detected {
                if vol.kind != VolumeKind::Network {
                    continue;
                }
                let norm = normalize_volume_root(&vol.root);
                let rk = path_norm_key(&norm);
                if disabled.contains(&rk) || seen_roots.contains(&rk) {
                    continue;
                }
                if let Some(unc) = &vol.unc_target {
                    let uk = path_norm_key(Path::new(unc));
                    if seen_uncs.contains(&uk) {
                        continue;
                    }
                    seen_uncs.insert(uk);
                }
                seen_roots.insert(rk);
                out.push((norm, vol.unc_target.clone()));
            }
        }

        out
    }

    /// Reconciles per-network-root [`IndexService`]s with settings and detected drives without
    /// rebuilding unaffected roots or blocking the UI thread.
    pub(crate) fn reconcile_network_indexes(self: &Arc<Self>, reprobe_offline: bool) {
        let reconcile_gen = self.network_reconcile_gen.fetch_add(1, Ordering::AcqRel) + 1;
        let settings = self.settings.read().clone();
        let detected = self.detected_volumes.read().clone();
        let wanted = Self::effective_network_roots(&settings, &detected);
        let skip_build = settings.skip_build_dirs;
        let exclusions = settings.effective_excluded_paths();
        let excluded_names = settings.effective_excluded_names();

        let mut missing = Vec::new();
        {
            let mut active = self.network_indexes.write();
            active.retain(|entry| {
                if reprobe_offline && !entry.online {
                    return false;
                }
                wanted.iter().any(|(r, unc)| {
                    path_norm_key(&entry.root) == path_norm_key(r)
                        && entry.unc_target.as_deref().map(str::to_ascii_lowercase)
                            == unc.as_deref().map(str::to_ascii_lowercase)
                        && entry.skip_build_dirs == skip_build
                        && entry.exclusions == exclusions
                        && entry.excluded_names == excluded_names
                })
            });

            for (root, unc) in wanted {
                let exists = active
                    .iter()
                    .any(|e| path_norm_key(&e.root) == path_norm_key(&root));
                if !exists {
                    missing.push((root, unc));
                }
            }
            drop(active);
        }

        if missing.is_empty() {
            let _ = self.ui_tx.send(UiEvent::IndexChanged);
            return;
        }

        for (root, unc_target) in missing {
            let weak = Arc::downgrade(self);
            let exclusions_cloned = exclusions.clone();
            let excluded_names_cloned = excluded_names.clone();
            let _ = std::thread::Builder::new()
                .name("everysearch-net-init".into())
                .spawn(move || {
                    let reachable = is_root_reachable(&root);
                    let Some(state) = weak.upgrade() else {
                        return;
                    };
                    if state.network_reconcile_gen.load(Ordering::Acquire) != reconcile_gen {
                        return;
                    }
                    let hash = net_cache_hash(&root, unc_target.as_deref());
                    let cache = paths::network_index_cache_file(&hash);
                    let opts = IndexOptions {
                        roots: vec![root.clone()],
                        cache,
                        threads: NET_THREADS,
                        thread_init: Arc::new(|| {}),
                        refresh_after: Duration::from_hours(6),
                        journal: None,
                        can_build: Arc::new(can_build_now),
                        skip_build_dirs: skip_build,
                        passive: !reachable,
                        excluded: exclusions_cloned.clone(),
                        excluded_names: excluded_names_cloned.clone(),
                        max_items: Some(NET_MAX_ITEMS),
                        incremental: true,
                    };
                    let tx = state.ui_tx.clone();
                    let svc = Arc::new(IndexService::start(Arc::new(RealFs), opts, move || {
                        let _ = tx.send(UiEvent::IndexChanged);
                    }));
                    {
                        let mut active = state.network_indexes.write();
                        if state.network_reconcile_gen.load(Ordering::Acquire) != reconcile_gen {
                            return;
                        }
                        if !active
                            .iter()
                            .any(|e| path_norm_key(&e.root) == path_norm_key(&root))
                        {
                            active.push(NetworkIndexEntry {
                                root,
                                unc_target,
                                skip_build_dirs: skip_build,
                                exclusions: exclusions_cloned,
                                excluded_names: excluded_names_cloned,
                                online: reachable,
                                service: svc,
                            });
                        }
                    }
                    let _ = state.ui_tx.send(UiEvent::DrivesChanged);
                    let _ = state.ui_tx.send(UiEvent::IndexChanged);
                });
        }
    }

    /// Re-enumerates local and network volumes and reconciles network indexes.
    pub(crate) fn rescan_drives(self: &Arc<Self>, reprobe_offline: bool) {
        let detected = discover_all_volumes();
        *self.detected_volumes.write() = detected;
        self.reconcile_network_indexes(reprobe_offline);
        let _ = self.ui_tx.send(UiEvent::DrivesChanged);
    }

    /// Snapshot of currently detected local & network volumes.
    pub(crate) fn detected_volumes(&self) -> Vec<VolumeInfo> {
        self.detected_volumes.read().clone()
    }

    /// Status list of active/cached network drive index instances.
    pub(crate) fn network_volume_states(&self) -> Vec<NetworkVolumeState> {
        self.network_indexes
            .read()
            .iter()
            .map(|entry| {
                let st = entry.service.status();
                NetworkVolumeState {
                    root: entry.root.clone(),
                    unc_target: entry.unc_target.clone(),
                    online: entry.online,
                    count: st.count,
                    scanning: st.scanning,
                }
            })
            .collect()
    }

    /// Combined status across local volumes and all mounted network shares.
    pub(crate) fn index_status(&self) -> CombinedIndexStatus {
        let local = Arc::clone(&self.local_index.read()).status();
        let mut total_count = local.count;
        let mut total_scan = local.scanning;
        let mut net_total = 0usize;
        let mut net_online = 0usize;
        let mut net_offline = 0usize;

        for entry in self.network_indexes.read().iter() {
            net_total += 1;
            if entry.online {
                net_online += 1;
            } else {
                net_offline += 1;
            }
            let st = entry.service.status();
            if let Some(c) = st.count {
                total_count = Some(total_count.unwrap_or(0) + c);
            }
            if let Some(s) = st.scanning {
                total_scan = Some(total_scan.unwrap_or(0) + s);
            }
        }

        CombinedIndexStatus {
            count: total_count,
            scanning: total_scan,
            live: local.live,
            network_total: net_total,
            network_online: net_online,
            network_offline: net_offline,
        }
    }

    /// Full-set parallel search across local and network indexes, merged cleanly.
    #[expect(clippy::too_many_arguments, reason = "forwards query pipeline options")]
    pub(crate) fn search_all(
        &self,
        query: &str,
        clock: Clock,
        modifiers: QueryModifiers,
        or_prec: OrPrecedence,
        macros: &HashMap<String, String>,
        sort: SortSpec,
        show_hidden: bool,
        cancel: &AtomicBool,
    ) -> MultiResultSet {
        let local = Arc::clone(&self.local_index.read());
        let nets: Vec<Arc<IndexService>> = self
            .network_indexes
            .read()
            .iter()
            .map(|e| Arc::clone(&e.service))
            .collect();

        let mut sources: Vec<(Option<Arc<everysearch_engine::Index>>, ResultSet)> =
            Vec::with_capacity(1 + nets.len());

        let local_snap = local.snapshot_index();
        let local_res = local
            .search_all(query, clock, modifiers, or_prec, macros, sort, show_hidden, cancel)
            .unwrap_or_default();
        sources.push((local_snap, local_res));

        for svc in nets {
            if cancel.load(Ordering::Relaxed) {
                break;
            }
            let snap = svc.snapshot_index();
            let res = svc
                .search_all(query, clock, modifiers, or_prec, macros, sort, show_hidden, cancel)
                .unwrap_or_default();
            sources.push((snap, res));
        }

        MultiResultSet::from_sources(sources, sort)
    }

    /// Quick top-N search across local and network indexes for Quick Launcher.
    pub(crate) fn search_until(
        &self,
        query: &str,
        clock: Clock,
        mode: NameMatch,
        limit: usize,
        show_hidden: bool,
        cancel: &AtomicBool,
    ) -> Vec<IndexHit> {
        let local = Arc::clone(&self.local_index.read());
        let nets: Vec<Arc<IndexService>> = self
            .network_indexes
            .read()
            .iter()
            .map(|e| Arc::clone(&e.service))
            .collect();

        let mut hits = local
            .search_until(query, clock, mode, limit, show_hidden, cancel)
            .unwrap_or_default();
        for svc in nets {
            if cancel.load(Ordering::Relaxed) {
                break;
            }
            if let Some(more) = svc.search_until(query, clock, mode, limit, show_hidden, cancel) {
                hits.extend(more);
            }
        }
        hits
    }

    /// Rebuilds local index and all online network indexes (re-probing offline ones).
    pub(crate) fn rebuild_all(self: &Arc<Self>) {
        self.clear_dir_size_cache();
        Arc::clone(&self.local_index.read()).rebuild();
        let online_nets: Vec<Arc<IndexService>> = self
            .network_indexes
            .read()
            .iter()
            .filter(|e| e.online)
            .map(|e| Arc::clone(&e.service))
            .collect();
        for svc in online_nets {
            svc.rebuild();
        }
        self.rescan_drives(true);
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

    /// Saves updated settings to disk and hot-reloads affected local / network index services.
    pub(crate) fn update_settings(self: &Arc<Self>, next: Settings) {
        let (reload_local, reload_net, saved) = {
            let mut cur = self.settings.write();
            let excl_changed = cur.enable_exclusions != next.enable_exclusions
                || cur.exclusions != next.exclusions
                || cur.excluded_names != next.excluded_names
                || cur.skip_build_dirs != next.skip_build_dirs;
            let local_changed = cur.volumes != next.volumes || excl_changed;
            let net_changed = cur.auto_index_network != next.auto_index_network
                || cur.network_volumes != next.network_volumes
                || cur.disabled_network_volumes != next.disabled_network_volumes
                || excl_changed;
            *cur = next;
            cur.save_default();
            (local_changed, net_changed, cur.clone())
        };
        if reload_local {
            let fresh = Self::start_local_index(&saved, &self.ui_tx);
            *self.local_index.write() = fresh;
            self.clear_dir_size_cache();
            let _ = self.ui_tx.send(UiEvent::IndexChanged);
        }
        if reload_net {
            self.reconcile_network_indexes(false);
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

    fn child_dir_sizes_any(
        &self,
        parent: &Path,
        cancel: &AtomicBool,
    ) -> Option<Vec<(String, everysearch_engine::dirsize::DirSize)>> {
        let local = Arc::clone(&self.local_index.read());
        if let Some(children) = local.child_dir_sizes(parent, cancel) {
            return Some(children);
        }
        let nets: Vec<Arc<IndexService>> = self
            .network_indexes
            .read()
            .iter()
            .map(|e| Arc::clone(&e.service))
            .collect();
        for svc in nets {
            if let Some(children) = svc.child_dir_sizes(parent, cancel) {
                return Some(children);
            }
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

fn path_norm_key(p: &Path) -> String {
    normalize_volume_root(p)
        .to_string_lossy()
        .to_ascii_lowercase()
}

fn net_cache_hash(root: &Path, unc: Option<&str>) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in path_norm_key(root).as_bytes() {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    if let Some(u) = unc {
        h ^= u64::from(b'|');
        h = h.wrapping_mul(0x0100_0000_01b3);
        for b in u.to_ascii_lowercase().as_bytes() {
            h ^= u64::from(*b);
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
    }
    format!("{h:016x}")
}

fn spawn_drive_watcher(state: &Arc<AppState>) {
    let weak = Arc::downgrade(state);
    let _ = std::thread::Builder::new()
        .name("everysearch-drive-watch".into())
        .spawn(move || {
            let mut prev_mask = logical_drive_mask();
            loop {
                std::thread::sleep(Duration::from_secs(15));
                let Some(st) = weak.upgrade() else {
                    break;
                };
                let mask = logical_drive_mask();
                if mask != prev_mask {
                    prev_mask = mask;
                    st.rescan_drives(false);
                }
            }
        });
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
                    && let Some(children) = state.child_dir_sizes_any(parent, &cancel)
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
                // Avoid walking unindexed SMB/NAS shares on table scroll.
                if !is_network_path(&dir)
                    && let Some(sz) = dir_size(&RealFs, &dir, &cancel)
                {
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
        if let Some(children) = state.child_dir_sizes_any(path, &AtomicBool::new(false)) {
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
            PreviewData::Metadata(PreviewNote::EmptyFolder)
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
        return PreviewData::Metadata(PreviewNote::CannotOpen);
    };
    let mut buf = vec![0u8; MAX_PREVIEW_BYTES];
    let n = file.read(&mut buf).unwrap_or(0);
    buf.truncate(n);
    if buf.is_empty() {
        return PreviewData::Metadata(PreviewNote::EmptyFile);
    }
    let probe = &buf[..buf.len().min(8192)];
    if probe.contains(&0) {
        return PreviewData::Metadata(PreviewNote::Binary(n));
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
