# Changelog

All notable changes to EverySearch are documented in this file.

## [0.4.12] - 2026-12-13

### Fixed & Improved
- **Eliminated Idle/Background High CPU Usage (`大幅降低后台与扫描期 CPU 占用`)**:
  - Updated `Index::children_of` to resolve directories in `O(depth)` via `self.children` instead of linearly scanning all indexed nodes on every `120ms` filesystem change batch.
  - Replaced per-node `PathBuf` allocations and overlay map lookups in `Index::search_all` with a single `overlay_superseded_bits` bitset pass.
  - Split `PresortedEmpty` cache into a pre-sorted base node list plus incremental overlay merge (`apply_overlay_to_presorted`), preventing OS file churn from triggering full 1.5M+ item rescans and parallel sorts; removed per-comparison Unicode heap allocations in `cmp_name_fast` and bounded `scan_pool` / `sort_packed_ids` parallelism (`PAR_SORT_THRESHOLD = 16_384`).
  - Added `IndexService::data_revision` / `AppState::index_data_revision` so status-only scan progress ticks update the status bar without re-running full searches, coalesced duplicate `UiEvent` bursts, and debounced/throttled `MainWindow` live refreshes (`350ms` active, `1500ms` inactive, immediate catch-up on window activation).
  - Added negative caching in `AppState::dir_size_or_request` (and channel-full inflight cleanup) to stop unindexed network/unreadable folders from re-queuing every render frame.

## [0.4.11] - 2026-12-13

### Added
- **Main Window Geometry Persistence (`记忆主窗口位置与尺寸`)**:
  - Automatically remembers the Classic Main Window's restored coordinates, size, and maximized state in `settings.json` (`main_window`) via debounced bounds tracking (`400ms`) and synchronous flush on window close.
  - Restores the window to the matching monitor (`display_id`) across app restarts and tray hide/show cycles, and safely re-centers while preserving remembered dimensions if a previously used monitor is disconnected.

## [0.4.10] - 2026-12-11

### Fixed
- **Selection Jumping to First Row During Arrow Navigation (`修复方向键选择时跳回第一行`)**:
  - Updated `QuickLauncher::run_query` to preserve the active selection by path (and clamp safely on removals) across background `IndexChanged` live refreshes when the search query has not changed, resetting to row 0 only when the user edits the query.
  - Stopped synchronous `Path::is_dir()` probing on Quick Launcher `FrecencySnapshot` items in favor of stored `item.is_dir` metadata, avoiding UI-thread SMB stalls on NAS paths.
  - Anchored single-row selection by path across bounded live insertions in `MainWindow::refresh_search` so background file changes do not shift or reset keyboard selection back to row 0.

## [0.4.9] - 2026-12-10

### Changed & Added
- **Silent Tray Startup on Windows Boot (`开机静默启动`)**:
  - Added `--startup` (along with `--minimized`, `--silent`, and `--background`) launch flag handling so Windows auto-start initializes background indexing, global hotkeys, IPC server, and the system tray icon without popping open the main window.
  - Updated the installer (`HKCU\...\Run\EverySearch`) to pass `--startup` and automatically upgrade existing legacy auto-start registry entries on startup or installer update.
  - Added a **Start silently with Windows** (`开机静默启动（托盘运行）`) toggle directly in **Settings → General**.

## [0.4.8] - 2026-12-08

### Added
- **Mouse Marquee Box Selection (`鼠标框选`)**:
  - Dragging with the left mouse button from empty list space below rows, right of columns, or non-Name columns of unselected rows now draws a translucent selection box (`marquee_fill`) and selects all intersected rows in real time, while Name columns and already-selected rows continue initiating OLE file drag-out.
  - Added `Ctrl+Marquee` additive box selection (restoring the pre-drag base selection when shrinking), smooth vertical edge auto-scrolling (`33ms` loop when dragging past the top or bottom of the result list), and `Escape` cancellation restoring the prior selection.

