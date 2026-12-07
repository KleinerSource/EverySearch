//! Everything-compatible recursive-descent query AST and evaluator.
//!
//! Supports:
//! - Boolean logic: whitespace (`AND`), `|` (`OR`, configurable precedence), `!` (`NOT`), and
//!   grouping via `<...>` or `(...)`.
//! - Per-term and global modifiers: `case:`/`nocase:`, `path:`/`nopath:`, `ww:`/`wholeword:`,
//!   `wfn:`/`exact:`, `regex:`, `py:`/`nopy:`, `fuzzy:`.
//! - Wildcards (`*`, `?`) and path separators (`\` or `/` automatically matching full path).
//! - Predicates: `ext:`, `*.ext`, `size:`, `dm:`/`datemodified:`, `file:`, `folder:`, `type:`,
//!   `attrib:`, `len:`, `depth:`, `parent:`, `infolder:`, `empty:`, `root:`, `content:`.
//! - Custom filter macro expansion (e.g. `pic:`, `doc:`, `code:`).

use std::collections::HashMap;
use std::ops::Range;
use std::path::Path;

use nucleo::pattern::{CaseMatching, Normalization, Pattern};
use nucleo::{Matcher, Utf32Str};
use regex::RegexBuilder;

use crate::index_query::{Clock, Kind, TypeFilter, parse_date_filter, parse_size_filter};
use crate::path::{key as path_key, key_within};
use crate::pinyin;

/// Precedence between whitespace `AND` and `|` `OR`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OrPrecedence {
    /// Everything default: `|` binds tighter than space (`a b | c` == `a AND (b OR c)`).
    #[default]
    OrTighter,
    /// Standard boolean precedence: space `AND` binds tighter than `|` (`a b | c` == `(a AND b) OR c`).
    AndTighter,
}

/// Matching modifiers (set globally from UI toggles and overridden per-term).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[expect(clippy::struct_excessive_bools, reason = "Everything per-term matching switches")]
pub struct QueryModifiers {
    /// Case-sensitive matching (`case:` / `nocase:`).
    pub case_sensitive: bool,
    /// Match against full path instead of filename alone (`path:` / `nopath:`).
    pub match_path: bool,
    /// Match whole words only (`ww:` / `wholeword:`).
    pub whole_word: bool,
    /// Match the entire filename or path (`wfn:` / `exact:`).
    pub whole_filename: bool,
    /// Interpret term as a regular expression (`regex:`).
    pub regex: bool,
    /// Match Hanzi names by Pinyin full spelling & initials (`py:` / `nopy:`).
    pub pinyin: bool,
    /// Enable nucleo fuzzy subsequence matching (`fuzzy:`).
    pub fuzzy: bool,
}

impl Default for QueryModifiers {
    fn default() -> Self {
        Self {
            case_sensitive: false,
            match_path: false,
            whole_word: false,
            whole_filename: false,
            regex: false,
            pinyin: true,
            fuzzy: false,
        }
    }
}

/// Compiled text matcher for a single search term.
#[derive(Clone, Debug)]
pub struct TextMatcher {
    /// Raw pattern text after stripping modifiers.
    pub raw: String,
    /// Lowercase text (for ASCII/Unicode case-insensitive substring & char mask).
    pub lower: String,
    /// Effective modifiers for this term.
    pub modifiers: QueryModifiers,
    kind: MatchKind,
}

#[derive(Clone, Debug)]
enum MatchKind {
    Regex(regex::Regex),
    Wildcard(Wildcard),
    Substring { nucleo: Option<Pattern> },
}

/// Fast `*` and `?` wildcard matcher (case-sensitive or insensitive).
#[derive(Clone, Debug)]
struct Wildcard {
    segments: Vec<WildcardPart>,
    case_sensitive: bool,
}

#[derive(Clone, Debug)]
enum WildcardPart {
    Literal(String),
    AnyOne,
    AnyMany,
}

impl Wildcard {
    fn compile(pattern: &str, case_sensitive: bool) -> Self {
        let mut segments = Vec::new();
        let mut lit = String::new();
        let norm = |s: &str| {
            if case_sensitive {
                s.to_owned()
            } else {
                s.to_lowercase()
            }
        };
        for ch in pattern.chars() {
            match ch {
                '*' => {
                    if !lit.is_empty() {
                        segments.push(WildcardPart::Literal(norm(&lit)));
                        lit.clear();
                    }
                    if !matches!(segments.last(), Some(WildcardPart::AnyMany)) {
                        segments.push(WildcardPart::AnyMany);
                    }
                }
                '?' => {
                    if !lit.is_empty() {
                        segments.push(WildcardPart::Literal(norm(&lit)));
                        lit.clear();
                    }
                    segments.push(WildcardPart::AnyOne);
                }
                _ => lit.push(ch),
            }
        }
        if !lit.is_empty() {
            segments.push(WildcardPart::Literal(norm(&lit)));
        }
        Self {
            segments,
            case_sensitive,
        }
    }

    fn matches(&self, target: &str) -> bool {
        let owned;
        let hay = if self.case_sensitive {
            target
        } else {
            owned = target.to_lowercase();
            &owned
        };
        Self::match_parts(&self.segments, hay)
    }

