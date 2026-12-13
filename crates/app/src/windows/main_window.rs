//! Classic Everything-style Main Window: search bar, modifier pills, filter & bookmark bars,
//! virtualized multi-column result table, collapsible preview pane, status bar, and modal dialogs.

use std::cell::Cell;
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use everysearch_engine::{
    BookmarkDef, MultiResultSet, OrPrecedence, ParsedQuery, QueryModifiers, ResolvedItem,
    SortColumn, SortOrder, SortSpec,
};
use everysearch_platform::hotkey::Chord;
use everysearch_platform::windows::drag_drop::{
    copy_files_to_clipboard, copy_text_to_clipboard, drag_files_out,
};
use everysearch_platform::windows::menu::show_shell_context_menu;
use everysearch_platform::windows::shell::{
    delete_items, open_item, open_terminal, reveal_in_explorer, show_properties,
};
use everysearch_ui::components::{action_button, pill_toggle, status_pill};
use everysearch_ui::text_input::{InputEvent, TextInput};
use everysearch_ui::theme::{self, TABLE_ROW_H, ThemeMode, UiFont as _, apply_mode};
use gpui::{
    AnyElement, App, Bounds, Context, DispatchPhase, Entity, FocusHandle, Focusable, KeyBinding,
    KeyDownEvent, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels,
    Point, Render, ScrollStrategy, Styled as _, Subscription, UniformListScrollHandle, Window,
    WindowBounds, actions, canvas, div, point, prelude::*, px, uniform_list,
};

use crate::build_info;
use crate::i18n::{self, Language};
use crate::settings::{ColumnWidths, SavedWindowPlacement};
use crate::state::{AppState, PreviewData, UiEvent, extract_content_needle};
use crate::update::UpdateStatus;
use crate::windows::dialogs::{
    self, ActiveDialog, DialogInputs, SettingsTab, render_filter_manager_modal,
    render_settings_modal,
};
use crate::windows::preview_pane::render_preview_pane;
use crate::windows::quick_look::render_quick_look_overlay;
use crate::windows::result_table::{
    RowCallbacks, RowSelection, marquee_row_range, render_header, render_rows,
};

const MAX_BULK_ITEMS: usize = 10_000;
const MAX_OPEN_AT_ONCE: usize = 15;
const EDGE_SCROLL_FACTOR: f32 = 0.5;
const LIVE_REFRESH_ACTIVE_DEBOUNCE: Duration = Duration::from_millis(350);
const LIVE_REFRESH_INACTIVE_DEBOUNCE: Duration = Duration::from_millis(1500);

struct LiveRefreshState {
    last_searched_rev: u64,
    in_flight: bool,
    pending: bool,
    timer_armed: bool,
    timer_gen: Arc<AtomicU64>,
}

impl LiveRefreshState {
    fn new() -> Self {
        Self {
            last_searched_rev: 0,
            in_flight: false,
            pending: false,
            timer_armed: false,
            timer_gen: Arc::new(AtomicU64::new(0)),
        }
    }
}

struct MarqueeState {
    start_content: Point<Pixels>,
    current_window: Point<Pixels>,
    base_selection: RowSelection,
    additive: bool,
    dragging: bool,
    autoscroll_active: bool,
}

actions!(
    main_window,
    [
        /// Focuses the main search box.
        FocusSearch,
        /// Moves table cursor up.
        RowUp,
        /// Moves table cursor down.
        RowDown,
        /// Pages table cursor up.
        RowPageUp,
        /// Pages table cursor down.
        RowPageDown,
        /// Jumps to first row.
        RowHome,
        /// Jumps to last row.
        RowEnd,
        /// Selects all rows in the result table.
        SelectAllRows,
        /// Extends selection one row up.
        ExtendRowUp,
        /// Extends selection one row down.
        ExtendRowDown,
        /// Extends selection one page up.
        ExtendRowPageUp,
        /// Extends selection one page down.
        ExtendRowPageDown,
        /// Extends selection to first row.
        ExtendRowHome,
        /// Extends selection to last row.
        ExtendRowEnd,
        /// Opens the selected row(s).
        OpenSelected,
        /// Reveals selected item in File Explorer.
        RevealSelected,
        /// Copies selected full path(s) as text.
        CopyPaths,
        /// Copies selected file(s) as CF_HDROP to clipboard.
        CopyFiles,
        /// Moves selected item to Recycle Bin.
        TrashSelected,
        /// Permanently deletes selected item.
        DeletePermanentSelected,
        /// Shows Windows Properties dialog.
        PropertiesSelected,
        /// Triggers an index rebuild (F5).
        RebuildNow,
        /// Toggles Arke-style Spacebar Quick Look file preview overlay.
        ToggleQuickLook,
        /// Closes active Quick Look overlay or dialog on Escape.
        DismissOverlay,
        /// Previous PDF page (or previous item when Quick Look is open).
        QuickLookPrev,
        /// Next PDF page (or next item when Quick Look is open).
        QuickLookNext,
        /// Zooms in Quick Look content.
        ZoomIn,
        /// Zooms out Quick Look content.
        ZoomOut,
        /// Resets Quick Look zoom to 100%.
        ZoomReset,
    ]
);

const CONTEXT: &str = "MainWindow";
const TABLE_CONTEXT: &str = "ResultTable";

/// Registers keyboard shortcuts for [`MainWindow`].
pub(crate) fn bind_keys(cx: &mut App) {
    let ctx = Some(CONTEXT);
    let table_ctx = Some(TABLE_CONTEXT);
    cx.bind_keys([
        KeyBinding::new("ctrl-f", FocusSearch, ctx),
        KeyBinding::new("ctrl-l", FocusSearch, ctx),
        KeyBinding::new("up", RowUp, ctx),
        KeyBinding::new("down", RowDown, ctx),
        KeyBinding::new("pageup", RowPageUp, ctx),
        KeyBinding::new("pagedown", RowPageDown, ctx),
        KeyBinding::new("home", RowHome, ctx),
        KeyBinding::new("end", RowEnd, ctx),
        KeyBinding::new("ctrl-a", SelectAllRows, table_ctx),
        KeyBinding::new("shift-up", ExtendRowUp, ctx),
        KeyBinding::new("shift-down", ExtendRowDown, ctx),
        KeyBinding::new("shift-pageup", ExtendRowPageUp, ctx),
        KeyBinding::new("shift-pagedown", ExtendRowPageDown, ctx),
        KeyBinding::new("shift-home", ExtendRowHome, table_ctx),
        KeyBinding::new("shift-end", ExtendRowEnd, table_ctx),
        KeyBinding::new("enter", OpenSelected, ctx),
        KeyBinding::new("ctrl-enter", RevealSelected, ctx),
        KeyBinding::new("ctrl-c", CopyPaths, ctx),
        KeyBinding::new("ctrl-shift-c", CopyFiles, ctx),
        KeyBinding::new("delete", TrashSelected, ctx),
        KeyBinding::new("shift-delete", DeletePermanentSelected, ctx),
        KeyBinding::new("alt-enter", PropertiesSelected, ctx),
        KeyBinding::new("f5", RebuildNow, ctx),
        KeyBinding::new("escape", DismissOverlay, ctx),
        KeyBinding::new("ctrl-=", ZoomIn, ctx),
        KeyBinding::new("ctrl-+", ZoomIn, ctx),
        KeyBinding::new("ctrl--", ZoomOut, ctx),
        KeyBinding::new("ctrl-0", ZoomReset, ctx),
        KeyBinding::new("space", ToggleQuickLook, table_ctx),
        KeyBinding::new("left", QuickLookPrev, table_ctx),
        KeyBinding::new("right", QuickLookNext, table_ctx),
    ]);
}

