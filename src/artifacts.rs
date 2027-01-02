use crate::optimizer::RunRequest;
use crate::settings::{RunRecord, SnapshotState, write_json_atomic};
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};

/// Record launches and stops even when Python never starts or is killed.
pub fn log_process(request: &RunRequest, event: &str, code: Option<i32>) {
    if !request.options.advanced_logging {
        return;
    }
    let log = Path::new(&request.run_dir).join("forge.log");
    let mut options = fs::OpenOptions::new();
    options.append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    match log.symlink_metadata() {
        Ok(meta) if meta.is_file() => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            options.create_new(true);
        }
        _ => return,
    }
    let entry = serde_json::json!({
        "event": event, "utc": chrono::Utc::now().to_rfc3339(), "forge": env!("CARGO_PKG_VERSION"),
        "platform": std::env::consts::OS, "arch": std::env::consts::ARCH,
        "mode": request.mode, "goal": request.goal, "code": code
    });
    use std::io::Write;
    if let Err(err) = options
        .open(log)
        .and_then(|mut file| writeln!(file, "{entry}"))
    {
        eprintln!("Could not record Forge process status: {err}");
    }
}

#[derive(Clone, Debug, Default)]
pub struct ResultData {
    pub record: Option<RunRecord>,
    pub request: Option<RunRequest>,
    pub outcome: Value,
    pub summary: Value,
    pub ledger: Vec<Value>,
    pub ledger_picks: Value,
    pub probe: Value,
    pub baseline: Value,
    pub config: Value,
    pub config_path: Option<PathBuf>,
    pub extended_pass: Option<String>,
    pub checks: crate::checks::Evidence,
    pub report_path: Option<PathBuf>,
    pub log_path: Option<PathBuf>,
    pub log_tail: String,
    pub status: String,
    pub error: Option<String>,
}

impl ResultData {
    pub fn retry_problem(
        &self,
        report: Option<&crate::install::InstallReport>,
    ) -> Option<&'static str> {
        let identity = self
            .summary
            .get("identity")
            .or_else(|| self.ledger.first()?.get("identity"));
        if self.summary.is_null() && self.ledger.is_empty() {
            return None;
        }
        match identity {
            Some(id) if id["version"] == 1 && id["fingerprint"].is_string() => {
                if report
                    .filter(|r| r.live_ready)
                    .is_some_and(|r| id["engine"] != r.engine_version.trim_start_matches('v'))
                {
                    Some(
                        "Basalt has changed. Benchmark again to keep the original results separate.",
                    )
                } else {
                    None
                }
            }
            _ => Some(
                "Forge cannot verify these measurements. Benchmark again to keep the original results separate.",
            ),
        }
    }
}

/// History stores a proposed path before the process starts. Only expose it after publication.
pub fn reconcile_record(record: &mut RunRecord) {
    if record.mode != "run" || record.status != "done" {
        return;
    }
    let dir = Path::new(&record.dir);
    let summary = read_json(&dir.join("summary.json"));
    if !publication_matches(dir, &summary) {
        record.status = "interrupted".into();
        record.detail =
            "Saved files are incomplete or changed. Resume recovery or start a fresh benchmark."
                .into();
        record.config_path.clear();
    } else if speed_offer(&summary).is_some() {
        record.config_path.clear();
        record.detail = "Report saved. No profile selected.".into();
    } else if summary["valid"] == true && summary["artifacts"].is_object() {
        record.config_path = dir
            .join("basalt_config.json")
            .to_string_lossy()
            .into_owned();
    }
}

fn read_json(path: &Path) -> Value {
    fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .unwrap_or(Value::Null)
}

fn text_tail(path: &Path) -> String {
    let Ok(bytes) = fs::read(path) else {
        return String::new();
    };
    let text = String::from_utf8_lossy(&bytes);
    let lines: Vec<&str> = text.lines().collect();
    let tail = lines[lines.len().saturating_sub(160)..].join("\n");
    if tail.len() > 24000 {
        let cut = tail.floor_char_boundary(tail.len() - 24000);
        tail[cut..].to_string()
    } else {
        tail
    }
}

/// A zero exit code alone does not establish that this request published its outputs.
pub enum Resume {
    Continue,
    RetryFlagged,
    RetryTrial(String),
    Speed,
}

pub fn prepare_resume(
    record: &RunRecord,
    mut request: RunRequest,
    action: &Resume,
) -> Result<(RunRequest, String), String> {
    use crate::optimizer;
    if request.id != record.id
        || Path::new(&request.run_dir) != Path::new(&record.dir)
        || request.model != record.model
    {
        return Err("Saved request does not match the run. Start a fresh benchmark.".into());
    }
    if request.mode != optimizer::Mode::Run {
        return Err("Only live optimizer runs can resume or re-measure trials.".into());
    }
    crate::install::check_resume_paths(
        &request.root_path(),
        &request.model_path(),
        &request.python_override,
    )?;
    let (args, detail) = match action {
        Resume::Continue => (optimizer::resume_args(&request)?, "Resuming…".into()),
        Resume::RetryFlagged => (
            optimizer::retry_flagged_args(&request, None)?,
            "Re-measuring unstable trials…".into(),
        ),
        Resume::RetryTrial(id) => (
            optimizer::retry_flagged_args(&request, Some(id))?,
            format!("Re-measuring trial {id}…"),
        ),
        Resume::Speed => {
            let mut args = optimizer::resume_args(&request)?;
            args.push("--accept-speed-fallback".into());
            (args, "Validating speed profile…".into())
        }
    };
    request.args = args;
    Ok((request, detail))
}