    fn match_parts(parts: &[WildcardPart], mut hay: &str) -> bool {
        let mut idx = 0;
        while idx < parts.len() {
            match &parts[idx] {
                WildcardPart::Literal(lit) => {
                    let Some(rest) = hay.strip_prefix(lit.as_str()) else {
                        return false;
                    };
                    hay = rest;
                    idx += 1;
                }
                WildcardPart::AnyOne => {
                    let Some(ch) = hay.chars().next() else {
                        return false;
                    };
                    hay = &hay[ch.len_utf8()..];
                    idx += 1;
                }
                WildcardPart::AnyMany => {
                    let tail = &parts[idx + 1..];
                    if tail.is_empty() {
                        return true;
                    }
                    if Self::match_parts(tail, hay) {
                        return true;
                    }
                    for (pos, _) in hay.char_indices().skip(1) {
                        if Self::match_parts(tail, &hay[pos..]) {
                            return true;
                        }
                    }
                    return Self::match_parts(tail, "");
                }
            }
        }
        hay.is_empty()
    }
}

impl TextMatcher {
    /// Compiles a text term with its effective modifiers.
    pub fn compile(raw: &str, mut modifiers: QueryModifiers) -> Self {
        if !modifiers.regex && raw.contains(['\\', '/']) {
            modifiers.match_path = true;
        }
        let lower = raw.to_lowercase();
        let kind = if modifiers.regex {
            match RegexBuilder::new(raw)
                .case_insensitive(!modifiers.case_sensitive)
                .build()
            {
                Ok(re) => MatchKind::Regex(re),
                Err(_) => MatchKind::Substring { nucleo: None },
            }
        } else if raw.contains(['*', '?']) {
            let pat = if modifiers.match_path && !raw.contains(['\\', '/']) {
                format!("*{raw}*")
            } else {
                raw.to_owned()
            };
            MatchKind::Wildcard(Wildcard::compile(&pat, modifiers.case_sensitive))
        } else {
            let nucleo = modifiers.fuzzy.then(|| {
                let case = if modifiers.case_sensitive {
                    CaseMatching::Respect
                } else {
                    CaseMatching::Ignore
                };
                Pattern::parse(raw, case, Normalization::Smart)
            });
            MatchKind::Substring { nucleo }
        };
        Self {
            raw: raw.to_owned(),
            lower,
            modifiers,
            kind,
        }
    }

    /// Evaluates against a candidate string (filename or full path).
    pub fn matches_str(&self, target: &str) -> bool {
        match &self.kind {
            MatchKind::Regex(re) => re.is_match(target),
            MatchKind::Wildcard(w) => w.matches(target),
            MatchKind::Substring { nucleo } => {
                if self.modifiers.whole_filename {
                    return if self.modifiers.case_sensitive {
                        target == self.raw
                    } else {
                        target.to_lowercase() == self.lower
                    };
                }
                if self.modifiers.whole_word {
                    return contains_whole_word(
                        target,
                        &self.raw,
                        &self.lower,
                        self.modifiers.case_sensitive,
                    );
                }
                if contains_str(target, &self.raw, &self.lower, self.modifiers.case_sensitive) {
                    return true;
                }
                if let Some(pat) = nucleo {
                    let mut matcher = Matcher::default();
                    let mut buf = Vec::new();
                    if pat.score(Utf32Str::new(target, &mut buf), &mut matcher).is_some() {
                        return true;
                    }
                }
                false
            }
        }
    }

    /// Evaluates against a filename plus its precomputed Pinyin spellings.
    pub fn matches_name_with_pinyin<'a>(
        &self,
        name: &str,
        spellings: impl Iterator<Item = &'a str>,
    ) -> bool {
        if self.matches_str(name) {
            return true;
        }
        if !self.modifiers.pinyin || self.modifiers.regex || self.modifiers.match_path {
            return false;
        }
        if !self.lower.is_ascii() {
            return false;
        }
        for sp in spellings {
            if self.matches_str(sp) {
                return true;
            }
        }
        false
    }

    /// Returns byte ranges in `target` matching this term for UI highlighting.
    pub fn highlight_in(&self, target: &str) -> Vec<Range<usize>> {
        match &self.kind {
            MatchKind::Regex(re) => re.find_iter(target).map(|m| m.start()..m.end()).collect(),
            MatchKind::Wildcard(_) => {
                // Highlight non-wildcard literal pieces in order.
                let mut out = Vec::new();
                let mut offset = 0;
                for part in self.raw.split(['*', '?']).filter(|s| !s.is_empty()) {
                    if let Some(at) = find_ci(&target[offset..], part) {
                        let start = offset + at;
                        let end = start + part.len();
                        out.push(start..end);
                        offset = end;
                    }
                }
                out
            }
            MatchKind::Substring { nucleo } => {
                if self.modifiers.case_sensitive {
                    let mut out = Vec::new();
                    let mut at = 0;
                    while let Some(pos) = target[at..].find(&self.raw) {
                        let start = at + pos;
                        let end = start + self.raw.len();
                        out.push(start..end);
                        at = end;
                    }
                    return out;
                }
                if let Some(range) = find_ci_range(target, &self.lower) {
                    return vec![range];
                }
                if let Some(pat) = nucleo {
                    let mut matcher = Matcher::default();
                    let mut buf = Vec::new();
                    let mut idx = Vec::new();
                    if pat
                        .indices(Utf32Str::new(target, &mut buf), &mut matcher, &mut idx)
                        .is_some()
                    {
                        return crate::filter::char_ranges_to_bytes(target, &mut idx);
                    }
                }
                Vec::new()
            }
        }
    }
}

