//! Modal dialogs: Settings (volumes, network drives & UNC shares, exclusions, theme, language,
//! global hotkeys, EverySearchIndex UAC service, updates) and Filter & Bookmark Manager.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use everysearch_engine::{BookmarkDef, FilterDef, SortSpec};
use everysearch_indexd::client::{installed, installed_version};
use everysearch_platform::hotkey::Chord;
use everysearch_platform::windows::drives::{VolumeKind, is_network_path, normalize_volume_root};
use everysearch_platform::windows::shell::{launch_elevated_indexd, open_item};
use everysearch_ui::components::{action_button, modal_shell, pill_toggle, status_pill};
use everysearch_ui::text_input::TextInput;
use everysearch_ui::theme::{self, ThemeMode};
use gpui::{AnyElement, Entity, FontWeight, Styled as _, div, prelude::*, px};

use crate::build_info;
use crate::i18n::{self, Language};
use crate::settings::Settings;
use crate::state::AppState;
use crate::update::UpdateStatus;

/// Active modal dialog kind shown inside the Main Window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ActiveDialog {
    None,
    Settings,
    FilterManager,
}

/// UI state backing [`ActiveDialog::Settings`] and [`ActiveDialog::FilterManager`].
pub(crate) struct DialogInputs {
    pub(crate) folder_input: Entity<TextInput>,
    pub(crate) main_hotkey_input: Entity<TextInput>,
    pub(crate) launcher_hotkey_input: Entity<TextInput>,
    pub(crate) filter_name_input: Entity<TextInput>,
    pub(crate) filter_macro_input: Entity<TextInput>,
    pub(crate) filter_query_input: Entity<TextInput>,
    pub(crate) bookmark_name_input: Entity<TextInput>,
    pub(crate) status_note: Option<String>,
}

impl DialogInputs {
    pub(crate) fn new(
        cx: &mut gpui::Context<crate::windows::main_window::MainWindow>,
        settings: &Settings,
    ) -> Self {
        let s = i18n::strings();
        let folder_input = cx.new(|cx| TextInput::new(s.ph_drive_or_exclude, cx));
        let main_hotkey_input = cx.new(|cx| {
            let mut inp = TextInput::new("ctrl-alt-f", cx);
            inp.set_text(settings.main_hotkey.clone(), cx);
            inp
        });
        let launcher_hotkey_input = cx.new(|cx| {
            let mut inp = TextInput::new("alt-space", cx);
            inp.set_text(settings.launcher_hotkey.clone(), cx);
            inp
        });
        let filter_name_input = cx.new(|cx| TextInput::new(s.ph_filter_name, cx));
        let filter_macro_input = cx.new(|cx| TextInput::new(s.ph_filter_macro, cx));
        let filter_query_input = cx.new(|cx| TextInput::new(s.ph_filter_query, cx));
        let bookmark_name_input = cx.new(|cx| TextInput::new(s.ph_bookmark_name, cx));
        Self {
            folder_input,
            main_hotkey_input,
            launcher_hotkey_input,
            filter_name_input,
            filter_macro_input,
            filter_query_input,
            bookmark_name_input,
            status_note: None,
        }
    }

