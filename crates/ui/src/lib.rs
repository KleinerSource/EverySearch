//! Shared GPUI design tokens, IME-capable [`text_input::TextInput`], and reusable controls
//! for EverySearch.

pub mod components;
pub mod text_input;
pub mod theme;

/// Registers global GPUI keybindings for [`text_input::TextInput`].
pub fn init(cx: &mut gpui::App) {
    text_input::bind_keys(cx);
}
