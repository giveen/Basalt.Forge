use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub struct Check {
    pub id: String,
    pub python: PathBuf,
    pub root: PathBuf,
    pub args: Vec<String>,
    pub environment: crate::checks::Environment,
    pub totals_cleanup: Vec<PathBuf>,
}

pub fn prepare(
    res: &crate::artifacts::ResultData,
    settings: &crate::settings::Settings,
    report: Option<&crate::install::InstallReport>,
    extended: bool,
) -> Result<Check, String> {
    use crate::{builtin_optimizer, install};
    let config = res
        .config_path
        .as_ref()
        .ok_or("This result has no saved profile to check.")?;
    if !config.is_file() {
        return Err(format!(
            "The saved profile no longer exists: {}",
            config.display()
        ));
    }
    let request = res
        .request
        .as_ref()
        .ok_or("The saved run request is missing.")?;
    let current = install::active_report(report, &settings.root, &settings.python);
    let (root, python, over) = if let Some(live) = current {
        (
            live.root.clone(),
            PathBuf::from(&live.python),
            &settings.python,
        )
    } else {
        let root = request.root_path();
        let python = install::resolve_python(&root, &request.python_override);
        (root, python, &request.python_override)
    };
    install::check_resume_paths(&root, &request.model_path(), over)?;
    let extracted = builtin_optimizer::ensure_extracted()
        .map_err(|e| format!("Cannot unpack profile check. {e}"))?;
    let environment =
        crate::checks::Environment::capture(res, current).map_err(|e| e.to_string())?;
    let totals_cleanup = totals_files(config, &root)
        .into_iter()
        .filter(|p| !p.exists())
        .collect();
    let mut args = verify_args(
        &builtin_optimizer::verify_script_path(&extracted),
        &root,
        config,
    );
    if extended {
        args.extend(["--sustained".into(), "--quality".into()]);
    }
    if request.options.advanced_logging {
        args.extend(["--log-dir".into(), request.run_dir.clone()]);
    }
    Ok(Check {
        id: request.id.clone(),
        python,
        root,
        args,
        environment,
        totals_cleanup,
    })
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct PromptResult {
    pub name: String,
    #[serde(default)]
    pub tokens: u64,
    #[serde(default)]
    pub ttft_ms: f64,
    #[serde(default)]
    pub decode_tps: f64,
    #[serde(default)]
    pub wall_s: f64,
    #[serde(default)]
    pub reasoning_tokens: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ServiceResult {
    pub concurrency: u64,
    pub elapsed_s: f64,
    pub failure_pct: Option<f64>,
    pub attempted: u64,
    pub failed: u64,
    pub unstarted: u64,
    pub followups: u64,
    pub within_targets: u64,
    pub ttft_target_s: f64,
    pub latency_target_s: f64,
    pub goodput_rps: f64,
    pub aggregate_tps: f64,
    pub worst_tps: f64,
    pub median_ttft_ms: Option<f64>,
    pub median_latency_ms: Option<f64>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct QualityResult {
    pub name: String,
    pub status: String,
    pub baseline: Option<String>,
    pub comparison: Option<String>,
    pub reason: Option<String>,
    #[serde(default)]
    pub reply: Option<String>,
    #[serde(default)]
    pub extra_text: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct VerifyReport {
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub prompts: Vec<PromptResult>,
    #[serde(default)]
    pub service: Vec<ServiceResult>,
    #[serde(default)]
    pub quality: Vec<QualityResult>,
    #[serde(default)]
    pub lossy_settings: Vec<String>,
}

impl VerifyReport {
    pub fn passed_extended(&self) -> bool {
        !self.quality.is_empty()
            && !self.service.is_empty()
            && !self.needs_review()
            && self
                .service
                .iter()
                .all(|s| s.attempted > 0 && s.within_targets == s.attempted)
    }

    pub fn needs_review(&self) -> bool {
        self.quality
            .iter()
            .any(|q| q.status != "passed" || q.baseline.as_ref().is_some_and(|s| s != "passed"))
            || self
                .service
                .iter()
                .any(|s| s.failed > 0 || s.unstarted > 0 || s.within_targets < s.attempted)
    }
}

#[derive(Deserialize)]
struct Envelope {
    #[serde(default)]
    ok: bool,
    #[serde(default)]
    error: String,
    #[serde(flatten)]
    report: VerifyReport,
}

pub fn totals_files(config: &Path, root: &Path) -> Vec<std::path::PathBuf> {
    let mut paths = Vec::new();
    let mut push = |path: std::path::PathBuf| {
        if !paths.contains(&path) {
            paths.push(path);
        }
    };
    if let Some(parent) = config.parent() {
        push(parent.join("basalt_config.totals.json"));
        if let Some(stem) = config.file_stem().and_then(|stem| stem.to_str()) {
            push(parent.join(format!("{stem}.totals.json")));
        }
    }
    push(root.join("basalt_config.totals.json"));
    paths
}

pub fn verify_args(script: &Path, root: &Path, config: &Path) -> Vec<String> {
    vec![
        "-u".into(),
        script.to_string_lossy().into_owned(),
        "--basalt-root".into(),
        root.to_string_lossy().into_owned(),
        "--config".into(),
        config.to_string_lossy().into_owned(),
    ]
}

pub fn parse_output(stdout: &str, stderr: &str, code: Option<i32>) -> Result<VerifyReport, String> {
    match serde_json::from_str::<Envelope>(stdout.trim()) {
        Ok(envelope) if envelope.ok => {
            if envelope.report.prompts.is_empty() {
                return Err("The profile check returned no prompt results.".into());
            }
            Ok(envelope.report)
        }
        Ok(envelope) => Err(if envelope.error.trim().is_empty() {
            match code {
                Some(code) => format!("The profile check failed with exit code {code}."),
                None => "The profile check stopped before it finished.".into(),
            }
        } else {
            envelope.error
        }),
        Err(_) => {
            let last = stderr
                .lines()
                .map(str::trim)
                .rfind(|line| !line.is_empty())
                .unwrap_or("");
            Err(if !last.is_empty() {
                last.to_string()
            } else {
                match code {
                    Some(code) => format!("The profile check failed with exit code {code}."),
                    None => "The profile check stopped before it finished.".into(),
                }
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn totals_files_cover_profile_folder_and_working_folder() {
        let files = totals_files(
            Path::new("/tmp/run/basalt_config.json"),
            Path::new("/tmp/basalt root"),
        );
        assert_eq!(
            files,
            vec![
                std::path::PathBuf::from("/tmp/run/basalt_config.totals.json"),
                std::path::PathBuf::from("/tmp/basalt root/basalt_config.totals.json"),
            ]
        );
    }

    #[test]
    fn verify_args_keep_script_root_and_config_separate() {
        let args = verify_args(
            Path::new("/tmp/optimizer/verify_profile.py"),
            Path::new("/tmp/basalt root"),
            Path::new("/tmp/run folder/basalt_config.json"),
        );
        assert_eq!(
            args,
            vec![
                "-u",
                "/tmp/optimizer/verify_profile.py",
                "--basalt-root",
                "/tmp/basalt root",
                "--config",
                "/tmp/run folder/basalt_config.json",
            ]
        );
    }

    #[test]
    fn extended_check_flags_misses_without_losing_results() {
        let json = r#"{"ok":true,"prompts":[{"name":"Code"}],
            "quality":[{"name":"Retrieval","status":"passed","prompt_tokens":7898}],
            "service":[{"concurrency":2,"elapsed_s":10.5,"attempted":8,"failed":0,"unstarted":0,
            "followups":4,"within_targets":7,"ttft_target_s":2,"latency_target_s":10,
            "goodput_rps":3.2,"aggregate_tps":120,"worst_tps":43}]}"#;
        let mut report = parse_output(json, "", Some(0)).unwrap();
        assert!(report.needs_review());
        report.service[0].within_targets = 8;
        assert!(report.passed_extended());
        assert!(!report.needs_review());
        report.quality[0].status = "unavailable".into();
        assert!(!report.passed_extended());
        assert!(report.needs_review());
        report.quality[0].status = "passed".into();
        report.quality[0].baseline = Some("failed".into());
        assert!(report.needs_review());
    }

    #[test]
    fn extra_text_pass_keeps_the_reply_without_marking_review() {
        let json = r#"{"ok":true,"prompts":[{"name":"Code"}],
            "quality":[{"name":"Code reading","status":"passed","reason":"Right answer with extra text","reply":"30 because the sum is 30","extra_text":true}],
            "service":[{"concurrency":2,"elapsed_s":10.5,"attempted":8,"failed":0,"unstarted":0,
            "followups":4,"within_targets":8,"ttft_target_s":2,"latency_target_s":10,
            "goodput_rps":3.2,"aggregate_tps":120,"worst_tps":43}]}"#;
        let report = parse_output(json, "", Some(0)).unwrap();
        assert!(report.passed_extended());
        assert!(!report.needs_review());
        assert_eq!(
            report.quality[0].reply.as_deref(),
            Some("30 because the sum is 30")
        );
        assert!(report.quality[0].extra_text);
    }

    #[test]
    fn parse_output_reads_prompt_results() {
        let stdout = r#"{"ok":true,"model":"Demo","prompts":[{"name":"Code","tokens":128,"ttft_ms":42.5,"decode_tps":53.2,"wall_s":2.8,"reasoning_tokens":0}]}"#;
        let report = parse_output(stdout, "", Some(0)).unwrap();
        assert_eq!(report.model, "Demo");
        assert_eq!(report.prompts.len(), 1);
        assert_eq!(report.prompts[0].name, "Code");
        assert_eq!(report.prompts[0].ttft_ms, 42.5);
        assert_eq!(report.prompts[0].decode_tps, 53.2);
    }

    #[test]
    fn parse_output_surfaces_errors_and_missing_results() {
        let failed = parse_output(
            r#"{"ok":false,"error":"server failed to start (OOM): out of memory"}"#,
            "",
            Some(1),
        )
        .unwrap_err();
        assert_eq!(failed, "server failed to start (OOM): out of memory");

        let empty = parse_output(r#"{"ok":true,"prompts":[]}"#, "", Some(0)).unwrap_err();
        assert_eq!(empty, "The profile check returned no prompt results.");

        let crashed = parse_output("", "Traceback\nValueError: bad config\n", Some(1)).unwrap_err();
        assert_eq!(crashed, "ValueError: bad config");

        let silent = parse_output("", "", Some(2)).unwrap_err();
        assert_eq!(silent, "The profile check failed with exit code 2.");
    }
}
