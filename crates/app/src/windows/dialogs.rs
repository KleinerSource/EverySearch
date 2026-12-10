//! Modal dialogs: Categorized Tabbed Settings (General, Drives & Network, Exclusions, Hotkeys,
//! Index Service, Updates) and Filter & Bookmark Manager.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use everysearch_engine::{BookmarkDef, FilterDef, SortSpec};
use everysearch_indexd::client::{installed, installed_version};
use everysearch_platform::hotkey::{Chord, HotkeyStatus, HotkeyTarget};
use everysearch_platform::windows::autostart;
use everysearch_platform::windows::drives::{
    VolumeInfo, VolumeKind, is_network_path, normalize_volume_root,
};
use everysearch_platform::windows::shell::{launch_elevated_indexd, open_item, pick_folder};
use everysearch_ui::components::{action_button, modal_shell, pill_toggle, status_pill};
use everysearch_ui::text_input::TextInput;
use everysearch_ui::theme::{self, ThemeMode};
use gpui::{
    AnyElement, ClickEvent, CursorStyle, Entity, FontWeight, Hsla, MouseButton, Styled as _,
    Window, div, prelude::*, px,
};

use crate::build_info;
use crate::i18n::{self, Language};
use crate::settings::Settings;
use crate::state::{AppState, NetworkVolumeState, UiEvent};
use crate::update::UpdateStatus;
use crate::windows::main_window::MainWindow;

const PRESET_EXCLUDE_NAMES: &[&str] = &[
    "node_modules",
    ".git",
    "target",
    "__pycache__",
    ".venv",
    "dist",
    "build",
    ".cache",
    "Temp",
    "logs",
];

/// Active modal dialog kind shown inside the Main Window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ActiveDialog {
    None,
    Settings,
    FilterManager,
}

/// Active left-rail category tab inside [`ActiveDialog::Settings`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum SettingsTab {
    #[default]
    General,
    Indexes,
    Exclude,
    Hotkeys,
    Service,
    Updates,
}

/// UI state backing [`ActiveDialog::Settings`] and [`ActiveDialog::FilterManager`].
pub(crate) struct DialogInputs {
    pub(crate) folder_input: Entity<TextInput>,
    pub(crate) exclude_name_input: Entity<TextInput>,
    pub(crate) exclude_path_input: Entity<TextInput>,
    pub(crate) main_hotkey_input: Entity<TextInput>,
    pub(crate) launcher_hotkey_input: Entity<TextInput>,
    pub(crate) filter_name_input: Entity<TextInput>,
    pub(crate) filter_macro_input: Entity<TextInput>,
    pub(crate) filter_query_input: Entity<TextInput>,
    pub(crate) bookmark_name_input: Entity<TextInput>,
    pub(crate) selected_exclude_name: Option<usize>,
    pub(crate) selected_exclude_path: Option<usize>,
    pub(crate) recording_hotkey: Option<HotkeyTarget>,
    pub(crate) status_note: Option<String>,
}

impl DialogInputs {
    pub(crate) fn new(cx: &mut gpui::Context<MainWindow>, settings: &Settings) -> Self {
        let s = i18n::strings();
        let folder_input = cx.new(|cx| TextInput::new(s.ph_drive_input, cx));
        let exclude_name_input = cx.new(|cx| TextInput::new(s.ph_exclude_name, cx));
        let exclude_path_input = cx.new(|cx| TextInput::new(s.ph_exclude_path, cx));
        let main_hotkey_input = cx.new(|cx| {
            let mut inp = TextInput::new("Ctrl+Alt+F", cx);
            let display = Chord::parse(&settings.main_hotkey)
                .map_or_else(|| settings.main_hotkey.clone(), |c| c.display_label());
            inp.set_text(display, cx);
            inp
        });
        let launcher_hotkey_input = cx.new(|cx| {
            let mut inp = TextInput::new("Alt+Space", cx);
            let display = Chord::parse(&settings.launcher_hotkey)
                .map_or_else(|| settings.launcher_hotkey.clone(), |c| c.display_label());
            inp.set_text(display, cx);
            inp
        });
        let filter_name_input = cx.new(|cx| TextInput::new(s.ph_filter_name, cx));
        let filter_macro_input = cx.new(|cx| TextInput::new(s.ph_filter_macro, cx));
        let filter_query_input = cx.new(|cx| TextInput::new(s.ph_filter_query, cx));
        let bookmark_name_input = cx.new(|cx| TextInput::new(s.ph_bookmark_name, cx));
        Self {
            folder_input,
            exclude_name_input,
            exclude_path_input,
            main_hotkey_input,
            launcher_hotkey_input,
            filter_name_input,
            filter_macro_input,
            filter_query_input,
            bookmark_name_input,
            selected_exclude_name: None,
            selected_exclude_path: None,
            recording_hotkey: None,
            status_note: None,
        }
    }

    pub(crate) fn refresh_placeholders(&self, cx: &mut gpui::Context<MainWindow>) {
        let s = i18n::strings();
        self.folder_input
            .update(cx, |i, cx| i.set_placeholder(s.ph_drive_input, cx));
        self.exclude_name_input
            .update(cx, |i, cx| i.set_placeholder(s.ph_exclude_name, cx));
        self.exclude_path_input
            .update(cx, |i, cx| i.set_placeholder(s.ph_exclude_path, cx));
        self.filter_name_input
            .update(cx, |i, cx| i.set_placeholder(s.ph_filter_name, cx));
        self.filter_macro_input
            .update(cx, |i, cx| i.set_placeholder(s.ph_filter_macro, cx));
        self.filter_query_input
            .update(cx, |i, cx| i.set_placeholder(s.ph_filter_query, cx));
        self.bookmark_name_input
            .update(cx, |i, cx| i.set_placeholder(s.ph_bookmark_name, cx));
    }
}

fn path_key_eq(a: &Path, b: &Path) -> bool {
    normalize_volume_root(a)
        .to_string_lossy()
        .eq_ignore_ascii_case(&normalize_volume_root(b).to_string_lossy())
}

fn push_unique_exclude_names(target: &mut Vec<String>, raw: &str) {
    for part in raw.split([';', ',', '\n']) {
        let trimmed = part.trim();
        if trimmed.is_empty() {
            continue;
        }
        if !target.iter().any(|existing| existing.eq_ignore_ascii_case(trimmed)) {
            target.push(trimmed.to_owned());
        }
    }
}

fn push_unique_exclude_path(target: &mut Vec<PathBuf>, pb: PathBuf) {
    if !pb.as_os_str().is_empty() && !target.iter().any(|existing| path_key_eq(existing, &pb)) {
        target.push(pb);
    }
}

fn adjust_selection_after_remove(
    selected: &mut Option<usize>,
    removed_ix: usize,
    new_len: usize,
) {
    if new_len == 0 {
        *selected = None;
    } else if let Some(sel) = *selected {
        if sel == removed_ix {
            *selected = Some(removed_ix.min(new_len - 1));
        } else if sel > removed_ix {
            *selected = Some(sel - 1);
        }
    }
}

fn add_configured_root(settings: &mut Settings, pb: PathBuf) {
    if pb.as_os_str().is_empty() {
        return;
    }
    if is_network_path(&pb) {
        settings
            .disabled_network_volumes
            .retain(|v| !path_key_eq(v, &pb));
        if !settings.network_volumes.iter().any(|v| path_key_eq(v, &pb)) {
            settings.network_volumes.push(pb);
        }
    } else if !settings.volumes.iter().any(|v| path_key_eq(v, &pb)) {
        settings.volumes.push(pb);
    }
}

