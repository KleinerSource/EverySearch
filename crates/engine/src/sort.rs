//! Full-set result representation and parallel columnar sorting for Everything-style tables.
//!
//! Instead of cloning millions of `PathBuf`s, [`ResultSet`] stores compact `u32` references
//! (4 bytes per match: bit 31 = 0 for a base `Index` node ID, bit 31 = 1 for an index into
//! `overlay_hits`) and resolves full paths/metadata only for the visible viewport rows.

use std::cmp::Ordering;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rayon::prelude::*;
use serde::{Deserialize, Serialize};

const PAR_SORT_THRESHOLD: usize = 16_384;

use crate::index::{FLAG_DIR, Index, NO_PARENT, is_cloud_file};

/// Bit 31 set on a packed item reference means the lower 31 bits index `overlay_hits`.
pub const OVERLAY_BIT: u32 = 1 << 31;

/// Sortable columns in the main window and CLI.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SortColumn {
    /// Filename (case-insensitive, natural number ordering optional).
    #[default]
    Name,
    /// Parent directory path.
    Path,
    /// File extension (empty for folders).
    Extension,
    /// Byte size (folders treated as 0).
    Size,
    /// Last modification timestamp.
    DateModified,
    /// Match relevance score (used by Quick Launcher).
    Relevance,
}

/// Sort direction.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SortOrder {
    /// Ascending (`A -> Z`, `0 -> N`, oldest -> newest).
    #[default]
    Asc,
    /// Descending (`Z -> A`, `N -> 0`, newest -> oldest).
    Desc,
}

impl SortOrder {
    /// Flips Ascending <-> Descending.
    #[must_use]
    pub const fn toggled(self) -> Self {
        match self {
            Self::Asc => Self::Desc,
            Self::Desc => Self::Asc,
        }
    }
}

/// Full sort specification.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SortSpec {
    /// Column to sort by.
    pub column: SortColumn,
    /// Ascending or descending.
    pub order: SortOrder,
    /// Keep folders grouped ahead of files (or together when false).
    pub dirs_first: bool,
}

impl Default for SortSpec {
    fn default() -> Self {
        Self {
            column: SortColumn::Name,
            order: SortOrder::Asc,
            dirs_first: true,
        }
    }
}

/// Compact overlay entry included in a [`ResultSet`].
#[derive(Clone, Debug)]
pub struct OverlayHit {
    /// Full path.
    pub path: PathBuf,
    /// File or folder name.
    pub name: String,
    /// Parent directory display string.
    pub parent: String,
    /// Lowercase extension (empty for folders).
    pub ext: String,
    /// Folder flag.
    pub is_dir: bool,
    /// Byte size.
    pub size: u64,
    /// Modification Unix seconds (0 if unknown).
    pub modified: u32,
    /// Compact attribute bits.
    pub attrs: u8,
    /// Cloud placeholder flag.
    pub cloud: bool,
}

/// Resolved row materialized on demand for visible UI rows or CLI export.
#[derive(Clone, Debug)]
pub struct ResolvedItem {
    /// Full path.
    pub path: PathBuf,
    /// Leaf filename (or root drive).
    pub name: String,
    /// Parent folder string.
    pub parent: String,
    /// Lowercase extension (empty for folders).
    pub extension: String,
    /// Whether this item is a directory.
    pub is_dir: bool,
    /// Byte size (0 for folders).
    pub size: u64,
    /// Modification time.
    pub modified: Option<SystemTime>,
    /// Compact attribute bits (`ATTR_BIT_*`).
    pub attrs: u8,
    /// Cloud placeholder flag.
    pub cloud: bool,
}

/// Full-set query result backed by packed 4-byte item references.
#[derive(Clone, Debug)]
pub struct ResultSet {
    /// Packed `u32` IDs (bit 31 = 0: base index node ID; bit 31 = 1: overlay hit index).
    pub items: Arc<[u32]>,
    /// Overlay items referenced by `items` with `OVERLAY_BIT` set.
    pub overlay_hits: Arc<[OverlayHit]>,
    /// Number of files in `items`.
    pub file_count: usize,
    /// Number of folders in `items`.
    pub dir_count: usize,
    /// Query + sort duration.
    pub elapsed: Duration,
    /// True if cancelled early.
    pub cancelled: bool,
}

