use crate::app::{Forge, content_padding};
use crate::picker::PickerMode;
use crate::state::SettingsTab;
use crate::theme::*;
use gpui::prelude::*;
use gpui::*;
use std::fs;
use std::path::PathBuf;

#[cfg(target_os = "linux")]
pub(super) fn with_launcher(panel: Div, cx: &Context<Forge>) -> Div {
    panel.when_some(std::env::var_os("APPIMAGE"), |panel, app| {
        panel.child(action(
            cx,
            "add-launcher",
            secondary_button("Add or update applications menu entry"),
            move |ui, _, _| {
                let result = dirs::data_dir()
                    .ok_or_else(|| anyhow::anyhow!("No user data folder"))
                    .and_then(|data| install_launcher(&data, std::path::Path::new(&app)));
                match result {
                    Ok(()) => ui.notice(
                        "Launcher updated. Repeat this step if the AppImage name or location changes.",
                        false,
                    ),
                    Err(e) => ui.notice(format!("Could not add launcher: {e}"), true),
                }
            },
        ))
    })
}

fn field_button(title: &'static str) -> Div {
    secondary_button(title)
        .h(px(30.))
        .px(px(10.))
        .text_size(px(12.))
}

fn field_shell(content: Div, trailing: Vec<AnyElement>) -> Div {
    row()
        .w_full()
        .min_h(px(40.))
        .gap(px(6.))
        .pl(px(10.))
        .pr(px(4.))
        .py(px(4.))
        .rounded(px(8.))
        .bg(rgb(WELL))
        .border_1()
        .border_color(rgba(BORDER))
        .child(div().flex_1().min_w_0().child(content))
        .when(!trailing.is_empty(), |d| {
            d.child(row().flex_none().gap(px(4.)).children(trailing))
        })
}

#[cfg(target_os = "linux")]
fn install_launcher(data: &std::path::Path, app: &std::path::Path) -> anyhow::Result<()> {
    let path = app
        .to_str()
        .ok_or_else(|| anyhow::anyhow!("The AppImage path must be UTF-8."))?;
    anyhow::ensure!(
        app.is_absolute() && app.is_file() && !path.chars().any(char::is_control),
        "Choose a permanent location for the AppImage before adding the launcher."
    );
    // Escape the quoted Exec argument, then the desktop entry string.
    let escaped = path
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('$', "\\$")
        .replace('`', "\\`")
        .replace('%', "%%")
        .replace('\\', "\\\\");
    let entry = include_str!("../../packaging/basalt-forge.desktop")
        .replace("Exec=AppRun", &format!("Exec=\"{escaped}\""));
    // Plasma can cache the list of icon directories at login. Also install
    // into the common fixed-size directory when scalable/apps is new.
    let svg = include_bytes!("../../packaging/basalt-forge.svg");
    let tree = resvg::usvg::Tree::from_data(svg, &Default::default())?;
    let mut icon = resvg::tiny_skia::Pixmap::new(256, 256)
        .ok_or_else(|| anyhow::anyhow!("Could not allocate the launcher icon"))?;
    let transform = resvg::tiny_skia::Transform::from_scale(
        256. / tree.size().width(),
        256. / tree.size().height(),
    );
    resvg::render(&tree, transform, &mut icon.as_mut());
    crate::settings::write_atomic(
        &data.join("icons/hicolor/256x256/apps/basalt-forge.png"),
        &icon.encode_png()?,
    )?;
    crate::settings::write_atomic(
        &data.join("icons/hicolor/scalable/apps/basalt-forge.svg"),
        svg,
    )?;
    crate::settings::write_atomic(
        &data.join("applications/dev.giveen.basalt-forge.desktop"),
        entry.as_bytes(),
    )
}

#[cfg(all(test, target_os = "linux"))]
#[::core::prelude::v1::test]
fn launcher_uses_stable_app_id_and_quoted_appimage_path() {
    let data = std::env::temp_dir().join(format!("forge-menu-{}", std::process::id()));
    fs::create_dir(&data).unwrap();
    let app = data.join("Forge 100%.AppImage");
    fs::write(&app, []).unwrap();
    install_launcher(&data, &app).unwrap();
    let desktop =
        fs::read_to_string(data.join("applications/dev.giveen.basalt-forge.desktop")).unwrap();
    assert!(desktop.contains(&format!("Exec=\"{}/Forge 100%%.AppImage\"", data.display())));
    assert!(desktop.contains("StartupWMClass=dev.giveen.basalt-forge"));
    let icon = resvg::tiny_skia::Pixmap::load_png(
        data.join("icons/hicolor/256x256/apps/basalt-forge.png"),
    )
    .unwrap();
    assert_eq!((icon.width(), icon.height()), (256, 256));
    assert!(icon.pixels().iter().any(|p| p.alpha() > 0));
    assert!(
        data.join("icons/hicolor/scalable/apps/basalt-forge.svg")
            .is_file()
    );
    fs::remove_dir_all(data).unwrap();
}

