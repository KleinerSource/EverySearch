//! Internationalization (`en` / `zh-CN`) with live zero-restart language switching and system
//! locale auto-detection.

use std::sync::atomic::{AtomicU8, Ordering};

use everysearch_platform::tray::TrayLabels;
use everysearch_platform::windows::locale::system_is_simplified_chinese;
use everysearch_platform::windows::tray;
use serde::{Deserialize, Serialize};

/// Persisted user language preference.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Language {
    /// Follow the active Windows user UI language (`zh-CN` / `zh-Hans` -> Simplified Chinese, else English).
    #[default]
    System,
    /// Force English UI.
    En,
    /// Force Simplified Chinese UI (`简体中文`).
    ZhCn,
}

/// Active resolved UI language.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ResolvedLang {
    En,
    ZhCn,
}

static ACTIVE: AtomicU8 = AtomicU8::new(0);

/// Resolves `mode` to a concrete UI language using Windows UI locale when set to [`Language::System`].
pub(crate) fn resolve(mode: Language) -> ResolvedLang {
    match mode {
        Language::System => {
            if system_is_simplified_chinese() {
                ResolvedLang::ZhCn
            } else {
                ResolvedLang::En
            }
        }
        Language::En => ResolvedLang::En,
        Language::ZhCn => ResolvedLang::ZhCn,
    }
}

/// Applies `mode` globally and updates system tray menu labels immediately.
pub(crate) fn apply_language(mode: Language) -> ResolvedLang {
    let resolved = resolve(mode);
    ACTIVE.store(
        match resolved {
            ResolvedLang::En => 0,
            ResolvedLang::ZhCn => 1,
        },
        Ordering::Relaxed,
    );
    let s = for_lang(resolved);
    tray::set_labels(TrayLabels {
        open_main: s.tray_open_main.to_owned(),
        open_launcher: s.tray_open_launcher.to_owned(),
        rebuild_index: s.tray_rebuild_index.to_owned(),
        settings: s.tray_settings.to_owned(),
        quit: s.tray_quit.to_owned(),
    });
    resolved
}

/// Returns the currently active resolved language.
pub(crate) fn active() -> ResolvedLang {
    match ACTIVE.load(Ordering::Relaxed) {
        1 => ResolvedLang::ZhCn,
        _ => ResolvedLang::En,
    }
}

/// Returns the static UI string table for the currently active language.
pub(crate) fn strings() -> &'static Strings {
    for_lang(active())
}

const fn for_lang(lang: ResolvedLang) -> &'static Strings {
    match lang {
        ResolvedLang::En => &EN,
        ResolvedLang::ZhCn => &ZH_CN,
    }
}

/// Static UI string table for EverySearch.
pub(crate) struct Strings {
    // Main window
    pub search_placeholder: &'static str,
    pub btn_launcher: &'static str,
    pub btn_preview: &'static str,
    pub btn_filters: &'static str,
    pub btn_settings: &'static str,
    pub empty_results: &'static str,
    pub building_index: &'static str,
    pub usn_live: &'static str,
    pub folder_watch: &'static str,

    // Table headers
    pub col_name: &'static str,
    pub col_path: &'static str,
    pub col_ext: &'static str,
    pub col_size: &'static str,
    pub col_dm: &'static str,

    // Preview pane
    pub preview_select_prompt: &'static str,
    pub preview_folder: &'static str,
    pub preview_size_prefix: &'static str,
    pub preview_attrs_prefix: &'static str,
    pub preview_modified_prefix: &'static str,
    pub preview_open: &'static str,
    pub preview_explorer: &'static str,
    pub preview_copy_path: &'static str,
    pub preview_props: &'static str,
    pub preview_none: &'static str,
    pub preview_truncated: &'static str,
    pub preview_empty_folder: &'static str,
    pub preview_cloud: &'static str,
    pub preview_cannot_open: &'static str,
    pub preview_empty_file: &'static str,

    // Quick Look (Spacebar preview)
    pub ql_open_with: &'static str,
    pub ql_hint_default: &'static str,
    pub ql_hint_pdf: &'static str,

    // Quick launcher
    pub launcher_placeholder: &'static str,
    pub launcher_footer_left: &'static str,
    pub launcher_footer_right: &'static str,

