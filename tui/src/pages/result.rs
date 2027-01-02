use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::app::{App, Confirm, Modal, Page, ResultTab, Resume, json_pretty};
use crate::artifacts::ResultData;
use crate::checks::Check;
use crate::optimizer::{
    Goal, Mode, card_warnings, context_of, has_anomalies, metric_key, ordered_use_cases,
    picks_from_cards, rate_of, ttft_ms_of,
};
use crate::settings::grouped_number;
use crate::ui::{self, Doc, Item};

use super::run::throughput::{SERVER_NOTE, depth_label};
use super::run::{chart, fmt_ctx, fmt_ttft};
use super::*;

include!(concat!(env!("OUT_DIR"), "/result.rs"));

fn mode_of(res: &ResultData) -> Mode {
    res.request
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
        })
}

fn profile_note_with_depth(trial: &Value, metric: &str, depth: Option<u64>) -> String {
    let mut note = if metric == "agg_tps" {
        "Total includes the wait for first tokens across all streams. Per-stream decode starts after the first token, so it can be higher.".to_owned()
    } else {
        "Decode uses a short prompt. Speed can change at longer contexts.".to_owned()
    };
    if metric != "agg_tps" && rate_of(trial, "pp_tps") > 0. {
        let depth = depth.or_else(|| {
            trial["pp_by_depth"].as_object().and_then(|depths| {
                depths
                    .iter()
                    .filter(|(_, v)| v.as_f64() == trial["pp_tps"].as_f64())
                    .filter_map(|(k, _)| k.parse::<u64>().ok())
                    .min_by_key(|&depth| (depth != 16384, depth))
            })
        });
        if let Some(depth) = depth {
            note.push_str(&format!(
                " Prefill was measured at {} tokens.",
                grouped_number(depth)
            ));
        }
    }
    if let Some(ttft) = ttft_ms_of(trial) {
        let wait = if ttft >= 1000.0 {
            format!("{:.1} s", ttft / 1000.0)
        } else {
            fmt_ms(ttft)
        };
        note.push_str(&format!(" First token wait: {wait}."));
    }
    note
}

fn lossy_config_note(config: &Value) -> Option<String> {
    if !config.is_object() {
        return None;
    }
    let model = &config["models"][0];
    let engine = &config["engine"];
    let kv = model
        .get("kv")
        .and_then(Value::as_str)
        .or_else(|| engine.get("kv").and_then(Value::as_str))
        .unwrap_or("");
    let lossy_kv = matches!(kv.to_ascii_lowercase().as_str(), "nvfp4" | "k8v4" | "q4_0");
    let mut settings = Vec::new();
    for (key, name) in [
        ("relaxed-drafting", "relaxed drafting"),
        ("route-tail-skip", "route tail skip"),
        ("route-prior", "route prior"),
    ] {
        let enabled = [model, engine].iter().any(|section| {
            let Some(value) = section.get(key) else {
                return false;
            };
            value.as_bool() == Some(true)
                || value.as_u64().is_some_and(|v| v > 0)
                || value.as_str().is_some_and(|s| {
                    !matches!(s.to_ascii_lowercase().as_str(), "" | "off" | "false" | "0")
                })
        });
        if enabled && !settings.contains(&name) {
            settings.push(name);
        }
    }
    if !lossy_kv && settings.is_empty() {
        return None;
    }
    let mut parts = Vec::new();
    if lossy_kv {
        parts.push(format!("{} KV is lossy", kv.to_ascii_uppercase()));
    }
    if !settings.is_empty() {
        parts.push(format!("Lossy settings enabled: {}", settings.join(", ")));
    }
    let mut note = parts.join(". ");
    if lossy_kv {
        note.push_str(". Choose Near lossless to exclude it from future runs.");
    }
    Some(note)
}

fn goal_of(res: &ResultData) -> String {
    res.request
        .as_ref()
        .map(|r| r.goal.clone())
        .or_else(|| res.record.as_ref().map(|r| r.goal.clone()))
        .unwrap_or_else(|| "auto".into())
}

/// A preview can be run directly while nothing that shaped it has changed.
fn plan_is_runnable(app: &App) -> bool {
    let Some(res) = &app.result else { return false };
    let Some(req) = &res.request else {
        return false;
    };
    let same = |a: &str, b: &str| crate::paths::same_path(Path::new(a), Path::new(b));
    mode_of(res) == Mode::Plan
        && res.outcome["blocked"].is_null()
        && res.status == "done"
        && app.verify.is_none()
        && app.active_run.is_none()
        && app.report.as_ref().is_some_and(|r| r.live_ready)
        && app.form.mode == Mode::Run
        && same(&req.model, &app.settings.model_path)
        && app
            .models
            .iter()
            .find(|m| same(&m.path, &req.model))
            .is_some_and(|pack| {
                app.run_options(pack.has_vision == Some(false))
                    .is_ok_and(|options| req.options.matches_run(options))
            })
        && same(&req.root, &app.settings.root)
}

pub fn run_this_plan(app: &mut App) {
    if plan_is_runnable(app) {
        app.form.mode = Mode::Run;
        app.request_run();
    }
}

fn run_folder(res: &ResultData) -> String {
    res.request
        .as_ref()
        .map(|r| r.run_dir.clone())
        .or_else(|| res.record.as_ref().map(|r| r.dir.clone()))
        .or_else(|| {
            res.config_path
                .as_ref()
                .and_then(|p| p.parent().map(|x| x.to_string_lossy().into_owned()))
        })
        .unwrap_or_default()
}

fn copy_item(id: &str, label: &str, text: String, message: &'static str) -> Item {
    ui::button(id, label, ui::act(move |a| a.copy(text.clone(), message)))
}

fn folder_item(folder: &str) -> Option<Item> {
    let folder = PathBuf::from(folder);
    (!folder.as_os_str().is_empty()).then(|| {
        ui::button(
            "open-folder",
            "Open run folder",
            ui::act(move |a| a.open_path(&folder)),
        )
    })
}

fn details_item(app: &App) -> Item {
    let label = if app.show_details {
        "Hide technical details"
    } else {
        "Show technical details"
    };
    ui::button(
        "details",
        label,
        ui::act(|a| a.show_details = !a.show_details),
    )
}

