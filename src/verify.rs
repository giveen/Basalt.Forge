use serde::Deserialize;
use std::path::Path;
use std::process::{Command, Stdio};

#[derive(Clone, Debug, Deserialize)]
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

#[derive(Clone, Debug, Deserialize)]
pub struct VerifyReport {
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub prompts: Vec<PromptResult>,
}

#[derive(Deserialize)]
struct Envelope {
    #[serde(default)]
    ok: bool,
    #[serde(default)]
    error: String,
    #[serde(default)]
    model: String,
    #[serde(default)]
    prompts: Vec<PromptResult>,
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
            if envelope.prompts.is_empty() {
                return Err("The profile check returned no prompt results.".into());
            }
            Ok(VerifyReport {
                model: envelope.model,
                prompts: envelope.prompts,
            })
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

pub fn run(
    python: &Path,
    script: &Path,
    root: &Path,
    config: &Path,
) -> Result<VerifyReport, String> {
    let args = verify_args(script, root, config);
    let output = Command::new(python)
        .args(&args)
        .current_dir(root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| format!("Could not start the profile check: {e}"))?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    parse_output(&stdout, &stderr, output.status.code())
}

#[cfg(test)]
mod tests {
    use super::*;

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
