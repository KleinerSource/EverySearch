//! Filters, bookmarks, and highlight helpers for EverySearch.

use std::collections::HashMap;
use std::io;
use std::ops::Range;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::query::QueryModifiers;
use crate::sort::{SortColumn, SortOrder, SortSpec};

/// nucleo returns char positions (possibly duplicated, unsorted); convert to merged byte ranges.
pub(crate) fn char_ranges_to_bytes(text: &str, chars: &mut Vec<u32>) -> Vec<Range<usize>> {
    chars.sort_unstable();
    chars.dedup();
    let mut out: Vec<Range<usize>> = Vec::new();
    let mut wanted = chars.iter().peekable();
    for (ci, (bi, ch)) in text.char_indices().enumerate() {
        let Some(&&next) = wanted.peek() else {
            break;
        };
        if usize::try_from(next).ok() != Some(ci) {
            continue;
        }
        wanted.next();
        let end = bi + ch.len_utf8();
        match out.last_mut() {
            Some(last) if last.end == bi => last.end = end,
            _ => out.push(bi..end),
        }
    }
    out
}

/// Serializable filter definition (aligned with Everything Filters).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[expect(clippy::struct_excessive_bools, reason = "Everything filter toggle flags")]
pub struct FilterDef {
    /// Stable ID (e.g. `"all"`, `"picture"`, or UUID/slug).
    pub id: String,
    /// Display name.
    pub name: String,
    /// Query fragment applied when selected (e.g. `"ext:jpg;png;gif;webp;bmp"`).
    pub query: String,
    /// Optional macro keyword usable as `macro:` (e.g. `"pic"` -> `pic:`).
    pub macro_name: String,
    /// Modifier overrides forced when this filter is active.
    pub case_sensitive: bool,
    /// Match full path override.
    pub match_path: bool,
    /// Whole word override.
    pub whole_word: bool,
    /// Regex override.
    pub regex: bool,
    /// Optional global/local shortcut label (e.g. `"Alt+1"`).
    pub shortcut: Option<String>,
    /// True for built-in defaults.
    pub builtin: bool,
}

impl FilterDef {
    /// Converts filter flags to [`QueryModifiers`] merged on top of `base`.
    pub const fn apply_modifiers(&self, mut base: QueryModifiers) -> QueryModifiers {
        if self.case_sensitive {
            base.case_sensitive = true;
        }
        if self.match_path {
            base.match_path = true;
        }
        if self.whole_word {
            base.whole_word = true;
        }
        if self.regex {
            base.regex = true;
        }
        base
    }
}

/// Saved search bookmark (aligned with Everything Bookmarks).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BookmarkDef {
    /// Unique identifier.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Search input text.
    pub query: String,
    /// Active filter ID (`"all"` by default).
    pub filter_id: String,
    /// Sort column & direction.
    pub sort: SortSpec,
    /// Optional shortcut label.
    pub shortcut: Option<String>,
}

/// Collection of filters with macro lookup and JSON persistence.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FilterStore {
    /// Ordered filter definitions.
    pub filters: Vec<FilterDef>,
}

impl Default for FilterStore {
    fn default() -> Self {
        Self {
            filters: builtin_filters(),
        }
    }
}

impl FilterStore {
    /// Built-in default filter set matching Everything.
    pub fn builtin_list() -> Vec<FilterDef> {
        builtin_filters()
    }

    /// Looks up a filter by ID, falling back to the first (`All`).
    pub fn by_id(&self, id: &str) -> Option<&FilterDef> {
        self.filters.iter().find(|f| f.id == id)
    }

    /// Builds a `macro_name -> query` expansion map for [`crate::query::ParsedQuery::parse`].
    pub fn macro_map(&self) -> HashMap<String, String> {
        let mut map = HashMap::new();
        for f in &self.filters {
            let m = f.macro_name.trim().to_ascii_lowercase();
            if !m.is_empty() && !f.query.trim().is_empty() {
                map.insert(m, f.query.clone());
            }
        }
        map
    }

    /// Loads from JSON file, returning defaults if missing or unreadable.
    pub fn load_or_default(path: &Path) -> Self {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str::<Self>(&s).ok())
            .filter(|store| !store.filters.is_empty())
            .unwrap_or_default()
    }

    /// Atomically persists filters to `path`.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        save_json_atomic(path, self)
    }
}

/// Collection of saved bookmarks with JSON persistence.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct BookmarkStore {
    /// Ordered bookmarks.
    pub bookmarks: Vec<BookmarkDef>,
}

impl BookmarkStore {
    /// Loads from JSON file, returning empty store if missing.
    pub fn load_or_default(path: &Path) -> Self {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str::<Self>(&s).ok())
            .unwrap_or_else(Self::with_starter_bookmarks)
    }

    fn with_starter_bookmarks() -> Self {
        Self {
            bookmarks: vec![
                BookmarkDef {
                    id: "recent-today".into(),
                    name: "Modified Today".into(),
                    query: "dm:today".into(),
                    filter_id: "all".into(),
                    sort: SortSpec {
                        column: SortColumn::DateModified,
                        order: SortOrder::Desc,
                        dirs_first: false,
                    },
                    shortcut: None,
                },
                BookmarkDef {
                    id: "large-files".into(),
                    name: "Large Files (>100 MB)".into(),
                    query: "file: size:>100mb".into(),
                    filter_id: "all".into(),
                    sort: SortSpec {
                        column: SortColumn::Size,
                        order: SortOrder::Desc,
                        dirs_first: false,
                    },
                    shortcut: None,
                },
            ],
        }
    }

    /// Atomically persists bookmarks to `path`.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        save_json_atomic(path, self)
    }
}

fn save_json_atomic<T: Serialize>(path: &Path, value: &T) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let json = serde_json::to_string_pretty(value).map_err(io::Error::other)?;
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, json.as_bytes())?;
    std::fs::rename(&tmp, path)
}

fn builtin_filters() -> Vec<FilterDef> {
    let mk = |id: &str, name: &str, query: &str, macro_name: &str| FilterDef {
        id: id.into(),
        name: name.into(),
        query: query.into(),
        macro_name: macro_name.into(),
        case_sensitive: false,
        match_path: false,
        whole_word: false,
        regex: false,
        shortcut: None,
        builtin: true,
    };
    vec![
        mk("all", "Everything", "", ""),
        mk("audio", "Audio", "type:audio", "aud"),
        mk("compressed", "Compressed", "type:archive", "zip"),
        mk("document", "Document", "type:document", "doc"),
        mk("executable", "Executable", "type:app", "exe"),
        mk("folder", "Folder", "folder:", "dir"),
        mk("picture", "Picture", "type:image", "pic"),
        mk("video", "Video", "type:video", "vid"),
        mk("code", "Source Code", "type:code", "code"),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_filters_and_macros_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let f_path = dir.path().join("filters.json");
        let b_path = dir.path().join("bookmarks.json");
        let store = FilterStore::default();
        assert_eq!(store.macro_map().get("pic").map(String::as_str), Some("type:image"));
        store.save(&f_path).unwrap();
        let loaded = FilterStore::load_or_default(&f_path);
        assert_eq!(loaded.filters, store.filters);

        let bstore = BookmarkStore::load_or_default(&b_path);
        assert!(!bstore.bookmarks.is_empty());
        bstore.save(&b_path).unwrap();
        let bloaded = BookmarkStore::load_or_default(&b_path);
        assert_eq!(bloaded.bookmarks, bstore.bookmarks);
    }
}
