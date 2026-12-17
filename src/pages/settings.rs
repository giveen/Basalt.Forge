use crate::app::Forge;
use crate::picker::PickerMode;
use crate::theme::*;
use gpui::prelude::*;
use gpui::*;
use std::fs;
use std::path::PathBuf;

impl Forge {
    pub fn settings_page(&self, cx: &Context<Self>) -> Div {
        let width = px(1280.);
        let header = self.page_header(
            "Settings",
            "Install checks, Python, models and the output folder.".into(),
            None,
        );

        let mut install_panel = panel().child(section_title(
            "Basalt install",
            "The Basalt folder, tools folder or binary Forge uses for the engine tools.",
        ));
        install_panel = install_panel
            .child(
                row()
                    .items_start()
                    .w_full()
                    .gap(px(8.))
                    .child(div().flex_1().min_w_0().child(self.field("install-path")))
                    .child(action(
                        cx,
                        "settings-browse",
                        secondary_button("Browse"),
                        |ui, window, cx| ui.open_picker(PickerMode::Install, window, cx),
                    )),
            )
            .child(
                row()
                    .w_full()
                    .gap(px(8.))
                    .flex_wrap()
                    .child(action(
                        cx,
                        "settings-check",
                        if self.s.validating {
                            disabled_button("Checking…")
                        } else {
                            primary_button("Check install")
                        },
                        |ui, _window, cx| {
                            if !ui.s.validating {
                                ui.validate_install(cx);
                            }
                        },
                    ))
                    .child(action(
                        cx,
                        "settings-save",
                        secondary_button("Save settings"),
                        |ui, _window, cx| ui.save_settings(cx),
                    )),
            );
        if self.s.validating {
            install_panel = install_panel.child(
                row()
                    .gap(px(8.))
                    .child(icon("clock").size(px(16.)).text_color(rgb(ACCENT)))
                    .child(label(
                        "Checking the install and running its self-tests…",
                        13.5,
                        SOFT,
                    )),
            );
        }
        if let Some(err) = &self.s.install_error {
            install_panel = install_panel.child(label(err.clone(), 13.5, RED));
        }
        if let Some(report) = &self.s.report {
            install_panel = install_panel.child(
                col()
                    .gap(px(8.))
                    .child(
                        label(
                            format!("Last checked: {}", report.root.display()),
                            12.,
                            MUTED,
                        )
                        .font_family("Geist Mono"),
                    )
                    .child(super::checklist(report)),
            );
        }
        install_panel = install_panel.child(label(
            "The optimizer is built into Forge from Basalt PR #2756. Forge never changes the Basalt install.",
            12.5,
            MUTED,
        ));

        let python_panel = panel()
            .child(section_title(
                "Python override",
                "Leave this empty to use the Python environment inside the install's .venv folder.",
            ))
            .child(self.field("python"))
            .child(label(
                "Used as the Python interpreter for the built-in optimizer when set. The install needs numpy and the rest of Basalt's tools to pass the self-test.",
                12.5,
                MUTED,
            ));

        let models_panel = panel()
            .child(section_title(
                "Models folder",
                "Optional folder Forge searches for .basalt model packs.",
            ))
            .child(
                row()
                    .items_start()
                    .w_full()
                    .gap(px(8.))
                    .child(div().flex_1().min_w_0().child(self.field("models-dir")))
                    .child(action(
                        cx,
                        "models-dir-browse",
                        secondary_button("Browse"),
                        |ui, window, cx| {
                            ui.open_picker(PickerMode::ModelsFolder, window, cx)
                        },
                    )),
            )
            .child(label(
                "Forge also searches <install>/models, a sibling models folder, and the last selected model folder.",
                12.5,
                MUTED,
            ));

        let runs_panel = panel()
            .child(section_title(
                "Runs folder",
                "New run folders are created here with the config, report, ledger and logs.",
            ))
            .child(
                row()
                    .gap(px(8.))
                    .w_full()
                    .child(
                        div().flex_1().min_w_0().child(
                            mono(self.s.settings.runs_dir.clone(), 12., SOFT)
                                .min_w_0()
                                .truncate(),
                        ),
                    )
                    .child(action(
                        cx,
                        "runs-dir-browse",
                        secondary_button("Browse"),
                        |ui, window, cx| ui.open_picker(PickerMode::OutputFolder, window, cx),
                    ))
                    .child(action(
                        cx,
                        "runs-dir-open",
                        secondary_button("Open folder"),
                        move |ui, _window, cx| {
                            let dir = PathBuf::from(&ui.s.settings.runs_dir);
                            let _ = fs::create_dir_all(&dir);
                            ui.open_path(&dir, cx);
                        },
                    )),
            );

        let about_panel = panel()
            .child(section_title("About", "Basalt Forge 0.1.0"))
            .child(label(
                "Forge is a GUI with the basalt-optimize optimizer built in. It probes the machine, runs a designed set of trials and saves the profile from the optimizer. It does not install Basalt, download models or edit your active basalt_config.json.",
                13.,
                SOFT,
            ))
            .child(label(
                "Fonts: Geist, under the SIL Open Font License. Icons: Basalt Desktop, MIT. Optimizer: Basalt PR #2756, MIT.",
                12.,
                MUTED,
            ));

        self.page_scroll(
            "settings-scroll",
            width,
            col()
                .w_full()
                .gap(px(14.))
                .child(header)
                .child(install_panel)
                .child(python_panel)
                .child(models_panel)
                .child(runs_panel)
                .child(about_panel),
        )
    }
}
