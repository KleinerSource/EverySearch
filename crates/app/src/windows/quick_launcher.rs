//! Spotlight/Raycast-style floating Quick Launcher toggled via global hotkey (`Alt+Space`).

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use everysearch_engine::{IndexHit, NameMatch};
use everysearch_platform::windows::shell::{open_item, reveal_in_explorer};
use everysearch_ui::text_input::{InputEvent, TextInput};
use everysearch_ui::theme::{self, LAUNCHER_ROW_H, UiFont as _};
use gpui::{
    App, Context, Entity, FocusHandle, Focusable, KeyBinding, MouseButton, Render,
    ScrollStrategy, Styled as _, Subscription, UniformListScrollHandle, Window, actions, div, img,
    prelude::*, px, uniform_list,
};

use crate::i18n;
use crate::state::{AppState, UiEvent};
use crate::windows::{format_size, parent_path_string_from_path};

actions!(
    quick_launcher,
    [
        /// Moves selection up one item.
        MoveUp,
        /// Moves selection down one item.
        MoveDown,
        /// Reveals selected item in File Explorer.
        RevealSelected,
        /// Hands query off to the Classic Main Window.
        HandOffToMain,
    ]
);

const CONTEXT: &str = "QuickLauncher";

/// Registers keyboard shortcuts for the Quick Launcher window.
pub(crate) fn bind_keys(cx: &mut App) {
    let ctx = Some(CONTEXT);
    cx.bind_keys([
        KeyBinding::new("up", MoveUp, ctx),
        KeyBinding::new("down", MoveDown, ctx),
        KeyBinding::new("ctrl-enter", RevealSelected, ctx),
        KeyBinding::new("tab", HandOffToMain, ctx),
        KeyBinding::new("shift-enter", HandOffToMain, ctx),
    ]);
}

#[derive(Clone)]
struct LauncherItem {
    path: PathBuf,
    name: String,
    is_dir: bool,
    size: u64,
    score: u64,
}

/// Spotlight-like quick search launcher entity.
pub(crate) struct QuickLauncher {
    state: Arc<AppState>,
    input: Entity<TextInput>,
    hits: Vec<LauncherItem>,
    selected: usize,
    focus_handle: FocusHandle,
    scroll: UniformListScrollHandle,
    opened_at: Instant,
    _subs: Vec<Subscription>,
}