pub fn finish<'a>(
    request: &RunRequest,
    run_dir: &Path,
    parsed: &Value,
    code: Option<i32>,
    cancelled: bool,
    log: impl DoubleEndedIterator<Item = &'a str>,
) -> (&'static str, String, Option<SnapshotState>) {
    use crate::optimizer::Mode;
    let (mut status, mut detail) = if cancelled {
        let message = match request.mode {
            Mode::Run => "Run stopped. You can resume it from Profiles & runs.",
            Mode::Instant => "Instant profile generation canceled.",
            Mode::Plan => "Preview canceled before a plan was generated.",
        };
        ("cancelled", message.to_owned())
    } else if request.mode == Mode::Plan
        && parsed["mode"] == "placement-blocked"
        && let Some(reason) = parsed["blocked"].as_str()
    {
        ("blocked", reason.to_owned())
    } else if code == Some(0) {
        match completed_output(request, parsed) {
            Ok(message) => ("done", message.to_owned()),
            Err(reason) => {
                let detail = parsed["error"]
                    .as_str()
                    .map_or_else(|| reason.to_owned(), |error| format!("{reason} {error}"));
                ("failed", detail)
            }
        }
    } else {
        let mut lines: Vec<_> = log
            .rev()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .take(3)
            .collect();
        lines.reverse();
        let tail = lines.join(" · ");
        let mut message = if let Some(code) = code {
            format!("Optimizer exited with code {code}.")
        } else {
            "The optimizer stopped before it finished.".to_string()
        };
        let reason = parsed["error"].as_str().unwrap_or(&tail);
        if let Some((_, detail)) = reason.rsplit_once("basalt-optimize: error: ") {
            message = detail.to_owned();
        } else if !reason.is_empty() {
            message = format!("{message} {reason}");
        }
        ("failed", message)
    };
    let snapshot = (status == "done" || parsed["valid"] == false).then(|| {
        let Err(err) = save_result_json(run_dir, parsed) else {
            return SnapshotState::Current;
        };
        if status == "done" && request.mode == Mode::Plan {
            status = "failed";
            detail = "The preview could not be saved.".into();
        }
        detail.push_str(&format!(" Could not save Forge’s result snapshot. {err:#}"));
        SnapshotState::WriteFailed {
            at: std::time::SystemTime::now(),
            rejected: parsed["valid"] == false,
        }
    });
    (status, detail, snapshot)
}

pub fn unchanged_result(doc: &Value, code: Option<i32>, cancelled: bool) -> Option<(String, bool)> {
    if doc["incompatible"] == true || doc["publication_failed"] == true {
        return Some((
            doc["error"]
                .as_str()
                .unwrap_or("Unable to save this result.")
                .to_owned(),
            true,
        ));
    }
    (!cancelled && code == Some(0) && doc["retry_unchanged"] == true).then(|| {
        (
            "No trials needed remeasurement. The previous result is unchanged.".to_owned(),
            false,
        )
    })
}

pub fn speed_offer(doc: &Value) -> Option<String> {
    let offer = &doc["fallback"];
    if doc["valid"] != false || offer["accepted"] != false {
        return None;
    }
    Some(format!(
        "{} Save {} for speed ({:.2} t/s)?",
        offer["reason"].as_str()?,
        offer["trial_id"].as_str()?,
        offer["speed"].as_f64()?
    ))
}

pub fn completed_output(request: &RunRequest, doc: &Value) -> Result<&'static str, &'static str> {
    use crate::optimizer::Mode;
    if !doc.is_object() {
        return Err("The optimizer returned no readable JSON result.");
    }
    if request.mode == Mode::Run && speed_offer(doc).is_some() {
        let path = request.paths().report_path;
        if doc["html_path"]
            .as_str()
            .is_some_and(|p| crate::paths::same_path(Path::new(p), &path))
            && fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() > 0)
        {
            return Ok("Report saved. No profile selected.");
        }
    }
    if doc["valid"] == false {
        return Err("Profile rejected.");
    }
    if request.mode == Mode::Plan {
        return if doc["mode"] == "plan-only"
            && doc["anchor"].is_object()
            && doc["planned_configs"].is_u64()
        {
            Ok("Plan generated.")
        } else {
            Err("The optimizer returned an incomplete plan.")
        };
    }
    let paths = request.paths();
    let matches = |field: &str, path: &Path| {
        doc[field]
            .as_str()
            .is_some_and(|actual| crate::paths::same_path(Path::new(actual), path))
    };
    if doc["valid"] != true
        || !matches("config_path", &paths.config_path)
        || !read_json(&paths.config_path)["models"][0].is_object()
    {
        return Err("The optimizer did not return a readable saved profile.");
    }
    if request.mode == Mode::Instant {
        return Ok("Instant profile saved.");
    }
    if !matches("html_path", &paths.report_path)
        || !fs::metadata(paths.report_path).is_ok_and(|m| m.is_file() && m.len() > 0)
    {
        return Err("The optimizer did not save a readable report.");
    }
    Ok("Profile and report saved.")
}

pub fn save_result_json(dir: &Path, outcome: &Value) -> anyhow::Result<()> {
    write_json_atomic(&dir.join("forge-result.json"), outcome)
}