fn contains_str(hay: &str, needle: &str, needle_lower: &str, case_sensitive: bool) -> bool {
    if needle.is_empty() {
        return true;
    }
    if case_sensitive {
        hay.contains(needle)
    } else if hay.is_ascii() && needle_lower.is_ascii() {
        ascii_contains_ci(hay.as_bytes(), needle_lower.as_bytes())
    } else {
        hay.to_lowercase().contains(needle_lower)
    }
}

fn ascii_contains_ci(hay: &[u8], needle_lower: &[u8]) -> bool {
    if needle_lower.is_empty() {
        return true;
    }
    if needle_lower.len() > hay.len() {
        return false;
    }
    hay.windows(needle_lower.len())
        .any(|w| w.iter().zip(needle_lower).all(|(a, b)| a.to_ascii_lowercase() == *b))
}

fn contains_whole_word(
    hay: &str,
    needle: &str,
    needle_lower: &str,
    case_sensitive: bool,
) -> bool {
    if needle.is_empty() {
        return true;
    }
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    let check_bounds = |s: &str, start: usize, end: usize| {
        let before_ok = s[..start].chars().next_back().is_none_or(|c| !is_word(c));
        let after_ok = s[end..].chars().next().is_none_or(|c| !is_word(c));
        before_ok && after_ok
    };
    if case_sensitive {
        let mut from = 0;
        while let Some(at) = hay[from..].find(needle) {
            let start = from + at;
            let end = start + needle.len();
            if check_bounds(hay, start, end) {
                return true;
            }
            from = end;
        }
        false
    } else {
        let lower_hay = hay.to_lowercase();
        let mut from = 0;
        while let Some(at) = lower_hay[from..].find(needle_lower) {
            let start = from + at;
            let end = start + needle_lower.len();
            if check_bounds(&lower_hay, start, end) {
                return true;
            }
            from = end;
        }
        false
    }
}

fn find_ci(hay: &str, needle: &str) -> Option<usize> {
    let lower_hay = hay.to_lowercase();
    let lower_needle = needle.to_lowercase();
    lower_hay.find(&lower_needle)
}

fn find_ci_range(hay: &str, needle_lower: &str) -> Option<Range<usize>> {
    if needle_lower.is_empty() {
        return None;
    }
    if hay.is_ascii() && needle_lower.is_ascii() {
        let hb = hay.as_bytes();
        let nb = needle_lower.as_bytes();
        return hb
            .windows(nb.len())
            .position(|w| w.iter().zip(nb).all(|(a, b)| a.to_ascii_lowercase() == *b))
            .map(|start| start..start + nb.len());
    }
    let lower_hay = hay.to_lowercase();
    let at = lower_hay.find(needle_lower)?;
    // Map character count if UTF-8 lengths differ; fallback safely.
    let char_start = lower_hay[..at].chars().count();
    let char_len = needle_lower.chars().count();
    let byte_start = hay.char_indices().nth(char_start).map(|(i, _)| i)?;
    let byte_end = hay[byte_start..]
        .char_indices()
        .nth(char_len)
        .map_or(hay.len(), |(i, _)| byte_start + i);
    Some(byte_start..byte_end)
}

/// Attribute bit mask stored in `Index::attrs` (matches `index::KEPT_ATTRS`).
pub const ATTR_BIT_READONLY: u8 = 1 << 0;
/// Hidden attribute bit in `Index::attrs`.
pub const ATTR_BIT_HIDDEN: u8 = 1 << 1;
/// System attribute bit in `Index::attrs`.
pub const ATTR_BIT_SYSTEM: u8 = 1 << 2;
/// Archive attribute bit in `Index::attrs`.
pub const ATTR_BIT_ARCHIVE: u8 = 1 << 3;

/// Single query predicate / atom.
#[derive(Clone, Debug)]
pub enum QueryAtom {
    /// Text term (filename or full path).
    Text(TextMatcher),
    /// File extensions (`ext:rs;toml`, `*.rs`), lowercase without dot.
    Ext(Vec<String>),
    /// Size range in bytes, inclusive (files only).
    Size(u64, u64),
    /// Modified time `[start, end)` in Unix seconds.
    DateModified(i64, i64),
    /// `file:` or `folder:`.
    Kind(Kind),
    /// `type:image;video`.
    Type(Vec<TypeFilter>),
    /// `attrib:r|h|s|a` or `attrib:!h`.
    Attrib {
        /// Bits that must be set.
        include: u8,
        /// Bits that must be clear.
        exclude: u8,
    },
    /// Filename length in characters (`len:>64`, `len:10..20`).
    NameLen(usize, usize),
    /// Path depth (`depth:2..4`, number of path separators).
    PathDepth(u16, u16),
    /// Direct children of a folder (`parent:D:\Projects`), stored as normalized path key.
    Parent(String),
    /// Recursive descendants of a folder (`infolder:D:\Projects`), stored as normalized path key.
    InFolder(String),
    /// Empty files (0 bytes) or empty folders (0 children).
    Empty,
    /// Root volume entries (`parent == NO_PARENT`).
    Root,
    /// Streaming file contents search (`content:"needle"`).
    Content(String),
}