/// Renders the categorized Tabbed Settings modal overlay.
pub(crate) fn render_settings_modal(
    state: &Arc<AppState>,
    inputs: &DialogInputs,
    active_tab: SettingsTab,
    cx: &mut gpui::Context<MainWindow>,
) -> AnyElement {
    let s = i18n::strings();
    let settings = state.settings.read().clone();
    let excl_count = settings.excluded_names.len() + settings.exclusions.len();
    let has_update = matches!(state.update_status(), UpdateStatus::Available(_));
    let svc_ok = installed();

    let nav = div()
        .w(px(166.0))
        .h(px(450.0))
        .flex_shrink_0()
        .pr(px(10.0))
        .border_r_1()
        .border_color(theme::border())
        .flex()
        .flex_col()
        .gap(px(4.0))
        .child(nav_tab_btn("tab-general", s.tab_general, SettingsTab::General, active_tab, None, cx))
        .child(nav_tab_btn("tab-indexes", s.tab_indexes, SettingsTab::Indexes, active_tab, None, cx))
        .child(nav_tab_btn(
            "tab-exclude",
            s.tab_exclude,
            SettingsTab::Exclude,
            active_tab,
            (excl_count > 0).then(|| excl_count.to_string()),
            cx,
        ))
        .child(nav_tab_btn("tab-hotkeys", s.tab_hotkeys, SettingsTab::Hotkeys, active_tab, None, cx))
        .child(nav_tab_btn(
            "tab-service",
            s.tab_service,
            SettingsTab::Service,
            active_tab,
            svc_ok.then(|| "●".to_owned()),
            cx,
        ))
        .child(nav_tab_btn(
            "tab-updates",
            s.tab_updates,
            SettingsTab::Updates,
            active_tab,
            has_update.then(|| "⬆".to_owned()),
            cx,
        ));

    let content = match active_tab {
        SettingsTab::General => render_tab_general(&settings, cx),
        SettingsTab::Indexes => render_tab_indexes(state, inputs, &settings, cx),
        SettingsTab::Exclude => render_tab_exclude(inputs, &settings, cx),
        SettingsTab::Hotkeys => render_tab_hotkeys(state, inputs, cx),
        SettingsTab::Service => render_tab_service(inputs, cx),
        SettingsTab::Updates => render_updates_section(state, &settings, cx).into_any_element(),
    };

    let body = div()
        .flex()
        .gap(px(14.0))
        .text_size(px(12.5))
        .child(nav)
        .child(
            div()
                .id("settings-scroll-body")
                .flex_1()
                .min_w_0()
                .h(px(450.0))
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap(px(12.0))
                .child(content),
        )
        .into_any_element();

    let close_btn = cx.listener(|this, _, _, cx| {
        stop_hotkey_recording(this, true);
        this.active_dialog = ActiveDialog::None;
        cx.notify();
    });
    let entity = cx.entity().downgrade();
    modal_shell(
        "settings-modal",
        s.settings_title,
        780.0,
        move |_, cx| {
            let _ = entity.update(cx, |this, cx| {
                stop_hotkey_recording(this, true);
                this.active_dialog = ActiveDialog::None;
                cx.notify();
            });
        },
        body,
        Some(
            div()
                .flex()
                .gap(px(8.0))
                .child(action_button("settings-done", s.settings_done, true, close_btn))
                .into_any_element(),
        ),
    )
}

fn nav_tab_btn(
    id: &'static str,
    label: &'static str,
    tab: SettingsTab,
    active_tab: SettingsTab,
    badge: Option<String>,
    cx: &mut gpui::Context<MainWindow>,
) -> gpui::Stateful<gpui::Div> {
    let active = tab == active_tab;
    div()
        .id(id)
        .w_full()
        .h(px(32.0))
        .px(px(10.0))
        .flex()
        .items_center()
        .justify_between()
        .rounded(theme::r_sm())
        .border_1()
        .border_color(if active { theme::accent() } else { gpui::transparent_black() })
        .bg(if active { theme::accent_subtle() } else { gpui::transparent_black() })
        .text_size(px(12.5))
        .font_weight(if active { FontWeight::SEMIBOLD } else { FontWeight::NORMAL })
        .text_color(if active { theme::accent() } else { theme::text() })
        .cursor(CursorStyle::PointingHand)
        .hover(|s| if active { s } else { s.bg(theme::surface_alt()) })
        .on_click(cx.listener(move |this, _, _, cx| {
            stop_hotkey_recording(this, true);
            this.settings_tab = tab;
            cx.notify();
        }))
        .child(div().truncate().child(label))
        .when_some(badge, |d, b| {
            d.child(div().text_size(px(10.5)).text_color(theme::accent()).child(b))
        })
}

fn render_tab_general(
    settings: &Settings,
    cx: &mut gpui::Context<MainWindow>,
) -> AnyElement {
    let s = i18n::strings();
    let autostart_on = autostart::is_enabled();
    section_card(s.sec_behavior)
        .child(
            div()
                .flex()
                .flex_wrap()
                .gap(px(8.0))
                .child(pill_toggle("opt-hidden", s.toggle_hidden, settings.show_hidden, cx.listener(|this, _, _, cx| {
                    let mut next = this.state.settings.read().clone();
                    next.show_hidden = !next.show_hidden;
                    this.state.update_settings(next);
                    this.refresh_search(cx);
                })))
                .child(pill_toggle("opt-dirsize", s.toggle_dir_size, settings.show_folder_sizes, cx.listener(|this, _, _, cx| {
                    let mut next = this.state.settings.read().clone();
                    next.show_folder_sizes = !next.show_folder_sizes;
                    this.state.update_settings(next);
                    cx.notify();
                })))
                .child(pill_toggle("opt-tray", s.toggle_tray, settings.minimize_to_tray, cx.listener(|this, _, _, cx| {
                    let mut next = this.state.settings.read().clone();
                    next.minimize_to_tray = !next.minimize_to_tray;
                    this.state.update_settings(next);
                    cx.notify();
                })))
                .child(pill_toggle("opt-autostart", s.toggle_autostart, autostart_on, cx.listener(|_, _, _, cx| {
                    let _ = autostart::set_enabled(!autostart::is_enabled());
                    cx.notify();
                }))),
        )
        .child(
            div()
                .pt(px(6.0))
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(8.0))
                .child(div().text_size(px(12.0)).text_color(theme::text_muted()).child(s.lbl_theme))
                .child(pill_toggle("theme-sys", s.theme_system, settings.theme == ThemeMode::System, cx.listener(|this, _, _, cx| {
                    this.set_theme(ThemeMode::System, cx);
                })))
                .child(pill_toggle("theme-light", s.theme_light, settings.theme == ThemeMode::Light, cx.listener(|this, _, _, cx| {
                    this.set_theme(ThemeMode::Light, cx);
                })))
                .child(pill_toggle("theme-dark", s.theme_dark, settings.theme == ThemeMode::Dark, cx.listener(|this, _, _, cx| {
                    this.set_theme(ThemeMode::Dark, cx);
                }))),
        )
        .child(
            div()
                .pt(px(4.0))
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(8.0))
                .child(div().text_size(px(12.0)).text_color(theme::text_muted()).child(s.lbl_language))
                .child(pill_toggle("lang-sys", s.lang_system, settings.language == Language::System, cx.listener(|this, _, _, cx| {
                    this.set_language(Language::System, cx);
                })))
                .child(pill_toggle("lang-en", s.lang_en, settings.language == Language::En, cx.listener(|this, _, _, cx| {
                    this.set_language(Language::En, cx);
                })))
                .child(pill_toggle("lang-zh", s.lang_zh_cn, settings.language == Language::ZhCn, cx.listener(|this, _, _, cx| {
                    this.set_language(Language::ZhCn, cx);
                }))),
        )
        .into_any_element()
}

fn render_tab_indexes(
    state: &Arc<AppState>,
    inputs: &DialogInputs,
    settings: &Settings,
    cx: &mut gpui::Context<MainWindow>,
) -> AnyElement {
    let detected = state.detected_volumes();
    let net_states = state.network_volume_states();
    div()
        .flex()
        .flex_col()
        .gap(px(12.0))
        .child(render_local_drives_card(inputs, settings, &detected, cx))
        .child(render_network_drives_card(inputs, settings, &detected, &net_states, cx))
        .into_any_element()
}

