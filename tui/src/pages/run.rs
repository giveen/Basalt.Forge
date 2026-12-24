use crate::app::{App, Confirm, Modal, Page};
use crate::models::display_name;
use crate::optimizer::{Goal, LiveTrial, Mode};
use crate::ui::{self, Doc};

use super::*;

include!(concat!(env!("OUT_DIR"), "/run.rs"));

#[allow(dead_code)]
pub mod throughput {
    include!(concat!(env!("OUT_DIR"), "/throughput.rs"));
}
use throughput::{SERVER_NOTE, Series, depth_label, scale};

/// The sidebar card for the active run.
pub fn side_card(app: &App) -> Option<Vec<String>> {
    let run = app.active_run.as_ref()?;
    let model = run.request.model_path();
    let name = model
        .file_name()
        .map(|v| v.to_string_lossy().into_owned())
        .unwrap_or_default();
    let elapsed = fmt_duration(run.started.elapsed().as_secs());
    let title = if run.request.mode == Mode::Plan {
        "PREVIEW ●"
    } else {
        "RUNNING ●"
    };
    let detail = if run.request.mode == Mode::Run {
        let n = run.live_trials.len();
        format!("{n} trial{} · {elapsed}", if n == 1 { "" } else { "s" })
    } else {
        elapsed
    };
    Some(vec![title.into(), short_model(&name), detail])
}

/// Horizontal throughput bars, scaled to a rounded peak.
pub fn chart(d: &mut Doc, title: &str, series: &Series, limit: usize) {
    if series.is_empty() {
        return;
    }
    let shown = &series[series.len().saturating_sub(limit)..];
    let top = scale(shown.iter().map(|s| s.1).fold(0., f64::max));
    d.panel(&format!("{title} · t/s"), ui::LINE, |d| {
        for (label, value) in shown {
            d.bar(label, &fmt_speed(*value), value / top, ui::ACCENT);
        }
    });
}

fn live_series(trials: &[LiveTrial], server: bool) -> (Series, Series) {
    let mut decode = Vec::new();
    let mut prefill = Vec::new();
    for t in trials {
        if t.tg > 0. {
            decode.push((t.id.clone(), t.tg));
        }
        if server {
            if let Some(total) = t.aggregate {
                prefill.push((t.id.clone(), total));
            }
            continue;
        }
        if t.depths.is_empty() && t.pp > 0. {
            prefill.push((t.id.clone(), t.pp));
        }
        for (&depth, &speed) in &t.depths {
            prefill.push((depth_label(&t.id, depth), speed));
        }
    }
    (decode, prefill)
}

pub fn view(app: &App, d: &mut Doc) {
    let Some(run) = &app.active_run else {
        d.title("Current run");
        d.muted("No run is active.");
        d.button(
            "run-back",
            "Go to Optimize",
            ui::act(|a| a.navigate(Page::Optimize)),
        );
        return;
    };
    let elapsed = run.started.elapsed().as_secs();
    let previous = app
        .recent
        .iter()
        .find(|r| r.id == run.id)
        .map_or(0, |r| r.previous_secs);
    let file = run
        .request
        .model_path()
        .file_name()
        .map(|v| v.to_string_lossy().into_owned())
        .unwrap_or_default();
    let goal = Goal::ALL
        .into_iter()
        .find(|g| g.value() == run.request.goal)
        .map_or(run.request.goal.as_str(), |g| g.label());
    d.title(match run.request.mode {
        Mode::Plan => "Preparing preview",
        Mode::Instant => "Preparing instant profile",
        Mode::Run => "Running optimizer",
    });
    d.text(&format!(
        "{} · {goal} · {} · {}",
        display_name(&file),
        run.request.mode.label(),
        fmt_duration(elapsed)
    ));
    let stop = if run.request.mode == Mode::Plan {
        "Cancel preview"
    } else {
        "Stop run"
    };
    d.row(vec![ui::danger(
        "run-stop",
        stop,
        ui::act(|a| a.open_modal(Modal::Confirm(Confirm::Stop))),
    )]);
    d.gap();

    let server = crate::optimizer::metric_key(&run.request.goal) == "agg_tps";
    if run.request.mode == Mode::Run {
        stats(d, &run.live_trials, server, previous, elapsed);
        live(d, &run.live_trials, server);
        d.gap();
    }
    trials(d, run.request.mode, &run.live_trials, server);
    if let Some(line) = run
        .log
        .last()
        .filter(|l| l.err && l.text.starts_with("GPU comparison "))
    {
        d.text(&line.text);
    }
    d.gap();
    d.panel("Optimizer log", ui::LINE, |d| {
        d.muted("The full log is saved in the run folder.");
        let label = if app.show_log {
            "Hide output"
        } else {
            "Show output"
        };
        d.button("log-toggle", label, ui::act(|a| a.show_log = !a.show_log));
        if app.show_log {
            if run.log.is_empty() {
                d.muted("Waiting for output…");
            }
            for line in run.log.iter().skip(run.log.len().saturating_sub(220)) {
                d.styled(
                    &line.text,
                    ui::fg(if line.err { ui::SOFT } else { ui::SECOND }),
                );
            }
        }
    });
}