    pub(crate) fn refresh_placeholders(
        &self,
        cx: &mut gpui::Context<crate::windows::main_window::MainWindow>,
    ) {
        let s = i18n::strings();
        self.folder_input
            .update(cx, |i, cx| i.set_placeholder(s.ph_drive_or_exclude, cx));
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

/// Renders the Settings modal overlay.
#[expect(clippy::too_many_lines, reason = "modal form layout")]
pub(crate) fn render_settings_modal(
    state: &Arc<AppState>,
    inputs: &DialogInputs,
    cx: &mut gpui::Context<crate::windows::main_window::MainWindow>,
) -> AnyElement {
    let s = i18n::strings();
    let settings = state.settings.read().clone();
    let detected = state.detected_volumes();
    let net_states = state.network_volume_states();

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

    // Detected local drives (Fixed / Removable / RamDisk) as clickable toggles.
    let local_detected_pills = detected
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

    // Extra manually added local roots not in detected local drives.
    let custom_local_roots: Vec<PathBuf> = settings
        .volumes
        .iter()
        .filter(|v| {
            !detected
                .iter()
                .any(|d| d.kind != VolumeKind::Network && path_key_eq(v, &d.root))
        })
        .cloned()
        .collect();
    let custom_local_list = custom_local_roots.iter().enumerate().fold(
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

    // Build unified network drive view rows (detected mapped drives + manual UNC entries).
    let mut net_entries: Vec<(PathBuf, Option<String>, bool)> = Vec::new();
    for vol in detected.iter().filter(|v| v.kind == VolumeKind::Network) {
        if !net_entries.iter().any(|(r, _, _)| path_key_eq(r, &vol.root)) {
            net_entries.push((vol.root.clone(), vol.unc_target.clone(), false));
        }
    }
    for manual in &settings.network_volumes {
        if !net_entries.iter().any(|(r, _, _)| path_key_eq(r, manual)) {
            let unc = manual
                .to_string_lossy()
                .starts_with(r"\\")
                .then(|| manual.to_string_lossy().into_owned());
            net_entries.push((manual.clone(), unc, true));
        }
    }

    let network_list = if net_entries.is_empty() {
        div()
            .text_size(px(11.5))
            .text_color(theme::text_muted())
            .child(s.lbl_no_net_detected)
            .into_any_element()
    } else {
        net_entries
            .into_iter()
            .enumerate()
            .fold(div().flex().flex_col().gap(px(4.0)), |col, (ix, (root, unc, is_manual))| {
                let disabled = settings
                    .disabled_network_volumes
                    .iter()
                    .any(|p| path_key_eq(p, &root));
                let manually_added = settings
                    .network_volumes
                    .iter()
                    .any(|p| path_key_eq(p, &root));
                let enabled = !disabled && (settings.auto_index_network || manually_added);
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
                        if enabled {
                            s.net_online.to_owned()
                        } else {
                            s.net_disabled.to_owned()
                        },
                        theme::text_muted(),
                    ),
                };

                let title = match &unc {
                    Some(u) if !path_key_eq(&root, Path::new(u)) => {
                        format!("{}  →  {u}", root.display())
                    }
                    _ => root.display().to_string(),
                };

                let root_toggle = root.clone();
                let root_remove = root;
                col.child(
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
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(12.0))
                                .truncate()
                                .child(title),
                        )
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
                                        if is_dis || (!next.auto_index_network && !next.network_volumes.iter().any(|p| path_key_eq(p, &root_toggle))) {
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
                                            next.network_volumes
                                                .retain(|p| !path_key_eq(p, &root_remove));
                                            next.disabled_network_volumes
                                                .retain(|p| !path_key_eq(p, &root_remove));
                                            this.state.update_settings(next);
                                            cx.notify();
                                        }),
                                    ))
                                }),
                        ),
                )
            })
            .into_any_element()
    };

    let exclusions_list = settings.exclusions.iter().enumerate().fold(
        div().flex().flex_wrap().gap(px(6.0)),
        |d, (ix, ex)| {
            let label = ex.to_string_lossy().into_owned();
            d.child(pill_toggle(
                format!("rm-exc-{ix}"),
                format!("{label} ✕"),
                false,
                cx.listener(move |this, _, _, cx| {
                    let mut next = this.state.settings.read().clone();
                    if ix < next.exclusions.len() {
                        next.exclusions.remove(ix);
                        this.state.update_settings(next);
                        cx.notify();
                    }
                }),
            ))
        },
    );

    let body = div()
        .id("settings-scroll-body")
        .max_h(px(460.0))
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .gap(px(14.0))
        .text_size(px(12.5))
        .child(
            section_card(s.sec_volumes)
                .child(div().text_size(px(11.5)).text_color(theme::text_muted()).child(s.lbl_local_drives))
                .child(local_detected_pills)
                .when(!custom_local_roots.is_empty(), |d| {
                    d.child(div().pt(px(2.0)).text_size(px(11.5)).text_color(theme::text_muted()).child(s.lbl_indexed_roots))
                        .child(custom_local_list)
                })
                .child(
                    div()
                        .pt(px(6.0))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .child(div().text_size(px(11.5)).text_color(theme::text_muted()).child(s.lbl_network_drives))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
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
                        ),
                )
                .child(network_list)
                .when(!settings.exclusions.is_empty(), |d| {
                    d.child(div().pt(px(4.0)).text_size(px(11.5)).text_color(theme::text_muted()).child(s.lbl_excluded_folders))
                        .child(exclusions_list)
                })
                .child(
                    div()
                        .pt(px(4.0))
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(
                            div()
                                .flex_1()
                                .h(px(28.0))
                                .px(px(8.0))
                                .flex()
                                .items_center()
                                .rounded(theme::r_sm())
                                .border_1()
                                .border_color(theme::border_strong())
                                .bg(theme::bg())
                                .child(inputs.folder_input.clone()),
                        )
                        .child(action_button("add-vol", s.btn_add_drive, false, cx.listener(|this, _, _, cx| {
                            let raw = this.dialogs.folder_input.read(cx).committed_text();
                            let trimmed = raw.trim();
                            if !trimmed.is_empty() {
                                let pb = normalize_volume_root(Path::new(trimmed));
                                let mut next = this.state.settings.read().clone();
                                if is_network_path(&pb) {
                                    next.disabled_network_volumes
                                        .retain(|v| !path_key_eq(v, &pb));
                                    if !next.network_volumes.iter().any(|v| path_key_eq(v, &pb)) {
                                        next.network_volumes.push(pb);
                                    }
                                } else if !next.volumes.iter().any(|v| path_key_eq(v, &pb)) {
                                    next.volumes.push(pb);
                                }
                                this.state.update_settings(next);
                                this.dialogs.folder_input.update(cx, |i, cx| i.set_text("", cx));
                                cx.notify();
                            }
                        })))
                        .child(action_button("add-exc", s.btn_add_exclude, false, cx.listener(|this, _, _, cx| {
                            let raw = this.dialogs.folder_input.read(cx).committed_text();
                            let trimmed = raw.trim();
                            if !trimmed.is_empty() {
                                let pb = PathBuf::from(trimmed);
                                let mut next = this.state.settings.read().clone();
                                if !next.exclusions.contains(&pb) {
                                    next.exclusions.push(pb);
                                    this.state.update_settings(next);
                                }
                                this.dialogs.folder_input.update(cx, |i, cx| i.set_text("", cx));
                                cx.notify();
                            }
                        }))),
                ),
        )
        .child(
            section_card(s.sec_behavior)
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap(px(8.0))
                        .child(pill_toggle("opt-skip-build", s.toggle_skip_build, settings.skip_build_dirs, cx.listener(|this, _, _, cx| {
                            let mut next = this.state.settings.read().clone();
                            next.skip_build_dirs = !next.skip_build_dirs;
                            this.state.update_settings(next);
                            cx.notify();
                        })))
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
                        }))),
                )
                .child(
                    div()
                        .pt(px(4.0))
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
                        })))
                        .child(div().pl(px(10.0)).text_size(px(12.0)).text_color(theme::text_muted()).child(s.lbl_language))
                        .child(pill_toggle("lang-sys", s.lang_system, settings.language == Language::System, cx.listener(|this, _, _, cx| {
                            this.set_language(Language::System, cx);
                        })))
                        .child(pill_toggle("lang-en", s.lang_en, settings.language == Language::En, cx.listener(|this, _, _, cx| {
                            this.set_language(Language::En, cx);
                        })))
                        .child(pill_toggle("lang-zh", s.lang_zh_cn, settings.language == Language::ZhCn, cx.listener(|this, _, _, cx| {
                            this.set_language(Language::ZhCn, cx);
                        }))),
                ),
        )
        .child(
            section_card(s.sec_hotkeys)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(10.0))
                        .child(div().w(px(120.0)).text_size(px(12.0)).child(s.lbl_main_window))
                        .child(
                            div()
                                .w(px(160.0))
                                .h(px(26.0))
                                .px(px(8.0))
                                .flex()
                                .items_center()
                                .rounded(theme::r_sm())
                                .border_1()
                                .border_color(theme::border_strong())
                                .bg(theme::bg())
                                .child(inputs.main_hotkey_input.clone()),
                        )
                        .child(div().w(px(110.0)).text_size(px(12.0)).child(s.lbl_quick_launcher))
                        .child(
                            div()
                                .w(px(160.0))
                                .h(px(26.0))
                                .px(px(8.0))
                                .flex()
                                .items_center()
                                .rounded(theme::r_sm())
                                .border_1()
                                .border_color(theme::border_strong())
                                .bg(theme::bg())
                                .child(inputs.launcher_hotkey_input.clone()),
                        )
                        .child(action_button("apply-hotkeys", s.btn_apply, false, cx.listener(|this, _, _, cx| {
                            let s = i18n::strings();
                            let main_hk = this.dialogs.main_hotkey_input.read(cx).committed_text().trim().to_owned();
                            let launch_hk = this.dialogs.launcher_hotkey_input.read(cx).committed_text().trim().to_owned();
                            if (!main_hk.is_empty() && Chord::parse(&main_hk).is_none())
                                || (!launch_hk.is_empty() && Chord::parse(&launch_hk).is_none())
                            {
                                this.dialogs.status_note = Some(s.note_invalid_hotkey.to_owned());
                                cx.notify();
                                return;
                            }
                            let mut next = this.state.settings.read().clone();
                            next.main_hotkey = main_hk;
                            next.launcher_hotkey = launch_hk;
                            this.state.update_settings(next);
                            this.dialogs.status_note = Some(s.note_hotkeys_saved.to_owned());
                            cx.notify();
                        }))),
                ),
        )
        .child(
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
                            cx.listener(|this, _, _, cx| {
                                let s = i18n::strings();
                                let ok = launch_elevated_indexd("install");
                                this.dialogs.status_note = Some(if ok {
                                    s.note_svc_install_ok.to_owned()
                                } else {
                                    s.note_uac_failed.to_owned()
                                });
                                cx.notify();
                            }),
                        ))
                        .when(svc_installed, |d| {
                            d.child(action_button("svc-uninstall", s.btn_svc_uninstall, false, cx.listener(|this, _, _, cx| {
                                let s = i18n::strings();
                                let ok = launch_elevated_indexd("uninstall");
                                this.dialogs.status_note = Some(if ok {
                                    s.note_svc_uninstall_ok.to_owned()
                                } else {
                                    s.note_uac_failed.to_owned()
                                });
                                cx.notify();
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
                }),
        )
        .child(render_updates_section(state, &settings, cx))
        .into_any_element();

    let close_btn = cx.listener(|this, _, _, cx| {
        this.active_dialog = ActiveDialog::None;
        cx.notify();
    });
    let entity = cx.entity().downgrade();
    modal_shell(
        "settings-modal",
        s.settings_title,
        740.0,
        move |_, cx| {
            let _ = entity.update(cx, |this, cx| {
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

/// Renders the Filter & Bookmark Manager modal overlay.
#[expect(clippy::too_many_lines, reason = "filter and bookmark manager layout")]
pub(crate) fn render_filter_manager_modal(
    state: &Arc<AppState>,
    inputs: &DialogInputs,
    active_filter_id: &str,
    current_query: &str,
    current_sort: SortSpec,
    cx: &mut gpui::Context<crate::windows::main_window::MainWindow>,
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
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            div()
                                .text_size(px(12.5))
                                .font_weight(FontWeight::MEDIUM)
                                .child(i18n::builtin_filter_label(&f.id, &f.name)),
                        )
                        .when(!f.macro_name.is_empty(), |d| {
                            d.child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(theme::accent())
                                    .child(format!("{}:", f.macro_name)),
                            )
                        })
                        .child(
                            div()
                                .text_size(px(11.0))
                                .text_color(theme::text_muted())
                                .child(f.query.clone()),
                        ),
                )
                .child(
                    div()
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
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            div()
                                .text_size(px(12.5))
                                .font_weight(FontWeight::MEDIUM)
                                .child(i18n::starter_bookmark_label(&b.id, &b.name)),
                        )
                        .child(div().text_size(px(11.0)).text_color(theme::text_muted()).child(b.query.clone())),
                )
                .child(
                    div()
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
        .max_h(px(460.0))
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .gap(px(14.0))
        .child(
            section_card(s.fm_sec_filters)
                .child(filter_rows)
                .child(
                    div()
                        .pt(px(6.0))
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(input_box(inputs.filter_name_input.clone(), 150.0))
                        .child(input_box(inputs.filter_macro_input.clone(), 90.0))
                        .child(input_box(inputs.filter_query_input.clone(), 240.0))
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
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(input_box(inputs.bookmark_name_input.clone(), 260.0))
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
    cx: &mut gpui::Context<crate::windows::main_window::MainWindow>,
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
                .text_size(px(13.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme::text())
                .child(title),
        )
}

fn input_box(entity: Entity<TextInput>, width: f32) -> gpui::Div {
    div()
        .w(px(width))
        .h(px(26.0))
        .px(px(8.0))
        .flex()
        .items_center()
        .rounded(theme::r_sm())
        .border_1()
        .border_color(theme::border_strong())
        .bg(theme::bg())
        .child(entity)
}