/// Boolean AST node.
#[derive(Clone, Debug)]
pub enum QueryExpr {
    /// Empty query (matches everything when listed).
    Empty,
    /// All children must match.
    And(Vec<Self>),
    /// Any child matches.
    Or(Vec<Self>),
    /// Negation.
    Not(Box<Self>),
    /// Leaf predicate.
    Atom(QueryAtom),
}

/// Item metadata passed to [`QueryExpr::matches_item`].
pub struct ItemView<'a> {
    /// File or folder name (without parent).
    pub name: &'a str,
    /// Lazily built full path string (only built when a path-dependent predicate asks for it).
    pub full_path: &'a dyn Fn() -> String,
    /// Lazily built normalized parent path key.
    pub parent_key: &'a dyn Fn() -> String,
    /// Lazily built path depth (separator count).
    pub depth: &'a dyn Fn() -> u16,
    /// Whether this item is a folder.
    pub is_dir: bool,
    /// File size in bytes (0 for folders).
    pub size: u64,
    /// Modified time in Unix seconds (0 if unknown).
    pub modified: i64,
    /// Compact attribute bits (`ATTR_BIT_*`).
    pub attrs: u8,
    /// Whether this item has zero children (for folders) or zero bytes (for files).
    pub is_empty: &'a dyn Fn() -> bool,
    /// Whether this item is a volume root.
    pub is_root: bool,
    /// Pinyin spellings if precomputed; empty iterator otherwise.
    pub spellings: &'a [&'a str],
}

impl QueryExpr {
    /// Whether any branch contains a predicate requiring full path, parent key, depth, or empty check.
    pub fn needs_tree_context(&self) -> bool {
        match self {
            Self::Empty => false,
            Self::And(v) | Self::Or(v) => v.iter().any(Self::needs_tree_context),
            Self::Not(inner) => inner.needs_tree_context(),
            Self::Atom(atom) => match atom {
                QueryAtom::Text(t) => t.modifiers.match_path,
                QueryAtom::PathDepth(..)
                | QueryAtom::Parent(_)
                | QueryAtom::InFolder(_)
                | QueryAtom::Empty
                | QueryAtom::Root => true,
                _ => false,
            },
        }
    }

    /// Evaluates this AST against an item (ignoring `Content`, which runs asynchronously).
    pub fn matches_item(&self, item: &ItemView<'_>) -> bool {
        match self {
            Self::Empty => true,
            Self::And(parts) => parts.iter().all(|p| p.matches_item(item)),
            Self::Or(parts) => parts.iter().any(|p| p.matches_item(item)),
            Self::Not(inner) => !inner.matches_item(item),
            Self::Atom(atom) => match atom {
                QueryAtom::Text(t) => {
                    if t.modifiers.match_path {
                        let path = (item.full_path)();
                        t.matches_str(&path)
                    } else if !item.spellings.is_empty() {
                        t.matches_name_with_pinyin(item.name, item.spellings.iter().copied())
                    } else if t.modifiers.pinyin
                        && !t.modifiers.regex
                        && t.lower.is_ascii()
                        && pinyin::has_han(item.name)
                    {
                        let sp = pinyin::spellings(item.name);
                        t.matches_name_with_pinyin(item.name, sp.iter().map(String::as_str))
                    } else {
                        t.matches_str(item.name)
                    }
                }
                QueryAtom::Ext(exts) => {
                    if item.is_dir {
                        return false;
                    }
                    let ext = match item.name.rfind('.') {
                        Some(at) if at > 0 => &item.name[at + 1..],
                        _ => return false,
                    };
                    exts.iter().any(|e| e.eq_ignore_ascii_case(ext))
                }
                QueryAtom::Size(lo, hi) => !item.is_dir && (*lo..=*hi).contains(&item.size),
                QueryAtom::DateModified(lo, hi) => {
                    item.modified != 0 && (*lo..*hi).contains(&item.modified)
                }
                QueryAtom::Kind(Kind::File) | QueryAtom::Content(_) => !item.is_dir,
                QueryAtom::Kind(Kind::Folder) => item.is_dir,
                QueryAtom::Type(types) => types.iter().any(|t| t.accepts(item.name, item.is_dir)),
                QueryAtom::Attrib { include, exclude } => {
                    (item.attrs & include) == *include && (item.attrs & exclude) == 0
                }
                QueryAtom::NameLen(lo, hi) => {
                    let len = item.name.chars().count();
                    (*lo..=*hi).contains(&len)
                }
                QueryAtom::PathDepth(lo, hi) => (*lo..=*hi).contains(&(item.depth)()),
                QueryAtom::Parent(target_key) => (item.parent_key)() == *target_key,
                QueryAtom::InFolder(prefix_key) => {
                    let pkey = (item.parent_key)();
                    key_within(&pkey, prefix_key)
                }
                QueryAtom::Empty => (item.is_empty)(),
                QueryAtom::Root => item.is_root,
            },
        }
    }