fn render_local_drives_card(
    inputs: &DialogInputs,
    settings: &Settings,
    detected: &[VolumeInfo],
    cx: &mut gpui::Context<MainWindow>,
) -> gpui::Div {
    let s = i18n::strings();
    let local_pills = detected
        .iter()
        .filter(|v| v.kind != VolumeKind::Network)
        .enumerate()
        .fold(div().flex().flex_wrap().gap(px(6.0)), |d, (ix, vol)| {
            let root = vol.root.clone();
            let active = settings.volumes.iter().any(|v| path_key_eq(v, &root));
            let label = match &vol.label {
                Some(name) => format!("{} ({name})", root.display()),
                None => root.display().to_string(),
            };
            d.child(pill_toggle(
                format!("det-local-{ix}"),
                label,
                active,
                cx.listener(move |this, _, _, cx| {
                    let mut next = this.state.settings.read().clone();
                    if let Some(pos) = next.volumes.iter().position(|v| path_key_eq(v, &root)) {
                        next.volumes.remove(pos);
                    } else {
                        next.volumes.push(root.clone());
                    }
                    this.state.update_settings(next);
                    cx.notify();
                }),
            ))
        });

    let custom_locals: Vec<PathBuf> = settings
        .volumes
        .iter()
        .filter(|v| !detected.iter().any(|d| d.kind != VolumeKind::Network && path_key_eq(v, &d.root)))
        .cloned()
        .collect();
    let custom_pills = custom_locals.iter().enumerate().fold(
        div().flex().flex_wrap().gap(px(6.0)),
        |d, (ix, vol)| {
            let root = vol.clone();
            let label = vol.to_string_lossy().into_owned();
            d.child(pill_toggle(
                format!("rm-vol-{ix}"),
                format!("{label} ✕"),
                false,
                cx.listener(move |this, _, _, cx| {
                    let mut next = this.state.settings.read().clone();
                    next.volumes.retain(|v| !path_key_eq(v, &root));
                    this.state.update_settings(next);
                    cx.notify();
                }),
            ))
        },
    );

    section_card(s.sec_volumes)
        .child(div().text_size(px(11.5)).text_color(theme::text_muted()).child(s.lbl_local_drives))
        .child(local_pills)
        .when(!custom_locals.is_empty(), |d| {
            d.child(div().pt(px(2.0)).text_size(px(11.5)).text_color(theme::text_muted()).child(s.lbl_indexed_roots))
                .child(custom_pills)
        })
        .child(
            div()
                .pt(px(4.0))
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(flex_input_box(inputs.folder_input.clone()))
                .child(action_button("browse-vol", s.btn_browse_folder, false, cx.listener(|_, _, _, cx| {
                    let title = i18n::strings().sec_volumes;
                    cx.spawn(async move |this, cx| {
                        let picked = cx.background_executor().spawn(async move { pick_folder(title) }).await;
                        if let Some(dir) = picked {
                            let _ = this.update(cx, |win, cx| {
                                let pb = normalize_volume_root(&dir);
                                let mut next = win.state.settings.read().clone();
                                add_configured_root(&mut next, pb);
                                win.state.update_settings(next);
                                cx.notify();
                            });
                        }
                    })
                    .detach();
                })))
                .child(action_button("add-vol", s.btn_add_drive, false, cx.listener(|this, _, _, cx| {
                    let raw = this.dialogs.folder_input.read(cx).committed_text();
                    let trimmed = raw.trim();
                    if !trimmed.is_empty() {
                        let pb = normalize_volume_root(Path::new(trimmed));
                        let mut next = this.state.settings.read().clone();
                        add_configured_root(&mut next, pb);
                        this.state.update_settings(next);
                        this.dialogs.folder_input.update(cx, |i, cx| i.set_text("", cx));
                        cx.notify();
                    }
                }))),
        )
}

fn render_network_drives_card(
    inputs: &DialogInputs,
    settings: &Settings,
    detected: &[VolumeInfo],
    net_states: &[NetworkVolumeState],
    cx: &mut gpui::Context<MainWindow>,
) -> gpui::Div {
    let s = i18n::strings();
    let mut entries: Vec<(PathBuf, Option<String>, bool)> = Vec::new();
    for vol in detected.iter().filter(|v| v.kind == VolumeKind::Network) {
        if !entries.iter().any(|(r, _, _)| path_key_eq(r, &vol.root)) {
            entries.push((vol.root.clone(), vol.unc_target.clone(), false));
        }
    }
    for manual in &settings.network_volumes {
        if !entries.iter().any(|(r, _, _)| path_key_eq(r, manual)) {
            let unc = manual
                .to_string_lossy()
                .starts_with(r"\\")
                .then(|| manual.to_string_lossy().into_owned());
            entries.push((manual.clone(), unc, true));
        }
    }

    let list_el = if entries.is_empty() {
        div()
            .text_size(px(11.5))
            .text_color(theme::text_muted())
            .child(s.lbl_no_net_detected)
            .into_any_element()
    } else {
        entries
            .into_iter()
            .enumerate()
            .fold(div().flex().flex_col().gap(px(4.0)), |col, (ix, item)| {
                col.child(render_network_row(ix, item, settings, net_states, cx))
            })
            .into_any_element()
    };

    section_card(s.lbl_network_drives)
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(pill_toggle(
                    "opt-auto-net",
                    s.toggle_auto_net,
                    settings.auto_index_network,
                    cx.listener(|this, _, _, cx| {
                        let mut next = this.state.settings.read().clone();
                        next.auto_index_network = !next.auto_index_network;
                        this.state.update_settings(next);
                        cx.notify();
                    }),
                ))
                .child(action_button(
                    "btn-rescan-drives",
                    s.btn_detect_drives,
                    false,
                    cx.listener(|this, _, _, cx| {
                        this.state.rescan_drives(true);
                        this.dialogs.status_note =
                            Some(i18n::strings().note_drives_rescanned.to_owned());
                        cx.notify();
                    }),
                )),
        )
        .child(list_el)
        .when_some(inputs.status_note.as_ref(), |d, note| {
            d.child(div().pt(px(2.0)).text_size(px(11.5)).text_color(theme::accent()).child(note.clone()))
        })
}

fn render_network_row(
    ix: usize,
    (root, unc, is_manual): (PathBuf, Option<String>, bool),
    settings: &Settings,
    net_states: &[NetworkVolumeState],
    cx: &mut gpui::Context<MainWindow>,
) -> gpui::Div {
    let s = i18n::strings();
    let disabled = settings
        .disabled_network_volumes
        .iter()
        .any(|p| path_key_eq(p, &root));
    let manual_flag = settings
        .network_volumes
        .iter()
        .any(|p| path_key_eq(p, &root));
    let enabled = !disabled && (settings.auto_index_network || manual_flag);
    let live_state = net_states.iter().find(|n| path_key_eq(&n.root, &root));

    let (badge_txt, badge_color) = match live_state {
        Some(st) if st.scanning.is_some() => (s.net_scanning.to_owned(), theme::warning()),
        Some(st) if st.online => (
            st.count
                .map_or_else(|| s.net_online.to_owned(), |c| format!("{} ({c})", s.net_online)),
            theme::success(),
        ),
        Some(_) => (s.net_offline_cached.to_owned(), theme::warning()),
        None => (
            if enabled { s.net_online.to_owned() } else { s.net_disabled.to_owned() },
            theme::text_muted(),
        ),
    };

    let title = match &unc {
        Some(u) if !path_key_eq(&root, Path::new(u)) => format!("{}  →  {u}", root.display()),
        _ => root.display().to_string(),
    };
    let root_toggle = root.clone();
    let root_remove = root;

    div()
        .px(px(8.0))
        .py(px(4.0))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .rounded(theme::r_sm())
        .bg(theme::bg())
        .border_1()
        .border_color(theme::border())
        .child(div().flex_1().min_w_0().text_size(px(12.0)).truncate().child(title))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(status_pill(badge_txt, badge_color))
                .child(pill_toggle(
                    format!("net-tog-{ix}"),
                    if enabled { s.net_enabled } else { s.net_disabled },
                    enabled,
                    cx.listener(move |this, _, _, cx| {
                        let mut next = this.state.settings.read().clone();
                        let is_dis = next
                            .disabled_network_volumes
                            .iter()
                            .any(|p| path_key_eq(p, &root_toggle));
                        if is_dis
                            || (!next.auto_index_network
                                && !next.network_volumes.iter().any(|p| path_key_eq(p, &root_toggle)))
                        {
                            next.disabled_network_volumes
                                .retain(|p| !path_key_eq(p, &root_toggle));
                            if !next.network_volumes.iter().any(|p| path_key_eq(p, &root_toggle)) {
                                next.network_volumes.push(root_toggle.clone());
                            }
                        } else {
                            next.network_volumes
                                .retain(|p| !path_key_eq(p, &root_toggle));
                            if !next.disabled_network_volumes.iter().any(|p| path_key_eq(p, &root_toggle)) {
                                next.disabled_network_volumes.push(root_toggle.clone());
                            }
                        }
                        this.state.update_settings(next);
                        cx.notify();
                    }),
                ))
                .when(is_manual, |d| {
                    d.child(action_button(
                        format!("net-rm-{ix}"),
                        "✕",
                        false,
                        cx.listener(move |this, _, _, cx| {
                            let mut next = this.state.settings.read().clone();
                            next.network_volumes.retain(|p| !path_key_eq(p, &root_remove));
                            next.disabled_network_volumes.retain(|p| !path_key_eq(p, &root_remove));
                            this.state.update_settings(next);
                            cx.notify();
                        }),
                    ))
                }),
        )
}