fn live(d: &mut Doc, list: &[LiveTrial], server: bool) {
    let running = list.last().filter(|t| t.status == "RUNNING");
    d.panel("Live throughput", ui::LINE, |d| {
        d.muted(if server {
            SERVER_NOTE
        } else {
            "Decode generates output. Prefill reads the prompt. Each chart has its own scale."
        });
        if let Some(t) = running {
            let stage = t.stage.as_deref().unwrap_or("Starting trial…");
            d.styled(&format!("{}  {stage}", t.id), ui::fg(ui::ACCENT));
            if let Some(percent) = stage
                .strip_prefix("Loading model ")
                .and_then(|s| s.strip_suffix('%'))
                .and_then(|s| s.parse::<u8>().ok())
            {
                d.bar(
                    "",
                    &format!("{percent}%"),
                    f64::from(percent) / 100.,
                    ui::ACCENT,
                );
            }
        }
        let (decode, prefill) = live_series(list, server);
        d.columns(
            50,
            |d| {
                plot(
                    d,
                    if server {
                        "Median per stream"
                    } else {
                        "Decode"
                    },
                    &decode,
                )
            },
            |d| plot(d, if server { "Total" } else { "Prefill" }, &prefill),
        );
    });
}

fn plot(d: &mut Doc, name: &str, series: &Series) {
    if series.is_empty() {
        d.panel(name, ui::LINE, |d| d.muted("Waiting for a measurement…"));
    } else {
        chart(d, name, series, 6);
    }
}

fn stats(d: &mut Doc, trials: &[LiveTrial], server: bool, previous: u64, elapsed: u64) {
    let (mut tg, mut pp, mut total, mut ctx) = (
        (0.0f64, false),
        (0.0f64, false),
        (0.0f64, false),
        (0u64, false),
    );
    for t in trials.iter().filter(|t| t.status == "OK") {
        if t.tg > tg.0 {
            tg = (t.tg, t.anomalies);
        }
        if t.pp > pp.0 {
            pp = (t.pp, t.anomalies);
        }
        if t.ctx > ctx.0 {
            ctx = (t.ctx, t.anomalies);
        }
        let agg = t.aggregate.unwrap_or(0.0);
        if agg > total.0 {
            total = (agg, t.anomalies);
        }
    }
    let note = |warn: bool, normal: &str| {
        if warn {
            "Best trial has a warning".to_owned()
        } else {
            normal.to_owned()
        }
    };
    let speed = |v: f64| if v > 0.0 { fmt_speed(v) } else { "—".into() };
    let second = if server { total } else { pp };
    d.panel("Progress", ui::ACCENT, |d| {
        let value = ui::bold(ui::FG);
        if previous > 0 {
            d.pair(
                "Total elapsed",
                &format!(
                    "{}  (excludes pauses)",
                    fmt_duration(previous.saturating_add(elapsed))
                ),
                value,
            );
        } else {
            d.pair(
                "Elapsed",
                &format!("{}  (wall clock)", fmt_duration(elapsed)),
                value,
            );
        }
        d.pair(
            "Trials",
            &format!("{}  (started so far)", trials.len()),
            value,
        );
        d.pair(
            if server {
                "Best stream median"
            } else {
                "Best decode"
            },
            &format!("{}  ({})", speed(tg.0), note(tg.1, "From passing trials")),
            value,
        );
        d.pair(
            if server { "Best total" } else { "Best prefill" },
            &format!(
                "{}  ({})",
                speed(second.0),
                note(second.1, "From passing trials")
            ),
            value,
        );
        let context = if ctx.0 > 0 {
            fmt_ctx(ctx.0)
        } else {
            "—".into()
        };
        d.pair(
            "Max context",
            &format!(
                "{context}  ({})",
                note(ctx.1, "Largest passing context setting")
            ),
            value,
        );
    });
}