/// Classic Everything Main Window view entity.
pub(crate) struct MainWindow {
    pub(crate) state: Arc<AppState>,
    search_input: Entity<TextInput>,
    pub(crate) focus_handle: FocusHandle,
    table_focus: FocusHandle,
    scroll: UniformListScrollHandle,
    results: MultiResultSet,
    parsed_query: Option<ParsedQuery>,
    last_elapsed_ms: f64,
    modifiers: QueryModifiers,
    sort: SortSpec,
    pub(crate) active_filter_id: String,
    selection: RowSelection,
    selected_item: Option<ResolvedItem>,
    last_query_key: String,
    pub(crate) active_dialog: ActiveDialog,
    pub(crate) settings_tab: SettingsTab,
    pub(crate) dialogs: DialogInputs,
    pub(crate) quick_look_open: bool,
    pub(crate) quick_look_zoom: f32,
    pub(crate) quick_look_pdf_page: u32,
    drag_candidate: Option<(Point<Pixels>, usize)>,
    collapse_on_mouse_up: Option<usize>,
    dragging: bool,
    list_bounds: Rc<Cell<Bounds<Pixels>>>,
    marquee: Option<MarqueeState>,
    row_press_handled: bool,
    bounds_save_gen: Arc<AtomicU64>,
    search_gen: Arc<AtomicU64>,
    cancel_search: Arc<AtomicBool>,
    live_refresh: LiveRefreshState,
    _subs: Vec<Subscription>,
}

impl MainWindow {
    pub(crate) fn new(
        state: Arc<AppState>,
        initial_query: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let settings = state.settings.read().clone();
        let search_input = cx.new(|cx| {
            let mut inp = TextInput::new(i18n::strings().search_placeholder, cx);
            if let Some(q) = &initial_query {
                inp.set_text(q.clone(), cx);
            }
            inp
        });
        search_input.update(cx, |i, cx| i.focus(window, cx));
        let dialogs = DialogInputs::new(cx, &settings);

        let sub_input = cx.subscribe(&search_input, |this, _, ev: &InputEvent, cx| match ev {
            InputEvent::Changed => {
                this.refresh_search(cx);
            }
            InputEvent::Confirm => {
                if let Some(item) = &this.selected_item {
                    open_item(&item.path);
                    this.state.record_open(&item.path, item.is_dir);
                }
            }
            InputEvent::Cancel => {
                if this.active_dialog != ActiveDialog::None {
                    this.active_dialog = ActiveDialog::None;
                    cx.notify();
                }
            }
        });

        let sub_bounds = cx.observe_window_bounds(window, |this, win, cx| {
            this.on_window_bounds_changed(win, cx);
        });

        let sub_activation = cx.observe_window_activation(window, |this, win, cx| {
            if win.is_window_active()
                && this.live_refresh.pending
                && !this.live_refresh.in_flight
            {
                this.live_refresh.pending = false;
                this.live_refresh.timer_armed = false;
                if this.state.index_data_revision() != this.live_refresh.last_searched_rev {
                    this.refresh_search(cx);
                }
            }
        });

        let mut win = Self {
            state,
            search_input,
            focus_handle: cx.focus_handle(),
            table_focus: cx.focus_handle(),
            scroll: UniformListScrollHandle::new(),
            results: MultiResultSet::default(),
            parsed_query: None,
            last_elapsed_ms: 0.0,
            modifiers: QueryModifiers::default(),
            sort: SortSpec::default(),
            active_filter_id: "all".to_owned(),
            selection: RowSelection::default(),
            selected_item: None,
            last_query_key: String::new(),
            active_dialog: ActiveDialog::None,
            settings_tab: SettingsTab::General,
            dialogs,
            quick_look_open: false,
            quick_look_zoom: 1.0,
            quick_look_pdf_page: 0,
            drag_candidate: None,
            collapse_on_mouse_up: None,
            dragging: false,
            list_bounds: Rc::new(Cell::new(Bounds::default())),
            marquee: None,
            row_press_handled: false,
            bounds_save_gen: Arc::new(AtomicU64::new(0)),
            search_gen: Arc::new(AtomicU64::new(0)),
            cancel_search: Arc::new(AtomicBool::new(false)),
            live_refresh: LiveRefreshState::new(),
            _subs: vec![sub_input, sub_bounds, sub_activation],
        };
        win.refresh_search(cx);
        win
    }

    pub(crate) fn set_query(&mut self, query: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.search_input
            .update(cx, |inp, cx| inp.set_text(query.to_owned(), cx));
        self.search_input.update(cx, |inp, cx| inp.focus(window, cx));
        self.refresh_search(cx);
    }

    pub(crate) fn focus_search(&self, window: &mut Window, cx: &mut App) {
        let fh = self.search_input.focus_handle(cx);
        fh.focus(window, cx);
    }

    pub(crate) fn apply_bookmark(&mut self, bm: &BookmarkDef, cx: &mut Context<Self>) {
        self.active_filter_id.clone_from(&bm.filter_id);
        self.sort = bm.sort;
        self.search_input
            .update(cx, |inp, cx| inp.set_text(bm.query.clone(), cx));
        self.refresh_search(cx);
    }

