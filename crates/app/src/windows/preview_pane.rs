//! Collapsible right-side Preview Pane for images, code/text, Office/PDF snippets, and metadata.

use std::sync::Arc;

use everysearch_engine::ResolvedItem;
use everysearch_platform::windows::drag_drop::copy_text_to_clipboard;
use everysearch_platform::windows::shell::{open_item, reveal_in_explorer, show_properties};
use everysearch_ui::components::action_button;
use everysearch_ui::theme::{self, UiFont as _};
use gpui::{AnyElement, FontWeight, IntoElement, Styled as _, div, img, prelude::*, px};

use crate::i18n;
use crate::state::{ArchiveEntry, PreviewData, PreviewNote};
use crate::windows::{format_attrs, format_modified, format_size};

/// Renders the right-side collapsible preview pane for `selected` item and `preview` payload.
pub(crate) fn render_preview_pane(
    selected: Option<&ResolvedItem>,
    preview: &PreviewData,
    dir_size_override: Option<u64>,
) -> AnyElement {
    let s = i18n::strings();
    let panel = div()
        .w(px(330.0))
        .h_full()
        .flex()
        .flex_col()
        .border_l_1()
        .border_color(theme::border())
        .bg(theme::surface())
        .ui_font();

    let Some(item) = selected else {
        return panel
            .items_center()
            .justify_center()
            .text_color(theme::text_placeholder())
            .text_size(px(12.5))
            .child(s.preview_select_prompt)
            .into_any_element();
    };

    let path_str = item.path.to_string_lossy().into_owned();
    let display_size = if item.is_dir {
        dir_size_override.map_or_else(|| s.preview_folder.to_owned(), format_size)
    } else {
        format_size(item.size)
    };
    let modified_str = format_modified(item.modified);
    let attrs_str = format_attrs(u16::from(item.attrs));

    let path_open = item.path.clone();
    let path_reveal = item.path.clone();
    let path_props = item.path.clone();
    let path_copy = path_str.clone();

    let body = render_preview_body(preview);

    panel
        .child(
            div()
                .p(px(12.0))
                .flex()
                .flex_col()
                .gap(px(6.0))
                .border_b_1()
                .border_color(theme::border())
                .bg(theme::surface_alt())
                .child(
                    div()
                        .text_size(px(13.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme::text())
                        .truncate()
                        .child(item.name.clone()),
                )
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(theme::text_muted())
                        .truncate()
                        .child(path_str),
                )
                .child(
                    div()
                        .flex()
                        .gap(px(10.0))
                        .text_size(px(11.0))
                        .text_color(theme::text_muted())
                        .child(format!("{}: {display_size}", s.preview_size_prefix))
                        .child(format!("{}: {attrs_str}", s.preview_attrs_prefix)),
                )
                .when(!modified_str.is_empty(), |d| {
                    d.child(
                        div()
                            .text_size(px(11.0))
                            .text_color(theme::text_muted())
                            .child(format!("{}: {modified_str}", s.preview_modified_prefix)),
                    )
                })
                .child(
                    div()
                        .pt(px(4.0))
                        .flex()
                        .flex_wrap()
                        .gap(px(6.0))
                        .child(action_button("pv-open", s.preview_open, true, move |_, _, _| {
                            open_item(&path_open);
                        }))
                        .child(action_button("pv-reveal", s.preview_explorer, false, move |_, _, _| {
                            reveal_in_explorer(&path_reveal);
                        }))
                        .child(action_button("pv-copy", s.preview_copy_path, false, move |_, _, _| {
                            copy_text_to_clipboard(&path_copy);
                        }))
                        .child(action_button("pv-props", s.preview_props, false, move |_, _, _| {
                            show_properties(&path_props);
                        })),
                ),
        )
        .child(div().flex_1().min_h_0().p(px(10.0)).child(body))
        .into_any_element()
}

fn render_preview_body(preview: &PreviewData) -> AnyElement {
    let s = i18n::strings();
    match preview {
        PreviewData::None => div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(12.0))
            .text_color(theme::text_placeholder())
            .child(s.preview_none)
            .into_any_element(),
        PreviewData::Loading(p) => div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(12.0))
            .text_color(theme::text_muted())
            .child(i18n::fmt_loading_preview(
                &p.file_name()
                    .map_or_else(String::new, |n| n.to_string_lossy().into_owned()),
            ))
            .into_any_element(),
        PreviewData::Image {
            image,
            width,
            height,
            ..
        } => div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(8.0))
            .child(
                img(Arc::clone(image))
                    .max_w(px(300.0))
                    .max_h(px(340.0)),
            )
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(theme::text_muted())
                    .child(format!("{width} × {height} px")),
            )
            .into_any_element(),
        PreviewData::Pdf {
            image,
            page,
            pages,
            ..
        } => div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(8.0))
            .child(
                img(Arc::clone(image))
                    .max_w(px(300.0))
                    .max_h(px(360.0)),
            )
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(theme::text_muted())
                    .child(i18n::fmt_pdf_page(*page, *pages)),
            )
            .into_any_element(),
        PreviewData::Archive { entries, total } => render_archive_list(entries, *total),
        PreviewData::Text {
            lines,
            truncated,
            match_line,
            ..
        } => render_preview_text(lines, *truncated, *match_line, s.preview_truncated),
        PreviewData::Metadata(note) => {
            let text = match note {
                PreviewNote::EmptyFolder => s.preview_empty_folder.to_owned(),
                PreviewNote::CloudPlaceholder => s.preview_cloud.to_owned(),
                PreviewNote::CannotOpen => s.preview_cannot_open.to_owned(),
                PreviewNote::EmptyFile => s.preview_empty_file.to_owned(),
                PreviewNote::Binary(bytes) => i18n::fmt_binary_preview(*bytes),
            };
            div()
                .size_full()
                .p(px(8.0))
                .text_size(px(12.0))
                .text_color(theme::text_muted())
                .child(text)
                .into_any_element()
        }
    }
}

fn render_preview_text(
    lines: &[String],
    truncated: bool,
    match_line: Option<usize>,
    truncated_label: &'static str,
) -> AnyElement {
    let mut col = div()
        .id("preview-text-scroll")
        .size_full()
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .gap(px(1.0))
        .mono_font()
        .text_size(px(11.0))
        .text_color(theme::text());

    for (ix, line) in lines.iter().enumerate() {
        let is_match = match_line == Some(ix);
        col = col.child(
            div()
                .w_full()
                .px(px(4.0))
                .py(px(1.0))
                .when(is_match, |d| {
                    d.bg(theme::match_bg()).text_color(theme::match_fg())
                })
                .child(format!("{:>3} │ {}", ix + 1, line)),
        );
    }
    if truncated {
        col = col.child(
            div()
                .pt(px(6.0))
                .text_size(px(11.0))
                .text_color(theme::text_placeholder())
                .child(truncated_label),
        );
    }
    col.into_any_element()
}

fn render_archive_list(entries: &[ArchiveEntry], total: usize) -> AnyElement {
    let mut col = div()
        .id("preview-archive-scroll")
        .size_full()
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .gap(px(2.0))
        .text_size(px(11.5))
        .text_color(theme::text())
        .child(
            div()
                .pb(px(4.0))
                .text_size(px(11.0))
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
                .px(px(4.0))
                .py(px(2.0))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .child(format!("{icon} {}", entry.name)),
                )
                .when(!sz.is_empty(), |d| {
                    d.child(
                        div()
                            .mono_font()
                            .text_size(px(10.5))
                            .text_color(theme::text_muted())
                            .child(sz),
                    )
                }),
        );
    }
    col.into_any_element()
}