pub fn view(app: &App, d: &mut Doc) {
    let Some(res) = &app.result else {
        d.title("Result");
        d.muted("No result is loaded.");
        d.row(vec![ui::primary(
            "new-empty",
            "Start a run",
            ui::act(|a| a.navigate(Page::Optimize)),
        )]);
        return;
    };
    let mode = mode_of(res);
    let goal = goal_of(res);
    let model = res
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
    let title = match res.status.as_str() {
        "failed" => "Run failed",
        "cancelled" => match mode {
            Mode::Plan => "Preview canceled",
            Mode::Instant => "Instant profile canceled",
            Mode::Run => "Run stopped",
        },
        "interrupted" => "Run interrupted",
        _ => match mode {
            Mode::Run if crate::artifacts::speed_offer(&res.outcome).is_some() => {
                "Report saved without a profile"
            }
            Mode::Run if res.outcome["fallback"]["accepted"] == true => {
                "Profile selected for speed"
            }
            Mode::Run => "Optimized profile",
            Mode::Plan => "Plan preview",
            Mode::Instant => "Instant profile",
        },
    };
    let goal_name = Goal::ALL
        .into_iter()
        .find(|g| g.value() == goal)
        .map_or(goal.as_str(), |g| g.label())
        .to_owned();
    let mut detail = format!(
        "{} · {goal_name} · {}",
        crate::models::display_name(&model),
        mode.label()
    );
    if let Some(elapsed) = elapsed_text(res) {
        detail.push_str(&format!(" · Elapsed {elapsed}"));
    }

    let profile = res.config_path.as_ref().filter(|_| res.status == "done");
    let can_verify = profile.is_some_and(|p| p.is_file()) && res.request.is_some();
    let verifying = app.verify.is_some();
    let actions = result_actions(
        mode,
        &res.status,
        res.record.is_some() && res.retry_problem(app.report.as_ref()).is_none(),
        app.active_run.is_some(),
        verifying,
        can_verify,
        result_has_anomalies(res),
    );
    let record_id = res
        .record
        .as_ref()
        .map(|r| r.id.clone())
        .unwrap_or_default();
    let mut row = Vec::new();
    if mode == Mode::Run && !verifying && app.active_run.is_none() {
        if let Some(problem) = res.retry_problem(app.report.as_ref()) {
            d.muted(problem);
        } else if let Some(offer) = crate::artifacts::speed_offer(&res.outcome) {
            d.muted(&offer);
            let id = record_id.clone();
            row.push(ui::primary(
                "save-speed",
                "Save speed profile",
                ui::act(move |a| a.start_stopped_run(&id, Resume::Speed)),
            ));
        }
        if res.status != "done" && res.request.is_some() {
            row.push(ui::button(
                "fresh-run",
                "Benchmark again",
                ui::act(|a| a.rebenchmark()),
            ));
        }
    }
    if plan_is_runnable(app) {
        row.push(ui::primary(
            "run-plan",
            "Run this plan",
            ui::act(run_this_plan),
        ));
    }
    if actions.resume {
        let id = record_id.clone();
        row.push(ui::primary(
            "resume",
            "Resume run",
            ui::act(move |a| a.start_stopped_run(&id, Resume::Continue)),
        ));
    }
    if actions.rerun_trial {
        let id = record_id.clone();
        row.push(ui::button(
            "rerun-flagged",
            "Rerun unstable trials",
            ui::act(move |a| a.start_stopped_run(&id, Resume::RetryFlagged)),
        ));
    }
    if actions.verify {
        row.push(ui::primary(
            "verify",
            "Verify profile",
            ui::act(|a| a.open_modal(Modal::Confirm(Confirm::Verify(false)))),
        ));
    } else if actions.verifying {
        row.push(Item::Disabled("Verifying profile…".into()));
        row.push(ui::danger(
            "verify-stop",
            "Stop check",
            ui::act(App::stop_verify),
        ));
    }
    row.push(ui::button(
        "to-runs",
        "Profiles & runs",
        ui::act(|a| a.navigate(Page::Runs)),
    ));
    row.push(ui::button(
        "new-run",
        "New run",
        ui::act(|a| a.navigate(Page::Optimize)),
    ));
    d.header(title, &detail, row);

    let tabs: &[(ResultTab, &str)] = if mode == Mode::Run {
        &[
            (ResultTab::Summary, "Summary"),
            (ResultTab::Performance, "Performance"),
            (ResultTab::Memory, "Memory"),
            (ResultTab::Trials, "Trials"),
            (ResultTab::Diagnostics, "Diagnostics"),
        ]
    } else {
        &[
            (ResultTab::Summary, "Summary"),
            (ResultTab::Memory, "Memory"),
            (ResultTab::Diagnostics, "Diagnostics"),
        ]
    };
    let tab = tabs
        .iter()
        .find(|t| t.0 == app.result_tab)
        .unwrap_or(&tabs[0])
        .0;
    d.gap();
    d.row(
        tabs.iter()
            .map(|&(id, name)| {
                ui::tab(
                    format!("rtab:{name}"),
                    name,
                    id == tab,
                    ui::act(move |a| a.result_tab = id),
                )
            })
            .collect(),
    );
    d.gap();

    if tab == ResultTab::Summary || res.status != "done" || verifying {
        banner(
            res,
            mode,
            verifying,
            can_verify && app.active_run.is_none(),
            d,
        );
        d.gap();
    }
    if mode == Mode::Run
        && res.status == "done"
        && matches!(tab, ResultTab::Summary | ResultTab::Performance)
    {
        let mut buttons = vec![ui::button(
            "markdown",
            "Export Markdown",
            ui::act(|a| a.export_markdown()),
        )];
        if !verifying
            && app.active_run.is_none()
            && res.request.is_some()
            && app.report.as_ref().is_some_and(|r| r.live_ready)
        {
            d.muted("Rebenchmark starts a new live run on the current engine without using cached measurements.");
            buttons.push(ui::button(
                "rebenchmark",
                "Rebenchmark now",
                ui::act(|a| a.rebenchmark()),
            ));
        }
        d.row(buttons);
        for line in &app.benchmark_history {
            d.muted(line);
        }
        d.gap();
    }
    if let Some(notice) = &app.history_notice {
        d.warn(notice);
        if app.show_details
            && let Some(detail) = &app.history_detail
        {
            d.muted(detail);
        }
        d.gap();
    }
    if (profile.is_some() || res.checks.has_records()) && tab == ResultTab::Summary {
        check_status(res, false, d);
        d.gap();
    }
    let folder = run_folder(res);
    match tab {
        ResultTab::Diagnostics => diagnostics(app, res, &folder, d),
        ResultTab::Memory => memory(app, res, d),
        _ => match mode {
            Mode::Run => run_results(app, res, &goal, tab, &folder, d),
            Mode::Plan => plan(app, res, &folder, d),
            Mode::Instant => instant(app, res, &folder, d),
        },
    }
    if res.outcome.is_null()
        && res.summary.is_null()
        && res.config.is_null()
        && res.status == "done"
    {
        d.muted("The optimizer finished, but Forge did not get a result. Diagnostics may say why.");
    }
}

fn banner(res: &ResultData, mode: Mode, verifying: bool, can_extend: bool, d: &mut Doc) {
    let hex = if verifying {
        ui::AMBER
    } else {
        match res.status.as_str() {
            "done" => ui::GREEN,
            "failed" => ui::RED,
            "cancelled" | "interrupted" | "blocked" => ui::AMBER,
            _ => ui::MUTED,
        }
    };
    let line = if verifying {
        "Checking the saved profile…".to_owned()
    } else {
        res.error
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
            })
    };
    let badge = match res.status.as_str() {
        _ if verifying => "Checking",
        "done" => "✓ Completed",
        "failed" => "✗ Failed",
        "cancelled" => "Stopped",
        "interrupted" => "Interrupted",
        "blocked" => "Blocked",
        _ => "Status",
    };
    d.panel(badge, hex, |d| {
        d.styled(&readable_error(&line), ui::fg(hex));
        if matches!(res.status.as_str(), "cancelled" | "interrupted") && mode == Mode::Run {
            d.muted("Resume can reuse matching results. Forge repeats trials flagged for unstable measurements.");
        }
        let mut row = Vec::new();
        if res.status != "done" && !verifying {
            row.push(copy_item("copy-failure", "Copy error", line.clone(), "Error copied."));
        }
        if can_extend && !verifying {
            row.push(ui::button("extended", "Extended check", ui::act(|a| a.open_modal(Modal::Confirm(Confirm::Verify(true))))));
        }
        if let Some(path) = res.report_path.clone().filter(|p| p.is_file()) {
            row.push(ui::button("open-report", "Open report", ui::act(move |a| a.open_path(&path))));
        }
        d.row(row);
    });
}