    fn on_window_bounds_changed(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(placement) = placement_from_window(window) else {
            return;
        };
        if !self.state.set_main_window_placement(placement) {
            return;
        }
        let seq = self.bounds_save_gen.fetch_add(1, Ordering::Relaxed) + 1;
        let gen_counter = Arc::clone(&self.bounds_save_gen);
        let state = Arc::clone(&self.state);
        cx.spawn(async move |_, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(400))
                .await;
            if gen_counter.load(Ordering::Relaxed) != seq {
                return;
            }
            cx.background_executor()
                .spawn(async move { state.save_settings_snapshot() })
                .await;
        })
        .detach();
    }

    pub(crate) fn set_theme(&mut self, mode: ThemeMode, cx: &mut Context<Self>) {
        let mut next = self.state.settings.read().clone();
        next.theme = mode;
        self.state.update_settings(next);
        apply_mode(mode, false);
        cx.notify();
    }

    pub(crate) fn set_language(&mut self, lang: Language, cx: &mut Context<Self>) {
        let mut next = self.state.settings.read().clone();
        next.language = lang;
        self.state.update_settings(next);
        i18n::apply_language(lang);
        self.search_input
            .update(cx, |i, cx| i.set_placeholder(i18n::strings().search_placeholder, cx));
        self.dialogs.refresh_placeholders(cx);
        let _ = self.state.ui_tx.send(UiEvent::LanguageChanged);
        cx.notify();
    }

    pub(crate) fn on_index_changed(&mut self, window: &Window, cx: &mut Context<Self>) {
        cx.notify();
        if self.state.index_data_revision() == self.live_refresh.last_searched_rev {
            return;
        }
        self.live_refresh.pending = true;
        if self.live_refresh.in_flight || self.live_refresh.timer_armed {
            return;
        }
        let delay = if window.is_window_active() {
            LIVE_REFRESH_ACTIVE_DEBOUNCE
        } else {
            LIVE_REFRESH_INACTIVE_DEBOUNCE
        };
        self.schedule_live_refresh(delay, cx);
    }

    fn schedule_live_refresh(&mut self, delay: Duration, cx: &mut Context<Self>) {
        self.live_refresh.timer_armed = true;
        let seq = self.live_refresh.timer_gen.fetch_add(1, Ordering::Relaxed) + 1;
        let timer_gen = Arc::clone(&self.live_refresh.timer_gen);
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            if timer_gen.load(Ordering::Relaxed) != seq {
                return;
            }
            let _ = this.update(cx, |win, cx| {
                win.live_refresh.timer_armed = false;
                if win.live_refresh.pending && !win.live_refresh.in_flight {
                    win.live_refresh.pending = false;
                    if win.state.index_data_revision() != win.live_refresh.last_searched_rev {
                        win.refresh_search(cx);
                    }
                }
            });
        })
        .detach();
    }

    pub(crate) fn refresh_search(&mut self, cx: &mut Context<Self>) {
        self.live_refresh.pending = false;
        self.live_refresh.timer_armed = false;
        self.live_refresh.timer_gen.fetch_add(1, Ordering::Relaxed);
        self.live_refresh.in_flight = true;
        self.live_refresh.last_searched_rev = self.state.index_data_revision();
        self.cancel_search.store(true, Ordering::Relaxed);
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel_search = Arc::clone(&cancel);
        let seq = self.search_gen.fetch_add(1, Ordering::Relaxed) + 1;

        let raw_query = self.search_input.read(cx).committed_text();
        let (effective_query, effective_mods, macros) = {
            let store = self.state.filters.read();
            let macros = store.macro_map();
            if let Some(flt) = store.by_id(&self.active_filter_id)
                && !flt.query.trim().is_empty()
            {
                let combined = if raw_query.trim().is_empty() {
                    flt.query.clone()
                } else {
                    format!("({}) ({})", flt.query, raw_query)
                };
                (combined, flt.apply_modifiers(self.modifiers), macros)
            } else {
                (raw_query, self.modifiers, macros)
            }
        };
        let show_hidden = self.state.settings.read().show_hidden;
        let sort = self.sort;
        let clock = AppState::clock_now();
        let parsed = ParsedQuery::parse(
            &effective_query,
            clock,
            effective_mods,
            OrPrecedence::OrTighter,
            &macros,
        );
        self.parsed_query = Some(parsed);

        let query_key = format!("{}\x1f{}", self.active_filter_id, effective_query);
        let state = Arc::clone(&self.state);
        let gen_counter = Arc::clone(&self.search_gen);
        cx.spawn(async move |this, cx| {
            let (res, elapsed_ms) = cx
                .background_executor()
                .spawn(async move {
                    let started = Instant::now();
                    let res = state.search_all(
                        &effective_query,
                        clock,
                        effective_mods,
                        OrPrecedence::OrTighter,
                        &macros,
                        sort,
                        show_hidden,
                        &cancel,
                    );
                    let ms = started.elapsed().as_secs_f64() * 1000.0;
                    (res, ms)
                })
                .await;
            if gen_counter.load(Ordering::Relaxed) != seq {
                return;
            }
            let _ = this.update(cx, |win, cx| {
                win.live_refresh.in_flight = false;
                if !res.cancelled {
                    win.apply_search_results(query_key, res, elapsed_ms, cx);
                }
                if win.live_refresh.pending
                    && !win.live_refresh.timer_armed
                    && win.state.index_data_revision() != win.live_refresh.last_searched_rev
                {
                    win.schedule_live_refresh(LIVE_REFRESH_ACTIVE_DEBOUNCE, cx);
                }
            });
        })
        .detach();
    }

    fn apply_search_results(
        &mut self,
        query_key: String,
        res: MultiResultSet,
        elapsed_ms: f64,
        cx: &mut Context<Self>,
    ) {
        let prev_path = self.selected_item.as_ref().map(|i| i.path.clone());
        let query_changed = self.last_query_key != query_key;
        self.last_query_key = query_key;
        self.results = res;
        self.last_elapsed_ms = elapsed_ms;
        let total = self.results.len();
        if total == 0 {
            self.selection.clear();
            self.selected_item = None;
            self.marquee = None;
        } else {
            if query_changed {
                self.selection.select_single(0, total);
            } else {
                self.selection.clamp_to_len(total);
                if self.marquee.is_none() {
                    if self.selection.count(total) == 1
                        && let Some(prev) = &prev_path
                    {
                        let cur = self.selection.cursor().unwrap_or(0);
                        let same_row = self
                            .results
                            .resolve_row(cur)
                            .as_ref()
                            .is_some_and(|i| &i.path == prev);
                        if !same_row {
                            let lo = cur.saturating_sub(64);
                            let hi = (cur + 65).min(total);
                            if let Some(found) = (lo..hi).find(|&r| {
                                self.results
                                    .resolve_row(r)
                                    .as_ref()
                                    .is_some_and(|i| &i.path == prev)
                            }) {
                                self.selection.select_single(found, total);
                            }
                        }
                    } else if self.selection.count(total) == 0 && prev_path.is_some() {
                        let cur = self.selection.cursor().map_or(0, |c| c.min(total - 1));
                        self.selection.select_single(cur, total);
                    }
                }
            }
            let cur = self.selection.cursor().unwrap_or(0);
            self.selected_item = self.results.resolve_row(cur);
            let same_item = prev_path.is_some()
                && self.selected_item.as_ref().map(|i| &i.path) == prev_path.as_ref();
            if !same_item {
                self.quick_look_pdf_page = 0;
                self.quick_look_zoom = 1.0;
                self.request_current_preview(cx);
            }
        }
        cx.notify();
    }

    fn toggle_sort(&mut self, col: SortColumn, cx: &mut Context<Self>) {
        if self.sort.column == col {
            self.sort.order = match self.sort.order {
                SortOrder::Asc => SortOrder::Desc,
                SortOrder::Desc => SortOrder::Asc,
            };
        } else {
            self.sort.column = col;
            self.sort.order = match col {
                SortColumn::Size | SortColumn::DateModified | SortColumn::Relevance => {
                    SortOrder::Desc
                }
                SortColumn::Name | SortColumn::Path | SortColumn::Extension => SortOrder::Asc,
            };
        }
        self.results = self.results.resort(self.sort);
        let len = self.results.len();
        if len == 0 {
            self.selection.clear();
            self.selected_item = None;
        } else {
            let cur = self.selection.cursor().map_or(0, |r| r.min(len - 1));
            self.selection.select_single(cur, len);
            self.selected_item = self.results.resolve_row(cur);
        }
        cx.notify();
    }

    fn selected_items(&self, cap: usize) -> Vec<ResolvedItem> {
        let len = self.results.len();
        self.selection
            .selected_indices(len, cap)
            .into_iter()
            .filter_map(|row| self.results.resolve_row(row))
            .collect()
    }

    fn selected_paths(&self, cap: usize) -> Vec<PathBuf> {
        let mut paths: Vec<PathBuf> = self
            .selected_items(cap)
            .into_iter()
            .map(|i| i.path)
            .collect();
        if paths.is_empty()
            && let Some(item) = &self.selected_item
        {
            paths.push(item.path.clone());
        }
        paths
    }

    fn sync_cursor_item(
        &mut self,
        item_hint: Option<ResolvedItem>,
        scroll: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(cur) = self.selection.cursor() else {
            self.selected_item = None;
            cx.notify();
            return;
        };
        let item = item_hint.or_else(|| self.results.resolve_row(cur));
        let path_changed = self.selected_item.as_ref().map(|i| &i.path)
            != item.as_ref().map(|i| &i.path);
        self.selected_item = item;
        if path_changed {
            self.quick_look_pdf_page = 0;
            self.quick_look_zoom = 1.0;
        }
        if scroll {
            self.scroll.scroll_to_item(cur, ScrollStrategy::Nearest);
        }
        self.request_current_preview(cx);
        cx.notify();
    }

    fn request_current_preview(&self, cx: &Context<Self>) {
        if (self.state.settings.read().show_preview || self.quick_look_open)
            && let Some(item) = &self.selected_item
        {
            let raw = self.search_input.read(cx).committed_text();
            self.state.request_preview(
                item.path.clone(),
                item.is_dir,
                item.cloud,
                extract_content_needle(&raw),
                self.quick_look_pdf_page,
            );
        }
    }

    pub(crate) fn close_quick_look(&mut self, cx: &mut Context<Self>) {
        if self.quick_look_open {
            self.quick_look_open = false;
            cx.notify();
        }
    }

    pub(crate) fn toggle_quick_look_image_zoom(&mut self, cx: &mut Context<Self>) {
        self.quick_look_zoom = if (self.quick_look_zoom - 1.0).abs() < 0.05 {
            1.5
        } else {
            1.0
        };
        cx.notify();
    }

    pub(crate) fn adjust_quick_look_zoom(&mut self, delta: f32, cx: &mut Context<Self>) {
        if self.quick_look_open {
            self.quick_look_zoom = (self.quick_look_zoom + delta).clamp(0.5, 3.0);
            cx.notify();
        }
    }

    pub(crate) fn reset_quick_look_zoom(&mut self, cx: &mut Context<Self>) {
        if self.quick_look_open {
            self.quick_look_zoom = 1.0;
            cx.notify();
        }
    }

    pub(crate) fn step_quick_look_item(
        &mut self,
        delta: isize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_selection(delta, false, window, cx);
    }

    pub(crate) fn step_quick_look_prev(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.quick_look_open {
            return;
        }
        if let PreviewData::Pdf { page, pages, .. } = self.state.current_preview()
            && pages > 1
        {
            if page > 0 {
                self.quick_look_pdf_page = page - 1;
                self.request_current_preview(cx);
                cx.notify();
            }
            return;
        }
        self.move_selection(-1, false, window, cx);
    }

    pub(crate) fn step_quick_look_next(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.quick_look_open {
            return;
        }
        if let PreviewData::Pdf { page, pages, .. } = self.state.current_preview()
            && pages > 1
        {
            if page + 1 < pages {
                self.quick_look_pdf_page = page + 1;
                self.request_current_preview(cx);
                cx.notify();
            }
            return;
        }
        self.move_selection(1, false, window, cx);
    }

    fn move_selection(
        &mut self,
        delta: isize,
        extend: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let len = self.results.len();
        if len == 0 {
            return;
        }
        let cur = self.selection.cursor().unwrap_or(0);
        let max_row = len - 1;
        let next = if delta < 0 {
            cur.saturating_sub(delta.unsigned_abs())
        } else {
            cur.saturating_add(delta.unsigned_abs()).min(max_row)
        };
        self.table_focus.focus(window, cx);
        if extend {
            self.selection.select_range(next, len);
        } else {
            self.selection.select_single(next, len);
        }
        self.sync_cursor_item(None, true, cx);
    }

    fn on_focus_search(&mut self, _: &FocusSearch, window: &mut Window, cx: &mut Context<Self>) {
        self.search_input.update(cx, |i, cx| {
            i.focus(window, cx);
            i.select_all_text(cx);
        });
    }

    fn on_row_up(&mut self, _: &RowUp, window: &mut Window, cx: &mut Context<Self>) {
        self.move_selection(-1, false, window, cx);
    }

    fn on_row_down(&mut self, _: &RowDown, window: &mut Window, cx: &mut Context<Self>) {
        self.move_selection(1, false, window, cx);
    }

    fn on_page_up(&mut self, _: &RowPageUp, window: &mut Window, cx: &mut Context<Self>) {
        self.move_selection(-20, false, window, cx);
    }

    fn on_page_down(&mut self, _: &RowPageDown, window: &mut Window, cx: &mut Context<Self>) {
        self.move_selection(20, false, window, cx);
    }

    fn on_home(&mut self, _: &RowHome, window: &mut Window, cx: &mut Context<Self>) {
        let len = self.results.len();
        if len > 0 {
            self.table_focus.focus(window, cx);
            self.selection.select_single(0, len);
            self.sync_cursor_item(None, true, cx);
        }
    }

    fn on_end(&mut self, _: &RowEnd, window: &mut Window, cx: &mut Context<Self>) {
        let len = self.results.len();
        if len > 0 {
            self.table_focus.focus(window, cx);
            self.selection.select_single(len - 1, len);
            self.sync_cursor_item(None, true, cx);
        }
    }

    fn on_select_all(&mut self, _: &SelectAllRows, _: &mut Window, cx: &mut Context<Self>) {
        let len = self.results.len();
        if len > 0 {
            self.selection.select_all(len);
            self.sync_cursor_item(None, false, cx);
        }
    }

    fn on_extend_row_up(&mut self, _: &ExtendRowUp, window: &mut Window, cx: &mut Context<Self>) {
        self.move_selection(-1, true, window, cx);
    }

    fn on_extend_row_down(
        &mut self,
        _: &ExtendRowDown,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_selection(1, true, window, cx);
    }

    fn on_extend_row_page_up(
        &mut self,
        _: &ExtendRowPageUp,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_selection(-20, true, window, cx);
    }

    fn on_extend_row_page_down(
        &mut self,
        _: &ExtendRowPageDown,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_selection(20, true, window, cx);
    }

    fn on_extend_row_home(
        &mut self,
        _: &ExtendRowHome,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let len = self.results.len();
        if len > 0 {
            self.table_focus.focus(window, cx);
            self.selection.select_range(0, len);
            self.sync_cursor_item(None, true, cx);
        }
    }

    fn on_extend_row_end(
        &mut self,
        _: &ExtendRowEnd,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let len = self.results.len();
        if len > 0 {
            self.table_focus.focus(window, cx);
            self.selection.select_range(len - 1, len);
            self.sync_cursor_item(None, true, cx);
        }
    }

    fn on_open_selected(&mut self, _: &OpenSelected, _: &mut Window, cx: &mut Context<Self>) {
        let count = self.selection.count(self.results.len());
        if (1..=MAX_OPEN_AT_ONCE).contains(&count) {
            for item in self.selected_items(MAX_OPEN_AT_ONCE) {
                open_item(&item.path);
                self.state.record_open(&item.path, item.is_dir);
            }
        } else if let Some(item) = &self.selected_item {
            open_item(&item.path);
            self.state.record_open(&item.path, item.is_dir);
        } else {
            return;
        }
        if self.quick_look_open {
            self.quick_look_open = false;
            cx.notify();
        }
    }

    fn on_reveal_selected(&mut self, _: &RevealSelected, _: &mut Window, _: &mut Context<Self>) {
        if let Some(item) = &self.selected_item {
            reveal_in_explorer(&item.path);
            self.state.record_open(&item.path, item.is_dir);
        }
    }

    fn on_copy_paths(&mut self, _: &CopyPaths, _: &mut Window, _: &mut Context<Self>) {
        let paths = self.selected_paths(MAX_BULK_ITEMS);
        if paths.is_empty() {
            return;
        }
        let joined = paths
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("\r\n");
        copy_text_to_clipboard(&joined);
    }

    fn on_copy_files(&mut self, _: &CopyFiles, _: &mut Window, _: &mut Context<Self>) {
        let paths = self.selected_paths(MAX_BULK_ITEMS);
        if !paths.is_empty() {
            copy_files_to_clipboard(&paths, false);
        }
    }

    fn on_trash_selected(&mut self, _: &TrashSelected, _: &mut Window, cx: &mut Context<Self>) {
        self.delete_selected(false, cx);
    }

    fn on_delete_permanent(
        &mut self,
        _: &DeletePermanentSelected,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.delete_selected(true, cx);
    }

    fn delete_selected(&mut self, permanent: bool, cx: &mut Context<Self>) {
        let paths = self.selected_paths(MAX_BULK_ITEMS);
        if paths.is_empty() {
            return;
        }
        cx.spawn(async move |this, cx| {
            let ok = cx
                .background_executor()
                .spawn(async move { delete_items(&paths, permanent, true) })
                .await;
            if ok {
                let _ = this.update(cx, Self::refresh_search);
            }
        })
        .detach();
    }

    fn on_props(&mut self, _: &PropertiesSelected, _: &mut Window, _: &mut Context<Self>) {
        if let Some(item) = &self.selected_item {
            show_properties(&item.path);
        }
    }

    fn on_rebuild(&mut self, _: &RebuildNow, _: &mut Window, cx: &mut Context<Self>) {
        self.state.rebuild_all();
        cx.notify();
    }

    fn on_toggle_quick_look(
        &mut self,
        _: &ToggleQuickLook,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.active_dialog != ActiveDialog::None {
            return;
        }
        if self.quick_look_open {
            self.quick_look_open = false;
            cx.notify();
            return;
        }
        if self.selected_item.is_some() {
            self.quick_look_open = true;
            self.quick_look_zoom = 1.0;
            self.quick_look_pdf_page = 0;
            self.table_focus.focus(window, cx);
            self.request_current_preview(cx);
            cx.notify();
        }
    }

    fn on_dismiss_overlay(&mut self, _: &DismissOverlay, _: &mut Window, cx: &mut Context<Self>) {
        if self.cancel_marquee(cx) {
            return;
        }
        if self.dialogs.recording_hotkey.is_some() {
            dialogs::stop_hotkey_recording(self, true);
            cx.notify();
        } else if self.quick_look_open {
            self.quick_look_open = false;
            cx.notify();
        } else if self.active_dialog != ActiveDialog::None {
            self.active_dialog = ActiveDialog::None;
            cx.notify();
        } else {
            let len = self.results.len();
            if self.selection.count(len) > 1 {
                let cur = self.selection.cursor().unwrap_or(0);
                self.selection.select_single(cur, len);
                self.sync_cursor_item(None, false, cx);
            }
        }
    }

    fn on_hotkey_record_keydown(
        &mut self,
        ev: &KeyDownEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.active_dialog != ActiveDialog::Settings {
            return;
        }
        let Some(target) = self.dialogs.recording_hotkey else {
            return;
        };
        cx.stop_propagation();
        let ks = &ev.keystroke;
        if ks.key.eq_ignore_ascii_case("escape")
            && !ks.modifiers.control
            && !ks.modifiers.alt
            && !ks.modifiers.shift
            && !ks.modifiers.platform
        {
            dialogs::stop_hotkey_recording(self, true);
            cx.notify();
            return;
        }
        if let Some(chord) = keystroke_to_chord(ks) {
            dialogs::apply_recorded_hotkey(self, target, &chord, cx);
        }
    }

    fn on_ql_prev(&mut self, _: &QuickLookPrev, window: &mut Window, cx: &mut Context<Self>) {
        self.step_quick_look_prev(window, cx);
    }

    fn on_ql_next(&mut self, _: &QuickLookNext, window: &mut Window, cx: &mut Context<Self>) {
        self.step_quick_look_next(window, cx);
    }

    fn on_zoom_in(&mut self, _: &ZoomIn, _: &mut Window, cx: &mut Context<Self>) {
        self.adjust_quick_look_zoom(0.25, cx);
    }

    fn on_zoom_out(&mut self, _: &ZoomOut, _: &mut Window, cx: &mut Context<Self>) {
        self.adjust_quick_look_zoom(-0.25, cx);
    }

    fn on_zoom_reset(&mut self, _: &ZoomReset, _: &mut Window, cx: &mut Context<Self>) {
        self.reset_quick_look_zoom(cx);
    }

    fn list_scroll_offset(&self) -> Point<Pixels> {
        self.scroll.0.borrow().base_handle.offset()
    }

    fn start_marquee(
        &mut self,
        pos: Point<Pixels>,
        base_selection: RowSelection,
        additive: bool,
    ) {
        let origin = self.list_bounds.get().origin;
        let offset = self.list_scroll_offset();
        self.marquee = Some(MarqueeState {
            start_content: pos - origin - offset,
            current_window: pos,
            base_selection,
            additive,
            dragging: false,
            autoscroll_active: false,
        });
    }

    fn on_list_viewport_mouse_down(
        &mut self,
        ev: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if std::mem::take(&mut self.row_press_handled)
            || self.dragging
            || self.active_dialog != ActiveDialog::None
            || self.quick_look_open
            || self.results.is_empty()
        {
            return;
        }
        self.table_focus.focus(window, cx);
        self.drag_candidate = None;
        self.collapse_on_mouse_up = None;
        let additive = ev.modifiers.control;
        let base = if additive {
            self.selection.clone()
        } else {
            self.selection.clear();
            self.selected_item = None;
            RowSelection::default()
        };
        self.start_marquee(ev.position, base, additive);
        cx.notify();
    }

    fn marquee_move(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        let handle = self.scroll.0.borrow().base_handle.clone();
        let offset = handle.offset();
        let view = self.list_bounds.get();
        let Some(marquee) = self.marquee.as_mut() else {
            return;
        };
        marquee.current_window = position;
        let start_win = marquee.start_content + view.origin + offset;
        if !marquee.dragging
            && (position.x - start_win.x).abs() < px(6.0)
            && (position.y - start_win.y).abs() < px(6.0)
        {
            return;
        }
        marquee.dragging = true;
        let over = if position.y > view.bottom() {
            position.y - view.bottom()
        } else if position.y < view.top() {
            position.y - view.top()
        } else {
            px(0.0)
        };
        if over != px(0.0) {
            let max_y = handle.max_offset().y;
            let next_y = (offset.y - over * EDGE_SCROLL_FACTOR)
                .min(px(0.0))
                .max(-max_y);
            handle.set_offset(point(offset.x, next_y));
        }
        self.apply_marquee(cx);
        if over != px(0.0) {
            self.ensure_marquee_autoscroll(cx);
        }
    }

    fn ensure_marquee_autoscroll(&mut self, cx: &mut Context<Self>) {
        let Some(marquee) = self.marquee.as_mut() else {
            return;
        };
        if marquee.autoscroll_active {
            return;
        }
        marquee.autoscroll_active = true;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(33))
                    .await;
                let keep_going = this
                    .update(cx, Self::tick_marquee_autoscroll)
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        })
        .detach();
    }

    fn tick_marquee_autoscroll(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(marquee) = self.marquee.as_mut().filter(|m| m.dragging) else {
            if let Some(m) = self.marquee.as_mut() {
                m.autoscroll_active = false;
            }
            return false;
        };
        let view = self.list_bounds.get();
        let pos_y = marquee.current_window.y;
        let over = if pos_y > view.bottom() {
            pos_y - view.bottom()
        } else if pos_y < view.top() {
            pos_y - view.top()
        } else {
            marquee.autoscroll_active = false;
            return false;
        };
        let handle = self.scroll.0.borrow().base_handle.clone();
        let offset = handle.offset();
        let max_y = handle.max_offset().y;
        let next_y = (offset.y - over * EDGE_SCROLL_FACTOR)
            .min(px(0.0))
            .max(-max_y);
        if (next_y - offset.y).abs() < px(0.5) {
            if let Some(m) = self.marquee.as_mut() {
                m.autoscroll_active = false;
            }
            return false;
        }
        handle.set_offset(point(offset.x, next_y));
        self.apply_marquee(cx);
        true
    }

    fn apply_marquee(&mut self, cx: &mut Context<Self>) {
        let Some(marquee) = &self.marquee else {
            return;
        };
        let len = self.results.len();
        let view = self.list_bounds.get();
        let offset = self.list_scroll_offset();
        let start_y = marquee.start_content.y.as_f32();
        let cur_y = (marquee.current_window.y - view.origin.y - offset.y).as_f32();
        let additive = marquee.additive;
        let base_selection = marquee.base_selection.clone();

        if let Some((first, last)) = marquee_row_range(start_y, cur_y, TABLE_ROW_H, len) {
            let cursor = if cur_y >= start_y { last } else { first };
            if additive {
                self.selection =
                    base_selection.with_added_inclusive_range(first, last, cursor, len);
            } else {
                self.selection.set_inclusive_range(first, last, cursor, len);
            }
        } else if additive {
            self.selection = base_selection;
        } else {
            self.selection.clear();
        }
        self.sync_cursor_item(None, false, cx);
    }

    fn marquee_end(&mut self, cx: &mut Context<Self>) {
        if self.marquee.take().is_some() {
            cx.notify();
        }
    }

    fn cancel_marquee(&mut self, cx: &mut Context<Self>) -> bool {
        if let Some(m) = self.marquee.take() {
            self.selection = m.base_selection;
            self.sync_cursor_item(None, false, cx);
            return true;
        }
        false
    }

    fn render_marquee_overlay(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let bounds = Rc::clone(&self.list_bounds);
        let active = self.marquee.is_some();
        let this = cx.entity();
        let capture = canvas(
            move |b, _, _| bounds.set(b),
            move |_, (), window, _| {
                if !active {
                    return;
                }
                let target = this.clone();
                window.on_mouse_event(move |e: &MouseMoveEvent, phase, _, cx| {
                    if phase == DispatchPhase::Bubble {
                        target.update(cx, |this, cx| {
                            if e.pressed_button == Some(MouseButton::Left) {
                                this.marquee_move(e.position, cx);
                            } else {
                                this.marquee_end(cx);
                            }
                        });
                    }
                });
                let target = this;
                window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
                    if phase == DispatchPhase::Bubble {
                        target.update(cx, Self::marquee_end);
                    }
                });
            },
        )
        .absolute()
        .inset_0()
        .into_any_element();

        let mut out = vec![capture];
        if let Some(marquee) = self.marquee.as_ref().filter(|m| m.dragging) {
            let view = self.list_bounds.get();
            let offset = self.list_scroll_offset();
            let start = marquee.start_content + offset;
            let end = marquee.current_window - view.origin;
            let x0 = start.x.min(end.x).clamp(px(0.0), view.size.width);
            let x1 = start.x.max(end.x).clamp(px(0.0), view.size.width);
            let y0 = start.y.min(end.y).clamp(px(0.0), view.size.height);
            let y1 = start.y.max(end.y).clamp(px(0.0), view.size.height);
            let w = (x1 - x0).max(px(0.0));
            let h = (y1 - y0).max(px(0.0));
            out.push(
                div()
                    .absolute()
                    .left(x0)
                    .top(y0)
                    .w(w)
                    .h(h)
                    .rounded(px(2.0))
                    .bg(theme::marquee_fill())
                    .border_1()
                    .border_color(theme::accent())
                    .into_any_element(),
            );
        }
        out
    }

    fn on_window_mouse_move(
        &mut self,
        ev: &MouseMoveEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.marquee.is_some() {
            self.drag_candidate = None;
            return;
        }
        if self.dragging || ev.pressed_button != Some(MouseButton::Left) {
            self.drag_candidate = None;
            return;
        }
        let Some((origin, _)) = &self.drag_candidate else {
            return;
        };
        if (ev.position.x - origin.x).abs() >= px(6.0)
            || (ev.position.y - origin.y).abs() >= px(6.0)
        {
            let Some((_, row)) = self.drag_candidate.take() else {
                return;
            };
            self.collapse_on_mouse_up = None;
            let len = self.results.len();
            let paths = if self.selection.is_selected(row, len) {
                self.selected_paths(MAX_BULK_ITEMS)
            } else {
                self.results.resolve_row(row).map_or_else(Vec::new, |i| vec![i.path])
            };
            if paths.is_empty() {
                return;
            }
            self.dragging = true;
            // Defer entering Windows' modal OLE drag loop until this mouse event returns so
            // AppCell is not mutably borrowed when IDropTarget/WndProc callbacks arrive.
            cx.spawn(async move |this, cx| {
                #[cfg(windows)]
                let modal = gpui_windows::begin_modal_drag();
                let _ = drag_files_out(&paths);
                #[cfg(windows)]
                drop(modal);
                let _ = this.update(cx, |this, _| {
                    this.dragging = false;
                    this.drag_candidate = None;
                });
            })
            .detach();
        }
    }
}