    // Settings modal navigation tabs
    pub tab_general: &'static str,
    pub tab_indexes: &'static str,
    pub tab_exclude: &'static str,
    pub tab_hotkeys: &'static str,
    pub tab_service: &'static str,
    pub tab_updates: &'static str,

    // Settings modal
    pub settings_title: &'static str,
    pub settings_done: &'static str,
    pub sec_volumes: &'static str,
    pub lbl_local_drives: &'static str,
    pub lbl_indexed_roots: &'static str,
    pub lbl_network_drives: &'static str,
    pub toggle_auto_net: &'static str,
    pub btn_detect_drives: &'static str,
    pub note_drives_rescanned: &'static str,
    pub lbl_no_net_detected: &'static str,
    pub net_online: &'static str,
    pub net_offline_cached: &'static str,
    pub net_scanning: &'static str,
    pub net_enabled: &'static str,
    pub net_disabled: &'static str,
    pub ph_drive_input: &'static str,
    pub btn_add_drive: &'static str,

    // Settings -> Exclude tab
    pub sec_exclude_options: &'static str,
    pub toggle_enable_exclusions: &'static str,
    pub sec_exclude_names: &'static str,
    pub hint_exclude_names: &'static str,
    pub ph_exclude_name: &'static str,
    pub btn_add_exclude_name: &'static str,
    pub lbl_common_presets: &'static str,
    pub lbl_no_exclude_names: &'static str,
    pub sec_exclude_paths: &'static str,
    pub hint_exclude_paths: &'static str,
    pub ph_exclude_path: &'static str,
    pub btn_browse_folder: &'static str,
    pub btn_add_exclude_path: &'static str,
    pub lbl_no_exclude_paths: &'static str,
    pub btn_remove_selected: &'static str,
    pub btn_clear_all: &'static str,

    // Settings -> Hotkeys shortcut reference
    pub sec_shortcut_ref: &'static str,
    pub shortcut_ref_lines: &'static str,

    pub sec_behavior: &'static str,
    pub toggle_skip_build: &'static str,
    pub toggle_hidden: &'static str,
    pub toggle_dir_size: &'static str,
    pub toggle_tray: &'static str,
    pub toggle_autostart: &'static str,
    pub lbl_theme: &'static str,
    pub theme_system: &'static str,
    pub theme_light: &'static str,
    pub theme_dark: &'static str,
    pub lbl_language: &'static str,
    pub lang_system: &'static str,
    pub lang_en: &'static str,
    pub lang_zh_cn: &'static str,

    pub sec_hotkeys: &'static str,
    pub hint_hotkeys: &'static str,
    pub lbl_main_window: &'static str,
    pub lbl_quick_launcher: &'static str,
    pub lbl_launcher_presets: &'static str,
    pub btn_apply: &'static str,
    pub btn_record: &'static str,
    pub btn_recording: &'static str,
    pub btn_clear_hotkey: &'static str,
    pub btn_reset_defaults: &'static str,
    pub btn_test_launcher: &'static str,
    pub hk_status_disabled: &'static str,
    pub hk_status_conflict: &'static str,
    pub hk_status_invalid: &'static str,
    pub note_invalid_hotkey: &'static str,
    pub note_hotkey_need_mod: &'static str,
    pub note_hotkey_duplicate: &'static str,
    pub note_hotkeys_saved: &'static str,

    pub sec_service: &'static str,
    pub svc_not_installed: &'static str,
    pub btn_svc_reinstall: &'static str,
    pub btn_svc_install: &'static str,
    pub btn_svc_uninstall: &'static str,
    pub btn_rebuild_index: &'static str,
    pub note_svc_install_ok: &'static str,
    pub note_svc_uninstall_ok: &'static str,
    pub note_uac_failed: &'static str,
    pub note_rebuild_triggered: &'static str,

    pub sec_updates: &'static str,
    pub toggle_auto_updates: &'static str,
    pub btn_check_updates: &'static str,
    pub btn_github_releases: &'static str,
    pub btn_launch_installer: &'static str,
    pub upd_checking: &'static str,
    pub upd_latest: &'static str,

