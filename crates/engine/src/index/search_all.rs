//! Full-set parallel search and columnar sorting over [`Index`] + [`Overlay`].

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::Instant;

use super::search::{MASK_NON_ASCII, scan_pool};
use super::storage::{PoolEntry, pool_entry};
use super::{FLAG_DIR, FLAG_HIDDEN, Index, NO_PARENT, Overlay};
use crate::query::{ItemView, ParsedQuery, QueryAtom, QueryExpr, TextMatcher};
use crate::sort::{OVERLAY_BIT, OverlayHit, ResultSet, SortSpec, make_overlay_hit, sort_packed_ids};

const CHUNK: usize = 16 * 1024;

/// Options for [`Index::search_all`].
#[derive(Clone, Copy, Debug)]
pub struct AllSearchOpts<'a> {
    /// Include hidden items.
    pub show_hidden: bool,
    /// Maximum worker threads.
    pub threads: usize,
    /// Sort column, direction, and folders-first flag.
    pub sort: SortSpec,
    /// Optional subset of base node IDs to narrow within.
    pub within: Option<&'a [u32]>,
    /// Overlay changes since index build.
    pub overlay: Option<&'a Overlay>,
    /// Optional cancellation flag.
    pub cancel: Option<&'a AtomicBool>,
}

#[derive(Default)]
struct ChunkHits {
    ids: Vec<u32>,
    files: usize,
    dirs: usize,
}

#[derive(Clone, Copy)]
struct FastNeedle {
    need: u32,
    non_ascii: bool,
    pinyin: bool,
}

impl FastNeedle {
    fn from_matcher(t: &TextMatcher) -> Option<Self> {
        if t.modifiers.regex || t.modifiers.match_path || t.raw.contains(['*', '?']) || t.raw.is_empty() {
            return None;
        }
        let mut need = 0u32;
        let mut non_ascii = false;
        for c in t.lower.chars() {
            if c.is_ascii() {
                let bit = match c as u8 {
                    b'a'..=b'z' => 1 << (c as u8 - b'a'),
                    b'0'..=b'9' => 1 << 26,
                    b'.' => 1 << 28,
                    b'_' => 1 << 29,
                    b'-' => 1 << 30,
                    b' ' => 1 << 31,
                    _ => 0,
                };
                need |= bit;
            } else if !c.is_lowercase() && !c.is_uppercase() {
                non_ascii = true;
            }
        }
        Some(Self {
            need,
            non_ascii,
            pinyin: t.modifiers.pinyin,
        })
    }

    fn may_match(self, entry: &PoolEntry<'_>) -> bool {
        let name_ok = if entry.mask & MASK_NON_ASCII != 0 {
            true
        } else {
            !self.non_ascii && (entry.mask & self.need == self.need)
        };
        if name_ok {
            return true;
        }
        if self.pinyin {
            let mut sp = entry.spelled.texts();
            if sp.next().is_some() {
                // Only reject if non-ASCII-only needle cannot match ASCII spellings.
                return !self.non_ascii;
            }
        }
        false
    }
}

fn is_pure_name_expr(expr: &QueryExpr) -> bool {
    match expr {
        QueryExpr::And(v) | QueryExpr::Or(v) => !v.is_empty() && v.iter().all(is_pure_name_expr),
        QueryExpr::Not(inner) => is_pure_name_expr(inner),
        QueryExpr::Atom(QueryAtom::Text(t)) => !t.modifiers.match_path,
        QueryExpr::Empty | QueryExpr::Atom(_) => false,
    }
}

fn expr_uses_empty(expr: &QueryExpr) -> bool {
    match expr {
        QueryExpr::And(v) | QueryExpr::Or(v) => v.iter().any(expr_uses_empty),
        QueryExpr::Not(inner) => expr_uses_empty(inner),
        QueryExpr::Atom(QueryAtom::Empty) => true,
        QueryExpr::Empty | QueryExpr::Atom(_) => false,
    }
}

