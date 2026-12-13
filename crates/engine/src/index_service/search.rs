//! Queries: narrowing from the previous query's matches, and visited items read from disk.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};

use super::IndexService;
use crate::frecency::FrecencySnapshot;
use crate::index::{AllSearchOpts, Index, IndexHit, Search, is_indexable};
use crate::index_query::{Clock, NameMatch, Query};
use crate::query::{OrPrecedence, ParsedQuery, QueryModifiers};
use crate::rank::Stat;
use crate::sort::{OVERLAY_BIT, ResultSet, SortSpec};

struct Narrow {
    /// Which index these belong to (invalid once the index is replaced).
    index: Weak<Index>,
    input: String,
    show_hidden: bool,
    ids: Arc<Vec<u32>>,
}

impl Narrow {
    /// The ids if `input` can be searched within them.
    fn for_input(
        &self,
        index: &Arc<Index>,
        show_hidden: bool,
        input: &str,
    ) -> Option<&Arc<Vec<u32>>> {
        (Weak::ptr_eq(&self.index, &Arc::downgrade(index))
            && self.show_hidden == show_hidden
            && refines(&self.input, input))
        .then_some(&self.ids)
    }
}

/// Matches kept for narrowing, one set per kind of search (#396): the last exact search's, and
/// the last fuzzy one's ([`NameMatch::Any`] or [`NameMatch::Similar`], exact names included).
/// An exact search can search within either (an exact match is a fuzzy match too), a fuzzy one
/// only within fuzzy matches. Kept apart, typing on narrows both kinds when nothing matches as
/// typed and each keystroke runs both.
#[derive(Default)]
pub(super) struct Narrows {
    exact: Option<Narrow>,
    fuzzy: Option<Narrow>,
    all: Option<AllNarrow>,
}

struct AllNarrow {
    index: Weak<Index>,
    overlay_seq: u64,
    input: String,
    show_hidden: bool,
    defaults: QueryModifiers,
    base_ids: Vec<u32>,
}

pub(super) struct PresortedEmpty {
    index: Weak<Index>,
    show_hidden: bool,
    sort: SortSpec,
    base_items: Arc<[u32]>,
    base_files: usize,
    base_dirs: usize,
    overlay_seq: u64,
    result: ResultSet,
}

/// Plain name query (no filters, folders, exclusions or other syntax): can search within the
/// previous results.
pub(super) fn can_narrow(input: &str) -> bool {
    !input.trim().is_empty() && !input.contains(['!', '^', '$', '\'', '\\', '/', ':', '*', '|'])
}

/// Whether results can be kept for narrowing: every alphanumeric term has at least 3 chars
/// (CJK terms are always fuzzy).
///
/// Terms of 1-2 chars match as substrings, 3+ fuzzily; `re` (substring) -> `rep` (fuzzy) can
/// match things `re` didn't, so it can't narrow. With all terms fuzzy, typing more only
/// tightens. It also skips short queries with millions of matches, where storing is slower.
pub(super) fn can_store(input: &str) -> bool {
    can_narrow(input)
        && input
            .split_whitespace()
            .all(|w| !w.is_ascii() || w.len() >= 3)
}

/// `next` extends `prev`: anything matching `next` also matches `prev` (fuzzy is subsequence
/// matching, so more input only tightens).
pub(super) fn refines(prev: &str, next: &str) -> bool {
    let prev = prev.trim();
    !prev.is_empty() && next.trim_start().starts_with(prev)
}

impl IndexService {
    /// Runs a query (on a background thread), fuzzy with exact matches included
    /// ([`NameMatch::Any`]). `clock` is for date filters like `dm:today`.
    pub fn search(
        &self,
        input: &str,
        clock: Clock,
        limit: usize,
        show_hidden: bool,
    ) -> Vec<IndexHit> {
        self.search_until(
            input,
            clock,
            NameMatch::Any,
            limit,
            show_hidden,
            &AtomicBool::new(false),
        )
        .unwrap_or_default()
    }