fn render_tab_exclude(
    inputs: &DialogInputs,
    settings: &Settings,
    cx: &mut gpui::Context<MainWindow>,
) -> AnyElement {
    let s = i18n::strings();
    let options_card = section_card(s.sec_exclude_options).child(
        div()
            .flex()
            .flex_wrap()
            .gap(px(8.0))
            .child(pill_toggle(
                "opt-enable-excl",
                s.toggle_enable_exclusions,
                settings.enable_exclusions,
                cx.listener(|this, _, _, cx| {
                    let mut next = this.state.settings.read().clone();
                    next.enable_exclusions = !next.enable_exclusions;
                    this.state.update_settings(next);
                    cx.notify();
                }),
            ))
            .child(pill_toggle(
                "opt-skip-build",
                s.toggle_skip_build,
                settings.skip_build_dirs,
                cx.listener(|this, _, _, cx| {
                    let mut next = this.state.settings.read().clone();
                    next.skip_build_dirs = !next.skip_build_dirs;
                    this.state.update_settings(next);
                    cx.notify();
                }),
            )),
    );

    div()
        .flex()
        .flex_col()
        .gap(px(12.0))
        .child(options_card)
        .child(render_exclude_names_card(inputs, settings, cx))
        .child(render_exclude_paths_card(inputs, settings, cx))
        .into_any_element()
}

fn render_exclude_listbox(
    list_id: &'static str,
    row_prefix: &'static str,
    items: &[String],
    selected: Option<usize>,
    empty_label: &'static str,
    on_select: impl Fn(&mut MainWindow, usize, &mut gpui::Context<MainWindow>) + Clone + 'static,
    on_remove: impl Fn(&mut MainWindow, usize, &mut gpui::Context<MainWindow>) + Clone + 'static,
    cx: &mut gpui::Context<MainWindow>,
) -> gpui::Div {
    let mut list_inner = div()
        .id(list_id)
        .size_full()
        .overflow_y_scroll()
        .p(px(4.0))
        .flex()
        .flex_col()
        .gap(px(2.0));

    if items.is_empty() {
        list_inner = list_inner.child(
            div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .px(px(12.0))
                .text_size(px(12.0))
                .text_color(theme::text_placeholder())
                .child(empty_label),
        );
    } else {
        for (ix, entry) in items.iter().enumerate() {
            list_inner = list_inner.child(render_exclude_list_row(
                row_prefix,
                ix,
                entry,
                selected == Some(ix),
                on_select.clone(),
                on_remove.clone(),
                cx,
            ));
        }
    }

    div()
        .flex_1()
        .min_w_0()
        .h(px(136.0))
        .rounded(theme::r_sm())
        .border_1()
        .border_color(theme::border_strong())
        .bg(theme::surface())
        .overflow_hidden()
        .child(list_inner)
}

fn render_exclude_list_row(
    row_prefix: &'static str,
    ix: usize,
    entry: &str,
    is_sel: bool,
    on_select: impl Fn(&mut MainWindow, usize, &mut gpui::Context<MainWindow>) + 'static,
    on_remove: impl Fn(&mut MainWindow, usize, &mut gpui::Context<MainWindow>) + 'static,
    cx: &mut gpui::Context<MainWindow>,
) -> gpui::Stateful<gpui::Div> {
    let glyph = if entry.contains('*') || entry.contains('?') {
        "✳"
    } else {
        "📁"
    };
    div()
        .id(format!("{row_prefix}-{ix}"))
        .w_full()
        .h(px(26.0))
        .px(px(8.0))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .rounded(px(4.0))
        .border_1()
        .cursor(CursorStyle::PointingHand)
        .when(is_sel, |d| {
            d.bg(theme::row_selected())
                .border_color(theme::accent())
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme::text())
        })
        .when(!is_sel, |d| {
            d.border_color(gpui::transparent_black())
                .bg(if ix % 2 == 1 {
                    theme::row_stripe()
                } else {
                    gpui::transparent_black()
                })
                .text_color(theme::text())
                .hover(|s| s.bg(theme::row_hover()))
        })
        .on_click(cx.listener(move |this, _, _, cx| on_select(this, ix, cx)))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(div().text_size(px(11.5)).child(glyph))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(12.0))
                        .truncate()
                        .child(entry.to_owned()),
                ),
        )
        .child(
            div()
                .id(format!("{row_prefix}-rm-{ix}"))
                .px(px(5.0))
                .py(px(1.0))
                .rounded(px(3.0))
                .text_size(px(11.0))
                .text_color(theme::text_muted())
                .hover(|s| s.bg(theme::row_hover()).text_color(theme::danger()))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    on_remove(this, ix, cx);
                }))
                .child("✕"),
        )
}

fn remove_exclude_name_at(
    win: &mut MainWindow,
    ix: usize,
    cx: &mut gpui::Context<MainWindow>,
) {
    let mut next = win.state.settings.read().clone();
    if ix < next.excluded_names.len() {
        next.excluded_names.remove(ix);
        adjust_selection_after_remove(
            &mut win.dialogs.selected_exclude_name,
            ix,
            next.excluded_names.len(),
        );
        win.state.update_settings(next);
        cx.notify();
    }
}

fn remove_exclude_path_at(
    win: &mut MainWindow,
    ix: usize,
    cx: &mut gpui::Context<MainWindow>,
) {
    let mut next = win.state.settings.read().clone();
    if ix < next.exclusions.len() {
        next.exclusions.remove(ix);
        adjust_selection_after_remove(
            &mut win.dialogs.selected_exclude_path,
            ix,
            next.exclusions.len(),
        );
        win.state.update_settings(next);
        cx.notify();
    }
}

fn render_exclude_name_presets(
    settings: &Settings,
    cx: &mut gpui::Context<MainWindow>,
) -> gpui::Div {
    PRESET_EXCLUDE_NAMES.iter().enumerate().fold(
        div().flex().flex_wrap().gap(px(5.0)),
        |d, (ix, &preset)| {
            let active = settings
                .excluded_names
                .iter()
                .any(|n| n.eq_ignore_ascii_case(preset));
            d.child(pill_toggle(
                format!("preset-ex-{ix}"),
                if active { preset.to_owned() } else { format!("+ {preset}") },
                active,
                cx.listener(move |this, _, _, cx| {
                    let mut next = this.state.settings.read().clone();
                    if let Some(pos) = next
                        .excluded_names
                        .iter()
                        .position(|n| n.eq_ignore_ascii_case(preset))
                    {
                        next.excluded_names.remove(pos);
                        adjust_selection_after_remove(
                            &mut this.dialogs.selected_exclude_name,
                            pos,
                            next.excluded_names.len(),
                        );
                    } else {
                        next.excluded_names.push(preset.to_owned());
                        this.dialogs.selected_exclude_name =
                            Some(next.excluded_names.len() - 1);
                    }
                    this.state.update_settings(next);
                    cx.notify();
                }),
            ))
        },
    )
}

