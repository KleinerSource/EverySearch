//! Virtualized high-density multi-column results table for the Classic Main Window.

use std::collections::BTreeSet;
use std::ops::Range;
use std::sync::Arc;

use everysearch_engine::{
    MultiResultSet, ParsedQuery, ResolvedItem, SortColumn, SortOrder, SortSpec,
};
use everysearch_ui::components::highlighted_text;
use everysearch_ui::theme::{self, TABLE_HEADER_H, TABLE_ROW_H, UiFont as _};
use gpui::{
    AnyElement, Context, CursorStyle, FontWeight, IntoElement, Modifiers, MouseButton, Pixels,
    Point, Styled as _, Window, div, img, prelude::*, px,
};

use crate::i18n;
use crate::settings::ColumnWidths;
use crate::state::AppState;
use crate::windows::{format_modified, format_size, parent_path_string};

/// Renders the clickable sortable column header row.
pub(crate) fn render_header<T: 'static>(
    widths: &ColumnWidths,
    sort: SortSpec,
    cx: &mut Context<T>,
    on_sort: impl Fn(&mut T, SortColumn, &mut Window, &mut Context<T>) + Clone + 'static,
) -> AnyElement {
    let col_hdr = |id: &'static str,
                   title: &'static str,
                   col: SortColumn,
                   width: f32,
                   right_align: bool| {
        let on_sort = on_sort.clone();
        let active = sort.column == col;
        let arrow = if active {
            match sort.order {
                SortOrder::Asc => " ▲",
                SortOrder::Desc => " ▼",
            }
        } else {
            ""
        };
        div()
            .id(id)
            .w(px(width))
            .h(px(TABLE_HEADER_H))
            .px(px(8.0))
            .flex_shrink_0()
            .flex()
            .items_center()
            .when(right_align, gpui::Styled::justify_end)
            .border_r_1()
            .border_color(theme::border())
            .text_size(px(11.5))
            .font_weight(if active {
                FontWeight::SEMIBOLD
            } else {
                FontWeight::MEDIUM
            })
            .text_color(if active {
                theme::accent()
            } else {
                theme::text_muted()
            })
            .cursor(CursorStyle::PointingHand)
            .hover(|s| s.bg(theme::row_hover()))
            .on_click(cx.listener(move |this, _, window, cx| {
                on_sort(this, col, window, cx);
            }))
            .child(format!("{title}{arrow}"))
    };

    let s = i18n::strings();
    div()
        .w_full()
        .h(px(TABLE_HEADER_H))
        .flex()
        .items_center()
        .bg(theme::surface_alt())
        .border_b_1()
        .border_color(theme::border_strong())
        .ui_font()
        .child(col_hdr("hdr-name", s.col_name, SortColumn::Name, widths.name, false))
        .child(col_hdr("hdr-path", s.col_path, SortColumn::Path, widths.path, false))
        .child(col_hdr(
            "hdr-ext",
            s.col_ext,
            SortColumn::Extension,
            widths.extension,
            false,
        ))
        .child(col_hdr("hdr-size", s.col_size, SortColumn::Size, widths.size, true))
        .child(col_hdr(
            "hdr-dm",
            s.col_dm,
            SortColumn::DateModified,
            widths.date_modified,
            false,
        ))
        .into_any_element()
}

/// O(1)-memory multi-row selection state supporting millions of virtualized rows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct RowSelection {
    cursor: Option<usize>,
    anchor: Option<usize>,
    base_range: Option<(usize, usize)>,
    toggled: BTreeSet<usize>,
}

impl RowSelection {
    pub(crate) fn clear(&mut self) {
        self.cursor = None;
        self.anchor = None;
        self.base_range = None;
        self.toggled.clear();
    }

    pub(crate) const fn cursor(&self) -> Option<usize> {
        self.cursor
    }

    fn in_base(&self, row: usize) -> bool {
        self.base_range.is_some_and(|(lo, hi)| row >= lo && row <= hi)
    }

    pub(crate) fn is_selected(&self, row: usize, len: usize) -> bool {
        row < len && (self.in_base(row) ^ self.toggled.contains(&row))
    }