fn placement_from_window(window: &Window) -> Option<SavedWindowPlacement> {
    let (bounds, maximized) = match window.window_bounds() {
        WindowBounds::Windowed(b) => (b, false),
        WindowBounds::Maximized(b) | WindowBounds::Fullscreen(b) => (b, true),
    };
    let placement = SavedWindowPlacement {
        x: f32::from(bounds.origin.x),
        y: f32::from(bounds.origin.y),
        width: f32::from(bounds.size.width),
        height: f32::from(bounds.size.height),
        maximized,
    };
    placement.is_valid().then_some(placement)
}

fn keystroke_to_chord(ks: &gpui::Keystroke) -> Option<Chord> {
    let raw_key = ks.key.trim().to_ascii_lowercase();
    if matches!(
        raw_key.as_str(),
        "" | "control"
            | "ctrl"
            | "alt"
            | "shift"
            | "platform"
            | "meta"
            | "super"
            | "win"
            | "windows"
            | "command"
            | "fn"
            | "function"
    ) {
        return None;
    }
    let key_part = if raw_key == " " {
        "space".to_owned()
    } else {
        raw_key
    };
    let mut parts = Vec::with_capacity(5);
    if ks.modifiers.control {
        parts.push("ctrl");
    }
    if ks.modifiers.alt {
        parts.push("alt");
    }
    if ks.modifiers.shift {
        parts.push("shift");
    }
    if ks.modifiers.platform {
        parts.push("win");
    }
    parts.push(&key_part);
    Chord::parse(&parts.join("-"))
}

