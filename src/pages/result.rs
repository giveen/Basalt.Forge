use crate::app::{Forge, json_pretty};
use crate::optimizer::{Mode, context_of, metric_key, rate_of, saved_pick, select_picks};
use crate::state::Page;
use crate::theme::*;
use gpui::prelude::*;
use gpui::*;
use serde_json::Value;

fn compact_value(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Bool(b) => {
            if *b {
                "on".into()
            } else {
                "off".into()
            }
        }
        Value::Null => "—".into(),
        other => other.to_string(),
    }
}

fn config_brief(trial: &Value) -> String {
    let Some(cfg) = trial.get("config").and_then(|v| v.as_object()) else {
        return String::new();
    };
    let keys = [
        "kv",
        "max_context",
        "gpu_topology",
        "gpu_share",
        "max_running",
        "resident_budget_gib",
        "kv_pool",
        "draft_experts",
    ];
    let mut parts = Vec::new();
    for key in keys {
        if let Some(value) = cfg.get(key) {
            parts.push(format!("{key}={}", compact_value(value)));
        }
    }
    if parts.is_empty() {
        cfg.iter()
            .take(4)
            .map(|(k, v)| format!("{k}={}", compact_value(v)))
            .collect::<Vec<_>>()
            .join(" · ")
    } else {
        parts.join(" · ")
    }
}

fn config_json_block(value: &Value, max_h: f32, id: impl Into<ElementId>) -> Div {
    col()
        .w_full()
        .min_w_0()
        .rounded(px(8.))
        .bg(rgb(0x111315))
        .border_1()
        .border_color(rgb(0x25282d))
        .child(
            col()
                .id(id)
                .w_full()
                .max_h(px(max_h))
                .overflow_y_scroll()
                .p(px(12.))
                .child(
                    label(json_pretty(value), 11.5, 0xc6ccd2)
                        .font_family("Geist Mono")
                        .line_height(px(17.))
                        .w_full()
                        .min_w_0(),
                ),
        )
}

fn hardware_lines(probe: &Value) -> Vec<String> {
    let hw = &probe["hardware"];
    let pack = &probe["pack"];
    if hw.is_null() && pack.is_null() {
        return Vec::new();
    }
    let mut lines = Vec::new();
    let model = pack["model"]
        .as_str()
        .or_else(|| pack["arch"].as_str())
        .unwrap_or("");
    let quant = pack["quant"].as_str().unwrap_or("");
    if !model.is_empty() || !quant.is_empty() {
        let ctx = pack["context_length"].as_u64().unwrap_or(0);
        lines.push(format!(
            "Model: {}{}{}",
            if model.is_empty() { "—" } else { model },
            if quant.is_empty() {
                String::new()
            } else {
                format!(" ({quant})")
            },
            if ctx > 0 {
                format!(" · {} context", crate::pages::run::fmt_ctx(ctx))
            } else {
                String::new()
            }
        ));
    }
    let cpu = hw["cpu_name"].as_str().unwrap_or("");
    let cores = hw["cpu_cores"].as_u64().unwrap_or(0);
    let ram = hw["ram_total_mib"].as_u64().unwrap_or(0);
    if !cpu.is_empty() || ram > 0 {
        lines.push(format!(
            "CPU: {}{} · RAM: {:.0} GB",
            if cpu.is_empty() { "CPU" } else { cpu },
            if cores > 0 {
                format!(" ({cores} cores)")
            } else {
                String::new()
            },
            ram as f64 / 1024.0
        ));
    }
    if let Some(gpus) = hw["gpus"].as_array() {
        for gpu in gpus {
            let name = gpu["name"].as_str().unwrap_or("GPU");
            let mib = gpu["vram_mib"].as_u64().unwrap_or(0);
            let idx = gpu["index"].as_u64().unwrap_or(0);
            lines.push(format!(
                "GPU {idx}: {name}{}",
                if mib > 0 {
                    format!(" ({:.0} GB)", mib as f64 / 1024.0)
                } else {
                    String::new()
                }
            ));
        }
    }
    lines
}