fn render_exclude_names_card(
    inputs: &DialogInputs,
    settings: &Settings,
    cx: &mut gpui::Context<MainWindow>,
) -> gpui::Div {
    let s = i18n::strings();
    let has_items = !settings.excluded_names.is_empty();
    let can_remove = inputs
        .selected_exclude_name
        .is_some_and(|i| i < settings.excluded_names.len());
    let listbox = render_exclude_listbox(
        "excl-names-listbox",
        "ex-name-row",
        &settings.excluded_names,
        inputs.selected_exclude_name,
        s.lbl_no_exclude_names,
        |win, ix, cx| {
            win.dialogs.selected_exclude_name = Some(ix);
            cx.notify();
        },
        remove_exclude_name_at,
        cx,
    );
    let side_actions = div()
        .w(px(84.0))
        .flex_shrink_0()
        .flex()
        .flex_col()
        .gap(px(6.0))
        .child(list_side_button(
            "rm-sel-ex-name",
            s.btn_remove_selected,
            can_remove,
            cx.listener(|this, _, _, cx| {
                if let Some(ix) = this.dialogs.selected_exclude_name {
                    remove_exclude_name_at(this, ix, cx);
                }
            }),
        ))
        .child(list_side_button(
            "clr-ex-names",
            s.btn_clear_all,
            has_items,
            cx.listener(|this, _, _, cx| {
                let mut next = this.state.settings.read().clone();
                next.excluded_names.clear();
                this.dialogs.selected_exclude_name = None;
                this.state.update_settings(next);
                cx.notify();
            }),
        ));

    section_card_with_badge(
        s.sec_exclude_names,
        Some(i18n::fmt_list_count(settings.excluded_names.len())),
    )
    .child(div().text_size(px(11.5)).text_color(theme::text_muted()).child(s.hint_exclude_names))
    .child(div().flex().items_start().gap(px(8.0)).child(listbox).child(side_actions))
    .child(
        div()
            .pt(px(2.0))
            .flex()
            .items_center()
            .gap(px(6.0))
            .child(flex_input_box(inputs.exclude_name_input.clone()))
            .child(action_button("add-ex-name", s.btn_add_exclude_name, true, cx.listener(|this, _, _, cx| {
                let raw = this.dialogs.exclude_name_input.read(cx).committed_text();
                if !raw.trim().is_empty() {
                    let mut next = this.state.settings.read().clone();
                    push_unique_exclude_names(&mut next.excluded_names, &raw);
                    this.dialogs.selected_exclude_name = next.excluded_names.len().checked_sub(1);
                    this.state.update_settings(next);
                    this.dialogs.exclude_name_input.update(cx, |i, cx| i.set_text("", cx));
                    cx.notify();
                }
            }))),
    )
    .child(div().pt(px(2.0)).text_size(px(11.0)).text_color(theme::text_muted()).child(s.lbl_common_presets))
    .child(render_exclude_name_presets(settings, cx))
}

fn render_exclude_paths_card(
    inputs: &DialogInputs,
    settings: &Settings,
    cx: &mut gpui::Context<MainWindow>,
) -> gpui::Div {
    let s = i18n::strings();
    let rows: Vec<String> = settings
        .exclusions
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect();
    let has_items = !rows.is_empty();
    let can_remove = inputs
        .selected_exclude_path
        .is_some_and(|i| i < rows.len());
    let listbox = render_exclude_listbox(
        "excl-paths-listbox",
        "ex-path-row",
        &rows,
        inputs.selected_exclude_path,
        s.lbl_no_exclude_paths,
        |win, ix, cx| {
            win.dialogs.selected_exclude_path = Some(ix);
            cx.notify();
        },
        remove_exclude_path_at,
        cx,
    );
    let side_actions = div()
        .w(px(84.0))
        .flex_shrink_0()
        .flex()
        .flex_col()
        .gap(px(6.0))
        .child(list_side_button(
            "browse-exc-path",
            s.btn_browse_folder,
            true,
            cx.listener(|_, _, _, cx| {
                let title = i18n::strings().sec_exclude_paths;
                cx.spawn(async move |this, cx| {
                    let picked = cx.background_executor().spawn(async move { pick_folder(title) }).await;
                    if let Some(dir) = picked {
                        let _ = this.update(cx, |win, cx| {
                            let mut next = win.state.settings.read().clone();
                            push_unique_exclude_path(&mut next.exclusions, dir);
                            win.dialogs.selected_exclude_path = next.exclusions.len().checked_sub(1);
                            win.state.update_settings(next);
                            cx.notify();
                        });
                    }
                })
                .detach();
            }),
        ))
        .child(list_side_button(
            "rm-sel-ex-path",
            s.btn_remove_selected,
            can_remove,
            cx.listener(|this, _, _, cx| {
                if let Some(ix) = this.dialogs.selected_exclude_path {
                    remove_exclude_path_at(this, ix, cx);
                }
            }),
        ))
        .child(list_side_button(
            "clr-ex-paths",
            s.btn_clear_all,
            has_items,
            cx.listener(|this, _, _, cx| {
                let mut next = this.state.settings.read().clone();
                next.exclusions.clear();
                this.dialogs.selected_exclude_path = None;
                this.state.update_settings(next);
                cx.notify();
            }),
        ));

    section_card_with_badge(
        s.sec_exclude_paths,
        Some(i18n::fmt_list_count(settings.exclusions.len())),
    )
    .child(div().text_size(px(11.5)).text_color(theme::text_muted()).child(s.hint_exclude_paths))
    .child(div().flex().items_start().gap(px(8.0)).child(listbox).child(side_actions))
    .child(
        div()
            .pt(px(2.0))
            .flex()
            .items_center()
            .gap(px(6.0))
            .child(flex_input_box(inputs.exclude_path_input.clone()))
            .child(action_button("add-exc-path", s.btn_add_exclude_path, true, cx.listener(|this, _, _, cx| {
                let raw = this.dialogs.exclude_path_input.read(cx).committed_text();
                let trimmed = raw.trim();
                if !trimmed.is_empty() {
                    let mut next = this.state.settings.read().clone();
                    push_unique_exclude_path(&mut next.exclusions, PathBuf::from(trimmed));
                    this.dialogs.selected_exclude_path = next.exclusions.len().checked_sub(1);
                    this.state.update_settings(next);
                    this.dialogs.exclude_path_input.update(cx, |i, cx| i.set_text("", cx));
                    cx.notify();
                }
            }))),
    )
}

const LAUNCHER_HOTKEY_PRESETS: &[&str] = &[
    "Alt+Space",
    "Ctrl+Space",
    "Alt+Q",
    "Ctrl+Shift+Space",
    "Ctrl+Alt+Space",
];

/// Ends active hotkey keystroke recording and optionally resumes global hotkeys.
pub(crate) fn stop_hotkey_recording(win: &mut MainWindow, resume: bool) {
    if win.dialogs.recording_hotkey.take().is_some() && resume {
        let _ = win.state.ui_tx.send(UiEvent::SetHotkeysSuspended(false));
    }
}

/// Validates and applies a newly captured keystroke chord to the target hotkey slot.
pub(crate) fn apply_recorded_hotkey(
    win: &mut MainWindow,
    target: HotkeyTarget,
    chord: &Chord,
    cx: &mut gpui::Context<MainWindow>,
) {
    let s = i18n::strings();
    if !chord.is_safe_global() {
        win.dialogs.status_note = Some(s.note_hotkey_need_mod.to_owned());
        cx.notify();
        return;
    }
    let canon = chord.canonical();
    let label = chord.display_label();
    let mut next = win.state.settings.read().clone();
    let other = match target {
        HotkeyTarget::MainWindow => &next.launcher_hotkey,
        HotkeyTarget::QuickLauncher => &next.main_hotkey,
    };
    if let Some(other_chord) = Chord::parse(other)
        && other_chord.canonical() == canon
    {
        win.dialogs.status_note = Some(s.note_hotkey_duplicate.to_owned());
        stop_hotkey_recording(win, true);
        cx.notify();
        return;
    }
    match target {
        HotkeyTarget::MainWindow => {
            next.main_hotkey = canon;
            win.dialogs
                .main_hotkey_input
                .update(cx, |i, cx| i.set_text(label, cx));
        }
        HotkeyTarget::QuickLauncher => {
            next.launcher_hotkey = canon;
            win.dialogs
                .launcher_hotkey_input
                .update(cx, |i, cx| i.set_text(label, cx));
        }
    }
    win.dialogs.recording_hotkey = None;
    win.state.update_settings(next);
    let _ = win.state.ui_tx.send(UiEvent::SetHotkeysSuspended(false));
    win.dialogs.status_note = Some(s.note_hotkeys_saved.to_owned());
    cx.notify();
}

fn hotkey_status_badge(st: &HotkeyStatus) -> (String, Hsla) {
    let s = i18n::strings();
    match st {
        HotkeyStatus::Disabled => (s.hk_status_disabled.to_owned(), theme::text_muted()),
        HotkeyStatus::Registered(label) => (i18n::fmt_hk_active(label), theme::success()),
        HotkeyStatus::Invalid => (s.hk_status_invalid.to_owned(), theme::danger()),
        HotkeyStatus::Conflict => (s.hk_status_conflict.to_owned(), theme::warning()),
        HotkeyStatus::Failed(err) => (err.clone(), theme::danger()),
    }
}

