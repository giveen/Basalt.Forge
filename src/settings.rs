use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

pub fn data_dir() -> PathBuf {
    dirs::data_dir()
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")))
        .join("Basalt Forge")
}

pub fn default_runs_dir() -> PathBuf {
    data_dir().join("runs")
}

pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("Could not create {}", parent.display()))?;
    }
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQUENCE: AtomicU64 = AtomicU64::new(0);
    let tmp = path.with_extension(format!(
        "{}-{}.tmp",
        std::process::id(),
        SEQUENCE.fetch_add(1, Ordering::Relaxed)
    ));
    fs::write(&tmp, bytes).with_context(|| format!("Could not write {}", tmp.display()))?;
    if let Err(error) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(error).with_context(|| format!("Could not replace {}", path.display()));
    }
    Ok(())
}

pub fn write_json_atomic<T: Serialize + ?Sized>(path: &Path, value: &T) -> Result<()> {
    let bytes = serde_json::to_vec_pretty(value)?;
    write_atomic(path, &bytes)
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct WindowPlacement {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum Depth {
    Instant,
    #[default]
    Quick,
    Full,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Reserves {
    pub ram: String,
    pub vram: String,
}

impl Reserves {
    pub fn validate(&self) -> Result<(), String> {
        for (name, value) in [("RAM", &self.ram), ("VRAM", &self.vram)] {
            if !value.trim().is_empty() && value.trim().parse::<u32>().is_err() {
                return Err(format!(
                    "Enter a whole number of MiB for {name} reserve or leave it blank."
                ));
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Preferences {
    pub show_customize: bool,
    pub show_expert: bool,
    pub depth: Depth,
    pub logging: bool,
    pub reuse: bool,
    pub reserves: Reserves,
}

impl Preferences {
    pub fn form(&self) -> crate::optimizer::FormOptions {
        use crate::optimizer::{FormOptions, Mode};
        FormOptions {
            mode: if self.depth == Depth::Instant {
                Mode::Instant
            } else {
                Mode::Run
            },
            full: self.depth == Depth::Full,
            advanced_logging: self.logging,
            reuse_measurements: self.reuse,
            ..Default::default()
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Settings {
    pub defaults: Preferences,
    pub root: String,
    pub python: String,
    pub models_dir: String,
    pub runs_dir: String,
    pub model_path: String,
    pub last_model_dir: String,
    pub window: WindowPlacement,
}

impl Settings {
    pub fn save_window(&mut self, placement: WindowPlacement, path: &Path) -> Result<()> {
        self.window = placement;
        self.save_to(path)
    }

    pub fn load() -> Self {
        Self::load_from(&data_dir().join("settings.json"))
    }

    pub fn load_from(path: &Path) -> Self {
        let mut settings = fs::read(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Settings>(&bytes).ok())
            .unwrap_or_default();
        if settings.runs_dir.trim().is_empty() {
            let fallback = path
                .parent()
                .map(|parent| parent.join("runs"))
                .unwrap_or_else(default_runs_dir);
            settings.runs_dir = fallback.to_string_lossy().into_owned();
        }
        // Older Windows versions saved extended paths. Turn them back into
        // plain paths so the folder checks and Basalt lookup work again.
        settings.root = crate::paths::strip_verbatim_text(&settings.root);
        settings.python = crate::paths::strip_verbatim_text(&settings.python);
        settings.models_dir = crate::paths::strip_verbatim_text(&settings.models_dir);
        settings.runs_dir = crate::paths::strip_verbatim_text(&settings.runs_dir);
        settings.model_path = crate::paths::strip_verbatim_text(&settings.model_path);
        settings.last_model_dir = crate::paths::strip_verbatim_text(&settings.last_model_dir);
        settings
    }

    pub fn save(&self) -> Result<()> {
        self.save_to(&data_dir().join("settings.json"))
    }

    pub fn save_to(&self, path: &Path) -> Result<()> {
        write_json_atomic(path, self)
    }

    pub fn form_matches(&self, other: &Settings) -> bool {
        self.defaults == other.defaults
            && crate::paths::same_path(Path::new(&self.root), Path::new(&other.root))
            && crate::paths::same_path(Path::new(&self.python), Path::new(&other.python))
            && crate::paths::same_path(Path::new(&self.models_dir), Path::new(&other.models_dir))
            && crate::paths::same_path(Path::new(&self.runs_dir), Path::new(&other.runs_dir))
    }
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub enum SnapshotState {
    #[default]
    Current,
    WriteFailed {
        at: std::time::SystemTime,
        rejected: bool,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct RunRecord {
    pub id: String,
    pub dir: String,
    pub created: String,
    pub updated: String,
    /// Wall time for the latest optimizer invocation, excluding time paused.
    pub elapsed_secs: Option<u64>,
    pub previous_secs: u64,
    /// Byte boundary before the most recent resume, excluding new attempts.
    pub previous_ledger_bytes: u64,
    /// A failed replacement can leave an older forge-result.json in the run directory.
    pub snapshot: SnapshotState,
    pub model: String,
    pub model_name: String,
    pub mode: String,
    pub goal: String,
    pub status: String,
    pub detail: String,
    pub config_path: String,
    pub report_path: String,
}

fn recover_records(bytes: &[u8]) -> Vec<RunRecord> {
    if let Ok(values) = serde_json::from_slice::<Vec<serde_json::Value>>(bytes) {
        return values
            .into_iter()
            .filter_map(|v| serde_json::from_value::<RunRecord>(v).ok())
            .filter(|r| !r.id.is_empty())
            .collect();
    }
    // A truncated array is not valid JSON. Recover each complete object.
    let mut records = Vec::new();
    let mut depth = 0usize;
    let mut start = None;
    let mut in_string = false;
    let mut escaped = false;
    for (index, &byte) in bytes.iter().enumerate() {
        if in_string {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                in_string = false;
            }
            continue;
        }
        match byte {
            b'"' => in_string = true,
            b'{' => {
                if depth == 0 {
                    start = Some(index);
                }
                depth += 1;
            }
            b'}' if depth > 0 => {
                depth -= 1;
                if depth == 0
                    && let Some(begin) = start.take()
                    && let Ok(record) = serde_json::from_slice::<RunRecord>(&bytes[begin..=index])
                    && !record.id.is_empty()
                {
                    records.push(record);
                }
            }
            _ => {}
        }
    }
    records
}

fn history_dir(index: &Path) -> PathBuf {
    index.with_extension("history")
}

fn record_file_name(id: &str) -> String {
    let safe: String = id
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.') {
                ch
            } else {
                '_'
            }
        })
        .take(80)
        .collect();
    let mut hash = 0xcbf29ce484222325u64;
    for byte in id.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{safe}-{hash:016x}.json")
}

fn write_record(dir: &Path, record: &RunRecord) -> Result<()> {
    write_json_atomic(&dir.join(record_file_name(&record.id)), record)
}

// One atomic file per run. Damaged files stay in place for inspection; files for
// records that are no longer in the list are removed.
fn write_records(dir: &Path, records: &[RunRecord], deleting: Option<&str>) -> Result<()> {
    fs::create_dir_all(dir).with_context(|| format!("Could not create {}", dir.display()))?;
    for record in records {
        if deleting != Some(record.id.as_str()) {
            write_record(dir, record)?;
        }
    }
    let wanted = records
        .iter()
        .map(|record| record_file_name(&record.id))
        .collect::<std::collections::HashSet<_>>();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
            continue;
        }
        if wanted.contains(&entry.file_name().to_string_lossy().into_owned()) {
            continue;
        }
        if let Ok(bytes) = fs::read(&path)
            && let Ok(record) = serde_json::from_slice::<RunRecord>(&bytes)
            && !record.id.is_empty()
        {
            fs::remove_file(&path)
                .with_context(|| format!("Could not remove {}", path.display()))?;
        }
    }
    Ok(())
}

fn read_records_dir(dir: &Path) -> (Vec<RunRecord>, Option<String>) {
    let mut records = Vec::new();
    let mut damaged = None;
    let Ok(entries) = fs::read_dir(dir) else {
        return (records, None);
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
            continue;
        }
        let parsed = fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<RunRecord>(&bytes).ok())
            .filter(|record| !record.id.is_empty());
        match parsed {
            Some(record) => records.push(record),
            None => {
                damaged.get_or_insert_with(|| {
                    format!(
                        "Some history entries could not be read from {}. Damaged files were kept.",
                        path.display()
                    )
                });
            }
        }
    }
    (records, damaged)
}

fn normalize_record_paths(record: &mut RunRecord) -> bool {
    let dir = crate::paths::strip_verbatim_text(&record.dir);
    let model = crate::paths::strip_verbatim_text(&record.model);
    let config_path = crate::paths::strip_verbatim_text(&record.config_path);
    let report_path = crate::paths::strip_verbatim_text(&record.report_path);
    let changed = dir != record.dir
        || model != record.model
        || config_path != record.config_path
        || report_path != record.report_path;
    record.dir = dir;
    record.model = model;
    record.config_path = config_path;
    record.report_path = report_path;
    changed
}

fn normalize_records(records: &mut [RunRecord]) -> Vec<String> {
    let mut changed = Vec::new();
    for record in records {
        let mut dirty = normalize_record_paths(record);
        if record.status == "running" {
            record.status = "interrupted".into();
            record.detail = "The app closed before this run finished.".into();
            record.updated = chrono::Local::now().to_rfc3339();
            dirty = true;
        }
        if dirty {
            changed.push(record.id.clone());
        }
    }
    changed
}

fn sort_records(records: &mut Vec<RunRecord>) {
    records.sort_by(|a, b| b.updated.cmp(&a.updated));
    records.dedup_by(|a, b| a.id == b.id);
}

fn read_history(path: &Path) -> (Vec<RunRecord>, Option<String>) {
    let dir = history_dir(path);
    if dir.is_dir() {
        let (mut records, mut notice) = read_records_dir(&dir);
        let changed = normalize_records(&mut records);
        sort_records(&mut records);
        for record in records.iter().filter(|record| changed.contains(&record.id)) {
            if let Err(e) = write_record(&dir, record)
                && notice.is_none()
            {
                notice = Some(format!("Could not save interrupted run status. {e}"));
            }
        }
        return (records, notice);
    }
    // Old versions kept all runs in one JSON array. Read it as a fallback and
    // copy valid entries into the per-run folder.
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return (vec![], None),
        Err(e) => return (vec![], Some(format!("Could not read run history. {e}"))),
    };
    let mut notice = None;
    let mut records: Vec<RunRecord> = serde_json::from_slice(&bytes).unwrap_or_else(|_| {
        notice = Some(format!(
            "Some history entries could not be read from {}. Damaged entries were recovered.",
            path.display()
        ));
        recover_records(&bytes)
    });
    normalize_records(&mut records);
    sort_records(&mut records);
    if let Err(e) = write_records(&dir, &records, None)
        && notice.is_none()
    {
        notice = Some(format!("Could not save run history. {e}"));
    }
    (records, notice)
}

pub fn load_recent() -> (Vec<RunRecord>, Option<String>) {
    let (mut records, notice) = read_history(&data_dir().join("recent-runs.json"));
    for record in &mut records {
        crate::artifacts::reconcile_record(record);
    }
    (records, notice)
}

pub fn save_recent_file(path: &Path, records: &[RunRecord]) -> Result<()> {
    write_records(&history_dir(path), records, None)
}

pub fn save_recent(records: &[RunRecord]) -> Result<()> {
    save_recent_file(&data_dir().join("recent-runs.json"), records)
}

pub fn checked_run_folder(record: &RunRecord) -> Result<&Path> {
    let dir = Path::new(&record.dir);
    anyhow::ensure!(
        dir.is_absolute()
            && dir.file_name().and_then(|n| n.to_str()) == Some(&record.id)
            && dir.symlink_metadata().is_ok_and(|m| m.is_dir())
            && crate::paths::canonicalize(dir).is_ok_and(|p| crate::paths::same_path(&p, dir)),
        "The original run folder is missing or its location has changed."
    );
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        anyhow::ensure!(
            entry.file_type()?.is_file()
                && matches!(
                    entry.file_name().to_str(),
                    Some(
                        "forge-request.json"
                            | "forge-output.log"
                            | "forge.log"
                            | "forge-result.json"
                            | "extended-check.json"
                            | "verification-basic.json"
                            | "verification-extended.json"
                            | "basalt_config.json"
                            | "baseline.json"
                            | "probe.json"
                            | ".forge-publishing.json"
                            | "benchmark.md"
                            | "report.html"
                            | "summary.json"
                            | "trials.jsonl"
                    )
                ),
            "This folder contains extra files. Forge will leave the folder untouched."
        );
    }
    let request = crate::artifacts::load_request(dir)
        .context("Forge could not verify the original run request.")?;
    anyhow::ensure!(
        request.id == record.id
            && crate::paths::same_path(Path::new(&request.run_dir), Path::new(&record.dir))
            && crate::paths::same_path(Path::new(&request.model), Path::new(&record.model))
            && request.created == record.created
            && crate::paths::same_path(
                Path::new(&request.config_path),
                &dir.join("basalt_config.json"),
            )
            && !Path::new(&request.model).starts_with(dir),
        "The saved request does not match this run."
    );
    Ok(dir)
}

pub fn remove_run(records: &mut Vec<RunRecord>, id: &str, with_files: bool) -> Result<()> {
    remove_run_from(
        &data_dir().join("recent-runs.json"),
        records,
        id,
        with_files,
        |dir| trash::delete(dir).context("Could not move the run folder to Trash"),
    )
}

fn remove_run_from(
    index: &Path,
    records: &mut Vec<RunRecord>,
    id: &str,
    with_files: bool,
    move_to_trash: impl FnOnce(&Path) -> Result<()>,
) -> Result<()> {
    let pos = records
        .iter()
        .position(|r| r.id == id)
        .context("Run no longer in history")?;
    let record = &records[pos];
    anyhow::ensure!(
        record.status != "running",
        "Stop this run before deleting it."
    );
    let folder = if with_files {
        Some(checked_run_folder(record)?)
    } else {
        None
    };
    let mut remaining = records.clone();
    remaining.remove(pos);
    // Finish unrelated writes and stale-copy cleanup before removing this entry.
    write_records(&history_dir(index), records, Some(id))?;
    let entry = history_dir(index).join(record_file_name(id));
    if let Err(error) = fs::remove_file(&entry)
        && error.kind() != std::io::ErrorKind::NotFound
    {
        return Err(error).with_context(|| format!("Could not remove {}", entry.display()));
    }
    if let Some(dir) = folder
        && let Err(error) = move_to_trash(dir)
    {
        save_recent_file(index, records)
            .context("Could not restore history after a Trash error")?;
        return Err(error);
    }
    *records = remaining;
    Ok(())
}

pub fn upsert_in(records: &mut Vec<RunRecord>, record: RunRecord) {
    if let Some(slot) = records.iter_mut().find(|item| item.id == record.id) {
        *slot = record;
    } else {
        records.insert(0, record);
    }
    records.sort_by(|a, b| b.updated.cmp(&a.updated));
}

pub fn upsert_recent(records: &mut Vec<RunRecord>, record: RunRecord) -> Result<()> {
    upsert_in(records, record.clone());
    let index = data_dir().join("recent-runs.json");
    if let Err(err) = save_recent_file(&index, records) {
        // A different entry may have failed before we reached the updated run.
        if let Err(retry) = write_record(&history_dir(&index), &record) {
            return Err(anyhow::anyhow!(
                "Could not save the run history index and could not save this run separately: {retry}"
            ));
        }
        return Err(err);
    }
    Ok(())
}

pub fn grouped_number(n: u64) -> String {
    let mut s = n.to_string();
    for i in (1..s.len()).rev().skip(2).step_by(3) {
        s.insert(i, ',');
    }
    s
}

pub fn format_size(bytes: u64) -> String {
    let gib = bytes as f64 / 1_073_741_824.0;
    if gib >= 1.0 {
        format!("{gib:.1} GiB")
    } else {
        let mib = bytes as f64 / 1_048_576.0;
        if mib >= 1.0 {
            format!("{mib:.0} MiB")
        } else if bytes >= 1024 {
            format!("{:.0} KiB", bytes as f64 / 1024.0)
        } else {
            format!("{bytes} B")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn load_recent_file(path: &Path) -> Vec<RunRecord> {
        read_history(path).0
    }
    use std::time::{SystemTime, UNIX_EPOCH};

    struct Temp(PathBuf);

    impl Temp {
        fn new(name: &str) -> Self {
            let stamp = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let base = std::env::temp_dir().join(format!(
                "basalt-forge-settings-{name}-{}-{stamp}",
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

    fn record(id: &str, status: &str, updated: &str) -> RunRecord {
        RunRecord {
            id: id.into(),
            status: status.into(),
            updated: updated.into(),
            detail: format!("{id} {status}"),
            ..Default::default()
        }
    }

    fn disposable_run(temp: &Temp) -> RunRecord {
        let model = temp.path().join("test.basalt");
        fs::write(&model, "model").unwrap();
        let req = crate::optimizer::prepare_request(
            temp.path(),
            &model,
            &Default::default(),
            "",
            &temp.path().join("runs"),
        )
        .unwrap();
        fs::write(&req.config_path, "{}").unwrap();
        RunRecord {
            dir: req.run_dir,
            created: req.created,
            model: req.model,
            config_path: req.config_path,
            ..record(&req.id, "done", "now")
        }
    }

    #[test]
    fn removing_history_preserves_the_folder_and_other_records() {
        let temp = Temp::new("keep-files");
        let index = temp.path().join("index.json");
        let run = disposable_run(&temp);
        let mut records = vec![run.clone(), record("other", "done", "now")];
        remove_run_from(&index, &mut records, &run.id, false, |_| panic!()).unwrap();
        assert!(Path::new(&run.config_path).is_file());
        assert_eq!(records.len(), 1);
        assert_eq!(load_recent_file(&index)[0].id, "other");
    }

    #[test]
    fn trash_requires_matching_request_and_only_forge_files() {
        let temp = Temp::new("folder-guard");
        let mut run = disposable_run(&temp);
        for name in [
            "extended-check.json",
            "benchmark.md",
            "verification-basic.json",
            "verification-extended.json",
        ] {
            fs::write(Path::new(&run.dir).join(name), "{}").unwrap();
        }
        assert_eq!(checked_run_folder(&run).unwrap(), Path::new(&run.dir));
        let mut mismatched = run.clone();
        mismatched.created = "other".into();
        assert!(checked_run_folder(&mismatched).is_err());
        fs::write(Path::new(&run.dir).join("my notes"), "do not touch").unwrap();
        assert!(checked_run_folder(&run).is_err());
        run.dir = temp.path().join("missing").to_string_lossy().into_owned();
        assert!(checked_run_folder(&run).is_err());
    }

    #[test]
    fn running_or_unwritable_history_never_moves_files() {
        let temp = Temp::new("blocked");
        let run = disposable_run(&temp);
        let mut records = vec![run.clone()];
        let index = temp.path().join("blocked.json");
        fs::write(history_dir(&index), b"x").unwrap();
        assert!(remove_run_from(&index, &mut records, &run.id, true, |_| panic!()).is_err());
        assert_eq!(records.len(), 1);
        records[0].status = "running".into();
        let open = temp.path().join("open.json");
        assert!(remove_run_from(&open, &mut records, &run.id, false, |_| panic!()).is_err());
        assert_eq!(records.len(), 1);
    }

    #[test]
    fn trash_failure_restores_history_and_success_targets_just_one_run() {
        let temp = Temp::new("trash");
        let index = temp.path().join("index.json");
        let run = disposable_run(&temp);
        let mut records = vec![run.clone()];
        assert!(
            remove_run_from(&index, &mut records, &run.id, true, |_| anyhow::bail!(
                "busy"
            ))
            .is_err()
        );
        assert_eq!(records.len(), 1);
        assert_eq!(load_recent_file(&index)[0].id, run.id);
        let trash = temp.path().join("trash");
        remove_run_from(&index, &mut records, &run.id, true, |dir| {
            fs::rename(dir, &trash)?;
            Ok(())
        })
        .unwrap();
        assert!(trash.join("basalt_config.json").is_file());
        assert!(Path::new(&run.model).is_file());
        assert!(records.is_empty());
        assert!(load_recent_file(&index).is_empty());
    }

    #[test]
    fn atomic_writes_replace_content_without_temp_files() {
        let temp = Temp::new("atomic");
        let path = temp.path().join("nested").join("settings.json");
        write_atomic(&path, b"first").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"first");
        write_atomic(&path, b"second").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"second");
        let entries = fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect::<Vec<_>>();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0], "settings.json");
    }

    #[test]
    fn json_settings_roundtrip() {
        let temp = Temp::new("json");
        let path = temp.path().join("settings.json");
        let settings = Settings {
            defaults: Preferences {
                show_expert: true,
                logging: true,
                ..Default::default()
            },
            root: "/tmp/install".into(),
            python: "".into(),
            models_dir: "/tmp/models-dir".into(),
            runs_dir: "/tmp/runs".into(),
            model_path: "/tmp/model.basalt".into(),
            last_model_dir: "/tmp/models".into(),
            window: WindowPlacement {
                x: 120.0,
                y: 90.0,
                width: 1280.0,
                height: 800.0,
            },
        };
        write_json_atomic(&path, &settings).unwrap();
        let loaded: Settings = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(loaded.root, settings.root);
        assert_eq!(loaded.defaults, settings.defaults);
        assert_eq!(loaded.python, settings.python);
        assert_eq!(loaded.models_dir, settings.models_dir);
        assert_eq!(loaded.runs_dir, settings.runs_dir);
        assert_eq!(loaded.model_path, settings.model_path);
        assert_eq!(loaded.last_model_dir, settings.last_model_dir);
        assert_eq!(loaded.window, settings.window);
    }

    #[test]
    fn optional_sections_are_independent_and_do_not_change_run_defaults() {
        let original: Settings = serde_json::from_str(r#"{"defaults":{"logging":true}}"#).unwrap();
        assert!(!original.defaults.show_customize && !original.defaults.show_expert);
        for (custom, expert) in [(true, false), (false, true), (true, true)] {
            let mut changed = original.clone();
            changed.defaults.show_customize = custom;
            changed.defaults.show_expert = expert;
            assert!(!original.form_matches(&changed));
            let saved: Settings =
                serde_json::from_value(serde_json::to_value(&changed).unwrap()).unwrap();
            assert!(changed.form_matches(&saved));
            assert_eq!(saved.defaults.form(), original.defaults.form());
        }
    }

    #[test]
    fn old_settings_keep_quick_and_new_defaults_participate_in_dirty_checks() {
        let original: Settings = serde_json::from_str(r#"{"root":"engine"}"#).unwrap();
        assert_eq!(
            original.defaults.form(),
            crate::optimizer::FormOptions::default()
        );
        let mut changed = original.clone();
        changed.defaults.depth = Depth::Full;
        assert!(!original.form_matches(&changed));
        assert!(changed.defaults.form().full);
        changed.defaults.depth = Depth::Instant;
        assert_eq!(
            changed.defaults.form().mode,
            crate::optimizer::Mode::Instant
        );
    }

    #[test]
    fn recent_runs_are_sorted_and_newest_first() {
        let mut records = Vec::new();
        upsert_in(
            &mut records,
            record("older", "done", "2026-01-01T00:00:00+00:00"),
        );
        upsert_in(
            &mut records,
            record("newer", "done", "2026-02-01T00:00:00+00:00"),
        );
        let ids = records.iter().map(|r| r.id.as_str()).collect::<Vec<_>>();
        assert_eq!(ids, vec!["newer", "older"]);

        let mut replacement = record("older", "failed", "2026-03-01T00:00:00+00:00");
        replacement.detail = "failed detail".into();
        upsert_in(&mut records, replacement);
        assert_eq!(records.len(), 2);
        assert_eq!(records[0].id, "older");
        assert_eq!(records[0].detail, "failed detail");
        let ids = records.iter().map(|r| r.id.as_str()).collect::<Vec<_>>();
        assert_eq!(ids, vec!["older", "newer"]);
    }

    #[test]
    fn damaged_record_file_is_kept_and_does_not_hide_other_runs() {
        let temp = Temp::new("damaged-record");
        let path = temp.path().join("recent-runs.json");
        let records = vec![
            record("good", "done", "2026-02-01T00:00:00+00:00"),
            record("bad", "done", "2026-01-01T00:00:00+00:00"),
        ];
        save_recent_file(&path, &records).unwrap();
        let bad_file = history_dir(&path).join(record_file_name("bad"));
        fs::write(&bad_file, b"{broken").unwrap();
        let (rows, notice) = read_history(&path);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, "good");
        assert!(notice.is_some());
        assert!(bad_file.is_file());
    }

    #[test]
    fn damaged_history_preserves_original_and_recovers_valid_entries() {
        let temp = Temp::new("recover");
        let path = temp.path().join("recent-runs.json");
        let original = br#"[{"id":"keep","status":"done"},null,{"id":7}]"#;
        fs::write(&path, original).unwrap();
        let (rows, notice) = read_history(&path);
        assert!(notice.is_some());
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, "keep");
        assert_eq!(fs::read(&path).unwrap(), original);
        save_recent_file(&path, &rows).unwrap();
        assert_eq!(fs::read(&path).unwrap(), original);
        assert!(
            fs::read_dir(history_dir(&path))
                .unwrap()
                .flatten()
                .any(|f| f.path().extension().is_some_and(|ext| ext == "json"))
        );
    }

    #[test]
    fn truncated_history_recovers_complete_entries() {
        let temp = Temp::new("truncated");
        let path = temp.path().join("recent-runs.json");
        let original = br#"[{"id":"first","status":"done","detail":"brace } and \"quote\""},{"id":"second","status":"done"},{"id":"cut"#;
        fs::write(&path, original).unwrap();
        let (rows, notice) = read_history(&path);
        assert!(notice.is_some());
        let ids = rows.iter().map(|r| r.id.as_str()).collect::<Vec<_>>();
        assert_eq!(ids, vec!["first", "second"]);
        assert_eq!(rows[0].detail, "brace } and \"quote\"");
        assert_eq!(fs::read(&path).unwrap(), original);
    }

    #[test]
    fn load_recent_marks_running_records_interrupted_and_saves_them() {
        let temp = Temp::new("recent");
        let path = temp.path().join("recent-runs.json");
        let records = vec![
            record("running-old", "running", "2026-01-01T00:00:00+00:00"),
            record("done-new", "done", "2026-02-01T00:00:00+00:00"),
            record("cancelled", "cancelled", "2026-01-15T00:00:00+00:00"),
        ];
        save_recent_file(&path, &records).unwrap();
        let loaded = load_recent_file(&path);
        let ids = loaded.iter().map(|r| r.id.as_str()).collect::<Vec<_>>();
        assert_eq!(ids, vec!["running-old", "done-new", "cancelled"]);
        assert!(
            loaded
                .windows(2)
                .all(|pair| pair[0].updated >= pair[1].updated)
        );
        let interrupted = loaded.iter().find(|r| r.id == "running-old").unwrap();
        assert_eq!(interrupted.status, "interrupted");
        assert_eq!(
            interrupted.detail,
            "The app closed before this run finished."
        );
        assert_eq!(
            loaded.iter().find(|r| r.id == "cancelled").unwrap().status,
            "cancelled"
        );
        assert_eq!(
            loaded.iter().find(|r| r.id == "done-new").unwrap().status,
            "done"
        );
        let saved = load_recent_file(&path);
        assert_eq!(
            saved.iter().find(|r| r.id == "running-old").unwrap().status,
            "interrupted"
        );

        let missing = temp.path().join("missing.json");
        assert!(load_recent_file(&missing).is_empty());
    }

    #[test]
    fn load_strips_old_windows_extended_paths() {
        let temp = Temp::new("extended-settings");
        let path = temp.path().join("settings.json");
        fs::write(
            &path,
            serde_json::to_vec(&serde_json::json!({
                "root": r"\\?\C:\Basalt",
                "python": r"\\?\C:\Basalt\.venv\Scripts\python.exe",
                "models_dir": r"\\?\C:\Basalt\models",
                "runs_dir": r"\\?\C:\Basalt Forge\runs",
                "model_path": r"\\?\C:\Basalt\models\MoE.basalt",
                "last_model_dir": r"\\?\C:\Basalt\models",
            }))
            .unwrap(),
        )
        .unwrap();
        let loaded = Settings::load_from(&path);
        assert_eq!(loaded.root, r"C:\Basalt");
        assert_eq!(loaded.python, r"C:\Basalt\.venv\Scripts\python.exe");
        assert_eq!(loaded.models_dir, r"C:\Basalt\models");
        assert_eq!(loaded.runs_dir, r"C:\Basalt Forge\runs");
        assert_eq!(loaded.model_path, r"C:\Basalt\models\MoE.basalt");
        assert_eq!(loaded.last_model_dir, r"C:\Basalt\models");
    }

    #[test]
    fn history_load_strips_old_windows_extended_paths_and_saves_them_plain() {
        let temp = Temp::new("extended-history");
        let index = temp.path().join("recent-runs.json");
        let mut old = record("old-run", "done", "2026-01-01T00:00:00+00:00");
        old.dir = r"\\?\C:\Basalt Forge\runs\old-run".into();
        old.model = r"\\?\C:\Basalt\models\MoE.basalt".into();
        old.config_path = r"\\?\C:\Basalt Forge\runs\old-run\basalt_config.json".into();
        old.report_path = r"\\?\C:\Basalt Forge\runs\old-run\report.html".into();
        write_record(&history_dir(&index), &old).unwrap();

        let loaded = load_recent_file(&index);
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].dir, r"C:\Basalt Forge\runs\old-run");
        assert_eq!(loaded[0].model, r"C:\Basalt\models\MoE.basalt");
        assert_eq!(
            loaded[0].config_path,
            r"C:\Basalt Forge\runs\old-run\basalt_config.json"
        );
        assert_eq!(
            loaded[0].report_path,
            r"C:\Basalt Forge\runs\old-run\report.html"
        );
        let saved: RunRecord = serde_json::from_slice(
            &fs::read(history_dir(&index).join(record_file_name("old-run"))).unwrap(),
        )
        .unwrap();
        assert_eq!(saved.dir, r"C:\Basalt Forge\runs\old-run");
    }

    #[test]
    fn settings_roundtrip_and_atomic_replacement_in_a_temp_data_folder() {
        let temp = Temp::new("data-folder");
        let data = temp.path().join("data");
        let path = data.join("settings.json");
        let mut settings = Settings {
            defaults: Default::default(),
            root: "/tmp/install".into(),
            python: String::new(),
            models_dir: "/tmp/models-dir".into(),
            runs_dir: String::new(),
            model_path: "/tmp/model.basalt".into(),
            last_model_dir: "/tmp/models".into(),
            window: WindowPlacement {
                x: 48.0,
                y: 48.0,
                width: 1280.0,
                height: 800.0,
            },
        };
        settings.save_to(&path).unwrap();
        let loaded = Settings::load_from(&path);
        assert_eq!(loaded.root, "/tmp/install");
        assert_eq!(loaded.models_dir, "/tmp/models-dir");
        assert_eq!(loaded.model_path, "/tmp/model.basalt");
        assert_eq!(loaded.last_model_dir, "/tmp/models");
        assert_eq!(
            loaded.runs_dir,
            data.join("runs").to_string_lossy().into_owned()
        );

        settings.root = "/tmp/install-two".into();
        settings.python = "/tmp/alt/python".into();
        settings.models_dir = "/tmp/models-two".into();
        settings.runs_dir = "/tmp/runs-two".into();
        settings.model_path = "/tmp/two.basalt".into();
        settings.last_model_dir = "/tmp/two".into();
        settings.window = WindowPlacement {
            x: 700.0,
            y: 350.0,
            width: 1000.0,
            height: 700.0,
        };
        let mut saved = loaded.clone();
        saved.save_window(settings.window, &path).unwrap();
        let moved = Settings::load_from(&path);
        assert!(moved.form_matches(&loaded));
        assert!(!moved.form_matches(&settings));
        assert_eq!(moved.window, settings.window);
        settings.save_to(&path).unwrap();
        let replaced = Settings::load_from(&path);
        assert_eq!(replaced.root, settings.root);
        assert_eq!(replaced.python, settings.python);
        assert_eq!(replaced.models_dir, settings.models_dir);
        assert_eq!(replaced.runs_dir, settings.runs_dir);
        assert_eq!(replaced.model_path, settings.model_path);
        assert_eq!(replaced.last_model_dir, settings.last_model_dir);
        assert_eq!(replaced.window, settings.window);
        let entries = fs::read_dir(&data)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect::<Vec<_>>();
        assert_eq!(entries, vec!["settings.json"]);
        assert!(
            Settings::load_from(&temp.path().join("missing.json"))
                .root
                .is_empty()
        );
    }

    #[test]
    fn recent_runs_file_replacement_is_atomic_and_has_no_temp_files() {
        let temp = Temp::new("recent-atomic");
        let data = temp.path().join("data");
        let path = data.join("recent-runs.json");
        save_recent_file(
            &path,
            &[record("first", "done", "2026-01-01T00:00:00+00:00")],
        )
        .unwrap();
        save_recent_file(
            &path,
            &[
                record("second", "failed", "2026-03-01T00:00:00+00:00"),
                record("first", "done", "2026-01-01T00:00:00+00:00"),
            ],
        )
        .unwrap();
        let loaded = load_recent_file(&path);
        assert_eq!(loaded.len(), 2);
        assert_eq!(loaded[0].id, "second");
        assert_eq!(loaded[1].id, "first");
        let dir = history_dir(&path);
        let files = fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect::<Vec<_>>();
        assert_eq!(files.len(), 2);
        assert!(files.iter().all(|name| name.ends_with(".json")));
        save_recent_file(
            &path,
            &[record("second", "failed", "2026-03-01T00:00:00+00:00")],
        )
        .unwrap();
        let remaining = load_recent_file(&path);
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].id, "second");
        let files = fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect::<Vec<_>>();
        assert_eq!(files.len(), 1);
        assert!(
            !fs::read_dir(&data)
                .unwrap()
                .flatten()
                .any(|entry| entry.file_name().to_string_lossy().ends_with(".tmp"))
        );
    }
}