impl Default for ResultSet {
    fn default() -> Self {
        Self {
            items: Arc::from([]),
            overlay_hits: Arc::from([]),
            file_count: 0,
            dir_count: 0,
            elapsed: Duration::ZERO,
            cancelled: false,
        }
    }
}

impl ResultSet {
    /// Total matched items (files + folders).
    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// True if zero matches.
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Materializes a single row for rendering or export.
    pub fn resolve_row(&self, index: Option<&Index>, row: usize) -> Option<ResolvedItem> {
        let &packed = self.items.get(row)?;
        if packed & OVERLAY_BIT != 0 {
            let ov = self.overlay_hits.get((packed & !OVERLAY_BIT) as usize)?;
            return Some(ResolvedItem {
                path: ov.path.clone(),
                name: ov.name.clone(),
                parent: ov.parent.clone(),
                extension: ov.ext.clone(),
                is_dir: ov.is_dir,
                size: ov.size,
                modified: (ov.modified != 0)
                    .then(|| UNIX_EPOCH + Duration::from_secs(u64::from(ov.modified))),
                attrs: ov.attrs,
                cloud: ov.cloud,
            });
        }
        let idx = index?;
        let id = packed;
        let flags = idx.flags_of(id as usize)?;
        let is_dir = flags & FLAG_DIR != 0;
        let path = idx.path_of(id);
        let name = idx.name_of(id as usize).to_owned();
        let parent = path
            .parent()
            .map_or_else(String::new, |p| p.to_string_lossy().into_owned());
        let extension = if is_dir {
            String::new()
        } else {
            ext_of_name(&name).to_ascii_lowercase()
        };
        let secs = idx.mtime_of(id as usize);
        Some(ResolvedItem {
            path,
            name,
            parent,
            extension,
            is_dir,
            size: idx.size(id as usize),
            modified: (secs != 0).then(|| UNIX_EPOCH + Duration::from_secs(u64::from(secs))),
            attrs: idx.attr_of(id as usize),
            cloud: is_cloud_file(flags),
        })
    }

    /// Re-sorts the existing result IDs by a new [`SortSpec`] without re-scanning the index.
    #[must_use]
    pub fn resort(&self, index: Option<&Index>, sort: SortSpec) -> Self {
        let t0 = std::time::Instant::now();
        let mut items = self.items.to_vec();
        sort_packed_ids(index, &self.overlay_hits, &mut items, sort);
        Self {
            items: Arc::from(items),
            overlay_hits: Arc::clone(&self.overlay_hits),
            file_count: self.file_count,
            dir_count: self.dir_count,
            elapsed: t0.elapsed(),
            cancelled: false,
        }
    }
}

/// Extracts extension slice (without leading dot, ignoring dotfiles like `.gitignore`).
pub(crate) fn ext_of_name(name: &str) -> &str {
    match name.rfind('.') {
        Some(at) if at > 0 => &name[at + 1..],
        _ => "",
    }
}

fn packed_is_dir(index: Option<&Index>, overlay_hits: &[OverlayHit], packed: u32) -> bool {
    if packed & OVERLAY_BIT != 0 {
        overlay_hits
            .get((packed & !OVERLAY_BIT) as usize)
            .is_some_and(|h| h.is_dir)
    } else if let Some(idx) = index {
        idx.is_dir_of(packed as usize)
    } else {
        false
    }
}

fn packed_name<'a>(
    index: Option<&'a Index>,
    overlay_hits: &'a [OverlayHit],
    packed: u32,
) -> &'a str {
    if packed & OVERLAY_BIT != 0 {
        overlay_hits
            .get((packed & !OVERLAY_BIT) as usize)
            .map_or("", |h| h.name.as_str())
    } else if let Some(idx) = index {
        idx.name_of(packed as usize)
    } else {
        ""
    }
}

fn packed_size(index: Option<&Index>, overlay_hits: &[OverlayHit], packed: u32) -> u64 {
    if packed & OVERLAY_BIT != 0 {
        overlay_hits
            .get((packed & !OVERLAY_BIT) as usize)
            .map_or(0, |h| h.size)
    } else if let Some(idx) = index {
        idx.size(packed as usize)
    } else {
        0
    }
}

