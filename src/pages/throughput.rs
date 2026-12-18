use crate::optimizer::LiveTrial;
use crate::theme::*;
use gpui::prelude::*;
use gpui::*;
use serde_json::Value;
use std::time::Duration;

type Series = Vec<(String, f64)>;

fn scale(peak: f64) -> f64 {
    if peak <= 0. || !peak.is_finite() {
        return 1.;
    }
    let unit = 10_f64.powf(peak.log10().floor() - 1.);
    (peak / unit).ceil() * unit
}

fn meter(key: String, fraction: f32, color: u32) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .h(px(10.))
        .rounded_full()
        .bg(rgb(HOVER))
        .child(div().h_full().rounded_full().bg(rgb(color)).with_animation(
            SharedString::from(key),
            Animation::new(Duration::from_millis(380)).with_easing(|t| 1. - (1. - t).powi(3)),
            move |bar, t| bar.w(relative(fraction.clamp(0., 1.) * t)),
        ))
}

fn plot(scope: &str, name: &'static str, color: u32, mut values: Series) -> Div {
    values.retain(|(_, v)| v.is_finite() && *v > 0.);
    let peak = values
        .iter()
        .rev()
        .take(6)
        .map(|(_, v)| *v)
        .fold(0., f64::max);
    let limit = scale(peak);
    let mut plot = col()
        .flex_1()
        .min_w(px(270.))
        .gap(px(9.))
        .p(px(14.))
        .bg(rgb(WELL))
        .rounded(px(8.))
        .child(
            row()
                .w_full()
                .justify_between()
                .child(label(name, 14., color).font_family("BasaltSemibold"))
                .child(label(
                    if values.len() > 6 {
                        "Latest 6 · tokens/s"
                    } else {
                        "Tokens/s"
                    },
                    11.5,
                    MUTED,
                )),
        );
    if values.is_empty() {
        return plot.child(label(
            if scope == "live" {
                "Waiting for a measurement…"
            } else {
                "No measurement recorded"
            },
            12.,
            SOFT,
        ));
    }
    for (id, value) in values.iter().rev().take(6).rev() {
        let text = if *value >= 1000. {
            format!("{value:.0}")
        } else {
            format!("{value:.2}")
        };
        plot = plot.child(
            row()
                .w_full()
                .gap(px(8.))
                .child(mono(id.clone(), 11.5, SECOND).w(px(94.)).flex_none())
                .child(meter(
                    format!("{scope}-{name}-{id}-{value}"),
                    (value / limit) as f32,
                    color,
                ))
                .child(mono(text, 12., FG).w(px(58.)).text_right().flex_none()),
        );
    }
    plot.child(
        row()
            .w_full()
            .pl(px(102.))
            .pr(px(66.))
            .justify_between()
            .child(mono("0", 10.5, MUTED))
            .child(mono(limit.to_string(), 10.5, MUTED)),
    )
}

fn charts(scope: &str, decode: Series, second: Series, server: bool) -> Div {
    row()
        .w_full()
        .items_start()
        .flex_wrap()
        .gap(px(12.))
        .child(plot(
            scope,
            if server {
                "Median per stream"
            } else {
                "Decode"
            },
            ACCENT,
            decode,
        ))
        .child(plot(
            scope,
            if server { "Total" } else { "Prefill" },
            GREEN,
            second,
        ))
}

pub(super) fn live(trials: &[LiveTrial], server: bool) -> Div {
    let running = trials.last().filter(|t| t.status == "RUNNING");
    let stage = running
        .and_then(|t| t.stage.as_deref())
        .unwrap_or("Starting trial…");
    let mut pane = panel().child(section_title(
        "Live throughput",
        if server {
            SERVER_NOTE
        } else {
            "Decode generates output. Prefill reads the prompt. Each chart has its own scale."
        },
    ));
    if let Some(t) = running {
        let mut status = row()
            .w_full()
            .gap(px(12.))
            .child(status_badge(t.id.clone(), ACCENT))
            .child(label(stage.to_string(), 12.5, SECOND));
        if let Some(percent) = stage
            .strip_prefix("Loading model ")
            .and_then(|s| s.strip_suffix('%'))
            .and_then(|s| s.parse::<u8>().ok())
        {
            status = status.child(meter(
                format!("load-{}-{percent}", t.id),
                f32::from(percent) / 100.,
                ACCENT,
            ));
        }
        pane = pane.child(status);
    }
    let (decode, second) = live_series(trials, server);
    pane.child(charts("live", decode, second, server))
}