impl Forge {
    pub fn settings_page(&self, width: Pixels, cx: &Context<Self>) -> Div {
        let dirty = self.settings_dirty();
        let save_button: AnyElement = if dirty {
            action(
                cx,
                "settings-save",
                primary_button("Save settings"),
                |ui, _window, cx| ui.save_settings(cx),
            )
            .into_any_element()
        } else {
            disabled_button("Save settings").into_any_element()
        };
        let header = self.page_header(
            "Settings",
            if dirty {
                "Unsaved changes. Save applies to all tabs."
            } else {
                "Choose what appears in Optimize and manage your Basalt setup."
            }
            .into(),
            Some(
                row()
                    .gap(px(8.))
                    .when(dirty, |d| {
                        d.child(action(
                            cx,
                            "settings-revert",
                            secondary_button("Revert"),
                            |ui, _, cx| ui.revert_settings(cx),
                        ))
                    })
                    .child(save_button)
                    .into_any_element(),
            ),
        );
        let active = self.s.settings_tab;
        let tabs = [
            (SettingsTab::Optimize, "Optimize"),
            (SettingsTab::Installation, "Installation"),
            (SettingsTab::Folders, "Folders"),
            (SettingsTab::About, "About"),
        ];
        let navigation = row()
            .w_full()
            .flex_wrap()
            .gap(px(8.))
            .children(tabs.into_iter().map(|(tab, name)| {
                super::optimize::choice_chip(cx, name, name.into(), tab == active, move |ui, _| {
                    ui.s.settings_tab = tab
                })
            }));
        let (id, content) = match active {
            SettingsTab::Optimize => ("settings-optimize", self.optimize_settings(cx)),
            SettingsTab::Installation => ("settings-install", self.install_settings(cx)),
            SettingsTab::Folders => ("settings-folders", self.folder_settings(cx)),
            SettingsTab::About => ("settings-about", self.about_settings(cx)),
        };
        col()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .items_center()
            .child(
                col()
                    .w_full()
                    .flex_none()
                    .max_w(px(1440.))
                    .px(content_padding(width))
                    .pt(px(24.))
                    .child(header)
                    .child(navigation),
            )
            .child(self.page_scroll(id, width, content).w_full())
    }

