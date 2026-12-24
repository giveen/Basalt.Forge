use crate::app::{Forge, content_padding};
use crate::install::{CheckStatus, InstallReport};
use crate::picker::PickerMode;
use crate::state::Page;
use crate::theme::*;
use gpui::prelude::*;
use gpui::*;

pub fn check_rows(report: &InstallReport) -> Div {
    check_list(report, false)
}

pub(super) fn hardware_checks(report: &InstallReport) -> Div {
    check_list(report, true)
}

fn check_list(report: &InstallReport, compact: bool) -> Div {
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
                .border_color(rgba(DIVIDER))
                .child(
                    icon(icon_name)
                        .size(px(15.))
                        .text_color(rgb(color))
                        .mt(px(2.)),
                )
                .child(
                    (if compact { row().items_start() } else { col() })
                        .flex_1()
                        .min_w_0()
                        .gap(px(if compact { 12. } else { 1. }))
                        .child(
                            label(check.label.clone(), 13.5, FG)
                                .font_family("BasaltMedium")
                                .when(compact, |d| d.w(px(168.)).flex_none()),
                        )
                        .child(
                            label(check.detail.clone(), 12.5, SOFT)
                                .w_full()
                                .min_w_0()
                                .when(compact, |d| d.flex_1()),
                        ),
                ),
        );
    }
    let extra_errors = report
        .errors
        .iter()
        .filter(|err| !report.checks.iter().any(|check| check.detail == **err))
        .collect::<Vec<_>>();
    if !extra_errors.is_empty() {
        rows = rows.child(
            col().w_full().gap(px(5.)).pt(px(6.)).children(
                extra_errors
                    .into_iter()
                    .map(|err| label(err.clone(), 13., RED).line_height(px(19.))),
            ),
        );
    }
    rows
}

pub fn checklist(report: &InstallReport) -> Div {
    panel()
        .child(
            row()
                .w_full()
                .gap(px(10.))
                .child(
                    label("Install check", 15.5, FG)
                        .font_family("BasaltSemibold")
                        .flex_1(),
                )
                .when(report.valid, |d| d.child(status_badge("READY", GREEN)))
                .when(!report.valid, |d| {
                    d.child(status_badge("NEEDS ATTENTION", RED))
                }),
        )
        .child(check_rows(report))
}

impl Forge {
    pub fn setup_page(&self, width: Pixels, cx: &Context<Self>) -> Div {
        let report = self.s.report.as_ref();
        let valid = report.is_some_and(|r| r.valid);
        let root_title = std::path::Path::new(&self.s.settings.root)
            .file_name()
            .map(|v| v.to_string_lossy().into_owned())
            .filter(|v| !v.is_empty());

        let path_row = row()
            .items_start()
            .gap(px(10.))
            .w_full()
            .child(div().flex_1().min_w_0().child(self.field("install-path")))
            .when(
                !self.s.saved_settings.root.is_empty() && self.settings_dirty(),
                |d| {
                    d.child(action(
                        cx,
                        "setup-restore",
                        secondary_button("Use previous install"),
                        |ui, _, cx| ui.revert_settings(cx),
                    ))
                },
            )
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
                    .gap(px(8.))
                    .child(icon("bolt").size(px(20.)).text_color(rgb(FG)))
                    .child(label("BASALT FORGE", 12., SECOND).font_family("BasaltSemibold")),
            )
            .child(
                label("Connect Basalt", 38., FG)
                    .font_family("BasaltDisplay")
                    .line_height(px(44.)),
            )
            .child(
                label(
                    "A profile is a set of model-serving settings for this computer. Forge benchmarks candidate settings and saves a separate profile without changing your active Basalt configuration. Start by selecting your Basalt installation; Forge does not install Basalt or download models.",
                    16.,
                    SECOND,
                )
                .max_w(px(760.)),
            );

        let mut form = panel();
        form = form
            .child(
                col()
                    .gap(px(8.))
                    .child(label("Basalt installation", 13.5, SOFT))
                    .child(path_row)
                    .child(label(
                        "You can also select the tools folder or the Basalt executable. Forge checks the installation automatically when you browse.",
                        12.5,
                        MUTED,
                    )),
            )
            .child(action(cx, "setup-options",
                row().gap(px(6.)).child(icon(if self.s.setup_options { "up" } else { "chevron" }))
                    .child(label("Custom Python or models folder", 13., SOFT)),
                |ui, _, cx| { ui.s.setup_options = !ui.s.setup_options; cx.notify(); }))
            .when(self.s.setup_options, |d| d.child(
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
                        "Choose this if you store your .basalt files elsewhere.",
                        12.5,
                        MUTED,
                    )),
            ));
        body = body.child(form);

        if self.s.validating {
            body = body.child(
                panel()
                    .child(
                        row()
                            .gap(px(10.))
                            .child(icon("clock").size(px(16.)).text_color(rgb(SECOND)))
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
                    .bg(rgba(0xef80740d))
                    .border_color(rgba(0xef80744d))
                    .child(label("Could not use this path", 15., RED).font_family("BasaltSemibold"))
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

        #[cfg(target_os = "linux")]
        let body = super::settings::with_launcher(body, cx);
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
                        .max_w(px(1000.))
                        .px(content_padding(width).max(px(24.)))
                        .py(px(42.))
                        .child(body),
                ),
        )
    }
}