fn depth_label(id: &str, depth: u64) -> String {
    if depth.is_multiple_of(1024) {
        format!("{id} · {}K", depth / 1024)
    } else {
        format!("{id} · {depth}")
    }
}

pub(super) const SERVER_NOTE: &str = "Per stream shows the median decode rate. Total counts tokens from all streams over wall time and determines the ranking.";

fn live_series(trials: &[LiveTrial], server: bool) -> (Series, Series) {
    let mut decode = Vec::new();
    let mut prefill = Vec::new();
    for t in trials
        .iter()
        .filter(|t| matches!(t.status.as_str(), "OK" | "RUNNING"))
    {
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

pub(super) fn finished(index: usize, trials: &[Value], server: bool) -> Option<Div> {
    let mut decode = Vec::new();
    let mut prefill = Vec::new();
    for t in trials.iter().filter(|t| t["status"] == "OK") {
        let id = t["trial_id"].as_str().unwrap_or("—");
        if let Some(v) = t["tg_tps"].as_f64().filter(|v| *v > 0.) {
            decode.push((id.to_string(), v));
        }
        if server {
            if let Some(total) = t["agg_tps"].as_f64().filter(|v| *v > 0.) {
                prefill.push((id.to_string(), total));
            }
            continue;
        }
        if let Some(depths) = t["pp_by_depth"].as_object().filter(|d| !d.is_empty()) {
            let mut sorted: Vec<_> = depths
                .iter()
                .filter_map(|(k, v)| Some((k.parse::<u64>().ok()?, v.as_f64()?)))
                .collect();
            sorted.sort_by_key(|(depth, _)| *depth);
            for (depth, rate) in sorted {
                prefill.push((depth_label(id, depth), rate));
            }
        } else if let Some(v) = t["pp_tps"].as_f64().filter(|v| *v > 0.) {
            prefill.push((id.to_string(), v));
        }
    }
    (!decode.is_empty() || !prefill.is_empty())
        .then(|| charts(&format!("result-{index}"), decode, prefill, server))
}

#[cfg(test)]
mod tests {
    use super::{live_series, scale};
    use crate::optimizer::parse_trial_line;

    #[test]
    fn server_stream_and_total_stay_distinct() {
        let trial =
            parse_trial_line("  [t002] OK tg=103.4 pp=0 ctx=65536 (12s) ttft=38ms agg=217.0")
                .unwrap();
        assert_eq!(trial.ttft_ms, Some(38.));
        let legacy = parse_trial_line("[t001] OK tg=70.7 pp=0 ctx=16384 (11s)").unwrap();
        let (streams, totals) = live_series(&[legacy, trial], true);
        assert_eq!(streams, vec![("t001".into(), 70.7), ("t002".into(), 103.4)]);
        assert_eq!(totals, vec![("t002".into(), 217.)]);
    }

    #[test]
    fn pass_updates_keep_separate_depths_and_skip_failed_trials() {
        let live = parse_trial_line(
            r#"[t002] RUNNING tg=63.40 pp=3755 ctx=67584 (91.5s) depths={"65536":3755,"32768":3207} stage=Pass 2 · Prefill at 65,536 tokens"#
        ).unwrap();
        assert!(live.error.is_none());
        assert_eq!(
            live.stage.as_deref(),
            Some("Pass 2 · Prefill at 65,536 tokens")
        );
        let failed = parse_trial_line("[t001] FAIL tg=42 pp=55 ctx=4096 (0s)").unwrap();
        let (decode, prefill) = live_series(&[failed, live], false);
        assert_eq!(decode, vec![("t002".into(), 63.4)]);
        assert_eq!(
            prefill,
            vec![("t002 · 32K".into(), 3207.), ("t002 · 64K".into(), 3755.)]
        );
    }

    #[test]
    fn chart_scale_has_headroom_for_small_and_large_rates() {
        assert_eq!(scale(0.), 1.);
        assert_eq!(scale(63.1), 64.);
        assert_eq!(scale(3754.81), 3800.);
    }
}
