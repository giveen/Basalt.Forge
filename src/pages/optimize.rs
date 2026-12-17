use crate::app::{Forge, window_is_narrow};
use crate::optimizer::{Ceiling, Goal, KvFloor, Mode};
use crate::picker::PickerMode;
use crate::settings::format_size;
use crate::state::Page;
use crate::theme::*;
use gpui::prelude::*;
use gpui::*;

fn goal_chip(cx: &Context<Forge>, index: usize, goal: Goal, selected: bool) -> Stateful<Div> {
    let chip = col()
        .w(px(160.))
        .flex_none()
        .gap(px(2.))
        .p(px(10.))
        .rounded(px(8.))
        .bg(rgb(if selected { 0x2b211b } else { FIELD }))
        .border_1()
        .border_color(rgb(if selected { ACCENT } else { 0x2d3036 }))
        .hover(|d| d.border_color(rgb(if selected { ACCENT } else { 0x4a4d55 })))
        .child(
            label(goal.label(), 13.5, if selected { FG } else { SOFT }).font_family("BasaltMedium"),
        )
        .child(label(goal.hint(), 11.5, MUTED).line_height(px(16.)));
    action(cx, ("goal", index), chip, move |ui, _, cx| {
        ui.set_form_goal(goal, cx);
    })
}

fn mode_chip(cx: &Context<Forge>, index: usize, mode: Mode, selected: bool) -> Stateful<Div> {
    let hint = match mode {
        Mode::Instant => "Probe the machine and write a fitting config. No benchmarks.",
        Mode::Plan => "Show the factors and planned trial set. No GPU runs.",
        Mode::Run => "Benchmark a designed set of configs and save the best profile.",
    };
    let chip = col()
        .w(px(184.))
        .flex_none()
        .gap(px(3.))
        .p(px(11.))
        .rounded(px(8.))
        .bg(rgb(if selected { 0x2b211b } else { FIELD }))
        .border_1()
        .border_color(rgb(if selected { ACCENT } else { 0x2d3036 }))
        .hover(|d| d.border_color(rgb(if selected { ACCENT } else { 0x4a4d55 })))
        .child(
            label(mode.label(), 13.5, if selected { FG } else { SOFT }).font_family("BasaltMedium"),
        )
        .child(label(hint, 11.5, MUTED).line_height(px(16.)));
    action(cx, ("mode", index), chip, move |ui, _, cx| {
        ui.set_form_mode(mode, cx);
    })
}

fn choice_chip(
    cx: &Context<Forge>,
    id: impl Into<ElementId>,
    title: String,
    selected: bool,
    handler: impl Fn(&mut Forge, &mut Context<Forge>) + 'static,
) -> Stateful<Div> {
    let chip = row()
        .h(px(30.))
        .px(px(10.))
        .rounded(px(7.))
        .bg(rgb(if selected { 0x2b211b } else { FIELD }))
        .border_1()
        .border_color(rgb(if selected { ACCENT } else { 0x2d3036 }))
        .text_color(rgb(if selected { FG } else { SOFT }))
        .text_size(px(12.5))
        .child(title);
    action(cx, id, chip, move |ui, _, cx| handler(ui, cx))
}

fn checkbox_row(
    cx: &Context<Forge>,
    index: usize,
    title: &'static str,
    checked: bool,
    handler: impl Fn(&mut Forge, &mut Context<Forge>) + 'static,
) -> Stateful<Div> {
    let face = row()
        .gap(px(9.))
        .h(px(32.))
        .px(px(4.))
        .child(
            row()
                .size(px(17.))
                .justify_center()
                .rounded(px(4.))
                .bg(rgb(if checked { ACCENT } else { FIELD }))
                .border_1()
                .border_color(rgb(if checked { ACCENT } else { 0x3a3d44 }))
                .when(checked, |d| {
                    d.child(icon("check").size(px(12.)).text_color(rgb(0x111111)))
                }),
        )
        .child(label(title, 13.5, if checked { FG } else { SOFT }));
    action(cx, ("check", index), face, move |ui, _, cx| handler(ui, cx))
}