fn packed_mtime(index: Option<&Index>, overlay_hits: &[OverlayHit], packed: u32) -> u32 {
    if packed & OVERLAY_BIT != 0 {
        overlay_hits
            .get((packed & !OVERLAY_BIT) as usize)
            .map_or(0, |h| h.modified)
    } else if let Some(idx) = index {
        idx.mtime_of(packed as usize)
    } else {
        0
    }
}

fn build_parent_cache(
    index: Option<&Index>,
    ids: &[u32],
    cancel: Option<&AtomicBool>,
) -> Option<HashMap<u32, String>> {
    let mut parent_cache: HashMap<u32, String> = HashMap::new();
    if let Some(idx) = index {
        for (i, &packed) in ids.iter().enumerate() {
            if i.trailing_zeros() >= 14 && cancel.is_some_and(|c| c.load(AtomicOrdering::Relaxed)) {
                return None;
            }
            if packed & OVERLAY_BIT == 0 {
                let p = idx.parent_of(packed as usize);
                if p != NO_PARENT && !parent_cache.contains_key(&p) {
                    let s = idx.path_of(p).to_string_lossy().to_lowercase();
                    parent_cache.insert(p, s);
                }
            }
        }
    }
    Some(parent_cache)
}

fn packed_parent<'a>(
    index: Option<&'a Index>,
    overlay_hits: &'a [OverlayHit],
    parent_cache: &'a HashMap<u32, String>,
    packed: u32,
) -> &'a str {
    if packed & OVERLAY_BIT != 0 {
        overlay_hits
            .get((packed & !OVERLAY_BIT) as usize)
            .map_or("", |h| h.parent.as_str())
    } else if let Some(idx) = index {
        let p = idx.parent_of(packed as usize);
        if p == NO_PARENT {
            ""
        } else {
            parent_cache.get(&p).map_or("", String::as_str)
        }
    } else {
        ""
    }
}

/// Multi-source query result merging a local [`Index`] and isolated network drive [`Index`]
/// sources cleanly behind a single virtualized row namespace.
#[derive(Clone, Debug, Default)]
pub struct MultiResultSet {
    sources: Arc<[(Option<Arc<Index>>, ResultSet)]>,
    merged: Option<Arc<[u64]>>,
    /// Total matched files across all sources.
    pub file_count: usize,
    /// Total matched folders across all sources.
    pub dir_count: usize,
    /// Aggregate query and merge duration.
    pub elapsed: Duration,
    /// True if any source query was cancelled early.
    pub cancelled: bool,
}

fn collect_parent_caches(
    sources: &[(Option<Arc<Index>>, ResultSet)],
    sort: SortSpec,
    cancel: Option<&AtomicBool>,
) -> Option<Vec<HashMap<u32, String>>> {
    if sort.column != SortColumn::Path {
        return Some(Vec::new());
    }
    let mut caches = Vec::with_capacity(sources.len());
    for (idx, rs) in sources {
        caches.push(build_parent_cache(idx.as_deref(), &rs.items, cancel)?);
    }
    Some(caches)
}

impl MultiResultSet {
    /// Merges already-sorted `(snapshot, ResultSet)` pairs into a single unified result set.
    pub fn from_sources(sources: Vec<(Option<Arc<Index>>, ResultSet)>, sort: SortSpec) -> Self {
        Self::from_sources_cancel(sources, sort, None)
    }