fn check_status(res: &ResultData, details: bool, d: &mut Doc) {
    let checks = &res.checks;
    if checks.unsaved {
        d.warn(
            "Check results could not be saved. Reopening this run will show the previous record.",
        );
    }
    if checks.unreadable {
        d.warn("A saved check could not be read. Verify the profile again.");
    }
    let records: [(bool, &str, &Option<Check>); 2] = [
        (false, "Profile check", &checks.basic),
        (true, "Extended check", &checks.extended),
    ];
    for (extended, title, check) in records {
        let Some(check) = check else { continue };
        let changes = check.environment.changes(checks.current.as_ref());
        let passed = check.passed(extended);
        let verdict = if check.error.is_some() {
            "failed"
        } else if passed {
            "passed"
        } else {
            "needs review"
        };
        let hex = if passed { ui::GREEN } else { ui::AMBER };
        d.styled(
            &format!("{title} {verdict} · {}", check.date),
            ui::bold(hex),
        );
        if !changes.is_empty() {
            let message =
                if let Some(upgrade) = check.environment.checked_with(checks.current.as_ref()) {
                    let others = changes
                        .iter()
                        .filter(|change| !change.starts_with("Basalt engine"))
                        .cloned()
                        .collect::<Vec<_>>();
                    if others.is_empty() {
                        format!("Verify again · {upgrade}")
                    } else {
                        format!(
                            "Verify again · {upgrade} Other changes: {}.",
                            others.join(", ")
                        )
                    }
                } else {
                    format!(
                        "Verify again · Changed or unavailable — {}",
                        changes.join(", ")
                    )
                };
            d.warn(&message);
        }
        if details {
            let env = &check.environment;
            d.muted(&format!(
                "Forge {} · Engine {} · Driver {}",
                env.optimizer, env.engine_version, env.driver
            ));
            verify_panel(check.error.as_ref(), check.report.as_ref(), d);
        }
    }
    if checks.extended.is_none()
        && let Some(date) = &res.extended_pass
    {
        d.warn(&format!("Extended check passed · {date} · Historical result. Verify again to record this environment."));
    } else if checks.extended.is_none() && checks.basic.is_none() && !checks.unreadable {
        d.muted("No profile check recorded.");
    }
}

fn verify_panel(error: Option<&String>, report: Option<&crate::verify::VerifyReport>, d: &mut Doc) {
    d.panel("Profile check", ui::LINE, |d| {
        d.muted("Forge times code, prose and chat with reasoning off. Vision profiles also receive an image. Extended checks measure service under load and test specific answers separately.");
        if let Some(error) = error {
            d.error(&format!("✗ {error}"));
        }
        let Some(report) = report else { return };
        if !report.quality.is_empty() {
            let passed = report.quality.iter().filter(|q| q.status == "passed").count();
            let (verdict, hex) = if report.passed_extended() { ("Recorded answers", ui::SOFT) } else { ("Review results", ui::AMBER) };
            d.styled(&format!("{verdict} · {passed}/{} answers passed", report.quality.len()), ui::bold(hex));
        }
        let widths = [10u16, 8, 14, 12, 8];
        let head = d.table_line(&widths, &["Prompt", "Tokens", "Decode", "TTFT", "Time"].map(String::from));
        d.styled(&head, ui::bold(ui::MUTED));
        for p in &report.prompts {
            let decode = if p.decode_tps.is_finite() && p.decode_tps > 0. { fmt_speed(p.decode_tps) } else { "—".into() };
            let cells = [p.name.clone(), grouped_number(p.tokens), decode, fmt_ms(p.ttft_ms), format!("{:.1}s", p.wall_s)];
            let line = d.table_line(&widths, &cells);
            d.styled(&line, ui::fg(ui::FG));
        }
        if !report.model.is_empty() {
            d.muted(&format!("Served model: {}", report.model));
        }
        if let Some(first) = report.service.first() {
            d.heading("Sustained service");
            d.muted(&format!("Targets per request · first token within {} s · complete within {} s. Each conversation has two turns.", first.ttft_target_s, first.latency_target_s));
            for s in &report.service {
                let hex = if s.within_targets < s.attempted || s.unstarted > 0 { ui::AMBER } else { ui::SOFT };
                d.styled(&format!(
                    "{} client{} · {}/{} met both targets · {:.2} qualifying requests/s · {:.1} total t/s · {:.1} slowest t/s",
                    s.concurrency, if s.concurrency == 1 { "" } else { "s" }, s.within_targets, s.attempted, s.goodput_rps, s.aggregate_tps, s.worst_tps
                ), ui::fg(hex));
                let failures = s.failure_pct.map(|p| format!(" ({p:.1}%)")).unwrap_or_default();
                let mut detail = format!("{:.1} s · {} completed follow-ups · {} failed{failures} · {} unstarted", s.elapsed_s, s.followups, s.failed, s.unstarted);
                if let (Some(ttft), Some(latency)) = (s.median_ttft_ms, s.median_latency_ms) {
                    detail.push_str(&format!(" · median first token {ttft:.0} ms · median completion {latency:.0} ms"));
                }
                d.muted(&detail);
            }
        }
        if !report.quality.is_empty() {
            d.heading("Answer checks");
            d.muted("These fixed examples cover individual behaviors. Basalt’s full quality suite measures precision against a reference.");
            if !report.lossy_settings.is_empty() {
                d.muted(&format!("Baseline disables {}. A match on these examples does not prove equivalent quality.", report.lossy_settings.join(", ")));
            }
            for check in &report.quality {
                let baseline = check.baseline.as_ref().map(|b| format!(" · baseline {b}")).unwrap_or_default();
                let reason = check.reason.as_ref().map(|r| format!(" · {r}")).unwrap_or_default();
                let comparison = check.comparison.as_ref().map(|c| format!(" · {c}")).unwrap_or_default();
                let good = check.status == "passed"
                    && check.baseline.as_deref().unwrap_or("passed") == "passed"
                    && !check.extra_text;
                d.styled(&format!("{} · {}{baseline}{reason}{comparison}", check.name, check.status), ui::fg(if good { ui::SOFT } else { ui::AMBER }));
                if (check.status != "passed" || check.extra_text)
                    && let Some(reply) = check.reply.as_deref().filter(|reply| !reply.trim().is_empty())
                {
                    d.muted(&format!("Reply: {}", reply.trim()));
                }
            }
        }
        let reasoning: u64 = report.prompts.iter().map(|p| p.reasoning_tokens).sum();
        if reasoning > 0 {
            d.muted(&format!("The server counted {} reasoning tokens. Some templates, including Mistral 5, use minimal reasoning even when asked to turn it off.", grouped_number(reasoning)));
        } else {
            d.muted("Decode speed counts the tokens after the first token.");
        }
    });
}

fn diagnostics(app: &App, res: &ResultData, folder: &str, d: &mut Doc) {
    if app.verify.is_some() {
        d.panel("Profile check", ui::ACCENT, |d| {
            d.styled("Starting basalt serve and running the prompts. The first model load can take a while.", ui::fg(ui::SOFT));
        });
    } else if res.config_path.is_some() || res.checks.has_records() {
        check_status(res, true, d);
    }
    let log = Path::new(folder).join("forge.log");
    if !folder.is_empty() && log.is_file() {
        d.row(vec![ui::button(
            "open-forge-log",
            "Open diagnostics (JSON Lines)",
            ui::act(move |a| a.open_path(&log)),
        )]);
        d.muted("Review hardware and model details before sharing this log.");
    }
    d.gap();
    d.panel("Output", ui::LINE, |d| {
        d.muted("The optimizer log. Copy it when you ask for help.");
        let toggle = if app.show_log {
            "Hide output"
        } else {
            "Show output"
        };
        let mut row = vec![ui::button(
            "result-log-toggle",
            toggle,
            ui::act(|a| a.show_log = !a.show_log),
        )];
        if app.show_log && !res.log_tail.trim().is_empty() {
            row.push(copy_item(
                "copy-log",
                "Copy output",
                res.log_tail.clone(),
                "Output copied.",
            ));
        }
        if let Some(path) = res.log_path.clone().filter(|p| p.is_file()) {
            row.push(ui::button(
                "open-log",
                "Open full log",
                ui::act(move |a| a.open_path(&path)),
            ));
        }
        d.row(row);
        if app.show_log {
            if res.log_tail.trim().is_empty() {
                d.muted("No output was captured.");
            } else {
                d.code(&res.log_tail);
            }
        }
    });
}

