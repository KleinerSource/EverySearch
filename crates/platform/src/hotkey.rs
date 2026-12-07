//! Global hotkey chord parsing and error definitions.

/// Global hotkey slot identifier.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HotkeyTarget {
    /// Toggle/show Classic Everything Main Window.
    MainWindow,
    /// Toggle/show Spotlight/Raycast Quick Launcher.
    QuickLauncher,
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

impl Chord {
    /// Parses `ctrl-alt-e`, `alt-space`, `win-f`.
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
            let (flag, tail) = if let Some(tail) = rest.strip_prefix("ctrl-") {
                (&mut chord.ctrl, tail)
            } else if let Some(tail) = rest.strip_prefix("alt-") {
                (&mut chord.alt, tail)
            } else if let Some(tail) = rest.strip_prefix("shift-") {
                (&mut chord.shift, tail)
            } else if let Some(tail) = rest.strip_prefix("win-") {
                (&mut chord.win, tail)
            } else {
                break;
            };
            *flag = true;
            rest = tail;
        }
        virtual_key(rest)?;
        chord.key = rest.to_owned();
        Some(chord)
    }

    /// True if at least one command modifier (Ctrl/Alt/Win) is held.
    #[must_use]
    pub const fn has_command_modifier(&self) -> bool {
        self.ctrl || self.alt || self.win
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
