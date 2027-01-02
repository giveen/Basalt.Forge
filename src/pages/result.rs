use crate::app::{Forge, json_pretty};
use crate::optimizer::{
    Mode, card_warnings, context_of, has_anomalies, metric_key, picks_from_cards, rate_of,
    ttft_ms_of,
};
use crate::settings::grouped_number;
use crate::state::{Page, ResultTab};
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

fn workload_label(value: &Value) -> String {
    value
        .as_str()
        .unwrap_or("Default")
        .split(',')
        .map(|name| match name {
            "conv" | "conversation" => "Conversation",
            "struct" => "Structured output",
            "prose" => "Prose",
            "coding" => "Coding",
            other => other,
        })
        .collect::<Vec<_>>()
        .join(" · ")
}

fn setting_value(key: &str, v: &Value) -> String {
    match (key, v.as_str()) {
        ("gpu_topology", Some("single")) => "One GPU".into(),
        ("gpu_topology", Some("peer")) => "Peer".into(),
        ("gpu_topology", Some("pool")) => "Pool".into(),
        ("gpu_topology", Some("split")) => "Split".into(),
        ("gpu_share", Some(ratio)) => ratio.replace(',', ":"),
        ("max_context" | "kv_resident" | "conversation_cache_min_tokens", _) if v.is_u64() => {
            format!("{} tokens", grouped_number(v.as_u64().unwrap()))
        }
        ("ple_row_cache" | "adapt_every" | "adapt_swaps", _) if v == 0 => "off".into(),
        ("adapt_every", _) if v == 1 => "every window".into(),
        ("adapt_every", _) if v.is_u64() => format!("every {v} windows"),
        ("ple_row_cache", _) if v.is_u64() => {
            format!("{} rows", grouped_number(v.as_u64().unwrap()))
        }
        ("resident_budget_gib", _) if v.is_number() => format!("{v} GiB"),
        (k, _) if k.ends_with("_mib") && v.is_u64() => {
            format!("{} MiB", grouped_number(v.as_u64().unwrap()))
        }
        ("spec", _) if v == 0 => "off".into(),
        _ if v.is_u64() => grouped_number(v.as_u64().unwrap()),
        _ => compact_value(v),
    }
}

fn setting(key: &str, value: Option<&Value>) -> String {
    let name = match key {
        "gpu_topology" => "GPU mode".into(),
        "gpu_share" => "GPU share".into(),
        "gpu_order" => "GPU order".into(),
        "max_context" => "Context".into(),
        "kv" => "KV".into(),
        "vision" => "Vision".into(),
        "spec" => "Draft window".into(),
        "max_running" => "Stream limit".into(),
        "resident_budget_gib" => "Expert budget".into(),
        "ram_reserve_mib" => "RAM reserve".into(),
        "vram_reserve_mib" => "GPU memory reserve".into(),
        "kv_pool" => "KV pool".into(),
        "kv_resident" => "Resident KV".into(),
        "suffix_draft" => "Suffix draft".into(),
        "ple_row_cache" => "Row cache".into(),
        "adapt_every" => "Expert swaps".into(),
        "conversation_cache_mib" => "Conversation cache".into(),
        "no_prompt_split" => "Disable prompt splitting".into(),
        "ple_io" => "PLE I/O".into(),
        other => other.replace('_', " "),
    };
    format!(
        "{name} {}",
        value
            .map(|v| setting_value(key, v))
            .unwrap_or_else(|| match key {
                "vision" => "off",
                "gpu_share" | "answer_room" => "auto",
                _ => "default",
            }
            .into())
    )
}

fn plan_values(doc: &Value, key: &str) -> String {
    let mut values = Vec::new();
    let mut add = |value: &Value| {
        let text = setting_value(key, value);
        if !value.is_null() && !values.contains(&text) {
            values.push(text);
        }
    };
    if let Some(candidates) = doc["candidates"].as_array().filter(|v| !v.is_empty()) {
        for cfg in candidates {
            add(&cfg[key]);
        }
    } else {
        add(&doc["anchor"][key]);
        if let Some(levels) = doc["factors"]
            .as_array()
            .and_then(|fs| fs.iter().find(|f| f["name"] == key))
            .and_then(|f| f.get("sampled").unwrap_or(&f["levels"]).as_array())
        {
            for level in levels {
                add(level);
            }
        }
    }
    if values.is_empty() {
        "Engine default".into()
    } else {
        values.join(" · ")
    }
}

fn plan_field(doc: &Value, key: &str, singular: &'static str, plural: &'static str) -> Div {
    let values = plan_values(doc, key);
    summary_line(
        if values.contains(" · ") {
            plural
        } else {
            singular
        },
        values,
    )
}

fn capability_lines(doc: &Value) -> Vec<String> {
    let caps = &doc["capabilities"];
    let Some(arch) = caps["arch"].as_str() else {
        return vec![];
    };
    let mut lines = vec![format!(
        "{} · Basalt {} · flags from {}",
        arch,
        caps["engine"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or("unknown build"),
        caps["flag_source"].as_str().unwrap_or("unknown source")
    )];
    for name in ["peer", "split"] {
        if let Some(reason) = caps["placement"][name].as_str() {
            lines.push(format!("{name} · {reason}"));
        }
    }
    if let Some(notes) = caps["strategy"].as_array() {
        lines.extend(notes.iter().filter_map(Value::as_str).map(str::to_owned));
    }
    lines
}

fn allocation_charts(entry: &Value) -> Vec<Div> {
    entry["cards"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|card| {
            let used = card["used"].as_u64().filter(|n| *n > 0)?;
            let mut bar = row()
                .w_full()
                .h(px(10.))
                .rounded(px(4.))
                .overflow_hidden()
                .bg(rgba(BORDER));
            let mut legend = row().flex_wrap().gap(px(10.));
            let mut left = used;
            for (key, value, color) in [
                ("Weights", &card["weights"], 0xf48352),
                ("Experts", &card["experts"]["bytes"], 0x56bda1),
                ("KV", &card["kv"]["bytes"], 0x769fea),
                ("Workspace", &card["workspace"], 0xc498ef),
                ("Runtime", &card["runtime"], 0xe6bd61),
                ("Vision", &card["vision"], 0xe78dbe),
            ] {
                let Some(bytes) = value.as_u64().filter(|v| *v > 0) else {
                    continue;
                };
                // Some engine versions report overlapping totals. Never stack those.
                left = left.checked_sub(bytes)?;
                bar = bar.child(
                    div()
                        .flex_none()
                        .h_full()
                        .w(relative(bytes as f32 / used as f32))
                        .bg(rgb(color)),
                );
                legend = legend.child(label(
                    format!("{key} {:.1}%", 100. * bytes as f64 / used as f64),
                    12.,
                    color,
                ));
            }
            if left == used {
                return None;
            }
            if left > 0 {
                legend = legend.child(label(
                    format!("Other {:.1}%", 100. * left as f64 / used as f64),
                    12.,
                    SOFT,
                ));
            }
            Some(
                col()
                    .w_full()
                    .gap(px(5.))
                    .child(label(
                        format!(
                            "GPU {} · share of required memory",
                            compact_value(&card["visible"])
                        ),
                        12.,
                        FG,
                    ))
                    .child(bar)
                    .child(legend),
            )
        })
        .collect()
}

fn memory_lines(entry: &Value) -> Vec<(String, Option<f32>)> {
    let gib = |v: &Value| {
        v.as_u64()
            .map(|n| format!("{:.2} GiB", n as f64 / 1073741824.))
            .unwrap_or_else(|| "unknown".into())
    };
    let mut lines = vec![(
        format!(
            "{} · {} tokens · {} KV · {}",
            compact_value(&entry["mode"]),
            entry["context"]
                .as_u64()
                .map(grouped_number)
                .unwrap_or_else(|| "unknown".into()),
            compact_value(&entry["kv"]),
            compact_value(&entry["verdict"])
        ),
        None,
    )];
    if let Some(why) = entry["why"].as_str().filter(|s| !s.is_empty()) {
        lines.push((why.to_owned(), None));
    }
    for card in entry["cards"].as_array().into_iter().flatten() {
        let ratio = card["used"]
            .as_u64()
            .zip(card["free"].as_u64())
            .filter(|(_, free)| *free > 0)
            .map(|(used, free)| used as f32 / free as f32);
        let mut title = format!(
            "GPU {} · {} needed · {} free",
            compact_value(&card["visible"]),
            gib(&card["used"]),
            gib(&card["free"])
        );
        if let (Some(used), Some(free)) = (card["used"].as_u64(), card["free"].as_u64()) {
            title.push_str(&format!(
                " · {:.2} GiB {}",
                used.abs_diff(free) as f64 / 1073741824.,
                if used > free { "short" } else { "remaining" }
            ));
        }
        if entry["shared"].is_object() {
            lines.push((
                format!(
                    "GPU {} · {} needed",
                    compact_value(&card["visible"]),
                    gib(&card["used"])
                ),
                None,
            ));
        } else {
            lines.push((title, ratio));
        }
        let parts = [
            ("Weights incl. drafter", &card["weights"]),
            ("Experts", &card["experts"]["bytes"]),
            ("KV", &card["kv"]["bytes"]),
            ("Workspace", &card["workspace"]),
            ("Runtime", &card["runtime"]),
            ("Vision", &card["vision"]),
            ("Kept free", &card["reserve"]),
        ]
        .into_iter()
        .filter(|(_, v)| v.as_u64().is_some_and(|n| n > 0))
        .map(|(name, v)| format!("{name} {}", gib(v)))
        .collect::<Vec<_>>();
        if !parts.is_empty() {
            lines.push((parts.join(" · "), None));
        }
    }
    let host = &entry["host"];
    if host["total"].is_u64() {
        lines.push((
            format!(
                "Host RAM · {} needed · {} available · {} for experts",
                gib(&host["total"]),
                gib(&host["available"]),
                gib(&host["expert_bytes"])
            ),
            None,
        ));
    }
    let pool = &entry["shared"];
    if let Some(left) = pool["remaining"].as_i64() {
        let fraction = pool["available"]
            .as_u64()
            .filter(|n| *n > 0)
            .map(|n| 1. - left as f32 / n as f32);
        lines.push((
            format!(
                "Unified memory · {} needed + {} reserved · {} available · {:.2} GiB {}",
                gib(&pool["used"]),
                gib(&pool["reserve"]),
                gib(&pool["available"]),
                left.unsigned_abs() as f64 / 1073741824.,
                if left < 0 { "short" } else { "remaining" }
            ),
            fraction,
        ));
    } else if entry["unified"] == true {
        lines.push((
            "Unified memory is shared by CPU and GPU. Do not add the estimates.".into(),
            None,
        ));
    }
    lines
}

fn preview_scope(doc: &Value) -> String {
    let count = doc["factors"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|f| f["levels"].as_array().is_some_and(|v| v.len() > 1))
        .count();
    let candidates = doc["candidates"].as_array().map_or(0, Vec::len);
    if candidates == 1 {
        "One profile is planned. This run can measure speed but cannot compare settings.".into()
    } else if candidates > 1 {
        "Compare the settings below. When several change together, the speed difference applies to the whole profile.".into()
    } else if let Some(factors) = doc["factors"]
        .as_array()
        .filter(|fs| !fs.is_empty() && fs.iter().all(|f| f["sampled"].is_array()))
    {
        let varied = factors
            .iter()
            .filter(|f| f["sampled"].as_array().is_some_and(|v| v.len() > 1))
            .count();
        format!(
            "The initial sample varies {varied} of {count} adjustable settings. Later tests can change the sample. When settings change together, their individual effects are estimates."
        )
    } else if count > 1 {
        format!(
            "Forge samples combinations of {count} adjustable settings. A short run can identify a good profile, but may miss the effect of individual settings."
        )
    } else {
        "Review the starting profile and the settings Forge will test.".into()
    }
}

fn differences(configs: &[&Value]) -> Vec<String> {
    let Some(first) = configs.first() else {
        return Vec::new();
    };
    let keys = configs
        .iter()
        .filter_map(|v| v.as_object())
        .flat_map(|m| m.keys())
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .filter(|key| {
            configs
                .iter()
                .skip(1)
                .any(|other| other.get(key.as_str()) != first.get(key.as_str()))
        })
        .collect::<Vec<_>>();
    configs
        .iter()
        .map(|cfg| {
            keys.iter()
                .map(|key| setting(key, cfg.get(key.as_str())))
                .collect::<Vec<_>>()
                .join(" · ")
        })
        .collect()
}

pub(super) fn readable_error(detail: &str) -> String {
    if let Some((_, rest)) = detail.split_once("Cannot use serving port ")
        && let Some((port, _)) = rest.split_once(':')
        && (detail.to_lowercase().contains("address already in use") || detail.contains("10048"))
    {
        return format!(
            "Port {port} is already in use. Choose another port or leave it blank to let Forge pick one."
        );
    }
    if detail.contains("would hold nothing") || detail.contains("no room for an expert") {
        return "This GPU split leaves a card with no room for experts. Choose a different GPU mode or use fewer GPUs.".into();
    }
    if detail.contains("--kv-pool") && detail.contains("needs") && detail.contains("available") {
        return "This configuration needs more GPU memory for the KV cache. Lower the context, choose a smaller KV format or use more GPUs.".into();
    }
    if detail.contains("expert cache") || detail.contains("not enough device memory") {
        return "This configuration needs more GPU memory. Lower the context, choose a smaller KV format or use more GPUs.".into();
    }
    detail.to_owned()
}

fn trial_leaders(trials: &[Value]) -> Vec<String> {
    let clean: Vec<_> = trials
        .iter()
        .filter(|t| {
            t["status"] == "OK"
                && !has_anomalies(t)
                && t["earlier"] != true
                && t["cached"] != true
                && t["fixtures"].is_string()
        })
        .collect();
    if clean.len() < 2 || clean.iter().any(|t| t["fixtures"] != clean[0]["fixtures"]) {
        return vec![];
    }
    let depth = clean[0]["pp_by_depth"]
        .as_object()
        .into_iter()
        .flat_map(|m| m.keys())
        .filter(|k| {
            clean
                .iter()
                .all(|t| t["pp_by_depth"][*k].as_f64().is_some_and(|v| v > 0.))
        })
        .filter_map(|s| s.parse::<u64>().ok())
        .max();
    let mut notes = Vec::new();
    for (metric, title) in [
        ("tg_tps", "Decode".to_owned()),
        ("context", "Context".to_owned()),
        (
            "pp_tps",
            format!("Prefill at {}", grouped_number(depth.unwrap_or_default())),
        ),
    ] {
        let value = |t: &Value| {
            if metric == "pp_tps" {
                depth.and_then(|d| t["pp_by_depth"][d.to_string()].as_f64())
            } else {
                t[metric].as_f64()
            }
        };
        let best = clean
            .iter()
            .filter_map(|t| value(t))
            .fold(0.0_f64, f64::max);
        let ids: Vec<_> = clean
            .iter()
            .filter(|t| value(t) == Some(best))
            .filter_map(|t| t["trial_id"].as_str())
            .collect();
        if best > 0. && !ids.is_empty() && ids.len() < clean.len() {
            notes.push(format!("{title} · {}", ids.join(", ")));
        }
    }
    notes
}

fn efficiency(trial: &Value) -> Option<String> {
    if let Some(note) = trial["power_note"].as_str() {
        return Some(note.to_owned());
    }
    let scope = if trial["gpu_joules"].is_number() {
        "Scored batches"
    } else {
        "Whole trial including startup"
    };
    let mean = trial["mean_gpu_w"].as_f64()?;
    let peak = trial["peak_gpu_w"].as_f64()?;
    let rate = trial["tokens_per_joule"].as_f64()?;
    let samples = trial["power_samples"].as_u64()?;
    Some(format!(
        "{scope} · {mean:.1} W average · {peak:.1} W peak · {rate:.3} tokens/J · {samples} samples"
    ))
}

fn trial_detail(trial: &Value) -> String {
    let mut parts = vec![config_brief(trial)];
    if !has_anomalies(trial)
        && let (Some(low), Some(high)) = (
            trial["decode_mean_ci95"][0].as_f64(),
            trial["decode_mean_ci95"][1].as_f64(),
        )
    {
        parts.push(format!("Mean decode 95% CI {low:.1}–{high:.1} t/s"));
    }
    if let Some(rate) = trial["acceptance_pct"]
        .as_f64()
        .filter(|_| trial["drafted"].is_number())
    {
        parts.push(format!("{rate:.1}% drafts accepted"));
    }
    if let (Some(tokens), Some(ms)) = (
        trial["tokens_per_window"].as_f64(),
        trial["ms_per_window"].as_f64(),
    ) {
        parts.push(format!("{tokens:.2} tokens / {ms:.2} ms per window"));
    }
    parts.join(" · ")
}

fn config_brief(trial: &Value) -> String {
    let Some(cfg) = trial.get("config").and_then(|v| v.as_object()) else {
        return String::new();
    };
    let keys = [
        "source",
        "kv",
        "spec",
        "max_context",
        "gpu_topology",
        "gpu_share",
        "gpu_order",
        "vision",
        "max_running",
        "resident_budget_gib",
        "kv_pool",
        "draft_experts",
    ];
    let mut parts = Vec::new();
    for key in keys {
        if let Some(value) = cfg.get(key) {
            parts.push(setting(key, Some(value)));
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
        .bg(rgb(WELL))
        .border_1()
        .border_color(rgba(BORDER_SUBTLE))
        .child(
            col()
                .id(id)
                .w_full()
                .max_h(px(max_h))
                .overflow_y_scroll()
                .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
                .p(px(10.))
                .child(
                    mono(json_pretty(value), 11., SECOND)
                        .line_height(px(17.))
                        .w_full()
                        .min_w_0(),
                ),
        )
}

pub(super) fn hardware_lines(probe: &Value) -> Vec<String> {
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
    if !cpu.is_empty() {
        lines.push(format!("CPU: {cpu}"));
    }
    let mut capacity = Vec::new();
    if cores > 0 {
        capacity.push(format!(
            "{cores} CPU core{}",
            if cores == 1 { "" } else { "s" }
        ));
    }
    if ram > 0 {
        capacity.push(format!("{:.0} GiB RAM", ram as f64 / 1024.0));
    }
    if !capacity.is_empty() {
        lines.push(capacity.join(" · "));
    }
    if let Some(gpus) = hw["gpus"].as_array() {
        for gpu in gpus {
            let name = gpu["name"].as_str().unwrap_or("GPU");
            let mib = gpu["vram_mib"].as_u64().unwrap_or(0);
            let idx = gpu["index"].as_u64().unwrap_or(0);
            lines.push(format!(
                "GPU {idx}: {name}{}",
                if mib > 0 {
                    format!(" ({:.0} GiB)", mib as f64 / 1024.0)
                } else {
                    String::new()
                }
            ));
        }
    }
    lines
}

fn show_decode_reference(goal: &str) -> bool {
    metric_key(goal) == "tg_tps" && goal != "all"
}

fn reference_text(reference: &Value) -> Option<String> {
    let rate = reference["decode_tps"].as_f64().filter(|v| *v > 0.)?;
    Some(format!(
        "{rate:.1} t/s · {} · {} · {} · {} KV · {}",
        workload_label(&reference["fixtures"]),
        reference["gpu"].as_str()?,
        reference["quant"].as_str()?,
        reference["kv"].as_str()?,
        reference["submitter"].as_str()?
    ))
}

// Merge only for display. Earlier attempts must never change the optimizer's picks.
fn include_history(groups: &mut Vec<(String, Vec<Value>)>, ledger: &[Value]) {
    for row in ledger {
        let Some(goal) = row["use_case"].as_str() else {
            continue;
        };
        if let Some((_, trials)) = groups.iter_mut().find(|(uc, _)| uc == goal) {
            if let Some(existing) = trials.iter_mut().find(|t| t["trial_id"] == row["trial_id"]) {
                existing["earlier"] = row["earlier"].clone();
            } else {
                trials.push(row.clone());
            }
        } else {
            groups.push((goal.to_owned(), vec![row.clone()]));
        }
    }
    for (_, trials) in groups {
        trials.sort_by_key(|t| {
            t["trial_id"]
                .as_str()
                .and_then(|s| s.strip_prefix('t')?.parse::<u64>().ok())
        });
    }
}

fn elapsed_text(res: &crate::artifacts::ResultData) -> Option<String> {
    let record = res.record.as_ref()?;
    if matches!(record.status.as_str(), "running" | "interrupted") {
        return None;
    }
    if let Some(secs) = record.elapsed_secs {
        if record.previous_secs > 0 {
            return Some(format!(
                "{} this session · {} total",
                crate::pages::run::fmt_duration(secs),
                crate::pages::run::fmt_duration(record.previous_secs.saturating_add(secs))
            ));
        }
        return Some(crate::pages::run::fmt_duration(secs));
    }
    // Older records include time spent stopped between attempts.
    let start = chrono::DateTime::parse_from_rfc3339(&record.created).ok()?;
    let end = chrono::DateTime::parse_from_rfc3339(&record.updated).ok()?;
    let secs = (end - start).num_seconds().max(0) as u64;
    Some(format!(
        "{} (includes pauses)",
        crate::pages::run::fmt_duration(secs)
    ))
}

fn summary_line(name: &'static str, value: String) -> Div {
    row()
        .w_full()
        .items_start()
        .justify_between()
        .gap(px(12.))
        .py(px(6.))
        .border_b_1()
        .border_color(rgba(DIVIDER))
        .child(label(name, 12., MUTED).flex_none())
        .child(mono(value, 11.5, FG).flex_1().min_w_0().text_right())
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

fn fact_card(title: &'static str, detail: &'static str, lines: Vec<String>) -> Div {
    // At the exact three-card breakpoint, a zero flex basis can leave GPUI
    // wrapping the text at its initial zero-width measurement.
    let mut card = panel()
        .w(px(300.))
        .flex_shrink_0()
        .flex_grow()
        .gap(px(8.))
        .child(section_title(title, detail));
    for line in lines {
        card = card.child(mono(line, 11.5, SOFT));
    }
    card
}

#[derive(serde::Deserialize)]
struct Recommendation<'a> {
    reason: &'a str,
    confidence: &'a str,
    #[serde(borrow, default)]
    anomalies: Vec<&'a str>,
    cached: bool,
    resident_context: Option<u64>,
    memory_note: Option<&'a str>,
    startup_context: Option<u64>,
    selected_context: u64,
    #[serde(borrow, default)]
    metric_key: Option<&'a str>,
    #[serde(borrow, default)]
    metric_label: Option<&'a str>,
    #[serde(borrow, default)]
    metric_text: Option<&'a str>,
    metric_depth: Option<u64>,
    #[serde(borrow, default)]
    close_note: Option<&'a str>,
}

fn recommendation(res: &crate::artifacts::ResultData) -> Option<Recommendation<'_>> {
    [&res.outcome, &res.summary]
        .into_iter()
        .find_map(|source| serde::Deserialize::deserialize(source.get("recommendation")?).ok())
}

fn context_value(tokens: Option<u64>) -> String {
    tokens
        .map(|n| format!("{} tokens", grouped_number(n)))
        .unwrap_or_else(|| "Not measured".to_string())
}

fn context_details(info: &Recommendation<'_>, saved_context: Option<u64>) -> String {
    let mut limits = Vec::new();
    if saved_context != Some(info.selected_context) {
        limits.push(format!(
            "Selected context {}",
            context_value(Some(info.selected_context))
        ));
    }
    if let Some(tokens) = info.resident_context {
        limits.push(if tokens == 0 {
            "Experts stream at any length".into()
        } else {
            format!("Resident estimate {}", context_value(Some(tokens)))
        });
    }
    if let Some(tokens) = info.startup_context {
        limits.push(format!("Startup estimate {}", context_value(Some(tokens))));
    }
    limits.join("   ·   ")
}

fn grouped_picks<'a>(
    picks: &'a crate::optimizer::Picks,
    saved: Option<&str>,
    titles: [&str; 3],
) -> Vec<(String, &'a Value, bool)> {
    let mut groups: Vec<(String, &Value, bool)> = Vec::new();
    for (key, title, trial) in [
        ("fastest", titles[0], &picks.fastest),
        ("balanced", titles[1], &picks.balanced),
        ("max_context", titles[2], &picks.max_context),
    ] {
        let Some(trial) = trial else { continue };
        if let Some((labels, _, marked)) = groups.iter_mut().find(|(_, other, _)| *other == trial) {
            labels.push_str(" · ");
            labels.push_str(title);
            *marked |= saved == Some(key);
        } else {
            groups.push((title.into(), trial, saved == Some(key)));
        }
    }
    groups
}

pub(super) fn retry_link(reason: &str) -> Option<(String, String)> {
    let rest = reason
        .strip_prefix("Re-measuring ")
        .or_else(|| reason.strip_prefix("Re-run of "))?;
    let (old, after) = rest.split_once(" as ")?;
    let old = old.trim();
    let new: String = after
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric())
        .collect();
    (old.starts_with('t') && new.starts_with('t') && old.len() > 1 && new.len() > 1)
        .then(|| (old.to_owned(), new.to_owned()))
}

