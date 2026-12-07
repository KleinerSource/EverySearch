//! Global hotkey chord parsing and error definitions.

/// Global hotkey slot identifier.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HotkeyTarget {
    /// Toggle/show Classic Everything Main Window.
    MainWindow,
    /// Toggle/show Spotlight/Raycast Quick Launcher.
    QuickLauncher,
}

/// Live Windows registration state for a configured global hotkey slot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HotkeyStatus {
    /// No hotkey configured for this slot.
    Disabled,
    /// Registered successfully with Windows; holds display label (e.g. `Alt+Space`).
    Registered(String),
    /// Chord text could not be parsed or lacks required modifiers.
    Invalid,
    /// Already registered by another application or conflicting slot.
    Conflict,
    /// Other OS registration failure message.
    Failed(String),
}

/// Key combination in normalized lowercase form (e.g. `ctrl-alt-e`, `alt-space`).
#[derive(Clone, Debug, PartialEq, Eq)]
#[expect(clippy::struct_excessive_bools, reason = "one flag per modifier key")]
pub struct Chord {
    /// Control held.
    pub ctrl: bool,
    /// Alt held.
    pub alt: bool,
    /// Shift held.
    pub shift: bool,
    /// Windows key held.
    pub win: bool,
    /// Key name (`a`, `space`, `f9`, ...).
    pub key: String,
}

fn strip_mod<'a>(s: &'a str, name: &str) -> Option<&'a str> {
    let rest = s.strip_prefix(name)?.trim_start();
    rest.strip_prefix('-')
        .or_else(|| rest.strip_prefix('+'))
        .map(str::trim_start)
}

fn normalize_key_name(raw: &str) -> &str {
    match raw.trim() {
        "esc" => "escape",
        "del" => "delete",
        "ins" => "insert",
        "pgup" => "pageup",
        "pgdn" => "pagedown",
        "return" => "enter",
        "plus" | "+" => "=",
        other => other,
    }
}

fn is_function_key(key: &str) -> bool {
    key.strip_prefix('f')
        .and_then(|n| n.parse::<u32>().ok())
        .is_some_and(|n| (1..=24).contains(&n))
}

fn format_key_label(key: &str) -> String {
    if key.len() == 1 {
        return key.to_ascii_uppercase();
    }
    if is_function_key(key) {
        return key.to_ascii_uppercase();
    }
    match key {
        "space" => "Space".to_owned(),
        "enter" => "Enter".to_owned(),
        "tab" => "Tab".to_owned(),
        "escape" => "Esc".to_owned(),
        "backspace" => "Backspace".to_owned(),
        "delete" => "Delete".to_owned(),
        "insert" => "Insert".to_owned(),
        "home" => "Home".to_owned(),
        "end" => "End".to_owned(),
        "pageup" => "PageUp".to_owned(),
        "pagedown" => "PageDown".to_owned(),
        "left" => "Left".to_owned(),
        "up" => "Up".to_owned(),
        "right" => "Right".to_owned(),
        "down" => "Down".to_owned(),
        other => other.to_owned(),
    }
}

impl Chord {
    /// Parses `ctrl-alt-e`, `Alt+Space`, `Ctrl + Shift + Space`, or `win-f`.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let lower = text.trim().to_ascii_lowercase();
        let mut chord = Self {
            ctrl: false,
            alt: false,
            shift: false,
            win: false,
            key: String::new(),
        };
        let mut rest = lower.as_str();
        loop {
            if let Some(tail) = strip_mod(rest, "ctrl").or_else(|| strip_mod(rest, "control")) {
                chord.ctrl = true;
                rest = tail;
            } else if let Some(tail) = strip_mod(rest, "alt").or_else(|| strip_mod(rest, "option")) {
                chord.alt = true;
                rest = tail;
            } else if let Some(tail) = strip_mod(rest, "shift") {
                chord.shift = true;
                rest = tail;
            } else if let Some(tail) = strip_mod(rest, "win")
                .or_else(|| strip_mod(rest, "super"))
                .or_else(|| strip_mod(rest, "meta"))
                .or_else(|| strip_mod(rest, "cmd"))
            {
                chord.win = true;
                rest = tail;
            } else {
                break;
            }
        }
        let key_norm = normalize_key_name(rest);
        virtual_key(key_norm)?;
        key_norm.clone_into(&mut chord.key);
        Some(chord)
    }

    /// True if at least one command modifier (Ctrl/Alt/Win) is held.
    #[must_use]
    pub const fn has_command_modifier(&self) -> bool {
        self.ctrl || self.alt || self.win
    }

    /// True when the chord is safe to register globally (has Ctrl/Alt/Win or is F1–F24).
    #[must_use]
    pub fn is_safe_global(&self) -> bool {
        self.has_command_modifier() || is_function_key(&self.key)
    }

    /// Returns normalized lowercase persistence form (e.g. `alt-space`, `ctrl-alt-f`).
    #[must_use]
    pub fn canonical(&self) -> String {
        let mut parts = Vec::with_capacity(5);
        if self.ctrl {
            parts.push("ctrl");
        }
        if self.alt {
            parts.push("alt");
        }
        if self.shift {
            parts.push("shift");
        }
        if self.win {
            parts.push("win");
        }
        parts.push(&self.key);
        parts.join("-")
    }

    /// Returns human-readable `+`-joined display form (e.g. `Alt+Space`, `Ctrl+Alt+F`).
    #[must_use]
    pub fn display_label(&self) -> String {
        let mut parts = Vec::with_capacity(5);
        if self.ctrl {
            parts.push("Ctrl".to_owned());
        }
        if self.alt {
            parts.push("Alt".to_owned());
        }
        if self.shift {
            parts.push("Shift".to_owned());
        }
        if self.win {
            parts.push("Win".to_owned());
        }
        parts.push(format_key_label(&self.key));
        parts.join("+")
    }
}