    fn install_settings(&self, cx: &Context<Self>) -> Div {
        let check_button: AnyElement = if self.s.validating {
            disabled_button("Checking…").into_any_element()
        } else {
            action(
                cx,
                "settings-check",
                secondary_button("Check install"),
                |ui, _window, cx| {
                    if !ui.s.validating {
                        ui.validate_install(cx);
                    }
                },
            )
            .into_any_element()
        };

        let mut install_panel = panel()
            .gap(px(10.))
            .child(section_title(
                "Basalt install",
                "The Basalt folder, tools folder or binary Forge uses for the engine tools.",
            ))
            .child(field_shell(
                self.field_inline("install-path"),
                vec![
                    action(
                        cx,
                        "settings-browse",
                        field_button("Browse"),
                        |ui, window, cx| ui.open_picker(PickerMode::Install, window, cx),
                    )
                    .into_any_element(),
                ],
            ))
            .child(
                row()
                    .w_full()
                    .gap(px(8.))
                    .flex_wrap()
                    .items_center()
                    .child(check_button),
            );
        if self.s.validating {
            install_panel = install_panel.child(
                row()
                    .gap(px(8.))
                    .child(icon("clock").size(px(16.)).text_color(rgb(SECOND)))
                    .child(label(
                        "Checking the install and running its self-tests…",
                        13.5,
                        SOFT,
                    )),
            );
        }
        if let Some(err) = &self.s.install_error {
            install_panel = install_panel.child(label(err.clone(), 13., RED));
        }
        if let Some(report) = &self.s.report {
            let open = self.s.install_details.unwrap_or(!report.valid);
            let (passed, warnings, failures) = report.check_counts();
            let (status_label, status_color) = if report.valid {
                ("READY", GREEN)
            } else {
                ("NEEDS ATTENTION", RED)
            };
            let chevron = if open {
                icon("chevron")
                    .size(px(12.))
                    .text_color(rgb(MUTED))
                    .with_transformation(Transformation::rotate(radians(std::f32::consts::PI)))
            } else {
                icon("chevron").size(px(12.)).text_color(rgb(MUTED))
            };
            let status_bar = action(
                cx,
                "settings-install-toggle",
                row()
                    .w_full()
                    .min_w_0()
                    .h(px(40.))
                    .rounded(px(8.))
                    .bg(rgba((status_color << 8) | 0x0e))
                    .border_1()
                    .border_color(rgba((status_color << 8) | 0x33))
                    .overflow_hidden()
                    .hover(|d| d.bg(rgb(HOVER)))
                    .child(div().w(px(3.)).h_full().flex_none().bg(rgb(status_color)))
                    .child(
                        row()
                            .flex_1()
                            .min_w_0()
                            .gap(px(10.))
                            .pl(px(11.))
                            .pr(px(10.))
                            .child(label("Install check", 13., FG).font_family("BasaltMedium"))
                            .child(
                                row()
                                    .flex_none()
                                    .gap(px(5.))
                                    .child(
                                        div().size(px(6.)).rounded(px(999.)).bg(rgb(status_color)),
                                    )
                                    .child(
                                        label(status_label, 10.5, status_color)
                                            .font_family("BasaltSemibold")
                                            .line_height(px(14.)),
                                    ),
                            )
                            .child(label(
                                format!(
                                    "{passed} passed · {warnings} warning{} · {failures} failed",
                                    if warnings == 1 { "" } else { "s" }
                                ),
                                12.,
                                MUTED,
                            ))
                            .child(div().flex_1())
                            .child(label(if open { "Hide" } else { "Show" }, 12., SECOND))
                            .child(chevron),
                    ),
                |ui, _, cx| ui.toggle_bool("install-details", cx),
            );
            install_panel =
                install_panel.child(col().w_full().min_w_0().gap(px(8.)).child(status_bar).when(
                    open,
                    |d| {
                        d.child(
                            col()
                                .w_full()
                                .min_w_0()
                                .gap(px(8.))
                                .child(
                                    mono(
                                        format!("Last checked: {}", report.root.display()),
                                        11.,
                                        MUTED,
                                    )
                                    .w_full()
                                    .min_w_0(),
                                )
                                .child(
                                    panel()
                                        .gap(px(0.))
                                        .p(px(12.))
                                        .child(super::check_rows(report)),
                                ),
                        )
                    },
                ));
        }
        install_panel = install_panel.child(label(
            "Forge saves each profile separately and leaves your current Basalt configuration unchanged.",
            12.5,
            MUTED,
        ));

        let python_panel = panel()
            .gap(px(10.))
            .child(section_title(
                "Python override",
                "Leave this empty to use the Python environment inside the install's .venv folder.",
            ))
            .child(field_shell(self.field_inline("python"), Vec::new()))
            .child(label(
                "If you choose another interpreter, it must have NumPy installed.",
                12.5,
                MUTED,
            ));

        col()
            .w_full()
            .gap(px(10.))
            .child(install_panel)
            .child(python_panel)
    }

    fn folder_settings(&self, cx: &Context<Self>) -> Div {
        let models_panel = panel()
            .gap(px(10.))
            .child(section_title(
                "Models folder",
                "Optional folder Forge searches for .basalt model packs.",
            ))
            .child(field_shell(
                self.field_inline("models-dir"),
                vec![
                    action(
                        cx,
                        "models-dir-browse",
                        field_button("Browse"),
                        |ui, window, cx| {
                            ui.open_picker(PickerMode::ModelsFolder, window, cx)
                        },
                    )
                    .into_any_element(),
                ],
            ))
            .child(label(
                "Forge also searches <install>/models and a sibling models folder. Leave this field empty to include the last selected model folder.",
                12.5,
                MUTED,
            ));

        let runs_panel = panel()
            .gap(px(10.))
            .child(section_title(
                "Output folder",
                "Each run gets its own folder here with the config, report, ledger and logs.",
            ))
            .child(field_shell(
                div()
                    .w_full()
                    .min_w_0()
                    .child(mono(self.s.settings.runs_dir.clone(), 12., SOFT).truncate()),
                vec![
                    action(
                        cx,
                        "runs-dir-browse",
                        field_button("Browse"),
                        |ui, window, cx| ui.open_picker(PickerMode::OutputFolder, window, cx),
                    )
                    .into_any_element(),
                    action(
                        cx,
                        "runs-dir-open",
                        field_button("Open folder"),
                        move |ui, _window, cx| {
                            let dir = PathBuf::from(&ui.s.settings.runs_dir);
                            let _ = fs::create_dir_all(&dir);
                            ui.open_path(&dir, cx);
                        },
                    )
                    .into_any_element(),
                ],
            ));

        col()
            .w_full()
            .gap(px(10.))
            .child(models_panel)
            .child(runs_panel)
            .child(panel().gap(px(8.))
                .child(section_title("Community benchmarks", "Refresh from Basalt on GitHub. A source installation’s own runs take priority."))
                .child(label(self.s.community_info.clone(), 13., SOFT))
                .child(if self.s.refreshing_community {
                    disabled_button("Refreshing…").into_any_element()
                } else {
                    action(cx, "refresh-community", secondary_button("Refresh community data"),
                        |ui, _, cx| ui.refresh_community(cx)).into_any_element()
                }))
    }