fn normalize_request_paths(request: &mut RunRequest) {
    request.root = crate::paths::strip_verbatim_text(&request.root);
    request.model = crate::paths::strip_verbatim_text(&request.model);
    request.run_dir = crate::paths::strip_verbatim_text(&request.run_dir);
    request.config_path = crate::paths::strip_verbatim_text(&request.config_path);
    request.report_path = crate::paths::strip_verbatim_text(&request.report_path);
    request.python_override = crate::paths::strip_verbatim_text(&request.python_override);
    for arg in &mut request.args {
        *arg = crate::paths::strip_verbatim_text(arg);
    }
}

pub fn load_request(dir: &Path) -> Option<RunRequest> {
    let mut request = fs::read(dir.join("forge-request.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<RunRequest>(&bytes).ok())?;
    normalize_request_paths(&mut request);
    Some(request)
}

fn profile_version(path: &Path) -> Option<Value> {
    let meta = fs::metadata(path).ok()?;
    let modified = meta.modified().ok()?;
    Some(serde_json::json!([
        path.file_name()?.to_str()?,
        meta.len(),
        modified
    ]))
}

pub fn publication_matches(dir: &Path, summary: &Value) -> bool {
    use sha2::{Digest, Sha256};
    if dir.join(".forge-publishing.json").exists() {
        return false;
    }
    if summary.get("artifacts").is_none() {
        return summary.get("identity").is_none();
    }
    [
        ("probe", "probe.json"),
        ("baseline", "baseline.json"),
        ("html", "report.html"),
        ("config", "basalt_config.json"),
    ]
    .into_iter()
    .all(|(key, file)| {
        if key == "config" && summary["valid"] == false {
            return true;
        }
        fs::read(dir.join(file)).is_ok_and(|bytes| {
            summary["artifacts"][key].as_str() == Some(&format!("{:x}", Sha256::digest(bytes)))
        })
    })
}

pub fn load_result(dir: &Path, record: Option<RunRecord>) -> ResultData {
    let dir = match dir.to_str() {
        Some(text) => PathBuf::from(crate::paths::strip_verbatim_text(text)),
        None => dir.to_path_buf(),
    };
    let summary_path = dir.join("summary.json");
    let snapshot_path = dir.join("forge-result.json");
    let modified = |path: &Path| fs::metadata(path).and_then(|m| m.modified()).ok();
    let summary_time = modified(&summary_path);
    let snapshot_time = modified(&snapshot_path);
    // A later attempt can publish files even if the history update is lost.
    let failed_write = match record.as_ref().map(|r| r.snapshot) {
        Some(SnapshotState::WriteFailed { at, rejected })
            if summary_time <= Some(at) && snapshot_time <= Some(at) =>
        {
            Some(rejected)
        }
        _ => None,
    };
    let rejected_write = failed_write == Some(true);
    let mut summary = read_json(&summary_path);
    if rejected_write && summary["valid"] != false {
        summary = Value::Null;
    }
    // A failed retry may publish only a rejection, leaving the prior summary.
    // Prefer the desktop snapshot on ties. A newer full summary can recover
    // measured results when both the snapshot and history writes failed.
    let recover = failed_write.is_some()
        || summary["artifacts"].is_object()
        || (summary["valid"].is_boolean()
            && summary["trials"].is_array()
            && summary["use_cases"].is_object()
            && summary_time > snapshot_time);
    let mut outcome = if recover {
        let mut recovered = summary.clone();
        // A summary is measurement data. Resolve actions from the run folder only.
        if let Some(fields) = recovered.as_object_mut() {
            fields.remove("config_path");
            fields.remove("html_path");
        }
        recovered
    } else {
        read_json(&snapshot_path)
    };
    let probe = read_json(&dir.join("probe.json"));
    // For older runs, use only the adapters recorded by that run.
    if outcome.is_object()
        && !outcome["gpu_labels"].is_array()
        && let Some(cards) = probe["hardware"]["gpus"].as_array()
    {
        outcome["gpu_labels"] = Value::Array(
            cards
                .iter()
                .map(|gpu| Value::String(crate::install::gpu_label(gpu)))
                .collect(),
        );
    }
    let baseline = read_json(&dir.join("baseline.json"));
    let request = load_request(&dir);

    let mut config_path = outcome
        .get("config_path")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(|s| PathBuf::from(crate::paths::strip_verbatim_text(s)));
    // A resumed run can leave the previous configuration in this folder.
    let interrupted_save = !publication_matches(&dir, &summary)
        || (outcome["identity"].is_object() && summary.is_null());
    let report_only = speed_offer(&outcome).is_some();
    let rejected = rejected_write
        || interrupted_save
        || outcome
            .get("valid")
            .and_then(Value::as_bool)
            .or_else(|| summary.get("valid").and_then(Value::as_bool))
            == Some(false);
    if rejected {
        config_path = None;
    } else if config_path.is_none() {
        let fallback = dir.join("basalt_config.json");
        if fallback.is_file() {
            config_path = Some(fallback);
        }
    }
    let config = config_path
        .as_ref()
        .map(|p| read_json(p))
        .unwrap_or(Value::Null);
    let extended_pass = config_path.as_deref().and_then(|path| {
        let stamp = read_json(&dir.join("extended-check.json"));
        let date = stamp["passed"].as_str()?;
        chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d").ok()?;
        (config.is_object() && stamp["profile"] == profile_version(path)?).then(|| date.to_owned())
    });
    let mut report_path = outcome
        .get("html_path")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(|s| PathBuf::from(crate::paths::strip_verbatim_text(s)));
    if report_path.is_none() && !(rejected_write && summary.is_null()) {
        let fallback = dir.join("report.html");
        if fallback.is_file() {
            report_path = Some(fallback);
        }
    }
    if interrupted_save {
        report_path = None;
    }
    let log_path = Some(dir.join("forge-output.log"));
    let log_tail = log_path.as_ref().map(|p| text_tail(p)).unwrap_or_default();

    let mut status = record
        .as_ref()
        .map(|r| r.status.clone())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            if !outcome.is_null() || !summary.is_null() {
                "done".into()
            } else {
                "interrupted".into()
            }
        });
    if outcome["mode"] == "placement-blocked" && outcome["blocked"].is_string() && rejected {
        status = "blocked".into();
    } else if interrupted_save {
        status = "interrupted".into();
    } else if rejected && !report_only && status == "done" {
        status = "failed".into();
    }
    let error = record
        .as_ref()
        .and_then(|r| {
            if matches!(
                r.status.as_str(),
                "failed" | "cancelled" | "interrupted" | "blocked"
            ) && !r.detail.trim().is_empty()
            {
                Some(r.detail.clone())
            } else {
                None
            }
        })
        .or_else(|| outcome["blocked"].as_str().map(str::to_owned))
        .or_else(|| {
            interrupted_save
                .then(|| "Saved files are incomplete or changed. Resume recovery or start a fresh benchmark.".into())
        })
        .or_else(|| {
            (rejected && !report_only).then(|| "The generated profile failed validation.".into())
        });

    let ledger = crate::optimizer::ledger_results(
        &dir.join("trials.jsonl"),
        record.as_ref().map_or(0, |r| r.previous_ledger_bytes),
    );
    let ledger_picks = crate::optimizer::ledger_picks(&dir.join("trials.jsonl"));
    ResultData {
        ledger,
        ledger_picks,
        record,
        request,
        outcome,
        summary,
        probe,
        baseline,
        config,
        config_path,
        extended_pass,
        checks: crate::checks::Evidence::load(&dir),
        report_path,
        log_path,
        log_tail,
        status,
        error,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::optimizer::{FormOptions, Mode};
    use serde_json::json;
    use std::time::{SystemTime, UNIX_EPOCH};

    struct Temp(PathBuf);

    impl Temp {
        fn new(name: &str) -> Self {
            let stamp = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let base = std::env::temp_dir().join(format!(
                "basalt-forge-artifacts-{name}-{}-{stamp}",
                std::process::id()
            ));
            fs::create_dir_all(&base).unwrap();
            Self(crate::paths::canonicalize(&base).unwrap_or(base))
        }
        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn request(dir: &Path, root: &Path, model: &Path) -> RunRequest {
        RunRequest {
            id: "run-1".into(),
            root: root.to_string_lossy().into_owned(),
            model: model.to_string_lossy().into_owned(),
            mode: Mode::Run,
            goal: "auto".into(),
            options: FormOptions::default(),
            args: vec!["--run".into()],
            run_dir: dir.to_string_lossy().into_owned(),
            config_path: dir
                .join("basalt_config.json")
                .to_string_lossy()
                .into_owned(),
            report_path: dir.join("report.html").to_string_lossy().into_owned(),
            python_override: String::new(),
            created: "2026-01-01T00:00:00+00:00".into(),
        }
    }

    #[test]
    fn blocked_plan_preserves_placement_reason_without_history() {
        let temp = Temp::new("blocked");
        let doc = json!({"mode":"placement-blocked","valid":false,"blocked":"Peer unavailable","planned_configs":0});
        save_result_json(temp.path(), &doc).unwrap();
        let result = load_result(temp.path(), None);
        assert_eq!(result.status, "blocked");
        assert_eq!(result.error.as_deref(), Some("Peer unavailable"));
        assert!(result.config_path.is_none());
    }

    #[test]
    fn report_only_and_interrupted_publication_block_launch() {
        let temp = Temp::new("report-only");
        let req = request(temp.path(), temp.path(), temp.path());
        fs::write(&req.report_path, "report").unwrap();
        fs::write(&req.config_path, "old").unwrap();
        let doc = json!({"valid":false,"html_path":req.report_path,
            "fallback":{"accepted":false,"reason":"Quality unverified","speed":42,"trial_id":"t001"}});
        assert!(completed_output(&req, &doc).is_ok());
        save_result_json(temp.path(), &doc).unwrap();
        let result = load_result(temp.path(), None);
        assert_eq!(result.status, "done");
        assert!(result.config_path.is_none() && result.error.is_none());
        assert!(speed_offer(&result.outcome).unwrap().contains("42.00"));
        save_result_json(temp.path(), &json!({"valid":true})).unwrap();
        fs::write(temp.path().join(".forge-publishing.json"), "{}").unwrap();
        let result = load_result(temp.path(), None);
        assert_eq!(result.status, "interrupted");
        assert!(result.config_path.is_none() && result.report_path.is_none());
    }

    #[test]
    fn completion_requires_mode_specific_output() {
        let temp = Temp::new("completion");
        let mut req = request(temp.path(), temp.path(), temp.path());
        let doc =
            json!({"valid": true, "config_path": req.config_path, "html_path": req.report_path});
        assert!(completed_output(&req, &doc).is_err());
        write_json_atomic(
            Path::new(&req.config_path),
            &json!({"models":[{"model":"test"}]}),
        )
        .unwrap();
        assert!(completed_output(&req, &doc).is_err());
        fs::write(&req.report_path, "report").unwrap();
        assert_eq!(
            completed_output(&req, &doc),
            Ok("Profile and report saved.")
        );
        for bad in [
            Value::Null,
            json!({}),
            json!({"retry_unchanged":true}),
            json!({"valid":false}),
        ] {
            assert!(completed_output(&req, &bad).is_err());
        }
        req.mode = Mode::Instant;
        fs::remove_file(&req.report_path).unwrap();
        assert!(completed_output(&req, &doc).is_ok());
        fs::write(&req.config_path, "{").unwrap();
        assert!(completed_output(&req, &doc).is_err());
        req.mode = Mode::Plan;
        assert!(completed_output(&req, &doc).is_err());
        assert!(
            completed_output(
                &req,
                &json!({"mode":"plan-only","anchor":{},"planned_configs":2})
            )
            .is_ok()
        );
    }

    #[test]
    fn published_summary_survives_stale_history_and_snapshot() {
        let temp = Temp::new("stale-history");
        let dir = temp.path();
        for valid in [false, true] {
            save_result_json(dir, &json!({"valid": !valid})).unwrap();
            fs::OpenOptions::new()
                .write(true)
                .open(dir.join("forge-result.json"))
                .unwrap()
                .set_modified(UNIX_EPOCH + std::time::Duration::from_secs(1_600_000_000))
                .unwrap();
            write_json_atomic(
                &dir.join("summary.json"),
                &json!({"valid":valid,"trials":[],"use_cases":{}}),
            )
            .unwrap();
            let loaded = load_result(
                dir,
                Some(RunRecord {
                    status: "done".into(),
                    ..Default::default()
                }),
            );
            assert_eq!(loaded.status, if valid { "done" } else { "failed" });
        }
    }

    #[test]
    fn rejection_without_snapshot_hides_prior_publication() {
        let temp = Temp::new("early-rejection");
        let dir = temp.path();
        let prior = json!({"valid":true,"trials":[],"use_cases":{}});
        write_json_atomic(&dir.join("summary.json"), &prior).unwrap();
        save_result_json(dir, &prior).unwrap();
        fs::write(dir.join("basalt_config.json"), "{}").unwrap();
        fs::write(dir.join("report.html"), "report").unwrap();
        let loaded = load_result(
            dir,
            Some(RunRecord {
                status: "failed".into(),
                snapshot: SnapshotState::WriteFailed {
                    at: SystemTime::now(),
                    rejected: true,
                },
                ..Default::default()
            }),
        );
        assert!(loaded.summary.is_null() && loaded.outcome.is_null());
        assert!(loaded.config_path.is_none() && loaded.report_path.is_none());
        let mut stale = loaded.record.unwrap();
        stale.snapshot = SnapshotState::WriteFailed {
            at: UNIX_EPOCH,
            rejected: true,
        };
        let newer = load_result(dir, Some(stale));
        assert_eq!(newer.outcome["valid"], true);
        assert!(newer.report_path.is_some());
    }

    #[test]
    fn profile_checks_survive_reopening_and_track_environment_changes() {
        use crate::checks::{Check, Environment};
        let temp = Temp::new("verification");
        let dir = temp.path();
        let model = dir.join("model.basalt");
        let engine = crate::install::bin_path(dir, "basalt");
        fs::create_dir_all(engine.parent().unwrap()).unwrap();
        fs::write(&engine, "engine").unwrap();
        fs::write(&model, "weights").unwrap();
        write_json_atomic(&dir.join("forge-request.json"), &request(dir, dir, &model)).unwrap();
        let config = dir.join("basalt_config.json");
        write_json_atomic(
            &config,
            &json!({"models":[{"model":"model.basalt","gpu":"0"}]}),
        )
        .unwrap();
        let mut res = load_result(dir, None);
        let mut scan = crate::install::InstallReport {
            root: dir.into(),
            valid: true,
            engine_version: "v1".into(),
            hardware: json!({"driver":{"name":"550"},"gpus":[{"name":"GPU","board":"PCI 01","vram_mib":8192,"free_vram_mib":5000}]}),
            ..Default::default()
        };
        let env = Environment::capture(&res, Some(&scan)).unwrap();
        let check = Check {
            date:"2026-01-02".into(),environment:env.clone(),error:None,
            report:Some(serde_json::from_value(json!({
                "prompts":[{"name":"Code","tokens":50}],
                "quality":[{"name":"Retrieval","status":"passed"}],
                "service":[{"concurrency":2,"elapsed_s":10.5,"attempted":8,"failed":0,"unstarted":0,
                "followups":4,"within_targets":8,"ttft_target_s":2,"latency_target_s":10,
                "goodput_rps":3.2,"aggregate_tps":120,"worst_tps":43}]
            })).unwrap())
        };
        res.save_check(check.clone(), true).unwrap();
        let mut basic = check.clone();
        basic.report.as_mut().unwrap().quality.clear();
        basic.report.as_mut().unwrap().service.clear();
        res.save_check(basic, false).unwrap();
        let mut res = load_result(dir, None);
        let basic = res.checks.basic.as_ref().unwrap();
        assert!(basic.passed(false));
        assert!(!basic.passed(true));
        assert_eq!(basic.report.as_ref().unwrap().prompts[0].tokens, 50);
        let extended = res.checks.extended.as_ref().unwrap();
        assert!(extended.passed(true));
        scan.hardware["gpus"][0]["free_vram_mib"] = json!(200);
        scan.hardware["gpus"][0]["pcie"] = json!("Gen 1");
        assert!(
            extended
                .environment
                .changes(Some(&Environment::capture(&res, Some(&scan)).unwrap()))
                .is_empty()
        );
        scan.hardware["gpus"][0]["board"] = json!("PCI 02");
        scan.hardware["driver"]["name"] = json!("555");
        scan.engine_version = "v2".into();
        let mut now = Environment::capture(&res, Some(&scan)).unwrap();
        now.optimizer = "future".into();
        let optimizer_change = format!("Forge optimizer ({} → future)", env!("CARGO_PKG_VERSION"));
        assert_eq!(
            env.changes(Some(&now)),
            [
                "Basalt engine (v1 → v2)",
                optimizer_change.as_str(),
                "driver (550 → 555)",
                "GPU configuration"
            ]
        );
        assert!(
            !env.changes(Some(&Environment::capture(&res, None).unwrap()))
                .is_empty()
        );
        fs::write(&model, "new weights").unwrap();
        write_json_atomic(
            &config,
            &json!({"models":[{"model":"model.basalt","gpu":"1"}]}),
        )
        .unwrap();
        assert!(Environment::capture(&res, Some(&scan)).is_err());
        let mut reopened = load_result(dir, None);
        reopened.refresh_checks(Some(&scan));
        let changes = env.changes(reopened.checks.current.as_ref());
        assert!(
            changes.iter().any(|s| s == "profile contents")
                && changes.iter().any(|s| s == "model pack")
        );
        res.save_check(
            Check {
                error: Some("server failed".into()),
                report: None,
                ..check
            },
            true,
        )
        .unwrap();
        let failed = load_result(dir, None).checks.extended.unwrap();
        assert!(!failed.passed(true));
        assert_eq!(failed.error.as_deref(), Some("server failed"));
        fs::write(dir.join("verification-basic.json"), "bad").unwrap();
        let damaged = load_result(dir, None).checks;
        assert!(damaged.unreadable && damaged.extended.is_some() && damaged.basic.is_none());
    }

    #[test]
    fn verification_follows_the_currently_selected_install() {
        use crate::checks::Environment;
        let temp = Temp::new("verify-switch");
        let dir = temp.path();
        let model = dir.join("model.basalt");
        let engine = crate::install::bin_path(dir, "basalt");
        fs::create_dir_all(engine.parent().unwrap()).unwrap();
        fs::write(&engine, "engine").unwrap();
        fs::write(&model, "weights").unwrap();
        write_json_atomic(&dir.join("forge-request.json"), &request(dir, dir, &model)).unwrap();
        write_json_atomic(
            &dir.join("basalt_config.json"),
            &json!({"models":[{"model":"model.basalt","gpu":"0"}]}),
        )
        .unwrap();
        let res = load_result(dir, None);
        let old = crate::install::InstallReport {
            root: dir.into(),
            valid: true,
            engine_version: "v0.10.0".into(),
            hardware: json!({"driver":{"name":"550"},"gpus":[{"name":"GPU","board":"PCI 01","vram_mib":8192}]}),
            ..Default::default()
        };
        let checked = Environment::capture(&res, Some(&old)).unwrap();
        let next_root = dir.join("next-install");
        let engine = crate::install::bin_path(&next_root, "basalt");
        fs::create_dir_all(engine.parent().unwrap()).unwrap();
        fs::write(&engine, "new engine").unwrap();
        let next = crate::install::InstallReport {
            root: next_root,
            valid: true,
            engine_version: "v0.11.0".into(),
            hardware: old.hardware.clone(),
            ..Default::default()
        };
        let current = Environment::capture(&res, Some(&next)).unwrap();
        assert_eq!(current.engine_version, "v0.11.0");
        assert_eq!(
            checked.changes(Some(&current)),
            ["Basalt engine (v0.10.0 → v0.11.0)"]
        );
        assert_eq!(
            checked.checked_with(Some(&current)).as_deref(),
            Some("Checked with v0.10.0. You now use v0.11.0.")
        );
    }

    #[test]
    fn extended_pass_tracks_the_checked_profile() {
        let temp = Temp::new("extended");
        let dir = temp.path();
        let path = dir.join("basalt_config.json");
        write_json_atomic(&path, &json!({"models":[{}]})).unwrap();
        write_json_atomic(
            &dir.join("extended-check.json"),
            &json!({"profile":profile_version(&path),"passed":"2026-01-01"}),
        )
        .unwrap();
        assert!(load_result(dir, None).extended_pass.is_some());
        write_json_atomic(&path, &json!({"models":[{"gpu":"1"}]})).unwrap();
        assert!(load_result(dir, None).extended_pass.is_none());
    }

    #[test]
    fn recovered_summary_cannot_redirect_actions_or_override_a_later_rejection() {
        let temp = Temp::new("recovery-order");
        let dir = temp.path();
        let config = dir.join("basalt_config.json");
        let report = dir.join("report.html");
        write_json_atomic(&config, &json!({"models":[{}]})).unwrap();
        fs::write(&report, "report").unwrap();
        let summary = dir.join("summary.json");
        write_json_atomic(
            &summary,
            &json!({"valid":true,"trials":[],"use_cases":{},
            "config_path":"other.json","html_path":"other.html"}),
        )
        .unwrap();
        let loaded = load_result(dir, None);
        assert_eq!(loaded.config_path.as_deref(), Some(config.as_path()));
        assert_eq!(loaded.report_path.as_deref(), Some(report.as_path()));
        save_result_json(dir, &json!({"valid":false})).unwrap();
        let rejected = load_result(dir, None);
        assert_eq!(rejected.status, "failed");
        assert!(rejected.config_path.is_none());
    }

    #[test]
    fn failed_snapshot_replacement_uses_published_files_on_reopen() {
        let temp = Temp::new("snapshot");
        let dir = temp.path();
        save_result_json(dir, &json!({"valid":false})).unwrap();
        write_json_atomic(
            &dir.join("basalt_config.json"),
            &json!({"models":[{"model":"test"}]}),
        )
        .unwrap();
        fs::write(dir.join("report.html"), "report").unwrap();
        for mode in ["instant", "run"] {
            if mode == "run" {
                write_json_atomic(
                    &dir.join("summary.json"),
                    &json!({"valid":true,"trials":[]}),
                )
                .unwrap();
            }
            let record = RunRecord {
                mode: mode.into(),
                status: "done".into(),
                snapshot: SnapshotState::WriteFailed {
                    at: SystemTime::now(),
                    rejected: false,
                },
                ..Default::default()
            };
            let loaded = load_result(dir, Some(record));
            assert_eq!(loaded.status, "done");
            assert_eq!(loaded.config["models"][0]["model"], "test");
            assert!(loaded.config_path.unwrap().is_file());
            if mode == "run" {
                assert_eq!(loaded.outcome["valid"], true);
                assert!(loaded.report_path.unwrap().is_file());
            }
        }
    }

    #[test]
    fn rejected_profile_never_loads_an_older_config() {
        let temp = Temp::new("rejected");
        let config = temp.path().join("basalt_config.json");
        write_json_atomic(&config, &json!({"version":2})).unwrap();
        for result in [
            json!({"valid":false}),
            json!({"valid":false,"config_path":config}),
        ] {
            save_result_json(temp.path(), &result).unwrap();
            let loaded = load_result(temp.path(), None);
            assert!(loaded.config_path.is_none());
            assert!(loaded.config.is_null());
            assert_eq!(loaded.status, "failed");
            assert!(loaded.error.is_some());
        }
        assert!(config.exists());
    }

    #[test]
    fn process_log_is_opt_in_and_omits_request_paths() {
        let temp = Temp::new("process-log");
        let mut req = request(temp.path(), temp.path(), Path::new("private.basalt"));
        let path = temp.path().join("forge.log");
        log_process(&req, "launch", None);
        assert!(!path.exists());
        req.options.advanced_logging = true;
        log_process(&req, "launch", None);
        log_process(&req, "cancelled", None);
        let data = fs::read_to_string(path).unwrap();
        assert!(!data.contains("private.basalt"));
        let events: Vec<Value> = data
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(events[0]["event"], "launch");
        assert_eq!(events[1]["event"], "cancelled");
    }

    #[test]
    fn load_result_reads_artifacts_and_record_status() {
        let temp = Temp::new("done");
        let run = temp.path().join("run");
        fs::create_dir_all(&run).unwrap();
        let model = temp.path().join("model.basalt");
        fs::write(&model, b"pack").unwrap();
        let req = request(&run, temp.path(), &model);
        write_json_atomic(&run.join("forge-request.json"), &req).unwrap();
        let config_path = run.join("basalt_config.json");
        let report_path = run.join("report.html");
        fs::write(&config_path, br#"{"version":2}"#).unwrap();
        fs::write(&report_path, b"<html></html>").unwrap();
        write_json_atomic(
            &run.join("forge-result.json"),
            &json!({"config_path": config_path, "html_path": report_path}),
        )
        .unwrap();
        write_json_atomic(&run.join("summary.json"), &json!({"trials": []})).unwrap();
        write_json_atomic(
            &run.join("probe.json"),
            &json!({"pack": {"quant": "NVFP4"}}),
        )
        .unwrap();
        write_json_atomic(
            &run.join("baseline.json"),
            &json!({"total_rows_for_model": 3}),
        )
        .unwrap();
        fs::write(run.join("forge-output.log"), b"line one\nline two\n").unwrap();
        let record = RunRecord {
            id: "run-1".into(),
            dir: run.to_string_lossy().into_owned(),
            status: "done".into(),
            detail: "Profile and report saved.".into(),
            ..Default::default()
        };

        let loaded = load_result(&run, Some(record.clone()));
        assert_eq!(loaded.status, "done");
        assert!(loaded.error.is_none());
        assert_eq!(loaded.request.unwrap().id, "run-1");
        assert_eq!(loaded.summary["trials"], json!([]));
        assert_eq!(loaded.probe["pack"]["quant"], "NVFP4");
        assert_eq!(loaded.baseline["total_rows_for_model"], 3);
        assert_eq!(loaded.config["version"], 2);
        assert_eq!(loaded.config_path.as_deref(), Some(config_path.as_path()));
        assert_eq!(loaded.report_path.as_deref(), Some(report_path.as_path()));
        assert_eq!(loaded.log_tail, "line one\nline two");
        assert!(loaded.log_path.as_ref().unwrap().is_file());

        let failed = load_result(
            &run,
            Some(RunRecord {
                status: "failed".into(),
                detail: "boom".into(),
                ..record
            }),
        );
        assert_eq!(failed.status, "failed");
        assert_eq!(failed.error.as_deref(), Some("boom"));
        assert_eq!(failed.config["version"], 2);
    }

    #[test]
    fn load_result_handles_missing_files_fallbacks_and_cancelled_runs() {
        let temp = Temp::new("cancelled");
        let run = temp.path().join("run");
        fs::create_dir_all(&run).unwrap();
        let model = temp.path().join("model.basalt");
        fs::write(&model, b"pack").unwrap();
        let req = request(&run, temp.path(), &model);
        write_json_atomic(&run.join("forge-request.json"), &req).unwrap();
        let record = RunRecord {
            id: "run-1".into(),
            dir: run.to_string_lossy().into_owned(),
            status: "cancelled".into(),
            detail: "Run stopped.".into(),
            ..Default::default()
        };
        let loaded = load_result(&run, Some(record.clone()));
        assert_eq!(loaded.status, "cancelled");
        assert_eq!(loaded.error.as_deref(), Some("Run stopped."));
        assert!(loaded.config_path.is_none());
        assert!(loaded.report_path.is_none());
        assert!(loaded.config.is_null());
        assert!(loaded.request.is_some());
        assert_eq!(loaded.log_tail, "");

        let no_record = load_result(&run, None);
        assert_eq!(no_record.status, "interrupted");
        assert!(no_record.error.is_none());

        fs::write(run.join("basalt_config.json"), b"{}").unwrap();
        fs::write(run.join("report.html"), b"<html></html>").unwrap();
        let fallback = load_result(&run, Some(record));
        assert_eq!(
            fallback.config_path.as_deref(),
            Some(run.join("basalt_config.json").as_path())
        );
        assert_eq!(
            fallback.report_path.as_deref(),
            Some(run.join("report.html").as_path())
        );

        write_json_atomic(&run.join("forge-result.json"), &json!({"ok": true})).unwrap();
        let done = load_result(&run, None);
        assert_eq!(done.status, "done");
        assert_eq!(done.outcome["ok"], true);

        assert!(load_request(&temp.path().join("missing")).is_none());
    }

    #[test]
    fn old_windows_extended_paths_are_stripped_from_request_result_and_verify_args() {
        let temp = Temp::new("extended-paths");
        let run = temp.path().join("run");
        fs::create_dir_all(&run).unwrap();
        let model = temp.path().join("model.basalt");
        fs::write(&model, b"pack").unwrap();
        let mut req = request(&run, temp.path(), &model);
        req.root = r"\\?\C:\Basalt".into();
        req.model = r"\\?\C:\Basalt\models\MoE.basalt".into();
        req.run_dir = r"\\?\C:\Basalt Forge\runs\run-1".into();
        req.config_path = r"\\?\C:\Basalt Forge\runs\run-1\basalt_config.json".into();
        req.report_path = r"\\?\C:\Basalt Forge\runs\run-1\report.html".into();
        req.python_override = r"\\?\C:\Basalt\.venv\Scripts\python.exe".into();
        req.args = vec![
            "--run".into(),
            "--basalt-root".into(),
            r"\\?\C:\Basalt".into(),
            "--out".into(),
            r"\\?\C:\Basalt Forge\runs\run-1".into(),
        ];
        write_json_atomic(&run.join("forge-request.json"), &req).unwrap();
        write_json_atomic(
            &run.join("forge-result.json"),
            &json!({
                "ok": true,
                "config_path": r"\\?\C:\Basalt Forge\runs\run-1\basalt_config.json",
                "html_path": r"\\?\C:\Basalt Forge\runs\run-1\report.html",
            }),
        )
        .unwrap();

        let loaded = load_result(&run, None);
        let request = loaded.request.as_ref().unwrap();
        assert_eq!(request.root, r"C:\Basalt");
        assert_eq!(request.model, r"C:\Basalt\models\MoE.basalt");
        assert_eq!(request.run_dir, r"C:\Basalt Forge\runs\run-1");
        assert_eq!(
            request.config_path,
            r"C:\Basalt Forge\runs\run-1\basalt_config.json"
        );
        assert_eq!(
            request.report_path,
            r"C:\Basalt Forge\runs\run-1\report.html"
        );
        assert_eq!(
            request.python_override,
            r"C:\Basalt\.venv\Scripts\python.exe"
        );
        assert!(request.args.iter().all(|arg| !arg.contains(r"\\?\")));
        assert_eq!(request.args[2], r"C:\Basalt");
        assert_eq!(request.args[4], r"C:\Basalt Forge\runs\run-1");
        assert_eq!(
            loaded.config_path.as_deref(),
            Some(Path::new(r"C:\Basalt Forge\runs\run-1\basalt_config.json"))
        );
        assert_eq!(
            loaded.report_path.as_deref(),
            Some(Path::new(r"C:\Basalt Forge\runs\run-1\report.html"))
        );

        let verify = crate::verify::verify_args(
            Path::new(r"C:\Basalt\tools\forge_verify.py"),
            &request.root_path(),
            loaded.config_path.as_ref().unwrap(),
        );
        assert!(verify.iter().all(|arg| !arg.contains(r"\\?\")));
        assert!(verify.contains(&r"C:\Basalt".to_string()));
        assert!(verify.contains(&r"C:\Basalt Forge\runs\run-1\basalt_config.json".to_string()));
    }

    #[test]
    fn run_result_artifact_is_replaced_atomically_without_temp_files() {
        let temp = Temp::new("result-atomic");
        let run = temp.path().join("run");
        fs::create_dir_all(&run).unwrap();
        let first = json!({"ok": false, "error": "first attempt"});
        let second = json!({"ok": true, "config_path": run.join("basalt_config.json")});
        save_result_json(&run, &first).unwrap();
        save_result_json(&run, &second).unwrap();
        let saved: Value =
            serde_json::from_slice(&fs::read(run.join("forge-result.json")).unwrap()).unwrap();
        assert_eq!(saved, second);
        let entries = fs::read_dir(&run)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect::<Vec<_>>();
        assert_eq!(entries, vec!["forge-result.json"]);
        let loaded = load_result(&run, None);
        assert_eq!(loaded.outcome["ok"], true);
        assert_eq!(loaded.status, "done");
    }
}