fn field_pair(
    label1: &'static str,
    key1: &'static str,
    label2: &'static str,
    key2: &'static str,
    forge: &Forge,
) -> Div {
    row()
        .items_start()
        .gap(px(12.))
        .w_full()
        .child(
            col()
                .flex_1()
                .min_w_0()
                .gap(px(4.))
                .child(label(label1, 12.5, SOFT))
                .child(forge.field(key1)),
        )
        .child(
            col()
                .flex_1()
                .min_w_0()
                .gap(px(4.))
                .child(label(label2, 12.5, SOFT))
                .child(forge.field(key2)),
        )
}

fn summary_row(name: &'static str, value: impl Into<SharedString>, color: u32) -> Div {
    row()
        .items_start()
        .w_full()
        .justify_between()
        .gap(px(12.))
        .py(px(6.))
        .border_b_1()
        .border_color(rgba(0xffffff0a))
        .child(label(name, 12.5, MUTED).flex_none())
        .child(label(value, 12.5, color).min_w_0().truncate().text_right())
}

impl Forge {
    pub fn optimize_page(&self, width: Pixels, cx: &Context<Self>) -> Div {
        let s = &self.s;
        let form = &s.form;
        let selected = self.selected_model();
        let model_title = selected
            .as_ref()
            .map(|m| format!("{} · {}", m.name, format_size(m.size)))
            .unwrap_or_else(|| "Choose a model pack and goal.".into());
        let right = self
            .s
            .report
            .as_ref()
            .filter(|r| crate::install::report_matches(r, &s.settings.root, &s.settings.python))
            .map(|r| {
                status_pill(
                    if r.live_ready {
                        "INSTALL READY"
                    } else {
                        "NO BENCH TOOL"
                    },
                    if r.live_ready { GREEN } else { AMBER },
                )
                .into_any_element()
            });
        let header = self.page_header("Optimize a profile", model_title, right);
        let narrow = window_is_narrow(width);

        // Model card
        let mut model_panel = panel();
        model_panel = model_panel
            .child(section_title("Model pack", "The .basalt pack to tune."))
            .child(
                row()
                    .gap(px(8.))
                    .w_full()
                    .flex_wrap()
                    .child(action(
                        cx,
                        "model-browse",
                        secondary_button("Browse for .basalt"),
                        |ui, window, cx| ui.open_picker(PickerMode::Model, window, cx),
                    ))
                    .child(action(
                        cx,
                        "model-models-dir",
                        secondary_button("Models folder"),
                        |ui, window, cx| ui.open_picker(PickerMode::ModelsFolder, window, cx),
                    ))
                    .child(action(
                        cx,
                        "model-rescan",
                        secondary_button("Rescan"),
                        |ui, _, cx| ui.discover_models(cx),
                    )),
            );
        if !s.settings.models_dir.is_empty() {
            model_panel = model_panel.child(
                label(
                    format!("Models folder: {}", s.settings.models_dir),
                    11.5,
                    MUTED,
                )
                .font_family("Geist Mono")
                .truncate(),
            );
        }
        if let Some(model) = &selected {
            model_panel = model_panel.child(
                row()
                    .w_full()
                    .gap(px(10.))
                    .p(px(10.))
                    .rounded(px(8.))
                    .bg(rgb(0x1b2420))
                    .border_1()
                    .border_color(rgb(0x2d4a3b))
                    .child(icon("check").size(px(16.)).text_color(rgb(GREEN)))
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(1.))
                            .child(
                                label(model.name.clone(), 13.5, FG)
                                    .font_family("BasaltMedium")
                                    .truncate(),
                            )
                            .child(
                                label(model.path.clone(), 11.5, MUTED)
                                    .font_family("Geist Mono")
                                    .truncate(),
                            ),
                    )
                    .child(label(format_size(model.size), 12., SOFT)),
            );
        } else {
            model_panel = model_panel.child(label(
                "No model pack selected yet. Pick one below or browse for a .basalt file.",
                13.,
                MUTED,
            ));
        }
        if !s.models.is_empty() {
            model_panel = model_panel.child(
                col()
                    .gap(px(6.))
                    .child(label(
                        format!("Found for this install ({})", s.models.len()),
                        12.,
                        MUTED,
                    ))
                    .child(
                        col()
                            .id("models-list")
                            .w_full()
                            .max_h(px(184.))
                            .overflow_y_scroll()
                            .gap(px(2.))
                            .children(s.models.iter().enumerate().map(|(i, model)| {
                                let is_selected = s.settings.model_path == model.path;
                                let path = model.path.clone();
                                let face = row()
                                    .flex_none()
                                    .w_full()
                                    .gap(px(9.))
                                    .px(px(9.))
                                    .h(px(38.))
                                    .rounded(px(7.))
                                    .when(is_selected, |d| d.bg(rgb(0x1b2420)))
                                    .hover(|d| d.bg(rgb(HOVER)))
                                    .child(
                                        icon(if is_selected { "check" } else { "file" })
                                            .size(px(15.))
                                            .text_color(rgb(if is_selected {
                                                GREEN
                                            } else {
                                                0x74777e
                                            })),
                                    )
                                    .child(
                                        col()
                                            .flex_1()
                                            .min_w_0()
                                            .child(label(model.name.clone(), 13.5, FG).truncate())
                                            .child(label(model.dir.clone(), 11., MUTED).truncate()),
                                    )
                                    .child(label(format_size(model.size), 11.5, SOFT));
                                action(cx, ("model-pick", i), face, move |ui, window, cx| {
                                    ui.select_model(&path, window, cx);
                                })
                            })),
                    ),
            );
        } else {
            model_panel = model_panel.child(label(
                format!(
                    "No .basalt packs found in {}. Set a models folder in Settings, put a pack in a models folder, or browse for one.",
                    if s.settings.root.is_empty() { "the install" } else { &s.settings.root }
                ),
                12.5,
                MUTED,
            ));
        }

        // Goal card
        let goal_panel = panel()
            .child(section_title("Goal", "What the profile should be best at."))
            .child(
                row().w_full().flex_wrap().gap(px(8.)).children(
                    Goal::ALL
                        .iter()
                        .enumerate()
                        .map(|(i, goal)| goal_chip(cx, i, *goal, form.goal == *goal)),
                ),
            );

        // Mode and depth
        let mode_panel = panel()
            .child(section_title("Mode", "How much work Forge should do."))
            .child(
                row().w_full().flex_wrap().gap(px(8.)).children(
                    [Mode::Instant, Mode::Plan, Mode::Run]
                        .iter()
                        .enumerate()
                        .map(|(i, mode)| mode_chip(cx, i, *mode, form.mode == *mode)),
                ),
            )
            .child(
                col()
                    .gap(px(6.))
                    .child(label("Depth for a live run", 12.5, SOFT))
                    .child(
                        row()
                            .gap(px(8.))
                            .child(choice_chip(
                                cx,
                                "depth-quick",
                                "Quick".into(),
                                !form.full,
                                |ui, cx| {
                                    ui.s.form.full = false;
                                    cx.notify();
                                },
                            ))
                            .child(choice_chip(
                                cx,
                                "depth-full",
                                "Full".into(),
                                form.full,
                                |ui, cx| {
                                    ui.s.form.full = true;
                                    cx.notify();
                                },
                            ))
                            .child(label(
                                if form.full {
                                    "3 repetitions plus a confirmation run. Slower."
                                } else {
                                    "1 repetition and fewer levels. Faster."
                                },
                                12.5,
                                MUTED,
                            )),
                    ),
            );

        // Advanced card
        let mut advanced = panel().child(action(
            cx,
            "advanced-toggle",
            row()
                .w_full()
                .gap(px(8.))
                .child(icon("sliders").size(px(16.)))
                .child(
                    label("Advanced options", 15.5, FG)
                        .font_family("BasaltSemibold")
                        .flex_1(),
                )
                .child(label(
                    if s.advanced_open { "Hide" } else { "Show" },
                    12.5,
                    ACCENT,
                )),
            |ui, _, cx| ui.toggle_bool("advanced", cx),
        ));
        if s.advanced_open {
            let inner = col()
                .w_full()
                .gap(px(12.))
                .pt(px(4.))
                .child(field_pair(
                    "Max context cap",
                    "max-ctx",
                    "Parallel streams",
                    "parallel",
                    self,
                ))
                .child(field_pair(
                    "Target decode rate",
                    "target-tps",
                    "Target prefill rate",
                    "target-pp-tps",
                    self,
                ))
                .child(field_pair(
                    "Target context",
                    "target-ctx",
                    "Minimum stream rate",
                    "min-stream-tps",
                    self,
                ))
                .child(field_pair(
                    "Minimum decode rate",
                    "min-tgs",
                    "Iterate passes",
                    "iterate",
                    self,
                ))
                .child(field_pair("Repetitions", "reps", "Levels", "levels", self))
                .child(field_pair(
                    "Maximum runs",
                    "max-runs",
                    "Timeout (seconds)",
                    "timeout",
                    self,
                ))
                .child(
                    col()
                        .gap(px(6.))
                        .child(label("KV precision floor", 12.5, SOFT))
                        .child(row().flex_wrap().gap(px(6.)).children(
                            KvFloor::ALL.iter().enumerate().map(|(i, kv)| {
                                choice_chip(
                                    cx,
                                    ("kv", i),
                                    kv.label().into(),
                                    form.min_kv == *kv,
                                    move |ui, cx| ui.set_min_kv(*kv, cx),
                                )
                            }),
                        )),
                )
                .child(
                    col()
                        .gap(px(6.))
                        .child(label("Context ceiling probe", 12.5, SOFT))
                        .child(
                            row()
                                .gap(px(6.))
                                .child(choice_chip(
                                    cx,
                                    "ceil-default",
                                    "Default".into(),
                                    form.ceiling == Ceiling::Default,
                                    |ui, cx| ui.set_ceiling(Ceiling::Default, cx),
                                ))
                                .child(choice_chip(
                                    cx,
                                    "ceil-on",
                                    "On".into(),
                                    form.ceiling == Ceiling::On,
                                    |ui, cx| ui.set_ceiling(Ceiling::On, cx),
                                ))
                                .child(choice_chip(
                                    cx,
                                    "ceil-off",
                                    "Off".into(),
                                    form.ceiling == Ceiling::Off,
                                    |ui, cx| ui.set_ceiling(Ceiling::Off, cx),
                                )),
                        ),
                )
                .child(
                    row()
                        .flex_wrap()
                        .gap_x(px(18.))
                        .gap_y(px(4.))
                        .w_full()
                        .child(checkbox_row(
                            cx,
                            0,
                            "Morris screening",
                            form.screen,
                            |ui, cx| ui.toggle_bool("screen", cx),
                        ))
                        .child(checkbox_row(
                            cx,
                            1,
                            "Confirm optimum",
                            form.confirm,
                            |ui, cx| ui.toggle_bool("confirm", cx),
                        ))
                        .child(checkbox_row(
                            cx,
                            2,
                            "Exhaustive sweep",
                            form.exhaustive,
                            |ui, cx| ui.toggle_bool("exhaustive", cx),
                        ))
                        .child(checkbox_row(
                            cx,
                            3,
                            "Include experimental",
                            form.include_experimental,
                            |ui, cx| ui.toggle_bool("experimental", cx),
                        ))
                        .child(checkbox_row(
                            cx,
                            4,
                            "Allow lossy settings",
                            form.allow_lossy,
                            |ui, cx| ui.toggle_bool("lossy", cx),
                        ))
                        .child(checkbox_row(
                            cx,
                            5,
                            "Skip fit pruning",
                            form.no_fit_prune,
                            |ui, cx| ui.toggle_bool("noprune", cx),
                        )),
                )
                .child(
                    col()
                        .gap(px(5.))
                        .child(label("Pins (one NAME=VALUE per line)", 12.5, SOFT))
                        .child(self.field("pins"))
                        .child(label(
                            "Pin one settings key to a fixed value, for example kv=int8.",
                            12.,
                            MUTED,
                        )),
                )
                .child(
                    col()
                        .gap(px(5.))
                        .child(label(
                            "Factor overrides (one NAME=v1,v2 per line)",
                            12.5,
                            SOFT,
                        ))
                        .child(self.field("factors"))
                        .child(label(
                            "Override a factor grid, for example kv=fp16,int8.",
                            12.,
                            MUTED,
                        )),
                );
            advanced = advanced.child(inner);
        }

        // Output folder
        let output_panel = panel()
            .child(section_title(
                "Output folder",
                "Each run gets its own folder with the config, report and logs.",
            ))
            .child(
                row()
                    .gap(px(8.))
                    .w_full()
                    .child(
                        div().flex_1().min_w_0().child(
                            mono(s.settings.runs_dir.clone(), 12., SOFT)
                                .min_w_0()
                                .truncate(),
                        ),
                    )
                    .child(action(
                        cx,
                        "output-browse",
                        secondary_button("Browse"),
                        |ui, window, cx| ui.open_picker(PickerMode::OutputFolder, window, cx),
                    )),
            );
        let _ = output_panel;

        // Summary card with validation
        let blocker = if s.report.as_ref().is_none_or(|r| {
            !crate::install::report_matches(r, &s.settings.root, &s.settings.python)
        }) {
            Some("Check the Basalt install in Settings.".to_string())
        } else if selected.is_none() {
            Some("Choose a model pack.".to_string())
        } else if let Err(err) = crate::optimizer::validate_options(form) {
            Some(err)
        } else if form.mode == Mode::Run && !s.report.as_ref().is_some_and(|r| r.live_ready) {
            Some(
                "Live runs need bin/basalt-bench. Use Instant profile or Preview plan.".to_string(),
            )
        } else {
            None
        };
        let primary_label = match form.mode {
            Mode::Instant => "Generate instant profile",
            Mode::Plan => "Preview plan",
            Mode::Run => "Run optimizer",
        };
        let install_line = s
            .report
            .as_ref()
            .filter(|r| crate::install::report_matches(r, &s.settings.root, &s.settings.python))
            .map(|r| {
                r.root
                    .file_name()
                    .map(|v| v.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "Basalt".into())
            })
            .unwrap_or_else(|| "Not checked".into());
        let model_line = selected
            .as_ref()
            .map(|m| m.name.clone())
            .unwrap_or_else(|| "Not chosen".into());
        let hardware_line = s
            .report
            .as_ref()
            .map(|r| r.doctor_summary.clone())
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| "Not checked".into());
        let mut summary = panel();
        summary = summary
            .child(label("Run summary", 15.5, FG).font_family("BasaltSemibold"))
            .child(
                col()
                    .w_full()
                    .child(summary_row(
                        "Install",
                        install_line,
                        if s.report.as_ref().is_some_and(|r| {
                            crate::install::report_matches(r, &s.settings.root, &s.settings.python)
                        }) {
                            GREEN
                        } else {
                            AMBER
                        },
                    ))
                    .child(summary_row("Model", model_line, FG))
                    .child(summary_row("Goal", form.goal.label(), FG))
                    .child(summary_row("Mode", form.mode.label(), FG))
                    .child(summary_row(
                        "Depth",
                        if form.mode == Mode::Run {
                            if form.full { "Full" } else { "Quick" }
                        } else {
                            "—"
                        },
                        FG,
                    ))
                    .child(
                        col()
                            .w_full()
                            .gap(px(2.))
                            .py(px(6.))
                            .border_b_1()
                            .border_color(rgba(0xffffff0a))
                            .child(label("Machine", 12.5, MUTED))
                            .child(label(hardware_line, 12., SOFT).w_full().min_w_0()),
                    ),
            )
            .child(col().gap(px(4.)).child(label(
                match form.mode {
                    Mode::Instant => "Uses the hardware probe and fit check. No benchmarks run.",
                    Mode::Plan => "Runs the system probe and builds the plan. No benchmarks run.",
                    Mode::Run => "Runs benchmarks on the GPU. This can take a long time.",
                },
                12.5,
                MUTED,
            )));
        if let Some(blocker) = blocker {
            summary = summary
                .child(label(blocker, 12.5, RED))
                .child(disabled_button(primary_label));
        } else {
            summary = summary.child(action(
                cx,
                "optimize-start",
                primary_button(primary_label).w_full(),
                |ui, window, cx| ui.request_run(window, cx),
            ));
        }
        summary = summary.child(
            row()
                .w_full()
                .justify_between()
                .gap(px(8.))
                .child(action(
                    cx,
                    "summary-settings",
                    label("Install settings", 12.5, SECOND)
                        .border_b_1()
                        .border_color(rgb(0x343e48)),
                    |ui, window, cx| ui.navigate(Page::Settings, window, cx),
                ))
                .child(label("built-in optimizer · PR #2756", 11.5, MUTED)),
        );

        let main_col = col()
            .flex_1()
            .min_w_0()
            .gap(px(14.))
            .child(model_panel)
            .child(goal_panel)
            .child(mode_panel)
            .child(advanced)
            .child(output_panel);
        let side_col = col().w(px(300.)).flex_none().gap(px(12.)).child(summary);
        let content = if narrow {
            col()
                .w_full()
                .gap(px(14.))
                .child(main_col)
                .child(side_col.w_full())
        } else {
            row()
                .items_start()
                .w_full()
                .gap(px(18.))
                .child(main_col)
                .child(side_col)
        };
        self.page_scroll(
            "optimize-scroll",
            width,
            col().w_full().child(header).child(content),
        )
    }
}