fn memory(app: &App, res: &ResultData, d: &mut Doc) {
    if let Some(note) = recommendation(res).and_then(|i| i.memory_note) {
        d.panel("Context and placement", ui::LINE, |d| {
            d.muted("How Basalt placed the model at this profile's context.");
            d.text(&memory_label(note, &res.outcome["gpu_labels"]));
        });
        d.gap();
    }
    super::hardware::last_run(app, d);
    let ceiling = if res.summary.get("ceiling").is_some_and(Value::is_object) {
        &res.summary["ceiling"]
    } else {
        &res.outcome["ceiling"]
    };
    if let Some(at) = ceiling["ceiling_ctx"].as_u64() {
        let recommended = ceiling["recommended_ctx"].as_u64().unwrap_or(0);
        let tg = ceiling["tg_tps"].as_f64().unwrap_or(0.0);
        if ceiling["measured"].as_bool().unwrap_or(tg > 0.0) {
            let max = if ceiling["at_model_max"].as_bool().unwrap_or(false) {
                " (model maximum)"
            } else {
                ""
            };
            let headroom = if recommended == at {
                String::new()
            } else {
                format!(" · with headroom {} tokens", grouped_number(recommended))
            };
            d.gap();
            d.panel("Context ceiling", ui::LINE, |d| {
                d.muted("The probe checks fit separately. It does not change the saved context.");
                d.text(&format!(
                    "Ceiling {} tokens{max}{headroom} · trial decode {tg:.1} t/s",
                    fmt_ctx(at)
                ));
            });
        }
    }
}

fn result_groups(res: &ResultData) -> Vec<(String, Vec<Value>)> {
    let mut groups = Vec::new();
    if let Some(map) = res.summary.get("use_cases").and_then(Value::as_object) {
        for name in ordered_use_cases(map.keys().cloned()) {
            if let Some(trials) = map.get(&name).and_then(Value::as_array) {
                groups.push((name, trials.clone()));
            }
        }
    }
    if groups.is_empty() {
        let trials = res
            .summary
            .get("trials")
            .or_else(|| res.outcome.get("trials"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if !trials.is_empty() {
            let use_case = trials[0]["use_case"]
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| {
                    let raw = res.request.as_ref().map_or("single", |r| r.goal.as_str());
                    if raw == "auto" || raw == "all" {
                        "single".into()
                    } else {
                        raw.into()
                    }
                });
            groups.push((use_case, trials));
        }
    }
    groups
}

fn run_results(app: &App, res: &ResultData, goal: &str, tab: ResultTab, folder: &str, d: &mut Doc) {
    let groups = result_groups(res);
    if tab == ResultTab::Trials {
        return trials_tab(app, res, groups, d);
    }
    let saved = res.config_path.is_some() && res.status == "done";
    let compact = tab == ResultTab::Summary;
    let mut shown = groups
        .last()
        .is_some_and(|(uc, trials)| summary(res, uc, trials, saved, goal, compact, d));
    if !shown {
        let mut merged = groups.clone();
        include_history(&mut merged, &res.ledger);
        if let Some((uc, trials)) = merged.last() {
            shown = summary(res, uc, trials, saved, goal, compact, d);
        }
    }
    if !shown && tab == ResultTab::Performance {
        d.text("No successful measurements. Check Trials and Diagnostics.");
    }
    d.gap();
    if tab == ResultTab::Summary {
        saved_profile(app, res, folder, d);
        return;
    }
    if !show_decode_reference(goal) {
        return;
    }
    if let Some(reference) = reference_text(&res.outcome["recommendation"]["reference"]) {
        d.panel("Community reference", ui::LINE, |d| {
            d.muted("Matched to the saved profile and decode workload. Context, drafting and engine versions can still differ.");
            d.text(&reference);
        });
    } else if res.outcome["recommendation"].get("reference").is_some()
        && res.baseline["total_rows_for_model"].as_u64().unwrap_or(0) > 0
        && groups.last().is_some_and(|(_, ts)| {
            ts.iter()
                .any(|t| t["status"] == "OK" && t["waves"].is_null())
        })
    {
        let kv = res.config["models"][0]["kv"].as_str().unwrap_or("default");
        let other = groups
            .last()
            .and_then(|(_, rows)| rows.iter().find_map(|row| row["reference"]["kv"].as_str()))
            .filter(|v| *v != kv);
        let why = match other {
            Some(other) => format!(
                "A trial matched a reference with {other} KV. The saved profile uses {kv} KV."
            ),
            None => format!(
                "The saved profile uses {kv} KV. The workload, hardware, quantization and GPU mode must also match for a community reference to apply."
            ),
        };
        d.panel("Community reference", ui::LINE, |d| {
            d.text("No benchmark matched the saved profile.");
            d.muted(&why);
        });
    }
}

/// The recommendation and picks. Returns false when there is nothing to show.
fn summary(
    res: &ResultData,
    use_case: &str,
    trials: &[Value],
    saved: bool,
    goal: &str,
    compact: bool,
    d: &mut Doc,
) -> bool {
    let metric = metric_key(use_case);
    let info = recommendation(res).filter(|_| res.status == "done");
    let cards_value = pick_cards_for(res, use_case, trials);
    let picks = cards_value
        .as_ref()
        .map(|c| picks_from_cards(c, trials))
        .unwrap_or_default();
    if picks.fastest.is_none() && info.is_none() {
        return false;
    }
    let key = |name: &str| {
        [&res.outcome, &res.summary]
            .into_iter()
            .find_map(|doc| doc["recommendation"][name].as_str())
    };
    let saved_key = if saved {
        key("pick")
            .map(str::to_owned)
            .or_else(|| crate::optimizer::saved_pick(trials, metric).map(|p| p.0))
    } else {
        None
    };
    let title_of = |name: &str, fallback: &'static str| {
        cards_value
            .as_ref()
            .and_then(|c| c[name]["title"].as_str())
            .unwrap_or(fallback)
    };
    let cards = grouped_picks(
        &picks,
        saved_key.as_deref(),
        [
            title_of("fastest", "Fastest"),
            title_of("balanced", "Balanced"),
            title_of("max_context", "Longest tested"),
        ],
    );
    let winner: Option<&Value> = match (saved, key("trial_id")) {
        (false, _) => None,
        (true, Some(id)) => trials
            .iter()
            .find(|t| t["status"] == "OK" && t["trial_id"] == id),
        (true, None) => cards.iter().find(|c| c.2).map(|c| c.1),
    };
    let single_context = res.summary["views"][use_case]["single_context"]
        .as_bool()
        .unwrap_or_else(|| {
            picks.fastest.as_ref().is_some_and(|first| {
                trials
                    .iter()
                    .filter(|t| t["status"] == "OK")
                    .all(|t| context_of(t) == context_of(first))
            })
        });
    let heading = if !saved {
        "Trial picks"
    } else if compact {
        "Recommended profile"
    } else {
        "Performance"
    };
    d.panel(heading, ui::LINE, |d| {
        if let Some(info) = &info {
            let hex = match info.confidence {
                "High" => ui::GREEN,
                "Low" => ui::AMBER,
                _ => ui::SOFT,
            };
            d.styled(&format!("{} confidence", info.confidence), ui::bold(hex));
        }
        if let Some(trial) = winner {
            let title = cards
                .iter()
                .find(|c| c.1 == trial)
                .map(|c| pick_title(&c.0, single_context))
                .unwrap_or_default();
            let cached = info.as_ref().is_some_and(|i| i.cached) || trial["cached"] == true;
            let source = if cached { "Cached measurement" } else { "Local measurement" };
            let mut line = "✓ Saved".to_owned();
            if !title.is_empty() {
                line.push_str(&format!(" · {title}"));
            }
            d.styled(&format!("{line} · {source}"), ui::fg(ui::GREEN));
            d.gap();
            let tiles: Vec<(String, String, u32)> = metric_tiles(trial, metric, info.as_ref())
                .into_iter()
                .enumerate()
                .map(|(i, (name, value))| (name, value, if i == 0 { ui::ACCENT } else { ui::GREEN }))
                .collect();
            d.tiles(&tiles);
            d.gap();
            let depth = info.as_ref().and_then(|info| info.metric_depth);
            if compact {
                let settings: Vec<String> = ["kv", "spec", "max_context"]
                    .into_iter()
                    .filter_map(|k| trial["config"].get(k).map(|v| setting(k, Some(v))))
                    .collect();
                d.text(&settings.join(" · "));
                d.muted(&profile_note_with_depth(trial, metric, depth));
            } else {
                if let Some(comparison) = speed_comparison(trial, trials, metric) {
                    d.styled(&comparison, ui::fg(ui::FG));
                }
                d.text(&config_brief(trial));
                d.muted(&profile_note_with_depth(trial, metric, depth));
            }
        }
        if compact && saved {
            if let Some(info) = &info {
                d.gap();
                d.styled(info.reason, ui::fg(ui::FG));
                if let Some(note) = info.close_note {
                    d.muted(note);
                }
                if !info.anomalies.is_empty() {
                    d.warn("Review measurement warnings in Performance.");
                }
            }
            if single_context {
                d.muted(if goal == "auto" {
                    "Auto only compared successful trials at one context limit. The resident estimate is a capacity estimate. Choose Max context to test a larger window."
                } else {
                    "Only one context limit was measured successfully."
                });
            }
            if let Some(note) = lossy_config_note(&res.config) {
                d.warn(&note);
            }
            return;
        }
        if let Some(info) = &info {
            let saved_context = saved.then(|| res.config["models"][0]["max-context"].as_u64()).flatten();
            let limits = context_details(info, saved_context);
            let mut reason = info.reason.replace(" Select the trial for first-batch, warm and replay measurements.", "");
            if let Some(note) = winner
                .filter(|t| t["waves"].as_array().is_some_and(|w| !w.is_empty()))
                .and_then(|t| t["warmup_note"].as_str())
                .filter(|s| !s.is_empty())
            {
                reason = reason.replace(note, "");
            }
            d.gap();
            d.styled(reason.trim(), ui::fg(ui::FG));
            d.text(&limits);
            if let Some(note) = info.close_note {
                d.muted(note);
            }
            if !info.anomalies.is_empty() {
                d.styled("What lowered confidence", ui::bold(ui::AMBER));
                let advice = if info.anomalies.iter().any(|s| s.contains("Prefill")) {
                    "Prefill shows the median of accepted passes. Alternating speeds can reflect host memory pressure or file caching. Check free RAM and compare the individual passes."
                } else if info.anomalies.iter().any(|s| s.contains("varied")) {
                    "Use Repetitions to check stability on an idle machine. More passes alone cannot remove variability."
                } else {
                    "Choose a representative Benchmark workload. Extended check tests service and answers separately."
                };
                d.styled(advice, ui::fg(ui::FG));
                for anomaly in info.anomalies.iter() {
                    d.warn(&format!("• {anomaly}"));
                }
            }
        }
        if saved && let Some(note) = lossy_config_note(&res.config) {
            d.warn(&note);
        }
        d.gap();
        if !saved {
            d.muted("These trial results have no saved profile.");
        } else if goal == "all" {
            d.muted("The saved profile and picks are for the last goal in this run.");
        } else if single_context {
            d.muted(if goal == "auto" { "Auto only compared successful trials at one context limit. The resident estimate is a capacity estimate. Choose Max context to test a larger window." } else { "Only one context limit was measured successfully." });
        } else if goal == "auto" {
            d.muted("Auto saves the longest successful context if it reaches at least 97% of the balanced pick’s throughput. Otherwise it saves the balanced pick.");
        }
        let picked_warning = cards_value.as_ref().is_some_and(|c| !card_warnings(c).is_empty())
            || cards.iter().any(|c| has_anomalies(c.1));
        let other_warning = cards.iter().any(|c| Some(c.1) != winner && has_anomalies(c.1));
        if picked_warning && (!saved || other_warning) {
            d.warn("Some picks have measurement warnings. Check the trial table.");
        }
        for (title, trial, _) in &cards {
            if Some(*trial) == winner {
                continue;
            }
            d.gap();
            let title = pick_title(title, single_context);
            if !title.is_empty() {
                d.styled(&title, ui::bold(ui::FG));
            }
            let rates: Vec<String> = speed_metrics(trial, metric).iter().map(|(n, v)| format!("{n} {v}")).collect();
            d.text(&rates.join("   ·   "));
            d.muted(&config_brief(trial));
        }
    });
    true
}