    // Filter & Bookmark Manager modal
    pub fm_title: &'static str,
    pub fm_sec_filters: &'static str,
    pub fm_sec_bookmarks: &'static str,
    pub fm_use: &'static str,
    pub fm_open: &'static str,
    pub fm_delete: &'static str,
    pub fm_add_filter: &'static str,
    pub fm_save_bookmark: &'static str,
    pub fm_close: &'static str,
    pub ph_filter_name: &'static str,
    pub ph_filter_macro: &'static str,
    pub ph_filter_query: &'static str,
    pub ph_bookmark_name: &'static str,

    // Tray menu
    pub tray_open_main: &'static str,
    pub tray_open_launcher: &'static str,
    pub tray_rebuild_index: &'static str,
    pub tray_settings: &'static str,
    pub tray_quit: &'static str,
}

const EN: Strings = Strings {
    search_placeholder: "Search files & folders… (* ? | ! regex: ext: size: dm: content: py:)",
    btn_launcher: "Launcher",
    btn_preview: "Preview",
    btn_filters: "Filters",
    btn_settings: "Settings",
    empty_results: "No matching files",
    building_index: "Building index…",
    usn_live: "USN Journal Live",
    folder_watch: "Folder Watch",

    col_name: "Name",
    col_path: "Path",
    col_ext: "Ext",
    col_size: "Size",
    col_dm: "Date Modified",

    preview_select_prompt: "Select a file or folder to preview",
    preview_folder: "Folder",
    preview_size_prefix: "Size",
    preview_attrs_prefix: "Attrs",
    preview_modified_prefix: "Modified",
    preview_open: "Open",
    preview_explorer: "Explorer",
    preview_copy_path: "Copy Path",
    preview_props: "Props",
    preview_none: "No preview",
    preview_truncated: "… preview truncated …",
    preview_empty_folder: "Empty folder (or contents inaccessible).",
    preview_cloud: "Cloud-only placeholder (stored online). Open it to download.",
    preview_cannot_open: "Unable to open file for preview.",
    preview_empty_file: "0-byte empty file.",

    ql_open_with: "Open With",
    ql_hint_default: "↑↓ / ←→ Switch  ·  Space / Esc Close  ·  Enter Open  ·  Ctrl+± Zoom",
    ql_hint_pdf: "←→ Turn Page  ·  ↑↓ Switch File  ·  Space / Esc Close  ·  Enter Open  ·  Ctrl+± Zoom",

    launcher_placeholder: "Quick Search… (Enter open, Tab main window, Esc hide)",
    launcher_footer_left: "Enter Open  ·  Ctrl+Enter Reveal in Explorer  ·  Tab Send to Main Window",
    launcher_footer_right: "Esc Hide",

    tab_general: "General",
    tab_indexes: "Drives & Network",
    tab_exclude: "Exclusions",
    tab_hotkeys: "Hotkeys",
    tab_service: "Index Service",
    tab_updates: "Updates",

    settings_title: "EverySearch Settings",
    settings_done: "Done",
    sec_volumes: "Local Drives & Custom Roots",
    lbl_local_drives: "Detected local drives:",
    lbl_indexed_roots: "Custom local roots:",
    lbl_network_drives: "Network drives & UNC shares:",
    toggle_auto_net: "Auto-detect mapped network drives",
    btn_detect_drives: "Detect Drives",
    note_drives_rescanned: "Drives and network shares rescanned.",
    lbl_no_net_detected: "No mapped network drives or UNC shares detected yet.",
    net_online: "Online",
    net_offline_cached: "Offline (cached)",
    net_scanning: "Scanning…",
    net_enabled: "Enabled",
    net_disabled: "Disabled",
    ph_drive_input: r"Add local drive or UNC share (e.g. E:\ or \\nas\share)",
    btn_add_drive: "+ Drive / Share",

    sec_exclude_options: "Exclude Options",
    toggle_enable_exclusions: "Enable exclude list",
    sec_exclude_names: "Exclude Folders by Name",
    hint_exclude_names: "Skip matching folders and all contents everywhere (separate multiple with `;`, wildcards `*` `?` supported):",
    ph_exclude_name: "Folder name or pattern (e.g. node_modules;Temp;*_cache)",
    btn_add_exclude_name: "+ Add Name",
    lbl_common_presets: "Quick presets:",
    lbl_no_exclude_names: "No folder names excluded yet.",
    sec_exclude_paths: "Exclude Folders by Path",
    hint_exclude_paths: r"Exclude specific folder paths or path wildcards (e.g. C:\Windows\WinSxS or C:\Users\*\Temp):",
    ph_exclude_path: r"Folder path or wildcard (e.g. D:\Media or C:\Users\*\Temp)",
    btn_browse_folder: "Browse…",
    btn_add_exclude_path: "+ Add Path",
    lbl_no_exclude_paths: "No folder paths excluded yet.",
    btn_remove_selected: "Remove",
    btn_clear_all: "Clear All",

    sec_shortcut_ref: "Built-in Keyboard Shortcuts",
    shortcut_ref_lines: "Space: Quick Look  ·  Ctrl+F / Ctrl+L: Focus search  ·  Ctrl/Shift+Click · Drag Box · Ctrl+A: Multi-select\nEnter: Open  ·  Ctrl+Enter: Reveal in Explorer  ·  Ctrl+C: Copy path(s)  ·  Ctrl+Shift+C: Copy file(s)\nF5: Rebuild index  ·  Ctrl+± / 0: Preview zoom",

    sec_behavior: "Indexing, Appearance & Language",
    toggle_skip_build: "Skip Build Dirs (target/node_modules)",
    toggle_hidden: "Show Hidden/System Files",
    toggle_dir_size: "Compute Folder Sizes",
    toggle_tray: "Minimize to Tray on Close",
    toggle_autostart: "Start silently with Windows",
    lbl_theme: "Theme:",
    theme_system: "System",
    theme_light: "Light",
    theme_dark: "Dark",
    lbl_language: "Language:",
    lang_system: "System",
    lang_en: "English",
    lang_zh_cn: "简体中文",

    sec_hotkeys: "Global Hotkeys",
    hint_hotkeys: "Press global hotkeys from any app to toggle EverySearch. Supports Alt+Space, Ctrl+Alt+F, or click Record.",
    lbl_main_window: "Main Window:",
    lbl_quick_launcher: "Floating Quick Launcher:",
    lbl_launcher_presets: "Quick Launcher presets:",
    btn_apply: "Apply",
    btn_record: "Record",
    btn_recording: "Press keys… (Esc)",
    btn_clear_hotkey: "Disable",
    btn_reset_defaults: "Reset Defaults",
    btn_test_launcher: "Open Floating Box",
    hk_status_disabled: "Disabled",
    hk_status_conflict: "Conflict (taken by another app)",
    hk_status_invalid: "Invalid hotkey",
    note_invalid_hotkey: "Invalid hotkey syntax (e.g. Alt+Space, Ctrl+Alt+F, Ctrl+Shift+Space).",
    note_hotkey_need_mod: "Include Ctrl, Alt, or Win modifier (or use F1–F24).",
    note_hotkey_duplicate: "Main Window and Quick Launcher cannot use the same hotkey.",
    note_hotkeys_saved: "Hotkeys updated and applied immediately.",

    sec_service: "NTFS / ReFS MFT Service (EverySearchIndex)",
    svc_not_installed: "Not installed (using folder watch fallback)",
    btn_svc_reinstall: "Reinstall / Update (UAC)",
    btn_svc_install: "Install Service (UAC)",
    btn_svc_uninstall: "Uninstall Service (UAC)",
    btn_rebuild_index: "Force Rebuild Index",
    note_svc_install_ok: "Elevated service installer launched.",
    note_svc_uninstall_ok: "Elevated service uninstaller launched.",
    note_uac_failed: "UAC elevation cancelled or failed.",
    note_rebuild_triggered: "Full index rebuild triggered.",

    sec_updates: "Version & Updates",
    toggle_auto_updates: "Auto-check updates",
    btn_check_updates: "Check for Updates",
    btn_github_releases: "GitHub Releases",
    btn_launch_installer: "Launch Installer",
    upd_checking: "Checking GitHub Releases…",
    upd_latest: "You are running the latest release.",

    fm_title: "Filters & Bookmarks",
    fm_sec_filters: "Filters & Macros",
    fm_sec_bookmarks: "Bookmarks",
    fm_use: "Use",
    fm_open: "Open",
    fm_delete: "Delete",
    fm_add_filter: "+ Add Filter",
    fm_save_bookmark: "+ Save Current Query",
    fm_close: "Close",
    ph_filter_name: "Filter Name (e.g. Rust Sources)",
    ph_filter_macro: "Macro (e.g. rs)",
    ph_filter_query: "Filter query (e.g. ext:rs;toml)",
    ph_bookmark_name: "Bookmark Name for current search",

    tray_open_main: "Open EverySearch",
    tray_open_launcher: "Quick Launcher",
    tray_rebuild_index: "Rebuild Index",
    tray_settings: "Settings...",
    tray_quit: "Quit",
};

