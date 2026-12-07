//! Modal dialogs: Settings (volumes, exclusions, EverySearchIndex UAC service, hotkeys, theme)
//! and Filter & Bookmark Manager.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use everysearch_engine::{BookmarkDef, FilterDef, SortSpec};
use everysearch_indexd::client::{installed, installed_version};
use everysearch_platform::hotkey::Chord;
use everysearch_platform::windows::shell::{launch_elevated_indexd, open_item};
use everysearch_ui::components::{action_button, modal_shell, pill_toggle, status_pill};
use everysearch_ui::text_input::TextInput;
use everysearch_ui::theme::{self, ThemeMode};
use gpui::{AnyElement, Entity, FontWeight, Styled as _, div, prelude::*, px};

use crate::build_info;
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
    pub(crate) fn new(cx: &mut gpui::Context<crate::windows::main_window::MainWindow>, settings: &Settings) -> Self {
        let folder_input = cx.new(|cx| TextInput::new(r"Add drive or exclusion path (e.g. E:\ or D:\node_modules)", cx));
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
        let filter_name_input = cx.new(|cx| TextInput::new("Filter Name (e.g. Rust Sources)", cx));
        let filter_macro_input = cx.new(|cx| TextInput::new("Macro (optional, e.g. rs)", cx));
        let filter_query_input = cx.new(|cx| TextInput::new("Filter query (e.g. ext:rs;toml)", cx));
        let bookmark_name_input = cx.new(|cx| TextInput::new("Bookmark Name for current search", cx));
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
}