fn baseline_lines(baseline: &Value) -> Vec<String> {
    if baseline.is_null() {
        return Vec::new();
    }
    let mut lines = Vec::new();
    let rows = baseline["total_rows_for_model"].as_u64().unwrap_or(0);
    let expected = baseline["expected_decode_tps"].as_f64().unwrap_or(0.0);
    if rows > 0 || expected > 0.0 {
        lines.push(format!(
            "{rows} community runs · expected decode {:.1} t/s",
            expected
        ));
    }
    if let Some(top) = baseline["top_matches"].as_array().and_then(|a| a.first()) {
        let submitter = top["submitter"].as_str().unwrap_or("Unknown");
        let gpu = top["gpu_summary"].as_str().unwrap_or("GPU");
        let quant = top["quant"].as_str().unwrap_or("");
        let kv = top["kv"].as_str().unwrap_or("");
        let decode = top["decode_tps"].as_f64().unwrap_or(0.0);
        let pp = top["prefill_16k_tps"].as_f64().unwrap_or(0.0);
        let sim = top["similarity"].as_f64().unwrap_or(0.0);
        lines.push(format!(
            "Nearest: {submitter} on {gpu} ({quant}, {kv}) · decode {decode:.1} t/s · prefill16k {pp:.1} t/s · {sim:.0}% match"
        ));
    }
    if lines.is_empty() {
        lines.push("No matching community baseline rows were found.".into());
    }
    lines
}

fn elapsed_text(res: &crate::artifacts::ResultData) -> Option<String> {
    let record = res.record.as_ref()?;
    let start = chrono::DateTime::parse_from_rfc3339(&record.created).ok()?;
    let end = chrono::DateTime::parse_from_rfc3339(&record.updated).ok()?;
    let secs = (end - start).num_seconds().max(0) as u64;
    Some(crate::pages::run::fmt_duration(secs))
}

fn summary_line(name: &'static str, value: String) -> Div {
    row()
        .w_full()
        .justify_between()
        .gap(px(10.))
        .py(px(6.))
        .border_b_1()
        .border_color(rgba(0xffffff0a))
        .child(label(name, 12.5, MUTED))
        .child(label(value, 13., FG).text_right())
}

fn row_cell(text: String, width: f32, color: u32, mono_font: bool) -> Div {
    let mut cell = if mono_font {
        mono(text, 12., color)
    } else {
        label(text, 12.5, color)
    };
    cell = cell.w(px(width)).flex_none().truncate();
    cell
}

