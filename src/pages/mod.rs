mod gpu;
mod guide;
mod info;
mod optimize;
mod result;
mod run;
mod runs;
mod settings;
mod setup;
mod throughput;

pub use setup::check_rows;

use crate::app::Forge;
use crate::picker::PickerMode;
use crate::settings::format_size;
use crate::state::{Modal, Page, PickPurpose};
use crate::theme::*;
use gpui::prelude::*;
use gpui::*;

fn stop_message(mode: crate::optimizer::Mode, close: bool) -> &'static str {
    use crate::optimizer::Mode;
    match (mode, close) {
        (Mode::Run, true) => {
            "Stop the run and close Forge? You can resume it from Profiles & runs."
        }
        (Mode::Run, false) => {
            "Forge will stop the optimizer and its benchmarks. You can resume the run from Profiles & runs."
        }
        (Mode::Plan, true) => {
            "Stop this preview and close Forge? You’ll need to start the preview again."
        }
        (Mode::Plan, false) => "You’ll need to start the preview again.",
        (Mode::Instant, true) => {
            "Stop generating the instant profile and close Forge? You’ll need to start again."
        }
        (Mode::Instant, false) => "You’ll need to generate the instant profile again.",
    }
}

fn powershell_literal(value: &str) -> String {
    let mut quoted = String::from("'");
    for ch in value.chars() {
        // PowerShell also accepts typographic apostrophes as delimiters.
        if matches!(ch, '\'' | '\u{2018}' | '\u{2019}' | '\u{201a}' | '\u{201b}') {
            quoted.push(ch);
        }
        quoted.push(ch);
    }
    quoted.push('\'');
    quoted
}

fn short_model(name: &str) -> String {
    let name = crate::models::display_name(name);
    let n = name.chars().count();
    if n <= 21 {
        return name.to_owned();
    }
    let head: String = name.chars().take(13).collect();
    let tail: String = name.chars().skip(n - 7).collect();
    format!("{head}…{tail}")
}

pub(super) fn fmt_fixed(value: f64, decimals: u32) -> String {
    let scale = 10_u64.pow(decimals);
    let scaled = (value * scale as f64).round().max(0.) as u64;
    format!(
        "{}.{:0width$}",
        crate::settings::grouped_number(scaled / scale),
        scaled % scale,
        width = decimals as usize
    )
}

pub(super) fn fmt_speed(rate: f64) -> String {
    format!("{} t/s", fmt_fixed(rate, 1))
}

pub(super) fn fmt_ms(ms: f64) -> String {
    format!("{} ms", fmt_fixed(ms, 1))
}

fn trial_status(status: &str) -> &str {
    match status {
        "OK" => "Passed",
        "SKIP_PRED" => "Skipped",
        "RUNNING" => "Running",
        "ERROR" => "Failed",
        "TIMEOUT" => "Timed out",
        "OOM" => "Out of memory",
        "STOPPED" | "CRASHED_PREV" => "Stopped",
        other => other,
    }
}