    /// Merges already-sorted `(snapshot, ResultSet)` pairs with periodic cancellation support.
    pub fn from_sources_cancel(
        sources: Vec<(Option<Arc<Index>>, ResultSet)>,
        sort: SortSpec,
        cancel: Option<&AtomicBool>,
    ) -> Self {
        let t0 = std::time::Instant::now();
        let mut non_empty = Vec::new();
        let mut file_count = 0usize;
        let mut dir_count = 0usize;
        let mut query_elapsed = Duration::ZERO;
        let mut cancelled = false;

        for (idx, rs) in sources {
            file_count += rs.file_count;
            dir_count += rs.dir_count;
            query_elapsed = query_elapsed.max(rs.elapsed);
            cancelled |= rs.cancelled;
            if !rs.is_empty() {
                non_empty.push((idx, rs));
            }
        }

        if cancelled || cancel.is_some_and(|c| c.load(AtomicOrdering::Relaxed)) {
            return Self {
                elapsed: query_elapsed + t0.elapsed(),
                cancelled: true,
                ..Self::default()
            };
        }

        if non_empty.len() <= 1 {
            return Self {
                sources: Arc::from(non_empty),
                merged: None,
                file_count,
                dir_count,
                elapsed: query_elapsed + t0.elapsed(),
                cancelled: false,
            };
        }

        let total: usize = non_empty.iter().map(|(_, rs)| rs.len()).sum();
        let Some(parent_caches) = collect_parent_caches(&non_empty, sort, cancel) else {
            return Self {
                elapsed: query_elapsed + t0.elapsed(),
                cancelled: true,
                ..Self::default()
            };
        };

        let mut heads = vec![0usize; non_empty.len()];
        let mut active: Vec<usize> = (0..non_empty.len()).collect();
        let mut merged = Vec::with_capacity(total);

        while active.len() > 1 {
            if merged.len().trailing_zeros() >= 12
                && cancel.is_some_and(|c| c.load(AtomicOrdering::Relaxed))
            {
                return Self {
                    elapsed: query_elapsed + t0.elapsed(),
                    cancelled: true,
                    ..Self::default()
                };
            }
            let mut best_pos = 0usize;
            for pos in 1..active.len() {
                let prev_i = active[best_pos];
                let src_i = active[pos];
                let ord = cmp_source_entries(
                    &non_empty[prev_i],
                    parent_caches.get(prev_i),
                    non_empty[prev_i].1.items[heads[prev_i]],
                    &non_empty[src_i],
                    parent_caches.get(src_i),
                    non_empty[src_i].1.items[heads[src_i]],
                    sort,
                );
                if ord == Ordering::Greater {
                    best_pos = pos;
                }
            }
            let winner = active[best_pos];
            let row = heads[winner];
            heads[winner] += 1;
            let packed_ref = ((winner as u64) << 32) | u64::from(row as u32);
            merged.push(packed_ref);
            if heads[winner] >= non_empty[winner].1.items.len() {
                active.swap_remove(best_pos);
            }
        }

        if let Some(&last) = active.first() {
            if cancel.is_some_and(|c| c.load(AtomicOrdering::Relaxed)) {
                return Self {
                    elapsed: query_elapsed + t0.elapsed(),
                    cancelled: true,
                    ..Self::default()
                };
            }
            let start = heads[last];
            let end = non_empty[last].1.items.len();
            merged.extend((start..end).map(|r| ((last as u64) << 32) | u64::from(r as u32)));
        }

        Self {
            sources: Arc::from(non_empty),
            merged: Some(Arc::from(merged)),
            file_count,
            dir_count,
            elapsed: query_elapsed + t0.elapsed(),
            cancelled: false,
        }
    }

    /// Total matched items across all sources.
    pub fn len(&self) -> usize {
        match &self.merged {
            Some(m) => m.len(),
            None => self.sources.first().map_or(0, |(_, rs)| rs.len()),
        }
    }

    /// True if zero matches across all sources.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Materializes row `row` on demand from its backing source index.
    pub fn resolve_row(&self, row: usize) -> Option<ResolvedItem> {
        match &self.merged {
            None => {
                let (idx, rs) = self.sources.first()?;
                rs.resolve_row(idx.as_deref(), row)
            }
            Some(m) => {
                let packed = *m.get(row)?;
                let src_i = (packed >> 32) as usize;
                let src_row = (packed & 0xFFFF_FFFF) as usize;
                let (idx, rs) = self.sources.get(src_i)?;
                rs.resolve_row(idx.as_deref(), src_row)
            }
        }
    }

    /// Re-sorts all sources and re-merges without re-scanning indexes.
    #[must_use]
    pub fn resort(&self, sort: SortSpec) -> Self {
        let resorted: Vec<(Option<Arc<Index>>, ResultSet)> = self
            .sources
            .iter()
            .map(|(idx, rs)| (idx.clone(), rs.resort(idx.as_deref(), sort)))
            .collect();
        Self::from_sources(resorted, sort)
    }
}