fn parse_validated_hotkey(raw: &str) -> Result<String, &'static str> {
    let s = i18n::strings();
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    let Some(chord) = Chord::parse(trimmed) else {
        return Err(s.note_invalid_hotkey);
    };
    if !chord.is_safe_global() {
        return Err(s.note_hotkey_need_mod);
    }
    Ok(chord.canonical())
}

fn apply_hotkeys_from_inputs(win: &mut MainWindow, cx: &mut gpui::Context<MainWindow>) {
    let s = i18n::strings();
    stop_hotkey_recording(win, false);
    let main_raw = win.dialogs.main_hotkey_input.read(cx).committed_text();
    let launch_raw = win.dialogs.launcher_hotkey_input.read(cx).committed_text();
    let main_canon = match parse_validated_hotkey(&main_raw) {
        Ok(c) => c,
        Err(msg) => {
            win.dialogs.status_note = Some(msg.to_owned());
            cx.notify();
            return;
        }
    };
    let launch_canon = match parse_validated_hotkey(&launch_raw) {
        Ok(c) => c,
        Err(msg) => {
            win.dialogs.status_note = Some(msg.to_owned());
            cx.notify();
            return;
        }
    };
    if !main_canon.is_empty() && main_canon == launch_canon {
        win.dialogs.status_note = Some(s.note_hotkey_duplicate.to_owned());
        cx.notify();
        return;
    }
    let main_disp = Chord::parse(&main_canon).map_or_else(String::new, |c| c.display_label());
    let launch_disp = Chord::parse(&launch_canon).map_or_else(String::new, |c| c.display_label());
    win.dialogs
        .main_hotkey_input
        .update(cx, |i, cx| i.set_text(main_disp, cx));
    win.dialogs
        .launcher_hotkey_input
        .update(cx, |i, cx| i.set_text(launch_disp, cx));

    let mut next = win.state.settings.read().clone();
    next.main_hotkey = main_canon;
    next.launcher_hotkey = launch_canon;
    win.state.update_settings(next);
    win.dialogs.status_note = Some(s.note_hotkeys_saved.to_owned());
    cx.notify();
}

fn render_hotkey_row(
    id_prefix: &'static str,
    target: HotkeyTarget,
    label: &'static str,
    input: Entity<TextInput>,
    status: &HotkeyStatus,
    recording: Option<HotkeyTarget>,
    cx: &mut gpui::Context<MainWindow>,
) -> gpui::Div {
    let s = i18n::strings();
    let is_rec = recording == Some(target);
    let (badge_txt, badge_col) = hotkey_status_badge(status);
    let rec_label = if is_rec { s.btn_recording } else { s.btn_record };

    div()
        .p(px(10.0))
        .rounded(theme::r_sm())
        .border_1()
        .border_color(if is_rec { theme::accent() } else { theme::border() })
        .bg(theme::bg())
        .flex()
        .flex_col()
        .gap(px(6.0))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(div().text_size(px(12.0)).font_weight(FontWeight::MEDIUM).child(label))
                .child(status_pill(badge_txt, badge_col)),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(flex_input_box(input))
                .child(action_button(
                    format!("{id_prefix}-rec"),
                    rec_label,
                    is_rec,
                    cx.listener(move |this, _, win, cx| {
                        if this.dialogs.recording_hotkey == Some(target) {
                            stop_hotkey_recording(this, true);
                        } else {
                            this.dialogs.recording_hotkey = Some(target);
                            let _ = this.state.ui_tx.send(UiEvent::SetHotkeysSuspended(true));
                            this.focus_handle.focus(win, cx);
                        }
                        cx.notify();
                    }),
                ))
                .child(action_button(
                    format!("{id_prefix}-clr"),
                    s.btn_clear_hotkey,
                    false,
                    cx.listener(move |this, _, _, cx| {
                        stop_hotkey_recording(this, false);
                        let mut next = this.state.settings.read().clone();
                        match target {
                            HotkeyTarget::MainWindow => {
                                next.main_hotkey.clear();
                                this.dialogs.main_hotkey_input.update(cx, |i, cx| i.set_text("", cx));
                            }
                            HotkeyTarget::QuickLauncher => {
                                next.launcher_hotkey.clear();
                                this.dialogs.launcher_hotkey_input.update(cx, |i, cx| i.set_text("", cx));
                            }
                        }
                        this.state.update_settings(next);
                        this.dialogs.status_note = Some(i18n::strings().note_hotkeys_saved.to_owned());
                        cx.notify();
                    }),
                )),
        )
}

fn render_launcher_presets(cx: &mut gpui::Context<MainWindow>) -> gpui::Div {
    let s = i18n::strings();
    let pills = LAUNCHER_HOTKEY_PRESETS.iter().enumerate().fold(
        div().flex().flex_wrap().gap(px(5.0)),
        |d, (ix, &preset)| {
            d.child(pill_toggle(
                format!("hk-preset-{ix}"),
                preset,
                false,
                cx.listener(move |this, _, _, cx| {
                    if let Some(chord) = Chord::parse(preset) {
                        apply_recorded_hotkey(this, HotkeyTarget::QuickLauncher, &chord, cx);
                    }
                }),
            ))
        },
    );
    div()
        .pt(px(2.0))
        .flex()
        .flex_col()
        .gap(px(5.0))
        .child(div().text_size(px(11.0)).text_color(theme::text_muted()).child(s.lbl_launcher_presets))
        .child(pills)
}

fn render_tab_hotkeys(
    state: &Arc<AppState>,
    inputs: &DialogInputs,
    cx: &mut gpui::Context<MainWindow>,
) -> AnyElement {
    let s = i18n::strings();
    let hk_status = state.hotkey_status();
    let card = section_card(s.sec_hotkeys)
        .child(div().text_size(px(11.5)).text_color(theme::text_muted()).child(s.hint_hotkeys))
        .child(render_hotkey_row(
            "hk-main",
            HotkeyTarget::MainWindow,
            s.lbl_main_window,
            inputs.main_hotkey_input.clone(),
            &hk_status.main,
            inputs.recording_hotkey,
            cx,
        ))
        .child(render_hotkey_row(
            "hk-launcher",
            HotkeyTarget::QuickLauncher,
            s.lbl_quick_launcher,
            inputs.launcher_hotkey_input.clone(),
            &hk_status.launcher,
            inputs.recording_hotkey,
            cx,
        ))
        .child(render_launcher_presets(cx))
        .child(
            div()
                .pt(px(4.0))
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(8.0))
                .child(action_button("apply-hotkeys", s.btn_apply, true, cx.listener(|this, _, _, cx| {
                    apply_hotkeys_from_inputs(this, cx);
                })))
                .child(action_button("reset-hotkeys", s.btn_reset_defaults, false, cx.listener(|this, _, _, cx| {
                    stop_hotkey_recording(this, false);
                    let mut next = this.state.settings.read().clone();
                    "ctrl-alt-f".clone_into(&mut next.main_hotkey);
                    "alt-space".clone_into(&mut next.launcher_hotkey);
                    this.dialogs.main_hotkey_input.update(cx, |i, cx| i.set_text("Ctrl+Alt+F", cx));
                    this.dialogs.launcher_hotkey_input.update(cx, |i, cx| i.set_text("Alt+Space", cx));
                    this.state.update_settings(next);
                    this.dialogs.status_note = Some(i18n::strings().note_hotkeys_saved.to_owned());
                    cx.notify();
                })))
                .child(action_button("test-launcher", s.btn_test_launcher, false, cx.listener(|this, _, _, _| {
                    let _ = this.state.ui_tx.send(UiEvent::ToggleLauncher);
                }))),
        )
        .when_some(inputs.status_note.as_ref(), |d, note| {
            d.child(div().pt(px(2.0)).text_size(px(11.5)).text_color(theme::accent()).child(note.clone()))
        });

    div()
        .flex()
        .flex_col()
        .gap(px(12.0))
        .child(card)
        .child(
            section_card(s.sec_shortcut_ref).child(
                div()
                    .text_size(px(11.5))
                    .text_color(theme::text_muted())
                    .child(s.shortcut_ref_lines),
            ),
        )
        .into_any_element()
}