impl Forge {
    fn trial_group(
        &self,
        group_index: usize,
        use_case: String,
        trials: Vec<Value>,
        cx: &Context<Self>,
    ) -> Div {
        let metric = metric_key(&use_case);
        let mut group = panel().child(section_title(
            format!("Goal: {use_case}"),
            "Trials recorded for this goal.",
        ));
        if trials.is_empty() {
            return group.child(label("No trials were recorded for this goal.", 13., MUTED));
        }
        let mut table = col().w_full().gap(px(0.));
        table = table.child(
            row()
                .w_full()
                .h(px(28.))
                .px(px(6.))
                .border_b_1()
                .border_color(rgb(LINE))
                .child(row_cell("Trial".into(), 64., MUTED, false))
                .child(row_cell("Status".into(), 96., MUTED, false))
                .child(row_cell(
                    if metric == "agg_tps" {
                        "Aggregate".into()
                    } else {
                        "Decode".into()
                    },
                    116.,
                    MUTED,
                    false,
                ))
                .child(row_cell("Prefill".into(), 104., MUTED, false))
                .child(row_cell("Context".into(), 86., MUTED, false))
                .child(row_cell("Time".into(), 68., MUTED, false))
                .child(label("Config", 11.5, MUTED).flex_1()),
        );
        for (row_index, trial) in trials.iter().enumerate() {
            let id = trial["trial_id"].as_str().unwrap_or("—").to_string();
            let status = trial["status"].as_str().unwrap_or("—").to_string();
            let status_color = if status == "OK" { GREEN } else { AMBER };
            let rate = rate_of(trial, metric);
            let rate_text = if metric == "agg_tps" {
                format!("{rate:.1} agg")
            } else {
                format!("{rate:.1} t/s")
            };
            let pp = trial["pp_tps"].as_f64().unwrap_or(0.0);
            let ctx = context_of(trial);
            let elapsed = trial["elapsed_s"].as_f64().unwrap_or(0.0);
            let brief = config_brief(trial);
            let selected = self
                .s
                .selected_trial
                .as_ref()
                .is_some_and(|(uc, t)| uc == &use_case && t["trial_id"] == trial["trial_id"]);
            let row_face = row()
                .flex_none()
                .w_full()
                .h(px(32.))
                .px(px(6.))
                .rounded(px(5.))
                .when(selected, |d| d.bg(rgb(HOVER)))
                .hover(|d| d.bg(rgb(0x202226)))
                .border_b_1()
                .border_color(rgba(0xffffff0a))
                .child(row_cell(id.clone(), 64., SOFT, true))
                .child(row_cell(status.clone(), 96., status_color, false))
                .child(row_cell(rate_text, 116., FG, true))
                .child(row_cell(format!("{pp:.1} t/s"), 104., SOFT, true))
                .child(row_cell(crate::pages::run::fmt_ctx(ctx), 86., SOFT, true))
                .child(row_cell(format!("{elapsed:.0}s"), 68., MUTED, true))
                .child(
                    label(brief, 11.5, MUTED)
                        .font_family("Geist Mono")
                        .flex_1()
                        .min_w_0()
                        .truncate(),
                );
            let uc_clone = use_case.clone();
            let trial_clone = trial.clone();
            let action_id = SharedString::from(format!("trial-{group_index}-{row_index}"));
            table = table.child(action(cx, action_id, row_face, move |ui, _, cx| {
                ui.s.selected_trial = Some((uc_clone.clone(), trial_clone.clone()));
                cx.notify();
            }));
        }
        group = group.child(
            col()
                .id(("trials-scroll", group_index))
                .w_full()
                .max_h(px(310.))
                .overflow_y_scroll()
                .child(table),
        );
        group
    }

    fn pick_card(
        &self,
        title: &'static str,
        trial: Option<&Value>,
        metric: &str,
        saved: bool,
    ) -> Div {
        let mut card = panel().flex_1().min_w(px(200.)).gap(px(5.)).p(px(14.));
        card = card.child(
            row()
                .w_full()
                .justify_between()
                .gap(px(8.))
                .child(label(title, 12.5, MUTED).font_family("BasaltMedium"))
                .when(saved, |d| {
                    d.child(label("SAVED", 10.5, GREEN).font_family("BasaltMedium"))
                }),
        );
        match trial {
            Some(trial) => {
                let rate = rate_of(trial, metric);
                let ctx = context_of(trial);
                let is_agg = metric == "agg_tps";
                card = card
                    .child(
                        label(
                            format!("{rate:.1} {}", if is_agg { "agg t/s" } else { "t/s" }),
                            24.,
                            FG,
                        )
                        .font_family("BasaltSemibold"),
                    )
                    .child(label(
                        format!(
                            "{} context · prefill {:.1} t/s",
                            crate::pages::run::fmt_ctx(ctx),
                            trial["pp_tps"].as_f64().unwrap_or(0.0)
                        ),
                        12.5,
                        SOFT,
                    ))
                    .child(label(config_brief(trial), 11., MUTED).font_family("Geist Mono"));
            }
            None => {
                card = card.child(label("No passing trial", 15., SOFT));
            }
        }
        card
    }