    /// [`IndexService::search`] with the name matching `names`, that gives up once `cancel` is set
    /// (the user typed on and a newer query replaced this one): `None`, and the scan stops within
    /// one chunk.
    pub fn search_until(
        &self,
        input: &str,
        clock: Clock,
        names: NameMatch,
        limit: usize,
        show_hidden: bool,
        cancel: &AtomicBool,
    ) -> Option<Vec<IndexHit>> {
        // Before the first build ends: what it has walked so far.
        let index = self.shared.index.read().clone();
        let Some(index) = index.or_else(|| self.shared.progress.partial.lock().clone()) else {
            return Some(Vec::new());
        };
        let query = Query {
            names,
            ..Query::parse(input, clock)
        };
        let narrowable = can_narrow(input);
        let within = if narrowable {
            let narrows = self.shared.narrow.lock();
            let fuzzy = narrows
                .fuzzy
                .as_ref()
                .and_then(|n| n.for_input(&index, show_hidden, input));
            let exact = narrows
                .exact
                .as_ref()
                .filter(|_| names == NameMatch::Exact)
                .and_then(|n| n.for_input(&index, show_hidden, input));
            // The fewer to look through, the better.
            let within = match (exact, fuzzy) {
                (Some(e), Some(f)) if f.len() < e.len() => Some(Arc::clone(f)),
                (Some(e), _) => Some(Arc::clone(e)),
                (None, f) => f.map(Arc::clone),
            };
            drop(narrows);
            within
        } else {
            None
        };
        let threads = std::thread::available_parallelism()
            .map_or(4, std::num::NonZero::get)
            .clamp(2, 8);
        let result = index.search(&Search {
            query: &query,
            limit,
            show_hidden,
            threads,
            within: within.as_deref().map(Vec::as_slice),
            collect_matched: can_store(input),
            cancel: Some(cancel),
        });
        if result.cancelled {
            return None;
        }
        if let Some(ids) = result.matched {
            let kept = Some(Narrow {
                index: Arc::downgrade(&index),
                input: input.trim().to_string(),
                show_hidden,
                ids: Arc::new(ids),
            });
            let mut narrows = self.shared.narrow.lock();
            if names == NameMatch::Exact {
                narrows.exact = kept;
            } else {
                narrows.fuzzy = kept;
            }
        }
        Some(
            self.shared
                .overlay
                .lock()
                .apply(result.hits, &query, limit, show_hidden),
        )
    }

    /// Visited items matching `input` that this index covers, read from disk: the index's top hits
    /// may not include the copy the user opens (see [`crate::rank::frecent_hits`]). Background
    /// threads only.
    pub fn frecent_hits(
        &self,
        input: &str,
        clock: Clock,
        names: NameMatch,
        show_hidden: bool,
        snapshot: &FrecencySnapshot,
        max: usize,
    ) -> Vec<IndexHit> {
        let query = Query {
            names,
            ..Query::parse(input, clock)
        };
        let shared = &self.shared;
        crate::rank::frecent_hits(
            snapshot,
            &query,
            show_hidden,
            max,
            |path| is_indexable(&shared.opts.roots, path) && !shared.rules.is_inside_excluded(path),
            |path| {
                shared.fs.stat(path).ok().map(|e| Stat {
                    is_dir: e.is_dir_like(),
                    size: e.size,
                    modified: e.modified,
                    hidden: e.is_hidden(),
                })
            },
        )
    }

    /// Returns a snapshot of the active (or in-progress partial) index for resolving rows.
    pub fn snapshot_index(&self) -> Option<Arc<Index>> {
        self.shared
            .index
            .read()
            .clone()
            .or_else(|| self.shared.progress.partial.lock().clone())
    }