## [0.4.7] - 2026-12-08

### Added
- **Explorer-Style File Multi-Selection (`文件多选支持`)**:
  - Added `RowSelection` (O(1)-memory interval + XOR toggle set supporting millions of virtualized rows) with `Ctrl+Click`, `Shift+Click`, `Ctrl+Shift+Click`, `Ctrl+A` (scoped to result table), `Shift+Up/Down/PageUp/PageDown/Home/End`, and `Escape` collapse-to-single.
  - Preserved multi-selection on press when clicking an already-selected item so dragging drags **all selected files** (`drag_files_out`), while clicking without dragging collapses selection.
  - Enabled batch `Ctrl+C` (multiline paths), `Ctrl+Shift+C` (`CF_HDROP` multi-file copy), `Delete` / `Shift+Delete` batch trash/delete, `Enter` multi-open (up to 15 items), multi-folder native Shell right-click context menu (`SHCreateShellItemArrayFromIDLists`), cursor indicator inside multi-selection, and status bar selection count & combined size summary.

## [0.4.6] - 2026-12-08

### Fixed
- **Double-Click File/Folder & Shell Action Crash (`修复双击打开文件/文件夹偶发崩溃`)**:
  - Moved Windows Shell execution and COM modal calls (`open_item`, `reveal_in_explorer`, `show_properties`, `open_with`, `open_terminal`, `run_as_admin`) off the GPUI UI thread onto dedicated background STA threads using `ShellExecuteExW` (`SEE_MASK_NOASYNC | SEE_MASK_FLAG_LOG_USAGE`), preventing Explorer COM/DDE message pumping from re-entering GPUI while `AppCell` is mutably borrowed.
  - Offloaded Recycle Bin / permanent delete (`delete_items`) and elevated index service UAC prompts (`launch_elevated_indexd`) from UI callbacks to `background_executor()`, offloaded `frecency.json` writes off the UI thread, restricted table row double-clicks to `click_count == 2`, and added a panic log writer to `%LOCALAPPDATA%\EverySearch\crash.log`.

## [0.4.5] - 2026-12-07

### Fixed
- **OLE Drag-Out Crash & Blank Drag Box (`修复拖拽崩溃与网络路径白框`)**:
  - Deferred `drag_files_out` outside GPUI's `on_mouse_move` event dispatch via `cx.spawn(...)` in both Classic Main Window and Quick Launcher while holding `gpui_windows::begin_modal_drag()`, preventing re-entrant `RefCell<App>` borrow panics from `IDropTarget`/`WndProc` callbacks during Windows' modal OLE loop.
  - Added re-entrancy `dragging` guards in both windows and a `seen_down` state machine in `BasicDropSource::QueryContinueDrag` so releasing the mouse button before the deferred loop starts cancels cleanly instead of misfiring a drop.
  - Used native `DoDragDrop` for plain `CF_HDROP`-only objects without Shell PIDLs (such as UNC network paths like `\\Server\Share\...`), eliminating the frozen blank white drag rectangle.

## [0.4.4] - 2026-12-07

### Fixed
- **Outgoing File Drag & Drop (`文件拖拽拖出`)**:
  - Replaced single-item `GetUIObjectOf` drag-out with full Shell `SHCreateDataObject` + `CF_HDROP` `HGLOBAL` attachment and wired left-drag (`>= 6px` threshold) from both Classic Main Window result rows and Quick Launcher rows so files and folders can be dragged out to File Explorer, Desktop, browsers, and third-party apps.
- **Quick Launcher (`Alt+Space`) Selection & Auto-Close**:
  - Replaced `ToggleLauncher` on file open/reveal/`Esc` with an explicit `CloseLauncher` event and single-click open-and-close handling, preventing a race where launching a file or focusing another window accidentally re-opened the launcher.