const ZH_CN: Strings = Strings {
    search_placeholder: "搜索文件与文件夹…（支持 * ? | ! regex: ext: size: dm: content: py:）",
    btn_launcher: "悬浮框",
    btn_preview: "预览",
    btn_filters: "过滤器",
    btn_settings: "设置",
    empty_results: "没有匹配的文件",
    building_index: "正在建立索引…",
    usn_live: "USN 日志实时同步",
    folder_watch: "目录监控",

    col_name: "名称",
    col_path: "路径",
    col_ext: "扩展名",
    col_size: "大小",
    col_dm: "修改日期",

    preview_select_prompt: "选择文件或文件夹以预览",
    preview_folder: "文件夹",
    preview_size_prefix: "大小",
    preview_attrs_prefix: "属性",
    preview_modified_prefix: "修改时间",
    preview_open: "打开",
    preview_explorer: "在资源管理器中显示",
    preview_copy_path: "复制路径",
    preview_props: "属性",
    preview_none: "暂无预览",
    preview_truncated: "… 预览内容已截断 …",
    preview_empty_folder: "空文件夹（或暂无访问权限）。",
    preview_cloud: "云端占位文件（仅在线存储），打开文件即可下载到本地。",
    preview_cannot_open: "无法打开该文件进行预览。",
    preview_empty_file: "0 字节空文件。",

    ql_open_with: "打开方式",
    ql_hint_default: "↑↓ / ←→ 切换文件  ·  空格 / Esc 关闭  ·  Enter 打开  ·  Ctrl+± 缩放",
    ql_hint_pdf: "←→ 翻页  ·  ↑↓ 切换文件  ·  空格 / Esc 关闭  ·  Enter 打开  ·  Ctrl+± 缩放",

    launcher_placeholder: "快速搜索…（Enter 打开，Tab 切换主窗口，Esc 隐藏）",
    launcher_footer_left: "Enter 打开  ·  Ctrl+Enter 定位目录  ·  Tab 发送到主窗口",
    launcher_footer_right: "Esc 隐藏",

    tab_general: "常规与外观",
    tab_indexes: "驱动器与网络盘",
    tab_exclude: "目录排除",
    tab_hotkeys: "快捷键",
    tab_service: "后台服务",
    tab_updates: "版本与更新",

    settings_title: "EverySearch 设置",
    settings_done: "完成",
    sec_volumes: "本地驱动器与自定义路径",
    lbl_local_drives: "检测到的本地驱动器：",
    lbl_indexed_roots: "自定义本地根目录：",
    lbl_network_drives: "网络硬盘与 UNC 共享：",
    toggle_auto_net: "自动识别并索引已映射的网络硬盘",
    btn_detect_drives: "重新检测驱动器",
    note_drives_rescanned: "已重新扫描本地驱动器与网络共享。",
    lbl_no_net_detected: "暂未检测到已映射的网络硬盘或 UNC 共享。",
    net_online: "在线",
    net_offline_cached: "离线（使用缓存）",
    net_scanning: "扫描中…",
    net_enabled: "已启用",
    net_disabled: "已禁用",
    ph_drive_input: r"输入盘符或网络共享路径（如 E:\ 或 \\nas\share）",
    btn_add_drive: "+ 添加卷/网络盘",

    sec_exclude_options: "排除选项",
    toggle_enable_exclusions: "启用目录排除列表",
    sec_exclude_names: "按目录名称排除（全局生效）",
    hint_exclude_names: "在所有磁盘跳过指定名称的目录及其全部子内容（可用分号 `;` 批量添加，支持 `*` `?` 通配符）：",
    ph_exclude_name: "输入目录名或通配符（如 node_modules;Temp;*_cache）",
    btn_add_exclude_name: "+ 添加名称",
    lbl_common_presets: "常用目录名快捷添加：",
    lbl_no_exclude_names: "暂未添加需要排除的目录名称。",
    sec_exclude_paths: "按指定路径排除",
    hint_exclude_paths: r"排除特定完整路径或路径通配符（如 C:\Windows\WinSxS 或 C:\Users\*\Temp）：",
    ph_exclude_path: r"输入文件夹路径或通配符（如 D:\Media 或 C:\Users\*\Temp）",
    btn_browse_folder: "浏览…",
    btn_add_exclude_path: "+ 添加路径",
    lbl_no_exclude_paths: "暂未添加路径排除规则。",
    btn_remove_selected: "移除",
    btn_clear_all: "清空",

    sec_shortcut_ref: "内置快捷键一览",
    shortcut_ref_lines: "空格：快速预览  ·  Ctrl+F / Ctrl+L：聚焦搜索框  ·  Ctrl/Shift+点击 · 鼠标框选 · Ctrl+A：多选\nEnter：打开  ·  Ctrl+Enter：定位目录  ·  Ctrl+C：复制路径  ·  Ctrl+Shift+C：复制文件\nF5：重建索引  ·  Ctrl+± / 0：缩放预览",

    sec_behavior: "索引、外观与界面语言",
    toggle_skip_build: "跳过构建缓存目录 (target/node_modules)",
    toggle_hidden: "显示隐藏/系统文件",
    toggle_dir_size: "计算文件夹大小",
    toggle_tray: "关闭窗口时最小化到系统托盘",
    toggle_autostart: "开机静默启动（托盘运行）",
    lbl_theme: "主题：",
    theme_system: "跟随系统",
    theme_light: "浅色",
    theme_dark: "深色",
    lbl_language: "界面语言：",
    lang_system: "跟随系统",
    lang_en: "English",
    lang_zh_cn: "简体中文",

    sec_hotkeys: "全局快捷键",
    hint_hotkeys: "在任意应用中按下全局快捷键即可唤出窗口。支持 Alt+Space / alt-space 格式，或直接点击“录制按键”。",
    lbl_main_window: "主窗口：",
    lbl_quick_launcher: "悬浮搜索框（快速启动器）：",
    lbl_launcher_presets: "悬浮框常用预设：",
    btn_apply: "应用",
    btn_record: "录制按键",
    btn_recording: "请按键… (Esc取消)",
    btn_clear_hotkey: "禁用",
    btn_reset_defaults: "恢复默认",
    btn_test_launcher: "测试打开悬浮框",
    hk_status_disabled: "未启用",
    hk_status_conflict: "已被其他程序占用，请更换",
    hk_status_invalid: "格式无效",
    note_invalid_hotkey: "快捷键格式无效（示例：Alt+Space、Ctrl+Alt+F、Ctrl+Shift+Space）",
    note_hotkey_need_mod: "全局快捷键需包含 Ctrl / Alt / Win 修饰键，或使用 F1–F24。",
    note_hotkey_duplicate: "主窗口与悬浮搜索框不能使用相同的快捷键。",
    note_hotkeys_saved: "快捷键已实时生效。",

    sec_service: "NTFS / ReFS MFT 后台服务 (EverySearchIndex)",
    svc_not_installed: "未安装（当前使用目录监听回退模式）",
    btn_svc_reinstall: "重新安装/更新服务 (UAC)",
    btn_svc_install: "安装后台服务 (UAC)",
    btn_svc_uninstall: "卸载后台服务 (UAC)",
    btn_rebuild_index: "强制重建索引",
    note_svc_install_ok: "已启动管理员权限服务安装程序。",
    note_svc_uninstall_ok: "已启动管理员权限服务卸载程序。",
    note_uac_failed: "UAC 提权已取消或失败。",
    note_rebuild_triggered: "已触发全量索引重建。",

    sec_updates: "版本与更新",
    toggle_auto_updates: "自动检查更新",
    btn_check_updates: "检查更新",
    btn_github_releases: "GitHub 发布页",
    btn_launch_installer: "启动安装程序",
    upd_checking: "正在检查 GitHub Releases…",
    upd_latest: "当前已是最新版本。",

    fm_title: "过滤器与书签",
    fm_sec_filters: "过滤器与宏",
    fm_sec_bookmarks: "书签",
    fm_use: "使用",
    fm_open: "打开",
    fm_delete: "删除",
    fm_add_filter: "+ 添加过滤器",
    fm_save_bookmark: "+ 保存当前搜索",
    fm_close: "关闭",
    ph_filter_name: "过滤器名称（如：Rust 源码）",
    ph_filter_macro: "宏名称（如 rs）",
    ph_filter_query: "过滤条件（如 ext:rs;toml）",
    ph_bookmark_name: "为当前搜索输入书签名称",

    tray_open_main: "打开 EverySearch",
    tray_open_launcher: "快速搜索浮窗",
    tray_rebuild_index: "重建索引",
    tray_settings: "设置...",
    tray_quit: "退出",
};