impl Forge {
    pub fn sidebar(&self, width: Pixels, cx: &Context<Self>) -> Div {
        let s = &self.s;
        let rail = width < px(1080.);
        let side_width = if rail {
            px(60.)
        } else if width < px(1240.) {
            px(196.)
        } else {
            px(218.)
        };
        let mut nav = col().w_full().gap(px(2.));
        let item =
            |id: &'static str, icon_name: &'static str, title: &'static str, active: bool| {
                let base = row()
                    .relative()
                    .h(px(34.))
                    .when(rail, |d| d.w(px(36.)).justify_center())
                    .when(!rail, |d| d.w_full().gap(px(8.)).px(px(8.)))
                    .rounded(px(6.))
                    .when(active, |d| {
                        d.bg(rgba(0xffffff0d))
                            .border_1()
                            .border_color(rgba(BORDER_SUBTLE))
                    })
                    .child(icon(icon_name).size(px(15.)).text_color(rgb(if active {
                        ACCENT
                    } else {
                        MUTED
                    })))
                    .when(!rail, |d| {
                        d.child(
                            label(title, 13.5, if active { FG } else { SOFT })
                                .font_family("BasaltMedium"),
                        )
                    })
                    .when(active, |d| {
                        d.child(
                            div()
                                .absolute()
                                .left(px(0.))
                                .top(px(9.))
                                .h(px(16.))
                                .w(px(2.))
                                .rounded(px(1.))
                                .bg(rgb(ACCENT)),
                        )
                    });
                let item = action(cx, id, base, move |ui, window, cx| {
                    let page = match id {
                        "optimize" => Page::Optimize,
                        "run" => Page::Run,
                        "runs" => Page::Runs,
                        "hardware" => Page::Hardware,
                        "guide" => return ui.open_guide("", window, cx),
                        "settings" => Page::Settings,
                        _ => Page::Optimize,
                    };
                    ui.navigate(page, window, cx);
                })
                .hover(|d| d.bg(rgb(HOVER)));
                if rail {
                    item.tooltip(move |_, cx| {
                        cx.new(|_| runs::PathTooltip { text: title.into() }).into()
                    })
                } else {
                    item
                }
            };
        nav = nav
            .child(item(
                "optimize",
                "sliders",
                "Optimize",
                s.page == Page::Optimize,
            ))
            .when(s.active_run.is_some(), |d| {
                d.child(item(
                    "run",
                    "play",
                    if s.active_run
                        .as_ref()
                        .is_some_and(|r| r.request.mode == crate::optimizer::Mode::Plan)
                    {
                        "Preview"
                    } else {
                        "Current run"
                    },
                    s.page == Page::Run,
                ))
            })
            .child(item(
                "runs",
                "clock",
                if s.unseen_run {
                    "Profiles & runs • New"
                } else {
                    "Profiles & runs"
                },
                matches!(s.page, Page::Runs | Page::Result),
            ))
            .child(item(
                "hardware",
                "grid",
                "Hardware",
                s.page == Page::Hardware,
            ))
            .child(item("guide", "bulb", "Guide & info", s.page == Page::Guide))
            .child(item(
                "settings",
                "gear",
                "Settings",
                s.page == Page::Settings,
            ));