    /// Everything-style full-set query with parallel columnar sorting and empty-query cache.
    #[expect(
        clippy::too_many_arguments,
        reason = "full search configuration with empty presort cache and narrowing"
    )]
    pub fn search_all(
        &self,
        input: &str,
        clock: Clock,
        defaults: QueryModifiers,
        precedence: OrPrecedence,
        macros: &HashMap<String, String>,
        sort: SortSpec,
        show_hidden: bool,
        cancel: &AtomicBool,
    ) -> Option<ResultSet> {
        let index = self.snapshot_index()?;
        let parsed = ParsedQuery::parse(input, clock, defaults, precedence, macros);
        let overlay = self.shared.overlay.lock().clone();
        let ov_seq = overlay.seq();

        // Fast path: empty query hits the pre-sorted base cache and only merges current overlay.
        if parsed.is_empty() {
            return self.search_all_empty(&index, &overlay, ov_seq, sort, show_hidden, cancel);
        }

        // Incremental narrowing when extending an AND-only prefix query.
        let trimmed = input.trim();
        let can_use_narrow = !trimmed.contains(['|', '<', '>', '!', '(', ')']);
        let within: Option<Vec<u32>> = if can_use_narrow {
            let narrows = self.shared.narrow.lock();
            narrows.all.as_ref().and_then(|n| {
                (Weak::ptr_eq(&n.index, &Arc::downgrade(&index))
                    && n.overlay_seq == ov_seq
                    && n.show_hidden == show_hidden
                    && n.defaults == defaults
                    && refines(&n.input, trimmed)
                    && !n.base_ids.is_empty())
                .then(|| n.base_ids.clone())
            })
        } else {
            None
        };

        let threads = std::thread::available_parallelism()
            .map_or(4, std::num::NonZero::get)
            .clamp(2, 8);
        let result = index.search_all(
            &parsed,
            &AllSearchOpts {
                show_hidden,
                threads,
                sort,
                within: within.as_deref(),
                overlay: Some(&overlay),
                cancel: Some(cancel),
            },
        );
        if result.cancelled {
            return None;
        }
        if can_use_narrow {
            let base_ids: Vec<u32> = result
                .items
                .iter()
                .copied()
                .filter(|&id| id & OVERLAY_BIT == 0)
                .collect();
            self.shared.narrow.lock().all = Some(AllNarrow {
                index: Arc::downgrade(&index),
                overlay_seq: ov_seq,
                input: trimmed.to_owned(),
                show_hidden,
                defaults,
                base_ids,
            });
        }
        Some(result)
    }

    fn search_all_empty(
        &self,
        index: &Arc<Index>,
        overlay: &crate::index::Overlay,
        ov_seq: u64,
        sort: SortSpec,
        show_hidden: bool,
        cancel: &AtomicBool,
    ) -> Option<ResultSet> {
        let index_weak = Arc::downgrade(index);
        let plan = {
            let cache = self.shared.empty_presort.lock();
            EmptyCachePlan::choose(cache.as_ref(), &index_weak, ov_seq, sort, show_hidden)
        };
        let (base_items, base_files, base_dirs, result) = match plan {
            EmptyCachePlan::Exact(r) => return Some(r),
            EmptyCachePlan::ApplyOverlay {
                base_items,
                base_files,
                base_dirs,
            } => {
                let result = index.apply_overlay_to_presorted(
                    &base_items,
                    base_files,
                    base_dirs,
                    overlay,
                    sort,
                    show_hidden,
                    cancel,
                )?;
                (base_items, base_files, base_dirs, result)
            }
            EmptyCachePlan::ResortBase {
                base_items,
                base_files,
                base_dirs,
            } => {
                let mut ids = base_items.to_vec();
                crate::sort::sort_packed_ids(Some(index), &[], &mut ids, sort);
                if cancel.load(Ordering::Relaxed) {
                    return None;
                }
                let sorted_base: Arc<[u32]> = Arc::from(ids);
                let result = index.apply_overlay_to_presorted(
                    &sorted_base,
                    base_files,
                    base_dirs,
                    overlay,
                    sort,
                    show_hidden,
                    cancel,
                )?;
                (sorted_base, base_files, base_dirs, result)
            }
            EmptyCachePlan::ColdBuild => {
                let (mut ids, base_files, base_dirs) =
                    index.collect_empty_base_ids(show_hidden, cancel)?;
                crate::sort::sort_packed_ids(Some(index), &[], &mut ids, sort);
                if cancel.load(Ordering::Relaxed) {
                    return None;
                }
                let sorted_base: Arc<[u32]> = Arc::from(ids);
                let result = index.apply_overlay_to_presorted(
                    &sorted_base,
                    base_files,
                    base_dirs,
                    overlay,
                    sort,
                    show_hidden,
                    cancel,
                )?;
                (sorted_base, base_files, base_dirs, result)
            }
        };

        *self.shared.empty_presort.lock() = Some(PresortedEmpty {
            index: index_weak,
            show_hidden,
            sort,
            base_items,
            base_files,
            base_dirs,
            overlay_seq: ov_seq,
            result: result.clone(),
        });
        Some(result)
    }
}