    /// Collects byte highlight ranges for `(name_highlights, path_highlights)` on a visible row.
    pub fn collect_highlights(
        &self,
        name: &str,
        full_path: &str,
        name_out: &mut Vec<Range<usize>>,
        path_out: &mut Vec<Range<usize>>,
    ) {
        match self {
            Self::And(parts) | Self::Or(parts) => {
                for p in parts {
                    p.collect_highlights(name, full_path, name_out, path_out);
                }
            }
            Self::Atom(QueryAtom::Text(t)) => {
                if t.modifiers.match_path {
                    path_out.extend(t.highlight_in(full_path));
                    name_out.extend(t.highlight_in(name));
                } else {
                    name_out.extend(t.highlight_in(name));
                }
            }
            Self::Empty | Self::Not(_) | Self::Atom(_) => {}
        }
    }

    /// Collects all positive `TextMatcher` atoms for char-mask prefiltering when applicable.
    pub(crate) fn collect_positive_texts<'a>(&'a self, out: &mut Vec<&'a TextMatcher>) {
        match self {
            Self::And(parts) => {
                for p in parts {
                    p.collect_positive_texts(out);
                }
            }
            Self::Atom(QueryAtom::Text(t)) => out.push(t),
            Self::Empty | Self::Not(_) | Self::Or(_) | Self::Atom(_) => {}
        }
    }
}

/// Top-level parsed query ready for execution.
#[derive(Clone, Debug)]
pub struct ParsedQuery {
    /// Original query string.
    pub raw: String,
    /// Root AST expression.
    pub expr: QueryExpr,
    /// All `content:` needles found in positive positions.
    pub content_needles: Vec<String>,
    /// True if any branch needs parent/full-path/depth/empty evaluation.
    pub needs_tree_context: bool,
    /// Effective global modifiers.
    pub defaults: QueryModifiers,
}

impl ParsedQuery {
    /// Parses `input` into an Everything AST with macro expansion.
    pub fn parse(
        input: &str,
        clock: Clock,
        defaults: QueryModifiers,
        precedence: OrPrecedence,
        macros: &HashMap<String, String>,
    ) -> Self {
        let mut ctx = ParseCtx {
            clock,
            defaults,
            precedence,
            macros,
            content_needles: Vec::new(),
            depth: 0,
        };
        let expr = ctx.parse_str(input);
        let needs_tree_context = expr.needs_tree_context();
        Self {
            raw: input.to_owned(),
            expr,
            content_needles: ctx.content_needles,
            needs_tree_context,
            defaults,
        }
    }

    /// Convenience parse with default modifiers and no macros.
    pub fn parse_simple(input: &str, clock: Clock) -> Self {
        Self::parse(
            input,
            clock,
            QueryModifiers::default(),
            OrPrecedence::OrTighter,
            &HashMap::new(),
        )
    }

    /// True if the query matches everything (empty expression and no content needles).
    pub fn is_empty(&self) -> bool {
        matches!(self.expr, QueryExpr::Empty) && self.content_needles.is_empty()
    }

    /// Primary content needle, if any.
    pub fn content_needle(&self) -> Option<&str> {
        self.content_needles
            .first()
            .map(String::as_str)
            .filter(|s| !s.trim().is_empty())
    }

    /// Byte highlight ranges `(name_ranges, path_ranges)` for a visible result row.
    pub fn highlight_ranges(&self, name: &str, full_path: &str) -> (Vec<Range<usize>>, Vec<Range<usize>>) {
        let mut name_out = Vec::new();
        let mut path_out = Vec::new();
        self.expr
            .collect_highlights(name, full_path, &mut name_out, &mut path_out);
        (merge_ranges(name_out), merge_ranges(path_out))
    }
}

fn merge_ranges(mut ranges: Vec<Range<usize>>) -> Vec<Range<usize>> {
    if ranges.len() <= 1 {
        return ranges;
    }
    ranges.sort_unstable_by_key(|r| (r.start, r.end));
    let mut merged: Vec<Range<usize>> = Vec::with_capacity(ranges.len());
    for r in ranges {
        if let Some(last) = merged.last_mut()
            && r.start <= last.end
        {
            last.end = last.end.max(r.end);
        } else {
            merged.push(r);
        }
    }
    merged
}

// ───────────────────────── Lexer & Parser ─────────────────────────

#[derive(Clone, Debug, PartialEq, Eq)]
enum Tok {
    LParen,
    RParen,
    Or,
    Not,
    Word(String),
}