fn render_tab_service(
    inputs: &DialogInputs,
    cx: &mut gpui::Context<MainWindow>,
) -> AnyElement {
    let s = i18n::strings();
    let svc_installed = installed();
    let svc_ver = installed_version();
    let svc_label = if svc_installed {
        i18n::fmt_svc_installed(svc_ver.as_deref())
    } else {
        s.svc_not_installed.to_owned()
    };
    let svc_color = if svc_installed {
        theme::success()
    } else {
        theme::warning()
    };

    section_card(s.sec_service)
        .child(status_pill(svc_label, svc_color))
        .child(
            div()
                .pt(px(4.0))
                .flex()
                .flex_wrap()
                .gap(px(8.0))
                .child(action_button(
                    "svc-install",
                    if svc_installed { s.btn_svc_reinstall } else { s.btn_svc_install },
                    false,
                    cx.listener(|_, _, _, cx| {
                        cx.spawn(async move |this, cx| {
                            let ok = cx
                                .background_executor()
                                .spawn(async move { launch_elevated_indexd("install") })
                                .await;
                            let _ = this.update(cx, |this, cx| {
                                let s = i18n::strings();
                                this.dialogs.status_note = Some(if ok {
                                    s.note_svc_install_ok.to_owned()
                                } else {
                                    s.note_uac_failed.to_owned()
                                });
                                cx.notify();
                            });
                        })
                        .detach();
                    }),
                ))
                .when(svc_installed, |d| {
                    d.child(action_button("svc-uninstall", s.btn_svc_uninstall, false, cx.listener(|_, _, _, cx| {
                        cx.spawn(async move |this, cx| {
                            let ok = cx
                                .background_executor()
                                .spawn(async move { launch_elevated_indexd("uninstall") })
                                .await;
                            let _ = this.update(cx, |this, cx| {
                                let s = i18n::strings();
                                this.dialogs.status_note = Some(if ok {
                                    s.note_svc_uninstall_ok.to_owned()
                                } else {
                                    s.note_uac_failed.to_owned()
                                });
                                cx.notify();
                            });
                        })
                        .detach();
                    })))
                })
                .child(action_button("svc-rebuild", s.btn_rebuild_index, true, cx.listener(|this, _, _, cx| {
                    this.state.rebuild_all();
                    this.dialogs.status_note =
                        Some(i18n::strings().note_rebuild_triggered.to_owned());
                    cx.notify();
                }))),
        )
        .when_some(inputs.status_note.as_ref(), |d, note| {
            d.child(div().pt(px(2.0)).text_size(px(11.5)).text_color(theme::accent()).child(note.clone()))
        })
        .into_any_element()
}

/// Renders the Filter & Bookmark Manager modal overlay.
#[expect(clippy::too_many_lines, reason = "filter and bookmark manager layout")]
pub(crate) fn render_filter_manager_modal(
    state: &Arc<AppState>,
    inputs: &DialogInputs,
    active_filter_id: &str,
    current_query: &str,
    current_sort: SortSpec,
    cx: &mut gpui::Context<MainWindow>,
) -> AnyElement {
    let s = i18n::strings();
    let filters = state.filters.read().filters.clone();
    let bookmarks = state.bookmarks.read().bookmarks.clone();
    let current_query = current_query.to_owned();
    let active_filter_owned = active_filter_id.to_owned();

    let mut filter_rows = div().flex().flex_col().gap(px(4.0));
    for f in filters {
        let fid = f.id.clone();
        let fid_del = f.id.clone();
        let is_active = f.id == active_filter_id;
        filter_rows = filter_rows.child(
            div()
                .px(px(8.0))
                .py(px(5.0))
                .flex()
                .items_center()
                .justify_between()
                .rounded(theme::r_sm())
                .bg(if is_active {
                    theme::accent_subtle()
                } else {
                    theme::surface_alt()
                })
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_size(px(12.5))
                                .font_weight(FontWeight::MEDIUM)
                                .child(i18n::builtin_filter_label(&f.id, &f.name)),
                        )
                        .when(!f.macro_name.is_empty(), |d| {
                            d.child(
                                div()
                                    .flex_shrink_0()
                                    .text_size(px(11.0))
                                    .text_color(theme::accent())
                                    .child(format!("{}:", f.macro_name)),
                            )
                        })
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(11.0))
                                .text_color(theme::text_muted())
                                .truncate()
                                .child(f.query.clone()),
                        ),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .flex()
                        .gap(px(6.0))
                        .child(action_button(
                            format!("use-flt-{}", f.id),
                            s.fm_use,
                            false,
                            cx.listener(move |this, _, _, cx| {
                                this.active_filter_id.clone_from(&fid);
                                this.active_dialog = ActiveDialog::None;
                                this.refresh_search(cx);
                            }),
                        ))
                        .when(!f.builtin, |d| {
                            d.child(action_button(
                                format!("del-flt-{}", f.id),
                                s.fm_delete,
                                false,
                                cx.listener(move |this, _, _, cx| {
                                    {
                                        let mut store = this.state.filters.write();
                                        store.filters.retain(|x| x.id != fid_del);
                                    }
                                    this.state.save_filters();
                                    if this.active_filter_id == fid_del {
                                        "all".clone_into(&mut this.active_filter_id);
                                    }
                                    this.refresh_search(cx);
                                }),
                            ))
                        }),
                ),
        );
    }

    let mut bm_rows = div().flex().flex_col().gap(px(4.0));
    for b in bookmarks {
        let b_apply = b.clone();
        let bid_del = b.id.clone();
        bm_rows = bm_rows.child(
            div()
                .px(px(8.0))
                .py(px(5.0))
                .flex()
                .items_center()
                .justify_between()
                .rounded(theme::r_sm())
                .bg(theme::surface_alt())
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_size(px(12.5))
                                .font_weight(FontWeight::MEDIUM)
                                .child(i18n::starter_bookmark_label(&b.id, &b.name)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(11.0))
                                .text_color(theme::text_muted())
                                .truncate()
                                .child(b.query.clone()),
                        ),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .flex()
                        .gap(px(6.0))
                        .child(action_button(
                            format!("use-bm-{}", b.id),
                            s.fm_open,
                            false,
                            cx.listener(move |this, _, _, cx| {
                                this.apply_bookmark(&b_apply, cx);
                                this.active_dialog = ActiveDialog::None;
                            }),
                        ))
                        .child(action_button(
                            format!("del-bm-{}", b.id),
                            s.fm_delete,
                            false,
                            cx.listener(move |this, _, _, cx| {
                                {
                                    let mut store = this.state.bookmarks.write();
                                    store.bookmarks.retain(|x| x.id != bid_del);
                                }
                                this.state.save_bookmarks();
                                cx.notify();
                            }),
                        )),
                ),
        );
    }

    let body = div()
        .id("filter-bm-scroll")
        .w_full()
        .max_h(px(460.0))
        .overflow_y_scroll()
        .text_size(px(12.5))
        .flex()
        .flex_col()
        .gap(px(14.0))
        .child(
            section_card(s.fm_sec_filters)
                .child(filter_rows)
                .child(
                    div()
                        .pt(px(6.0))
                        .w_full()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(input_box(inputs.filter_name_input.clone(), 130.0))
                        .child(input_box(inputs.filter_macro_input.clone(), 84.0))
                        .child(flex_input_box(inputs.filter_query_input.clone()))
                        .child(action_button("add-flt", s.fm_add_filter, true, cx.listener(|this, _, _, cx| {
                            let name = this.dialogs.filter_name_input.read(cx).committed_text().trim().to_owned();
                            let mac = this.dialogs.filter_macro_input.read(cx).committed_text().trim().to_owned();
                            let q = this.dialogs.filter_query_input.read(cx).committed_text().trim().to_owned();
                            if name.is_empty() || q.is_empty() {
                                return;
                            }
                            let id = format!("custom-{}", name.to_ascii_lowercase().replace(' ', "-"));
                            {
                                let mut store = this.state.filters.write();
                                store.filters.push(FilterDef {
                                    id,
                                    name,
                                    query: q,
                                    macro_name: mac,
                                    case_sensitive: false,
                                    match_path: false,
                                    whole_word: false,
                                    regex: false,
                                    shortcut: None,
                                    builtin: false,
                                });
                            }
                            this.state.save_filters();
                            this.dialogs.filter_name_input.update(cx, |i, cx| i.set_text("", cx));
                            this.dialogs.filter_macro_input.update(cx, |i, cx| i.set_text("", cx));
                            this.dialogs.filter_query_input.update(cx, |i, cx| i.set_text("", cx));
                            cx.notify();
                        }))),
                ),
        )
        .child(
            section_card(s.fm_sec_bookmarks)
                .child(bm_rows)
                .child(
                    div()
                        .pt(px(6.0))
                        .w_full()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(flex_input_box(inputs.bookmark_name_input.clone()))
                        .child(action_button("add-bm", s.fm_save_bookmark, true, cx.listener(move |this, _, _, cx| {
                            let name = this.dialogs.bookmark_name_input.read(cx).committed_text().trim().to_owned();
                            if name.is_empty() {
                                return;
                            }
                            let id = format!("bm-{}", name.to_ascii_lowercase().replace(' ', "-"));
                            {
                                let mut store = this.state.bookmarks.write();
                                store.bookmarks.push(BookmarkDef {
                                    id,
                                    name,
                                    query: current_query.clone(),
                                    filter_id: active_filter_owned.clone(),
                                    sort: current_sort,
                                    shortcut: None,
                                });
                            }
                            this.state.save_bookmarks();
                            this.dialogs.bookmark_name_input.update(cx, |i, cx| i.set_text("", cx));
                            cx.notify();
                        }))),
                ),
        )
        .into_any_element();

    let entity = cx.entity().downgrade();
    modal_shell(
        "filters-modal",
        s.fm_title,
        700.0,
        move |_, cx| {
            let _ = entity.update(cx, |this, cx| {
                this.active_dialog = ActiveDialog::None;
                cx.notify();
            });
        },
        body,
        Some(
            action_button("flt-close", s.fm_close, false, cx.listener(|this, _, _, cx| {
                this.active_dialog = ActiveDialog::None;
                cx.notify();
            }))
            .into_any_element(),
        ),
    )
}