fn cmp_source_entries(
    a_src: &(Option<Arc<Index>>, ResultSet),
    a_parents: Option<&HashMap<u32, String>>,
    a: u32,
    b_src: &(Option<Arc<Index>>, ResultSet),
    b_parents: Option<&HashMap<u32, String>>,
    b: u32,
    sort: SortSpec,
) -> Ordering {
    let a_idx = a_src.0.as_deref();
    let a_ov = &a_src.1.overlay_hits;
    let b_idx = b_src.0.as_deref();
    let b_ov = &b_src.1.overlay_hits;

    if sort.dirs_first {
        let dir_ord = packed_is_dir(b_idx, b_ov, b).cmp(&packed_is_dir(a_idx, a_ov, a));
        if dir_ord != Ordering::Equal {
            return dir_ord;
        }
    }

    let apply_order = |ord: Ordering| -> Ordering {
        match sort.order {
            SortOrder::Asc => ord,
            SortOrder::Desc => ord.reverse(),
        }
    };

    let name_a = packed_name(a_idx, a_ov, a);
    let name_b = packed_name(b_idx, b_ov, b);

    match sort.column {
        SortColumn::Name | SortColumn::Relevance => apply_order(cmp_name_fast(name_a, name_b)),
        SortColumn::Extension => {
            let ea = if packed_is_dir(a_idx, a_ov, a) {
                ""
            } else {
                ext_of_name(name_a)
            };
            let eb = if packed_is_dir(b_idx, b_ov, b) {
                ""
            } else {
                ext_of_name(name_b)
            };
            apply_order(cmp_name_fast(ea, eb).then_with(|| cmp_name_fast(name_a, name_b)))
        }
        SortColumn::Size => apply_order(
            packed_size(a_idx, a_ov, a).cmp(&packed_size(b_idx, b_ov, b)),
        )
        .then_with(|| cmp_name_fast(name_a, name_b)),
        SortColumn::DateModified => apply_order(
            packed_mtime(a_idx, a_ov, a).cmp(&packed_mtime(b_idx, b_ov, b)),
        )
        .then_with(|| cmp_name_fast(name_a, name_b)),
        SortColumn::Path => {
            let pa = a_parents.map_or("", |c| packed_parent(a_idx, a_ov, c, a));
            let pb = b_parents.map_or("", |c| packed_parent(b_idx, b_ov, c, b));
            apply_order(cmp_name_fast(pa, pb).then_with(|| cmp_name_fast(name_a, name_b)))
        }
    }
}

/// Fast ASCII case-insensitive comparison with exact UTF-8 tie-breaker (zero heap allocations).
pub(crate) fn cmp_name_fast(a: &str, b: &str) -> Ordering {
    if a.is_ascii() && b.is_ascii() {
        for (&ba, &bb) in a.as_bytes().iter().zip(b.as_bytes()) {
            let cmp = ba.to_ascii_lowercase().cmp(&bb.to_ascii_lowercase());
            if cmp != Ordering::Equal {
                return cmp;
            }
        }
        return a.len().cmp(&b.len()).then_with(|| a.cmp(b));
    }
    a.chars()
        .flat_map(char::to_lowercase)
        .cmp(b.chars().flat_map(char::to_lowercase))
        .then_with(|| a.cmp(b))
}

/// Compares two packed IDs from a single `(index, overlay_hits)` pair under `sort`.
#[inline]
pub(crate) fn cmp_packed_ids(
    index: Option<&Index>,
    overlay_hits: &[OverlayHit],
    a: u32,
    b: u32,
    sort: SortSpec,
    cmp_parents: impl FnOnce() -> Ordering,
) -> Ordering {
    if sort.dirs_first {
        let dir_ord =
            packed_is_dir(index, overlay_hits, b).cmp(&packed_is_dir(index, overlay_hits, a));
        if dir_ord != Ordering::Equal {
            return dir_ord;
        }
    }

    let apply_order = |ord: Ordering| -> Ordering {
        match sort.order {
            SortOrder::Asc => ord,
            SortOrder::Desc => ord.reverse(),
        }
    };

    let name_a = packed_name(index, overlay_hits, a);
    let name_b = packed_name(index, overlay_hits, b);

    match sort.column {
        SortColumn::Name | SortColumn::Relevance => apply_order(cmp_name_fast(name_a, name_b)),
        SortColumn::Extension => {
            let ea = if packed_is_dir(index, overlay_hits, a) {
                ""
            } else {
                ext_of_name(name_a)
            };
            let eb = if packed_is_dir(index, overlay_hits, b) {
                ""
            } else {
                ext_of_name(name_b)
            };
            apply_order(cmp_name_fast(ea, eb).then_with(|| cmp_name_fast(name_a, name_b)))
        }
        SortColumn::Size => apply_order(
            packed_size(index, overlay_hits, a).cmp(&packed_size(index, overlay_hits, b)),
        )
        .then_with(|| cmp_name_fast(name_a, name_b)),
        SortColumn::DateModified => apply_order(
            packed_mtime(index, overlay_hits, a).cmp(&packed_mtime(index, overlay_hits, b)),
        )
        .then_with(|| cmp_name_fast(name_a, name_b)),
        SortColumn::Path => apply_order(cmp_parents().then_with(|| cmp_name_fast(name_a, name_b))),
    }
}