/// Windows virtual-key code for a key name.
#[must_use]
pub fn virtual_key(key: &str) -> Option<u32> {
    let mut chars = key.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        return match c {
            'a'..='z' => Some(0x41 + (u32::from(c) - u32::from('a'))),
            '0'..='9' => Some(0x30 + (u32::from(c) - u32::from('0'))),
            ';' => Some(0xBA),
            '=' => Some(0xBB),
            ',' => Some(0xBC),
            '-' => Some(0xBD),
            '.' => Some(0xBE),
            '/' => Some(0xBF),
            '`' => Some(0xC0),
            '[' => Some(0xDB),
            '\\' => Some(0xDC),
            ']' => Some(0xDD),
            '\'' => Some(0xDE),
            _ => None,
        };
    }
    if let Some(n) = key.strip_prefix('f').and_then(|n| n.parse::<u32>().ok()) {
        return (1..=24).contains(&n).then_some(0x6F + n);
    }
    Some(match key {
        "space" => 0x20,
        "enter" => 0x0D,
        "tab" => 0x09,
        "escape" => 0x1B,
        "backspace" => 0x08,
        "delete" => 0x2E,
        "insert" => 0x2D,
        "home" => 0x24,
        "end" => 0x23,
        "pageup" => 0x21,
        "pagedown" => 0x22,
        "left" => 0x25,
        "up" => 0x26,
        "right" => 0x27,
        "down" => 0x28,
        _ => return None,
    })
}

/// Failure when registering a global hotkey.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum HotkeyError {
    /// Already taken by another application.
    #[error("hotkey is already registered by another program")]
    Taken,
    /// Unsupported key.
    #[error("unsupported hotkey")]
    Unsupported,
    /// OS registration error.
    #[error("{0}")]
    Failed(String),
}

#[cfg(test)]
mod tests {
    use super::Chord;

    #[test]
    fn parses_plus_and_hyphen_chords_and_formats_labels() {
        let c1 = Chord::parse("Alt+Space");
        assert!(c1.is_some());
        if let Some(c1) = c1 {
            assert_eq!(c1.canonical(), "alt-space");
            assert_eq!(c1.display_label(), "Alt+Space");
            assert!(c1.is_safe_global());
        }

        let c2 = Chord::parse("Ctrl + Shift + Space");
        assert!(c2.is_some());
        if let Some(c2) = c2 {
            assert_eq!(c2.canonical(), "ctrl-shift-space");
            assert_eq!(c2.display_label(), "Ctrl+Shift+Space");
            assert!(c2.is_safe_global());
        }

        let c3 = Chord::parse("ctrl-alt-f");
        assert!(c3.is_some());
        if let Some(c3) = c3 {
            assert_eq!(c3.display_label(), "Ctrl+Alt+F");
        }

        let c4 = Chord::parse("Ctrl+-");
        assert!(c4.is_some());
        if let Some(c4) = c4 {
            assert_eq!(c4.canonical(), "ctrl--");
            assert_eq!(c4.display_label(), "Ctrl+-");
        }

        let bare = Chord::parse("f");
        assert!(bare.is_some());
        if let Some(bare) = bare {
            assert!(!bare.is_safe_global());
        }

        let f9 = Chord::parse("F9");
        assert!(f9.is_some());
        if let Some(f9) = f9 {
            assert!(f9.is_safe_global());
            assert_eq!(f9.display_label(), "F9");
        }
    }
}