enum EmptyCachePlan {
    Exact(ResultSet),
    ApplyOverlay {
        base_items: Arc<[u32]>,
        base_files: usize,
        base_dirs: usize,
    },
    ResortBase {
        base_items: Arc<[u32]>,
        base_files: usize,
        base_dirs: usize,
    },
    ColdBuild,
}

impl EmptyCachePlan {
    fn choose(
        cached: Option<&PresortedEmpty>,
        index: &Weak<Index>,
        ov_seq: u64,
        sort: SortSpec,
        show_hidden: bool,
    ) -> Self {
        let Some(hit) = cached else {
            return Self::ColdBuild;
        };
        if !Weak::ptr_eq(&hit.index, index) || hit.show_hidden != show_hidden {
            return Self::ColdBuild;
        }
        if hit.sort == sort {
            if hit.overlay_seq == ov_seq {
                Self::Exact(hit.result.clone())
            } else {
                Self::ApplyOverlay {
                    base_items: Arc::clone(&hit.base_items),
                    base_files: hit.base_files,
                    base_dirs: hit.base_dirs,
                }
            }
        } else {
            Self::ResortBase {
                base_items: Arc::clone(&hit.base_items),
                base_files: hit.base_files,
                base_dirs: hit.base_dirs,
            }
        }
    }
}

#[cfg(test)]
mod search_all_tests {
    use super::*;
    use crate::entry::{Entry, EntryKind};
    use crate::fake::FakeFs;
    use crate::fs::Fs;
    use crate::index_service::tests::{ready, share_opts, wait};
    use crate::sort::{SortColumn, SortOrder};
    use std::path::PathBuf;