    fn optimize_settings(&self, cx: &Context<Self>) -> Div {
        use super::optimize::{checkbox_row, choice_chip, field_pair};
        use crate::settings::Depth;
        let defaults = &self.s.settings.defaults;
        let depths = [
            (Depth::Instant, "Instant"),
            (Depth::Quick, "Quick"),
            (Depth::Full, "Full"),
        ];
        let visibility = panel()
            .gap(px(8.))
            .child(section_title("Show in Optimize", "Choose which optional sections appear below the optimization depth. Hiding a section keeps its current values."))
            .child(checkbox_row(cx, 10, "Customize optimization", defaults.show_customize,
                |ui, _| ui.s.settings.defaults.show_customize = !ui.s.settings.defaults.show_customize))
            .child(checkbox_row(cx, 11, "Expert settings", defaults.show_expert,
                |ui, _| ui.s.settings.defaults.show_expert = !ui.s.settings.defaults.show_expert));
        let preferences = panel()
            .gap(px(10.))
            .child(section_title(
                "Optimization defaults",
                "Defaults for new profiles. You can override them for individual runs.",
            ))
            .child(
                row()
                    .gap(px(8.))
                    .children(depths.into_iter().map(|(depth, name)| {
                        choice_chip(
                            cx,
                            name,
                            name.into(),
                            defaults.depth == depth,
                            move |ui, _| ui.s.settings.defaults.depth = depth,
                        )
                    })),
            )
            .child(field_pair(
                "RAM reserve (MiB)",
                "default-ram",
                "VRAM reserve (MiB)",
                "default-vram",
                self,
            ))
            .child(label("Leave blank for automatic reserves.", 12., MUTED))
            .child(checkbox_row(
                cx,
                8,
                "Reuse matching measurements",
                defaults.reuse,
                |ui, _| ui.s.settings.defaults.reuse = !ui.s.settings.defaults.reuse,
            ))
            .child(checkbox_row(
                cx,
                9,
                "Advanced logging",
                defaults.logging,
                |ui, _| ui.s.settings.defaults.logging = !ui.s.settings.defaults.logging,
            ))
            .child(
                label(
                    "Review forge.log in the run folder before sharing.",
                    12.,
                    SOFT,
                )
                .w_full(),
            );
        col()
            .w_full()
            .gap(px(10.))
            .child(visibility)
            .child(preferences)
    }

    fn about_settings(&self, _cx: &Context<Self>) -> Div {
        let about_panel = panel()
            .gap(px(10.))
            .child(section_title("About", concat!("Basalt Forge ", env!("CARGO_PKG_VERSION"))))
            .when_some(self.s.report.as_ref().filter(|r| !r.engine_version.is_empty()), |d,r| d.child(label(format!("Basalt {}",r.engine_version),13.,SOFT)))
            .child(label(
                "Forge checks your hardware, compares settings and saves a separate profile. It does not install Basalt, download models or edit your active basalt_config.json.",
                13.,
                SOFT,
            ))
            .child(label(
                "Fonts: Geist, under the SIL Open Font License. Icons: Basalt Desktop, MIT. Optimizer: built into Basalt Forge, MIT (originally developed for Basalt).",
                12.,
                MUTED,
            ));

        #[cfg(target_os = "linux")]
        let about_panel = with_launcher(about_panel, _cx);
        about_panel
    }
}