        let root_name = s
            .report
            .as_ref()
            .map(|r| r.engine_version.clone())
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| "Unknown".into());
        let unsaved = !crate::paths::same_path(
            std::path::Path::new(&s.settings.root),
            std::path::Path::new(&s.saved_settings.root),
        ) || !crate::paths::same_path(
            std::path::Path::new(&s.settings.python),
            std::path::Path::new(&s.saved_settings.python),
        );
        let ready = s.report.as_ref().is_some_and(|r| r.valid);
        let status_color = if ready && !unsaved { GREEN } else { AMBER };
        let root_name = if unsaved {
            "Draft".to_string()
        } else {
            root_name
        };
        let status_text = if unsaved {
            "Unsaved install changes"
        } else if s.validating {
            "Checking install…"
        } else if ready {
            "Basalt install ready"
        } else {
            "Install needs attention"
        };

        let logo = row()
            .gap(px(8.))
            .mb(px(16.))
            .when(rail, |d| d.w_full().justify_center())
            .when(!rail, |d| d.px(px(2.)))
            .child(icon("bolt").size(px(18.)).text_color(rgb(FG)))
            .when(!rail, |d| {
                d.child(label("Basalt Forge", 15.5, FG).font_family("BasaltSemibold"))
            });
        let mut side = col()
            .w(side_width)
            .h_full()
            .flex_none()
            .bg(rgb(SIDE))
            .border_r_1()
            .border_color(rgba(BORDER_SUBTLE))
            .when(rail, |d| d.px(px(12.)).py(px(12.)))
            .when(!rail, |d| d.px(px(10.)).py(px(12.)))
            .child(logo)
            .child(nav);

        if let Some(run) = &s.active_run {
            if rail {
                side = side.child(div().flex_1());
            } else {
                let elapsed = run.started.elapsed().as_secs();
                let model = run
                    .request
                    .model_path()
                    .file_name()
                    .map(|v| v.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "Model".into());
                let run_card = action(
                    cx,
                    "sidebar-run-card",
                    col()
                        .w_full()
                        .min_w_0()
                        .gap(px(2.))
                        .mt(px(12.))
                        .p(px(8.))
                        .rounded(px(8.))
                        .bg(rgb(WELL))
                        .border_1()
                        .border_color(rgba(BORDER_SUBTLE))
                        .hover(|d| d.bg(rgb(HOVER)))
                        .child(
                            row()
                                .w_full()
                                .min_w_0()
                                .gap(px(6.))
                                .child(
                                    div()
                                        .size(px(6.))
                                        .flex_none()
                                        .rounded(px(3.))
                                        .bg(rgb(AMBER)),
                                )
                                .child(
                                    label(
                                        if run.request.mode == crate::optimizer::Mode::Plan {
                                            "Preview"
                                        } else {
                                            "Current run"
                                        },
                                        11.,
                                        MUTED,
                                    )
                                    .flex_1()
                                    .truncate(),
                                ),
                        )
                        .child(
                            label(short_model(&model), 11.5, FG)
                                .font_family("BasaltMedium")
                                .w_full()
                                .min_w_0(),
                        )
                        .child(
                            mono(
                                if run.request.mode != crate::optimizer::Mode::Run {
                                    run::fmt_duration(elapsed)
                                } else {
                                    format!(
                                        "{} trial{} · {}",
                                        run.live_trials.len(),
                                        if run.live_trials.len() == 1 { "" } else { "s" },
                                        run::fmt_duration(elapsed)
                                    )
                                },
                                10.5,
                                SOFT,
                            )
                            .w_full()
                            .min_w_0(),
                        ),
                    |ui, window, cx| ui.navigate(Page::Run, window, cx),
                );
                side = side.child(run_card).child(div().flex_1());
            }
        } else if let Some(done_id) = &s.done_run
            && let Some(record) = s.recent.iter().find(|r| r.id == *done_id)
        {
            if rail {
                side = side.child(div().flex_1());
            } else {
                let name = if record.model_name.is_empty() {
                    record.model.rsplit(['/', '\\']).next().unwrap_or_default()
                } else {
                    &record.model_name
                };
                let id = record.id.clone();
                let card = action(
                    cx,
                    "sidebar-done-card",
                    col()
                        .w_full()
                        .min_w_0()
                        .gap(px(2.))
                        .mt(px(12.))
                        .p(px(8.))
                        .rounded(px(8.))
                        .bg(rgb(WELL))
                        .border_1()
                        .border_color(rgba(BORDER_SUBTLE))
                        .hover(|d| d.bg(rgb(HOVER)))
                        .child(
                            row()
                                .w_full()
                                .min_w_0()
                                .gap(px(6.))
                                .child(
                                    div()
                                        .size(px(6.))
                                        .flex_none()
                                        .rounded(px(3.))
                                        .bg(rgb(GREEN)),
                                )
                                .child(label("Done", 11., MUTED).flex_1().truncate()),
                        )
                        .child(
                            label(short_model(name), 11.5, FG)
                                .font_family("BasaltMedium")
                                .w_full()
                                .min_w_0(),
                        )
                        .child(label("Open result", 10.5, ACCENT).w_full()),
                    move |ui, window, cx| ui.open_record(&id, window, cx),
                );
                side = side.child(card).child(div().flex_1());
            }
        } else {
            side = side.child(div().flex_1());
        }

        if rail {
            side.child(
                col().w_full().items_center().gap(px(6.)).child(action(
                    cx,
                    "sidebar-status",
                    row()
                        .size(px(30.))
                        .justify_center()
                        .rounded(px(7.))
                        .bg(rgb(WELL))
                        .border_1()
                        .border_color(rgba(BORDER_SUBTLE))
                        .hover(|d| d.bg(rgb(HOVER)))
                        .child(div().size(px(7.)).rounded(px(4.)).bg(rgb(status_color))),
                    |ui, window, cx| ui.open_install_settings(window, cx),
                )),
            )
        } else {
            let mut footer = col()
                .w_full()
                .gap(px(5.))
                .p(px(8.))
                .rounded(px(8.))
                .bg(rgb(WELL))
                .border_1()
                .border_color(rgba(BORDER_SUBTLE));
            footer = footer
                .child(
                    row()
                        .w_full()
                        .min_w_0()
                        .gap(px(6.))
                        .child(
                            div()
                                .size(px(6.))
                                .flex_none()
                                .rounded(px(3.))
                                .bg(rgb(status_color)),
                        )
                        .child(label(status_text, 11.5, SOFT).flex_1().truncate()),
                )
                .child(
                    label(root_name, 11., MUTED)
                        .font(mono_font())
                        .w_full()
                        .min_w_0(),
                )
                .child(action(
                    cx,
                    "sidebar-change",
                    row()
                        .gap(px(4.))
                        .child(icon("folder").size(px(11.)))
                        .child(label("Change install", 11.5, SECOND)),
                    |ui, window, cx| ui.open_install_settings(window, cx),
                ));
            side.child(footer)
        }
    }

    pub fn modal_view(&self, window: &mut Window, cx: &Context<Self>) -> Div {
        match self.s.modal.as_ref() {
            Some(Modal::Picker) => self.picker_view(window, cx),
            Some(Modal::DeleteRun { id, warning }) => {
                self.delete_run_view(id, warning.as_deref(), cx)
            }
            Some(Modal::Confirm(PickPurpose::ConfirmRun)) => self.confirm_run_view(None, cx),
            Some(Modal::Confirm(PickPurpose::ConfirmVerify(extended))) => {
                self.confirm_run_view(Some(*extended), cx)
            }
            Some(Modal::Confirm(PickPurpose::ConfirmStop)) => self.confirm_stop_view(cx),
            Some(Modal::Confirm(PickPurpose::StopAndClose)) => self.stop_and_close_view(cx),
            Some(Modal::Confirm(
                PickPurpose::DiscardSettings(_) | PickPurpose::DiscardAndClose,
            )) => modal_layer(
                col()
                    .w(px(440.))
                    .p(px(22.))
                    .gap(px(16.))
                    .rounded(px(12.))
                    .bg(rgb(CARD))
                    .occlude()
                    .child(label("Discard unsaved settings?", 18., FG))
                    .child(label(
                        if matches!(
                            self.s.modal,
                            Some(Modal::Confirm(PickPurpose::DiscardAndClose))
                        ) {
                            "Keep editing to save your changes, or discard them and close Forge."
                        } else {
                            "Keep editing to save your changes, or discard them and leave Settings."
                        },
                        14.,
                        SOFT,
                    ))
                    .child(
                        row()
                            .gap(px(8.))
                            .child(action(
                                cx,
                                "stay-settings",
                                secondary_button("Keep editing"),
                                |ui, w, cx| ui.close_modal(w, cx),
                            ))
                            .child(action(
                                cx,
                                "discard-settings",
                                danger_button("Discard changes"),
                                |ui, w, cx| ui.confirm_modal(w, cx),
                            )),
                    ),
            ),
            None => div(),
        }
    }

    fn confirm_run_view(&self, verify: Option<bool>, cx: &Context<Self>) -> Div {
        let model = self
            .selected_model()
            .map(|m| m.name)
            .unwrap_or_else(|| "No model".into());
        let form = &self.s.form;
        let action_name = match verify {
            Some(true) => "Extended check",
            Some(false) => "Verify profile",
            None => "Run optimizer",
        };
        let body = col()
            .w_full()
            .gap(px(10.))
            .child(label(format!("{action_name}?"), 18., FG).font_family("BasaltSemibold"))
            .when(verify == Some(true), |d| d.child(label(
                "Tests sustained conversations and fixed answers. Vision profiles include an image. Forge saves the results without changing the ranking.", 13., SOFT).w_full()))
            .when(verify.is_none(), |d| d.child(label(
                format!(
                    "{model} · {} · {} · {}",
                    form.goal.label(),
                    form.mode.label(),
                    if form.full { "Full depth" } else { "Quick depth" }
                ),
                14.,
                SOFT,
            )))
            .child(
                col()
                    .w_full()
                    .gap(px(8.))
                    .p(px(12.))
                    .rounded(px(8.))
                    .bg(rgba(0xe3b05e14))
                    .border_1()
                    .border_color(rgba(0xe3b05e4d))
                    .child(label("This uses the GPU heavily", 13.5, AMBER).font_family("BasaltMedium"))
                    .child(label(
                    if verify.is_some() { "Forge will load the saved profile on a temporary local server and send test requests. Close other GPU workloads first." } else if form.isolate=="gpu" { "Forge checks peer support for this pack before benchmarking. Both orders require a resident one-GPU trial and stable measurements." } else { "Close any running Basalt server or benchmark before you continue. Forge will load the model and benchmark it on your GPU." },
                        13.,
                        SOFT,
                    )),
            );
        let actions = row()
            .w_full()
            .justify_end()
            .gap(px(8.))
            .mt(px(8.))
            .child(action(
                cx,
                "confirm-run-cancel",
                secondary_button("Cancel"),
                |ui, window, cx| ui.close_modal(window, cx),
            ))
            .child(action(
                cx,
                "confirm-run-start",
                primary_button(action_name),
                |ui, window, cx| ui.confirm_modal(window, cx),
            ));
        modal_layer(
            col()
                .w(px(520.))
                .max_w(relative(0.92))
                .gap(px(12.))
                .p(px(22.))
                .rounded(px(12.))
                .bg(rgb(CARD))
                .border_1()
                .border_color(rgba(BORDER_STRONG))
                .occlude()
                .child(body)
                .child(actions),
        )
    }

    fn stop_and_close_view(&self, cx: &Context<Self>) -> Div {
        let (title, body) = match self.s.active_run.as_ref() {
            Some(run) => (
                match run.request.mode {
                    crate::optimizer::Mode::Plan => "A preview is in progress",
                    crate::optimizer::Mode::Instant => "An instant profile is in progress",
                    crate::optimizer::Mode::Run => "A run is in progress",
                },
                stop_message(run.request.mode, true),
            ),
            None if self.s.verify.is_some() => (
                "A profile check is in progress",
                "Stop the profile check and close Forge?",
            ),
            None => ("Close Forge?", "The background task has finished."),
        };
        let dirty = self.settings_dirty();
        modal_layer(
            col()
                .w(px(480.))
                .max_w(relative(0.92))
                .gap(px(12.))
                .p(px(22.))
                .rounded(px(12.))
                .bg(rgb(CARD))
                .border_1()
                .border_color(rgba(BORDER_STRONG))
                .occlude()
                .child(
                    col()
                        .w_full()
                        .gap(px(10.))
                        .child(label(title, 18., FG).font_family("BasaltSemibold"))
                        .child(label(body, 14., SOFT))
                        .when(dirty, |d| {
                            d.child(label(
                                "Closing also discards your unsaved settings.",
                                14.,
                                AMBER,
                            ))
                        }),
                )
                .child(
                    row()
                        .w_full()
                        .justify_end()
                        .gap(px(8.))
                        .mt(px(8.))
                        .child(action(
                            cx,
                            "stop-and-close-cancel",
                            secondary_button("Keep open"),
                            |ui, window, cx| ui.close_modal(window, cx),
                        ))
                        .child(action(
                            cx,
                            "stop-and-close-confirm",
                            danger_button(
                                match (
                                    self.s.active_run.is_some() || self.s.verify.is_some(),
                                    dirty,
                                ) {
                                    (true, true) => "Stop, discard and close",
                                    (true, false) => "Stop and close",
                                    (false, true) => "Discard and close",
                                    (false, false) => "Close",
                                },
                            ),
                            |ui, window, cx| ui.confirm_modal(window, cx),
                        )),
                ),
        )
    }

    fn confirm_stop_view(&self, cx: &Context<Self>) -> Div {
        use crate::optimizer::Mode;
        let mode = self.s.active_run.as_ref().map(|run| run.request.mode);
        let (title, keep, stop) = match mode {
            Some(Mode::Plan) => ("Cancel preview?", "Keep previewing", "Cancel preview"),
            Some(Mode::Instant) => (
                "Cancel instant profile?",
                "Keep generating",
                "Cancel generation",
            ),
            _ => ("Stop the optimizer?", "Keep running", "Stop run"),
        };
        let body = col()
            .w_full()
            .gap(px(10.))
            .child(label(title, 18., FG).font_family("BasaltSemibold"))
            .child(label(
                self.s
                    .active_run
                    .as_ref()
                    .map_or("The run has finished.", |run| {
                        stop_message(run.request.mode, false)
                    }),
                14.,
                SOFT,
            ));
        let actions = row()
            .w_full()
            .justify_end()
            .gap(px(8.))
            .mt(px(8.))
            .child(action(
                cx,
                "confirm-stop-cancel",
                secondary_button(keep),
                |ui, window, cx| ui.close_modal(window, cx),
            ))
            .child(action(
                cx,
                "confirm-stop-run",
                danger_button(stop),
                |ui, window, cx| ui.confirm_modal(window, cx),
            ));
        modal_layer(
            col()
                .w(px(480.))
                .max_w(relative(0.92))
                .gap(px(12.))
                .p(px(22.))
                .rounded(px(12.))
                .bg(rgb(CARD))
                .border_1()
                .border_color(rgba(BORDER_STRONG))
                .occlude()
                .child(body)
                .child(actions),
        )
    }

    fn picker_view(&self, window: &Window, cx: &Context<Self>) -> Div {
        let picker = &self.s.picker;
        let (heading, location) = match picker.mode {
            PickerMode::Install => ("Choose a Basalt folder or binary", "On this PC"),
            PickerMode::Profile => ("Choose a saved profile", "Basalt JSON files"),
            PickerMode::ModelsFolder => ("Choose a models folder", "On this PC"),
            PickerMode::OutputFolder => ("Choose a runs folder", "On this PC"),
        };
        let narrow = window.viewport_size().width < px(860.);
        let header = row()
            .flex_none()
            .h(px(56.))
            .px(px(20.))
            .pt(px(8.))
            .gap(px(12.))
            .child(label(heading, 17., FG).font_family("BasaltSemibold"))
            .child(label(location, 12.5, MUTED))
            .child(div().flex_1())
            .child(action(
                cx,
                "picker-close",
                row()
                    .size(px(32.))
                    .justify_center()
                    .rounded(px(7.))
                    .hover(|d| d.bg(rgb(HOVER)))
                    .child(icon("x")),
                |ui, window, cx| ui.close_modal(window, cx),
            ));
        let bar = row()
            .flex_none()
            .min_h(px(48.))
            .px(px(20.))
            .pb(px(8.))
            .gap(px(8.))
            .child(action(
                cx,
                "picker-up",
                row()
                    .size(px(34.))
                    .justify_center()
                    .rounded(px(7.))
                    .bg(rgb(0x181c21))
                    .border_1()
                    .border_color(rgba(BORDER_STRONG))
                    .hover(|d| d.bg(rgb(HOVER)))
                    .child(icon("up")),
                |ui, window, cx| ui.picker_up(window, cx),
            ))
            .child(div().flex_1().min_w_0().child(self.field("picker-path")))
            .child(action(
                cx,
                "picker-go",
                secondary_button("Go"),
                |ui, window, cx| {
                    let value = ui.inputs["picker-path"].read(cx).text().to_owned();
                    ui.picker_browse(value, cx);
                    window.focus(&ui.focus);
                },
            ))
            .when(!narrow, |d| {
                d.child(
                    row()
                        .flex_none()
                        .h(px(38.))
                        .w(px(190.))
                        .gap(px(8.))
                        .px(px(10.))
                        .rounded(px(8.))
                        .bg(rgb(WELL))
                        .border_1()
                        .border_color(rgba(BORDER))
                        .child(icon("search").size(px(14.)))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(self.inputs["picker-filter"].clone()),
                        ),
                )
            });

        let filter = picker.filter.trim().to_lowercase();
        let mut rows: Vec<AnyElement> = Vec::new();
        if let Some(listing) = &picker.listing
            && listing.error.is_none()
        {
            for (index, entry) in listing.entries.iter().enumerate() {
                if !filter.is_empty() && !entry.name.to_lowercase().contains(&filter) {
                    continue;
                }
                let selected = picker.selected_file.as_deref() == Some(entry.path.as_str());
                let is_dir = entry.is_dir;
                let path = entry.path.clone();
                let icon_name = if is_dir {
                    "folder"
                } else if selected {
                    "check"
                } else {
                    "file"
                };
                let title = row()
                    .flex_none()
                    .w_full()
                    .min_w_0()
                    .gap(px(9.))
                    .px(px(10.))
                    .h(px(32.))
                    .rounded(px(6.))
                    .when(selected, |d| {
                        d.bg(rgb(HOVER))
                            .border_1()
                            .border_color(rgba(BORDER_SUBTLE))
                    })
                    .hover(|d| d.bg(rgb(HOVER)))
                    .child(icon(icon_name).size(px(15.)).text_color(rgb(if selected {
                        ACCENT
                    } else {
                        MUTED
                    })))
                    .child(
                        label(entry.name.clone(), 13.5, FG)
                            .min_w_0()
                            .flex_1()
                            .truncate(),
                    )
                    .when(!is_dir && entry.size > 0, |d| {
                        d.child(mono(format_size(entry.size), 11.5, MUTED))
                    });
                rows.push(
                    action(
                        cx,
                        ("picker-entry", index),
                        title,
                        move |ui, _window, cx| {
                            let path = path.clone();
                            let buf = std::path::PathBuf::from(&path);
                            if buf.is_dir() {
                                ui.picker_open_dir(path, cx);
                            } else {
                                ui.picker_select_file(&path, cx);
                            }
                        },
                    )
                    .into_any_element(),
                );
            }
        }
        let body = if picker.loading {
            col()
                .flex_1()
                .items_center()
                .justify_center()
                .child(icon("clock").size(px(22.)))
                .child(label("Opening folder…", 14., MUTED).mt(px(10.)))
                .into_any_element()
        } else if let Some(err) = picker.error.clone().or_else(|| {
            picker
                .listing
                .as_ref()
                .and_then(|listing| listing.error.clone())
        }) {
            col()
                .flex_1()
                .items_center()
                .justify_center()
                .px(px(30.))
                .child(label(err, 14., RED).text_center())
                .into_any_element()
        } else if rows.is_empty() {
            col()
                .flex_1()
                .items_center()
                .justify_center()
                .child(label("No matching folders or files", 14., MUTED))
                .into_any_element()
        } else {
            col()
                .id("picker-list")
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_y_scroll()
                .bg(rgb(WELL))
                .border_t_1()
                .border_b_1()
                .border_color(rgba(BORDER_SUBTLE))
                .px(px(10.))
                .py(px(6.))
                .gap(px(2.))
                .children(rows)
                .into_any_element()
        };

        let current = picker
            .listing
            .as_ref()
            .map(|listing| listing.path.clone())
            .unwrap_or_else(|| picker.path_text.clone());
        let hint = picker
            .selected_file
            .clone()
            .unwrap_or_else(|| current.clone());
        let can = self.s.picker.confirm_path().is_some();
        let label_text = self.picker_confirm_label();
        let footer = row()
            .flex_none()
            .h(px(66.))
            .px(px(20.))
            .gap(px(10.))
            .border_t_1()
            .border_color(rgba(BORDER_SUBTLE))
            .child(mono(hint, 12., SOFT).min_w_0().flex_1().truncate())
            .child(action(
                cx,
                "picker-cancel",
                secondary_button("Cancel"),
                |ui, window, cx| ui.close_modal(window, cx),
            ))
            .when(can, |d| {
                d.child(action(
                    cx,
                    "picker-confirm",
                    primary_button(label_text),
                    |ui, window, cx| ui.confirm_picker(window, cx),
                ))
            })
            .when(!can, |d| d.child(disabled_button(label_text)));

        modal_layer(
            col()
                .w(px(780.))
                .max_w(relative(0.94))
                .h(px(560.))
                .max_h(relative(0.88))
                .rounded(px(12.))
                .bg(rgb(CARD))
                .border_1()
                .border_color(rgba(BORDER_STRONG))
                .overflow_hidden()
                .occlude()
                .child(header)
                .child(bar)
                .child(body)
                .child(footer),
        )
    }
}

#[cfg(test)]
#[::core::prelude::v1::test]
fn only_measured_runs_offer_resume_on_stop() {
    use crate::optimizer::Mode;
    for close in [true, false] {
        for mode in [Mode::Plan, Mode::Instant, Mode::Run] {
            assert_eq!(
                stop_message(mode, close).contains("resume"),
                mode == Mode::Run
            );
        }
    }
}

#[cfg(test)]
#[::core::prelude::v1::test]
fn sidebar_keeps_model_family_and_ending() {
    assert_eq!(short_model("Qwen4.basalt"), "Qwen4");
    let name = short_model("DeepSeek-V4.1-Flash-1017-STQ-1.75bpw-Q8Trunk.basalt");
    assert_eq!(name, "DeepSeek-V4.1…Q8Trunk");
    assert_eq!(trial_status("SKIP_PRED"), "Skipped");
    assert_eq!(fmt_speed(1234.5), "1,234.5 t/s");
    assert_eq!(fmt_ms(1234.56), "1,234.6 ms");
    assert_eq!(fmt_fixed(123456.789, 2), "123,456.79");
    assert_eq!(fmt_fixed(0.5, 2), "0.50");
}
