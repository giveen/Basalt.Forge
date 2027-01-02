use std::fs;
use std::path::{Path, PathBuf};

const FILES: &[(&str, &str)] = &[
    (
        "refresh_community.py",
        include_str!("../optimizer/refresh_community.py"),
    ),
    (
        "tools/optimize/community.jsonl",
        include_str!("../optimizer/tools/optimize/community.jsonl"),
    ),
    (
        "run_optimizer.py",
        include_str!("../optimizer/run_optimizer.py"),
    ),
    (
        "verify_profile.py",
        include_str!("../optimizer/verify_profile.py"),
    ),
    (
        "tools/model_file.py",
        include_str!("../optimizer/tools/model_file.py"),
    ),
    (
        "tools/optimize/__init__.py",
        include_str!("../optimizer/tools/optimize/__init__.py"),
    ),
    (
        "tools/optimize/__main__.py",
        include_str!("../optimizer/tools/optimize/__main__.py"),
    ),
    (
        "tools/optimize/baselines.py",
        include_str!("../optimizer/tools/optimize/baselines.py"),
    ),
    (
        "tools/optimize/publication.py",
        include_str!("../optimizer/tools/optimize/publication.py"),
    ),
    (
        "tools/optimize/measurement.py",
        include_str!("../optimizer/tools/optimize/measurement.py"),
    ),
    (
        "tools/optimize/schedule.py",
        include_str!("../optimizer/tools/optimize/schedule.py"),
    ),
    (
        "tools/optimize/selection.py",
        include_str!("../optimizer/tools/optimize/selection.py"),
    ),
    (
        "tools/optimize/cli.py",
        include_str!("../optimizer/tools/optimize/cli.py"),
    ),
    (
        "tools/optimize/checks.py",
        include_str!("../optimizer/tools/optimize/checks.py"),
    ),
    (
        "tools/optimize/doe.py",
        include_str!("../optimizer/tools/optimize/doe.py"),
    ),
    (
        "tools/optimize/diagnostics.py",
        include_str!("../optimizer/tools/optimize/diagnostics.py"),
    ),
    (
        "tools/optimize/engine_metrics.py",
        include_str!("../optimizer/tools/optimize/engine_metrics.py"),
    ),
    (
        "tools/optimize/drivers.py",
        include_str!("../optimizer/tools/optimize/drivers.py"),
    ),
    (
        "tools/optimize/factors.py",
        include_str!("../optimizer/tools/optimize/factors.py"),
    ),
    (
        "tools/optimize/probe.py",
        include_str!("../optimizer/tools/optimize/probe.py"),
    ),
    (
        "tools/optimize/report.py",
        include_str!("../optimizer/tools/optimize/report.py"),
    ),
    (
        "tools/optimize/state.py",
        include_str!("../optimizer/tools/optimize/state.py"),
    ),
];

fn cache_info(path: &Path) -> Option<String> {
    use std::io::BufRead;
    let mut lines = std::io::BufReader::new(fs::File::open(path).ok()?).lines();
    let header = lines.next()?.ok()?;
    let expected = header.split(' ').next()?.parse::<usize>().ok()?;
    let mut count = 0;
    for line in lines {
        let row: serde_json::Value = serde_json::from_str(&line.ok()?).ok()?;
        if !row["model"].is_string() || !row["gpus"].as_array()?.iter().all(|gpu| gpu.is_object()) {
            return None;
        }
        count += 1;
    }
    (count > 0 && count == expected).then_some(header)
}

pub fn community_info() -> String {
    cache_info(&crate::settings::data_dir().join("optimizer/community.cache")).unwrap_or_else(
        || {
            include_str!("../optimizer/tools/optimize/community.info")
                .trim()
                .to_owned()
        },
    )
}

#[cfg(not(test))]
pub fn ensure_extracted() -> Result<PathBuf, String> {
    ensure_extracted_in(&crate::settings::data_dir().join("optimizer"))
}

#[cfg(test)]
pub fn ensure_extracted() -> Result<PathBuf, String> {
    thread_local! {
        static ROOT: tests::Temp = tests::Temp::new("install");
    }
    ROOT.with(|root| ensure_extracted_in(root.path()))
}