fn tokenize(input: &str) -> Vec<Tok> {
    let mut out = Vec::new();
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        match c {
            '<' | '(' => {
                out.push(Tok::LParen);
                i += 1;
            }
            '>' | ')' => {
                out.push(Tok::RParen);
                i += 1;
            }
            '|' => {
                out.push(Tok::Or);
                i += 1;
            }
            '!' => {
                out.push(Tok::Not);
                i += 1;
            }
            _ => {
                let mut word = String::new();
                let mut in_quote = false;
                while i < chars.len() {
                    let ch = chars[i];
                    if ch == '"' {
                        in_quote = !in_quote;
                        i += 1;
                        continue;
                    }
                    if !in_quote && (ch.is_whitespace() || matches!(ch, '(' | ')' | '|')) {
                        break;
                    }
                    // `>` closes a `<...>` group only when no `:` precedes it (so `size:>10mb`
                    // and `len:>5` stay intact).
                    if !in_quote && ch == '>' && !word.contains(':') {
                        break;
                    }
                    if !in_quote && ch == '<' && !word.contains(':') {
                        break;
                    }
                    word.push(ch);
                    i += 1;
                }
                if !word.is_empty() {
                    out.push(Tok::Word(word));
                }
            }
        }
    }
    out
}

struct ParseCtx<'a> {
    clock: Clock,
    defaults: QueryModifiers,
    precedence: OrPrecedence,
    macros: &'a HashMap<String, String>,
    content_needles: Vec<String>,
    depth: u8,
}

impl ParseCtx<'_> {
    fn parse_str(&mut self, input: &str) -> QueryExpr {
        let toks = tokenize(input);
        let mut pos = 0;
        self.parse_expr(&toks, &mut pos)
    }

    fn parse_expr(&mut self, toks: &[Tok], pos: &mut usize) -> QueryExpr {
        match self.precedence {
            OrPrecedence::OrTighter => self.parse_and(toks, pos, true),
            OrPrecedence::AndTighter => self.parse_or(toks, pos),
        }
    }

    fn parse_and(&mut self, toks: &[Tok], pos: &mut usize, or_inside: bool) -> QueryExpr {
        let mut items = Vec::new();
        while *pos < toks.len() {
            if matches!(toks[*pos], Tok::RParen) {
                break;
            }
            if !or_inside && matches!(toks[*pos], Tok::Or) {
                break;
            }
            if matches!(toks[*pos], Tok::Or) {
                // Stray leading `|`: skip it.
                *pos += 1;
                continue;
            }
            let item = if or_inside {
                self.parse_or_tight(toks, pos)
            } else {
                self.parse_unary(toks, pos)
            };
            if !matches!(item, QueryExpr::Empty) {
                items.push(item);
            }
        }
        collapse_and(items)
    }

    fn parse_or(&mut self, toks: &[Tok], pos: &mut usize) -> QueryExpr {
        let mut branches = Vec::new();
        loop {
            let branch = self.parse_and(toks, pos, false);
            if !matches!(branch, QueryExpr::Empty) {
                branches.push(branch);
            }
            if *pos < toks.len() && matches!(toks[*pos], Tok::Or) {
                *pos += 1;
            } else {
                break;
            }
        }
        collapse_or(branches)
    }

    fn parse_or_tight(&mut self, toks: &[Tok], pos: &mut usize) -> QueryExpr {
        let mut branches = Vec::new();
        loop {
            let item = self.parse_unary(toks, pos);
            if !matches!(item, QueryExpr::Empty) {
                branches.push(item);
            }
            if *pos < toks.len() && matches!(toks[*pos], Tok::Or) {
                *pos += 1;
            } else {
                break;
            }
        }
        collapse_or(branches)
    }

    fn parse_unary(&mut self, toks: &[Tok], pos: &mut usize) -> QueryExpr {
        if *pos >= toks.len() {
            return QueryExpr::Empty;
        }
        if matches!(toks[*pos], Tok::Not) {
            *pos += 1;
            let inner = self.parse_unary(toks, pos);
            return match inner {
                QueryExpr::Empty => QueryExpr::Empty,
                other => QueryExpr::Not(Box::new(other)),
            };
        }
        if matches!(toks[*pos], Tok::LParen) {
            *pos += 1;
            let inner = self.parse_expr(toks, pos);
            if *pos < toks.len() && matches!(toks[*pos], Tok::RParen) {
                *pos += 1;
            }
            return inner;
        }
        if let Tok::Word(w) = &toks[*pos] {
            *pos += 1;
            return self.parse_word(w);
        }
        QueryExpr::Empty
    }

    fn parse_word(&mut self, raw: &str) -> QueryExpr {
        // Peel chained modifiers (`case:ww:foo`, `path:regex:src/.*`).
        let mut mods = self.defaults;
        let mut rest = raw;
        while let Some((prefix, tail)) = rest.split_once(':') {
            let p = prefix.to_ascii_lowercase();
            let applied = match p.as_str() {
                "case" => {
                    mods.case_sensitive = true;
                    true
                }
                "nocase" => {
                    mods.case_sensitive = false;
                    true
                }
                "path" => {
                    mods.match_path = true;
                    true
                }
                "nopath" => {
                    mods.match_path = false;
                    true
                }
                "ww" | "wholeword" => {
                    mods.whole_word = true;
                    true
                }
                "wfn" | "exact" => {
                    mods.whole_filename = true;
                    true
                }
                "regex" => {
                    mods.regex = true;
                    true
                }
                "py" => {
                    mods.pinyin = true;
                    true
                }
                "nopy" => {
                    mods.pinyin = false;
                    true
                }
                "fuzzy" => {
                    mods.fuzzy = true;
                    true
                }
                _ => false,
            };
            if applied {
                rest = tail;
            } else {
                break;
            }
        }
        if rest.is_empty() {
            return QueryExpr::Empty;
        }
        // `*.ext` shorthand (only when no wildcards inside the extension and no path separators)
        if mods == self.defaults
            && let Some(ext) = rest.strip_prefix("*.")
            && !ext.is_empty()
            && !ext.contains(['*', '?', '.', '\\', '/'])
        {
            return QueryExpr::Atom(QueryAtom::Ext(vec![ext.to_lowercase()]));
        }

        if let Some((key, value)) = rest.split_once(':') {
            let k_lower = key.to_ascii_lowercase();
            // Custom filter macro expansion (prevent infinite recursion via depth guard)
            if value.is_empty()
                && self.depth < 4
                && let Some(expansion) = self.macros.get(&k_lower)
            {
                self.depth += 1;
                let expanded = self.parse_str(expansion);
                self.depth -= 1;
                return expanded;
            }

            if let Some(atom) = self.parse_function(&k_lower, value) {
                return QueryExpr::Atom(atom);
            }
        }

        QueryExpr::Atom(QueryAtom::Text(TextMatcher::compile(rest, mods)))
    }

    fn parse_function(&mut self, key: &str, value: &str) -> Option<QueryAtom> {
        match key {
            "ext" if !value.is_empty() => {
                let exts: Vec<String> = value
                    .split([';', ','])
                    .map(|e| e.trim_start_matches('.').to_lowercase())
                    .filter(|e| !e.is_empty())
                    .collect();
                (!exts.is_empty()).then_some(QueryAtom::Ext(exts))
            }
            "size" => parse_size_filter(value).map(|(lo, hi)| QueryAtom::Size(lo, hi)),
            "dm" | "datemodified" => {
                parse_date_filter(value, self.clock).map(|(lo, hi)| QueryAtom::DateModified(lo, hi))
            }
            "file" if value.is_empty() => Some(QueryAtom::Kind(Kind::File)),
            "folder" if value.is_empty() => Some(QueryAtom::Kind(Kind::Folder)),
            "type" if !value.is_empty() => {
                let types: Option<Vec<TypeFilter>> = value
                    .split([';', ','])
                    .filter(|t| !t.is_empty())
                    .map(|t| TypeFilter::parse(&t.to_ascii_lowercase()))
                    .collect();
                types
                    .filter(|t| !t.is_empty())
                    .map(QueryAtom::Type)
            }
            "attrib" | "attributes" if !value.is_empty() => parse_attrib(value),
            "len" => parse_usize_range(value).map(|(lo, hi)| QueryAtom::NameLen(lo, hi)),
            "depth" | "parents" => parse_usize_range(value).map(|(lo, hi)| {
                QueryAtom::PathDepth(
                    u16::try_from(lo).unwrap_or(u16::MAX),
                    u16::try_from(hi).unwrap_or(u16::MAX),
                )
            }),
            "parent" if !value.is_empty() => Some(QueryAtom::Parent(path_key(Path::new(value)))),
            "infolder" if !value.is_empty() => Some(QueryAtom::InFolder(path_key(Path::new(value)))),
            "empty" if value.is_empty() => Some(QueryAtom::Empty),
            "root" if value.is_empty() => Some(QueryAtom::Root),
            "content" => {
                let trimmed = value.trim();
                if !trimmed.is_empty() {
                    self.content_needles.push(trimmed.to_owned());
                }
                Some(QueryAtom::Content(trimmed.to_owned()))
            }
            _ => None,
        }
    }
}