fn render_updates_section(
    state: &Arc<AppState>,
    settings: &Settings,
    cx: &mut gpui::Context<MainWindow>,
) -> gpui::Div {
    let s = i18n::strings();
    let upd = state.update_status();
    let version_text = i18n::fmt_version_line(&build_info::describe());
    let (status_line, install_label) = match &upd {
        UpdateStatus::Idle => (String::new(), None),
        UpdateStatus::Checking => (s.upd_checking.to_owned(), None),
        UpdateStatus::UpToDate => (s.upd_latest.to_owned(), None),
        UpdateStatus::Available(info) => (
            i18n::fmt_update_available(&info.version),
            Some(i18n::fmt_download_install(&info.version)),
        ),
        UpdateStatus::Downloading {
            version,
            done,
            total,
        } => {
            let pct = total
                .filter(|&t| t > 0)
                .map_or_else(String::new, |t| {
                    format!(" ({:.0}%)", (*done as f64 / t as f64) * 100.0)
                });
            (i18n::fmt_downloading(version, &pct), None)
        }
        UpdateStatus::Verifying(v) => (i18n::fmt_verifying(v), None),
        UpdateStatus::ReadyToInstall(p) => (
            i18n::fmt_installer_ready(p),
            Some(s.btn_launch_installer.to_owned()),
        ),
        UpdateStatus::Error(err) => (err.clone(), None),
    };

    section_card(s.sec_updates)
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(div().text_size(px(12.0)).text_color(theme::text_muted()).child(version_text))
                .child(pill_toggle("opt-auto-upd", s.toggle_auto_updates, settings.auto_check_updates, cx.listener(|this, _, _, cx| {
                    let mut next = this.state.settings.read().clone();
                    next.auto_check_updates = !next.auto_check_updates;
                    this.state.update_settings(next);
                    cx.notify();
                }))),
        )
        .child(
            div()
                .flex()
                .flex_wrap()
                .gap(px(8.0))
                .child(action_button("upd-check", s.btn_check_updates, false, cx.listener(|this, _, _, cx| {
                    this.state.check_for_updates(true);
                    cx.notify();
                })))
                .when_some(install_label, |d, lbl| {
                    d.child(action_button("upd-install", lbl, true, cx.listener(|this, _, _, cx| {
                        this.state.download_and_install_update();
                        cx.notify();
                    })))
                })
                .child(action_button("upd-releases", s.btn_github_releases, false, |_, _, _| {
                    let _ = open_item(Path::new(build_info::RELEASES_URL));
                })),
        )
        .when(!status_line.is_empty(), |d| {
            d.child(
                div()
                    .text_size(px(11.5))
                    .text_color(if matches!(upd, UpdateStatus::Error(_)) {
                        theme::danger()
                    } else {
                        theme::accent()
                    })
                    .child(status_line),
            )
        })
}

fn section_card(title: &'static str) -> gpui::Div {
    section_card_with_badge(title, None)
}

fn section_card_with_badge(title: &'static str, badge: Option<String>) -> gpui::Div {
    div()
        .p(px(12.0))
        .flex()
        .flex_col()
        .gap(px(8.0))
        .rounded(theme::r_md())
        .border_1()
        .border_color(theme::border())
        .bg(theme::surface_alt())
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(
                    div()
                        .text_size(px(13.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme::text())
                        .child(title),
                )
                .when_some(badge, |d, b| {
                    d.child(div().text_size(px(11.5)).text_color(theme::text_muted()).child(b))
                }),
        )
}

fn list_side_button(
    id: &'static str,
    label: &'static str,
    enabled: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> AnyElement {
    let base = div()
        .id(id)
        .w_full()
        .h(px(26.0))
        .px(px(8.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded(theme::r_sm())
        .border_1()
        .text_size(px(12.0))
        .font_weight(FontWeight::MEDIUM)
        .child(label);
    if enabled {
        base.border_color(theme::border_strong())
            .bg(theme::surface())
            .text_color(theme::text())
            .cursor(CursorStyle::PointingHand)
            .hover(|s| s.bg(theme::row_hover()))
            .on_click(on_click)
            .into_any_element()
    } else {
        base.border_color(theme::border())
            .bg(theme::surface_alt())
            .text_color(theme::text_placeholder())
            .into_any_element()
    }
}

fn flex_input_box(entity: Entity<TextInput>) -> gpui::Div {
    div()
        .flex_1()
        .min_w_0()
        .h(px(28.0))
        .px(px(8.0))
        .flex()
        .items_center()
        .rounded(theme::r_sm())
        .border_1()
        .border_color(theme::border_strong())
        .bg(theme::surface())
        .overflow_hidden()
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .text_size(px(12.5))
                .child(entity),
        )
}

fn input_box(entity: Entity<TextInput>, width: f32) -> gpui::Div {
    div()
        .w(px(width))
        .flex_shrink_0()
        .h(px(28.0))
        .px(px(8.0))
        .flex()
        .items_center()
        .rounded(theme::r_sm())
        .border_1()
        .border_color(theme::border_strong())
        .bg(theme::surface())
        .overflow_hidden()
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .text_size(px(12.5))
                .child(entity),
        )
}

#[cfg(test)]
mod tests {
    use super::{adjust_selection_after_remove, push_unique_exclude_names};

    #[test]
    fn adjusts_selection_after_row_removal() {
        let mut sel = Some(1);
        adjust_selection_after_remove(&mut sel, 1, 3);
        assert_eq!(sel, Some(1));

        let mut sel_last = Some(2);
        adjust_selection_after_remove(&mut sel_last, 2, 2);
        assert_eq!(sel_last, Some(1));

        let mut sel_after = Some(3);
        adjust_selection_after_remove(&mut sel_after, 1, 3);
        assert_eq!(sel_after, Some(2));

        let mut sel_empty = Some(0);
        adjust_selection_after_remove(&mut sel_empty, 0, 0);
        assert_eq!(sel_empty, None);
    }

    #[test]
    fn dedups_semicolon_separated_exclude_names_case_insensitively() {
        let mut list = vec!["node_modules".to_owned()];
        push_unique_exclude_names(&mut list, "Temp;NODE_MODULES;*_cache;");
        assert_eq!(list, vec!["node_modules", "Temp", "*_cache"]);
    }
}
