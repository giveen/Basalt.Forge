use crate::{artifacts::ResultData, optimizer::has_anomalies, settings::RunRecord};
use crate::{
    install,
    optimizer::{self, FormOptions, Mode},
    settings,
};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

pub fn replay(
    result: &ResultData,
    report: Option<&install::InstallReport>,
    settings: &settings::Settings,
) -> Result<(PathBuf, PathBuf, String, FormOptions), String> {
    let (Some(req), Some(record)) = (&result.request, &result.record) else {
        return Err("Missing saved run request.".into());
    };
    if result.status == "running"
        || req.mode != Mode::Run
        || req.options.mode != Mode::Run
        || req.id != record.id
        || req.model != record.model
        || req.run_dir != record.dir
        || !Path::new(&req.model).is_file()
    {
        return Err("Check the saved request and model pack before benchmarking again.".into());
    }
    let Some(report) = report
        .filter(|r| r.live_ready && install::report_matches(r, &settings.root, &settings.python))
    else {
        return Err("Validate the updated Basalt installation in Settings first.".into());
    };
    let mut options = req.options.clone();
    options.reuse_measurements = false;
    optimizer::validate_options(&options)?;
    Ok((
        report.root.clone(),
        req.model_path(),
        record.model_name.clone(),
        options,
    ))
}

pub fn load_history(
    result: &ResultData,
    recent: &[RunRecord],
    send: impl FnOnce(String, Vec<String>) + Send + 'static,
) {
    let Some(current) = &result.record else {
        return;
    };
    let Some(selected) = Benchmark::selected(result) else {
        return;
    };
    let records = recent
        .iter()
        .filter(|r| {
            r.id != current.id
                && r.model == current.model
                && r.created < current.created
                && r.status == "done"
                && r.goal == current.goal
                && r.mode == current.mode
        })
        .cloned()
        .collect();
    let id = current.id.clone();
    std::thread::spawn(move || send(id, selected.history(records)));
}

pub fn export(result: &ResultData, history: &[String]) -> Result<PathBuf, String> {
    let record = result.record.as_ref().ok_or("No run folder available.")?;
    let dir = Path::new(&record.dir);
    if !crate::artifacts::publication_matches(dir, &result.summary) {
        return Err("Reopen the run and check the saved files before exporting.".into());
    }
    let path = dir.join("benchmark.md");
    settings::write_atomic(&path, markdown(result, history).as_bytes())
        .map_err(|e| format!("Could not export Markdown. {e}"))?;
    Ok(path)
}

fn clean(t: &Value) -> bool {
    t["status"] == "OK" && !has_anomalies(t) && t["cached"] != true && t["earlier"] != true
}

fn hardware(probe: &Value) -> Option<Value> {
    let pack = &probe["pack"];
    let cards: Vec<_> = probe["hardware"]["gpus"]
        .as_array()?
        .iter()
        .map(|g| json!([g["index"], g["name"], g["vram_mib"]]))
        .collect();
    if cards.is_empty() || pack["total_bytes"].as_u64().unwrap_or(0) == 0 {
        return None;
    }
    Some(json!([
        pack["total_bytes"],
        pack["quant"],
        pack["arch"],
        cards,
        probe["hardware"]["cpu_name"]
    ]))
}

fn signature(t: &Value) -> Value {
    json!([
        t["use_case"],
        t["fixtures"],
        t["context"],
        t["config"],
        t["streams_total"],
        t["gen_tokens"],
        t["prompt_target"],
        t["legacy_prompt"],
        t["engine_flags"]
    ])
}

pub struct Benchmark {
    hardware: Value,
    signature: Value,
    workload: Value,
    engine: String,
    metric: &'static str,
    rate: f64,
}

impl Benchmark {
    pub fn selected(result: &ResultData) -> Option<Self> {
        let doc = &result.outcome;
        if doc["valid"] != true {
            return None;
        }
        let id = doc["recommendation"]["trial_id"].as_str()?;
        let trial = doc["trials"]
            .as_array()?
            .iter()
            .find(|t| t["trial_id"] == id && clean(t))?;
        if !trial["fixtures"].is_string()
            || !trial["config"].is_object()
            || !trial["context"].is_u64()
        {
            return None;
        }
        let metric = if trial["agg_tps"].as_f64().is_some_and(|v| v > 0.) {
            "agg_tps"
        } else {
            "tg_tps"
        };
        Some(Self {
            hardware: hardware(&result.probe)?,
            signature: signature(trial),
            workload: doc["workload"].clone(),
            engine: result.probe["hardware"]["engine_version"]
                .as_str()?
                .to_owned(),
            metric,
            rate: trial[metric].as_f64().filter(|v| *v > 0.)?,
        })
    }