    pub fn result_page(&self, width: Pixels, cx: &Context<Self>) -> Div {
        let Some(res) = &self.s.result else {
            return self.page_scroll(
                "result-scroll",
                width,
                col()
                    .w_full()
                    .child(self.page_header("Result", "No result is loaded.".into(), None))
                    .child(panel().child(action(
                        cx,
                        "result-new-empty",
                        primary_button("Start a run"),
                        |ui, window, cx| ui.navigate(Page::Optimize, window, cx),
                    ))),
            );
        };
        let mode = res
            .request
            .as_ref()
            .map(|r| r.mode)
            .or_else(|| res.record.as_ref().map(|r| Mode::parse(&r.mode)))
            .unwrap_or_else(|| {
                if res.outcome.get("mode").and_then(|v| v.as_str()) == Some("plan-only") {
                    Mode::Plan
                } else if res.outcome.get("config_path").is_some() && res.summary.is_null() {
                    Mode::Instant
                } else {
                    Mode::Run
                }
            });
        let model_name = res
            .record
            .as_ref()
            .map(|r| r.model_name.clone())
            .filter(|s| !s.is_empty())
            .or_else(|| {
                res.request.as_ref().and_then(|r| {
                    r.model_path()
                        .file_name()
                        .map(|v| v.to_string_lossy().into_owned())
                })
            })
            .unwrap_or_else(|| "Model".into());
        let goal = res
            .request
            .as_ref()
            .map(|r| r.goal.clone())
            .or_else(|| res.record.as_ref().map(|r| r.goal.clone()))
            .unwrap_or_else(|| "auto".into());
        let title = match mode {
            Mode::Run => "Optimized profile",
            Mode::Plan => "Plan preview",
            Mode::Instant => "Instant profile",
        };
        let detail = match elapsed_text(res) {
            Some(elapsed) => format!(
                "{model_name} · {goal} · {} · Elapsed {elapsed}",
                mode.label()
            ),
            None => format!("{model_name} · {goal} · {}", mode.label()),
        };
        let header = self.page_header(
            title,
            detail,
            Some(
                row()
                    .gap(px(8.))
                    .child(action(
                        cx,
                        "result-runs",
                        secondary_button("Runs"),
                        |ui, window, cx| ui.navigate(Page::Runs, window, cx),
                    ))
                    .child(action(
                        cx,
                        "result-new",
                        secondary_button("New run"),
                        |ui, window, cx| ui.navigate(Page::Optimize, window, cx),
                    ))
                    .into_any_element(),
            ),
        );

        let (status_title, status_color) = match res.status.as_str() {
            "done" => ("Completed", GREEN),
            "failed" => ("Run failed", RED),
            "cancelled" => ("Run stopped", AMBER),
            "interrupted" => ("Run interrupted", AMBER),
            _ => ("Result", MUTED),
        };
        let detail_line = res
            .error
            .clone()
            .or_else(|| {
                res.record
                    .as_ref()
                    .map(|r| r.detail.clone())
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or_else(|| match mode {
                Mode::Run => "The optimizer finished and saved its files.".into(),
                Mode::Plan => "The plan was generated without GPU runs.".into(),
                Mode::Instant => "The instant profile was generated without benchmarks.".into(),
            });
        let banner = panel()
            .border_color(rgb(status_color))
            .gap(px(4.))
            .p(px(14.))
            .child(
                row()
                    .gap(px(9.))
                    .child(
                        icon(match res.status.as_str() {
                            "done" => "check",
                            "failed" => "x",
                            _ => "bulb",
                        })
                        .size(px(17.))
                        .text_color(rgb(status_color)),
                    )
                    .child(label(status_title, 15.5, status_color).font_family("BasaltSemibold")),
            )
            .child(label(detail_line, 13.5, SOFT));

        let toggle_output = action(
            cx,
            "result-toggle-log",
            secondary_button(if self.s.show_log {
                "Hide output"
            } else {
                "Show output"
            }),
            |ui, _, cx| {
                ui.s.show_log = !ui.s.show_log;
                cx.notify();
            },
        );

        let run_folder = res
            .request
            .as_ref()
            .map(|r| r.run_dir.clone())
            .or_else(|| res.record.as_ref().map(|r| r.dir.clone()))
            .or_else(|| {
                res.config_path
                    .as_ref()
                    .and_then(|p| p.parent().map(|x| x.to_string_lossy().into_owned()))
            })
            .unwrap_or_default();

        let mut body = col().w_full().gap(px(14.)).child(header).child(banner);
        body = body.child(row().w_full().justify_end().child(toggle_output));

        match mode {
            Mode::Run => {
                let use_cases = res.summary.get("use_cases").and_then(|v| v.as_object());
                let mut groups: Vec<(String, Vec<Value>)> = Vec::new();
                if let Some(map) = use_cases {
                    for name in crate::optimizer::ordered_use_cases(map.keys().cloned()) {
                        if let Some(trials) = map.get(&name).and_then(|value| value.as_array()) {
                            groups.push((name, trials.clone()));
                        }
                    }
                }
                if groups.is_empty() {
                    let trials = res
                        .summary
                        .get("trials")
                        .or_else(|| res.outcome.get("trials"))
                        .and_then(|v| v.as_array())
                        .cloned()
                        .unwrap_or_default();
                    if !trials.is_empty() {
                        let uc = trials[0]["use_case"]
                            .as_str()
                            .map(|s| s.to_string())
                            .unwrap_or_else(|| {
                                let raw = res
                                    .request
                                    .as_ref()
                                    .map(|r| r.goal.as_str())
                                    .unwrap_or("single");
                                if raw == "auto" || raw == "all" {
                                    "single".into()
                                } else {
                                    raw.into()
                                }
                            });
                        groups.push((uc, trials));
                    }
                }

                // Hardware and model
                let hw_lines = hardware_lines(&res.probe);
                if !hw_lines.is_empty() {
                    let mut card = panel().child(section_title(
                        "Hardware and model",
                        "Detected from probe.json.",
                    ));
                    for line in hw_lines {
                        card = card.child(label(line, 13., SOFT));
                    }
                    body = body.child(card);
                }
                let base_lines = baseline_lines(&res.baseline);
                if !base_lines.is_empty() {
                    let mut card = panel().child(section_title(
                        "Community baseline",
                        "Nearest matches from baseline.json.",
                    ));
                    for line in base_lines {
                        card = card.child(label(line, 13., SOFT));
                    }
                    body = body.child(card);
                }
                let ceiling = if res.summary.get("ceiling").is_some_and(|v| v.is_object()) {
                    &res.summary["ceiling"]
                } else {
                    &res.outcome["ceiling"]
                };
                if ceiling.is_object() && ceiling["ceiling_ctx"].as_u64().is_some() {
                    let ceiling_ctx = ceiling["ceiling_ctx"].as_u64().unwrap_or(0);
                    let recommended = ceiling["recommended_ctx"].as_u64().unwrap_or(0);
                    let at_max = ceiling["at_model_max"].as_bool().unwrap_or(false);
                    let tg = ceiling["tg_tps"].as_f64().unwrap_or(0.0);
                    body = body.child(
                        panel()
                            .child(section_title(
                                "Context ceiling",
                                "From the context ceiling probe.",
                            ))
                            .child(label(
                                format!(
                                    "Ceiling {} tokens{} · recommended {} tokens · spot decode {:.1} t/s",
                                    crate::pages::run::fmt_ctx(ceiling_ctx),
                                    if at_max { " (model maximum)" } else { "" },
                                    crate::pages::run::fmt_ctx(recommended),
                                    tg
                                ),
                                13.5,
                                SOFT,
                            )),
                    );
                }

                // Saved profile
                let mut profile = panel().child(section_title(
                    "Saved profile",
                    "This is the basalt_config.json written by the built-in basalt-optimize.",
                ));
                if let Some(path) = &res.config_path {
                    profile = profile.child(
                        mono(path.to_string_lossy().into_owned(), 12., SOFT)
                            .font_family("Geist Mono")
                            .w_full()
                            .min_w_0(),
                    );
                    if let Some(root) = res.request.as_ref().map(|r| r.root.clone()) {
                        let bin = crate::install::bin_path(std::path::Path::new(&root), "basalt");
                        profile = profile.child(label("Start with:", 12., MUTED).mt(px(4.)));
                        profile = profile.child(
                            mono(
                                format!("{} serve --config {}", bin.display(), path.display()),
                                12.,
                                0xc6ccd2,
                            )
                            .w_full()
                            .min_w_0(),
                        );
                    }
                    let has_config = !res.config.is_null();
                    if has_config {
                        profile = profile.child(config_json_block(
                            &res.config,
                            240.,
                            "saved-config-json",
                        ));
                    } else {
                        profile = profile.child(label(
                            "No basalt_config.json was written for this run. Check the output or use the Trials table.",
                            13.,
                            MUTED,
                        ));
                    }
                    let path_text = path.to_string_lossy().into_owned();
                    let json_text = if has_config {
                        json_pretty(&res.config)
                    } else {
                        String::new()
                    };
                    let mut actions = row().w_full().flex_wrap().gap(px(8.));
                    actions = actions
                        .child(action(
                            cx,
                            "config-copy-path",
                            secondary_button("Copy config path"),
                            move |ui, _, cx| {
                                ui.copy_text(path_text.clone(), "Config path copied.", cx)
                            },
                        ))
                        .when(has_config, |d| {
                            d.child(action(
                                cx,
                                "config-copy-json",
                                secondary_button("Copy config JSON"),
                                move |ui, _, cx| {
                                    ui.copy_text(json_text.clone(), "Config JSON copied.", cx)
                                },
                            ))
                        })
                        .when(!run_folder.is_empty(), |d| {
                            let folder = run_folder.clone();
                            d.child(action(
                                cx,
                                "config-open-folder",
                                secondary_button("Open run folder"),
                                move |ui, _, cx| ui.open_path(std::path::Path::new(&folder), cx),
                            ))
                        })
                        .when_some(res.report_path.clone(), |d, report| {
                            d.child(action(
                                cx,
                                "config-open-report",
                                secondary_button("Open report"),
                                move |ui, _, cx| ui.open_path(&report, cx),
                            ))
                        });
                    profile = profile.child(actions);
                } else {
                    profile = profile.child(label(
                        "No profile file was written. A failed or stopped run can be resumed from the Runs page.",
                        13.,
                        MUTED,
                    ));
                    let mut actions = row().w_full().flex_wrap().gap(px(8.));
                    actions = actions
                        .when(!run_folder.is_empty(), |d| {
                            let folder = run_folder.clone();
                            d.child(action(
                                cx,
                                "missing-open-folder",
                                secondary_button("Open run folder"),
                                move |ui, _, cx| ui.open_path(std::path::Path::new(&folder), cx),
                            ))
                        })
                        .when_some(res.report_path.clone(), |d, report| {
                            d.child(action(
                                cx,
                                "missing-open-report",
                                secondary_button("Open report"),
                                move |ui, _, cx| ui.open_path(&report, cx),
                            ))
                        });
                    profile = profile.child(actions);
                }
                body = body.child(profile);

                // Picks for the last goal
                if let Some((uc, trials)) = groups.last() {
                    let metric = metric_key(uc);
                    let picks = select_picks(trials, metric);
                    let saved = saved_pick(trials, metric).map(|(key, _)| key);
                    let note = if goal == "all" {
                        "The saved config matches the last goal in this run. Picks are shown for that goal."
                    } else {
                        "Picks are calculated from the trials for this goal."
                    };
                    let picks_panel = panel()
                        .child(section_title(
                            if goal == "all" {
                                "Profile picks · last goal"
                            } else {
                                "Profile picks"
                            },
                            note,
                        ))
                        .child(
                            row()
                                .w_full()
                                .flex_wrap()
                                .gap(px(10.))
                                .child(self.pick_card(
                                    "Fastest",
                                    picks.fastest.as_ref(),
                                    metric,
                                    saved.as_deref() == Some("fastest"),
                                ))
                                .child(self.pick_card(
                                    "Balanced",
                                    picks.balanced.as_ref(),
                                    metric,
                                    saved.as_deref() == Some("balanced"),
                                ))
                                .child(self.pick_card(
                                    "Max context",
                                    picks.max_context.as_ref(),
                                    metric,
                                    saved.as_deref() == Some("max_context"),
                                )),
                        );
                    body = body.child(picks_panel);
                }

                if groups.is_empty() {
                    body = body.child(panel().child(label(
                        "No trial rows were written. If the run failed early, show the output below.",
                        13.,
                        MUTED,
                    )));
                } else {
                    for (idx, (uc, trials)) in groups.into_iter().enumerate() {
                        body = body.child(self.trial_group(idx, uc, trials, cx));
                    }
                }
                if let Some((uc, trial)) = &self.s.selected_trial {
                    let id = trial["trial_id"].as_str().unwrap_or("—");
                    let status = trial["status"].as_str().unwrap_or("—");
                    let config = trial
                        .get("config")
                        .cloned()
                        .unwrap_or_else(|| trial.clone());
                    body = body.child(
                        panel()
                            .child(section_title(
                                format!("Selected trial {id} · {status} · {uc}"),
                                "Full configuration for this trial.",
                            ))
                            .child(config_json_block(&config, 220., "selected-trial-json")),
                    );
                }
            }
            Mode::Plan => {
                let doc = &res.outcome;
                let mut plan = panel().child(section_title(
                    "Experiment plan",
                    "The factors and planned trial set from the built-in basalt-optimize --plan-only.",
                ));
                if doc.is_object() {
                    let modes = doc["valid_modes"]
                        .as_array()
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|v| v.as_str())
                                .collect::<Vec<_>>()
                                .join(", ")
                        })
                        .unwrap_or_default();
                    let rows = col()
                        .w_full()
                        .gap(px(0.))
                        .child(summary_line("Model", compact_value(&doc["model"])))
                        .child(summary_line("Quant", compact_value(&doc["quant"])))
                        .child(summary_line("Goal", compact_value(&doc["use_case"])))
                        .child(summary_line(
                            "Valid GPU modes",
                            if modes.is_empty() {
                                "single".into()
                            } else {
                                modes
                            },
                        ))
                        .child(summary_line(
                            "Orthogonal array",
                            compact_value(&doc["orthogonal_array"]),
                        ))
                        .child(summary_line(
                            "Planned configs",
                            compact_value(&doc["planned_configs"]),
                        ))
                        .child(summary_line(
                            "Baseline matches",
                            compact_value(&doc["baseline_matches"]),
                        ))
                        .child(summary_line(
                            "Expected decode",
                            format!(
                                "{:.1} t/s",
                                doc["expected_decode_tps"].as_f64().unwrap_or(0.0)
                            ),
                        ));
                    plan = plan.child(rows);
                    if doc["anchor"].is_object() {
                        plan = plan.child(label("Anchor config", 12.5, SOFT).mt(px(6.)));
                        plan =
                            plan.child(config_json_block(&doc["anchor"], 200., "plan-anchor-json"));
                    }
                    if let Some(factors) = doc["factors"].as_array() {
                        plan = plan.child(label("Factors", 12.5, SOFT).mt(px(6.)));
                        for factor in factors {
                            let name = factor["name"].as_str().unwrap_or("factor");
                            let levels = factor["levels"]
                                .as_array()
                                .map(|arr| {
                                    arr.iter().map(compact_value).collect::<Vec<_>>().join(", ")
                                })
                                .unwrap_or_default();
                            plan = plan.child(
                                row()
                                    .w_full()
                                    .items_start()
                                    .gap(px(10.))
                                    .py(px(4.))
                                    .child(mono(name.to_string(), 12., FG).w(px(170.)).flex_none())
                                    .child(label(levels, 12.5, SOFT).flex_1().min_w_0()),
                            );
                        }
                    }
                } else {
                    plan = plan.child(label("No plan document was returned.", 13., MUTED));
                }
                plan = plan.child(
                    row()
                        .w_full()
                        .gap(px(8.))
                        .flex_wrap()
                        .child(action(
                            cx,
                            "plan-copy-json",
                            secondary_button("Copy plan JSON"),
                            {
                                let text = json_pretty(doc);
                                move |ui, _, cx| ui.copy_text(text.clone(), "Plan JSON copied.", cx)
                            },
                        ))
                        .when(!run_folder.is_empty(), |d| {
                            let folder = run_folder.clone();
                            d.child(action(
                                cx,
                                "plan-open-folder",
                                secondary_button("Open run folder"),
                                move |ui, _, cx| ui.open_path(std::path::Path::new(&folder), cx),
                            ))
                        }),
                );
                body = body.child(plan);
            }
            Mode::Instant => {
                let doc = &res.outcome;
                let valid = doc["valid"].as_bool();
                let config_path =
                    doc["config_path"]
                        .as_str()
                        .map(|s| s.to_string())
                        .or_else(|| {
                            res.config_path
                                .as_ref()
                                .map(|p| p.to_string_lossy().into_owned())
                        });
                let config = if !res.config.is_null() {
                    res.config.clone()
                } else {
                    doc.get("config").cloned().unwrap_or(Value::Null)
                };
                let mut instant = panel().child(section_title(
                    "Instant profile",
                    "Built from the hardware probe and fit check, with no benchmarks.",
                ));
                instant = instant.child(
                    row()
                        .gap(px(8.))
                        .child(label("Engine config check", 13., MUTED))
                        .child(match valid {
                            Some(true) => label("PASSED", 12.5, GREEN).font_family("BasaltMedium"),
                            Some(false) => label("FAILED", 12.5, RED).font_family("BasaltMedium"),
                            None => label("NOT REPORTED", 12.5, AMBER).font_family("BasaltMedium"),
                        }),
                );
                if let Some(path) = &config_path {
                    instant = instant.child(mono(path.clone(), 12., SOFT).w_full().min_w_0());
                    if let Some(root) = res.request.as_ref().map(|r| r.root.clone()) {
                        let bin = crate::install::bin_path(std::path::Path::new(&root), "basalt");
                        instant = instant.child(label("Start with:", 12., MUTED));
                        instant = instant.child(mono(
                            format!("{} serve --config {}", bin.display(), path),
                            12.,
                            0xc6ccd2,
                        ));
                    }
                }
                if config.is_object() {
                    instant =
                        instant.child(config_json_block(&config, 280., "instant-config-json"));
                }
                let json_text = json_pretty(&config);
                let path_text = config_path.clone().unwrap_or_default();
                instant = instant.child(
                    row()
                        .w_full()
                        .flex_wrap()
                        .gap(px(8.))
                        .when(!path_text.is_empty(), |d| {
                            let text = path_text.clone();
                            d.child(action(
                                cx,
                                "instant-copy-path",
                                secondary_button("Copy config path"),
                                move |ui, _, cx| {
                                    ui.copy_text(text.clone(), "Config path copied.", cx)
                                },
                            ))
                        })
                        .when(config.is_object(), |d| {
                            let text = json_text.clone();
                            d.child(action(
                                cx,
                                "instant-copy-json",
                                secondary_button("Copy config JSON"),
                                move |ui, _, cx| {
                                    ui.copy_text(text.clone(), "Config JSON copied.", cx)
                                },
                            ))
                        })
                        .when(!run_folder.is_empty(), |d| {
                            let folder = run_folder.clone();
                            d.child(action(
                                cx,
                                "instant-open-folder",
                                secondary_button("Open run folder"),
                                move |ui, _, cx| ui.open_path(std::path::Path::new(&folder), cx),
                            ))
                        }),
                );
                body = body.child(instant);
            }
        }