fn command_root(app: &App, request: &crate::optimizer::RunRequest) -> PathBuf {
    crate::install::active_root(
        app.report.as_ref(),
        &app.settings.root,
        &app.settings.python,
    )
    .map(Path::to_path_buf)
    .unwrap_or_else(|| request.root_path())
}

fn saved_profile(app: &App, res: &ResultData, folder: &str, d: &mut Doc) {
    let Some(path) = res.config_path.as_ref().filter(|_| res.status == "done") else {
        d.panel("Run files", ui::LINE, |d| {
            d.muted("No profile was saved.");
            d.row(folder_item(folder).into_iter().collect());
        });
        return;
    };
    let path_text = path.to_string_lossy().into_owned();
    let command = res.request.as_ref().map(|request| {
        let bin = crate::install::bin_path(&command_root(app, request), "basalt");
        start_command(&bin.to_string_lossy(), &path_text)
    });
    d.panel("Saved profile", ui::LINE, |d| {
        d.styled(
            &saved_limits(&res.config, &res.outcome["gpu_labels"]),
            ui::fg(ui::FG),
        );
        if let Some(command) = &command {
            d.gap();
            d.muted("Start with:");
            d.code(command);
            if cfg!(windows) {
                d.muted("Keep the leading & to run a quoted path in PowerShell.");
            }
        }
        let mut row = Vec::new();
        if let Some(command) = &command {
            row.push(copy_item(
                "copy-command",
                "Copy command",
                command.clone(),
                "Command copied.",
            ));
        }
        row.push(copy_item(
            "copy-path",
            "Copy config path",
            path_text.clone(),
            "Config path copied.",
        ));
        if res.config.is_null() {
            d.warn("Could not read the saved configuration.");
        } else {
            row.push(copy_item(
                "copy-config",
                "Copy config JSON",
                json_pretty(&res.config),
                "Config JSON copied.",
            ));
        }
        row.extend(folder_item(folder));
        row.push(details_item(app));
        d.row(row);
        if app.show_details {
            d.code(&path_text);
            if !res.config.is_null() {
                d.code(&json_pretty(&res.config));
            }
        }
    });
}

fn trials_tab(app: &App, res: &ResultData, mut groups: Vec<(String, Vec<Value>)>, d: &mut Doc) {
    include_history(&mut groups, &res.ledger);
    if groups.is_empty() {
        d.muted(
            if matches!(res.status.as_str(), "cancelled" | "interrupted") {
                "The run stopped before a trial finished."
            } else {
                "No trials completed. See Diagnostics for details."
            },
        );
        return;
    }
    for (index, (use_case, trials)) in groups.iter().enumerate() {
        trial_group(app, res, index, use_case, trials, d);
        d.gap();
    }
}