    fn compare(&self, probe: &Value, doc: &Value) -> Option<String> {
        let version = probe["hardware"]["engine_version"].as_str()?;
        if version.is_empty()
            || self.engine.is_empty()
            || version == self.engine
            || hardware(probe)? != self.hardware
            || doc["valid"] != true
            || doc["workload"] != self.workload
        {
            return None;
        }
        let previous = doc["trials"]
            .as_array()?
            .iter()
            .rev()
            .find(|t| clean(t) && signature(t) == self.signature)?;
        let old = previous[self.metric].as_f64().filter(|v| *v > 0.)?;
        let kind = if self.metric == "agg_tps" {
            "aggregate"
        } else {
            "decode"
        };
        Some(format!(
            "{version} → {}  ·  {old:.2} → {:.2} t/s {kind}  ·  {:+.1}%",
            self.engine,
            self.rate,
            100. * (self.rate / old - 1.)
        ))
    }

    pub fn history(&self, records: Vec<RunRecord>) -> Vec<String> {
        let read = |path: &Path| serde_json::from_slice::<Value>(&std::fs::read(path).ok()?).ok();
        records
            .iter()
            .filter_map(|r| {
                let dir = Path::new(&r.dir);
                let probe = read(&dir.join("probe.json"))?;
                if probe["hardware"]["engine_version"] == self.engine {
                    return None;
                }
                let doc = read(&dir.join("summary.json"))?;
                if !crate::artifacts::publication_matches(dir, &doc) {
                    return None;
                }
                let change = self.compare(&probe, &doc)?;
                Some(format!(
                    "{}  ·  {change}",
                    r.created.get(..10).unwrap_or_default()
                ))
            })
            .take(5)
            .collect()
    }
}

fn cell(value: &Value) -> String {
    match value {
        Value::Number(n) => n.to_string(),
        Value::String(s) => s
            .chars()
            .filter(|c| c.is_alphanumeric() || " ._+,:()-·→%".contains(*c))
            .take(96)
            .collect(),
        _ => "—".into(),
    }
}

pub fn markdown(result: &ResultData, history: &[String]) -> String {
    let doc = &result.outcome;
    let pack = &result.probe["pack"];
    let devices = result.probe["hardware"]["gpus"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|g| cell(&g["name"]))
        .collect::<Vec<_>>()
        .join(", ");
    let mut lines = vec!["# Basalt Forge benchmark".to_owned(),String::new(),
        format!("Exported by Forge {} · GPUs {devices}",env!("CARGO_PKG_VERSION")),
        format!("{} · {} · Basalt {}",cell(&pack["model"]),cell(&pack["quant"]),cell(&result.probe["hardware"]["engine_version"])),
        format!("\nWorkload {} · selected trial {}",cell(&doc["workload"]),cell(&doc["recommendation"]["trial_id"])),
        String::new(),
        "| Trial | Goal | Placement | KV | Spec | Context | Decode t/s | Total t/s | Prefill t/s | TTFT ms | Mean GPU W | Peak GPU W | Tokens/J | Power window |".into(),
        "|---|---|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---|".into()];
    if doc["fallback"].is_object() {
        let choice = if doc["fallback"]["accepted"] == true {
            "Selected for speed"
        } else {
            "No profile selected"
        };
        lines[4] = format!(
            "Workload {} · {choice} · {} · Speed candidate {} at {} t/s",
            cell(&doc["workload"]),
            cell(&doc["fallback"]["reason"]),
            cell(&doc["fallback"]["trial_id"]),
            cell(&doc["fallback"]["speed"])
        );
    }
    let mut seen = std::collections::HashSet::new();
    for t in doc["trials"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|t| clean(t))
    {
        if let Some(id) = t["trial_id"].as_str()
            && !seen.insert(id)
        {
            continue;
        }
        let cfg = &t["config"];
        let mut placement = cfg["gpu_topology"].as_str().unwrap_or("single").to_owned();
        if cfg["source"] == "stock" {
            placement.push_str(" · Basalt defaults");
        }
        for detail in ["gpu_order", "gpu_share"] {
            if let Some(value) = cfg[detail].as_str() {
                placement.push(' ');
                placement.push_str(value);
            }
        }
        let scope = if t["gpu_joules"].is_number() {
            "Scored batches"
        } else if t["tokens_per_joule"].is_number() {
            "Whole trial"
        } else if t["power_note"].is_string() {
            "Too few samples"
        } else {
            ""
        };
        let cells = [
            &t["trial_id"],
            &t["use_case"],
            &json!(placement),
            &cfg["kv"],
            &cfg["spec"],
            &t["context"],
            &t["tg_tps"],
            &t["agg_tps"],
            &t["pp_tps"],
            &t["ttft_ms"],
            &t["mean_gpu_w"],
            &t["peak_gpu_w"],
            &t["tokens_per_joule"],
            &json!(scope),
        ]
        .map(cell);
        lines.push(format!("| {} |", cells.join(" | ")));
    }
    lines.extend([String::new(), "Only successful, unflagged, uncached trials are shown. Scored batches use output tokens divided by estimated GPU energy during those batches. Whole trials use throughput divided by average GPU power including startup.".into()]);
    if !history.is_empty() {
        lines.push("\n## Earlier engines\n".into());
        for row in history {
            lines.push(format!("- {}", cell(&json!(row))));
        }
    }
    lines.join("\n") + "\n"
}

