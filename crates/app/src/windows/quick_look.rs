//! Arke-style centered Spacebar Quick Look overlay: fits images, renders PDF pages via
//! `Windows.Data.Pdf`, inspects ZIP central directories, formats UTF-8/UTF-16/Office/folder text,
//! handles cloud placeholders safely, and supports live zoom, page turning, and keyboard switching.

use std::sync::Arc;

use everysearch_engine::ResolvedItem;
use everysearch_platform::windows::drag_drop::copy_text_to_clipboard;
use everysearch_platform::windows::shell::{open_item, open_with, reveal_in_explorer};
use everysearch_ui::components::action_button;
use everysearch_ui::theme::{self, UiFont as _};
use gpui::{AnyElement, CursorStyle, FontWeight, MouseButton, Styled as _, div, img, prelude::*, px, relative};

use crate::i18n;
use crate::state::{AppState, ArchiveEntry, PreviewData, PreviewNote};
use crate::windows::main_window::MainWindow;
use crate::windows::{format_modified, format_size};

/// Renders Arke-style Quick Look modal card over a dimmed backdrop veil.
pub(crate) fn render_quick_look_overlay(
    state: &Arc<AppState>,
    item: &ResolvedItem,
    preview: &PreviewData,
    selected_row: usize,
    total_rows: usize,
    zoom: f32,
    cx: &mut gpui::Context<MainWindow>,
) -> AnyElement {
    let header = render_header(state, item, preview, cx);
    let body = render_stage(state, item, preview, zoom, cx);
    let footer = render_footer(preview, selected_row, total_rows, cx);

    let card = div()
        .id("quick-look-card")
        .w(relative(0.84))
        .max_w(px(980.0))
        .h(relative(0.86))
        .max_h(px(720.0))
        .flex()
        .flex_col()
        .rounded(theme::r_lg())
        .border_1()
        .border_color(theme::border_strong())
        .bg(theme::overlay())
        .text_color(theme::text())
        .ui_font()
        .overflow_hidden()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(|_, _, cx| cx.stop_propagation())
        .child(header)
        .child(body)
        .child(footer);

    div()
        .id("quick-look-veil")
        .occlude()
        .absolute()
        .inset_0()
        .flex()
        .items_center()
        .justify_center()
        .bg(theme::scrim())
        .on_scroll(|_, _, cx| cx.stop_propagation())
        .on_click(cx.listener(|this, _, _, cx| {
            this.close_quick_look(cx);
        }))
        .child(card)
        .into_any_element()
}

fn render_header(
    state: &Arc<AppState>,
    item: &ResolvedItem,
    preview: &PreviewData,
    cx: &mut gpui::Context<MainWindow>,
) -> gpui::Div {
    let s = i18n::strings();
    let icon = state.icon_or_request(&item.path, item.is_dir);
    let icon_el: AnyElement = if let Some(ri) = icon {
        img(ri).size(px(22.0)).flex_shrink_0().into_any_element()
    } else {
        div()
            .w(px(22.0))
            .h(px(22.0))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(14.0))
            .child(if item.is_dir { "📁" } else { "📄" })
            .into_any_element()
    };

    let mut meta_parts = Vec::new();
    meta_parts.push(if item.is_dir {
        s.preview_folder.to_owned()
    } else {
        format_size(item.size)
    });
    match preview {
        PreviewData::Image { width, height, .. } => {
            meta_parts.push(format!("{width} × {height} px"));
        }
        PreviewData::Pdf { page, pages, .. } => {
            meta_parts.push(i18n::fmt_pdf_page(*page, *pages));
        }
        PreviewData::Archive { total, .. } => {
            meta_parts.push(i18n::fmt_archive_count(*total, *total));
        }
        PreviewData::Text { encoding, .. } => {
            meta_parts.push((*encoding).to_owned());
        }
        _ => {}
    }
    let dm = format_modified(item.modified);
    if !dm.is_empty() {
        meta_parts.push(dm);
    }

    div()
        .h(px(52.0))
        .px(px(16.0))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(12.0))
        .bg(theme::surface_alt())
        .border_b_1()
        .border_color(theme::border())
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
                                .text_size(px(14.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .truncate()
                                .child(item.name.clone()),
                        )
                        .child(
                            div()
                                .text_size(px(11.0))
                                .text_color(theme::text_muted())
                                .truncate()
                                .child(meta_parts.join("  ·  ")),
                        ),
                ),
        )
        .child(render_header_actions(item, cx))
}