fn parse_attrib(value: &str) -> Option<QueryAtom> {
    let mut include = 0u8;
    let mut exclude = 0u8;
    let mut negate = false;
    for ch in value.chars() {
        if ch == '!' {
            negate = true;
            continue;
        }
        let bit = match ch.to_ascii_lowercase() {
            'r' => ATTR_BIT_READONLY,
            'h' => ATTR_BIT_HIDDEN,
            's' => ATTR_BIT_SYSTEM,
            'a' => ATTR_BIT_ARCHIVE,
            _ => return None,
        };
        if negate {
            exclude |= bit;
            negate = false;
        } else {
            include |= bit;
        }
    }
    (include != 0 || exclude != 0).then_some(QueryAtom::Attrib { include, exclude })
}

fn parse_usize_range(value: &str) -> Option<(usize, usize)> {
    let v = value.trim();
    if let Some((a, b)) = v.split_once("..") {
        return Some((a.parse().ok()?, b.parse().ok()?));
    }
    if let Some(n) = v.strip_prefix(">=") {
        return Some((n.parse().ok()?, usize::MAX));
    }
    if let Some(n) = v.strip_prefix("<=") {
        return Some((0, n.parse().ok()?));
    }
    if let Some(n) = v.strip_prefix('>') {
        return Some((n.parse::<usize>().ok()?.saturating_add(1), usize::MAX));
    }
    if let Some(n) = v.strip_prefix('<') {
        return Some((0, n.parse::<usize>().ok()?.checked_sub(1)?));
    }
    let n = v.strip_prefix('=').unwrap_or(v).parse().ok()?;
    Some((n, n))
}