fn handle_row_click(
    this: &mut MainWindow,
    row: usize,
    item: ResolvedItem,
    pos: Point<Pixels>,
    modifiers: Modifiers,
    window: &mut Window,
    cx: &mut Context<MainWindow>,
) {
    this.table_focus.focus(window, cx);
    this.row_press_handled = true;
    let len = this.results.len();
    this.collapse_on_mouse_up = None;

    let local_x = pos.x - this.list_bounds.get().origin.x;
    let cols = this.state.settings.read().columns.clone();
    let total_cols_w = px(cols.name + cols.path + cols.extension + cols.size + cols.date_modified);
    let name_w = px(cols.name);

    // Pressing past the rightmost column behaves like pressing empty viewport space: arm marquee.
    if local_x > total_cols_w && !modifiers.shift {
        this.drag_candidate = None;
        let additive = modifiers.control;
        let base = if additive {
            this.selection.clone()
        } else {
            this.selection.clear();
            this.selected_item = None;
            RowSelection::default()
        };
        if !this.dragging {
            this.start_marquee(pos, base, additive);
        }
        cx.notify();
        return;
    }

    if modifiers.control && modifiers.shift {
        this.selection.add_range(row, len);
        if !this.dragging && this.selection.is_selected(row, len) {
            this.drag_candidate = Some((pos, row));
        }
        this.sync_cursor_item(Some(item), false, cx);
        return;
    }

    if modifiers.shift {
        this.selection.select_range(row, len);
        if !this.dragging {
            this.drag_candidate = Some((pos, row));
        }
        this.sync_cursor_item(Some(item), false, cx);
        return;
    }

    if modifiers.control {
        let base_before = this.selection.clone();
        let now_selected = this.selection.toggle(row, len);
        if !this.dragging && local_x > name_w {
            this.drag_candidate = None;
            this.start_marquee(pos, base_before, true);
        } else if !this.dragging && now_selected {
            this.drag_candidate = Some((pos, row));
        } else {
            this.drag_candidate = None;
        }
        this.sync_cursor_item(Some(item), false, cx);
        return;
    }

    if this.selection.count(len) > 1 && this.selection.is_selected(row, len) {
        // Keep the full multi-selection intact while pressed so dragging drags all selected items;
        // if released without dragging, `on_mouse_up` collapses selection to `row`.
        this.collapse_on_mouse_up = Some(row);
        this.selection.set_cursor_only(row, len);
        if !this.dragging {
            this.drag_candidate = Some((pos, row));
        }
        this.sync_cursor_item(Some(item), false, cx);
        return;
    }

    let was_selected = this.selection.is_selected(row, len);
    this.selection.select_single(row, len);
    if !was_selected && local_x > name_w && !this.dragging {
        // Pressing on a non-Name column of an unselected row arms marquee box selection while
        // still treating a click-without-drag as selecting `row`.
        this.drag_candidate = None;
        this.start_marquee(pos, RowSelection::default(), false);
    } else if !this.dragging {
        this.drag_candidate = Some((pos, row));
    }
    this.sync_cursor_item(Some(item), false, cx);
}