    pub(crate) fn count(&self, len: usize) -> usize {
        if len == 0 {
            return 0;
        }
        let max_idx = len - 1;
        let mut total = match self.base_range {
            Some((lo, hi)) if lo <= max_idx => hi.min(max_idx) - lo + 1,
            _ => 0,
        };
        for &r in self.toggled.range(..len) {
            if self.in_base(r) {
                total = total.saturating_sub(1);
            } else {
                total += 1;
            }
        }
        total
    }

    pub(crate) fn select_single(&mut self, row: usize, len: usize) {
        if len == 0 {
            self.clear();
            return;
        }
        let r = row.min(len - 1);
        self.cursor = Some(r);
        self.anchor = Some(r);
        self.base_range = Some((r, r));
        self.toggled.clear();
    }

    pub(crate) fn select_all(&mut self, len: usize) {
        if len == 0 {
            self.clear();
            return;
        }
        let max_idx = len - 1;
        let cur = self.cursor.map_or(0, |c| c.min(max_idx));
        self.cursor = Some(cur);
        self.anchor.get_or_insert(cur);
        if let Some(a) = self.anchor {
            self.anchor = Some(a.min(max_idx));
        }
        self.base_range = Some((0, max_idx));
        self.toggled.clear();
    }

    /// Toggles membership of `row` (`Ctrl+Click`) and returns whether `row` is now selected.
    pub(crate) fn toggle(&mut self, row: usize, len: usize) -> bool {
        if len == 0 {
            self.clear();
            return false;
        }
        let r = row.min(len - 1);
        let was_selected = self.is_selected(r, len);
        if !self.toggled.remove(&r) {
            self.toggled.insert(r);
        }
        self.cursor = Some(r);
        self.anchor = Some(r);
        !was_selected
    }

    /// Selects a contiguous range from `anchor` to `target` (`Shift+Click` / `Shift+Arrows`).
    pub(crate) fn select_range(&mut self, target: usize, len: usize) {
        if len == 0 {
            self.clear();
            return;
        }
        let t = target.min(len - 1);
        let a = self.anchor.unwrap_or(t).min(len - 1);
        let (lo, hi) = if a <= t { (a, t) } else { (t, a) };
        self.anchor = Some(a);
        self.cursor = Some(t);
        self.base_range = Some((lo, hi));
        self.toggled.clear();
    }

    /// Adds `anchor..=target` to the existing selection without clearing earlier items (`Ctrl+Shift+Click`).
    pub(crate) fn add_range(&mut self, target: usize, len: usize) {
        if len == 0 {
            self.clear();
            return;
        }
        let t = target.min(len - 1);
        let a = self.anchor.unwrap_or(t).min(len - 1);
        let (lo, hi) = if a <= t { (a, t) } else { (t, a) };
        self.anchor = Some(a);
        self.cursor = Some(t);
        self.merge_interval(lo, hi);
    }

    pub(crate) fn set_inclusive_range(
        &mut self,
        first: usize,
        last: usize,
        cursor: usize,
        len: usize,
    ) {
        if len == 0 {
            self.clear();
            return;
        }
        let f = first.min(len - 1);
        let l = last.min(len - 1);
        let (lo, hi) = if f <= l { (f, l) } else { (l, f) };
        self.anchor = Some(f);
        self.cursor = Some(cursor.min(len - 1));
        self.base_range = Some((lo, hi));
        self.toggled.clear();
    }

    pub(crate) fn with_added_inclusive_range(
        &self,
        first: usize,
        last: usize,
        cursor: usize,
        len: usize,
    ) -> Self {
        let mut next = self.clone();
        if len == 0 {
            next.clear();
            return next;
        }
        let f = first.min(len - 1);
        let l = last.min(len - 1);
        let (lo, hi) = if f <= l { (f, l) } else { (l, f) };
        next.anchor = Some(f);
        next.cursor = Some(cursor.min(len - 1));
        next.merge_interval(lo, hi);
        next
    }

    fn merge_interval(&mut self, lo: usize, hi: usize) {
        if let Some((b_lo, b_hi)) = self.base_range
            && hi - lo > 64
            && lo <= b_hi.saturating_add(1)
            && hi.saturating_add(1) >= b_lo
        {
            self.base_range = Some((b_lo.min(lo), b_hi.max(hi)));
            self.toggled.retain(|&r| r < lo || r > hi);
            return;
        }
        if self.base_range.is_none() && hi - lo > 64 {
            self.base_range = Some((lo, hi));
            self.toggled.retain(|&r| r < lo || r > hi);
            return;
        }
        if hi - lo <= 10_000 {
            for r in lo..=hi {
                if self.in_base(r) {
                    self.toggled.remove(&r);
                } else {
                    self.toggled.insert(r);
                }
            }
        } else {
            self.base_range = Some((lo, hi));
            self.toggled.retain(|&r| r < lo || r > hi);
        }
    }