fn collapse_and(mut items: Vec<QueryExpr>) -> QueryExpr {
    match items.len() {
        0 => QueryExpr::Empty,
        1 => items.pop().unwrap_or(QueryExpr::Empty),
        _ => QueryExpr::And(items),
    }
}

fn collapse_or(mut items: Vec<QueryExpr>) -> QueryExpr {
    match items.len() {
        0 => QueryExpr::Empty,
        1 => items.pop().unwrap_or(QueryExpr::Empty),
        _ => QueryExpr::Or(items),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn eval_name(query: &str, name: &str, is_dir: bool, size: u64, modified: i64, attrs: u8) -> bool {
        let q = ParsedQuery::parse_simple(query, Clock::default());
        let full = format!(r"C:\work\{name}");
        q.expr.matches_item(&ItemView {
            name,
            full_path: &|| full.clone(),
            parent_key: &|| r"c:\work".to_owned(),
            depth: &|| 2,
            is_dir,
            size,
            modified,
            attrs,
            is_empty: &|| size == 0,
            is_root: false,
            spellings: &[],
        })
    }

    #[test]
    fn boolean_and_or_not_precedence() {
        // Everything default OrTighter: `a b | c` == `a AND (b OR c)`
        assert!(eval_name("report 2026 | 2025", "report_2025.pdf", false, 10, 1, 0));
        assert!(!eval_name("report 2026 | 2025", "notes_2025.pdf", false, 10, 1, 0));
        assert!(eval_name("<foo | bar> !tmp", "bar.rs", false, 10, 1, 0));
        assert!(!eval_name("<foo | bar> !tmp", "bar.tmp", false, 10, 1, 0));
    }

    #[test]
    fn wildcards_regex_and_modifiers() {
        assert!(eval_name("rep*.pdf", "report_q1.pdf", false, 10, 1, 0));
        assert!(eval_name("a?c.txt", "abc.txt", false, 10, 1, 0));
        assert!(!eval_name("a?c.txt", "abbc.txt", false, 10, 1, 0));
        assert!(eval_name("case:Report", "Report.txt", false, 10, 1, 0));
        assert!(!eval_name("case:Report", "report.txt", false, 10, 1, 0));
        assert!(!eval_name("ww:test", "my_test_file.rs", false, 10, 1, 0));
        assert!(eval_name("ww:test", "my test file.rs", false, 10, 1, 0));
        assert!(eval_name("wfn:cargo.toml", "Cargo.toml", false, 10, 1, 0));
        assert!(!eval_name("wfn:cargo.toml", "my_cargo.toml", false, 10, 1, 0));
        assert!(eval_name(r"regex:^rep.*\d+\.pdf$", "report_2026.pdf", false, 10, 1, 0));
        assert!(eval_name(r"work\rep", "report.txt", false, 10, 1, 0));
    }

    #[test]
    fn attributes_len_depth_parent_empty_macros() {
        assert!(eval_name("attrib:h", "secret.txt", false, 1, 1, ATTR_BIT_HIDDEN));
        assert!(!eval_name("attrib:!h", "secret.txt", false, 1, 1, ATTR_BIT_HIDDEN));
        assert!(eval_name("len:>5", "abcdef.txt", false, 1, 1, 0));
        assert!(!eval_name("len:<5", "abcdef.txt", false, 1, 1, 0));
        assert!(eval_name("depth:2", "a.txt", false, 1, 1, 0));
        assert!(eval_name(r"parent:C:\work", "a.txt", false, 1, 1, 0));
        assert!(!eval_name(r"parent:C:\other", "a.txt", false, 1, 1, 0));
        assert!(eval_name(r"infolder:C:\", "a.txt", false, 1, 1, 0));
        assert!(eval_name("empty:", "empty.txt", false, 0, 1, 0));
        assert!(!eval_name("empty:", "full.txt", false, 10, 1, 0));

        let mut macros = HashMap::new();
        macros.insert("pic".to_owned(), "ext:png;jpg;webp".to_owned());
        let q = ParsedQuery::parse(
            "pic: cat",
            Clock::default(),
            QueryModifiers::default(),
            OrPrecedence::OrTighter,
            &macros,
        );
        let full = r"C:\work\cat.jpg".to_owned();
        assert!(q.expr.matches_item(&ItemView {
            name: "cat.jpg",
            full_path: &|| full.clone(),
            parent_key: &|| r"c:\work".to_owned(),
            depth: &|| 2,
            is_dir: false,
            size: 100,
            modified: 1,
            attrs: 0,
            is_empty: &|| false,
            is_root: false,
            spellings: &[],
        }));
    }

    #[test]
    fn pinyin_and_highlights() {
        assert!(eval_name("bg", "季报告.docx", false, 10, 1, 0));
        assert!(!eval_name("nopy:bg", "季报告.docx", false, 10, 1, 0));
        let q = ParsedQuery::parse_simple("report", Clock::default());
        let (nh, _) = q.highlight_ranges("annual_Report_2026.pdf", r"C:\annual_Report_2026.pdf");
        assert_eq!(nh, vec![7..13]);
    }
}