- **Filter & Bookmark Manager Input Sizing (`过滤器与书签输入框`)**:
  - Gave every `TextInput` a unique entity-scoped GPUI ID, fixed `.w_full().min_w_0()` and `12.5px` modal font inheritance in `flex_input_box`/`input_box`, and constrained long filter query labels with `truncate()` so input boxes render cleanly at normal width and height.

## [0.4.3] - 2026-12-07

### Fixed
- **Real-Time Live Index Refresh (`索引实时自动刷新`)**:
  - Fired `on_change` (`UiEvent::IndexChanged`) immediately after live watcher/journal `drain()` batches record overlay changes, so file creations, edits, renames, and deletions update Main Window and Quick Launcher results live without manual `F5` rebuilds, and lowered settle debounce from `300ms` to `120ms`.
  - Migrated Windows whole-drive recursive watching from `notify` to our native IOCP `winfs::DirWatcher` with `256 KB` local recursive change buffers and noise-reduced `TREE_FILTER` (eliminating `notify` polling & overflow stalls).
  - Indexed subtree contents automatically when folders are newly created, moved in, or renamed under folder watch mode, added Pinyin matching support for live overlay additions in `search_all`, and preserved Quick Look preview zoom/page state when live updates keep the selected item.

## [0.4.2] - 2026-12-07

### Added & Fixed
- **Global Hotkey Live Reload & Press-to-Record (`全局快捷键实时生效与录制`)**:
  - Added immediate zero-restart global hotkey re-registration (`HotkeysChanged` / `SetHotkeysSuspended`) whenever hotkeys are edited, recorded, reset, or toggled in **Settings → Hotkeys**.
  - Decoupled Windows `RegisterHotKey` slots (`MainWindow` & `QuickLauncher`) so a single conflict (e.g. `Alt+Space` taken by another app) no longer disables the other hotkey and now reports exact live status (`Active`, `Conflict`, `Invalid`, `Disabled`).
  - Upgraded **Settings → Hotkeys** with `+`/`-` chord parsing (`Alt+Space`, `Ctrl+Alt+F`), live registration status indicators, press-to-record capture (`Record` / `录制按键`), quick launcher preset pills (`Alt+Space`, `Ctrl+Space`, `Alt+Q`, `Ctrl+Shift+Space`, `Ctrl+Alt+Space`), `Disable`, `Reset Defaults`, `Open Floating Box`, and a top-bar `Launcher` (`悬浮框`) button.
  - Added explicit foreground window activation (`activate_window`) and a `150ms` activation blur guard on `QuickLauncher` so summoning the floating search box via global hotkey reliably focuses its input.

## [0.4.1] - 2026-12-07

### Changed
- **Exclusions ListBox UI (`列表框`)**:
  - Replaced inline exclusion pill tags in **Settings → Exclusions** (`按目录名称排除（全局生效）` and `按指定路径排除`) with classic Everything-style bordered scrollable list boxes (`列表框`) displaying one rule per row, item count badges, selected row highlight, inline `✕` removal, and right-hand `Remove` (`移除`) / `Clear All` (`清空`) / `Browse…` (`浏览…`) controls.

## [0.4.0] - 2026-12-07

### Added
- **Arke-Style Spacebar Quick Look (`空格预览`)**:
  - Pressing `Space` on the selected search result opens a centered Quick Look overlay (dismissed via `Space`, `Esc`, close button, or clicking the backdrop); `Up`/`Down`/`PageUp`/`PageDown` keep switching files live while `Ctrl+±`/`Ctrl+0` control zoom (`50%`–`300%`).
  - **Native Windows PDF Page Rendering (`Windows.Data.Pdf`)**: Renders crisp PDF pages directly via `Windows.Data.Pdf` with `Left`/`Right` multi-page turning and floating page indicator (falling back to text extraction if unavailable).
  - **ZIP Archive Inspection & Encoding Support**: Lists `.zip` central directory contents without extraction, decodes UTF-16 LE / UTF-16 BE / UTF-8 BOM text files properly, scales images up to `1600px`, and skips opening online-only cloud placeholders safely.