#[cfg(test)]
mod tests {
    use super::*;
    fn run() -> ResultData {
        ResultData {
            probe: json!({"hardware":{"engine_version":"v2","gpus":[{"name":"A","index":0,"vram_mib":128}]},"pack":{"model":"Test","total_bytes":5678,"path":"/private/secret"}}),
            outcome: json!({"valid":true,"workload":"chat","recommendation":{"trial_id":"t1"},
                "trials":[{"trial_id":"t1","fixtures":"conversation","config":{"spec":4},"context":8192,"status":"OK","tg_tps":125,"tokens_per_joule":0.5},
                          {"trial_id":"hidden","status":"OK","cached":true}]}),
            ..Default::default()
        }
    }

    #[test]
    fn history_matches_only_comparable_measurements() {
        let mut older = run();
        let selected = Benchmark::selected(&older).unwrap();
        assert!(selected.compare(&older.probe, &older.outcome).is_none());
        older.probe["hardware"]["engine_version"] = json!("v1");
        older.outcome["trials"][0]["tg_tps"] = json!(100);
        assert!(
            selected
                .compare(&older.probe, &older.outcome)
                .unwrap()
                .contains("+25.0%")
        );
        for (key, val) in [
            ("context", json!(4096)),
            ("cached", json!(true)),
            ("fixtures", json!("coding")),
            ("config", json!({"spec":0})),
        ] {
            let mut doc = older.outcome.clone();
            doc["trials"][0][key] = val;
            assert!(selected.compare(&older.probe, &doc).is_none());
        }
        older.probe["hardware"]["gpus"][0]["name"] = json!("B");
        assert!(selected.compare(&older.probe, &older.outcome).is_none());
    }

    #[test]
    fn report_identifies_exporter_and_deduplicates_reused_trials() {
        let mut data = run();
        let rows = data.outcome["trials"].as_array_mut().unwrap();
        rows.push(rows[0].clone());
        let report = markdown(&data, &[]);
        assert!(report.contains("Exported by Forge"));
        assert_eq!(report.matches("| t1 |").count(), 1);
    }

    #[test]
    fn report_omits_paths_and_cached_results() {
        let report = markdown(&run(), &[]);
        assert!(report.contains("t1") && report.contains("0.5"));
        assert!(report.contains("Whole trial |"));
        let mut data = run();
        data.outcome["trials"][0]["gpu_joules"] = json!(100);
        assert!(markdown(&data, &[]).contains("Scored batches |"));
        assert!(!report.contains("private") && !report.contains("hidden"));
    }
}