impl Index {
    /// Searches all matching items across the index + overlay and sorts packed IDs in parallel.
    #[expect(
        clippy::too_many_lines,
        reason = "parallel index + overlay scan, dedup, and packed sorting pipeline"
    )]
    pub fn search_all(&self, query: &ParsedQuery, opts: &AllSearchOpts<'_>) -> ResultSet {
        let started = Instant::now();
        let cancelled = || opts.cancel.is_some_and(|c| c.load(Ordering::Relaxed));
        if self.nodes.is_empty() && opts.overlay.is_none_or(Overlay::is_empty) {
            return ResultSet::default();
        }

        let empty_query = matches!(query.expr, QueryExpr::Empty);
        let has_overlay = opts.overlay.is_some_and(|ov| !ov.is_empty());

        // Precompute positive fast needles for bitwise mask prefiltering.
        let mut positive_texts = Vec::new();
        query.expr.collect_positive_texts(&mut positive_texts);
        let fast_needles: Vec<FastNeedle> = positive_texts
            .iter()
            .filter_map(|t| FastNeedle::from_matcher(t))
            .collect();

        // Distinct-name bitset first pass when expression only depends on filenames.
        let name_bits: Option<Vec<u64>> =
            if !empty_query && opts.within.is_none() && is_pure_name_expr(&query.expr) {
                let Some(bits) = self.match_pool_names(
                    &query.expr,
                    &fast_needles,
                    opts.threads.max(1),
                    &cancelled,
                ) else {
                    return ResultSet {
                        cancelled: true,
                        elapsed: started.elapsed(),
                        ..ResultSet::default()
                    };
                };
                Some(bits)
            } else {
                None
            };

        let has_children_bits: Option<Vec<u64>> = if expr_uses_empty(&query.expr) {
            Some(self.compute_has_children())
        } else {
            None
        };

        let total = opts.within.map_or(self.nodes.len(), <[u32]>::len);
        let threads = opts.threads.max(1).min(total.div_ceil(CHUNK).max(1));
        let next = AtomicUsize::new(0);
        let chunks: parking_lot::Mutex<Vec<ChunkHits>> = parking_lot::Mutex::new(Vec::new());

        let worker = || {
            let mut out = ChunkHits::default();
            loop {
                let start = next.fetch_add(CHUNK, Ordering::Relaxed);
                if start >= total || cancelled() {
                    break;
                }
                let end = (start + CHUNK).min(total);
                self.scan_all_chunk(
                    start..end,
                    query,
                    opts,
                    &fast_needles,
                    name_bits.as_deref(),
                    has_children_bits.as_deref(),
                    has_overlay,
                    &mut out,
                );
            }
            out
        };

        if total > 0 {
            match scan_pool() {
                Some(pool) => pool.scope(|scope| {
                    for _ in 0..threads {
                        scope.spawn(|_| {
                            let c = worker();
                            chunks.lock().push(c);
                        });
                    }
                }),
                None => chunks.lock().push(worker()),
            }
        }

        if cancelled() {
            return ResultSet {
                cancelled: true,
                elapsed: started.elapsed(),
                ..ResultSet::default()
            };
        }

        let chunks = chunks.into_inner();
        let total_base: usize = chunks.iter().map(|c| c.ids.len()).sum();
        let mut items = Vec::with_capacity(total_base);
        let mut file_count = 0usize;
        let mut dir_count = 0usize;
        for c in chunks {
            items.extend(c.ids);
            file_count += c.files;
            dir_count += c.dirs;
        }

        // Merge overlay added items (with OVERLAY_BIT set).
        let mut overlay_hits: Vec<OverlayHit> = Vec::new();
        if let Some(ov) = opts.overlay
            && !ov.added.is_empty()
        {
            for (path, (seen, _)) in &ov.added {
                if (!opts.show_hidden && seen.hidden) || ov.is_removed(path) {
                    continue;
                }
                let hit = make_overlay_hit(
                    path,
                    seen.is_dir,
                    seen.size,
                    u32::try_from(seen.modified).unwrap_or(u32::MAX),
                    seen.attrs,
                    seen.cloud,
                );
                let passes = if empty_query {
                    true
                } else {
                    let full_str = path.to_string_lossy().into_owned();
                    let pkey = path
                        .parent()
                        .map_or_else(String::new, crate::path::key);
                    let depth = u16::try_from(
                        full_str.bytes().filter(|&b| b == b'\\' || b == b'/').count(),
                    )
                    .unwrap_or(u16::MAX);
                    let sp_owned: Vec<String> = if crate::pinyin::has_han(&hit.name) {
                        crate::pinyin::spellings(&hit.name)
                    } else {
                        Vec::new()
                    };
                    let sp_refs: Vec<&str> = sp_owned.iter().map(String::as_str).collect();
                    query.expr.matches_item(&ItemView {
                        name: &hit.name,
                        full_path: &|| full_str.clone(),
                        parent_key: &|| pkey.clone(),
                        depth: &|| depth,
                        is_dir: hit.is_dir,
                        size: hit.size,
                        modified: i64::try_from(seen.modified).unwrap_or(i64::MAX),
                        attrs: hit.attrs,
                        is_empty: &|| !hit.is_dir && hit.size == 0,
                        is_root: path.parent().is_none(),
                        spellings: &sp_refs,
                    })
                };
                if passes {
                    let ov_idx = u32::try_from(overlay_hits.len()).unwrap_or(u32::MAX);
                    if ov_idx < OVERLAY_BIT {
                        if hit.is_dir {
                            dir_count += 1;
                        } else {
                            file_count += 1;
                        }
                        overlay_hits.push(hit);
                        items.push(OVERLAY_BIT | ov_idx);
                    }
                }
            }
        }

        sort_packed_ids(Some(self), &overlay_hits, &mut items, opts.sort);

        ResultSet {
            items: Arc::from(items),
            overlay_hits: Arc::from(overlay_hits),
            file_count,
            dir_count,
            elapsed: started.elapsed(),
            cancelled: false,
        }
    }

    #[expect(clippy::too_many_arguments, reason = "hot inner scan loop parameters")]
    fn scan_all_chunk(
        &self,
        range: std::ops::Range<usize>,
        query: &ParsedQuery,
        opts: &AllSearchOpts<'_>,
        fast_needles: &[FastNeedle],
        name_bits: Option<&[u64]>,
        has_children_bits: Option<&[u64]>,
        has_overlay: bool,
        out: &mut ChunkHits,
    ) {
        let nodes = &*self.nodes;
        let mtimes = &*self.mtimes;
        let attrs = &*self.attrs;
        let sizes = self.sizes();
        let names_pool: &str = &self.names;
        let empty_query = matches!(query.expr, QueryExpr::Empty);
        let overlay = opts.overlay;
        let mut sp_buf: Vec<&str> = Vec::with_capacity(8);

        for k in range {
            let id = match opts.within {
                Some(within) => within[k],
                None => match u32::try_from(k) {
                    Ok(id) => id,
                    Err(_) => break,
                },
            };
            let Some(node) = nodes.get(id as usize) else {
                continue;
            };
            let flags = node.flags();
            if !opts.show_hidden && flags & FLAG_HIDDEN != 0 {
                continue;
            }
            let is_dir = flags & FLAG_DIR != 0;

            let matched = if empty_query {
                true
            } else if let Some(bits) = name_bits {
                let slot = (node.name / 4) as usize;
                bits.get(slot / 64)
                    .is_some_and(|w| (*w & (1u64 << (slot % 64))) != 0)
            } else {
                let Some(entry) = pool_entry(names_pool, node.name as usize) else {
                    continue;
                };
                if !fast_needles.iter().all(|n| n.may_match(&entry)) {
                    continue;
                }
                sp_buf.clear();
                sp_buf.extend(entry.spelled.texts());
                let size = sizes.get(id as usize);
                let modified = i64::from(mtimes[id as usize]);
                let attr = attrs[id as usize];
                let parent_id = node.parent();
                let is_root = parent_id == NO_PARENT;
                let has_kids = has_children_bits.is_some_and(|bits| {
                    let i = id as usize;
                    bits.get(i / 64).is_some_and(|w| (*w & (1u64 << (i % 64))) != 0)
                });
                query.expr.matches_item(&ItemView {
                    name: entry.name,
                    full_path: &|| self.path_of(id).to_string_lossy().into_owned(),
                    parent_key: &|| {
                        if parent_id == NO_PARENT {
                            String::new()
                        } else {
                            crate::path::key(&self.path_of(parent_id))
                        }
                    },
                    depth: &|| self.node_depth(id),
                    is_dir,
                    size,
                    modified,
                    attrs: attr,
                    is_empty: &|| {
                        if is_dir {
                            !has_kids
                        } else {
                            size == 0
                        }
                    },
                    is_root,
                    spellings: &sp_buf,
                })
            };

            if !matched {
                continue;
            }

            if has_overlay && let Some(ov) = overlay {
                let path = self.path_of(id);
                if ov.is_removed(&path) || ov.added.contains_key(&path) {
                    continue;
                }
            }

            if is_dir {
                out.dirs += 1;
            } else {
                out.files += 1;
            }
            out.ids.push(id);
        }
    }

    fn node_depth(&self, mut id: u32) -> u16 {
        let mut depth = 0u16;
        while let Some(node) = self.nodes.get(id as usize) {
            if node.parent() == NO_PARENT {
                break;
            }
            depth = depth.saturating_add(1);
            id = node.parent();
        }
        depth
    }

    fn compute_has_children(&self) -> Vec<u64> {
        let mut bits = vec![0u64; self.nodes.len().div_ceil(64)];
        for node in self.nodes.iter() {
            let p = node.parent();
            if p != NO_PARENT
                && let Some(word) = bits.get_mut(p as usize / 64)
            {
                *word |= 1u64 << (p as usize % 64);
            }
        }
        bits
    }

    /// Evaluates a filename-only AST across each distinct entry in the string pool once.
    fn match_pool_names(
        &self,
        expr: &QueryExpr,
        fast_needles: &[FastNeedle],
        threads: usize,
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> Option<Vec<u64>> {
        let pool: &str = &self.names;
        let pool_len = pool.len();
        let marks: &[u32] = &self.name_marks;
        let bits: Vec<AtomicU64> = (0..(pool_len / 4 + 1).div_ceil(64))
            .map(|_| AtomicU64::new(0))
            .collect();
        let next = AtomicUsize::new(0);

        let worker = || {
            let mut sp_buf: Vec<&str> = Vec::with_capacity(8);
            loop {
                let k = next.fetch_add(1, Ordering::Relaxed);
                if k >= marks.len() || cancelled() {
                    break;
                }
                let end = marks.get(k + 1).map_or(pool_len, |&at| at as usize);
                let mut at = marks[k] as usize;
                let mut pending = (usize::MAX, 0u64);
                while at < end {
                    let Some(entry) = pool_entry(pool, at) else {
                        break;
                    };
                    if fast_needles.iter().all(|n| n.may_match(&entry)) {
                        sp_buf.clear();
                        sp_buf.extend(entry.spelled.texts());
                        let ok = expr.matches_item(&ItemView {
                            name: entry.name,
                            full_path: &|| entry.name.to_owned(),
                            parent_key: &String::new,
                            depth: &|| 0,
                            is_dir: false,
                            size: 0,
                            modified: 0,
                            attrs: 0,
                            is_empty: &|| false,
                            is_root: false,
                            spellings: &sp_buf,
                        });
                        if ok {
                            let slot = at / 4;
                            if slot / 64 != pending.0 {
                                if pending.1 != 0
                                    && let Some(cell) = bits.get(pending.0)
                                {
                                    cell.fetch_or(pending.1, Ordering::Relaxed);
                                }
                                pending = (slot / 64, 0);
                            }
                            pending.1 |= 1u64 << (slot % 64);
                        }
                    }
                    at = entry.next;
                }
                if pending.1 != 0
                    && let Some(cell) = bits.get(pending.0)
                {
                    cell.fetch_or(pending.1, Ordering::Relaxed);
                }
            }
        };

        match scan_pool() {
            Some(pool) => pool.scope(|scope| {
                for _ in 0..threads.clamp(1, marks.len().max(1)) {
                    scope.spawn(|_| worker());
                }
            }),
            None => worker(),
        }
        if cancelled() {
            return None;
        }
        Some(bits.into_iter().map(AtomicU64::into_inner).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entry::{Entry, EntryKind};
    use crate::fake::FakeFs;
    use crate::index::BuildProgress;
    use crate::index_query::Clock;
    use crate::sort::{SortColumn, SortOrder};
    use std::path::PathBuf;

    fn sample_index() -> Index {
        let fs = FakeFs::new();
        let dir = |name: &str| Entry::new(name, EntryKind::Dir, 0, None, 0);
        let file = |name: &str, size: u64, attrs: u32| {
            Entry::new(
                name,
                EntryKind::File,
                size,
                Some(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000 + size)),
                attrs,
            )
        };
        fs.insert_dir(r"C:\", vec![dir("work"), dir("empty_dir")]);
        fs.insert_dir(
            r"C:\work",
            vec![
                file("alpha.rs", 200, 0),
                file("zeta.txt", 50, 0),
                file("beta.rs", 500, 0x2), // hidden
                file("季报告.docx", 100, 0),
            ],
        );
        fs.insert_dir(r"C:\empty_dir", vec![]);
        Index::build(
            fs.as_ref(),
            &[PathBuf::from(r"C:\")],
            4,
            &AtomicBool::new(false),
            &BuildProgress::default(),
            &|| {},
            false,
        )
    }

    #[test]
    fn search_all_sorts_all_columns_and_merges_overlay() {
        let index = sample_index();
        let mut overlay = Overlay::default();
        overlay.record(
            PathBuf::from(r"C:\work\new_added.rs"),
            Some(crate::index::Seen {
                is_dir: false,
                hidden: false,
                cloud: false,
                attrs: 0,
                size: 1000,
                modified: 1_700_001_000,
            }),
        );
        overlay.record(PathBuf::from(r"C:\work\zeta.txt"), None);

        let q = ParsedQuery::parse_simple("ext:rs", Clock::default());
        let res = index.search_all(
            &q,
            &AllSearchOpts {
                show_hidden: false,
                threads: 2,
                sort: SortSpec {
                    column: SortColumn::Size,
                    order: SortOrder::Desc,
                    dirs_first: true,
                },
                within: None,
                overlay: Some(&overlay),
                cancel: None,
            },
        );
        assert_eq!(res.len(), 2);
        assert_eq!(res.resolve_row(Some(&index), 0).unwrap().name, "new_added.rs");
        assert_eq!(res.resolve_row(Some(&index), 1).unwrap().name, "alpha.rs");

        // Re-sort by Name Asc without re-scanning
        let resorted = res.resort(
            Some(&index),
            SortSpec {
                column: SortColumn::Name,
                order: SortOrder::Asc,
                dirs_first: true,
            },
        );
        assert_eq!(resorted.resolve_row(Some(&index), 0).unwrap().name, "alpha.rs");
        assert_eq!(resorted.resolve_row(Some(&index), 1).unwrap().name, "new_added.rs");

        // Pinyin + Empty query + Folder empty:
        let empty_dir_q = ParsedQuery::parse_simple("folder: empty:", Clock::default());
        let empty_res = index.search_all(
            &empty_dir_q,
            &AllSearchOpts {
                show_hidden: false,
                threads: 2,
                sort: SortSpec::default(),
                within: None,
                overlay: None,
                cancel: None,
            },
        );
        assert_eq!(empty_res.len(), 1);
        assert_eq!(empty_res.resolve_row(Some(&index), 0).unwrap().name, "empty_dir");

        let py_q = ParsedQuery::parse_simple("bg", Clock::default());
        let py_res = index.search_all(
            &py_q,
            &AllSearchOpts {
                show_hidden: false,
                threads: 2,
                sort: SortSpec::default(),
                within: None,
                overlay: None,
                cancel: None,
            },
        );
        assert_eq!(py_res.len(), 1);
        assert_eq!(py_res.resolve_row(Some(&index), 0).unwrap().name, "季报告.docx");
    }
}