fn finished_charts(d: &mut Doc, trials: &[Value], server: bool) {
    let (mut decode, mut prefill) = (Vec::new(), Vec::new());
    for t in trials.iter().filter(|t| t["status"] == "OK") {
        let id = t["trial_id"].as_str().unwrap_or("—");
        if let Some(v) = t["tg_tps"].as_f64().filter(|v| *v > 0.) {
            decode.push((id.to_owned(), v));
        }
        if server {
            if let Some(total) = t["agg_tps"].as_f64().filter(|v| *v > 0.) {
                prefill.push((id.to_owned(), total));
            }
        } else if let Some(depths) = t["pp_by_depth"].as_object().filter(|d| !d.is_empty()) {
            let mut sorted: Vec<(u64, f64)> = depths
                .iter()
                .filter_map(|(k, v)| Some((k.parse().ok()?, v.as_f64()?)))
                .collect();
            sorted.sort_by_key(|(depth, _)| *depth);
            prefill.extend(
                sorted
                    .into_iter()
                    .map(|(depth, rate)| (depth_label(id, depth), rate)),
            );
        } else if let Some(v) = t["pp_tps"].as_f64().filter(|v| *v > 0.) {
            prefill.push((id.to_owned(), v));
        }
    }
    d.columns(
        50,
        |d| chart(d, if server { "Per stream" } else { "Decode" }, &decode, 40),
        |d| chart(d, if server { "Total" } else { "Prefill" }, &prefill, 40),
    );
}

fn trial_group(
    app: &App,
    res: &ResultData,
    group: usize,
    use_case: &str,
    trials: &[Value],
    d: &mut Doc,
) {
    let metric = metric_key(use_case);
    let server = metric == "agg_tps";
    let stored = res.summary["views"][use_case]["labels"]["goal"]
        .as_str()
        .map(str::to_owned);
    let heading = if use_case == "single" && res.request.as_ref().is_some_and(|r| r.goal == "auto")
    {
        "Auto · single-stream trials".to_owned()
    } else {
        stored.unwrap_or_else(|| {
            Goal::ALL
                .iter()
                .find(|g| g.value() == use_case)
                .map_or_else(|| use_case.to_owned(), |g| g.label().to_owned())
        })
    };
    let rerun = res.record.as_ref().and_then(|record| {
        let mode = res
            .request
            .as_ref()
            .map_or_else(|| Mode::parse(&record.mode), |r| r.mode);
        let actions = result_actions(
            mode,
            &res.status,
            res.retry_problem(app.report.as_ref()).is_none(),
            app.active_run.is_some(),
            app.verify.is_some(),
            false,
            true,
        );
        actions.rerun_trial.then(|| record.id.clone())
    });
    d.panel(&heading, ui::LINE, |d| {
        d.muted(if server {
            SERVER_NOTE
        } else {
            "Select a trial to see all settings."
        });
        if trials.is_empty() {
            d.muted("No trials were recorded for this goal.");
            return;
        }
        finished_charts(d, trials, server);
        let changes = differences(&trials.iter().map(|t| &t["config"]).collect::<Vec<_>>());
        let replaced = replacements(trials);
        let ttft = trials
            .iter()
            .any(|t| ttft_ms_of(t).is_some_and(|ms| ms > 0.));
        let mut widths = vec![6u16, 13, 12, 12];
        let mut head = vec![
            "Trial",
            "Status",
            if server { "Per stream" } else { "Decode" },
            if server { "Total" } else { "Prefill" },
        ];
        if ttft {
            widths.push(9);
            head.push("TTFT");
        }
        widths.extend([9, 7]);
        head.extend(["Context", "Time"]);
        let head: Vec<String> = head.into_iter().map(String::from).collect();
        // Rows are full-width controls, so the table is two columns narrower inside.
        let line = d.table_line(&widths, &head);
        d.styled(&line, ui::bold(ui::MUTED));
        for (i, trial) in trials.iter().enumerate() {
            let id = trial["trial_id"].as_str().unwrap_or("—").to_owned();
            let status = trial["status"].as_str().unwrap_or("—").to_owned();
            let speed = |k: &str| {
                trial[k]
                    .as_f64()
                    .filter(|v| status == "OK" && *v > 0.)
                    .map_or_else(|| "—".into(), fmt_speed)
            };
            let shown = if trial["earlier"] == true {
                format!("{} (earlier)", trial_status(&status))
            } else {
                trial_status(&status).to_owned()
            };
            let mut cells = vec![
                id.clone(),
                shown,
                speed("tg_tps"),
                speed(if server { "agg_tps" } else { "pp_tps" }),
            ];
            if ttft {
                cells.push(fmt_ttft(ttft_ms_of(trial)));
            }
            cells.push(fmt_ctx(context_of(trial)));
            cells.push(format!(
                "{:.0}s",
                trial["elapsed_s"].as_f64().unwrap_or(0.0)
            ));
            let selected = format!("{use_case}\n{id}");
            let on = app.selected_trial.as_deref() == Some(selected.as_str());
            let line = d.table_line(&widths, &cells);
            let hex = if on {
                ui::ACCENT
            } else if status == "OK" {
                ui::FG
            } else {
                ui::AMBER
            };
            d.choice(
                format!("trial:{group}:{i}"),
                &line,
                ui::fg(hex),
                ui::act(move |a| {
                    let same = a.selected_trial.as_deref() == Some(selected.as_str());
                    a.selected_trial = (!same).then(|| selected.clone());
                }),
            );
            if on {
                trial_detail(res, use_case, trial, d);
                if let Some(note) = trial["power_note"].as_str() {
                    d.muted(note);
                } else if let (Some(mean), Some(peak), Some(rate)) = (
                    trial["mean_gpu_w"].as_f64(),
                    trial["peak_gpu_w"].as_f64(),
                    trial["tokens_per_joule"].as_f64(),
                ) {
                    let scope = if trial["gpu_joules"].is_number() {
                        "Scored batches"
                    } else {
                        "Whole trial including startup"
                    };
                    d.muted(&format!(
                        "  {scope} · {mean:.1} W average · {peak:.1} W peak · {rate:.3} tokens/J"
                    ));
                }
                if !has_anomalies(trial)
                    && let (Some(low), Some(high)) = (
                        trial["decode_mean_ci95"][0].as_f64(),
                        trial["decode_mean_ci95"][1].as_f64(),
                    )
                {
                    d.muted(&format!("  Mean decode 95% CI {low:.1}–{high:.1} t/s"));
                }
                if let (Some(tokens), Some(ms)) = (
                    trial["tokens_per_window"].as_f64(),
                    trial["ms_per_window"].as_f64(),
                ) {
                    d.muted(&format!("  {tokens:.2} tokens / {ms:.2} ms per window"));
                }
            }
            if let Some(new_id) = replaced.get(&id) {
                d.muted(&format!("  {id} · Replaced by {new_id}."));
            }
            let notes = saved_trial_notes(res, use_case, trial);
            let error = trial["error"].as_str().filter(|t| !t.is_empty());
            let warnings: Vec<String> = match &notes {
                Some(notes) => notes
                    .iter()
                    .filter(|n| n.warning && error != Some(n.text.as_str()))
                    .map(|n| n.text.clone())
                    .collect(),
                None => warning_texts(trial),
            };
            let mut offered = false;
            for text in warnings {
                d.warn(&format!("  {id} · {text}"));
                if !offered
                    && has_anomalies(trial)
                    && !replaced.contains_key(&id)
                    && let Some(record) = rerun.clone()
                {
                    let trial_id = id.clone();
                    d.row(vec![ui::button(
                        format!("rerun:{group}:{i}"),
                        "Rerun trial",
                        ui::act(move |a| {
                            a.start_stopped_run(&record, Resume::RetryTrial(trial_id.clone()))
                        }),
                    )]);
                    offered = true;
                }
            }
            if let Some(link) = trial["retry_reason"].as_str().and_then(retry_note) {
                d.muted(&format!("  {id} · {link}"));
            }
            if let Some(bytes) = trial["spill_bytes"].as_u64().filter(|n| *n > 0) {
                d.muted(&format!(
                    "  {id} · {:.1} GiB of experts on disk",
                    bytes as f64 / 1073741824.
                ));
            }
            if let Some(change) = changes.get(i).filter(|c| !c.is_empty()) {
                d.muted(&format!("  {id} · {change}"));
            }
            if let Some(error) = error {
                let skipped = status == "SKIP_PRED";
                if skipped
                    && trials[..i]
                        .iter()
                        .any(|p| p["status"] == "SKIP_PRED" && p["error"] == trial["error"])
                {
                    continue;
                }
                if skipped {
                    let ids: Vec<&str> = trials
                        .iter()
                        .filter(|o| o["status"] == "SKIP_PRED" && o["error"] == trial["error"])
                        .filter_map(|o| o["trial_id"].as_str())
                        .collect();
                    d.muted(&format!(
                        "  {} · Skipped during planning · {error}",
                        ids.join(", ")
                    ));
                    continue;
                }
                d.warn(&format!("  {id} · {}", readable_error(error)));
                let copied = error.to_owned();
                d.row(vec![ui::link(
                    format!("trial-err:{group}:{i}"),
                    "  Copy error",
                    ui::act(move |a| a.copy(copied.clone(), "Error copied.")),
                )]);
            }
        }
    });
}