fn sort_slice<F>(ids: &mut [u32], cmp: F)
where
    F: Fn(&u32, &u32) -> Ordering + Sync,
{
    if ids.len() < PAR_SORT_THRESHOLD {
        ids.sort_unstable_by(|a, b| cmp(a, b));
    } else if let Some(pool) = crate::index::scan_pool() {
        pool.install(|| ids.par_sort_unstable_by(|a, b| cmp(a, b)));
    } else {
        ids.par_sort_unstable_by(|a, b| cmp(a, b));
    }
}

/// Sorts packed IDs directly against the index's columnar arrays, using `scan_pool` only when
/// `ids.len() >= PAR_SORT_THRESHOLD`.
pub fn sort_packed_ids(
    index: Option<&Index>,
    overlay_hits: &[OverlayHit],
    ids: &mut [u32],
    sort: SortSpec,
) {
    if ids.len() <= 1 {
        return;
    }

    if sort.column == SortColumn::Path {
        // Precompute parent path strings once per unique parent ID so millions of sibling
        // files do not re-walk parent chains during sorting.
        let parent_cache = build_parent_cache(index, ids, None).unwrap_or_default();
        sort_slice(ids, |&a, &b| {
            cmp_packed_ids(index, overlay_hits, a, b, sort, || {
                cmp_name_fast(
                    packed_parent(index, overlay_hits, &parent_cache, a),
                    packed_parent(index, overlay_hits, &parent_cache, b),
                )
            })
        });
    } else {
        sort_slice(ids, |&a, &b| {
            cmp_packed_ids(index, overlay_hits, a, b, sort, || Ordering::Equal)
        });
    }
}

