//! `everysearch-engine`: Core file indexing, Everything-style query AST, parallel columnar
//! sorting, Pinyin matching, NTFS/ReFS journal abstraction, and streaming content search.

#![cfg_attr(
    test,
    expect(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::unwrap_in_result,
        clippy::panic,
        reason = "a failing test should stop right there"
    )
)]

pub mod collate;
pub mod content;
pub mod dirsize;
pub mod entry;
#[cfg(any(test, feature = "test-support"))]
pub mod fake;
pub mod filetype;
pub mod filter;
pub mod frecency;
pub mod fs;
pub mod hash;
pub mod index;
pub mod index_query;
pub mod index_service;
pub mod journal;
pub mod link;
pub mod office;
pub mod path;
pub mod pdf_text;
pub mod pinyin;
pub mod query;
pub mod rank;
pub mod sort;
pub mod time;
pub mod watches;
#[cfg(windows)]
mod wide;
#[cfg(windows)]
mod winfs;

pub use entry::{Entry, EntryKind};
pub use filter::{BookmarkDef, BookmarkStore, FilterDef, FilterStore};
pub use fs::{Fs, RealFs};
pub use index::{AllSearchOpts, Index, IndexHit, Search, SearchResult};
pub use index_query::{Clock, Kind, NameMatch, TypeFilter};
pub use index_service::{IndexOptions, IndexService, IndexStatus, Rebuild};
pub use query::{OrPrecedence, ParsedQuery, QueryAtom, QueryExpr, QueryModifiers};
pub use sort::{
    MultiResultSet, OverlayHit, ResolvedItem, ResultSet, SortColumn, SortOrder, SortSpec,
};
#[cfg(windows)]
pub use wide::wide;