        if res.outcome.is_null() && res.summary.is_null() && res.status == "done" {
            body = body.child(panel().child(label(
                "The optimizer exited cleanly but wrote no result file. Show the output below.",
                13.,
                MUTED,
            )));
        }

        if self.s.show_log {
            let mut log_panel = panel().child(section_title(
                "Output",
                "Saved log from the optimizer run. The same file is in the run folder.",
            ));
            if res.log_tail.trim().is_empty() {
                log_panel = log_panel.child(label("No output was captured.", 13., MUTED));
            } else {
                log_panel = log_panel.child(
                    col()
                        .id("result-log")
                        .w_full()
                        .max_h(px(300.))
                        .overflow_y_scroll()
                        .p(px(10.))
                        .rounded(px(7.))
                        .bg(rgb(0x111315))
                        .child(
                            label(res.log_tail.clone(), 11.5, 0xaab3ba)
                                .font_family("Geist Mono")
                                .line_height(px(17.))
                                .w_full()
                                .min_w_0(),
                        ),
                );
            }
            if let Some(path) = &res.log_path
                && path.is_file()
            {
                let log_path = path.clone();
                log_panel = log_panel.child(action(
                    cx,
                    "result-open-log",
                    secondary_button("Open full log"),
                    move |ui, _, cx| ui.open_path(&log_path, cx),
                ));
            }
            body = body.child(log_panel);
        }

        self.page_scroll("result-scroll", width, body)
    }
}