/// Returns localized display label for built-in filter definitions without mutating saved macro IDs.
pub(crate) fn builtin_filter_label(id: &str, fallback: &str) -> String {
    if active() != ResolvedLang::ZhCn {
        return fallback.to_owned();
    }
    match id {
        "all" => "全部".to_owned(),
        "audio" => "音频".to_owned(),
        "compressed" => "压缩包".to_owned(),
        "document" => "文档".to_owned(),
        "executable" => "可执行文件".to_owned(),
        "folder" => "文件夹".to_owned(),
        "picture" => "图片".to_owned(),
        "video" => "视频".to_owned(),
        "code" => "源代码".to_owned(),
        _ => fallback.to_owned(),
    }
}

/// Returns localized display label for default starter bookmarks when user has not renamed them.
pub(crate) fn starter_bookmark_label(id: &str, fallback: &str) -> String {
    if active() != ResolvedLang::ZhCn {
        return fallback.to_owned();
    }
    match (id, fallback) {
        ("recent-today", "Modified Today") => "今日修改".to_owned(),
        ("large-files", "Large Files (>100 MB)") => "大文件 (>100 MB)".to_owned(),
        _ => fallback.to_owned(),
    }
}

pub(crate) fn fmt_scanning(n: usize) -> String {
    match active() {
        ResolvedLang::En => format!("Scanning ({n} items)…"),
        ResolvedLang::ZhCn => format!("正在扫描（{n} 项）…"),
    }
}