## [0.3.0] - 2026-12-07

### Added
- **Everything-Style Folder Exclusions**:
  - **Exclude by Folder Name / Wildcard**: Added `excluded_names` rules (supporting `;`-delimited batch input and `*`/`?` wildcards such as `node_modules;Temp;*_cache`), skipping matching directories and their entire subtrees across directory walking, direct NTFS `$MFT` import, index merge, and live watch/journal updates, with cache invalidation fingerprinting.
  - **Exclude by Path / Wildcard & Folder Picker**: Extended path exclusions (`excluded`) to support path wildcards (`C:\Users\*\AppData\Local\Temp`), added a master `enable_exclusions` toggle, one-click common presets, and a native Windows `IFileOpenDialog` folder browser (`Browse…` / `浏览…`).
- **Categorized Tabbed Settings UI**: Reorganized Settings into 6 clean navigation tabs (`General` / `常规与外观`, `Drives & Network` / `驱动器与网络盘`, `Exclusions` / `目录排除`, `Hotkeys` / `快捷键`, `Index Service` / `后台服务`, `Updates` / `版本与更新`), with direct status-bar shortcuts to Updates and Network Drives.

## [0.2.0] - 2026-12-07

### Added
- **Simplified Chinese (`zh-CN`) Localization**: Auto-detects Windows user UI language (`GetUserDefaultUILanguage` / `LCIDToLocaleName`), adds live zero-restart language switching (`System` / `English` / `简体中文`) in Settings across the Main Window, Quick Launcher, Result Table headers, Preview Pane, Filter & Bookmark Manager, Tray menu, and adds native Simplified Chinese Setup wizard support (`installer/ChineseSimplified.isl`).
- **Network Drive & UNC Share Recognition & Indexing**: Non-blocking discovery of mapped Windows network drives (`DRIVE_REMOTE` + `WNetGetConnectionW`) and active UNC connections (`WNetOpenEnumW`), manual UNC share configuration (`\\server\share`), isolated per-share `IndexService` instances with incremental refresh & offline cache fallback, live 15s drive-mask monitoring, hot-reloadable volume/exclusion settings, and unified `MultiResultSet` merging across Main Window, Quick Launcher, and `es.exe` IPC.

## [0.1.0] - 2026-12-07

### Added
- **Core Search & Index Engine (`everysearch-engine`)**: Columnar memory-mapped index (`ESIDX001`), incremental overlay + checkpoints (`ESCKP001`), recursive-descent Everything query AST (boolean logic, modifiers, wildcards, regex, Pinyin, size/date/attribute/depth/content predicates), 4-byte packed `ResultSet` with Rayon parallel columnar sorting, built-in/custom filters & bookmarks, and instant folder size calculation.
- **NTFS/ReFS Service (`everysearch-indexd`)**: Optional `EverySearchIndex` Windows service for direct `$MFT` enumeration and live NTFS/ReFS USN change journal tracking (`everysearch.exe --indexd`).
- **Windows Integration & CLI (`everysearch-platform`, `everysearch-cli`)**: Native Shell context menus, system icons, global hotkeys, notification tray, `CF_HDROP`/text clipboard, OLE drag-drop, WinHTTP client, and `es.exe` with live IPC + offline mmap fallback + CSV/EFU/JSON export.
- **Dual-Window Desktop UI (`everysearch-ui`, `everysearch-app`)**: GPUI Classic Main Window (modifier toggles, filters/bookmarks, virtualized multi-column table, collapsible preview pane, settings & filter dialogs) and floating Spotlight-style Quick Launcher (`Alt+Space`), with PE icon/version resources and built-in GitHub Releases SHA-256 auto-updater.
- **Installer & Release Automation**: Inno Setup 6 installer (`installer/everysearch.iss`), portable ZIP packager (`scripts/package-release.ps1`), and GitHub Actions CI + Release workflows.