    pub(crate) fn set_cursor_only(&mut self, row: usize, len: usize) {
        if len == 0 {
            self.clear();
            return;
        }
        let r = row.min(len - 1);
        self.cursor = Some(r);
        self.anchor = Some(r);
    }

    pub(crate) fn clamp_to_len(&mut self, len: usize) {
        if len == 0 {
            self.clear();
            return;
        }
        let max_idx = len - 1;
        self.cursor = self.cursor.map(|c| c.min(max_idx));
        self.anchor = self.anchor.map(|a| a.min(max_idx));
        self.base_range = match self.base_range {
            Some((lo, hi)) if lo <= max_idx => Some((lo, hi.min(max_idx))),
            _ => None,
        };
        self.toggled.retain(|&r| r <= max_idx);
    }

    pub(crate) fn selected_indices(&self, len: usize, cap: usize) -> Vec<usize> {
        if len == 0 || cap == 0 {
            return Vec::new();
        }
        let mut out = Vec::new();
        match self.base_range {
            None => {
                for &r in self.toggled.range(..len) {
                    out.push(r);
                    if out.len() >= cap {
                        break;
                    }
                }
            }
            Some((lo, hi)) => {
                let lo_c = lo.min(len);
                let hi_c = hi.min(len - 1);
                for &r in self.toggled.range(..lo_c) {
                    out.push(r);
                    if out.len() >= cap {
                        return out;
                    }
                }
                if lo <= hi_c {
                    for r in lo..=hi_c {
                        if !self.toggled.contains(&r) {
                            out.push(r);
                            if out.len() >= cap {
                                return out;
                            }
                        }
                    }
                }
                for &r in self.toggled.range(hi_c.saturating_add(1)..len) {
                    out.push(r);
                    if out.len() >= cap {
                        break;
                    }
                }
            }
        }
        out
    }
}

/// Computes the inclusive `[first, last]` row indices intersected by a vertical marquee span
/// `[start_y, end_y]` in list content coordinates.
pub(crate) fn marquee_row_range(
    start_y: f32,
    end_y: f32,
    row_height: f32,
    total_rows: usize,
) -> Option<(usize, usize)> {
    if total_rows == 0 || row_height <= 0.0 {
        return None;
    }
    let y0 = start_y.min(end_y);
    let y1 = start_y.max(end_y);
    let content_h = (total_rows as f32) * row_height;
    if y1 <= 0.0 || y0 >= content_h {
        return None;
    }
    let max_idx = total_rows - 1;
    let first = ((y0.max(0.0) / row_height).floor() as usize).min(max_idx);
    let effective_y1 = if y1 > y0 { (y1 - 0.01).max(0.0) } else { y1.max(0.0) };
    let last = ((effective_y1 / row_height).floor() as usize).min(max_idx);
    (first <= last).then_some((first, last))
}

/// Row left-click callback signature receiving row index, item snapshot, cursor position, and modifiers.
pub(crate) type RowClickFn<T> =
    fn(&mut T, usize, ResolvedItem, Point<Pixels>, Modifiers, &mut Window, &mut Context<T>);

/// Callbacks triggered by row mouse interaction.
pub(crate) struct RowCallbacks<T> {
    pub(crate) click: RowClickFn<T>,
    pub(crate) double_click: fn(&mut T, usize, ResolvedItem, &mut Window, &mut Context<T>),
    pub(crate) right_click: fn(&mut T, usize, ResolvedItem, bool, &mut Window, &mut Context<T>),
}