pub(crate) fn fmt_indexed(count: usize) -> String {
    match active() {
        ResolvedLang::En => format!("{count} indexed"),
        ResolvedLang::ZhCn => format!("已索引 {count} 项"),
    }
}

pub(crate) fn fmt_selected_summary(count: usize, total_size: Option<&str>) -> String {
    match active() {
        ResolvedLang::En => match total_size {
            Some(sz) => format!("{count} selected ({sz})"),
            None => format!("{count} selected"),
        },
        ResolvedLang::ZhCn => match total_size {
            Some(sz) => format!("已选择 {count} 个对象（{sz}）"),
            None => format!("已选择 {count} 个对象"),
        },
    }
}

pub(crate) fn fmt_objects_summary(total: usize, indexed: &str) -> String {
    match active() {
        ResolvedLang::En => format!("{total} objects ({indexed})"),
        ResolvedLang::ZhCn => format!("{total} 个对象（{indexed}）"),
    }
}

pub(crate) fn fmt_network_status(online: usize, offline: usize) -> String {
    match active() {
        ResolvedLang::En => {
            if offline == 0 {
                format!("Net: {online} online")
            } else {
                format!("Net: {online} online, {offline} offline")
            }
        }
        ResolvedLang::ZhCn => {
            if offline == 0 {
                format!("网络盘：{online} 在线")
            } else {
                format!("网络盘：{online} 在线，{offline} 离线")
            }
        }
    }
}