impl QuickLauncher {
    pub(crate) fn new(
        state: Arc<AppState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| {
            TextInput::new(i18n::strings().launcher_placeholder, cx)
        });
        input.update(cx, |i, cx| i.focus(window, cx));
        let focus_handle = cx.focus_handle();
        let sub_input = cx.subscribe(&input, |this, _, event: &InputEvent, cx| match event {
            InputEvent::Changed => this.run_query(cx),
            InputEvent::Confirm => this.open_selected(false, cx),
            InputEvent::Cancel => {
                this.hits.clear();
                let _ = this.state.ui_tx.send(UiEvent::ToggleLauncher);
            }
        });
        let sub_blur = cx.observe_window_activation(window, |this, win, _| {
            if this.opened_at.elapsed() >= std::time::Duration::from_millis(150)
                && !win.is_window_active()
            {
                win.remove_window();
            }
        });
        let mut me = Self {
            state,
            input,
            hits: Vec::new(),
            selected: 0,
            focus_handle,
            scroll: UniformListScrollHandle::new(),
            opened_at: Instant::now(),
            _subs: vec![sub_input, sub_blur],
        };
        me.run_query(cx);
        me
    }

    pub(crate) fn focus_input(&self, window: &mut Window, cx: &mut App) {
        let fh = self.input.focus_handle(cx);
        fh.focus(window, cx);
    }

    pub(crate) fn sync_language(&mut self, cx: &mut Context<Self>) {
        self.input
            .update(cx, |i, cx| i.set_placeholder(i18n::strings().launcher_placeholder, cx));
        cx.notify();
    }

    pub(crate) fn run_query(&mut self, cx: &mut Context<Self>) {
        let query = self.input.read(cx).committed_text();
        let trimmed = query.trim();
        let show_hidden = self.state.settings.read().show_hidden;
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let snap = self.state.frecency.lock().snapshot(now);

        if trimmed.is_empty() {
            let mut recent: Vec<LauncherItem> = snap
                .items()
                .iter()
                .take(12)
                .map(|item| {
                    let name = file_name_of(&item.path);
                    let is_dir = item.path.is_dir();
                    LauncherItem {
                        path: item.path.clone(),
                        name,
                        is_dir,
                        size: 0,
                        score: (item.value * 1000.0) as u64,
                    }
                })
                .collect();
            if recent.is_empty() {
                let cancel = AtomicBool::new(false);
                recent = self
                    .state
                    .search_until(
                        "",
                        AppState::clock_now(),
                        NameMatch::Any,
                        16,
                        show_hidden,
                        &cancel,
                    )
                    .into_iter()
                    .map(|h| to_item(h, "", &snap))
                    .collect();
            }
            self.hits = recent;
            self.selected = 0;
            cx.notify();
            return;
        }

        let cancel = AtomicBool::new(false);
        let needle_low = trimmed.to_ascii_lowercase();
        let mut results: Vec<LauncherItem> = self
            .state
            .search_until(
                trimmed,
                AppState::clock_now(),
                NameMatch::Any,
                64,
                show_hidden,
                &cancel,
            )
            .into_iter()
            .map(|h| to_item(h, &needle_low, &snap))
            .collect();
        results.sort_by_key(|b| std::cmp::Reverse(b.score));
        results.truncate(24);
        self.hits = results;
        self.selected = 0;
        cx.notify();
    }

    fn move_up(&mut self, _: &MoveUp, _: &mut Window, cx: &mut Context<Self>) {
        if self.selected > 0 {
            self.selected -= 1;
            self.scroll.scroll_to_item(self.selected, ScrollStrategy::Nearest);
            cx.notify();
        }
    }

    fn move_down(&mut self, _: &MoveDown, _: &mut Window, cx: &mut Context<Self>) {
        if !self.hits.is_empty() && self.selected + 1 < self.hits.len() {
            self.selected += 1;
            self.scroll.scroll_to_item(self.selected, ScrollStrategy::Nearest);
            cx.notify();
        }
    }

    fn reveal_selected(&mut self, _: &RevealSelected, window: &mut Window, cx: &mut Context<Self>) {
        self.open_selected(true, cx);
        window.remove_window();
    }

    fn handoff(&mut self, _: &HandOffToMain, window: &mut Window, cx: &mut Context<Self>) {
        let q = self.input.read(cx).committed_text();
        let _ = self.state.ui_tx.send(UiEvent::ShowMainWithQuery(q));
        window.remove_window();
    }

    fn open_selected(&mut self, reveal: bool, cx: &mut Context<Self>) {
        let Some(hit) = self.hits.get(self.selected).cloned() else {
            return;
        };
        if reveal {
            reveal_in_explorer(&hit.path);
        } else {
            open_item(&hit.path);
        }
        self.state.record_open(&hit.path, hit.is_dir);
        let _ = self.state.ui_tx.send(UiEvent::ToggleLauncher);
        cx.notify();
    }
}

fn file_name_of(path: &std::path::Path) -> String {
    path.file_name().map_or_else(
        || path.to_string_lossy().into_owned(),
        |n| n.to_string_lossy().into_owned(),
    )
}

fn to_item(
    hit: IndexHit,
    needle_low: &str,
    frecency: &everysearch_engine::frecency::FrecencySnapshot,
) -> LauncherItem {
    let name = file_name_of(&hit.path);
    let mut score = u64::from(hit.score());
    if !needle_low.is_empty() {
        let name_low = name.to_ascii_lowercase();
        if name_low == needle_low {
            score += 5000;
        } else if name_low.starts_with(needle_low) {
            score += 2000;
        } else if name_low.contains(needle_low) {
            score += 600;
        }
    }
    let key = everysearch_engine::path::key(&hit.path);
    score += (frecency.value_of(&key) * 800.0) as u64;
    LauncherItem {
        path: hit.path,
        name,
        is_dir: hit.is_dir,
        size: hit.size,
        score,
    }
}

