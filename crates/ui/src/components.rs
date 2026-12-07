//! Reusable GPUI UI primitives: modifier pills, buttons, match-highlighted text, and modals.

use std::ops::Range;

use gpui::{
    AnyElement, App, ClickEvent, CursorStyle, Div, FontWeight, HighlightStyle, Hsla, IntoElement,
    MouseButton, SharedString, StyledText, Window, div, prelude::*, px,
};

use crate::theme::{self, UiFont as _};

/// Renders a compact toggle pill (used for search modifiers `Aa`, `\b`, `\`, `.*`, `拼`, etc.).
pub fn pill_toggle(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    active: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let id = id.into();
    let label = label.into();
    let (bg, fg, border_col) = if active {
        (theme::accent_subtle(), theme::accent(), theme::accent())
    } else {
        (theme::surface(), theme::text_muted(), theme::border())
    };
    div()
        .id(id)
        .px(px(7.0))
        .h(px(22.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded(theme::r_sm())
        .border_1()
        .border_color(border_col)
        .bg(bg)
        .text_color(fg)
        .text_size(px(11.5))
        .font_weight(if active {
            FontWeight::SEMIBOLD
        } else {
            FontWeight::MEDIUM
        })
        .ui_font()
        .cursor(CursorStyle::PointingHand)
        .hover(|s| {
            s.bg(if active {
                theme::accent_subtle()
            } else {
                theme::row_hover()
            })
        })
        .on_click(on_click)
        .child(label)
        .into_any_element()
}

/// Renders a standard action button (`primary` fills with accent color).
pub fn action_button(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    primary: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let id = id.into();
    let label = label.into();
    let (bg, fg, border_col, hover_bg) = if primary {
        (
            theme::accent(),
            gpui::white(),
            theme::accent(),
            theme::accent_hover(),
        )
    } else {
        (
            theme::surface(),
            theme::text(),
            theme::border_strong(),
            theme::row_hover(),
        )
    };
    div()
        .id(id)
        .px(px(10.0))
        .h(px(26.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded(theme::r_sm())
        .border_1()
        .border_color(border_col)
        .bg(bg)
        .text_color(fg)
        .text_size(px(12.0))
        .font_weight(FontWeight::MEDIUM)
        .ui_font()
        .cursor(CursorStyle::PointingHand)
        .hover(move |s| s.bg(hover_bg))
        .on_click(on_click)
        .child(label)
        .into_any_element()
}

/// Renders a tiny colored status dot + text label.
pub fn status_pill(label: impl Into<SharedString>, dot_color: Hsla) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(6.0))
        .text_size(px(11.5))
        .text_color(theme::text_muted())
        .ui_font()
        .child(div().size(px(7.0)).rounded_full().bg(dot_color))
        .child(label.into())
}

/// Renders `text` with highlighted query match byte `ranges`.
pub fn highlighted_text(
    text: impl Into<SharedString>,
    ranges: &[Range<usize>],
    _base_color: Hsla,
) -> AnyElement {
    let text = text.into();
    if ranges.is_empty() {
        return div().child(text).into_any_element();
    }
    let len = text.len();
    let style = HighlightStyle {
        color: Some(theme::match_fg()),
        background_color: Some(theme::match_bg()),
        font_weight: Some(FontWeight::SEMIBOLD),
        ..Default::default()
    };
    let mut spans: Vec<(Range<usize>, HighlightStyle)> = Vec::with_capacity(ranges.len());
    for r in ranges {
        let start = r.start.min(len);
        let end = r.end.min(len);
        if start < end && text.is_char_boundary(start) && text.is_char_boundary(end) {
            spans.push((start..end, style));
        }
    }
    if spans.is_empty() {
        return div().child(text).into_any_element();
    }
    StyledText::new(text)
        .with_highlights(spans)
        .into_any_element()
}

/// Wraps modal dialog content in a centered card over a dimmed backdrop scrim.
pub fn modal_shell(
    id: impl Into<SharedString>,
    title: impl Into<SharedString>,
    width_px: f32,
    on_close: impl Fn(&mut Window, &mut App) + Clone + 'static,
    body: AnyElement,
    footer: Option<AnyElement>,
) -> AnyElement {
    let id = id.into();
    let close_scrim = on_close.clone();
    let close_btn = on_close;
    div()
        .id(id)
        .absolute()
        .inset_0()
        .flex()
        .items_center()
        .justify_center()
        .bg(theme::scrim())
        .occlude()
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            cx.stop_propagation();
            close_scrim(window, cx);
        })
        .child(
            div()
                .w(px(width_px))
                .max_h(px(620.0))
                .flex()
                .flex_col()
                .rounded(theme::r_lg())
                .border_1()
                .border_color(theme::border_strong())
                .bg(theme::surface())
                .text_color(theme::text())
                .ui_font()
                .occlude()
                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                    cx.stop_propagation();
                })
                .child(
                    div()
                        .px(px(16.0))
                        .py(px(12.0))
                        .flex()
                        .items_center()
                        .justify_between()
                        .border_b_1()
                        .border_color(theme::border())
                        .child(
                            div()
                                .text_size(px(15.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(title.into()),
                        )
                        .child(action_button("modal-close-x", "Close", false, move |_, w, cx| {
                            close_btn(w, cx);
                        })),
                )
                .child(div().p(px(16.0)).flex_1().overflow_hidden().child(body))
                .when_some(footer, |this, f| {
                    this.child(
                        div()
                            .px(px(16.0))
                            .py(px(10.0))
                            .border_t_1()
                            .border_color(theme::border())
                            .bg(theme::surface_alt())
                            .flex()
                            .justify_end()
                            .gap(px(8.0))
                            .child(f),
                    )
                }),
        )
        .into_any_element()
}
