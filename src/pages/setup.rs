use crate::app::{Forge, content_padding};
use crate::install::{CheckStatus, InstallReport};
use crate::picker::PickerMode;
use crate::state::Page;
use crate::theme::*;
use gpui::prelude::*;
use gpui::*;

pub fn checklist(report: &InstallReport) -> Div {
    let mut rows = col().w_full().gap(px(0.));
    for check in &report.checks {
        let color = status_color(check.status);
        let icon_name = match check.status {
            CheckStatus::Ok => "check",
            CheckStatus::Warn => "bulb",
            CheckStatus::Missing | CheckStatus::Failed => "x",
        };
        rows = rows.child(
            row()
                .items_start()
                .w_full()
                .gap(px(10.))
                .py(px(9.))
                .border_b_1()
                .border_color(rgba(0xffffff0a))
                .child(
                    icon(icon_name)
                        .size(px(15.))
                        .text_color(rgb(color))
                        .mt(px(2.)),
                )
                .child(
                    col()
                        .flex_1()
                        .min_w_0()
                        .gap(px(1.))
                        .child(label(check.label.clone(), 13.5, FG).font_family("BasaltMedium"))
                        .child(label(check.detail.clone(), 12.5, SOFT)),
                ),
        );
    }
    let mut card_box = panel();
    card_box = card_box
        .child(
            row()
                .w_full()
                .gap(px(10.))
                .child(
                    label("Install check", 15.5, FG)
                        .font_family("BasaltSemibold")
                        .flex_1(),
                )
                .when(report.valid, |d| {
                    d.child(label("READY", 11.5, GREEN).font_family("BasaltMedium"))
                })
                .when(!report.valid, |d| {
                    d.child(label("NEEDS ATTENTION", 11.5, RED).font_family("BasaltMedium"))
                }),
        )
        .child(rows);
    if !report.errors.is_empty() {
        card_box = card_box.child(
            col().w_full().gap(px(5.)).pt(px(6.)).children(
                report
                    .errors
                    .iter()
                    .map(|err| label(err.clone(), 13., RED).line_height(px(19.))),
            ),
        );
    }
    card_box
}

impl Forge {
    pub fn setup_page(&self, cx: &Context<Self>) -> Div {
        let width = px(1280.);
        let report = self.s.report.as_ref();
        let valid = report.is_some_and(|r| {
            crate::install::report_matches(r, &self.s.settings.root, &self.s.settings.python)
        });
        let root_title = std::path::Path::new(&self.s.settings.root)
            .file_name()
            .map(|v| v.to_string_lossy().into_owned())
            .filter(|v| !v.is_empty());

        let path_row = row()
            .items_start()
            .gap(px(10.))
            .w_full()
            .child(div().flex_1().min_w_0().child(self.field("install-path")))
            .child(action(
                cx,
                "setup-browse",
                secondary_button("Browse"),
                |ui, window, cx| ui.open_picker(PickerMode::Install, window, cx),
            ))
            .child(action(
                cx,
                "setup-check",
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
            ));

        let mut body = col().w_full().gap(px(18.));
        body = body
            .child(
                row()
                    .gap(px(9.))
                    .child(icon("bolt").size(px(22.)).text_color(rgb(ACCENT)))
                    .child(label("BASALT FORGE", 13., ACCENT).font_family("BasaltSemibold")),
            )
            .child(
                label("Choose your Basalt install.", 38., FG)
                    .font_family("BasaltDisplay")
                    .line_height(px(44.)),
            )
            .child(
                label(
                    "Select the Basalt folder, its tools folder, or the basalt binary. Forge uses that install's engine tools and its built-in optimizer to build a tuned profile for this machine.",
                    16.5,
                    0xaab3ba,
                )
                .max_w(px(760.)),
            );

        let mut form = panel();
        form = form
            .child(
                col()
                    .gap(px(8.))
                    .child(label("Basalt folder, tools folder or binary", 13.5, SOFT))
                    .child(path_row)
                    .child(label(
                        "Forge looks for bin/basalt, bin/basalt-bench, bin/basalt-device, data/flags.toml, docs/community/runs and the Python environment in the install.",
                        12.5,
                        MUTED,
                    )),
            )
            .child(
                col()
                    .gap(px(8.))
                    .child(label("Python override (optional)", 13.5, SOFT))
                    .child(self.field("python"))
                    .child(label(
                        "Leave this empty to use .venv/bin/python or .venv\\Scripts\\python.exe in the install.",
                        12.5,
                        MUTED,
                    )),
            )
            .child(
                col()
                    .gap(px(8.))
                    .child(label("Models folder (optional)", 13.5, SOFT))
                    .child(
                        row()
                            .items_start()
                            .gap(px(10.))
                            .w_full()
                            .child(div().flex_1().min_w_0().child(self.field("models-dir")))
                            .child(action(
                                cx,
                                "setup-models-browse",
                                secondary_button("Browse"),
                                |ui, window, cx| {
                                    ui.open_picker(PickerMode::ModelsFolder, window, cx)
                                },
                            )),
                    )
                    .child(label(
                        "Use this if your .basalt packs are outside the Basalt folder. Forge also searches <install>/models and a sibling models folder.",
                        12.5,
                        MUTED,
                    )),
            );
        body = body.child(form);

        if self.s.validating {
            body = body.child(
                panel()
                    .child(
                        row()
                            .gap(px(10.))
                            .child(icon("clock").size(px(18.)).text_color(rgb(ACCENT)))
                            .child(label(
                                "Checking the Basalt install and running its self-tests…",
                                14.5,
                                FG,
                            )),
                    )
                    .child(
                        col()
                            .gap(px(8.))
                            .child(div().w(px(220.)).h(px(12.)).rounded(px(4.)).bg(rgb(HOVER)))
                            .child(div().w(px(320.)).h(px(12.)).rounded(px(4.)).bg(rgb(HOVER))),
                    ),
            );
        }
        if let Some(err) = &self.s.install_error {
            body = body.child(
                panel()
                    .border_color(rgb(0x6b3530))
                    .child(
                        label("Could not use this path", 15.5, RED).font_family("BasaltSemibold"),
                    )
                    .child(label(err.clone(), 13.5, SOFT)),
            );
        }
        if let Some(report) = report {
            body = body.child(checklist(report));
            if valid {
                body = body.child(
                    row()
                        .w_full()
                        .gap(px(10.))
                        .child(action(
                            cx,
                            "setup-continue",
                            primary_button("Continue to Optimize"),
                            |ui, window, cx| ui.navigate(Page::Optimize, window, cx),
                        ))
                        .child(action(
                            cx,
                            "setup-recheck",
                            secondary_button("Check again"),
                            |ui, _window, cx| ui.validate_install(cx),
                        ))
                        .when_some(root_title.clone(), |d, name| {
                            d.child(label(format!("Using {name}"), 13., SOFT))
                        }),
                );
            } else {
                body = body.child(
                    label(
                        "Fix the missing pieces above, then check again. The optimizer is built into Forge; the selected Basalt folder supplies the engine, benchmark tools and metadata.",
                        13.,
                        MUTED,
                    ),
                );
            }
        }

        col().size_full().child(
            col()
                .id("setup-scroll")
                .size_full()
                .overflow_y_scroll()
                .bg(rgb(BG))
                .font_family("Geist")
                .text_color(rgb(FG))
                .items_center()
                .child(
                    div()
                        .w_full()
                        .max_w(px(920.))
                        .px(content_padding(width).max(px(24.)))
                        .py(px(42.))
                        .child(body),
                ),
        )
    }
}