fn render_header_actions(item: &ResolvedItem, cx: &mut gpui::Context<MainWindow>) -> gpui::Div {
    let s = i18n::strings();
    let path_open = item.path.clone();
    let is_dir = item.is_dir;
    let path_with = item.path.clone();
    let path_reveal = item.path.clone();
    let path_copy = item.path.to_string_lossy().into_owned();

    div()
        .flex()
        .items_center()
        .gap(px(6.0))
        .child(action_button(
            "ql-open",
            s.preview_open,
            true,
            cx.listener(move |this, _, _, cx| {
                open_item(&path_open);
                this.state.record_open(&path_open, is_dir);
                this.close_quick_look(cx);
            }),
        ))
        .when(!is_dir, |d| {
            d.child(action_button("ql-open-with", s.ql_open_with, false, move |_, _, _| {
                open_with(&path_with);
            }))
        })
        .child(action_button("ql-explorer", s.preview_explorer, false, move |_, _, _| {
            reveal_in_explorer(&path_reveal);
        }))
        .child(action_button("ql-copy", s.preview_copy_path, false, move |_, _, _| {
            copy_text_to_clipboard(&path_copy);
        }))
        .child(action_button(
            "ql-close",
            "✕",
            false,
            cx.listener(|this, _, _, cx| {
                this.close_quick_look(cx);
            }),
        ))
}

fn render_stage(
    state: &Arc<AppState>,
    item: &ResolvedItem,
    preview: &PreviewData,
    zoom: f32,
    cx: &mut gpui::Context<MainWindow>,
) -> gpui::Div {
    let s = i18n::strings();
    let body = div()
        .relative()
        .flex_1()
        .min_h_0()
        .w_full()
        .bg(theme::bg())
        .overflow_hidden();

    match preview {
        PreviewData::Image { image, width, height } => {
            let (disp_w, disp_h) = fit_to_stage(*width, *height, zoom);
            body
                .child(
                    div()
                        .id("ql-img-stage")
                        .size_full()
                        .overflow_scroll()
                        .flex()
                        .items_center()
                        .justify_center()
                        .p(px(16.0))
                        .cursor(CursorStyle::PointingHand)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.toggle_quick_look_image_zoom(cx);
                        }))
                        .child(img(Arc::clone(image)).w(px(disp_w)).h(px(disp_h))),
                )
                .child(render_zoom_pill(zoom, cx))
        }
        PreviewData::Pdf {
            image,
            page,
            pages,
            width,
            height,
        } => {
            let (disp_w, disp_h) = fit_to_stage(*width, *height, zoom);
            body
                .child(
                    div()
                        .id("ql-pdf-stage")
                        .size_full()
                        .overflow_scroll()
                        .flex()
                        .items_center()
                        .justify_center()
                        .pt(px(16.0))
                        .px(px(20.0))
                        .pb(px(56.0))
                        .child(
                            div()
                                .rounded(theme::r_sm())
                                .border_1()
                                .border_color(theme::border())
                                .overflow_hidden()
                                .child(img(Arc::clone(image)).w(px(disp_w)).h(px(disp_h))),
                        ),
                )
                .when(*pages > 1, |d| d.child(render_pdf_pill(*page, *pages, cx)))
                .child(render_zoom_pill(zoom, cx))
        }
        PreviewData::Text {
            lines,
            truncated,
            match_line,
            ..
        } => body
            .child(render_text_stage(lines, *truncated, *match_line, zoom))
            .child(render_zoom_pill(zoom, cx)),
        PreviewData::Archive { entries, total } => {
            body.child(render_archive_stage(entries, *total))
        }
        PreviewData::Loading(p) => body.child(
            div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(13.0))
                .text_color(theme::text_muted())
                .child(i18n::fmt_loading_preview(
                    &p.file_name()
                        .map_or_else(String::new, |n| n.to_string_lossy().into_owned()),
                )),
        ),
        PreviewData::None | PreviewData::Metadata(_) => {
            let note = match preview {
                PreviewData::Metadata(PreviewNote::EmptyFolder) => s.preview_empty_folder.to_owned(),
                PreviewData::Metadata(PreviewNote::CloudPlaceholder) => s.preview_cloud.to_owned(),
                PreviewData::Metadata(PreviewNote::CannotOpen) => s.preview_cannot_open.to_owned(),
                PreviewData::Metadata(PreviewNote::EmptyFile) => s.preview_empty_file.to_owned(),
                PreviewData::Metadata(PreviewNote::Binary(b)) => i18n::fmt_binary_preview(*b),
                _ => s.preview_none.to_owned(),
            };
            body.child(render_empty_card(state, item, note, cx))
        }
    }
}