/// Renders the Settings modal overlay.
#[expect(clippy::too_many_lines, reason = "modal form layout")]
pub(crate) fn render_settings_modal(
    state: &Arc<AppState>,
    inputs: &DialogInputs,
    cx: &mut gpui::Context<crate::windows::main_window::MainWindow>,
) -> AnyElement {
    let settings = state.settings.read().clone();
    let svc_installed = installed();
    let svc_ver = installed_version();
    let svc_label = if svc_installed {
        format!(
            "Installed{}",
            svc_ver.map_or_else(String::new, |v| format!(" (v{v})"))
        )
    } else {
        "Not installed (using folder watch fallback)".to_owned()
    };
    let svc_color = if svc_installed {
        theme::success()
    } else {
        theme::warning()
    };

    let volumes_list = settings.volumes.iter().enumerate().fold(
        div().flex().flex_wrap().gap(px(6.0)),
        |d, (ix, vol)| {
            let label = vol.to_string_lossy().into_owned();
            d.child(pill_toggle(
                format!("rm-vol-{ix}"),
                format!("{label} ✕"),
                false,
                cx.listener(move |this, _, _, cx| {
                    let mut next = this.state.settings.read().clone();
                    if ix < next.volumes.len() {
                        next.volumes.remove(ix);
                        this.state.update_settings(next);
                        cx.notify();
                    }
                }),
            ))
        },
    );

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
        .max_h(px(450.0))
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .gap(px(14.0))
        .text_size(px(12.5))
        .child(
            section_card("Indexed Volumes & Exclusions")
                .child(div().text_size(px(11.5)).text_color(theme::text_muted()).child("Indexed roots:"))
                .child(volumes_list)
                .when(!settings.exclusions.is_empty(), |d| {
                    d.child(div().pt(px(4.0)).text_size(px(11.5)).text_color(theme::text_muted()).child("Excluded folders:"))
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
                        .child(action_button("add-vol", "+ Drive", false, cx.listener(|this, _, _, cx| {
                            let raw = this.dialogs.folder_input.read(cx).committed_text();
                            let trimmed = raw.trim();
                            if !trimmed.is_empty() {
                                let pb = PathBuf::from(trimmed);
                                let mut next = this.state.settings.read().clone();
                                if !next.volumes.contains(&pb) {
                                    next.volumes.push(pb);
                                    this.state.update_settings(next);
                                }
                                this.dialogs.folder_input.update(cx, |i, cx| i.set_text("", cx));
                                cx.notify();
                            }
                        })))
                        .child(action_button("add-exc", "+ Exclude", false, cx.listener(|this, _, _, cx| {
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
            section_card("Indexing & Behavior")
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap(px(8.0))
                        .child(pill_toggle("opt-skip-build", "Skip Build Dirs (target/node_modules)", settings.skip_build_dirs, cx.listener(|this, _, _, cx| {
                            let mut next = this.state.settings.read().clone();
                            next.skip_build_dirs = !next.skip_build_dirs;
                            this.state.update_settings(next);
                            cx.notify();
                        })))
                        .child(pill_toggle("opt-hidden", "Show Hidden/System Files", settings.show_hidden, cx.listener(|this, _, _, cx| {
                            let mut next = this.state.settings.read().clone();
                            next.show_hidden = !next.show_hidden;
                            this.state.update_settings(next);
                            this.refresh_search(cx);
                        })))
                        .child(pill_toggle("opt-dirsize", "Compute Folder Sizes", settings.show_folder_sizes, cx.listener(|this, _, _, cx| {
                            let mut next = this.state.settings.read().clone();
                            next.show_folder_sizes = !next.show_folder_sizes;
                            this.state.update_settings(next);
                            cx.notify();
                        })))
                        .child(pill_toggle("opt-tray", "Minimize to Tray on Close", settings.minimize_to_tray, cx.listener(|this, _, _, cx| {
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
                        .items_center()
                        .gap(px(8.0))
                        .child(div().text_size(px(12.0)).text_color(theme::text_muted()).child("Theme:"))
                        .child(pill_toggle("theme-sys", "System", settings.theme == ThemeMode::System, cx.listener(|this, _, _, cx| {
                            this.set_theme(ThemeMode::System, cx);
                        })))
                        .child(pill_toggle("theme-light", "Light", settings.theme == ThemeMode::Light, cx.listener(|this, _, _, cx| {
                            this.set_theme(ThemeMode::Light, cx);
                        })))
                        .child(pill_toggle("theme-dark", "Dark", settings.theme == ThemeMode::Dark, cx.listener(|this, _, _, cx| {
                            this.set_theme(ThemeMode::Dark, cx);
                        }))),
                ),
        )
        .child(
            section_card("Global Hotkeys")
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(10.0))
                        .child(div().w(px(120.0)).text_size(px(12.0)).child("Main Window:"))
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
                        .child(div().w(px(110.0)).text_size(px(12.0)).child("Quick Launcher:"))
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
                        .child(action_button("apply-hotkeys", "Apply", false, cx.listener(|this, _, _, cx| {
                            let main_hk = this.dialogs.main_hotkey_input.read(cx).committed_text().trim().to_owned();
                            let launch_hk = this.dialogs.launcher_hotkey_input.read(cx).committed_text().trim().to_owned();
                            if (!main_hk.is_empty() && Chord::parse(&main_hk).is_none())
                                || (!launch_hk.is_empty() && Chord::parse(&launch_hk).is_none())
                            {
                                this.dialogs.status_note = Some("Invalid hotkey syntax (example: ctrl-alt-f, alt-space)".to_owned());
                                cx.notify();
                                return;
                            }
                            let mut next = this.state.settings.read().clone();
                            next.main_hotkey = main_hk;
                            next.launcher_hotkey = launch_hk;
                            this.state.update_settings(next);
                            this.dialogs.status_note = Some("Hotkeys saved (re-applied on next launch or restart).".to_owned());
                            cx.notify();
                        }))),
                ),
        )
        .child(
            section_card("NTFS / ReFS MFT Service (EverySearchIndex)")
                .child(status_pill(svc_label, svc_color))
                .child(
                    div()
                        .pt(px(4.0))
                        .flex()
                        .flex_wrap()
                        .gap(px(8.0))
                        .child(action_button("svc-install", if svc_installed { "Reinstall / Update (UAC)" } else { "Install Service (UAC)" }, false, cx.listener(|this, _, _, cx| {
                            let ok = launch_elevated_indexd("install");
                            this.dialogs.status_note = Some(if ok {
                                "Elevated service installer launched.".to_owned()
                            } else {
                                "UAC elevation cancelled or failed.".to_owned()
                            });
                            cx.notify();
                        })))
                        .when(svc_installed, |d| {
                            d.child(action_button("svc-uninstall", "Uninstall Service (UAC)", false, cx.listener(|this, _, _, cx| {
                                let ok = launch_elevated_indexd("uninstall");
                                this.dialogs.status_note = Some(if ok {
                                    "Elevated service uninstaller launched.".to_owned()
                                } else {
                                    "UAC elevation cancelled or failed.".to_owned()
                                });
                                cx.notify();
                            })))
                        })
                        .child(action_button("svc-rebuild", "Force Rebuild Index", true, cx.listener(|this, _, _, cx| {
                            this.state.index.rebuild();
                            this.state.clear_dir_size_cache();
                            this.dialogs.status_note = Some("Full index rebuild triggered.".to_owned());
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
        "EverySearch Settings",
        720.0,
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
                .child(action_button("settings-done", "Done", true, close_btn))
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
                                .child(f.name.clone()),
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
                            "Use",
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
                                "Delete",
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
                        .child(div().text_size(px(12.5)).font_weight(FontWeight::MEDIUM).child(b.name.clone()))
                        .child(div().text_size(px(11.0)).text_color(theme::text_muted()).child(b.query.clone())),
                )
                .child(
                    div()
                        .flex()
                        .gap(px(6.0))
                        .child(action_button(
                            format!("use-bm-{}", b.id),
                            "Open",
                            false,
                            cx.listener(move |this, _, _, cx| {
                                this.apply_bookmark(&b_apply, cx);
                                this.active_dialog = ActiveDialog::None;
                            }),
                        ))
                        .child(action_button(
                            format!("del-bm-{}", b.id),
                            "Delete",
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
            section_card("Filters & Macros")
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
                        .child(action_button("add-flt", "+ Add Filter", true, cx.listener(|this, _, _, cx| {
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
            section_card("Bookmarks")
                .child(bm_rows)
                .child(
                    div()
                        .pt(px(6.0))
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(input_box(inputs.bookmark_name_input.clone(), 260.0))
                        .child(action_button("add-bm", "+ Save Current Query", true, cx.listener(move |this, _, _, cx| {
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
        "Filters & Bookmarks",
        700.0,
        move |_, cx| {
            let _ = entity.update(cx, |this, cx| {
                this.active_dialog = ActiveDialog::None;
                cx.notify();
            });
        },
        body,
        Some(
            action_button("flt-close", "Close", false, cx.listener(|this, _, _, cx| {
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
    let upd = state.update_status();
    let version_text = format!("Version: {}", build_info::describe());
    let (status_line, install_label) = match &upd {
        UpdateStatus::Idle => (String::new(), None),
        UpdateStatus::Checking => ("Checking GitHub Releases…".to_owned(), None),
        UpdateStatus::UpToDate => ("You are running the latest release.".to_owned(), None),
        UpdateStatus::Available(info) => (
            format!("New version available: v{}", info.version),
            Some(format!("Download & Install v{}", info.version)),
        ),
        UpdateStatus::Downloading { version, done, total } => {
            let pct = total
                .filter(|&t| t > 0)
                .map_or_else(String::new, |t| format!(" ({:.0}%)", (*done as f64 / t as f64) * 100.0));
            (format!("Downloading v{version}{pct}…"), None)
        }
        UpdateStatus::Verifying(v) => (format!("Verifying SHA-256 for v{v}…"), None),
        UpdateStatus::ReadyToInstall(p) => (
            format!("Installer ready: {p}"),
            Some("Launch Installer".to_owned()),
        ),
        UpdateStatus::Error(err) => (err.clone(), None),
    };

    section_card("Version & Updates")
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(div().text_size(px(12.0)).text_color(theme::text_muted()).child(version_text))
                .child(pill_toggle("opt-auto-upd", "Auto-check updates", settings.auto_check_updates, cx.listener(|this, _, _, cx| {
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
                .child(action_button("upd-check", "Check for Updates", false, cx.listener(|this, _, _, cx| {
                    this.state.check_for_updates(true);
                    cx.notify();
                })))
                .when_some(install_label, |d, lbl| {
                    d.child(action_button("upd-install", lbl, true, cx.listener(|this, _, _, cx| {
                        this.state.download_and_install_update();
                        cx.notify();
                    })))
                })
                .child(action_button("upd-releases", "GitHub Releases", false, |_, _, _| {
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
