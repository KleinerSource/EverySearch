//! Theme palette, typography helpers, and layout constants for EverySearch.

use std::sync::atomic::{AtomicBool, Ordering};

use gpui::{Font, FontWeight, Hsla, Pixels, Styled, px, rgba};
use serde::{Deserialize, Serialize};

/// Selected application color theme.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemeMode {
    /// Follow Windows system dark/light preference.
    #[default]
    System,
    /// Always use the light palette.
    Light,
    /// Always use the dark palette.
    Dark,
}

static DARK: AtomicBool = AtomicBool::new(false);

/// Updates whether the dark palette is currently active.
pub fn set_dark(dark: bool) {
    DARK.store(dark, Ordering::Relaxed);
}

/// Returns `true` when the dark palette is currently active.
pub fn is_dark() -> bool {
    DARK.load(Ordering::Relaxed)
}

/// Resolves [`ThemeMode`] using `system_dark` when set to [`ThemeMode::System`].
pub fn apply_mode(mode: ThemeMode, system_dark: bool) {
    let dark = match mode {
        ThemeMode::System => system_dark,
        ThemeMode::Light => false,
        ThemeMode::Dark => true,
    };
    set_dark(dark);
}

fn pick(light: u32, dark: u32) -> Hsla {
    let hex = if is_dark() { dark } else { light };
    rgba(hex).into()
}

/// Primary UI font family.
pub const UI_FONT_FAMILY: &str = "Segoe UI";
/// Monospace font family for code previews and counters.
pub const MONO_FONT_FAMILY: &str = "Consolas";

/// Extension trait applying EverySearch UI or monospace font to GPUI elements.
pub trait UiFont: Styled + Sized {
    /// Applies the standard Windows UI font.
    #[must_use]
    fn ui_font(self) -> Self {
        self.font_family(UI_FONT_FAMILY)
    }

    /// Applies the monospace font for numeric/code alignment.
    #[must_use]
    fn mono_font(self) -> Self {
        self.font_family(MONO_FONT_FAMILY)
    }
}

impl<T: Styled> UiFont for T {}

/// Returns a [`Font`] value for shaping code or UI lines.
pub fn ui_gpui_font(weight: FontWeight) -> Font {
    Font {
        family: UI_FONT_FAMILY.into(),
        weight,
        ..Default::default()
    }
}

/// High-density row height for the classic main window table.
pub const TABLE_ROW_H: f32 = 22.0;
/// Column header height for the classic main window table.
pub const TABLE_HEADER_H: f32 = 26.0;
/// Compact row height for the floating Quick Launcher.
pub const LAUNCHER_ROW_H: f32 = 42.0;

/// Main background surface.
pub fn bg() -> Hsla {
    pick(0xf8f9fbff, 0x181a1eff)
}

/// Elevated panel / input / preview card background.
pub fn surface() -> Hsla {
    pick(0xffffffff, 0x202329ff)
}

/// Subtle secondary toolbar / status bar background.
pub fn surface_alt() -> Hsla {
    pick(0xf1f3f7ff, 0x1c1f24ff)
}

/// Translucent launcher / popover backdrop.
pub fn launcher_bg() -> Hsla {
    pick(0xfafbfce8, 0x1e2026e8)
}

/// Floating menu or dropdown surface.
pub fn overlay() -> Hsla {
    pick(0xffffffff, 0x262a31ff)
}

/// Subtle divider border.
pub fn border() -> Hsla {
    pick(0xe1e5ecff, 0x2e323bff)
}

/// Stronger input / active card border.
pub fn border_strong() -> Hsla {
    pick(0xc8cfd9ff, 0x414652ff)
}

/// Primary foreground ink.
pub fn text() -> Hsla {
    pick(0x16191eff, 0xeaeef5ff)
}

/// Secondary metadata ink.
pub fn text_muted() -> Hsla {
    pick(0x5b6370ff, 0x9aa2b1ff)
}

/// Placeholder / disabled hint ink.
pub fn text_placeholder() -> Hsla {
    pick(0x8c95a3ff, 0x676f7dff)
}

/// Brand accent color (cool cobalt blue).
pub fn accent() -> Hsla {
    pick(0x1f6febff, 0x4c8ef7ff)
}

/// Hovered accent fill.
pub fn accent_hover() -> Hsla {
    pick(0x185ecbff, 0x669efaff)
}

/// Soft accent wash for active pills and focus rings.
pub fn accent_subtle() -> Hsla {
    pick(0x1f6feb1a, 0x4c8ef724)
}

/// Alternating subtle stripe for virtual table rows.
pub fn row_stripe() -> Hsla {
    pick(0x00000004, 0xffffff04)
}

/// Hovered row background.
pub fn row_hover() -> Hsla {
    pick(0x0000000a, 0xffffff0d)
}

/// Selected row background when focused.
pub fn row_selected() -> Hsla {
    pick(0x1f6feb22, 0x4c8ef733)
}

/// Selected row background when unfocused.
pub fn row_selected_inactive() -> Hsla {
    pick(0x00000014, 0xffffff18)
}

/// Translucent marquee box selection fill.
pub fn marquee_fill() -> Hsla {
    pick(0x1f6feb26, 0x4c8ef733)
}

/// Text selection highlight inside inputs.
pub fn text_selection() -> Hsla {
    pick(0x1f6feb33, 0x4c8ef740)
}

/// Query match highlight background in filename/path spans.
pub fn match_bg() -> Hsla {
    pick(0xfef08aff, 0x713f1299)
}

/// Query match highlight foreground.
pub fn match_fg() -> Hsla {
    pick(0x854d0eff, 0xfef08aff)
}

/// Status badge positive green.
pub fn success() -> Hsla {
    pick(0x16a34aff, 0x4ade80ff)
}

/// Status badge warning amber.
pub fn warning() -> Hsla {
    pick(0xd97706ff, 0xfbbf24ff)
}

/// Destructive / error accent red.
pub fn danger() -> Hsla {
    pick(0xdc2626ff, 0xf87171ff)
}

/// Modal backdrop scrim.
pub fn scrim() -> Hsla {
    pick(0x0f172a4d, 0x0000007a)
}

/// Rounded corner helper for inputs & buttons.
pub fn r_sm() -> Pixels {
    px(5.0)
}

/// Medium corner radius for cards & menus.
pub fn r_md() -> Pixels {
    px(8.0)
}

/// Large corner radius for modal & Quick Launcher windows.
pub fn r_lg() -> Pixels {
    px(12.0)
}