fn trial_detail(res: &ResultData, use_case: &str, trial: &Value, d: &mut Doc) {
    let id = trial["trial_id"].as_str().unwrap_or("—");
    let status = trial_status(trial["status"].as_str().unwrap_or("—"));
    let failure = trial["error"].as_str().unwrap_or("").to_owned();
    let waves = trial["waves"].as_array();
    let notes: Vec<TrialNote> = saved_trial_notes(res, use_case, trial)
        .unwrap_or_else(|| legacy_trial_notes(trial))
        .into_iter()
        .filter(|n| failure.is_empty() || n.text != failure)
        .filter(|n| waves.is_none() || trial["warmup_note"].as_str() != Some(n.text.as_str()))
        .filter(|n| {
            waves.is_none()
                || ![
                    "First batch ·",
                    "Warm, fresh input ·",
                    "Replay (unscored) ·",
                    "Fresh follow-up ·",
                ]
                .iter()
                .any(|p| n.text.starts_with(p))
        })
        .collect();
    d.panel(
        &format!("Selected trial {id} · {status} · {use_case}"),
        ui::LINE,
        |d| {
            match trial["spill_bytes"].as_u64().filter(|n| *n > 0) {
                Some(bytes) => d.muted(&format!(
                    "{:.1} GiB of experts on disk · {} experts",
                    bytes as f64 / 1073741824.,
                    compact_value(&trial["spill_experts"])
                )),
                None => d.muted("The settings Forge recorded for this trial."),
            }
            if let Some(waves) = waves.filter(|w| !w.is_empty()) {
                let widths = [20u16, 10, 14, 16, 13];
                let head = d.table_line(
                    &widths,
                    &[
                        "Batch",
                        "Total t/s",
                        "Per stream t/s",
                        "First token (ms)",
                        "Cache hit (%)",
                    ]
                    .map(String::from),
                );
                d.styled(&head, ui::bold(ui::MUTED));
                for (i, w) in waves.iter().enumerate() {
                    let phase = if w["phase"] == "replay" {
                        "Replay (unscored)"
                    } else {
                        w["phase"].as_str().unwrap_or("Fresh")
                    };
                    let cells = [
                        format!("{} · {phase}", i + 1),
                        compact_value(&w["agg_tps"]),
                        compact_value(&w["tg_tps"]),
                        compact_value(&w["ttft_ms"]),
                        compact_value(&w["cache_hit_pct"]),
                    ];
                    let line = d.table_line(&widths, &cells);
                    d.text(&line);
                }
            }
            if !failure.is_empty() {
                d.warn(&failure);
                let copied = failure.clone();
                d.button(
                    "detail-error",
                    "Copy error",
                    ui::act(move |a| a.copy(copied.clone(), "Error copied.")),
                );
            }
            for note in &notes {
                d.styled(
                    &note.text,
                    ui::fg(if note.warning { ui::AMBER } else { ui::SOFT }),
                );
            }
            d.code(&json_pretty(trial.get("config").unwrap_or(trial)));
            d.button(
                "detail-close",
                "Close trial (Esc)",
                ui::act(|a| a.selected_trial = None),
            );
        },
    );
}

fn plan(app: &App, res: &ResultData, folder: &str, d: &mut Doc) {
    let doc = &res.outcome;
    if res.status == "cancelled" {
        d.panel("Preview canceled", ui::AMBER, |d| {
            d.muted("No plan was generated. Start the preview again when you are ready.");
        });
        return;
    }
    let blocked = doc["blocked"].is_string();
    let title = if blocked {
        "Preview unavailable"
    } else {
        "What Forge will test"
    };
    d.panel(title, ui::ACCENT, |d| {
        if blocked {
            d.muted("Forge stopped before running any trials.");
            d.warn(doc["blocked"].as_str().unwrap_or_default());
        } else if !doc.is_object() {
            d.muted("No plan document was returned.");
        } else {
            d.muted(&preview_scope(doc));
            for line in capability_lines(doc) {
                d.muted(&line);
            }
            for entry in doc["memory_previews"].as_array().into_iter().flatten() {
                d.gap();
                d.styled(
                    &format!("Estimated memory · {}", compact_value(&entry["title"])),
                    ui::bold(ui::FG),
                );
                for (line, _) in memory_lines(entry) {
                    d.muted(&line);
                }
            }
            plan_body(app, doc, d);
        }
        d.gap();
        let mut row = Vec::new();
        if doc.is_object() {
            row.push(copy_item(
                "copy-plan",
                "Copy plan JSON",
                json_pretty(doc),
                "Plan JSON copied.",
            ));
        }
        row.extend(folder_item(folder));
        d.row(row);
    });
}