/// Renders rows in `range` for `uniform_list`.
#[expect(
    clippy::too_many_lines,
    clippy::too_many_arguments,
    reason = "virtualized row slice renderer needs state, query, widths, selection, and callbacks"
)]
pub(crate) fn render_rows<T: 'static>(
    state: &Arc<AppState>,
    results: &MultiResultSet,
    parsed_query: Option<&ParsedQuery>,
    widths: &ColumnWidths,
    selection: &RowSelection,
    show_folder_sizes: bool,
    table_focused: bool,
    range: Range<usize>,
    cb: &RowCallbacks<T>,
    cx: &mut Context<T>,
) -> Vec<AnyElement> {
    let total_rows = results.len();
    let multi = selection.count(total_rows) > 1;
    let cursor_row = selection.cursor();
    let mut rows = Vec::with_capacity(range.len());
    for row_ix in range {
        let Some(item) = results.resolve_row(row_ix) else {
            continue;
        };
        let is_selected = selection.is_selected(row_ix, total_rows);
        let is_cursor = multi && cursor_row == Some(row_ix);
        let full_path = item.path.to_string_lossy().into_owned();
        let parent = parent_path_string(&item);
        let (name_hl, path_hl) = if let Some(pq) = parsed_query {
            pq.highlight_ranges(&item.name, &full_path)
        } else {
            (Vec::new(), Vec::new())
        };
        let parent_len = parent.len();
        let parent_hl: Vec<Range<usize>> = path_hl
            .into_iter()
            .filter_map(|r| {
                if r.start < parent_len {
                    Some(r.start..r.end.min(parent_len))
                } else {
                    None
                }
            })
            .collect();

        let ext = if item.is_dir {
            String::new()
        } else {
            item.path
                .extension()
                .and_then(|e| e.to_str())
                .map_or_else(String::new, str::to_ascii_lowercase)
        };
        let size_str = if item.is_dir {
            if show_folder_sizes {
                state
                    .dir_size_or_request(&item.path)
                    .map_or_else(|| "…".to_owned(), format_size)
            } else {
                String::new()
            }
        } else {
            format_size(item.size)
        };
        let dm_str = format_modified(item.modified);
        let icon = state.icon_or_request(&item.path, item.is_dir);

        let bg = if is_selected {
            if table_focused {
                theme::row_selected()
            } else {
                theme::row_selected_inactive()
            }
        } else if row_ix % 2 == 1 {
            theme::row_stripe()
        } else {
            gpui::transparent_black()
        };

        let click_item = item.clone();
        let menu_item = item.clone();
        let on_click = cb.click;
        let on_double = cb.double_click;
        let on_context_menu = cb.right_click;

        let icon_el: AnyElement = if let Some(render_img) = icon {
            img(render_img).size(px(16.0)).flex_shrink_0().into_any_element()
        } else {
            div()
                .w(px(16.0))
                .h(px(16.0))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(10.0))
                .text_color(theme::text_muted())
                .child(if item.is_dir { "📁" } else { "📄" })
                .into_any_element()
        };

        let row = div()
            .id(("res-row", row_ix))
            .w_full()
            .h(px(TABLE_ROW_H))
            .flex()
            .items_center()
            .bg(bg)
            .when(is_cursor, |d| d.border_l_2().border_color(theme::accent()))
            .text_size(px(12.0))
            .text_color(theme::text())
            .ui_font()
            .hover(|s| {
                if is_selected {
                    s
                } else {
                    s.bg(theme::row_hover())
                }
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, ev: &gpui::MouseDownEvent, window, cx| {
                    if ev.click_count == 2 && !ev.modifiers.control && !ev.modifiers.shift {
                        on_double(this, row_ix, click_item.clone(), window, cx);
                    } else {
                        on_click(
                            this,
                            row_ix,
                            click_item.clone(),
                            ev.position,
                            ev.modifiers,
                            window,
                            cx,
                        );
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, ev: &gpui::MouseDownEvent, window, cx| {
                    on_context_menu(
                        this,
                        row_ix,
                        menu_item.clone(),
                        ev.modifiers.shift,
                        window,
                        cx,
                    );
                }),
            )
            .child(
                div()
                    .w(px(widths.name))
                    .h_full()
                    .px(px(8.0))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .overflow_hidden()
                    .child(icon_el)
                    .child(
                        div()
                            .flex_1()
                            .truncate()
                            .child(highlighted_text(item.name, &name_hl, theme::text())),
                    ),
            )
            .child(
                div()
                    .w(px(widths.path))
                    .h_full()
                    .px(px(8.0))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .overflow_hidden()
                    .text_color(theme::text_muted())
                    .child(
                        div()
                            .flex_1()
                            .truncate()
                            .child(highlighted_text(parent, &parent_hl, theme::text_muted())),
                    ),
            )
            .child(
                div()
                    .w(px(widths.extension))
                    .h_full()
                    .px(px(8.0))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .truncate()
                    .text_color(theme::text_muted())
                    .child(ext),
            )
            .child(
                div()
                    .w(px(widths.size))
                    .h_full()
                    .px(px(8.0))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_end()
                    .mono_font()
                    .text_size(px(11.5))
                    .text_color(theme::text_muted())
                    .child(size_str),
            )
            .child(
                div()
                    .w(px(widths.date_modified))
                    .h_full()
                    .px(px(8.0))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .mono_font()
                    .text_size(px(11.5))
                    .text_color(theme::text_muted())
                    .child(dm_str),
            );

        rows.push(row.into_any_element());
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::{RowSelection, marquee_row_range};

    #[test]
    fn single_and_toggle_selection_tracks_count_and_order() {
        let mut sel = RowSelection::default();
        sel.select_single(3, 10);
        assert_eq!(sel.count(10), 1);
        assert_eq!(sel.selected_indices(10, 100), vec![3]);

        assert!(sel.toggle(1, 10));
        assert!(sel.toggle(7, 10));
        assert!(!sel.toggle(3, 10));
        assert_eq!(sel.count(10), 2);
        assert_eq!(sel.selected_indices(10, 100), vec![1, 7]);
        assert_eq!(sel.cursor(), Some(3));
    }

    #[test]
    fn shift_range_and_ctrl_shift_add_range_work() {
        let mut sel = RowSelection::default();
        sel.select_single(2, 20);
        sel.select_range(5, 20);
        assert_eq!(sel.selected_indices(20, 100), vec![2, 3, 4, 5]);
        assert_eq!(sel.cursor(), Some(5));

        assert!(sel.toggle(10, 20));
        sel.add_range(12, 20);
        assert_eq!(sel.selected_indices(20, 100), vec![2, 3, 4, 5, 10, 11, 12]);
    }

    #[test]
    fn select_all_and_toggle_exclusion_scales_to_million_rows() {
        let len = 1_500_000;
        let mut sel = RowSelection::default();
        sel.select_all(len);
        assert_eq!(sel.count(len), len);
        assert!(!sel.toggle(1, len));
        assert!(!sel.toggle(999_999, len));
        assert_eq!(sel.count(len), len - 2);
        assert_eq!(sel.selected_indices(len, 5), vec![0, 2, 3, 4, 5]);
    }

    #[test]
    fn clamp_to_len_trims_out_of_bounds_rows() {
        let mut sel = RowSelection::default();
        sel.select_single(0, 10);
        sel.select_range(8, 10);
        assert!(sel.toggle(9, 10));
        assert_eq!(sel.count(10), 10);
        sel.clamp_to_len(5);
        assert_eq!(sel.count(5), 5);
        assert_eq!(sel.selected_indices(5, 10), vec![0, 1, 2, 3, 4]);

        let mut single = RowSelection::default();
        single.select_single(8, 10);
        single.clamp_to_len(5);
        assert_eq!(single.count(5), 0);
        assert_eq!(single.cursor(), Some(4));
    }

    #[test]
    fn marquee_row_range_handles_down_up_empty_and_boundaries() {
        assert_eq!(marquee_row_range(25.0, 80.0, 22.0, 10), Some((1, 3)));
        assert_eq!(marquee_row_range(220.0, 140.0, 22.0, 8), Some((6, 7)));
        assert_eq!(marquee_row_range(190.0, 240.0, 22.0, 8), None);
        assert_eq!(marquee_row_range(0.0, 22.0, 22.0, 5), Some((0, 0)));
        assert_eq!(marquee_row_range(0.0, 50.0, 22.0, 0), None);
    }

    #[test]
    fn marquee_additive_selection_preserves_base_when_shrinking() {
        let mut base = RowSelection::default();
        base.select_single(1, 20);
        assert!(base.toggle(3, 20));

        let grown = base.with_added_inclusive_range(6, 9, 9, 20);
        assert_eq!(grown.selected_indices(20, 100), vec![1, 3, 6, 7, 8, 9]);

        let shrunk = base.with_added_inclusive_range(6, 7, 7, 20);
        assert_eq!(shrunk.selected_indices(20, 100), vec![1, 3, 6, 7]);
    }
}