impl Focusable for QuickLauncher {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for QuickLauncher {
    #[expect(
        clippy::too_many_lines,
        reason = "Quick Launcher view layout reads cleanly in one render method"
    )]
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let s = i18n::strings();
        let folder_lbl = s.preview_folder;
        let row_count = self.hits.len();
        let list = uniform_list(
            "launcher-list",
            row_count,
            cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                let mut out = Vec::with_capacity(range.len());
                for ix in range {
                    let Some(hit) = this.hits.get(ix) else {
                        continue;
                    };
                    let selected = ix == this.selected;
                    let parent = parent_path_string_from_path(&hit.path);
                    let icon = this.state.icon_or_request(&hit.path, hit.is_dir);
                    let size_txt = if hit.is_dir {
                        folder_lbl.to_owned()
                    } else {
                        format_size(hit.size)
                    };
                    let hit_open = hit.clone();

                    let icon_el = if let Some(ri) = icon {
                        img(ri).size(px(20.0)).flex_shrink_0().into_any_element()
                    } else {
                        div()
                            .w(px(20.0))
                            .h(px(20.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(12.0))
                            .child(if hit.is_dir { "📁" } else { "📄" })
                            .into_any_element()
                    };

                    out.push(
                        div()
                            .id(("ql-row", ix))
                            .w_full()
                            .h(px(LAUNCHER_ROW_H))
                            .px(px(14.0))
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(10.0))
                            .bg(if selected {
                                theme::accent_subtle()
                            } else {
                                gpui::transparent_black()
                            })
                            .hover(|s| s.bg(theme::row_hover()))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, ev: &gpui::MouseDownEvent, win, cx| {
                                    this.selected = ix;
                                    if ev.click_count >= 2 {
                                        open_item(&hit_open.path);
                                        this.state.record_open(&hit_open.path, hit_open.is_dir);
                                        win.remove_window();
                                    } else {
                                        cx.notify();
                                    }
                                }),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .items_center()
                                    .gap(px(10.0))
                                    .child(icon_el)
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .flex()
                                            .flex_col()
                                            .child(
                                                div()
                                                    .text_size(px(13.0))
                                                    .text_color(theme::text())
                                                    .truncate()
                                                    .child(hit.name.clone()),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(11.0))
                                                    .text_color(theme::text_muted())
                                                    .truncate()
                                                    .child(parent),
                                            ),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .mono_font()
                                    .text_color(theme::text_muted())
                                    .child(size_txt),
                            )
                            .into_any_element(),
                    );
                }
                out
            }),
        )
        .track_scroll(&self.scroll)
        .flex_1();

        div()
            .id("quick-launcher-root")
            .size_full()
            .flex()
            .flex_col()
            .rounded(theme::r_lg())
            .border_1()
            .border_color(theme::border_strong())
            .bg(theme::launcher_bg())
            .text_color(theme::text())
            .ui_font()
            .key_context(CONTEXT)
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::move_up))
            .on_action(cx.listener(Self::move_down))
            .on_action(cx.listener(Self::reveal_selected))
            .on_action(cx.listener(Self::handoff))
            .child(
                div()
                    .h(px(52.0))
                    .px(px(16.0))
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .border_b_1()
                    .border_color(theme::border())
                    .child(div().text_size(px(16.0)).text_color(theme::accent()).child("⌕"))
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(16.0))
                            .child(self.input.clone()),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .when(row_count == 0, |d| {
                        d.items_center()
                            .justify_center()
                            .text_size(px(13.0))
                            .text_color(theme::text_placeholder())
                            .child(s.empty_results)
                    })
                    .when(row_count > 0, |d| d.child(list)),
            )
            .child(
                div()
                    .h(px(28.0))
                    .px(px(14.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .border_t_1()
                    .border_color(theme::border())
                    .bg(theme::surface_alt())
                    .text_size(px(11.0))
                    .text_color(theme::text_muted())
                    .child(s.launcher_footer_left)
                    .child(s.launcher_footer_right),
            )
    }
}