/// Builds a compact [`OverlayHit`] from a path and `Seen` info.
pub(crate) fn make_overlay_hit(path: &Path, is_dir: bool, size: u64, modified: u32, attrs: u8, cloud: bool) -> OverlayHit {
    let name = path
        .file_name()
        .map_or_else(|| path.to_string_lossy().into_owned(), |n| n.to_string_lossy().into_owned());
    let parent = path
        .parent()
        .map_or_else(String::new, |p| p.to_string_lossy().into_owned());
    let ext = if is_dir {
        String::new()
    } else {
        ext_of_name(&name).to_ascii_lowercase()
    };
    OverlayHit {
        path: path.to_path_buf(),
        name,
        parent,
        ext,
        is_dir,
        size,
        modified,
        attrs,
        cloud,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;

    use super::{MultiResultSet, SortColumn, SortOrder, SortSpec};
    use crate::fs::RealFs;
    use crate::index::{AllSearchOpts, BuildProgress, Index};
    use crate::query::{OrPrecedence, ParsedQuery, QueryModifiers};
    use crate::index_query::Clock;

    fn build_temp_index(files: &[(&str, usize)]) -> (tempfile::TempDir, Arc<Index>) {
        let dir = tempfile::tempdir().unwrap();
        for (name, bytes) in files {
            std::fs::write(dir.path().join(name), vec![b'x'; *bytes]).unwrap();
        }
        let progress = BuildProgress::default();
        let cancel = AtomicBool::new(false);
        let idx = Index::build(
            &RealFs,
            &[dir.path().to_path_buf()],
            1,
            &cancel,
            &progress,
            &|| {},
            false,
        );
        (dir, Arc::new(idx))
    }

    #[test]
    fn multi_result_set_merges_and_resorts_across_sources() {
        let (_d1, i1) = build_temp_index(&[("alpha.rs", 10), ("gamma.txt", 300)]);
        let (_d2, i2) = build_temp_index(&[("beta.md", 2000), ("delta.rs", 50)]);
        let clock = Clock {
            now: 1_700_000_000,
            utc_offset: 0,
        };
        let parsed = ParsedQuery::parse(
            "file:",
            clock,
            QueryModifiers::default(),
            OrPrecedence::OrTighter,
            &HashMap::new(),
        );
        let sort_name = SortSpec {
            column: SortColumn::Name,
            order: SortOrder::Asc,
            dirs_first: true,
        };
        let opts = AllSearchOpts {
            show_hidden: false,
            threads: 1,
            sort: sort_name,
            within: None,
            overlay: None,
            cancel: None,
        };
        let r1 = i1.search_all(&parsed, &opts);
        let r2 = i2.search_all(&parsed, &opts);
        let merged = MultiResultSet::from_sources(
            vec![(Some(Arc::clone(&i1)), r1), (Some(Arc::clone(&i2)), r2)],
            sort_name,
        );
        assert_eq!(merged.len(), 4);
        let names: Vec<String> = (0..merged.len())
            .map(|row| merged.resolve_row(row).unwrap().name)
            .collect();
        assert_eq!(names, vec!["alpha.rs", "beta.md", "delta.rs", "gamma.txt"]);

        let by_size_desc = merged.resort(SortSpec {
            column: SortColumn::Size,
            order: SortOrder::Desc,
            dirs_first: true,
        });
        let sized: Vec<String> = (0..by_size_desc.len())
            .map(|row| by_size_desc.resolve_row(row).unwrap().name)
            .collect();
        assert_eq!(sized, vec!["beta.md", "gamma.txt", "delta.rs", "alpha.rs"]);
    }

    #[test]
    fn cmp_name_fast_handles_ascii_and_unicode_case_insensitively() {
        use std::cmp::Ordering;

        use super::cmp_name_fast;

        assert_eq!(cmp_name_fast("alpha.txt", "BETA.TXT"), Ordering::Less);
        assert_eq!(cmp_name_fast("Alpha.txt", "alpha.txt"), Ordering::Less);
        assert_eq!(cmp_name_fast("alpha.txt", "alpha.txt"), Ordering::Equal);
        assert_eq!(cmp_name_fast("Äpfel.txt", "äpfel.txt"), Ordering::Less);
        assert_eq!(cmp_name_fast("季报告.docx", "季报告.docx"), Ordering::Equal);
        assert_eq!(cmp_name_fast("readme.md", "季报告.docx"), Ordering::Less);
    }

    #[test]
    fn multi_result_set_from_sources_cancel_honors_cancel_and_exhausts_tail() {
        let (_d1, i1) = build_temp_index(&[("a.txt", 1), ("b.txt", 2)]);
        let (_d2, i2) = build_temp_index(&[("c.txt", 3), ("d.txt", 4), ("e.txt", 5)]);
        let clock = Clock {
            now: 1_700_000_000,
            utc_offset: 0,
        };
        let parsed = ParsedQuery::parse(
            "file:",
            clock,
            QueryModifiers::default(),
            OrPrecedence::OrTighter,
            &HashMap::new(),
        );
        let sort = SortSpec {
            column: SortColumn::Name,
            order: SortOrder::Asc,
            dirs_first: true,
        };
        let opts = AllSearchOpts {
            show_hidden: false,
            threads: 1,
            sort,
            within: None,
            overlay: None,
            cancel: None,
        };
        let r1 = i1.search_all(&parsed, &opts);
        let r2 = i2.search_all(&parsed, &opts);

        let merged = MultiResultSet::from_sources_cancel(
            vec![
                (Some(Arc::clone(&i1)), r1.clone()),
                (Some(Arc::clone(&i2)), r2.clone()),
            ],
            sort,
            Some(&AtomicBool::new(false)),
        );
        assert!(!merged.cancelled);
        let names: Vec<String> = (0..merged.len())
            .map(|row| merged.resolve_row(row).unwrap().name)
            .collect();
        assert_eq!(names, vec!["a.txt", "b.txt", "c.txt", "d.txt", "e.txt"]);

        let cancelled = MultiResultSet::from_sources_cancel(
            vec![(Some(Arc::clone(&i1)), r1), (Some(Arc::clone(&i2)), r2)],
            sort,
            Some(&AtomicBool::new(true)),
        );
        assert!(cancelled.cancelled);
    }
}