fn replacements_from<'a>(
    trials: impl Iterator<Item = &'a Value>,
) -> std::collections::HashMap<String, String> {
    trials
        .filter_map(|trial| retry_link(trial["retry_reason"].as_str()?))
        .collect()
}

fn replacements(trials: &[Value]) -> std::collections::HashMap<String, String> {
    replacements_from(trials.iter())
}

fn result_has_anomalies(res: &crate::artifacts::ResultData) -> bool {
    let rows: Vec<&Value> = if let Some(trials) = res.outcome["trials"].as_array() {
        trials.iter().collect()
    } else if let Some(workloads) = res.summary["use_cases"].as_object() {
        workloads
            .values()
            .filter_map(Value::as_array)
            .flatten()
            .collect()
    } else {
        res.ledger.iter().collect()
    };
    let replaced = replacements_from(rows.iter().copied());
    rows.iter().any(|trial| {
        has_anomalies(trial)
            && !trial["trial_id"]
                .as_str()
                .is_some_and(|id| replaced.contains_key(id))
    })
}

fn speed_text(rate: f64) -> String {
    if !rate.is_finite() || rate <= 0. {
        return "Not measured".into();
    }
    super::fmt_speed(rate)
}

fn speed_metrics(trial: &Value, metric: &str) -> [(&'static str, String); 2] {
    let decode = speed_text(rate_of(trial, "tg_tps"));
    if metric == "agg_tps" {
        [
            ("Total throughput", speed_text(rate_of(trial, metric))),
            ("Median decode per stream", decode),
        ]
    } else {
        [
            ("Decode", decode),
            ("Prefill", speed_text(rate_of(trial, "pp_tps"))),
        ]
    }
}

fn metric_tiles(
    trial: &Value,
    metric: &str,
    info: Option<&Recommendation<'_>>,
) -> Vec<(String, String)> {
    let base = speed_metrics(trial, metric);
    let Some(info) = info else {
        return base
            .into_iter()
            .map(|(name, speed)| (name.to_owned(), speed))
            .collect();
    };
    let Some(label) = info.metric_label.filter(|label| !label.is_empty()) else {
        return base
            .into_iter()
            .map(|(name, speed)| (name.to_owned(), speed))
            .collect();
    };
    let Some(text) = info.metric_text.filter(|text| !text.is_empty()) else {
        return base
            .into_iter()
            .map(|(name, speed)| (name.to_owned(), speed))
            .collect();
    };
    let mut tiles = vec![(label.to_owned(), text.to_owned())];
    let secondary = if metric == "agg_tps" {
        if info.metric_key == Some("agg_tps") {
            base.get(1).or_else(|| base.first())
        } else {
            base.first()
        }
    } else if info.metric_key == Some("tg_tps") {
        base.get(1).or_else(|| base.first())
    } else {
        base.first()
    };
    if let Some((name, speed)) = secondary
        && *name != label
    {
        tiles.push(((*name).to_owned(), speed.clone()));
    }
    tiles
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
            super::fmt_ms(ttft)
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

fn speed_tiles(trial: &Value, metric: &str, info: Option<&Recommendation<'_>>) -> Div {
    row().w_full().gap(px(10.)).children(
        metric_tiles(trial, metric, info)
            .into_iter()
            .zip([ACCENT, GREEN])
            .map(|((name, rate), color)| {
                col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(2.))
                    .py(px(10.))
                    .px(px(14.))
                    .rounded(px(8.))
                    .bg(rgb(WELL))
                    .child(label(name, 13., color).font_family("BasaltSemibold"))
                    .child(mono(rate, 24., FG))
            }),
    )
}

fn speed_comparison(winner: &Value, trials: &[Value], metric: &str) -> Option<String> {
    let rate = rate_of(winner, metric);
    let other = trials
        .iter()
        .filter(|t| {
            t["status"] == "OK"
                && t["trial_id"] != winner["trial_id"]
                && t["fixtures"] == winner["fixtures"]
                && ["ram_experts_mib", "spill_bytes"].iter().all(|k| {
                    (t[*k].as_f64().unwrap_or_default() > 0.)
                        == (winner[*k].as_f64().unwrap_or_default() > 0.)
                })
                && (t["fit_verdict"] == "ram") == (winner["fit_verdict"] == "ram")
        })
        .map(|t| rate_of(t, metric))
        .fold(0., f64::max);
    if rate <= 0. || other <= 0. {
        return None;
    }
    Some(if rate == other {
        "The saved profile tied for the highest measured speed.".into()
    } else if rate > other {
        format!(
            "The saved profile was {:.1}% faster than the next fastest profile.",
            (rate / other - 1.) * 100.
        )
    } else {
        format!(
            "The saved profile was {:.1}% slower than the fastest trial.",
            (1. - rate / other) * 100.
        )
    })
}

fn pick_title(title: &str, single_context: bool) -> String {
    if !single_context {
        return title.to_owned();
    }
    title
        .split(" · ")
        .filter(|part| *part != "Longest tested")
        .collect::<Vec<_>>()
        .join(" · ")
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct ResultActions {
    resume: bool,
    verify: bool,
    verifying: bool,
    rerun_trial: bool,
}

fn result_actions(
    mode: Mode,
    status: &str,
    has_record: bool,
    active_run: bool,
    verifying: bool,
    can_verify: bool,
    flagged: bool,
) -> ResultActions {
    let stopped = matches!(status, "cancelled" | "interrupted");
    ResultActions {
        resume: mode == Mode::Run && stopped && has_record && !active_run && !verifying,
        verify: can_verify && !active_run && !verifying,
        verifying: can_verify && verifying,
        rerun_trial: mode == Mode::Run && has_record && !active_run && !verifying && flagged,
    }
}

fn anomaly_values(trial: &Value) -> Vec<String> {
    let value_text = |value: &Value| -> Option<String> {
        let text = match value {
            Value::String(text) => text.clone(),
            other => other.to_string().trim_matches('"').to_owned(),
        };
        (!text.is_empty()).then_some(text)
    };
    match trial.get("anomalies") {
        Some(Value::Array(items)) => items.iter().filter_map(value_text).collect(),
        Some(Value::Null) | None => Vec::new(),
        Some(other) => value_text(other).into_iter().collect(),
    }
}

fn warning_texts(trial: &Value) -> Vec<String> {
    anomaly_values(trial)
}

pub(super) fn retry_note(reason: &str) -> Option<String> {
    let (old, _) = retry_link(reason)?;
    if reason.starts_with("Re-measuring ") {
        Some(format!("Re-measure of {old}."))
    } else {
        Some(format!(
            "Re-run of {old}. The earlier trial stopped before it finished."
        ))
    }
}

fn legacy_pick_cards(trials: &[Value], metric: &str) -> Option<Value> {
    let picks = crate::optimizer::select_picks(trials, metric);
    if picks.fastest.is_none() && picks.balanced.is_none() && picks.max_context.is_none() {
        return None;
    }
    let card = |title: &str, trial: Option<&Value>| -> Value {
        match trial {
            Some(trial) => serde_json::json!({
                "trial_id": trial.get("trial_id").cloned().unwrap_or(Value::Null),
                "title": title,
                "warnings": warning_texts(trial),
            }),
            None => Value::Null,
        }
    };
    Some(serde_json::json!({
        "fastest": card("Fastest", picks.fastest.as_ref()),
        "balanced": card("Balanced", picks.balanced.as_ref()),
        "max_context": card("Longest tested", picks.max_context.as_ref()),
    }))
}

fn pick_cards_for(
    res: &crate::artifacts::ResultData,
    use_case: &str,
    trials: &[Value],
) -> Option<Value> {
    let has_pick = |cards: &Value| {
        cards.as_object().is_some_and(|cards| {
            ["fastest", "balanced", "max_context"]
                .iter()
                .any(|key| cards.get(*key).is_some_and(|entry| !entry.is_null()))
        })
    };
    if let Some(cards) = res
        .summary
        .get("views")
        .and_then(|views| views.get(use_case))
        .and_then(|view| view.get("picks"))
        && has_pick(cards)
    {
        return Some(cards.clone());
    }
    if let Some(cards) = res.ledger_picks.get(use_case)
        && has_pick(cards)
    {
        return Some(cards.clone());
    }
    legacy_pick_cards(trials, metric_key(use_case))
}

#[derive(Clone, Debug, PartialEq)]
struct TrialNote {
    text: String,
    warning: bool,
}

fn saved_trial_notes(
    res: &crate::artifacts::ResultData,
    use_case: &str,
    trial: &Value,
) -> Option<Vec<TrialNote>> {
    let id = trial["trial_id"].as_str()?;
    let raw = res
        .summary
        .get("views")?
        .get(use_case)?
        .get("trial_notes")?
        .get(id)?
        .as_array()?;
    Some(
        raw.iter()
            .filter_map(|item| {
                let mut text = item.get("text")?.as_str()?.to_owned();
                let mut warning = item
                    .get("warning")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                if let Some(short) = retry_note(&text) {
                    text = short;
                    warning = false;
                }
                Some(TrialNote { text, warning })
            })
            .collect(),
    )
}

fn legacy_trial_notes(trial: &Value) -> Vec<TrialNote> {
    let mut notes: Vec<TrialNote> = warning_texts(trial)
        .into_iter()
        .map(|text| TrialNote {
            text,
            warning: true,
        })
        .collect();
    if let Some(reason) = trial["retry_reason"].as_str()
        && let Some(note) = retry_note(reason)
    {
        notes.push(TrialNote {
            text: note,
            warning: false,
        });
    }
    let mut add = |text: String| {
        notes.push(TrialNote {
            text,
            warning: false,
        });
    };
    if let Some(factor) = trial["refinement"]["factor"].as_str() {
        add(format!(
            "Changed {factor} from {}.",
            compact_value(&trial["refinement"]["from"])
        ));
    }
    if let Some(extra) = trial["extra_reps"].as_u64().filter(|value| *value > 0) {
        add(format!("Added {extra} passes due to variation."));
    }
    if let Some(waves) = trial["waves"].as_array() {
        for wave in waves {
            let phase = match wave["phase"].as_str() {
                Some("cold") => "First batch",
                Some("warm") => "Warm, fresh input",
                Some("replay") => "Replay (unscored)",
                _ => "Fresh follow-up",
            };
            let hit = wave["cache_hit_pct"]
                .as_f64()
                .map_or_else(|| "unknown".into(), |n| format!("{n:.1}%"));
            add(format!(
                "{phase} · {} total t/s, {} t/s per stream, {} ms to first token, cache hit {hit}.",
                compact_value(&wave["agg_tps"]),
                compact_value(&wave["tg_tps"]),
                compact_value(&wave["ttft_ms"])
            ));
        }
    }
    if let Some(depths) = trial["pp_by_depth"].as_object() {
        let mut rows: Vec<_> = depths
            .iter()
            .filter_map(|(k, v)| Some((k.parse::<u64>().ok()?, v.as_f64()?)))
            .collect();
        rows.sort_by_key(|row| row.0);
        if !rows.is_empty() {
            add("Prefill ".to_owned()
                + &rows
                    .iter()
                    .map(|(depth, rate)| {
                        format!(
                            "at {} tokens {} t/s",
                            grouped_number(*depth),
                            super::fmt_fixed(*rate, 2)
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(", "));
        }
    }
    if let Some(repeat) = trial["repeat_tg_tps"].as_f64() {
        add(format!(
            "First pass {} t/s, repeat median {repeat:.2} t/s.",
            compact_value(&trial["first_tg_tps"])
        ));
    }
    notes
}

fn profile_summary(
    res: &crate::artifacts::ResultData,
    use_case: &str,
    trials: &[Value],
    metric: &str,
    saved: bool,
    goal: &str,
    compact: bool,
) -> Option<Div> {
    let info = recommendation(res).filter(|_| res.status == "done");
    let cards_value = pick_cards_for(res, use_case, trials);
    let picks = cards_value
        .as_ref()
        .map(|cards| picks_from_cards(cards, trials))
        .unwrap_or_default();
    if picks.fastest.is_none() && info.is_none() {
        return None;
    }
    let key = |name: &str| {
        [&res.outcome, &res.summary]
            .into_iter()
            .find_map(|doc| doc["recommendation"][name].as_str())
    };
    let saved_key = if saved {
        key("pick")
            .map(str::to_owned)
            .or_else(|| crate::optimizer::saved_pick(trials, metric).map(|pick| pick.0))
    } else {
        None
    };
    let pick_titles = [
        cards_value
            .as_ref()
            .and_then(|cards| cards["fastest"]["title"].as_str())
            .unwrap_or("Fastest"),
        cards_value
            .as_ref()
            .and_then(|cards| cards["balanced"]["title"].as_str())
            .unwrap_or("Balanced"),
        cards_value
            .as_ref()
            .and_then(|cards| cards["max_context"]["title"].as_str())
            .unwrap_or("Longest tested"),
    ];
    let cards = grouped_picks(&picks, saved_key.as_deref(), pick_titles);
    let winner = match (saved, key("trial_id")) {
        (false, _) => None,
        (true, Some(id)) => trials
            .iter()
            .find(|t| t["status"] == "OK" && t["trial_id"] == id),
        (true, None) => cards
            .iter()
            .find(|(_, _, marked)| *marked)
            .map(|(_, t, _)| *t),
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
    let mut header = row().w_full().gap(px(8.)).child(
        section_title(
            if !saved {
                "Trial picks"
            } else if compact {
                "Recommended profile"
            } else {
                "Performance"
            },
            "",
        )
        .flex_1(),
    );
    if let Some(info) = &info {
        let color = match info.confidence {
            "High" => GREEN,
            "Low" => AMBER,
            _ => SOFT,
        };
        header = header.child(status_pill(
            format!("{} confidence", info.confidence),
            color,
        ));
    }
    let mut card = panel().gap(px(10.)).child(header);
    if let Some(trial) = winner {
        let mut badges = row()
            .w_full()
            .gap(px(8.))
            .child(status_pill("Saved", GREEN));
        if let Some((title, _, _)) = cards.iter().find(|(_, t, _)| *t == trial) {
            let title = pick_title(title, single_context);
            if !title.is_empty() {
                badges = badges.child(label(title, 13., FG).font_family("BasaltMedium"));
            }
        }
        let source = if info.as_ref().is_some_and(|i| i.cached) || trial["cached"] == true {
            "Cached measurement"
        } else {
            "Local measurement"
        };
        card = card
            .child(badges.child(label(source, 12., MUTED)))
            .child(speed_tiles(trial, metric, info.as_ref()));
        let depth = info.as_ref().and_then(|info| info.metric_depth);
        if compact {
            let settings = ["kv", "spec", "max_context"]
                .into_iter()
                .filter_map(|key| trial["config"].get(key).map(|v| setting(key, Some(v))))
                .collect::<Vec<_>>()
                .join(" · ");
            card = card
                .child(label(settings, 13., SOFT))
                .child(label(profile_note_with_depth(trial, metric, depth), 12., MUTED).w_full());
        } else {
            card = card
                .when_some(speed_comparison(trial, trials, metric), |d, comparison| {
                    d.child(label(comparison, 13., FG))
                })
                .child(label(config_brief(trial), 13., SOFT).w_full())
                .child(label(profile_note_with_depth(trial, metric, depth), 12., MUTED).w_full());
        }
    }
    if compact && saved {
        if let Some(info) = info {
            card = card.child(label(info.reason.to_owned(), 13., FG).w_full());
            if let Some(note) = info.close_note {
                card = card.child(label(note.to_owned(), 12., MUTED).w_full());
            }
            if !info.anomalies.is_empty() {
                card = card.child(label(
                    "Review measurement warnings in Performance.",
                    13.,
                    AMBER,
                ));
            }
        }
        if single_context {
            card = card.child(label(
                if goal == "auto" {
                    "Auto only compared successful trials at one context limit. The resident estimate is a capacity estimate. Choose Max context to test a larger window."
                } else {
                    "Only one context limit was measured successfully."
                },
                12.,
                MUTED,
            ).w_full());
        }
        if let Some(note) = lossy_config_note(&res.config) {
            card = card.child(label(note, 13., AMBER).w_full());
        }
        return Some(card);
    }
    if let Some(info) = info {
        let saved_context = saved
            .then(|| res.config["models"][0]["max-context"].as_u64())
            .flatten();
        let limits = context_details(&info, saved_context);
        let mut reason = info.reason.replace(
            " Select the trial for first-batch, warm and replay measurements.",
            "",
        );
        if let Some(note) = winner
            .filter(|t| t["waves"].as_array().is_some_and(|waves| !waves.is_empty()))
            .and_then(|t| t["warmup_note"].as_str())
            .filter(|s| !s.is_empty())
        {
            reason = reason.replace(note, "");
            reason
                .push_str(" The first batch was slower. All fresh batches count toward the score.");
        }
        card = card.child(label(reason, 13., FG).w_full())
        .when(!limits.is_empty(), |d| d.child(label(limits, 12., SOFT).w_full()))
        .when_some(info.close_note, |d, note| d.child(label(note.to_owned(), 12., MUTED).w_full()))
        .when_some(info.memory_note, |d, note| d.child(label(memory_label(note, &res.outcome["gpu_labels"]), 12., MUTED).w_full()))
        .when(!info.anomalies.is_empty(), |d| {
            d.child(label("What lowered confidence", 13., AMBER).font_family("BasaltMedium"))
                .child(label(if info.anomalies.iter().any(|s| s.contains("Prefill")) {
                    "Prefill shows the median of accepted passes. Alternating speeds can reflect host memory pressure or file caching. Check free RAM and compare the individual passes."
                } else if info.anomalies.iter().any(|s| s.contains("varied")) {
                    "Use Repetitions to check stability on an idle machine. More passes alone cannot remove variability."
                } else {
                    "Choose a representative Benchmark workload. Extended check tests service and answers separately."
                }, 13., FG).w_full())
                .children(
                    info.anomalies
                        .into_iter()
                        .map(|warning| label(warning.to_owned(), 13., SOFT).w_full()),
                )
        });
    }
    if !saved {
        card = card.child(label(
            "These trial results have no saved profile.",
            12.,
            MUTED,
        ));
    } else if goal == "all" {
        card = card.child(label(
            "The saved profile and picks are for the last goal in this run.",
            12.,
            MUTED,
        ));
    } else if single_context {
        card = card.child(label(
            if goal == "auto" { "Auto only compared successful trials at one context limit. The resident estimate is a capacity estimate. Choose Max context to test a larger window." } else { "Only one context limit was measured successfully." },
            12.,
            MUTED,
        ));
    } else if goal == "auto" {
        card = card.child(label("Auto saves the longest successful context if it reaches at least 97% of the balanced pick’s throughput. Otherwise it saves the balanced pick.", 12., MUTED));
    }
    let picked_warning = cards_value
        .as_ref()
        .is_some_and(|cards| !card_warnings(cards).is_empty())
        || cards.iter().any(|(_, trial, _)| has_anomalies(trial));
    let other_pick_warning = cards
        .iter()
        .any(|(_, trial, _)| Some(*trial) != winner && has_anomalies(trial));
    if picked_warning && (!saved || other_pick_warning) {
        card = card.child(label(
            "Some picks have measurement warnings. Check the trial table.",
            12.,
            AMBER,
        ));
    }
    if saved && let Some(note) = lossy_config_note(&res.config) {
        card = card.child(label(note, 13., AMBER).w_full());
    }
    for (title, trial, _) in cards {
        if Some(trial) == winner {
            continue;
        }
        let title = pick_title(&title, single_context);
        let rates = speed_metrics(trial, metric)
            .map(|(name, speed)| format!("{name} {speed}"))
            .join("   ·   ");
        let mut entry = col()
            .w_full()
            .border_t_1()
            .border_color(rgba(BORDER))
            .pt(px(9.))
            .gap(px(4.));
        if !title.is_empty() {
            entry = entry.child(label(title, 13., FG).font_family("BasaltSemibold"));
        }
        card = card.child(entry.child(mono(rates, 12., SOFT)).child(mono(
            config_brief(trial),
            11.,
            MUTED,
        )));
    }
    Some(card)
}

impl ResultTab {
    fn tabs(mode: Mode) -> impl Iterator<Item = (Self, &'static str, &'static str)> {
        use ResultTab::*;
        [
            (Summary, "Summary", "result-summary"),
            (Performance, "Performance", "result-performance"),
            (Memory, "Memory", "result-memory"),
            (Trials, "Trials", "result-trials"),
            (Diagnostics, "Diagnostics", "result-diagnostics"),
        ]
        .into_iter()
        .filter(move |(tab, _, _)| mode == Mode::Run || !matches!(tab, Performance | Trials))
    }
}

fn check_status(res: &crate::artifacts::ResultData, details: bool) -> Div {
    let checks = &res.checks;
    let mut view = col().w_full().gap(px(8.));
    if checks.unsaved {
        view = view.child(label(
            "Check results could not be saved. Reopening this run will show the previous record.",
            13.,
            AMBER,
        ));
    }
    if checks.unreadable {
        view = view.child(label(
            "A saved check could not be read. Verify the profile again.",
            13.,
            AMBER,
        ));
    }
    for (extended, title, check) in [
        (false, "Profile check", &checks.basic),
        (true, "Extended check", &checks.extended),
    ] {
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
        let color = if passed { GREEN } else { AMBER };
        let mut block = col().w_full().gap(px(4.)).child(label(
            format!("{title} {verdict} · {}", check.date),
            13.,
            color,
        ));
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
            block = block.child(label(message, 13., AMBER));
        }
        if details {
            let env = &check.environment;
            block = block
                .child(label(
                    format!(
                        "Forge {} · Engine {} · Driver {}",
                        env.optimizer, env.engine_version, env.driver
                    ),
                    12.,
                    MUTED,
                ))
                .child(verify_panel(
                    false,
                    check.error.as_ref(),
                    check.report.as_ref(),
                ));
        }
        view = view.child(block);
    }
    if checks.extended.is_none()
        && let Some(date) = &res.extended_pass
    {
        view = view.child(label(format!("Extended check passed · {date} · Historical result. Verify again to record this environment."),13.,AMBER));
    } else if checks.extended.is_none() && checks.basic.is_none() && !checks.unreadable {
        view = view.child(label("No profile check recorded.", 13., MUTED));
    }
    view
}

fn verify_panel(
    running: bool,
    error: Option<&String>,
    report: Option<&crate::verify::VerifyReport>,
) -> Div {
    let mut card = panel().child(section_title(
        "Profile check",
        "Forge times code, prose and chat with reasoning off. Vision profiles also receive an image. Extended checks measure service under load and test specific answers separately.",
    ));
    if running {
        return card.child(
            row()
                .gap(px(8.))
                .child(icon("clock").size(px(14.)).text_color(rgb(ACCENT)))
                .child(
                    label(
                        "Starting basalt serve and running the prompts. The first model load can take a while.",
                        13.,
                        SOFT,
                    )
                    .w_full()
                    .min_w_0(),
                ),
        );
    }
    if let Some(error) = error {
        card = card.child(
            row()
                .items_start()
                .gap(px(8.))
                .child(icon("x").size(px(14.)).text_color(rgb(RED)).mt(px(2.)))
                .child(label(error.clone(), 13., RED).w_full().min_w_0()),
        );
    }
    let Some(report) = report else {
        return card;
    };
    if !report.quality.is_empty() {
        let passed = report
            .quality
            .iter()
            .filter(|q| q.status == "passed")
            .count();
        let (verdict, color) = if !report.passed_extended() {
            ("Review results", AMBER)
        } else {
            ("Recorded answers", SOFT)
        };
        card = card.child(label(
            format!(
                "{verdict} · {passed}/{} answers passed",
                report.quality.len()
            ),
            14.,
            color,
        ));
    }
    let mut table = col().w_full().gap(px(0.));
    table = table.child(
        row()
            .flex_none()
            .w_full()
            .h(px(28.))
            .px(px(6.))
            .border_b_1()
            .border_color(rgba(BORDER))
            .child(label("Prompt", 11.5, MUTED).w(px(110.)))
            .child(label("Tokens", 11.5, MUTED).w(px(80.)))
            .child(label("Decode", 11.5, MUTED).w(px(130.)))
            .child(label("TTFT", 11.5, MUTED).w(px(110.)))
            .child(label("Time", 11.5, MUTED).flex_1()),
    );
    for prompt in &report.prompts {
        table = table.child(
            row()
                .flex_none()
                .w_full()
                .h(px(32.))
                .px(px(6.))
                .border_b_1()
                .border_color(rgba(DIVIDER))
                .child(label(prompt.name.clone(), 12.5, FG).w(px(110.)))
                .child(mono(grouped_number(prompt.tokens), 12., SOFT).w(px(80.)))
                .child(
                    mono(
                        if prompt.decode_tps.is_finite() && prompt.decode_tps > 0. {
                            super::fmt_speed(prompt.decode_tps)
                        } else {
                            "—".into()
                        },
                        12.,
                        FG,
                    )
                    .w(px(130.)),
                )
                .child(mono(super::fmt_ms(prompt.ttft_ms), 12., SOFT).w(px(110.)))
                .child(mono(format!("{:.1}s", prompt.wall_s), 12., MUTED).flex_1()),
        );
    }
    card = card.child(
        col()
            .id("verify-table-scroll")
            .w_full()
            .overflow_x_scroll()
            .rounded(px(8.))
            .bg(rgb(WELL))
            .border_1()
            .border_color(rgba(BORDER_SUBTLE))
            .child(div().w_full().min_w(px(520.)).child(table)),
    );
    if !report.model.is_empty() {
        card = card.child(
            mono(format!("Served model: {}", report.model), 11.5, MUTED)
                .w_full()
                .min_w_0(),
        );
    }
    if let Some(first) = report.service.first() {
        card = card.child(label("Sustained service", 14., SOFT)).child(label(
            format!("Targets per request · first token within {} s · complete within {} s. Each conversation has two turns.", first.ttft_target_s, first.latency_target_s),
            12., MUTED).w_full());
        for s in &report.service {
            let color = if s.within_targets < s.attempted || s.unstarted > 0 {
                AMBER
            } else {
                SOFT
            };
            card = card.child(label(format!(
                "{} client{} · {}/{} met both targets · {:.2} qualifying requests/s · {:.1} total t/s · {:.1} slowest t/s",
                s.concurrency, if s.concurrency == 1 { "" } else { "s" }, s.within_targets, s.attempted,
                s.goodput_rps, s.aggregate_tps, s.worst_tps
            ), 13., color).w_full());
            let failures = s
                .failure_pct
                .map(|pct| format!(" ({pct:.1}%)"))
                .unwrap_or_default();
            let mut detail = format!(
                "{:.1} s · {} completed follow-ups · {} failed{} · {} unstarted",
                s.elapsed_s, s.followups, s.failed, failures, s.unstarted
            );
            if let (Some(ttft), Some(latency)) = (s.median_ttft_ms, s.median_latency_ms) {
                detail.push_str(&format!(
                    " · median first token {ttft:.0} ms · median completion {latency:.0} ms"
                ));
            }
            card = card.child(label(detail, 12., MUTED).w_full());
        }
    }
    if !report.quality.is_empty() {
        card = card.child(label("Answer checks", 14., SOFT)).child(label(
            "These fixed examples cover individual behaviors. Basalt’s full quality suite measures precision against a reference.", 12., MUTED).w_full());
        if !report.lossy_settings.is_empty() {
            card = card.child(label(format!("Baseline disables {}. A match on these examples does not prove equivalent quality.", report.lossy_settings.join(", ")), 12., MUTED).w_full());
        }
        for check in &report.quality {
            let baseline = check
                .baseline
                .as_ref()
                .map(|s| format!(" · baseline {s}"))
                .unwrap_or_default();
            let size = check
                .reason
                .as_ref()
                .map(|v| format!(" · {v}"))
                .unwrap_or_default();
            card = card.child(
                label(
                    format!(
                        "{} · {}{baseline}{size}{}",
                        check.name,
                        check.status,
                        check
                            .comparison
                            .as_ref()
                            .map(|s| format!(" · {s}"))
                            .unwrap_or_default()
                    ),
                    13.,
                    if check.status == "passed"
                        && check.baseline.as_deref().unwrap_or("passed") == "passed"
                        && !check.extra_text
                    {
                        SOFT
                    } else {
                        AMBER
                    },
                )
                .w_full(),
            );
            if (check.status != "passed" || check.extra_text)
                && let Some(reply) = check
                    .reply
                    .as_deref()
                    .filter(|reply| !reply.trim().is_empty())
            {
                card = card.child(
                    label(format!("Reply: {}", reply.trim()), 12., SOFT)
                        .w_full()
                        .min_w_0(),
                );
            }
        }
    }
    let reasoning: u64 = report.prompts.iter().map(|p| p.reasoning_tokens).sum();
    if reasoning > 0 {
        card = card.child(
            label(
                format!(
                    "The server counted {} reasoning tokens. Some templates, including Mistral 5, use minimal reasoning even when asked to turn it off.",
                    grouped_number(reasoning)
                ),
                12.,
                MUTED,
            )
            .w_full()
            .min_w_0(),
        );
    } else {
        card = card.child(label(
            "Decode speed counts the tokens after the first token.",
            11.5,
            MUTED,
        ));
    }
    card
}

fn gpu_name(labels: &Value, id: &str) -> String {
    id.parse::<usize>()
        .ok()
        .and_then(|i| labels.get(i))
        .and_then(Value::as_str)
        .map_or_else(|| format!("GPU {id}"), |name| format!("GPU {id} · {name}"))
}

fn memory_label(note: &str, labels: &Value) -> String {
    let mut text = note.to_owned();
    if let Some(cards) = labels.as_array() {
        for i in 0..cards.len() {
            text = text.replace(
                &format!("GPU {i} had "),
                &format!("{} had ", gpu_name(labels, &i.to_string())),
            );
        }
    }
    text
}

fn saved_limits(config: &Value, labels: &Value) -> String {
    let mut limits = Vec::new();
    if let Some(port) = config["server"]["port"].as_u64() {
        limits.push(format!("Serving port {port}"));
    }
    if let Some(ctx) = config["models"][0]["max-context"].as_u64() {
        limits.push(format!("Saved context {} tokens", grouped_number(ctx)));
    }
    if let Some(model) = config["models"][0].as_object() {
        if let Some(gpu) = model.get("gpu").and_then(Value::as_str) {
            limits.push(
                gpu.split(',')
                    .map(|id| gpu_name(labels, id.trim()))
                    .collect::<Vec<_>>()
                    .join(", "),
            );
        }
        let vision = model.get("vision").and_then(Value::as_str).unwrap_or("off");
        limits.push(format!("Vision {vision}"));
    }
    limits.join(" · ")
}

fn start_command(bin: &str, path: &str) -> String {
    if cfg!(windows) {
        format!(
            "& {} serve --config {}",
            super::powershell_literal(bin),
            super::powershell_literal(path)
        )
    } else {
        format!(
            "'{}' serve --config '{}'",
            bin.replace('\'', "'\\''"),
            path.replace('\'', "'\\''")
        )
    }
}

fn copy_start_button(command: String, cx: &Context<Forge>) -> Stateful<Div> {
    action(
        cx,
        "copy-start",
        secondary_button(if cfg!(windows) {
            "Copy PowerShell command"
        } else {
            "Copy command"
        }),
        move |ui, _, cx| ui.copy_text(command.clone(), "Command copied.", cx),
    )
}

fn start_with_card(root: &std::path::Path, config_path: &str, cx: &Context<Forge>) -> Div {
    let bin = crate::install::bin_path(root, "basalt");
    let command = start_command(&bin.to_string_lossy(), config_path);
    col()
        .w_full()
        .min_w_0()
        .gap(px(3.))
        .p(px(10.))
        .rounded(px(8.))
        .bg(rgb(WELL))
        .border_1()
        .border_color(rgba(BORDER_SUBTLE))
        .child(mono(command.clone(), 12., SECOND).w_full().min_w_0())
        .when(cfg!(windows), |d| {
            d.child(label(
                "Keep the leading & to run a quoted path in PowerShell.",
                12.,
                MUTED,
            ))
        })
        .child(copy_start_button(command, cx))
}

impl Forge {
    fn command_root(&self, request: &crate::optimizer::RunRequest) -> std::path::PathBuf {
        crate::install::active_root(
            self.s.report.as_ref(),
            &self.s.settings.root,
            &self.s.settings.python,
        )
        .map(std::path::Path::to_path_buf)
        .unwrap_or_else(|| request.root_path())
    }

    fn settings_disclosure(&self, cx: &Context<Self>) -> Stateful<Div> {
        action(
            cx,
            "settings-detail",
            secondary_button(if self.s.show_settings_detail {
                "Hide technical details"
            } else {
                "Show technical details"
            }),
            |ui, _, _| {
                ui.s.show_settings_detail = !ui.s.show_settings_detail;
            },
        )
    }

    fn trial_group(
        &self,
        group_index: usize,
        use_case: String,
        trials: Vec<Value>,
        cx: &Context<Self>,
    ) -> Div {
        let metric = metric_key(&use_case);
        let server = metric == "agg_tps";
        let stored_heading = self
            .s
            .result
            .as_ref()
            .and_then(|res| res.summary.get("views"))
            .and_then(|views| views.get(&use_case))
            .and_then(|view| view["labels"]["goal"].as_str())
            .map(str::to_owned);
        let heading = if use_case == "single"
            && self
                .s
                .result
                .as_ref()
                .and_then(|r| r.request.as_ref())
                .is_some_and(|r| r.goal == "auto")
        {
            "Auto · single-stream trials".to_string()
        } else {
            stored_heading.unwrap_or_else(|| {
                crate::optimizer::Goal::ALL
                    .iter()
                    .find(|g| g.value() == use_case)
                    .map_or_else(|| use_case.clone(), |g| g.label().to_owned())
            })
        };
        let (rerun_id, can_rerun) = self
            .s
            .result
            .as_ref()
            .and_then(|res| {
                let record = res.record.as_ref()?;
                let mode = res
                    .request
                    .as_ref()
                    .map(|request| request.mode)
                    .unwrap_or_else(|| Mode::parse(&record.mode));
                let actions = result_actions(
                    mode,
                    &res.status,
                    res.retry_problem(self.s.report.as_ref()).is_none(),
                    self.s.active_run.is_some(),
                    self.verify_running(),
                    false,
                    true,
                );
                Some((record.id.clone(), actions.rerun_trial))
            })
            .map_or((None, false), |(id, allowed)| (Some(id), allowed));
        let mut group = panel().child(section_title(
            heading,
            if server {
                super::throughput::SERVER_NOTE
            } else {
                "Select a trial to see all settings."
            },
        ));
        let changes = differences(&trials.iter().map(|t| &t["config"]).collect::<Vec<_>>());
        let replaced = replacements(&trials);
        let show_ttft = trials
            .iter()
            .any(|t| ttft_ms_of(t).is_some_and(|ms| ms > 0.));
        if trials.is_empty() {
            return group.child(label("No trials were recorded for this goal.", 13., MUTED));
        }
        if let Some(charts) = super::throughput::finished(group_index, &trials, server) {
            group = group.child(charts);
        }
        if !server {
            let leaders = trial_leaders(&trials);
            if !leaders.is_empty() {
                group = group.child(
                    label(
                        format!(
                            "Highest measured values   |   {}",
                            leaders.join("    |    ")
                        ),
                        13.,
                        GREEN,
                    )
                    .w_full(),
                );
            }
        }
        let mut table = col().w_full().gap(px(0.));
        table = table.child(
            row()
                .w_full()
                .h(px(28.))
                .px(px(6.))
                .border_b_1()
                .border_color(rgba(BORDER))
                .child(row_cell("Trial".into(), 64., MUTED, false))
                .child(row_cell("Status".into(), 150., MUTED, false))
                .child(row_cell(
                    if server {
                        "Per stream".into()
                    } else {
                        "Decode".into()
                    },
                    116.,
                    MUTED,
                    false,
                ))
                .child(row_cell(
                    if server { "Total" } else { "Prefill" }.into(),
                    104.,
                    MUTED,
                    false,
                ))
                .when(show_ttft, |d| {
                    d.child(row_cell("TTFT".into(), 92., MUTED, false))
                })
                .child(row_cell("Context".into(), 86., MUTED, false))
                .child(row_cell("Time".into(), 68., MUTED, false)),
        );
        for (row_index, trial) in trials.iter().enumerate() {
            let id = trial["trial_id"].as_str().unwrap_or("—").to_string();
            let status = trial["status"].as_str().unwrap_or("—").to_string();
            let status_color = if status == "OK" { GREEN } else { AMBER };
            let speed = |key: &str| {
                trial[key]
                    .as_f64()
                    .filter(|v| status == "OK" && *v > 0.)
                    .map_or_else(|| "—".to_string(), super::fmt_speed)
            };
            let ctx = context_of(trial);
            let elapsed = trial["elapsed_s"].as_f64().unwrap_or(0.0);
            let earlier = trial["earlier"] == true;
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
                .when(selected, |d| {
                    d.bg(rgba(0xff7a3d14))
                        .border_1()
                        .border_color(rgba(0xff7a3d4d))
                })
                .hover(|d| d.bg(rgb(HOVER)))
                .border_b_1()
                .border_color(rgba(DIVIDER))
                .child(row_cell(id.clone(), 64., SOFT, true))
                .child(
                    row()
                        .w(px(150.))
                        .pr(px(6.))
                        .flex_none()
                        .gap(px(5.))
                        .child(status_badge(
                            super::trial_status(&status).to_owned(),
                            status_color,
                        ))
                        .when(earlier, |d| d.child(label("Earlier", 10.5, SOFT))),
                )
                .child(row_cell(speed("tg_tps"), 116., FG, true))
                .child(row_cell(
                    speed(if server { "agg_tps" } else { "pp_tps" }),
                    104.,
                    SOFT,
                    true,
                ))
                .when(show_ttft, |d| {
                    d.child(row_cell(
                        crate::pages::run::fmt_ttft(ttft_ms_of(trial)),
                        92.,
                        SOFT,
                        true,
                    ))
                })
                .child(row_cell(crate::pages::run::fmt_ctx(ctx), 86., SOFT, true))
                .child(row_cell(format!("{elapsed:.0}s"), 68., MUTED, true));
            let uc_clone = use_case.clone();
            let trial_clone = trial.clone();
            let action_id = SharedString::from(format!("trial-{group_index}-{row_index}"));
            table = table.child(action(cx, action_id, row_face, move |ui, _, cx| {
                ui.s.selected_trial = Some((uc_clone.clone(), trial_clone.clone()));
                cx.notify();
            }));
            if status == "OK" && !server {
                table = table.child(label(trial_detail(trial), 12., SOFT).px(px(6.)).w_full());
            }
            if let Some(power) = efficiency(trial) {
                table = table.child(label(power, 12., SOFT).px(px(6.)).w_full());
            }
            if let Some(new_id) = replaced.get(&id) {
                table = table
                    .child(label(format!("{id} · Replaced by {new_id}."), 12., SOFT).px(px(6.)));
            }
            let saved_notes = self
                .s
                .result
                .as_ref()
                .and_then(|res| saved_trial_notes(res, &use_case, trial));
            let error_text = trial["error"].as_str().filter(|text| !text.is_empty());
            let warnings: Vec<String> = match &saved_notes {
                Some(notes) => notes
                    .iter()
                    .filter(|note| note.warning && error_text != Some(note.text.as_str()))
                    .map(|note| note.text.clone())
                    .collect(),
                None => warning_texts(trial),
            };
            let mut rerun_added = false;
            for text in warnings {
                let mut warning_row = row().w_full().items_center().gap(px(8.)).px(px(6.)).child(
                    label(format!("{id} · {text}"), 12., AMBER)
                        .flex_1()
                        .min_w_0(),
                );
                if !rerun_added
                    && has_anomalies(trial)
                    && can_rerun
                    && !replaced.contains_key(&id)
                    && let Some(record_id) = &rerun_id
                {
                    let record_id = record_id.clone();
                    let trial_id = id.clone();
                    warning_row = warning_row.child(action(
                        cx,
                        SharedString::from(format!("rerun-trial-{group_index}-{row_index}")),
                        secondary_button("Rerun trial").flex_none(),
                        move |ui, window, cx| {
                            ui.rerun_trial(&record_id, &trial_id, window, cx);
                        },
                    ));
                    rerun_added = true;
                }
                table = table.child(warning_row);
            }
            if let Some(reason) = trial["retry_reason"].as_str()
                && let Some(link) = retry_note(reason)
            {
                table = table.child(label(format!("{id} · {link}"), 12., SOFT).px(px(6.)));
            }
            if let Some(bytes) = trial["spill_bytes"].as_u64().filter(|n| *n > 0) {
                table = table.child(label(
                    format!(
                        "{id} · {:.1} GiB of experts on disk",
                        bytes as f64 / 1073741824.
                    ),
                    12.,
                    SOFT,
                ));
            }
            if !changes[row_index].is_empty() {
                table = table.child(
                    row()
                        .w_full()
                        .items_start()
                        .px(px(6.))
                        .py(px(5.))
                        .bg(rgb(WELL))
                        .child(mono(id.clone(), 11., ACCENT).w(px(64.)).flex_none())
                        .child(
                            label(changes[row_index].clone(), 12., FG)
                                .flex_1()
                                .min_w_0(),
                        ),
                );
            }
            if let Some(error) = trial["error"].as_str().filter(|s| !s.is_empty())
                && (status != "SKIP_PRED"
                    || !trials[..row_index].iter().any(|prev| {
                        prev["status"] == "SKIP_PRED" && prev["error"] == trial["error"]
                    }))
            {
                let ids = if status == "SKIP_PRED" {
                    trials
                        .iter()
                        .filter(|other| {
                            other["status"] == "SKIP_PRED" && other["error"] == trial["error"]
                        })
                        .filter_map(|other| other["trial_id"].as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                } else {
                    id.clone()
                };
                if status == "SKIP_PRED" {
                    table = table.child(
                        label(
                            format!("{ids} · Skipped during planning · {error}"),
                            12.,
                            MUTED,
                        )
                        .w_full(),
                    );
                    continue;
                }
                let copied = error.to_string();
                table = table.child(
                    row()
                        .w_full()
                        .items_center()
                        .gap(px(8.))
                        .px(px(6.))
                        .child(
                            label(format!("{ids} · {}", readable_error(error)), 12., AMBER)
                                .flex_1()
                                .min_w_0(),
                        )
                        .child(action(
                            cx,
                            SharedString::from(format!(
                                "trial-error-copy-{group_index}-{row_index}"
                            )),
                            secondary_button("Copy error").flex_none(),
                            move |ui, _, cx| ui.copy_text(copied.clone(), "Error copied.", cx),
                        )),
                );
            }
        }
        group = group.child(
            col()
                .id(("trials-scroll", group_index))
                .w_full()
                .flex_none()
                .overflow_x_scroll()
                .rounded(px(8.))
                .bg(rgb(WELL))
                .border_1()
                .border_color(rgba(BORDER_SUBTLE))
                .child(div().w_full().min_w(px(860.)).child(table)),
        );
        group
    }

    fn result_diagnostics(
        &self,
        res: &crate::artifacts::ResultData,
        run_folder: &str,
        cx: &Context<Self>,
    ) -> Div {
        let mut body = col().w_full().gap(px(14.));
        if self.s.verify.is_some() {
            body = body.child(verify_panel(true, None, None));
        } else if res.config_path.is_some() || res.checks.has_records() {
            body = body.child(check_status(res, true));
        }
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
        let log = std::path::Path::new(run_folder).join("forge.log");
        if !run_folder.is_empty() && log.is_file() {
            body = body.child(
                row()
                    .flex_wrap()
                    .gap(px(10.))
                    .child(action(
                        cx,
                        "open-forge-log",
                        secondary_button("Open diagnostics (JSON Lines)"),
                        move |ui, _, cx| ui.open_path(&log, cx),
                    ))
                    .child(label(
                        "Review hardware and model details before sharing this log.",
                        12.,
                        MUTED,
                    )),
            );
        }
        let mut log_panel = panel().child(
            row()
                .w_full()
                .gap(px(10.))
                .child(
                    section_title(
                        "Output",
                        "The optimizer log. Copy it when you ask for help.",
                    )
                    .flex_1(),
                )
                .child(toggle_output),
        );
        if self.s.show_log {
            if res.log_tail.trim().is_empty() {
                log_panel = log_panel.child(label("No output was captured.", 13., MUTED));
            } else {
                let copy_log = res.log_tail.clone();
                log_panel = log_panel.child(action(
                    cx,
                    "copy-result-log",
                    secondary_button("Copy output"),
                    move |ui, _, cx| ui.copy_text(copy_log.clone(), "Output copied.", cx),
                ));
                log_panel = log_panel.child(
                    col()
                        .id("result-log")
                        .w_full()
                        .max_h(px(300.))
                        .overflow_y_scroll()
                        .overflow_x_scroll()
                        .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
                        .p(px(10.))
                        .rounded(px(8.))
                        .bg(rgb(WELL))
                        .border_1()
                        .border_color(rgba(BORDER_SUBTLE))
                        .child(
                            mono(res.log_tail.clone(), 11., SECOND)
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
        }
        body.child(log_panel)
    }

    fn result_memory(&self, res: &crate::artifacts::ResultData) -> Div {
        let mut body = col().w_full().gap(px(14.));
        if let Some(note) = recommendation(res).and_then(|info| info.memory_note) {
            body = body.child(
                panel()
                    .child(section_title(
                        "Context and placement",
                        "How Basalt placed the model at this profile's context.",
                    ))
                    .child(label(
                        memory_label(note, &res.outcome["gpu_labels"]),
                        13.,
                        SOFT,
                    )),
            );
        }
        body = body.child(self.last_run_hardware());
        let mut facts = Vec::new();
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
            let measured = ceiling["measured"].as_bool().unwrap_or(tg > 0.0);
            if measured {
                facts.push(fact_card(
                    "Context ceiling",
                    "The probe checks fit separately. It does not change the saved context.",
                    vec![format!(
                        "Ceiling {} tokens{}{} · trial decode {:.1} t/s",
                        crate::pages::run::fmt_ctx(ceiling_ctx),
                        if at_max { " (model maximum)" } else { "" },
                        if recommended == ceiling_ctx {
                            String::new()
                        } else {
                            format!(" · with headroom {} tokens", grouped_number(recommended))
                        },
                        tg
                    )],
                ));
            }
        }
        if !facts.is_empty() {
            body = body.child(
                row()
                    .w_full()
                    .items_start()
                    .flex_wrap()
                    .gap(px(14.))
                    .children(facts),
            );
        }
        body
    }

    fn result_trials(
        &self,
        res: &crate::artifacts::ResultData,
        mut groups: Vec<(String, Vec<Value>)>,
        cx: &Context<Self>,
    ) -> Div {
        let mut body = col().w_full().gap(px(14.));
        include_history(&mut groups, &res.ledger);
        if groups.is_empty() {
            body = body.child(panel().child(label(
                if matches!(res.status.as_str(), "cancelled" | "interrupted") {
                    "The run stopped before a trial finished."
                } else {
                    "No trials completed. See Diagnostics for details."
                },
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
            let status = super::trial_status(trial["status"].as_str().unwrap_or("—"));
            let config = trial
                .get("config")
                .cloned()
                .unwrap_or_else(|| trial.clone());
            let failure = trial["error"].as_str().unwrap_or("").to_string();
            let notes: Vec<TrialNote> = self
                .s
                .result
                .as_ref()
                .and_then(|res| saved_trial_notes(res, uc, trial))
                .unwrap_or_else(|| legacy_trial_notes(trial))
                .into_iter()
                .filter(|note| failure.is_empty() || note.text != failure)
                .filter(|note| {
                    !trial["waves"].is_array()
                        || trial["warmup_note"].as_str() != Some(note.text.as_str())
                })
                .filter(|note| {
                    !trial["waves"].is_array()
                        || ![
                            "First batch ·",
                            "Warm, fresh input ·",
                            "Replay (unscored) ·",
                            "Fresh follow-up ·",
                        ]
                        .iter()
                        .any(|prefix| note.text.starts_with(prefix))
                })
                .collect();
            body = body.child(
                panel()
                    .child(section_title(
                        format!("Selected trial {id} · {status} · {uc}"),
                        match trial["spill_bytes"].as_u64().filter(|n| *n > 0) {
                            Some(bytes) => format!(
                                "{:.1} GiB of experts on disk · {} experts",
                                bytes as f64 / 1073741824.,
                                compact_value(&trial["spill_experts"])
                            ),
                            None => "The settings Forge recorded for this trial.".to_string(),
                        },
                    ))
                    .when_some(trial["waves"].as_array(), |d, waves| {
                        let cells = |values: [String; 5]| {
                            row()
                                .gap(px(6.))
                                .children(values.into_iter().map(|s| label(s, 12., SOFT).flex_1()))
                        };
                        d.child(cells(
                            [
                                "Batch",
                                "Total t/s",
                                "Per stream t/s",
                                "First token (ms)",
                                "Cache hit (%)",
                            ]
                            .map(String::from),
                        ))
                        .children(waves.iter().enumerate().map(|(i, w)| {
                            cells([
                                format!(
                                    "{} · {}",
                                    i + 1,
                                    if w["phase"] == "replay" {
                                        "Replay (unscored)"
                                    } else {
                                        w["phase"].as_str().unwrap_or("Fresh")
                                    }
                                ),
                                compact_value(&w["agg_tps"]),
                                compact_value(&w["tg_tps"]),
                                compact_value(&w["ttft_ms"]),
                                compact_value(&w["cache_hit_pct"]),
                            ])
                        }))
                    })
                    .when(!failure.is_empty() && trial["status"] != "SKIP_PRED", |d| {
                        let text = failure.clone();
                        d.child(label(failure, 12., AMBER)).child(action(
                            cx,
                            "copy-trial-error",
                            secondary_button("Copy error"),
                            move |ui, _, cx| ui.copy_text(text.clone(), "Error copied.", cx),
                        ))
                    })
                    .when_some((!notes.is_empty()).then_some(notes), |d, notes| {
                        d.children(notes.into_iter().map(|note| {
                            label(note.text, 13., if note.warning { AMBER } else { SOFT })
                                .w_full()
                                .min_w_0()
                        }))
                    })
                    .child(config_json_block(&config, 220., "selected-trial-json")),
            );
        }
        body
    }

    fn result_plan(
        &self,
        res: &crate::artifacts::ResultData,
        run_folder: String,
        cx: &Context<Self>,
    ) -> Div {
        let doc = &res.outcome;
        if res.status == "cancelled" {
            return panel()
                .child(section_title("Preview canceled", "No plan was generated."))
                .child(label(
                    "Start the preview again when you are ready.",
                    13.,
                    SOFT,
                ));
        }
        let mut plan = panel().child(section_title("What Forge will test", preview_scope(doc)));
        if doc["blocked"].is_string() {
            plan = panel().child(section_title(
                "Preview unavailable",
                "Forge stopped before running any trials.",
            ));
        } else if doc.is_object() {
            let rows = col()
                .w_full()
                .child(summary_line(
                    "Model",
                    format!(
                        "{} · {}",
                        compact_value(&doc["model"]),
                        compact_value(&doc["quant"])
                    ),
                ))
                .child(summary_line(
                    "Workload",
                    match doc["use_case"].as_str() {
                        Some("agents") => format!(
                            "Multiple agents · {} prompts",
                            workload_label(&doc["fixtures"])
                        ),
                        Some("multi-user") => {
                            format!("Multi-user · {} prompts", workload_label(&doc["fixtures"]))
                        }
                        _ => workload_label(&doc["fixtures"]),
                    },
                ))
                .when_some(
                    doc["workload"]
                        .as_str()
                        .and_then(super::optimize::workload_name),
                    |d, name| d.child(summary_line("Benchmark preference", name.to_owned())),
                )
                .child(plan_field(doc, "gpu_topology", "GPU mode", "GPU modes"))
                .when_some(
                    doc["peer_devices"]
                        .as_str()
                        .filter(|_| plan_values(doc, "gpu_topology").contains("Peer")),
                    |d, ids| {
                        let cards = ids
                            .split(',')
                            .map(|id| gpu_name(&doc["gpu_labels"], id))
                            .collect::<Vec<_>>()
                            .join(" → ");
                        let mut rows = d.child(summary_line("Primary → peers", cards));
                        let support = &doc["placement_support"];
                        if let Some(rejected) = support["rejected"].as_object() {
                            for (id, reason) in rejected {
                                if let Some(why) = reason.as_str() {
                                    rows = rows.child(summary_line(
                                        "Excluded",
                                        format!("GPU {id} · {why}"),
                                    ));
                                }
                            }
                        }
                        if let Some(why) = support["group_error"].as_str() {
                            rows = rows.child(summary_line("Using one peer", why.to_owned()));
                        }
                        rows
                    },
                )
                .when_some(
                    doc["single_gpu"].as_u64().filter(|_| {
                        doc["anchor"]["gpu_topology"].as_str().unwrap_or("single") == "single"
                            || doc["candidates"].as_array().is_some_and(|rows| {
                                rows.iter().any(|c| c["gpu_topology"] == "single")
                            })
                    }),
                    |d, id| {
                        d.child(summary_line(
                            "One card",
                            gpu_name(&doc["gpu_labels"], &id.to_string()),
                        ))
                    },
                )
                .child(plan_field(doc, "kv", "KV format", "KV formats"))
                .when(doc["memory_context"].is_object(), |d| {
                    let estimate = &doc["memory_context"];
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
                    d.child(summary_line("Without SSD spill", text))
                })
                .child(plan_field(
                    doc,
                    "max_context",
                    "Context limit",
                    "Context limits",
                ))
                .child(summary_line(
                    if doc["candidates"].as_array().is_some_and(|v| !v.is_empty()) {
                        "Profiles to test"
                    } else {
                        "Initial sample size"
                    },
                    compact_value(&doc["planned_configs"]),
                ))
                .when_some(doc["repetitions"].as_u64(), |d, reps| {
                    d.child(summary_line(
                        "Passes per profile",
                        if reps >= 2 {
                            format!(
                                "{reps} initially, up to {} for variable or close results",
                                reps.saturating_add(2)
                            )
                        } else {
                            reps.to_string()
                        },
                    ))
                })
                .when_some(doc["placement_check"].as_str(), |rows, text| {
                    rows.child(summary_line("GPU comparison", text.to_owned()))
                })
                .when_some(reference_text(&doc["reference"]), |rows, text| {
                    rows.child(summary_line(
                        "Starting reference (may differ from saved KV)",
                        text,
                    ))
                });
            let caveat = if doc["memory_context"]["tokens"].is_number() {
                "Capacity is an estimate for one conversation. OS paging and other workloads can change it. Running the plan does not enforce this limit."
            } else {
                "Context is an estimate. Forge checks available memory again before benchmarking, so the tested limit can change."
            };
            if let Some(tokens) = doc["memory_context"]["tokens"].as_u64() {
                plan = plan.child(
                    label(
                        format!("Capacity: {} tokens", grouped_number(tokens)),
                        22.,
                        FG,
                    )
                    .font_family("BasaltSemibold")
                    .w_full(),
                );
            }
            plan = plan.child(rows);
            if let Some(items) = doc["memory_previews"]
                .as_array()
                .filter(|items| !items.is_empty())
            {
                let selected = self.s.memory_preview.min(items.len() - 1);
                let mut memory = col().w_full().gap(px(7.)).p(px(12.)).rounded(px(8.)).bg(rgb(WELL))
                    .child(label("Estimated memory", 15., FG).font_family("BasaltSemibold"))
                    .child(label("Compare estimates from this preview. Selecting a tab leaves the benchmark unchanged.", 12., SOFT).w_full())
                    .child(row().flex_wrap().gap(px(6.)).children(items.iter().enumerate().map(|(index,item)| {
                        super::optimize::choice_chip(cx, ("memory-preview",index), compact_value(&item["title"]),
                            selected == index, move |ui, _| ui.s.memory_preview = index)
                    })));
                for (text, ratio) in memory_lines(&items[selected]) {
                    memory = memory
                        .child(label(text, 12.5, if ratio.is_some() { FG } else { SOFT }).w_full());
                    if let Some(usage) = ratio {
                        memory = memory.child(
                            div()
                                .w_full()
                                .h(px(6.))
                                .rounded(px(3.))
                                .bg(rgba(BORDER))
                                .child(
                                    div()
                                        .h_full()
                                        .rounded(px(3.))
                                        .w(relative(usage.min(1.)))
                                        .bg(rgb(if usage > 1. {
                                            RED
                                        } else if usage > 0.9 {
                                            AMBER
                                        } else {
                                            GREEN
                                        })),
                                ),
                        );
                    }
                }
                plan = plan.child(memory.children(allocation_charts(&items[selected])));
            }
            for line in capability_lines(doc) {
                plan = plan.child(label(line, 12.5, SOFT).w_full());
            }
            plan = plan
                .child(label(caveat, 12., MUTED).w_full())
                .child(self.settings_disclosure(cx));
            if let Some(candidates) = doc["candidates"].as_array().filter(|c| !c.is_empty()) {
                let changes = differences(&candidates.iter().collect::<Vec<_>>());
                for (i, candidate) in candidates.iter().enumerate() {
                    let title = if candidate["source"] == "stock" {
                        "Basalt defaults".into()
                    } else if candidate["source"] == "saved" {
                        "Saved settings".into()
                    } else {
                        format!("Candidate {}", i + 1)
                    };
                    plan = plan.child(
                        col()
                            .w_full()
                            .gap(px(5.))
                            .p(px(12.))
                            .rounded(px(8.))
                            .bg(rgb(WELL))
                            .child(label(title, 13., ACCENT).font_family("BasaltSemibold"))
                            .child(
                                label(
                                    if changes[i].is_empty() {
                                        config_brief(&serde_json::json!({"config":candidate}))
                                    } else {
                                        changes[i].clone()
                                    },
                                    13.,
                                    FG,
                                )
                                .w_full(),
                            )
                            .when(self.s.show_settings_detail, |d| {
                                d.child(config_json_block(candidate, 200., ("plan-candidate", i)))
                            }),
                    );
                }
            } else if doc["anchor"].is_object() {
                plan = plan.child(summary_line(
                    "Starting settings",
                    config_brief(&serde_json::json!({"config":doc["anchor"]})),
                ));
                if self.s.show_settings_detail {
                    plan = plan.child(config_json_block(&doc["anchor"], 200., "plan-anchor-json"));
                }
            }
            if self.s.show_settings_detail
                && let Some(factors) = doc["factors"].as_array()
            {
                plan = plan.child(summary_line(
                    "Sampling method",
                    compact_value(&doc["orthogonal_array"]),
                ));
                plan = plan.child(
                    label(
                        if factors.iter().any(|f| f["sampled"].is_array()) {
                            "Settings in the initial sample"
                        } else {
                            "Available settings · Forge samples combinations"
                        },
                        12.5,
                        SOFT,
                    )
                    .mt(px(6.)),
                );
                for factor in factors {
                    let name = factor["name"].as_str().unwrap_or("factor");
                    let levels = factor
                        .get("sampled")
                        .unwrap_or(&factor["levels"])
                        .as_array()
                        .filter(|arr| !arr.is_empty())
                        .map(|arr| {
                            arr.iter()
                                .map(|v| setting_value(name, v))
                                .collect::<Vec<_>>()
                                .join(", ")
                        })
                        .unwrap_or_else(|| "Engine default".into());
                    plan = plan.child(
                        row()
                            .w_full()
                            .items_start()
                            .gap(px(10.))
                            .py(px(4.))
                            .child(
                                label(
                                    factor["description"]
                                        .as_str()
                                        .filter(|s| !s.is_empty())
                                        .unwrap_or(name)
                                        .replace('_', " "),
                                    11.5,
                                    FG,
                                )
                                .w(px(225.))
                                .flex_none(),
                            )
                            .child(mono(levels, 11.5, SOFT).flex_1().min_w_0()),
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
                .when(doc.is_object(), |d| {
                    d.child(action(
                        cx,
                        "plan-copy-json",
                        secondary_button("Copy plan JSON"),
                        {
                            let text = json_pretty(doc);
                            move |ui, _, cx| ui.copy_text(text.clone(), "Plan JSON copied.", cx)
                        },
                    ))
                })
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
        plan
    }

    fn result_instant(
        &self,
        res: &crate::artifacts::ResultData,
        run_folder: String,
        cx: &Context<Self>,
    ) -> Div {
        let profile_path = res.config_path.as_ref().filter(|_| res.status == "done");
        let doc = &res.outcome;
        let valid = doc["valid"].as_bool();
        let config_path = profile_path.map(|p| p.to_string_lossy().into_owned());
        let config = if valid == Some(false) || res.status != "done" {
            Value::Null
        } else if !res.config.is_null() {
            res.config.clone()
        } else {
            doc.get("config").cloned().unwrap_or(Value::Null)
        };
        let mut instant = if res.status == "done" && valid != Some(false) {
            panel()
                .child(section_title(
                    "Instant profile",
                    "Built from the hardware probe and fit check, with no benchmarks.",
                ))
                .child(
                    row()
                        .gap(px(8.))
                        .child(label("Engine configuration check", 13., MUTED))
                        .child(if valid == Some(true) {
                            status_badge("Passed", GREEN)
                        } else {
                            status_badge("Not reported", AMBER)
                        }),
                )
        } else {
            panel().child(section_title("Run files", "No instant profile was saved."))
        };
        if let Some(path) = &config_path {
            instant = instant.child(label(
                saved_limits(&config, &res.outcome["gpu_labels"]),
                13.,
                FG,
            ));
            instant = instant.child(mono(path.clone(), 11.5, SOFT).w_full().min_w_0());
            if let Some(request) = res.request.as_ref() {
                let root = self.command_root(request);
                instant = instant.child(start_with_card(&root, path, cx));
            }
        }
        if config.is_object() {
            instant = instant
                .child(self.settings_disclosure(cx))
                .when(self.s.show_settings_detail, |d| {
                    d.child(config_json_block(&config, 280., "instant-config-json"))
                });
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
                        move |ui, _, cx| ui.copy_text(text.clone(), "Config path copied.", cx),
                    ))
                })
                .when(config.is_object(), |d| {
                    let text = json_text.clone();
                    d.child(action(
                        cx,
                        "instant-copy-json",
                        secondary_button("Copy config JSON"),
                        move |ui, _, cx| ui.copy_text(text.clone(), "Config JSON copied.", cx),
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
        instant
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
        let model_name = crate::models::display_name(&model_name);
        let goal_name = crate::optimizer::Goal::ALL
            .into_iter()
            .find(|g| g.value() == goal)
            .map(|g| g.label())
            .unwrap_or(&goal);
        let detail = match elapsed_text(res) {
            Some(elapsed) => format!(
                "{model_name} · {goal_name} · {} · Elapsed {elapsed}",
                mode.label()
            ),
            None => format!("{model_name} · {goal_name} · {}", mode.label()),
        };
        let profile_path = res.config_path.as_ref().filter(|_| res.status == "done");
        let can_verify = profile_path.is_some_and(|path| path.is_file()) && res.request.is_some();
        let verifying = self.verify_running();
        let actions = result_actions(
            mode,
            &res.status,
            res.record.is_some() && res.retry_problem(self.s.report.as_ref()).is_none(),
            self.s.active_run.is_some(),
            verifying,
            can_verify,
            result_has_anomalies(res),
        );
        let mut header_actions = row().flex_wrap().gap(px(8.));
        let mut next_step = None;
        if mode == Mode::Run
            && !verifying
            && self.s.active_run.is_none()
            && let Some(record) = &res.record
        {
            if let Some(problem) = res.retry_problem(self.s.report.as_ref()) {
                next_step = Some(row().w_full().child(label(problem, 13., SOFT).w_full()));
            } else if let Some(offer) = crate::artifacts::speed_offer(&res.outcome) {
                let id = record.id.clone();
                next_step = Some(
                    row()
                        .w_full()
                        .min_w_0()
                        .flex_wrap()
                        .gap(px(8.))
                        .child(label(offer, 13., SOFT).flex_1().min_w_0())
                        .child(action(
                            cx,
                            "save-speed",
                            primary_button("Save speed profile"),
                            move |ui, w, cx| {
                                ui.start_stopped_run(&id, crate::artifacts::Resume::Speed, w, cx)
                            },
                        )),
                );
            }
            if res.status != "done" && res.request.is_some() {
                header_actions = header_actions.child(action(
                    cx,
                    "fresh-run",
                    secondary_button("Benchmark again"),
                    |ui, w, cx| ui.rebenchmark(w, cx),
                ));
            }
        }
        if mode == Mode::Plan
            && res.outcome["blocked"].is_null()
            && res.status == "done"
            && !verifying
            && self.s.active_run.is_none()
            && let Some(req) = &res.request
            && self.s.report.as_ref().is_some_and(|r| r.live_ready)
            && self.s.form.mode == Mode::Run
            && crate::paths::same_path(
                std::path::Path::new(&req.model),
                std::path::Path::new(&self.s.settings.model_path),
            )
            && let Some(pack) = self.s.models.iter().find(|m| {
                crate::paths::same_path(
                    std::path::Path::new(&m.path),
                    std::path::Path::new(&req.model),
                )
            })
            && self
                .run_options(pack.has_vision == Some(false))
                .is_ok_and(|options| req.options.matches_run(options))
            && crate::paths::same_path(
                std::path::Path::new(&req.root),
                std::path::Path::new(&self.s.settings.root),
            )
        {
            header_actions = header_actions.child(action(
                cx,
                "run-plan",
                primary_button("Run this plan"),
                |ui, window, cx| {
                    ui.set_form_mode(Mode::Run, cx);
                    ui.request_run(window, cx);
                },
            ));
        }
        if actions.resume
            && let Some(record) = &res.record
        {
            let id = record.id.clone();
            header_actions = header_actions.child(action(
                cx,
                "result-resume",
                primary_button("Resume run"),
                move |ui, window, cx| ui.resume_record(&id, window, cx),
            ));
        }
        if actions.rerun_trial
            && let Some(record) = &res.record
        {
            let id = record.id.clone();
            header_actions = header_actions.child(action(
                cx,
                "result-retry-flagged",
                secondary_button("Rerun unstable trials"),
                move |ui, window, cx| ui.rerun_flagged(&id, window, cx),
            ));
        }
        if actions.verify {
            header_actions = header_actions.child(action(
                cx,
                "result-verify",
                primary_button("Verify profile"),
                |ui, window, cx| ui.ask_verify(false, window, cx),
            ));
        } else if actions.verifying {
            header_actions = header_actions.child(disabled_button("Verifying profile…"));
        }
        header_actions = header_actions
            .child(action(
                cx,
                "result-runs",
                secondary_button("Profiles & runs"),
                |ui, window, cx| ui.navigate(Page::Runs, window, cx),
            ))
            .child(action(
                cx,
                "result-new",
                secondary_button("New run"),
                |ui, window, cx| ui.navigate(Page::Optimize, window, cx),
            ));
        let header = self.page_header(title, detail, Some(header_actions.into_any_element()));

        let status_color = if verifying {
            AMBER
        } else {
            match res.status.as_str() {
                "done" => GREEN,
                "failed" => RED,
                "cancelled" | "interrupted" | "blocked" => AMBER,
                _ => MUTED,
            }
        };
        let detail_line = if verifying {
            "Checking the saved profile…".to_string()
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
        let banner = panel()
            .w_full()
            .min_w_0()
            .bg(rgba((status_color << 8) | 0x0b))
            .border_color(rgba((status_color << 8) | 0x4d))
            .gap(px(6.))
            .p(px(14.))
            .child(
                row()
                    .items_start()
                    .w_full()
                    .min_w_0()
                    .gap(px(10.))
                    .child(
                        icon(if verifying {
                            "bulb"
                        } else {
                            match res.status.as_str() {
                                "done" => "check",
                                "failed" => "x",
                                _ => "bulb",
                            }
                        })
                        .size(px(16.))
                        .text_color(rgb(status_color))
                        .mt(px(3.)),
                    )
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(4.))
                        .when(verifying, |d| d.child(row().child(status_badge("Verifying", AMBER))))
                        .when(!verifying && res.status == "done", |d| d.child(row().child(status_badge("Completed", status_color))))
                        .when(mode == Mode::Run && matches!(res.status.as_str(), "cancelled" | "interrupted"), |d| {
                            d.child(label("Resume can reuse matching results. Forge repeats trials flagged for unstable measurements.", 12., SOFT))
                        })
                            .child(
                                label(readable_error(&detail_line), 13., SOFT)
                                    .w_full()
                                    .min_w_0(),
                            )
                            .when(res.status == "failed", |d| {
                                d.child(action(
                                    cx,
                                    "copy-failure",
                                    secondary_button("Copy error"),
                                    move |ui, _, cx| {
                                        ui.copy_text(detail_line.clone(), "Error copied.", cx)
                                    },
                                ))
                            }),
                )
                .when(actions.verify || res.report_path.is_some(), |d| d.child(
                row().gap(px(8.)).flex_wrap().when(width < px(1000.), |r|r.w_full())
                .when(actions.verify, |d| d.child(action(
                    cx, "result-extended", secondary_button("Extended check"),
                    |ui, window, cx| ui.ask_verify(true, window, cx),
                )))
                .when_some(res.report_path.clone(), |d, report| d.child(action(cx, "result-report", secondary_button("Open report"), move |ui, _, cx| ui.open_path(&report,cx)))))),
        ).when_some(next_step, |card, step| card.child(step));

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

        let tabs = ResultTab::tabs(mode).collect::<Vec<_>>();
        let (tab, _, scroll) = tabs
            .iter()
            .copied()
            .find(|t| t.0 == self.s.result_tab)
            .unwrap_or(tabs[0]);
        let nav = row()
            .w_full()
            .flex_wrap()
            .gap(px(8.))
            .children(tabs.into_iter().map(|(id, title, _)| {
                super::optimize::choice_chip(cx, title, title.into(), id == tab, move |ui, _| {
                    ui.s.result_tab = id
                })
            }));
        let mut body = col().w_full().gap(px(14.));
        if tab == ResultTab::Summary || res.status != "done" || verifying {
            body = body.child(banner);
        }
        if mode == Mode::Run
            && res.status == "done"
            && matches!(tab, ResultTab::Summary | ResultTab::Performance)
        {
            let previous = res.probe["hardware"]["engine_version"]
                .as_str()
                .unwrap_or("Unknown build");
            let current = self
                .s
                .report
                .as_ref()
                .filter(|r| r.live_ready)
                .map(|r| r.engine_version.as_str());
            let mut actions = row().flex_wrap().gap(px(8.)).child(action(
                cx,
                "export-markdown",
                secondary_button("Export Markdown"),
                |ui, _, cx| ui.export_markdown(cx),
            ));
            if !verifying
                && self.s.active_run.is_none()
                && res.request.is_some()
                && current.is_some()
            {
                actions = actions.child(action(
                    cx,
                    "benchmark-again",
                    secondary_button("Rebenchmark now"),
                    |ui, w, cx| ui.rebenchmark(w, cx),
                ));
            }
            let mut history = panel().gap(px(8.)).child(section_title("Benchmark history",
                format!("Measured on {previous}. Rebenchmark starts a new live run with saved settings on {} and skips cached measurements.", current.unwrap_or("a validated build"))))
                .child(actions);
            if !self.s.benchmark_history.is_empty() {
                history = history.child(label(
                    "Earlier runs with matching hardware, pack size, settings and workload",
                    12.,
                    MUTED,
                ));
                for change in &self.s.benchmark_history {
                    history = history.child(label(change.clone(), 13., SOFT).w_full());
                }
            }
            if let Some(power) = res.outcome["trials"]
                .as_array()
                .and_then(|rows| {
                    rows.iter()
                        .find(|t| t["trial_id"] == res.outcome["recommendation"]["trial_id"])
                })
                .and_then(efficiency)
            {
                history = history
                    .child(label(format!("Estimated GPU power · {power}"), 13., FG).w_full());
            }
            body = body.child(history);
        }
        if let Some(notice) = &self.s.history_notice {
            let mut warning = panel().child(label(notice.clone(), 13., AMBER).w_full());
            if self.s.show_settings_detail
                && let Some(detail) = &self.s.history_detail
            {
                warning = warning.child(label(detail.clone(), 11.5, MUTED).w_full().min_w_0());
            }
            body = body.child(warning);
        }
        if (profile_path.is_some() || res.checks.has_records()) && tab == ResultTab::Summary {
            body = body.child(check_status(res, false));
        }
        if tab == ResultTab::Diagnostics {
            body = body.child(self.result_diagnostics(res, &run_folder, cx));
        } else if tab == ResultTab::Memory {
            body = body.child(self.result_memory(res));
        } else {
            match mode {
                Mode::Run => {
                    let use_cases = res.summary.get("use_cases").and_then(|v| v.as_object());
                    let mut groups: Vec<(String, Vec<Value>)> = Vec::new();
                    if let Some(map) = use_cases {
                        for name in crate::optimizer::ordered_use_cases(map.keys().cloned()) {
                            if let Some(trials) = map.get(&name).and_then(|value| value.as_array())
                            {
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

                    if tab == ResultTab::Trials {
                        body = body.child(self.result_trials(res, groups, cx));
                    } else {
                        let mut summary = groups.last().and_then(|(uc, trials)| {
                            profile_summary(
                                res,
                                uc,
                                trials,
                                metric_key(uc),
                                profile_path.is_some(),
                                &goal,
                                tab == ResultTab::Summary,
                            )
                        });
                        if summary.is_none() {
                            // A stopped run has no summary. Show display-only picks from the ledger.
                            let mut merged = groups.clone();
                            include_history(&mut merged, &res.ledger);
                            if let Some((uc, trials)) = merged.last() {
                                summary = profile_summary(
                                    res,
                                    uc,
                                    trials,
                                    metric_key(uc),
                                    profile_path.is_some(),
                                    &goal,
                                    tab == ResultTab::Summary,
                                );
                            }
                        }
                        if let Some(summary) = summary {
                            body = body.child(summary);
                        } else if tab == ResultTab::Performance {
                            body = body.child(label(
                                "No successful measurements. Check Trials and Diagnostics.",
                                13.,
                                SOFT,
                            ));
                        }
                        if tab == ResultTab::Summary {
                            let mut profile = panel();
                            let folder_button = (!run_folder.is_empty()).then(|| {
                                let folder = run_folder.clone();
                                action(
                                    cx,
                                    "config-open-folder",
                                    secondary_button("Open run folder"),
                                    move |ui, _, cx| {
                                        ui.open_path(std::path::Path::new(&folder), cx)
                                    },
                                )
                            });
                            if let Some(path) = profile_path {
                                let path_text = path.to_string_lossy().into_owned();
                                let command = res.request.as_ref().map(|request| {
                                    let bin = crate::install::bin_path(
                                        &self.command_root(request),
                                        "basalt",
                                    );
                                    start_command(&bin.to_string_lossy(), &path_text)
                                });
                                let mut files = row().w_full().flex_wrap().gap(px(8.));
                                profile = profile.child(section_title(
                                    "Saved profile",
                                    saved_limits(&res.config, &res.outcome["gpu_labels"]),
                                ));
                                if let Some(command) = &command {
                                    files = files.child(copy_start_button(command.clone(), cx));
                                }
                                let copy_path = path_text.clone();
                                files = files.child(action(
                                    cx,
                                    "config-copy-path",
                                    secondary_button("Copy config path"),
                                    move |ui, _, cx| {
                                        ui.copy_text(copy_path.clone(), "Config path copied.", cx)
                                    },
                                ));
                                if !res.config.is_null() {
                                    let json_text = json_pretty(&res.config);
                                    files = files.child(action(
                                        cx,
                                        "config-copy-json",
                                        secondary_button("Copy config JSON"),
                                        move |ui, _, cx| {
                                            ui.copy_text(
                                                json_text.clone(),
                                                "Config JSON copied.",
                                                cx,
                                            )
                                        },
                                    ));
                                } else {
                                    profile = profile.child(label(
                                        "Could not read the saved configuration.",
                                        13.,
                                        AMBER,
                                    ));
                                }
                                files = files
                                    .children(folder_button)
                                    .child(self.settings_disclosure(cx));
                                profile = profile.child(files);
                                if cfg!(windows) {
                                    profile = profile.child(label(
                                        "Keep the leading & to run a quoted path in PowerShell.",
                                        12.,
                                        MUTED,
                                    ));
                                }
                                if self.s.show_settings_detail {
                                    profile = profile.child(
                                        mono(command.unwrap_or(path_text), 12., SECOND)
                                            .w_full()
                                            .min_w_0(),
                                    );
                                    if !res.config.is_null() {
                                        profile = profile.child(config_json_block(
                                            &res.config,
                                            240.,
                                            "saved-config-json",
                                        ));
                                    }
                                }
                            } else {
                                profile = profile
                                    .child(section_title("Run files", "No profile was saved."))
                                    .children(folder_button);
                            }
                            body = body.child(profile);
                        } else {
                            // Key facts in a responsive grid
                            let mut facts: Vec<Div> = Vec::new();
                            if show_decode_reference(&goal)
                                && let Some(reference) =
                                    reference_text(&res.outcome["recommendation"]["reference"])
                            {
                                facts.push(fact_card("Community reference",
                        "Matched to the saved profile and decode workload. Context, drafting and engine versions can still differ.",
                        vec![reference]));
                            } else if show_decode_reference(&goal)
                                && res.outcome["recommendation"].get("reference").is_some()
                                && res.baseline["total_rows_for_model"].as_u64().unwrap_or(0) > 0
                                && groups.last().is_some_and(|(_, ts)| {
                                    ts.iter()
                                        .any(|t| t["status"] == "OK" && t["waves"].is_null())
                                })
                            {
                                let kv =
                                    res.config["models"][0]["kv"].as_str().unwrap_or("default");
                                let other_kv = groups
                                    .last()
                                    .and_then(|(_, rows)| {
                                        rows.iter().find_map(|row| row["reference"]["kv"].as_str())
                                    })
                                    .filter(|v| *v != kv);
                                let explanation = match other_kv {
                                    Some(other) => format!(
                                        "A trial matched a reference with {other} KV. The saved profile uses {kv} KV."
                                    ),
                                    None => format!(
                                        "The saved profile uses {kv} KV. The workload, hardware, quantization and GPU mode must also match for a community reference to apply."
                                    ),
                                };
                                facts.push(fact_card(
                                    "Community reference",
                                    "No benchmark matched the saved profile.",
                                    vec![explanation],
                                ));
                            }
                            if !facts.is_empty() {
                                body = body.child(
                                    row()
                                        .w_full()
                                        .items_start()
                                        .flex_wrap()
                                        .gap(px(14.))
                                        .children(facts),
                                );
                            }
                        }
                    }
                }
                Mode::Plan => body = body.child(self.result_plan(res, run_folder, cx)),
                Mode::Instant => body = body.child(self.result_instant(res, run_folder, cx)),
            }

            if res.outcome.is_null()
                && res.summary.is_null()
                && res.config.is_null()
                && res.status == "done"
            {
                body = body.child(panel().child(label(
                "The optimizer finished, but Forge did not get a result. Diagnostics may say why.",
                13.,
                MUTED,
            )));
            }
        }
        col()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .items_center()
            .child(
                col()
                    .flex_none()
                    .w_full()
                    .max_w(px(1440.))
                    .px(crate::app::content_padding(width))
                    .pt(px(20.))
                    .child(header)
                    .child(nav),
            )
            .child(self.page_scroll(scroll, width, body).w_full())
    }
}

#[cfg(test)]
mod tests {
    use super::{context_value, elapsed_text, recommendation};

    #[test]
    fn result_tabs_follow_run_mode() {
        use crate::optimizer::Mode;
        let titles = |mode| {
            super::ResultTab::tabs(mode)
                .map(|(_, title, _)| title)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            titles(Mode::Run),
            ["Summary", "Performance", "Memory", "Trials", "Diagnostics"]
        );
        for mode in [Mode::Instant, Mode::Plan] {
            assert_eq!(titles(mode), ["Summary", "Memory", "Diagnostics"]);
        }
    }

    #[test]
    fn profile_notes_explain_total_speed_and_first_token_wait() {
        let trial = json!({"agg_tps":34.1,"tg_tps":60.3,"ttft_ms":13000.0});
        let note = super::profile_note_with_depth(&trial, "agg_tps", None);
        assert!(note.contains("Total includes the wait for first tokens"));
        assert!(note.contains("First token wait: 13.0 s."));
    }

    #[test]
    fn lossy_config_notes_flag_nvfp4_and_lossy_knobs() {
        let nvfp4 = json!({"models":[{"kv":"nvfp4"}],"engine":{}});
        let note = super::lossy_config_note(&nvfp4).unwrap();
        assert!(note.contains("NVFP4 KV is lossy"));
        assert!(note.contains("Near lossless"));
        assert!(super::lossy_config_note(&json!({"models":[{"kv":"int8"}]})).is_none());
        let knobs = json!({"models":[{"kv":"int8"}],"engine":{"route-tail-skip":6}});
        assert!(
            super::lossy_config_note(&knobs)
                .unwrap()
                .contains("route tail skip")
        );
    }

    #[test]
    fn profile_rates_distinguish_prefill_and_concurrent_streams() {
        let trial = serde_json::json!({"tg_tps":845.5, "pp_tps":30128.32, "agg_tps":1670.0});
        assert_eq!(
            super::speed_metrics(&trial, "tg_tps"),
            [
                ("Decode", "845.5 t/s".into()),
                ("Prefill", "30,128.3 t/s".into())
            ]
        );
        assert_eq!(
            super::speed_metrics(&trial, "agg_tps"),
            [
                ("Total throughput", "1,670.0 t/s".into()),
                ("Median decode per stream", "845.5 t/s".into())
            ]
        );
        let partial = serde_json::json!({"tg_tps":0});
        assert!(
            super::speed_metrics(&partial, "tg_tps")
                .iter()
                .all(|(_, speed)| speed == "Not measured")
        );
    }

    #[test]
    fn single_stream_baselines_are_not_server_targets() {
        for goal in ["agents", "multi-user", "all"] {
            assert!(!super::show_decode_reference(goal));
        }
        assert!(super::show_decode_reference("auto"));
        assert!(super::show_decode_reference("single"));
    }

    #[test]
    fn hardware_card_separates_cpu_name_and_capacity() {
        let hw = json!({"hardware":{"cpu_name":"Intel Core Ultra 9 285K","cpu_cores":24,"ram_total_mib":252928}});
        assert_eq!(
            super::hardware_lines(&hw),
            ["CPU: Intel Core Ultra 9 285K", "24 CPU cores · 247 GiB RAM"]
        );
        assert_eq!(
            super::hardware_lines(&json!({"hardware":{"ram_total_mib":8192}})),
            ["8 GiB RAM"]
        );
    }

    #[test]
    fn comparison_uses_shared_depth_and_clean_trials() {
        let mut first = json!({"status":"OK","trial_id":"a","fixtures":"conv","tg_tps":90,"context":8192,
                               "pp_by_depth":{"4096":800,"8192":400},"decode_mean_ci95":[85,95]});
        let second = json!({"status":"OK","trial_id":"b","fixtures":"conv","tg_tps":100,"context":4096,
                            "pp_by_depth":{"4096":700}});
        let leaders = super::trial_leaders(&[first.clone(), second.clone()]);
        assert_eq!(
            leaders,
            ["Decode · b", "Context · a", "Prefill at 4,096 · a"]
        );
        assert!(super::trial_detail(&first).contains("85.0–95.0"));
        first["cached"] = json!(true);
        assert!(super::trial_leaders(&[first, second]).is_empty());
    }

    #[test]
    fn memory_preview_preserves_unknowns_and_reports_shortfalls() {
        let lines = super::memory_lines(&json!({"cards":[
            {"visible":2,"used":2147483648u64,"free":1073741824,"kv":{"bytes":536870912}},
            {"visible":1,"used":10}
        ],"unified":true}));
        assert!(lines[1].0.contains("1.00 GiB short"));
        assert_eq!(lines[1].1, Some(2.));
        assert!(lines[2].0.contains("KV 0.50 GiB"));
        assert!(lines[3].0.contains("unknown"));
        assert_eq!(lines[3].1, None);
        assert!(lines.last().unwrap().0.contains("shared"));
        let pool = super::memory_lines(
            &json!({"shared":{"remaining":-1073741824,"available":2147483648u64}}),
        );
        assert!(pool.last().unwrap().0.contains("1.00 GiB short"));
        assert_eq!(pool.last().unwrap().1, Some(1.5));
    }

    #[test]
    fn preview_explains_sampling_and_units() {
        let doc = json!({"factors":[{"levels":[1,2]},{"levels":[1]},{"levels":[1,3]}]});
        assert!(super::preview_scope(&doc).contains("2 adjustable settings"));
        let sample = json!({"factors":[
            {"name":"kv","levels":["int8","fp16","fp8"],"sampled":["int8","fp16"]},
            {"name":"spec","levels":[0,4],"sampled":[4]}
        ]});
        assert!(super::preview_scope(&sample).contains("1 of 2 adjustable settings"));
        assert_eq!(super::plan_values(&sample, "kv"), "int8 · fp16");
        assert!(super::preview_scope(&json!({"candidates":[{}]})).contains("One profile"));
        assert_eq!(
            super::setting_value("ple_row_cache", &json!(1048576)),
            "1,048,576 rows"
        );
        assert_eq!(
            super::setting_value("ram_reserve_mib", &json!(12288)),
            "12,288 MiB"
        );
        assert_eq!(super::setting_value("adapt_every", &json!(0)), "off");
        assert_eq!(
            super::setting_value("resident_budget_gib", &json!("auto")),
            "auto"
        );
    }

    #[test]
    fn saved_limits_show_the_written_vision_mode() {
        assert_eq!(
            super::saved_limits(&json!({"models":[{"vision":"dynamic"}]}), &json!(null)),
            "Vision dynamic"
        );
        assert_eq!(
            super::saved_limits(&json!({"models":[{}]}), &json!(null)),
            "Vision off"
        );
        assert_eq!(
            super::saved_limits(
                &json!({"models":[{"gpu":"1"}]}),
                &json!(["A", "RTX 5060 Ti · Gigabyte"])
            ),
            "GPU 1 · RTX 5060 Ti · Gigabyte · Vision off"
        );
    }

    #[test]
    fn comparisons_expose_spec_and_missing_settings() {
        let a = json!({"kv":"int8","spec":8,"gpu_share":"4,1"});
        let b = json!({"kv":"int8","spec":0});
        assert_eq!(
            super::differences(&[&a, &b]),
            [
                "GPU share 4:1 · Draft window 8",
                "GPU share auto · Draft window off"
            ]
        );
        assert_eq!(super::grouped_number(1048576), "1,048,576");
        assert_eq!(super::setting("ple_io", Some(&json!("ram"))), "PLE I/O ram");
    }

    #[test]
    fn preview_uses_actual_candidates_before_possible_factor_levels() {
        let doc = json!({"candidates":[{"gpu_topology":"peer","max_context":770048},
                                      {"gpu_topology":"peer","max_context":1048576}],
                         "factors":[{"name":"gpu_topology","levels":["single","split"]}]});
        assert_eq!(super::plan_values(&doc, "gpu_topology"), "Peer");
        assert_eq!(
            super::plan_values(&doc, "max_context"),
            "770,048 tokens · 1,048,576 tokens"
        );
        assert_eq!(super::plan_values(&doc, "kv"), "Engine default");
    }

    #[test]
    fn command_preserves_spaces_and_apostrophes() {
        let cmd = super::start_command("Basalt Tools/bin/basalt", "Forge's runs/a b.json");
        if cfg!(windows) {
            assert_eq!(
                cmd,
                "& 'Basalt Tools/bin/basalt' serve --config 'Forge''s runs/a b.json'"
            );
        } else {
            let output = std::process::Command::new("sh")
                .args(["-c", &format!("printf '%s\\n' {cmd}")])
                .output()
                .unwrap();
            assert_eq!(
                output.stdout,
                b"Basalt Tools/bin/basalt\nserve\n--config\nForge's runs/a b.json\n"
            );
        }
    }

    #[test]
    fn resumed_run_distinguishes_sessions_from_pauses() {
        let mut result = crate::artifacts::ResultData {
            record: Some(crate::settings::RunRecord {
                created: "2026-12-17T09:43:00Z".into(),
                updated: "2026-12-17T10:34:21Z".into(),
                elapsed_secs: Some(81),
                status: "done".into(),
                ..Default::default()
            }),
            ..Default::default()
        };
        assert_eq!(elapsed_text(&result).as_deref(), Some("1:21"));
        result.record.as_mut().unwrap().previous_secs = 76;
        assert_eq!(
            elapsed_text(&result).as_deref(),
            Some("1:21 this session · 2:37 total")
        );
        result.record.as_mut().unwrap().elapsed_secs = None;
        assert_eq!(
            elapsed_text(&result).as_deref(),
            Some("51:21 (includes pauses)")
        );
    }

    #[test]
    fn ledger_recovers_stopped_trials_and_deduplicates_reused_trials() {
        use serde_json::json;
        let old = json!({"trial_id":"t001","use_case":"agents","earlier":true,"agg_tps":200,"status":"OK"});
        let new = json!({"trial_id":"t003","use_case":"agents","earlier":false,"agg_tps":210,"status":"OK"});
        let mut groups = Vec::new();
        super::include_history(&mut groups, std::slice::from_ref(&old));
        assert_eq!(groups[0].1[0]["trial_id"], "t001");
        let mut groups = vec![("agents".into(), vec![new.clone()])];
        super::include_history(&mut groups, &[old.clone(), new.clone()]);
        assert_eq!(groups[0].1, vec![old, new.clone()]);
        assert_eq!(
            super::speed_comparison(&new, &groups[0].1, "agg_tps").unwrap(),
            "The saved profile was 5.0% faster than the next fastest profile."
        );
    }

    #[test]
    fn speed_comparison_excludes_different_residency() {
        let winner = json!({"trial_id":"a","status":"OK","agg_tps":217});
        let spilled = json!({"trial_id":"b","status":"OK","agg_tps":41,"ram_experts_mib":2048});
        assert!(super::speed_comparison(&winner, &[spilled], "agg_tps").is_none());
        assert_eq!(super::setting("vision", None), "Vision off");
        assert_eq!(super::setting("gpu_share", None), "GPU share auto");
    }

    #[test]
    fn speed_comparison_includes_flagged_trials_like_the_report() {
        let winner = json!({"trial_id":"t1","status":"OK","fixtures":"conv","tg_tps":200.0});
        let flagged = json!({"trial_id":"t2","status":"OK","fixtures":"conv","tg_tps":300.0,"anomalies":["Noisy"]});
        let clean = json!({"trial_id":"t3","status":"OK","fixtures":"conv","tg_tps":180.0});
        assert_eq!(
            super::speed_comparison(&winner, &[winner.clone(), flagged.clone(), clean], "tg_tps")
                .as_deref(),
            Some("The saved profile was 33.3% slower than the fastest trial.")
        );
        assert_eq!(
            super::speed_comparison(&winner, &[winner.clone(), flagged], "tg_tps").as_deref(),
            Some("The saved profile was 33.3% slower than the fastest trial.")
        );
        let flagged_winner = json!({"trial_id":"t4","status":"OK","fixtures":"conv","tg_tps":220.0,"anomalies":["Noisy"]});
        let slow = json!({"trial_id":"t5","status":"OK","fixtures":"conv","tg_tps":48.0});
        assert_eq!(
            super::speed_comparison(&flagged_winner, &[flagged_winner.clone(), slow], "tg_tps")
                .as_deref(),
            Some("The saved profile was 358.3% faster than the next fastest profile.")
        );
    }

    #[test]
    fn retry_links_connect_old_and_new_trials() {
        assert_eq!(
            super::retry_link("Re-measuring t001 as t016. Throughput varied by 40%."),
            Some(("t001".into(), "t016".into()))
        );
        assert_eq!(
            super::retry_link(
                "Re-run of t002 as t003. The earlier trial stopped before it finished."
            ),
            Some(("t002".into(), "t003".into()))
        );
        assert_eq!(super::retry_link("Throughput varied by 40%."), None);
        let res = crate::artifacts::ResultData {
            ledger: vec![
                json!({"trial_id": "t001", "status": "OK", "anomalies": ["Noisy"]}),
                json!({"trial_id": "t016", "status": "OK", "retry_reason": "Re-measuring t001 as t016. Noisy"}),
            ],
            ..Default::default()
        };
        assert!(!super::result_has_anomalies(&res));
    }

    #[test]
    fn single_context_titles_drop_longest_tested() {
        assert_eq!(
            super::pick_title("Fastest · Longest tested", true),
            "Fastest"
        );
        assert_eq!(super::pick_title("Longest tested", true), "");
        assert_eq!(
            super::pick_title("Fastest · Longest tested", false),
            "Fastest · Longest tested"
        );
    }

    #[test]
    fn tied_picks_keep_one_saved_card() {
        let trial = json!({"trial_id":"t1","status":"OK","context":16384,"tg_tps":232.7});
        let cards = json!({
            "fastest": {"trial_id": "t1", "title": "Fastest", "warnings": []},
            "balanced": {"trial_id": "t1", "title": "Balanced", "warnings": []},
            "max_context": {"trial_id": "t1", "title": "Longest tested", "warnings": []}
        });
        let picks = crate::optimizer::picks_from_cards(&cards, &[trial]);
        let cards = super::grouped_picks(
            &picks,
            Some("max_context"),
            ["Fastest", "Balanced", "Longest tested"],
        );
        assert_eq!(cards.len(), 1);
        assert!(cards[0].2);
        assert_eq!(cards[0].1["context"], 16384);
    }

    #[test]
    fn saved_runs_use_summary_picks_and_stopped_runs_fall_back_to_ledger_picks() {
        let mut res = ResultData {
            ledger_picks: json!({"single": {
                "fastest": {"trial_id": "t1", "warnings": []},
                "balanced": null,
                "max_context": null
            }}),
            ..Default::default()
        };
        let no_trials: Vec<serde_json::Value> = Vec::new();
        assert_eq!(
            super::pick_cards_for(&res, "single", &no_trials).unwrap()["fastest"]["trial_id"],
            "t1"
        );
        res.summary = json!({"views": {"single": {"picks": {
            "fastest": {"trial_id": "t2", "warnings": []},
            "balanced": null,
            "max_context": null
        }}}});
        assert_eq!(
            super::pick_cards_for(&res, "single", &no_trials).unwrap()["fastest"]["trial_id"],
            "t2"
        );
        assert!(super::pick_cards_for(&res, "agents", &no_trials).is_none());
    }

    #[test]
    fn old_runs_fall_back_to_pick_cards_from_trials() {
        let trials = vec![
            json!({"trial_id":"t1","status":"OK","tg_tps":120.0,"context":65536,"config":{"kv":"int8"}}),
            json!({"trial_id":"t2","status":"OK","tg_tps":90.0,"context":131072,"config":{"kv":"fp16"},"anomalies":["Noisy"]}),
        ];
        let mut res = ResultData::default();
        let cards = super::pick_cards_for(&res, "single", &trials).unwrap();
        assert_eq!(cards["fastest"]["trial_id"], "t1");
        assert_eq!(cards["fastest"]["title"], "Fastest");
        assert_eq!(cards["balanced"]["trial_id"], "t1");
        assert_eq!(cards["max_context"]["trial_id"], "t2");
        assert_eq!(cards["max_context"]["warnings"], json!(["Noisy"]));
        let picks = crate::optimizer::picks_from_cards(&cards, &trials);
        assert_eq!(picks.fastest.unwrap()["trial_id"], "t1");

        // Empty saved cards still fall back for an older run.
        res.summary = json!({"views": {"single": {"picks": {
            "fastest": null, "balanced": null, "max_context": null
        }}}});
        assert_eq!(
            super::pick_cards_for(&res, "single", &trials).unwrap()["fastest"]["trial_id"],
            "t1"
        );
    }

    #[test]
    fn result_page_reads_shared_trial_notes_from_saved_view() {
        let res = ResultData {
            summary: json!({"views": {"multi-user": {"trial_notes": {"t2": [
                {"text": "Throughput varied by 40%.", "warning": true},
                {"text": "Replay (unscored) · 1.0 total t/s.", "warning": false}
            ]}}}}),
            ..Default::default()
        };
        let trial = json!({"trial_id": "t2"});
        let notes = super::saved_trial_notes(&res, "multi-user", &trial).unwrap();
        assert_eq!(
            notes,
            vec![
                super::TrialNote {
                    text: "Throughput varied by 40%.".into(),
                    warning: true
                },
                super::TrialNote {
                    text: "Replay (unscored) · 1.0 total t/s.".into(),
                    warning: false
                }
            ]
        );
        assert!(super::saved_trial_notes(&res, "single", &trial).is_none());
        assert!(super::saved_trial_notes(&res, "multi-user", &json!({"trial_id": "t3"})).is_none());
    }

    #[test]
    fn flagged_detection_prefers_saved_trials_over_old_ledger_rows() {
        let mut res = crate::artifacts::ResultData {
            ledger: vec![json!({"status":"OK","anomalies":["Old noise"]})],
            ..Default::default()
        };
        assert!(super::result_has_anomalies(&res));
        res.summary = json!({"use_cases": {"single": [
            {"status":"OK","anomalies":["Retried noise"]},
            {"status":"OK"}
        ]}});
        assert!(super::result_has_anomalies(&res));
        res.outcome = json!({"trials": [{"status":"OK"}]});
        assert!(!super::result_has_anomalies(&res));
    }

    #[test]
    fn verify_is_enabled_when_the_saved_profile_exists_and_nothing_is_running() {
        for mode in [
            crate::optimizer::Mode::Run,
            crate::optimizer::Mode::Plan,
            crate::optimizer::Mode::Instant,
        ] {
            for status in ["done", "failed", "cancelled", "interrupted"] {
                let actions = super::result_actions(mode, status, true, false, false, true, false);
                assert!(actions.verify, "{mode:?} {status}");
                assert!(!actions.verifying, "{mode:?} {status}");
            }
        }
        let during_run = super::result_actions(
            crate::optimizer::Mode::Run,
            "done",
            true,
            true,
            false,
            true,
            false,
        );
        assert!(!during_run.verify);
        assert!(!during_run.verifying);
        let during_check = super::result_actions(
            crate::optimizer::Mode::Run,
            "done",
            true,
            false,
            true,
            true,
            false,
        );
        assert!(!during_check.verify);
        assert!(during_check.verifying);
        let no_profile = super::result_actions(
            crate::optimizer::Mode::Run,
            "done",
            true,
            false,
            false,
            false,
            false,
        );
        assert!(!no_profile.verify);
        assert!(!no_profile.verifying);
    }

    #[test]
    fn action_state_gates_resume_verify_and_trial_rerun() {
        let stopped = super::result_actions(
            crate::optimizer::Mode::Run,
            "cancelled",
            true,
            false,
            false,
            true,
            true,
        );
        assert!(stopped.resume);
        assert!(stopped.verify);
        assert!(stopped.rerun_trial);
        let busy = super::result_actions(
            crate::optimizer::Mode::Run,
            "cancelled",
            true,
            true,
            true,
            true,
            true,
        );
        assert!(!busy.resume);
        assert!(!busy.verify);
        assert!(busy.verifying);
        assert!(!busy.rerun_trial);
        let done = super::result_actions(
            crate::optimizer::Mode::Run,
            "done",
            true,
            false,
            false,
            true,
            true,
        );
        assert!(!done.resume);
        assert!(done.rerun_trial);
        let plan = super::result_actions(
            crate::optimizer::Mode::Plan,
            "done",
            true,
            false,
            false,
            false,
            true,
        );
        assert!(!plan.resume);
        assert!(!plan.rerun_trial);
    }
    use crate::artifacts::ResultData;
    use serde_json::json;

    #[test]
    fn recommendation_uses_live_result_or_saved_summary_and_preserves_unknown_limits() {
        let mut res = ResultData::default();
        assert!(recommendation(&res).is_none());
        res.summary = json!({"recommendation": {
            "reason": "Best sustained throughput",
            "confidence": "Medium",
            "anomalies": ["Performance varied"],
            "cached": true,
            "resident_context": null,
            "startup_context": 65536,
            "selected_context": 32768,
            "metric_key": "pp_tps",
            "metric_label": "Prefill @ 32,768 tokens",
            "metric_text": "26,636.1 t/s",
            "metric_depth": 32768,
            "close_note": "Close finish: both profiles measured consistently."
        }});
        res.outcome = json!({"recommendation": {}});
        let info = recommendation(&res).unwrap();
        assert!(info.cached);
        assert_eq!(info.confidence, "Medium");
        assert_eq!(info.reason, "Best sustained throughput");
        assert_eq!(info.anomalies, ["Performance varied"]);
        assert_eq!(context_value(info.resident_context), "Not measured");
        assert_eq!(context_value(info.startup_context), "65,536 tokens");
        assert_eq!(info.selected_context, 32768);
        assert_eq!(info.metric_key, Some("pp_tps"));
        assert_eq!(info.metric_depth, Some(32768));
        assert!(info.close_note.unwrap().starts_with("Close finish"));
        assert_eq!(
            super::context_details(&info, Some(32768)),
            "Startup estimate 65,536 tokens"
        );
        let mut info = info;
        info.startup_context = None;
        assert!(super::context_details(&info, Some(32768)).is_empty());
        assert_eq!(
            super::context_details(&info, None),
            "Selected context 32,768 tokens"
        );

        res.outcome = res.summary.clone();
        res.outcome["recommendation"]["cached"] = json!(false);
        assert!(!recommendation(&res).unwrap().cached);
    }

    #[test]
    fn selected_metric_tiles_lead_with_workload_metric_and_prefill_depth() {
        let info = super::Recommendation {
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
            close_note: None,
        };
        let trial = json!({
            "tg_tps": 771.0,
            "pp_tps": 26983.8,
            "pp_by_depth": {"16384": 26983.8, "65536": 26636.1}
        });
        assert_eq!(
            super::metric_tiles(&trial, "tg_tps", Some(&info)),
            vec![
                ("Prefill @ 65,536 tokens".into(), "26,636.1 t/s".into()),
                ("Decode".into(), "771.0 t/s".into()),
            ]
        );
        assert!(
            super::profile_note_with_depth(&trial, "tg_tps", info.metric_depth)
                .contains("Prefill was measured at 65,536 tokens.")
        );
        let info = super::Recommendation {
            metric_key: Some("followup_ms"),
            metric_label: Some("Median follow-up"),
            metric_text: Some("558.6 ms"),
            metric_depth: None,
            ..info
        };
        let trial = json!({"tg_tps": 90.0, "agg_tps": 646.14});
        assert_eq!(
            super::metric_tiles(&trial, "agg_tps", Some(&info)),
            vec![
                ("Median follow-up".into(), "558.6 ms".into()),
                ("Total throughput".into(), "646.1 t/s".into()),
            ]
        );
    }
}