fn handle_row_double_click(
    this: &mut MainWindow,
    row: usize,
    item: ResolvedItem,
    _: &mut Window,
    cx: &mut Context<MainWindow>,
) {
    this.row_press_handled = true;
    this.marquee = None;
    this.drag_candidate = None;
    this.collapse_on_mouse_up = None;
    let len = this.results.len();
    this.selection.select_single(row, len);
    this.sync_cursor_item(Some(item.clone()), false, cx);
    open_item(&item.path);
    this.state.record_open(&item.path, item.is_dir);
}

fn handle_row_right_click(
    this: &mut MainWindow,
    row: usize,
    item: ResolvedItem,
    extended: bool,
    window: &mut Window,
    cx: &mut Context<MainWindow>,
) {
    this.table_focus.focus(window, cx);
    this.row_press_handled = true;
    this.marquee = None;
    this.collapse_on_mouse_up = None;
    let len = this.results.len();
    let paths = if this.selection.is_selected(row, len) {
        this.selection.set_cursor_only(row, len);
        this.sync_cursor_item(Some(item.clone()), false, cx);
        let selected = this.selected_paths(256);
        if selected.is_empty() {
            vec![item.path]
        } else {
            selected
        }
    } else {
        this.selection.select_single(row, len);
        this.sync_cursor_item(Some(item.clone()), false, cx);
        vec![item.path]
    };
    show_shell_context_menu(paths, None, extended);
}

