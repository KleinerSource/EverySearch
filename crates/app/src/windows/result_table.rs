//! Virtualized high-density multi-column results table for the Classic Main Window.

use std::ops::Range;
use std::sync::Arc;

use everysearch_engine::{
    MultiResultSet, ParsedQuery, ResolvedItem, SortColumn, SortOrder, SortSpec,
};
use everysearch_ui::components::highlighted_text;
use everysearch_ui::theme::{self, TABLE_HEADER_H, TABLE_ROW_H, UiFont as _};
use gpui::{
    AnyElement, Context, CursorStyle, FontWeight, IntoElement, MouseButton, Pixels, Point,
    Styled as _, Window, div, img, prelude::*, px,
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

/// Callbacks triggered by row mouse interaction.
pub(crate) struct RowCallbacks<T> {
    pub(crate) click: fn(&mut T, usize, ResolvedItem, Point<Pixels>, &mut Window, &mut Context<T>),
    pub(crate) double_click: fn(&mut T, usize, ResolvedItem, &mut Window, &mut Context<T>),
    pub(crate) right_click: fn(&mut T, usize, ResolvedItem, bool, &mut Window, &mut Context<T>),
}

/// Renders rows in `range` for `uniform_list`.
#[expect(
    clippy::too_many_lines,
    clippy::too_many_arguments,
    reason = "virtualized row slice renderer needs state, query, widths, and callbacks"
)]
pub(crate) fn render_rows<T: 'static>(
    state: &Arc<AppState>,
    results: &MultiResultSet,
    parsed_query: Option<&ParsedQuery>,
    widths: &ColumnWidths,
    selected_row: Option<usize>,
    show_folder_sizes: bool,
    table_focused: bool,
    range: Range<usize>,
    cb: &RowCallbacks<T>,
    cx: &mut Context<T>,
) -> Vec<AnyElement> {
    let mut rows = Vec::with_capacity(range.len());
    for row_ix in range {
        let Some(item) = results.resolve_row(row_ix) else {
            continue;
        };
        let is_selected = selected_row == Some(row_ix);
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
                    if ev.click_count == 2 {
                        on_double(this, row_ix, click_item.clone(), window, cx);
                    } else {
                        on_click(this, row_ix, click_item.clone(), ev.position, window, cx);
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
