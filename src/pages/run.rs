use crate::app::Forge;
use crate::optimizer::Mode;
use crate::theme::*;
use gpui::prelude::*;
use gpui::*;

pub(super) fn fmt_duration(secs: u64) -> String {
    if secs >= 3600 {
        format!("{}:{:02}:{:02}", secs / 3600, (secs % 3600) / 60, secs % 60)
    } else {
        format!("{}:{:02}", secs / 60, secs % 60)
    }
}

pub(super) fn fmt_ctx(tokens: u64) -> String {
    crate::settings::grouped_number(tokens)
}

pub(super) fn fmt_ttft(ms: Option<f64>) -> String {
    match ms {
        Some(value) if value > 0.0 => super::fmt_ms(value),
        _ => "—".into(),
    }
}

fn stat_card(title: &'static str, value: String, hint: &'static str) -> Div {
    panel()
        .flex_1()
        .min_w(px(140.))
        .gap(px(2.))
        .p(px(14.))
        .child(label(title, 11.5, MUTED))
        .child(mono(value, 20., FG))
        .child(label(hint, 11., MUTED).w_full().min_w_0())
}

impl Forge {
    pub fn run_page(&self, width: Pixels, cx: &Context<Self>) -> Div {
        let Some(run) = &self.s.active_run else {
            return self.page_scroll(
                "run-scroll",
                width,
                col()
                    .w_full()
                    .child(self.page_header("Current run", "No run is active.".into(), None))
                    .child(panel().child(action(
                        cx,
                        "run-back-optimize",
                        primary_button("Go to Optimize"),
                        |ui, window, cx| ui.navigate(crate::state::Page::Optimize, window, cx),
                    ))),
            );
        };
        let elapsed = run.started.elapsed().as_secs();
        let previous = self
            .s
            .recent
            .iter()
            .find(|r| r.id == run.id)
            .map_or(0, |r| r.previous_secs);
        let model_name = run
            .request
            .model_path()
            .file_name()
            .map(|v| v.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Model".into());
        let model_name = crate::models::display_name(&model_name);
        let goal = crate::optimizer::Goal::ALL
            .iter()
            .find(|g| g.value() == run.request.goal)
            .map_or(run.request.goal.as_str(), |g| g.label());
        let detail = format!(
            "{model_name} · {} · {} · {}",
            goal,
            run.request.mode.label(),
            fmt_duration(elapsed)
        );
        let header = self.page_header(
            match run.request.mode {
                Mode::Plan => "Preparing preview",
                Mode::Instant => "Preparing instant profile",
                Mode::Run => "Running optimizer",
            },
            detail,
            Some(
                action(
                    cx,
                    "run-stop",
                    danger_button(if run.request.mode == crate::optimizer::Mode::Plan {
                        "Cancel preview"
                    } else {
                        "Stop run"
                    }),
                    |ui, window, cx| ui.ask_stop(window, cx),
                )
                .into_any_element(),
            ),
        );

        let trial_count = run.live_trials.len();
        let show_ttft = run
            .live_trials
            .iter()
            .any(|t| t.ttft_ms.is_some_and(|ms| ms > 0.));
        let server = crate::optimizer::metric_key(&run.request.goal) == "agg_tps";
        let mut best_tg = 0.0_f64;
        let mut best_pp = 0.0_f64;
        let mut max_ctx = 0_u64;
        let mut best_total = 0.0_f64;
        let mut best_tg_warn = false;
        let mut best_pp_warn = false;
        let mut max_ctx_warn = false;
        let mut best_total_warn = false;
        for trial in run.live_trials.iter().filter(|t| t.status == "OK") {
            if trial.tg > best_tg {
                best_tg = trial.tg;
                best_tg_warn = trial.anomalies;
            }
            if trial.pp > best_pp {
                best_pp = trial.pp;
                best_pp_warn = trial.anomalies;
            }
            if trial.ctx > max_ctx {
                max_ctx = trial.ctx;
                max_ctx_warn = trial.anomalies;
            }
            let total = trial.aggregate.unwrap_or(0.0);
            if total > best_total {
                best_total = total;
                best_total_warn = trial.anomalies;
            }
        }
        let stats = row()
            .w_full()
            .flex_wrap()
            .gap(px(10.))
            .child(if previous > 0 {
                stat_card(
                    "Total elapsed",
                    fmt_duration(previous.saturating_add(elapsed)),
                    "Excludes pauses",
                )
            } else {
                stat_card("Elapsed", fmt_duration(elapsed), "Wall clock")
            })
            .child(stat_card(
                "Trials",
                trial_count.to_string(),
                "Started so far",
            ))
            .child(stat_card(
                if server {
                    "Best stream median"
                } else {
                    "Best decode"
                },
                if best_tg > 0.0 {
                    super::fmt_speed(best_tg)
                } else {
                    "—".into()
                },
                if best_tg_warn {
                    "Best trial has a warning"
                } else {
                    "From passing trials"
                },
            ))
            .child(stat_card(
                if server { "Best total" } else { "Best prefill" },
                if server && best_total > 0. {
                    super::fmt_speed(best_total)
                } else if !server && best_pp > 0.0 {
                    super::fmt_speed(best_pp)
                } else {
                    "—".into()
                },
                if server {
                    if best_total_warn {
                        "Best trial has a warning"
                    } else {
                        "From passing trials"
                    }
                } else if best_pp_warn {
                    "Best trial has a warning"
                } else {
                    "From passing trials"
                },
            ))
            .child(stat_card(
                "Max context",
                if max_ctx > 0 {
                    fmt_ctx(max_ctx)
                } else {
                    "—".into()
                },
                if max_ctx_warn {
                    "Best trial has a warning"
                } else {
                    "Largest passing context setting"
                },
            ));

        let replaced: std::collections::HashMap<String, String> = run
            .live_trials
            .iter()
            .filter_map(|trial| super::result::retry_link(trial.retry.as_deref()?))
            .collect();
        let mut trials_panel = panel().when(run.request.mode == Mode::Run, |d| {
            d.child(section_title("Trials", "Latest results appear first."))
        });
        if let Some(line) = run
            .log
            .last()
            .filter(|line| line.err && line.text.starts_with("GPU comparison "))
        {
            trials_panel = trials_panel.child(label(line.text.clone(), 13.5, SOFT).w_full());
        }
        if run.live_trials.is_empty() {
            trials_panel = trials_panel.child(
                row()
                    .gap(px(10.))
                    .py(px(6.))
                    .child(icon("clock").size(px(16.)).text_color(rgb(SECOND)))
                    .child(label(
                        if run.request.mode == Mode::Instant {
                            "Probing the machine and writing the instant profile…"
                        } else if run.request.mode == Mode::Plan {
                            "Probing the machine and building the plan…"
                        } else {
                            "Checking hardware and choosing settings. The first trial can take a while to load and benchmark."
                        },
                        13.5,
                        SOFT,
                    )),
            );
        } else {
            let mut table = col().w_full().gap(px(0.));
            table = table.child(
                row()
                    .flex_none()
                    .w_full()
                    .h(px(28.))
                    .px(px(6.))
                    .border_b_1()
                    .border_color(rgba(BORDER))
                    .child(label("Trial", 11.5, MUTED).w(px(66.)))
                    .child(label("Status", 11.5, MUTED).w(px(150.)).flex_none())
                    .child(
                        label(if server { "Per stream" } else { "Decode" }, 11.5, MUTED)
                            .w(px(110.)),
                    )
                    .child(label(if server { "Total" } else { "Prefill" }, 11.5, MUTED).w(px(110.)))
                    .when(show_ttft, |d| {
                        d.child(label("TTFT", 11.5, MUTED).w(px(90.)))
                    })
                    .child(label("Context", 11.5, MUTED).w(px(96.)))
                    .child(label("Time", 11.5, MUTED).flex_1()),
            );
            for trial in run.live_trials.iter().rev() {
                let color = if trial.status == "OK" { GREEN } else { AMBER };
                table = table.child(
                    row()
                        .flex_none()
                        .w_full()
                        .h(px(31.))
                        .px(px(6.))
                        .border_b_1()
                        .border_color(rgba(DIVIDER))
                        .child(mono(trial.id.clone(), 12., FG).w(px(66.)))
                        .child(
                            row()
                                .w(px(150.))
                                .pr(px(6.))
                                .flex_none()
                                .gap(px(5.))
                                .child(status_badge(
                                    super::trial_status(&trial.status).to_owned(),
                                    color,
                                ))
                                .when(trial.earlier, |d| d.child(label("Earlier", 10.5, SOFT))),
                        )
                        .child(
                            mono(
                                if trial.status != "OK"
                                    && !(trial.status == "RUNNING" && trial.tg > 0.)
                                {
                                    "—".into()
                                } else {
                                    super::fmt_speed(trial.tg)
                                },
                                12.,
                                FG,
                            )
                            .w(px(110.)),
                        )
                        .child(
                            mono(
                                if server {
                                    trial
                                        .aggregate
                                        .filter(|_| trial.status == "OK")
                                        .map_or_else(|| "—".into(), super::fmt_speed)
                                } else if trial.pp > 0. {
                                    super::fmt_speed(trial.pp)
                                } else {
                                    "—".into()
                                },
                                12.,
                                SOFT,
                            )
                            .w(px(110.)),
                        )
                        .when(show_ttft, |d| {
                            d.child(mono(fmt_ttft(trial.ttft_ms), 12., SOFT).w(px(90.)))
                        })
                        .child(mono(fmt_ctx(trial.ctx), 12., SOFT).w(px(96.)))
                        .child(
                            mono(
                                if trial.status == "RUNNING" {
                                    trial.started_at.map_or("—".into(), |started| {
                                        format!(
                                            "{}s",
                                            trial.elapsed.max(started.elapsed().as_secs())
                                        )
                                    })
                                } else {
                                    format!("{}s", trial.elapsed)
                                },
                                12.,
                                MUTED,
                            )
                            .flex_1(),
                        ),
                );
                if let Some(new_id) = replaced.get(&trial.id) {
                    table = table.child(
                        label(format!("{} · Replaced by {new_id}.", trial.id), 12., SOFT)
                            .px(px(6.)),
                    );
                }
                if let Some(reason) = &trial.retry {
                    let text = super::result::retry_note(reason).unwrap_or_else(|| reason.clone());
                    table = table.child(
                        label(format!("{} · {text}", trial.id), 12., SOFT)
                            .w_full()
                            .px(px(6.)),
                    );
                }
                if trial.anomalies {
                    table = table.child(
                        label(format!("{} · Measurement warning", trial.id), 12., AMBER)
                            .w_full()
                            .px(px(6.)),
                    );
                }
                if let Some(error) = &trial.error {
                    let copied = error.clone();
                    table = table.child(
                        row()
                            .w_full()
                            .items_center()
                            .gap(px(8.))
                            .px(px(6.))
                            .child(
                                label(
                                    format!(
                                        "{} · {}",
                                        trial.id,
                                        super::result::readable_error(error)
                                    ),
                                    12.,
                                    AMBER,
                                )
                                .flex_1()
                                .min_w_0(),
                            )
                            .child(action(
                                cx,
                                SharedString::from(format!("live-trial-error-copy-{}", trial.id)),
                                secondary_button("Copy error").flex_none(),
                                move |ui, _, cx| ui.copy_text(copied.clone(), "Error copied.", cx),
                            )),
                    );
                }
            }
            trials_panel = trials_panel.child(
                col()
                    .id("run-trials")
                    .w_full()
                    .flex_none()
                    .overflow_x_scroll()
                    .rounded(px(8.))
                    .bg(rgb(WELL))
                    .border_1()
                    .border_color(rgba(BORDER_SUBTLE))
                    .child(div().w_full().min_w(px(710.)).child(table)),
            );
        }

        let mut log_panel = panel().child(action(
            cx,
            "live-log-toggle",
            row()
                .w_full()
                .justify_between()
                .child(section_title(
                    "Optimizer log",
                    "The full log is saved in the run folder.",
                ))
                .child(label(
                    if self.s.show_log {
                        "Hide output"
                    } else {
                        "Show output"
                    },
                    13.,
                    SOFT,
                )),
            |ui, _, cx| {
                ui.s.show_log = !ui.s.show_log;
                cx.notify();
            },
        ));
        if self.s.show_log {
            if run.log.is_empty() {
                log_panel = log_panel.child(label("Waiting for output…", 13., MUTED));
            } else {
                let log_lines = run.log.iter().rev().take(220).rev().map(|line| {
                    mono(
                        line.text.clone(),
                        11.5,
                        if line.err { 0xd9a49c } else { SECOND },
                    )
                    .w_full()
                    .min_w_0()
                });
                log_panel = log_panel.child(
                    col()
                        .id("run-log")
                        .w_full()
                        .max_h(px(300.))
                        .overflow_y_scroll()
                        .overflow_x_scroll()
                        .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
                        .gap(px(1.))
                        .p(px(10.))
                        .rounded(px(8.))
                        .bg(rgb(WELL))
                        .border_1()
                        .border_color(rgba(BORDER_SUBTLE))
                        .children(log_lines),
                );
            }
        }
        self.page_scroll(
            "run-scroll",
            width,
            col()
                .w_full()
                .gap(px(14.))
                .child(header)
                .when(run.request.mode == Mode::Run, |page| {
                    page.child(stats)
                        .child(super::throughput::live(&run.live_trials, server))
                })
                .child(trials_panel)
                .child(log_panel),
        )
    }
}