impl Focusable for MainWindow {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for MainWindow {
    #[expect(
        clippy::too_many_lines,
        reason = "main window layout reads best cleanly in one top-to-bottom render method"
    )]
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let s = i18n::strings();
        let settings = self.state.settings.read().clone();
        let widths: ColumnWidths = settings.columns.clone();
        let filters = self.state.filters.read().filters.clone();
        let bookmarks = self.state.bookmarks.read().bookmarks.clone();
        let status = self.state.index_status();
        let total_matches = self.results.len();
        let table_focused = self.table_focus.is_focused(window);
        let selected_dir_size = self
            .selected_item
            .as_ref()
            .filter(|i| i.is_dir && settings.show_folder_sizes)
            .and_then(|i| self.state.dir_size_or_request(&i.path));

        let filter_strip = filters.iter().fold(
            div()
                .flex()
                .items_center()
                .gap(px(4.0))
                .overflow_hidden(),
            |bar, f| {
                let fid = f.id.clone();
                let active = self.active_filter_id == f.id;
                bar.child(pill_toggle(
                    format!("flt-pill-{}", f.id),
                    i18n::builtin_filter_label(&f.id, &f.name),
                    active,
                    cx.listener(move |this, _, _, cx| {
                        this.active_filter_id.clone_from(&fid);
                        this.refresh_search(cx);
                    }),
                ))
            },
        );

        let bookmark_strip = bookmarks.iter().take(4).fold(
            div().flex().items_center().gap(px(4.0)),
            |bar, b| {
                let bm = b.clone();
                bar.child(pill_toggle(
                    format!("bm-pill-{}", b.id),
                    format!("★ {}", i18n::starter_bookmark_label(&b.id, &b.name)),
                    false,
                    cx.listener(move |this, _, _, cx| {
                        this.apply_bookmark(&bm, cx);
                    }),
                ))
            },
        );

        let results_clone = self.results.clone();
        let parsed_clone = self.parsed_query.clone();
        let selection_clone = self.selection.clone();
        let show_folder_sizes = settings.show_folder_sizes;
        let state_for_rows = Arc::clone(&self.state);
        let widths_for_rows = widths.clone();

        let list = uniform_list(
            "main-result-list",
            total_matches,
            cx.processor(move |this, range: Range<usize>, _, cx| {
                let cb = RowCallbacks {
                    click: handle_row_click,
                    double_click: handle_row_double_click,
                    right_click: handle_row_right_click,
                };
                let _ = &this.sort;
                render_rows(
                    &state_for_rows,
                    &results_clone,
                    parsed_clone.as_ref(),
                    &widths_for_rows,
                    &selection_clone,
                    show_folder_sizes,
                    table_focused,
                    range,
                    &cb,
                    cx,
                )
            }),
        )
        .track_scroll(&self.scroll)
        .size_full();

        let (live_label, live_color) = if let Some(n) = status.scanning {
            (i18n::fmt_scanning(n), theme::warning())
        } else if status.live {
            (s.usn_live.to_owned(), theme::success())
        } else {
            (s.folder_watch.to_owned(), theme::text_muted())
        };
        let indexed_str = status
            .count
            .map_or_else(|| s.building_index.to_owned(), i18n::fmt_indexed);
        let net_badge = (status.network_total > 0).then(|| {
            let txt = i18n::fmt_network_status(status.network_online, status.network_offline);
            let col = if status.network_offline == 0 {
                theme::success()
            } else {
                theme::warning()
            };
            (txt, col)
        });

        let preview_panel = if settings.show_preview {
            let preview_data = self.state.current_preview();
            Some(render_preview_pane(
                self.selected_item.as_ref(),
                &preview_data,
                selected_dir_size,
            ))
        } else {
            None
        };

        let quick_look = (self.quick_look_open && self.active_dialog == ActiveDialog::None)
            .then(|| {
                let item = self.selected_item.as_ref()?;
                let preview_data = self.state.current_preview();
                Some(render_quick_look_overlay(
                    &self.state,
                    item,
                    &preview_data,
                    self.selection.cursor().unwrap_or(0),
                    total_matches,
                    self.quick_look_zoom,
                    cx,
                ))
            })
            .flatten();

        let modal = match self.active_dialog {
            ActiveDialog::None => None,
            ActiveDialog::Settings => {
                Some(render_settings_modal(&self.state, &self.dialogs, self.settings_tab, cx))
            }
            ActiveDialog::FilterManager => {
                let cur_q = self.search_input.read(cx).committed_text();
                Some(render_filter_manager_modal(
                    &self.state,
                    &self.dialogs,
                    &self.active_filter_id,
                    &cur_q,
                    self.sort,
                    cx,
                ))
            }
        };

        let selected_count = self.selection.count(total_matches);
        let multi_status = (selected_count > 1).then(|| {
            let total_size_str = if selected_count <= 2_000 {
                let total_bytes: u64 = self
                    .selected_items(2_000)
                    .iter()
                    .filter(|i| !i.is_dir)
                    .map(|i| i.size)
                    .sum();
                Some(crate::windows::format_size(total_bytes))
            } else {
                None
            };
            i18n::fmt_selected_summary(selected_count, total_size_str.as_deref())
        });

        let (ver_label, ver_color) = match self.state.update_status() {
            UpdateStatus::Available(info) => (format!("⬆ v{}", info.version), theme::accent()),
            _ => (format!("v{}", build_info::VERSION), theme::text_muted()),
        };

        div()
            .id("main-window-root")
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme::bg())
            .text_color(theme::text())
            .ui_font()
            .key_context(CONTEXT)
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::on_focus_search))
            .on_action(cx.listener(Self::on_row_up))
            .on_action(cx.listener(Self::on_row_down))
            .on_action(cx.listener(Self::on_page_up))
            .on_action(cx.listener(Self::on_page_down))
            .on_action(cx.listener(Self::on_home))
            .on_action(cx.listener(Self::on_end))
            .on_action(cx.listener(Self::on_select_all))
            .on_action(cx.listener(Self::on_extend_row_up))
            .on_action(cx.listener(Self::on_extend_row_down))
            .on_action(cx.listener(Self::on_extend_row_page_up))
            .on_action(cx.listener(Self::on_extend_row_page_down))
            .on_action(cx.listener(Self::on_extend_row_home))
            .on_action(cx.listener(Self::on_extend_row_end))
            .on_action(cx.listener(Self::on_open_selected))
            .on_action(cx.listener(Self::on_reveal_selected))
            .on_action(cx.listener(Self::on_copy_paths))
            .on_action(cx.listener(Self::on_copy_files))
            .on_action(cx.listener(Self::on_trash_selected))
            .on_action(cx.listener(Self::on_delete_permanent))
            .on_action(cx.listener(Self::on_props))
            .on_action(cx.listener(Self::on_rebuild))
            .on_action(cx.listener(Self::on_toggle_quick_look))
            .on_action(cx.listener(Self::on_dismiss_overlay))
            .on_action(cx.listener(Self::on_ql_prev))
            .on_action(cx.listener(Self::on_ql_next))
            .on_action(cx.listener(Self::on_zoom_in))
            .on_action(cx.listener(Self::on_zoom_out))
            .on_action(cx.listener(Self::on_zoom_reset))
            .on_key_down(cx.listener(Self::on_hotkey_record_keydown))
            .on_mouse_move(cx.listener(Self::on_window_mouse_move))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.drag_candidate = None;
                    if let Some(row) = this.collapse_on_mouse_up.take() {
                        let len = this.results.len();
                        this.selection.select_single(row, len);
                        this.sync_cursor_item(None, false, cx);
                    }
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, _, _| {
                    this.drag_candidate = None;
                    this.collapse_on_mouse_up = None;
                }),
            )
            // Search & action bar
            .child(
                div()
                    .px(px(10.0))
                    .py(px(8.0))
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .bg(theme::surface_alt())
                    .border_b_1()
                    .border_color(theme::border())
                    .child(
                        div()
                            .flex_1()
                            .h(px(30.0))
                            .px(px(10.0))
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .rounded(theme::r_md())
                            .border_1()
                            .border_color(theme::border_strong())
                            .bg(theme::surface())
                            .child(div().text_size(px(13.0)).text_color(theme::accent()).child("⌕"))
                            .child(div().flex_1().text_size(px(13.0)).child(self.search_input.clone())),
                    )
                    .child(pill_toggle("mod-case", "Aa", self.modifiers.case_sensitive, cx.listener(|this, _, _, cx| {
                        this.modifiers.case_sensitive = !this.modifiers.case_sensitive;
                        this.refresh_search(cx);
                    })))
                    .child(pill_toggle("mod-ww", "\\b", self.modifiers.whole_word, cx.listener(|this, _, _, cx| {
                        this.modifiers.whole_word = !this.modifiers.whole_word;
                        this.refresh_search(cx);
                    })))
                    .child(pill_toggle("mod-path", "\\", self.modifiers.match_path, cx.listener(|this, _, _, cx| {
                        this.modifiers.match_path = !this.modifiers.match_path;
                        this.refresh_search(cx);
                    })))
                    .child(pill_toggle("mod-regex", ".*", self.modifiers.regex, cx.listener(|this, _, _, cx| {
                        this.modifiers.regex = !this.modifiers.regex;
                        this.refresh_search(cx);
                    })))
                    .child(pill_toggle("mod-py", "拼", self.modifiers.pinyin, cx.listener(|this, _, _, cx| {
                        this.modifiers.pinyin = !this.modifiers.pinyin;
                        this.refresh_search(cx);
                    })))
                    .child(pill_toggle("btn-preview", s.btn_preview, settings.show_preview, cx.listener(|this, _, _, cx| {
                        let mut next = this.state.settings.read().clone();
                        next.show_preview = !next.show_preview;
                        let enabled = next.show_preview;
                        this.state.update_settings(next);
                        if enabled && let Some(item) = &this.selected_item {
                            let raw = this.search_input.read(cx).committed_text();
                            this.state.request_preview(
                                item.path.clone(),
                                item.is_dir,
                                item.cloud,
                                extract_content_needle(&raw),
                                this.quick_look_pdf_page,
                            );
                        }
                        cx.notify();
                    })))
                    .child(action_button("btn-launcher", s.btn_launcher, false, cx.listener(|this, _, _, _| {
                        let _ = this.state.ui_tx.send(UiEvent::ToggleLauncher);
                    })))
                    .child(action_button("btn-filters", s.btn_filters, false, cx.listener(|this, _, _, cx| {
                        this.active_dialog = ActiveDialog::FilterManager;
                        cx.notify();
                    })))
                    .child(action_button("btn-settings", s.btn_settings, false, cx.listener(|this, _, _, cx| {
                        this.active_dialog = ActiveDialog::Settings;
                        cx.notify();
                    }))),
            )
            // Filter & bookmark bar
            .child(
                div()
                    .px(px(10.0))
                    .py(px(5.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .bg(theme::surface())
                    .border_b_1()
                    .border_color(theme::border())
                    .child(filter_strip)
                    .child(bookmark_strip),
            )
            // Center table + collapsible preview
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(
                        div()
                            .id("table-focus-region")
                            .key_context(TABLE_CONTEXT)
                            .track_focus(&self.table_focus)
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .flex()
                            .flex_col()
                            .bg(theme::surface())
                            .child(render_header(&widths, self.sort, cx, |this, col, _, cx| {
                                this.toggle_sort(col, cx);
                            }))
                            .when(total_matches == 0, |d| {
                                d.child(
                                    div()
                                        .flex_1()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .text_size(px(13.0))
                                        .text_color(theme::text_placeholder())
                                        .child(s.empty_results),
                                )
                            })
                            .when(total_matches > 0, |d| {
                                d.child(
                                    div()
                                        .id("result-list-viewport")
                                        .relative()
                                        .flex_1()
                                        .min_h_0()
                                        .overflow_hidden()
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(Self::on_list_viewport_mouse_down),
                                        )
                                        .child(list)
                                        .children(self.render_marquee_overlay(cx)),
                                )
                            }),
                    )
                    .when_some(preview_panel, gpui::ParentElement::child),
            )
            // Status bar
            .child(
                div()
                    .h(px(24.0))
                    .px(px(10.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .bg(theme::surface_alt())
                    .border_t_1()
                    .border_color(theme::border())
                    .text_size(px(11.5))
                    .text_color(theme::text_muted())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(12.0))
                            .child(i18n::fmt_objects_summary(total_matches, &indexed_str))
                            .child(format!("{:.1} ms", self.last_elapsed_ms))
                            .when_some(multi_status, |d, summary| {
                                d.child(div().text_color(theme::accent()).child(summary))
                            })
                            .when(selected_count <= 1, |d| {
                                d.when_some(self.selected_item.as_ref(), |d, it| {
                                    let p = it.path.clone();
                                    d.child(
                                        div()
                                            .id("status-term")
                                            .cursor(gpui::CursorStyle::PointingHand)
                                            .hover(|s| s.text_color(theme::accent()))
                                            .on_click(move |_, _, _| {
                                                open_terminal(&p);
                                            })
                                            .child(format!("▸ {}", it.path.display())),
                                    )
                                })
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(12.0))
                            .child(
                                div()
                                    .id("status-version-pill")
                                    .cursor(gpui::CursorStyle::PointingHand)
                                    .text_color(ver_color)
                                    .hover(|s| s.text_color(theme::accent()))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.settings_tab = SettingsTab::Updates;
                                        this.active_dialog = ActiveDialog::Settings;
                                        cx.notify();
                                    }))
                                    .child(ver_label),
                            )
                            .when_some(net_badge, |d, (txt, col)| {
                                d.child(
                                    div()
                                        .id("status-net-pill")
                                        .cursor(gpui::CursorStyle::PointingHand)
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.settings_tab = SettingsTab::Indexes;
                                            this.active_dialog = ActiveDialog::Settings;
                                            cx.notify();
                                        }))
                                        .child(status_pill(txt, col)),
                                )
                            })
                            .child(status_pill(live_label, live_color)),
                    ),
            )
            .when_some(modal, gpui::ParentElement::child)
            .when_some(quick_look, gpui::ParentElement::child)
    }
}