fn render_text_stage(
    lines: &[String],
    truncated: bool,
    match_line: Option<usize>,
    zoom: f32,
) -> gpui::Stateful<gpui::Div> {
    let s = i18n::strings();
    let font_sz = (12.0 * zoom).clamp(9.0, 26.0);
    let mut col = div()
        .id("ql-text-scroll")
        .size_full()
        .overflow_y_scroll()
        .p(px(16.0))
        .flex()
        .flex_col()
        .gap(px(2.0))
        .mono_font()
        .text_size(px(font_sz))
        .text_color(theme::text());
    for (ix, line) in lines.iter().enumerate() {
        let is_match = match_line == Some(ix);
        col = col.child(
            div()
                .w_full()
                .px(px(6.0))
                .py(px(1.5))
                .rounded(px(3.0))
                .when(is_match, |d| {
                    d.bg(theme::match_bg()).text_color(theme::match_fg())
                })
                .child(format!("{:>4} │ {}", ix + 1, line)),
        );
    }
    if truncated {
        col = col.child(
            div()
                .pt(px(8.0))
                .text_size(px(11.5))
                .text_color(theme::text_placeholder())
                .child(s.preview_truncated),
        );
    }
    col
}

fn render_archive_stage(entries: &[ArchiveEntry], total: usize) -> gpui::Stateful<gpui::Div> {
    let mut col = div()
        .id("ql-archive-scroll")
        .size_full()
        .overflow_y_scroll()
        .p(px(16.0))
        .flex()
        .flex_col()
        .gap(px(4.0))
        .child(
            div()
                .pb(px(6.0))
                .text_size(px(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme::text_muted())
                .child(i18n::fmt_archive_count(entries.len(), total)),
        );
    for entry in entries {
        let icon = if entry.is_dir { "📁" } else { "📄" };
        let sz = if entry.is_dir {
            String::new()
        } else {
            format_size(entry.size)
        };
        col = col.child(
            div()
                .w_full()
                .px(px(8.0))
                .py(px(4.0))
                .rounded(theme::r_sm())
                .bg(theme::surface())
                .flex()
                .items_center()
                .justify_between()
                .gap(px(10.0))
                .text_size(px(12.0))
                .child(div().flex_1().min_w_0().truncate().child(format!("{icon} {}", entry.name)))
                .when(!sz.is_empty(), |d| {
                    d.child(div().mono_font().text_size(px(11.0)).text_color(theme::text_muted()).child(sz))
                }),
        );
    }
    col
}

fn render_empty_card(
    state: &Arc<AppState>,
    item: &ResolvedItem,
    note: String,
    cx: &mut gpui::Context<MainWindow>,
) -> gpui::Div {
    let s = i18n::strings();
    let icon = state.icon_or_request(&item.path, item.is_dir);
    let icon_el: AnyElement = if let Some(ri) = icon {
        img(ri).size(px(48.0)).into_any_element()
    } else {
        div()
            .text_size(px(36.0))
            .child(if item.is_dir { "📁" } else { "📄" })
            .into_any_element()
    };
    let path_open = item.path.clone();
    let path_with = item.path.clone();
    let is_dir = item.is_dir;

    div()
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(12.0))
        .p(px(24.0))
        .child(icon_el)
        .child(div().text_size(px(14.0)).font_weight(FontWeight::MEDIUM).child(item.name.clone()))
        .child(div().text_size(px(12.0)).text_color(theme::text_muted()).child(note))
        .child(
            div()
                .pt(px(4.0))
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(action_button("ql-empty-open", s.preview_open, true, cx.listener(move |this, _, _, cx| {
                    open_item(&path_open);
                    this.state.record_open(&path_open, is_dir);
                    this.close_quick_look(cx);
                })))
                .when(!is_dir, |d| {
                    d.child(action_button("ql-empty-with", s.ql_open_with, false, move |_, _, _| {
                        open_with(&path_with);
                    }))
                }),
        )
}