fn plan_body(app: &App, doc: &Value, d: &mut Doc) {
    let value = ui::fg(ui::FG);
    if let Some(tokens) = doc["memory_context"]["tokens"].as_u64() {
        d.gap();
        d.styled(
            &format!("Capacity: {} tokens", grouped_number(tokens)),
            ui::bold(ui::FG),
        );
    }
    let line = |d: &mut Doc, label: &str, text: &str| d.pair(label, text, value);
    let plan_field = |d: &mut Doc, key: &str, one: &str, many: &str| {
        let text = plan_values(doc, key);
        if !text.is_empty() {
            let name = if text.contains(',') { many } else { one };
            d.pair(name, &text, value);
        }
    };
    line(
        d,
        "Model",
        &format!(
            "{} · {}",
            compact_value(&doc["model"]),
            compact_value(&doc["quant"])
        ),
    );
    let workload = match doc["use_case"].as_str() {
        Some("agents") => format!(
            "Multiple agents · {} prompts",
            workload_label(&doc["fixtures"])
        ),
        Some("multi-user") => format!("Multi-user · {} prompts", workload_label(&doc["fixtures"])),
        _ => workload_label(&doc["fixtures"]),
    };
    line(d, "Workload", &workload);
    if let Some(name) = doc["workload"]
        .as_str()
        .and_then(super::optimize::workload_name)
    {
        line(d, "Benchmark preference", name);
    }
    plan_field(d, "gpu_topology", "GPU mode", "GPU modes");
    if let Some(id) = doc["single_gpu"].as_u64().filter(|_| {
        doc["anchor"]["gpu_topology"].as_str().unwrap_or("single") == "single"
            || doc["candidates"]
                .as_array()
                .is_some_and(|rows| rows.iter().any(|c| c["gpu_topology"] == "single"))
    }) {
        line(
            d,
            "One card",
            &gpu_name(&doc["gpu_labels"], &id.to_string()),
        );
    }
    plan_field(d, "kv", "KV format", "KV formats");
    let estimate = &doc["memory_context"];
    if estimate.is_object() {
        let text = if let Some(tokens) = estimate["tokens"].as_u64() {
            format!(
                "{} tokens · {} KV · {} GPU mode · {} MiB host RAM + {} MiB reserve{}",
                grouped_number(tokens),
                compact_value(&estimate["kv"]),
                compact_value(&estimate["gpu_topology"]),
                grouped_number(estimate["host_mib"].as_u64().unwrap_or_default()),
                compact_value(&estimate["reserve_mib"]),
                if estimate["ple_io"] == "ram" {
                    " · table in RAM"
                } else {
                    ""
                }
            )
        } else {
            format!("Unavailable. {}", compact_value(&estimate["reason"]))
        };
        line(d, "Without SSD spill", &text);
    }
    plan_field(d, "max_context", "Context limit", "Context limits");
    let candidates = doc["candidates"].as_array().filter(|c| !c.is_empty());
    let size = if candidates.is_some() {
        "Profiles to test"
    } else {
        "Initial sample size"
    };
    line(d, size, &compact_value(&doc["planned_configs"]));
    if let Some(reps) = doc["reps"].as_u64() {
        let text = if reps >= 2 {
            format!(
                "{reps} initially, up to {} for variable or close results",
                reps.saturating_add(2)
            )
        } else {
            reps.to_string()
        };
        line(d, "Passes per profile", &text);
    }
    if let Some(text) = doc["gpu_comparison"].as_str() {
        line(d, "GPU comparison", text);
    }
    if let Some(text) = reference_text(&doc["reference"]) {
        line(d, "Starting reference (may differ from saved KV)", &text);
    }
    d.muted(if estimate["tokens"].is_number() {
        "Capacity is an estimate for one conversation. OS paging and other workloads can change it. Running the plan does not enforce this limit."
    } else {
        "Context is an estimate. Forge checks available memory again before benchmarking, so the tested limit can change."
    });
    d.row(vec![details_item(app)]);
    if let Some(candidates) = candidates {
        let changes = differences(&candidates.iter().collect::<Vec<_>>());
        for (i, candidate) in candidates.iter().enumerate() {
            d.gap();
            let name = if candidate["source"] == "stock" {
                "Basalt defaults".into()
            } else if candidate["source"] == "saved" {
                "Saved settings".into()
            } else {
                format!("Candidate {}", i + 1)
            };
            d.styled(&name, ui::bold(ui::ACCENT));
            let change = changes.get(i).filter(|c| !c.is_empty()).cloned();
            let text =
                change.unwrap_or_else(|| config_brief(&serde_json::json!({"config": candidate})));
            d.styled(&text, ui::fg(ui::FG));
            if app.show_details {
                d.code(&json_pretty(candidate));
            }
        }
    } else if doc["anchor"].is_object() {
        line(
            d,
            "Starting settings",
            &config_brief(&serde_json::json!({"config": doc["anchor"]})),
        );
        if app.show_details {
            d.code(&json_pretty(&doc["anchor"]));
        }
    }
    if app.show_details
        && let Some(factors) = doc["factors"].as_array()
    {
        line(
            d,
            "Sampling method",
            &compact_value(&doc["orthogonal_array"]),
        );
        d.heading(if factors.iter().any(|f| f["sampled"].is_array()) {
            "Settings in the initial sample"
        } else {
            "Available settings · Forge samples combinations"
        });
        for factor in factors {
            let name = factor["name"].as_str().unwrap_or("factor");
            let levels = factor
                .get("sampled")
                .unwrap_or(&factor["levels"])
                .as_array()
                .filter(|a| !a.is_empty())
                .map(|a| a.iter().map(compact_value).collect::<Vec<_>>().join(", "))
                .unwrap_or_else(|| "Engine default".into());
            let about = factor["description"]
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or(name)
                .replace('_', " ");
            d.pair(&about, &levels, ui::fg(ui::SOFT));
        }
    }
}

fn instant(app: &App, res: &ResultData, folder: &str, d: &mut Doc) {
    let path = res
        .config_path
        .as_ref()
        .filter(|_| res.status == "done")
        .map(|p| p.to_string_lossy().into_owned());
    let doc = &res.outcome;
    let valid = doc["valid"].as_bool();
    let config = if valid == Some(false) || res.status != "done" {
        Value::Null
    } else if !res.config.is_null() {
        res.config.clone()
    } else {
        doc.get("config").cloned().unwrap_or(Value::Null)
    };
    let good = res.status == "done" && valid != Some(false);
    d.panel(
        if good { "Instant profile" } else { "Run files" },
        ui::LINE,
        |d| {
            if good {
                d.muted("Built from the hardware probe and fit check, with no benchmarks.");
                let (text, hex) = if valid == Some(true) {
                    ("Passed", ui::GREEN)
                } else {
                    ("Not reported", ui::AMBER)
                };
                d.styled(&format!("Engine configuration check: {text}"), ui::fg(hex));
            } else {
                d.muted("No instant profile was saved.");
            }
            let mut row = Vec::new();
            if let Some(path) = &path {
                d.styled(&saved_limits(&config, &doc["gpu_labels"]), ui::fg(ui::FG));
                d.text(path);
                if let Some(request) = res.request.as_ref() {
                    let root = command_root(app, request);
                    let bin = crate::install::bin_path(&root, "basalt");
                    let command = start_command(&bin.to_string_lossy(), path);
                    d.muted("Start with:");
                    d.code(&command);
                    if cfg!(windows) {
                        d.muted("Keep the leading & to run a quoted path in PowerShell.");
                    }
                    row.push(copy_item(
                        "copy-command",
                        "Copy command",
                        command,
                        "Command copied.",
                    ));
                }
                row.push(copy_item(
                    "copy-path",
                    "Copy config path",
                    path.clone(),
                    "Config path copied.",
                ));
            }
            if config.is_object() {
                row.push(details_item(app));
                row.push(copy_item(
                    "copy-config",
                    "Copy config JSON",
                    json_pretty(&config),
                    "Config JSON copied.",
                ));
            }
            row.extend(folder_item(folder));
            d.row(row);
            if config.is_object() && app.show_details {
                d.code(&json_pretty(&config));
            }
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn selected_metric_tiles_use_workload_label_and_prefill_depth() {
        let info = Recommendation {
            reason: "Fastest prefill",
            confidence: "High",
            anomalies: Vec::new(),
            cached: false,
            resident_context: None,
            memory_note: None,
            startup_context: None,
            selected_context: 65536,
            metric_key: Some("pp_tps"),
            metric_label: Some("Prefill @ 65,536 tokens"),
            metric_text: Some("26,636.1 t/s"),
            metric_depth: Some(65536),
            close_note: Some("Close finish: both profiles measured consistently."),
        };
        let trial = json!({
            "tg_tps": 771.0,
            "pp_tps": 26983.8,
            "pp_by_depth": {"16384": 26983.8, "65536": 26636.1}
        });
        assert_eq!(
            metric_tiles(&trial, "tg_tps", Some(&info)),
            vec![
                ("Prefill @ 65,536 tokens".into(), "26,636.1 t/s".into()),
                ("Decode".into(), "771.0 t/s".into()),
            ]
        );
        assert!(
            profile_note_with_depth(&trial, "tg_tps", info.metric_depth)
                .contains("Prefill was measured at 65,536 tokens.")
        );
    }
}