pub(crate) fn fmt_svc_installed(version: Option<&str>) -> String {
    match active() {
        ResolvedLang::En => format!(
            "Installed{}",
            version.map_or_else(String::new, |v| format!(" (v{v})"))
        ),
        ResolvedLang::ZhCn => format!(
            "已安装{}",
            version.map_or_else(String::new, |v| format!(" (v{v})"))
        ),
    }
}

pub(crate) fn fmt_version_line(desc: &str) -> String {
    match active() {
        ResolvedLang::En => format!("Version: {desc}"),
        ResolvedLang::ZhCn => format!("当前版本：{desc}"),
    }
}

pub(crate) fn fmt_update_available(version: &str) -> String {
    match active() {
        ResolvedLang::En => format!("New version available: v{version}"),
        ResolvedLang::ZhCn => format!("发现新版本：v{version}"),
    }
}

pub(crate) fn fmt_download_install(version: &str) -> String {
    match active() {
        ResolvedLang::En => format!("Download & Install v{version}"),
        ResolvedLang::ZhCn => format!("下载并安装 v{version}"),
    }
}

pub(crate) fn fmt_downloading(version: &str, pct: &str) -> String {
    match active() {
        ResolvedLang::En => format!("Downloading v{version}{pct}…"),
        ResolvedLang::ZhCn => format!("正在下载 v{version}{pct}…"),
    }
}