fn render_pdf_pill(page: u32, pages: u32, cx: &mut gpui::Context<MainWindow>) -> gpui::Div {
    div()
        .absolute()
        .bottom(px(12.0))
        .left(px(16.0))
        .px(px(8.0))
        .py(px(4.0))
        .rounded(px(999.0))
        .border_1()
        .border_color(theme::border_strong())
        .bg(theme::overlay())
        .flex()
        .items_center()
        .gap(px(8.0))
        .child(action_button("ql-pdf-prev", "‹", false, cx.listener(|this, _, win, cx| {
            this.step_quick_look_prev(win, cx);
        })))
        .child(
            div()
                .text_size(px(11.5))
                .text_color(theme::text())
                .child(i18n::fmt_pdf_page(page, pages)),
        )
        .child(action_button("ql-pdf-next", "›", false, cx.listener(|this, _, win, cx| {
            this.step_quick_look_next(win, cx);
        })))
}

fn render_zoom_pill(zoom: f32, cx: &mut gpui::Context<MainWindow>) -> gpui::Div {
    let pct = format!("{:.0}%", zoom * 100.0);
    div()
        .absolute()
        .bottom(px(12.0))
        .right(px(16.0))
        .px(px(6.0))
        .py(px(4.0))
        .rounded(px(999.0))
        .border_1()
        .border_color(theme::border_strong())
        .bg(theme::overlay())
        .flex()
        .items_center()
        .gap(px(4.0))
        .child(action_button("ql-zoom-out", "−", false, cx.listener(|this, _, _, cx| {
            this.adjust_quick_look_zoom(-0.25, cx);
        })))
        .child(action_button("ql-zoom-reset", pct, false, cx.listener(|this, _, _, cx| {
            this.reset_quick_look_zoom(cx);
        })))
        .child(action_button("ql-zoom-in", "+", false, cx.listener(|this, _, _, cx| {
            this.adjust_quick_look_zoom(0.25, cx);
        })))
}

fn render_footer(
    preview: &PreviewData,
    selected_row: usize,
    total_rows: usize,
    cx: &mut gpui::Context<MainWindow>,
) -> gpui::Div {
    let s = i18n::strings();
    let is_multipage_pdf = matches!(preview, PreviewData::Pdf { pages, .. } if *pages > 1);
    let hint = if is_multipage_pdf {
        s.ql_hint_pdf
    } else {
        s.ql_hint_default
    };

    div()
        .h(px(34.0))
        .px(px(16.0))
        .flex()
        .items_center()
        .justify_between()
        .bg(theme::surface_alt())
        .border_t_1()
        .border_color(theme::border())
        .text_size(px(11.0))
        .text_color(theme::text_muted())
        .child(div().truncate().child(hint))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(action_button("ql-item-prev", "‹", false, cx.listener(|this, _, win, cx| {
                    this.step_quick_look_item(-1, win, cx);
                })))
                .child(format!("{} / {}", selected_row + 1, total_rows.max(1)))
                .child(action_button("ql-item-next", "›", false, cx.listener(|this, _, win, cx| {
                    this.step_quick_look_item(1, win, cx);
                }))),
        )
}

fn fit_to_stage(width: u32, height: u32, zoom: f32) -> (f32, f32) {
    let w = (width.max(1)) as f32;
    let h = (height.max(1)) as f32;
    let max_w = 820.0;
    let max_h = 540.0;
    let base_scale = (max_w / w).min(max_h / h).min(1.0);
    (w * base_scale * zoom, h * base_scale * zoom)
}
