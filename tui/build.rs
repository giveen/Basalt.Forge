//! Reuses the desktop app's pure presentation helpers (no GUI code) so the
//! terminal UI words and computes everything exactly as the desktop app does.
//! Each named item is copied verbatim from the upstream page sources.
use std::{env, fs, path::PathBuf};

const ITEMS: &[(&str, &[&str])] = &[
    (
        "result",
        &[
            "compact_value",
            "workload_label",
            "setting_value",
            "setting",
            "plan_values",
            "preview_scope",
            "memory_lines",
            "capability_lines",
            "differences",
            "readable_error",
            "config_brief",
            "hardware_lines",
            "show_decode_reference",
            "reference_text",
            "include_history",
            "elapsed_text",
            "Recommendation",
            "recommendation",
            "context_value",
            "context_details",
            "grouped_picks",
            "retry_link",
            "replacements_from",
            "replacements",
            "result_has_anomalies",
            "speed_text",
            "speed_metrics",
            "metric_tiles",
            "speed_comparison",
            "pick_title",
            "ResultActions",
            "result_actions",
            "anomaly_values",
            "warning_texts",
            "retry_note",
            "legacy_pick_cards",
            "pick_cards_for",
            "TrialNote",
            "saved_trial_notes",
            "legacy_trial_notes",
            "gpu_name",
            "memory_label",
            "saved_limits",
            "start_command",
        ],
    ),
    (
        "runs",
        &[
            "short_time",
            "mode_display",
            "status_colors",
            "MUTED_GREEN",
            "model_key",
            "pack_name",
            "split_pack",
            "normalized",
            "after_prefix",
            "without_quant",
            "history_labels",
            "Family",
            "families",
            "selection",
            "RUNS_PER_PAGE",
            "run_page",
            "variant_tabs",
            "model_groups",
            "entry_title",
        ],
    ),
    ("run", &["fmt_duration", "fmt_ctx", "fmt_ttft"]),
    (
        "mod",
        &[
            "stop_message",
            "powershell_literal",
            "short_model",
            "fmt_fixed",
            "fmt_speed",
            "fmt_ms",
            "trial_status",
        ],
    ),
    (
        "guide",
        &[
            "Topic",
            "Category",
            "GUIDE",
            "destination",
            "visible_topics",
        ],
    ),
    (
        "optimize",
        &[
            "WORKLOADS",
            "workload_name",
            "download_command",
            "custom_changes",
            "expert_changes",
            "gpu_device",
            "with_gpu_mode",
        ],
    ),
    (
        "gpu",
        &["multi_gpu_summary", "free_mib", "memory_cells", "link"],
    ),
    (
        "throughput",
        &["Series", "scale", "depth_label", "SERVER_NOTE"],
    ),
    ("info", &["compatibility_status"]),
];

fn declares(line: &str, name: &str) -> bool {
    let mut rest = line;
    for prefix in ["pub(crate) ", "pub(super) ", "pub "] {
        if let Some(r) = rest.strip_prefix(prefix) {
            rest = r;
            break;
        }
    }
    for kind in [
        "fn ",
        "const fn ",
        "struct ",
        "enum ",
        "const ",
        "static ",
        "type ",
    ] {
        if let Some(r) = rest.strip_prefix(kind)
            && let Some(tail) = r.strip_prefix(name)
        {
            return !tail.starts_with(|c: char| c.is_alphanumeric() || c == '_');
        }
    }
    false
}

fn extract(source: &str, name: &str) -> String {
    let lines: Vec<&str> = source.lines().collect();
    let start = lines
        .iter()
        .position(|l| declares(l, name))
        .unwrap_or_else(|| panic!("upstream item `{name}` not found"));
    let mut head = start;
    while head > 0 && (lines[head - 1].starts_with("#[") || lines[head - 1].starts_with("///")) {
        head -= 1;
    }
    let first = lines[start];
    let single = first.trim_end().ends_with(';');
    let end = if single {
        start
    } else {
        (start + 1..lines.len())
            .find(|&i| matches!(lines[i], "}" | "];" | ");" | "};" | "\"#;"))
            .unwrap_or_else(|| panic!("end of `{name}` not found"))
    };
    let mut block = lines[head..=end].join("\n");
    block = block
        .replace("pub(super) ", "pub ")
        .replace("pub(crate) ", "pub ");
    // Make the item itself visible to the terminal pages.
    let line = first
        .replace("pub(super) ", "pub ")
        .replace("pub(crate) ", "pub ");
    if !line.starts_with("pub ") {
        block = block.replacen(&line, &format!("pub {line}"), 1);
    }
    block
}

fn main() {
    let pages = PathBuf::from("../src/pages");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    for (file, names) in ITEMS {
        let path = pages.join(format!("{file}.rs"));
        println!("cargo:rerun-if-changed={}", path.display());
        let source = fs::read_to_string(&path).unwrap().replace("\r\n", "\n");
        let body: Vec<String> = names.iter().map(|n| extract(&source, n)).collect();
        fs::write(out.join(format!("{file}.rs")), body.join("\n\n")).unwrap();
    }
}