pub(crate) fn fmt_verifying(version: &str) -> String {
    match active() {
        ResolvedLang::En => format!("Verifying SHA-256 for v{version}…"),
        ResolvedLang::ZhCn => format!("正在校验 v{version} 的 SHA-256…"),
    }
}

pub(crate) fn fmt_installer_ready(path: &str) -> String {
    match active() {
        ResolvedLang::En => format!("Installer ready: {path}"),
        ResolvedLang::ZhCn => format!("安装包已就绪：{path}"),
    }
}

pub(crate) fn fmt_loading_preview(name: &str) -> String {
    match active() {
        ResolvedLang::En => format!("Loading {name}..."),
        ResolvedLang::ZhCn => format!("正在加载 {name}..."),
    }
}

pub(crate) fn fmt_binary_preview(bytes: usize) -> String {
    match active() {
        ResolvedLang::En => format!("Binary file ({bytes} bytes read)."),
        ResolvedLang::ZhCn => format!("二进制文件（已读取 {bytes} 字节）。"),
    }
}

pub(crate) fn fmt_pdf_page(page_zero: u32, pages: u32) -> String {
    let page = page_zero + 1;
    match active() {
        ResolvedLang::En => format!("Page {page} / {pages}"),
        ResolvedLang::ZhCn => format!("第 {page} / {pages} 页"),
    }
}

pub(crate) fn fmt_archive_count(shown: usize, total: usize) -> String {
    match active() {
        ResolvedLang::En => {
            if shown >= total {
                format!("{total} items in archive")
            } else {
                format!("Showing {shown} of {total} items")
            }
        }
        ResolvedLang::ZhCn => {
            if shown >= total {
                format!("压缩包内共 {total} 项")
            } else {
                format!("显示前 {shown} 项（共 {total} 项）")
            }
        }
    }
}

pub(crate) fn fmt_list_count(count: usize) -> String {
    match active() {
        ResolvedLang::En => {
            if count == 1 {
                "1 item".to_owned()
            } else {
                format!("{count} items")
            }
        }
        ResolvedLang::ZhCn => format!("{count} 项"),
    }
}

pub(crate) fn fmt_hk_active(label: &str) -> String {
    match active() {
        ResolvedLang::En => format!("Active ({label})"),
        ResolvedLang::ZhCn => format!("已生效 ({label})"),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Language, ResolvedLang, apply_language, builtin_filter_label, fmt_selected_summary,
        resolve,
    };

    #[test]
    fn explicit_language_resolution_and_labels_work() {
        assert_eq!(resolve(Language::En), ResolvedLang::En);
        assert_eq!(resolve(Language::ZhCn), ResolvedLang::ZhCn);

        apply_language(Language::ZhCn);
        assert_eq!(builtin_filter_label("all", "Everything"), "全部");
        assert_eq!(builtin_filter_label("picture", "Picture"), "图片");
        assert_eq!(builtin_filter_label("custom-1", "My Filter"), "My Filter");
        assert_eq!(
            fmt_selected_summary(3, Some("1.5 MB")),
            "已选择 3 个对象（1.5 MB）"
        );
        assert_eq!(fmt_selected_summary(5000, None), "已选择 5000 个对象");

        apply_language(Language::En);
        assert_eq!(builtin_filter_label("all", "Everything"), "Everything");
        assert_eq!(fmt_selected_summary(3, Some("1.5 MB")), "3 selected (1.5 MB)");
        assert_eq!(fmt_selected_summary(5000, None), "5000 selected");
    }
}