fn trials(d: &mut Doc, mode: Mode, list: &[LiveTrial], server: bool) {
    d.panel("Trials", ui::LINE, |d| {
        if list.is_empty() {
            d.muted(match mode {
                Mode::Instant => "Probing the machine and writing the instant profile…",
                Mode::Plan => "Probing the machine and building the plan…",
                Mode::Run => "Checking hardware and choosing settings. The first trial can take a while to load and benchmark.",
            });
            return;
        }
        d.muted("Latest results appear first.");
        let replaced: std::collections::HashMap<String, String> = list
            .iter()
            .filter_map(|t| crate::pages::result::retry_link(t.retry.as_deref()?))
            .collect();
        let ttft = list.iter().any(|t| t.ttft_ms.is_some());
        let mut widths = vec![8u16, 12, 7, 12, 12];
        let mut head = vec!["Trial", "Status", "Earlier", if server { "Per stream" } else { "Decode" }, if server { "Total" } else { "Prefill" }];
        if ttft {
            widths.push(9);
            head.push("TTFT");
        }
        widths.extend([9, 8]);
        head.extend(["Context", "Time"]);
        let head: Vec<String> = head.into_iter().map(String::from).collect();
        let line = d.table_line(&widths, &head);
        d.styled(&line, ui::bold(ui::MUTED));
        for t in list.iter().rev() {
            let ok = t.status == "OK";
            let dash = || "—".to_owned();
            let rate = |v: f64| if v > 0. { fmt_speed(v) } else { "—".into() };
            let seconds = match t.started_at {
                Some(at) if t.status == "RUNNING" => at.elapsed().as_secs(),
                _ => t.elapsed,
            };
            let mut cells = vec![
                t.id.clone(),
                trial_status(&t.status).to_owned(),
                if t.earlier { "Earlier".into() } else { String::new() },
                if ok || t.status == "RUNNING" { rate(t.tg) } else { dash() },
                if server { t.aggregate.filter(|_| ok).map_or_else(dash, fmt_speed) } else if t.pp > 0. { rate(t.pp) } else { dash() },
            ];
            if ttft {
                cells.push(fmt_ttft(t.ttft_ms));
            }
            cells.push(if t.ctx > 0 { fmt_ctx(t.ctx) } else { dash() });
            cells.push(format!("{seconds}s"));
            let hex = match t.status.as_str() {
                "OK" => ui::FG,
                "RUNNING" => ui::ACCENT,
                "SKIP_PRED" => ui::MUTED,
                _ => ui::RED,
            };
            let line = d.table_line(&widths, &cells);
            d.styled(&line, ui::fg(hex));
            if let Some(stage) = t.stage.as_ref().filter(|_| t.status == "RUNNING") {
                d.muted(&format!("  {stage}"));
            }
            if let Some(new_id) = replaced.get(&t.id) {
                d.muted(&format!("  {} · Replaced by {new_id}.", t.id));
            }
            if let Some(reason) = &t.retry {
                let text = retry_note_text(reason);
                d.muted(&format!("  {} · {text}", t.id));
            }
            if t.anomalies {
                d.warn(&format!("  {} · Measurement warning", t.id));
            }
            if let Some(error) = &t.error {
                d.error(&format!("  {} · {}", t.id, crate::pages::result::readable_error(error)));
                let error = error.clone();
                d.row(vec![ui::link(format!("err:{}", t.id), "  Copy error", ui::act(move |a| a.copy(error.clone(), "Error copied.")))]);
            }
        }
    });
}

fn retry_note_text(reason: &str) -> String {
    crate::pages::result::retry_note(reason).unwrap_or_else(|| reason.to_owned())
}