pub fn ensure_extracted_in(base: &Path) -> Result<PathBuf, String> {
    for (relative, content) in FILES {
        let path = base.join(relative);
        if fs::read(&path).ok().as_deref() == Some(content.as_bytes()) {
            continue;
        }
        crate::settings::write_atomic(&path, content.as_bytes())
            .map_err(|e| format!("Could not unpack the built-in optimizer: {e}"))?;
    }
    Ok(crate::paths::canonicalize(base).unwrap_or_else(|_| base.to_path_buf()))
}

pub fn script_path(extracted: &Path) -> PathBuf {
    extracted.join("run_optimizer.py")
}

pub fn verify_script_path(extracted: &Path) -> PathBuf {
    extracted.join("verify_profile.py")
}

pub fn python_args(script: &Path, optimizer_args: &[String]) -> Vec<String> {
    let mut args = vec!["-u".to_string(), script.to_string_lossy().into_owned()];
    args.extend(optimizer_args.iter().cloned());
    args
}

pub fn selftest_args(script: &Path) -> Vec<String> {
    python_args(script, &["--selftest".to_string()])
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn cache_header_requires_complete_records() {
        let temp = Temp::new("cache");
        let file = temp.path().join("community.cache");
        for content in [
            "1 records\n",
            "1 records\n{}\n",
            "0 records\n",
            "1 records\ninvalid\n",
        ] {
            fs::write(&file, content).unwrap();
            assert!(cache_info(&file).is_none());
        }
        fs::write(&file, "1 records\n{\"model\":\"test\",\"gpus\":[{}]}\n").unwrap();
        assert_eq!(cache_info(&file).as_deref(), Some("1 records"));
    }

    pub(super) struct Temp(PathBuf);

    impl Temp {
        pub(super) fn new(name: &str) -> Self {
            let stamp = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let base = std::env::temp_dir().join(format!(
                "basalt-forge-builtin-{name}-{}-{stamp}",
                std::process::id()
            ));
            fs::create_dir_all(&base).unwrap();
            Self(crate::paths::canonicalize(&base).unwrap_or(base))
        }
        pub(super) fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn embedded_optimizer_files_are_extracted_and_repaired() {
        let temp = Temp::new("extract");
        let base = temp.path().join("optimizer");
        let extracted = ensure_extracted_in(&base).unwrap();
        assert_eq!(extracted, crate::paths::canonicalize(&base).unwrap());
        for (relative, content) in FILES {
            let path = extracted.join(relative);
            assert!(path.is_file(), "missing {}", path.display());
            assert_eq!(fs::read_to_string(&path).unwrap(), *content);
        }
        assert!(script_path(&extracted).is_file());
        assert!(verify_script_path(&extracted).is_file());

        fs::write(extracted.join("tools/optimize/cli.py"), b"broken").unwrap();
        ensure_extracted_in(&base).unwrap();
        assert!(
            fs::read_to_string(extracted.join("tools/optimize/cli.py"))
                .unwrap()
                .contains("--basalt-root")
        );
    }

    #[test]
    fn python_args_start_with_unbuffered_script_and_keep_optimizer_args() {
        let script = Path::new("/tmp/optimizer/run_optimizer.py");
        let optimizer_args = vec![
            "--basalt-root".to_string(),
            "/tmp/basalt".to_string(),
            "--model".to_string(),
            "/tmp/model.basalt".to_string(),
        ];
        let args = python_args(script, &optimizer_args);
        assert_eq!(
            args,
            vec![
                "-u".to_string(),
                "/tmp/optimizer/run_optimizer.py".to_string(),
                "--basalt-root".to_string(),
                "/tmp/basalt".to_string(),
                "--model".to_string(),
                "/tmp/model.basalt".to_string(),
            ]
        );
        assert_eq!(
            selftest_args(script),
            vec![
                "-u".to_string(),
                "/tmp/optimizer/run_optimizer.py".to_string(),
                "--selftest".to_string(),
            ]
        );
    }
}
