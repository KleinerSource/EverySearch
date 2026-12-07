# EverySearch

Fast global file search for Windows written in Rust + GPUI, inspired by Voidtools *Everything* and built on the zero-UI indexing/search core extracted from [Arke](https://github.com/Koimsurai/Arke).

## Features

- **Instant Global Indexing**: Compact memory-mapped columnar index (`ESIDX001`) with incremental overlay & checkpoints (`ESCKP001`), scaling to millions of files in ~80 MB RAM and millisecond query latencies.
- **Dual-Mode NTFS / ReFS Indexing**:
  - Optional background Windows service (`EverySearchIndex`, via `everysearch.exe --indexd install`) reads `$MFT` directly and follows live NTFS/ReFS USN change journals without repeated UAC prompts.
  - Automatic unprivileged fallback using parallel directory traversal and `ReadDirectoryChangesW`.
- **Full Everything-Style Search Syntax**:
  - Boolean logic: implicit AND (space), OR (`|`), NOT (`!`), grouping (`<...>` / `(...)`).
  - Modifiers: `case:` / `nocase:`, `path:` / `nopath:`, `ww:` / `wholeword:`, `wfn:` / `exact:`, `regex:`, `py:` / `nopy:` (full Pinyin & initials), `fuzzy:`, `*` and `?` wildcards.
  - Functions: `ext:`, `*.ext`, `size:`, `dm:`, `file:`, `folder:`, `type:`, `attrib:`, `len:`, `depth:`, `parent:`, `infolder:`, `empty:`, `root:`, `content:` (plain text, UTF-8/16, Office OOXML, PDF), plus user filter macros.
- **Dual Windows (GPUI)**:
  - **Classic Main Window**: Search bar with modifier toggles (`Aa`, `\b`, `\`, `.*`, `拼`), Filter & Bookmark bars, virtualized `uniform_list` multi-column table with match highlights and parallel Rayon column sorting, instant folder sizes, collapsible Preview Pane (images, code/text with `content:` match highlight, Office/PDF snippets), native Shell `IContextMenu` right-click, and Settings/Filter dialogs.
  - **Quick Launcher**: Spotlight/Raycast-style floating window toggled via global hotkey (`Alt+Space` by default) with frecency-boosted ranking and one-key `Tab` handoff to the Main Window.
- **`es.exe` CLI**: Live IPC search against the running app + direct offline `index.bin` mmap fallback, sorting, JSON Lines, CSV, and `.efu` export.
- **Built-in Auto-Updater**: Checks GitHub Releases (`KleinerSource/EverySearch`) over WinHTTP, verifies SHA-256 checksums, and upgrades cleanly via the Inno Setup installer.

## Installation

Download the latest release from [GitHub Releases](https://github.com/KleinerSource/EverySearch/releases):

- **Installer (Recommended)**: `everysearch-<version>-x64-setup.exe`
  - Installs per-user (`%LOCALAPPDATA%\Programs\EverySearch`) without admin rights by default, or system-wide (`Program Files`) with optional `EverySearchIndex` service setup.
  - Optionally adds `es.exe` to `PATH`.
- **Portable**: `everysearch-<version>-x64-portable.zip`
  - Includes `portable.txt` so configuration and index data stay inside `./data`.

## `es.exe` CLI Examples

```powershell
# Search Rust source files modified in the last 7 days
es -n 20 -size -dm ext:rs dm:7d

# Export search results to CSV or Everything File List (.efu)
es -export-csv results.csv size:>10mb
es -export-efu archive.efu project\

# Offline mmap search using saved index.bin when GUI isn't running
es --offline -sort size-desc "*.pdf"
```

## Building from Source

Requires Windows 10/11 (x64), Rust toolchain (`1.100+`), and Windows SDK (`fxc.exe` for release HLSL shaders; debug builds work without Windows SDK):

```powershell
cargo test --workspace
cargo build --release -p everysearch-app -p everysearch-cli
```

To also package `dist/everysearch-<version>-x64-setup.exe` and `dist/everysearch-<version>-x64-portable.zip` (requires Inno Setup 6.7.4+):

```powershell
pwsh -File scripts/package-release.ps1 -Version 0.1.0
```

## License & Attribution

Licensed under **GNU AGPL-3.0-only** ([LICENSE](LICENSE)). Vendored `third_party/` crates retain their upstream `Apache-2.0` / `MIT` licenses.