    #[test]
    fn service_search_all_presorts_empty_and_narrows() {
        let fs = FakeFs::new();
        let dir = |name: &str| Entry::new(name, EntryKind::Dir, 0, None, 0);
        let file = |name: &str, size: u64| Entry::new(name, EntryKind::File, size, None, 0);
        fs.insert_dir(r"C:\", vec![dir("proj")]);
        fs.insert_dir(
            r"C:\proj",
            vec![
                file("report_2025.pdf", 100),
                file("report_2026.pdf", 300),
                file("readme.md", 50),
            ],
        );
        let svc = IndexService::start(
            fs as Arc<dyn Fs>,
            crate::IndexOptions {
                roots: vec![PathBuf::from(r"C:\")],
                ..share_opts(None)
            },
            || {},
        );
        wait("built", || ready(&svc));

        let cancel = AtomicBool::new(false);
        let macros = HashMap::new();
        let all = svc
            .search_all(
                "",
                Clock::default(),
                QueryModifiers::default(),
                OrPrecedence::OrTighter,
                &macros,
                SortSpec::default(),
                false,
                &cancel,
            )
            .unwrap();
        assert_eq!(all.len(), 5);

        // Cached hit
        let all2 = svc
            .search_all(
                "",
                Clock::default(),
                QueryModifiers::default(),
                OrPrecedence::OrTighter,
                &macros,
                SortSpec {
                    column: SortColumn::Size,
                    order: SortOrder::Desc,
                    dirs_first: true,
                },
                false,
                &cancel,
            )
            .unwrap();
        let idx = svc.snapshot_index();
        assert_eq!(all2.resolve_row(idx.as_deref(), 2).unwrap().name, "report_2026.pdf");

        // Narrowing
        let r1 = svc
            .search_all(
                "report",
                Clock::default(),
                QueryModifiers::default(),
                OrPrecedence::OrTighter,
                &macros,
                SortSpec::default(),
                false,
                &cancel,
            )
            .unwrap();
        assert_eq!(r1.len(), 2);
        let r2 = svc
            .search_all(
                "report_2026",
                Clock::default(),
                QueryModifiers::default(),
                OrPrecedence::OrTighter,
                &macros,
                SortSpec::default(),
                false,
                &cancel,
            )
            .unwrap();
        assert_eq!(r2.len(), 1);
        assert_eq!(r2.resolve_row(idx.as_deref(), 0).unwrap().name, "report_2026.pdf");
    }

    #[test]
    fn presorted_empty_cache_merges_overlay_and_tracks_data_revision() {
        let fs = FakeFs::new();
        let dir = |name: &str| Entry::new(name, EntryKind::Dir, 0, None, 0);
        let file = |name: &str, size: u64, secs: u64| {
            Entry::new(
                name,
                EntryKind::File,
                size,
                Some(std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs)),
                0,
            )
        };
        fs.insert_dir(r"C:\", vec![dir("alpha_dir"), dir("zeta_dir")]);
        fs.insert_dir(
            r"C:\alpha_dir",
            vec![
                file("b.rs", 200, 1_700_000_200),
                file("delete_me.txt", 50, 1_700_000_050),
            ],
        );
        fs.insert_dir(r"C:\zeta_dir", vec![file("old.md", 10, 1_700_000_010)]);

        let svc = IndexService::start(
            Arc::clone(&fs) as Arc<dyn Fs>,
            crate::IndexOptions {
                roots: vec![PathBuf::from(r"C:\")],
                ..share_opts(None)
            },
            || {},
        );
        wait("built", || ready(&svc));
        let rev_after_build = svc.data_revision();
        assert!(rev_after_build >= 1);

        let cancel = AtomicBool::new(false);
        let macros = HashMap::new();
        // Warm empty_presort cache before overlay mutations.
        let initial = svc
            .search_all(
                "",
                Clock::default(),
                QueryModifiers::default(),
                OrPrecedence::OrTighter,
                &macros,
                SortSpec::default(),
                false,
                &cancel,
            )
            .unwrap();
        assert_eq!(initial.len(), 6);
        assert_eq!(svc.data_revision(), rev_after_build);

        // Apply real filesystem changes and feed through shared.enqueue -> drain().
        fs.insert_dir(
            r"C:\alpha_dir",
            vec![
                file("b.rs", 900, 1_700_000_900),
                file("a_new.txt", 150, 1_700_000_150),
            ],
        );
        fs.insert_dir(r"C:\", vec![dir("alpha_dir")]);
        svc.shared.enqueue(
            [
                (PathBuf::from(r"C:\alpha_dir\b.rs"), false),
                (PathBuf::from(r"C:\alpha_dir\a_new.txt"), false),
                (PathBuf::from(r"C:\alpha_dir\delete_me.txt"), false),
                (PathBuf::from(r"C:\zeta_dir"), false),
            ]
            .into_iter(),
        );
        wait("overlay drained", || svc.data_revision() > rev_after_build);

        let idx = svc.snapshot_index().unwrap();
        let ov_snap = svc.shared.overlay.lock().clone();
        let parsed_empty = ParsedQuery::parse_simple("", Clock::default());

        for col in [
            SortColumn::Name,
            SortColumn::Path,
            SortColumn::Extension,
            SortColumn::Size,
            SortColumn::DateModified,
        ] {
            for order in [SortOrder::Asc, SortOrder::Desc] {
                assert_empty_cache_matches_direct(
                    &svc,
                    &idx,
                    &ov_snap,
                    &parsed_empty,
                    SortSpec {
                        column: col,
                        order,
                        dirs_first: true,
                    },
                );
            }
        }
    }

    fn assert_empty_cache_matches_direct(
        svc: &IndexService,
        idx: &Arc<Index>,
        ov_snap: &crate::index::Overlay,
        parsed_empty: &ParsedQuery,
        sort: SortSpec,
    ) {
        let cancel = AtomicBool::new(false);
        let macros = HashMap::new();
        let cached = svc
            .search_all(
                "",
                Clock::default(),
                QueryModifiers::default(),
                OrPrecedence::OrTighter,
                &macros,
                sort,
                false,
                &cancel,
            )
            .unwrap();
        let direct = idx.search_all(
            parsed_empty,
            &AllSearchOpts {
                show_hidden: false,
                threads: 2,
                sort,
                within: None,
                overlay: Some(ov_snap),
                cancel: Some(&cancel),
            },
        );
        let cached_paths: Vec<PathBuf> = (0..cached.len())
            .map(|r| cached.resolve_row(Some(idx), r).unwrap().path)
            .collect();
        let direct_paths: Vec<PathBuf> = (0..direct.len())
            .map(|r| direct.resolve_row(Some(idx), r).unwrap().path)
            .collect();
        assert_eq!(cached_paths, direct_paths, "mismatch for {sort:?}");
        assert_eq!(cached.file_count, direct.file_count, "files {sort:?}");
        assert_eq!(cached.dir_count, direct.dir_count, "dirs {sort:?}");
    }
}
