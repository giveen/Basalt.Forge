use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CheckStatus {
    Ok,
    Warn,
    Missing,
    Failed,
}

#[derive(Clone, Debug)]
pub struct CheckItem {
    pub label: String,
    pub detail: String,
    pub status: CheckStatus,
}

#[derive(Clone, Debug, Default)]
pub struct InstallReport {
    pub root: PathBuf,
    pub engine_version: String,
    pub optimizer: PathBuf,
    pub python: String,
    pub doctor_summary: String,
    pub hardware: Value,
    pub ram_total_mib: u64,
    pub ram_available_mib: u64,
    pub checks: Vec<CheckItem>,
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
    pub valid: bool,
    pub live_ready: bool,
}

impl InstallReport {
    pub fn check_counts(&self) -> (usize, usize, usize) {
        let passed = self
            .checks
            .iter()
            .filter(|c| c.status == CheckStatus::Ok)
            .count();
        let warnings = self
            .checks
            .iter()
            .filter(|c| c.status == CheckStatus::Warn)
            .count();
        (passed, warnings, self.checks.len() - passed - warnings)
    }
}

pub fn exe_suffix() -> &'static str {
    if cfg!(target_os = "windows") {
        ".exe"
    } else {
        ""
    }
}

pub fn bin_path(root: &Path, name: &str) -> PathBuf {
    root.join("bin").join(format!("{name}{}", exe_suffix()))
}

pub fn default_python(root: &Path) -> PathBuf {
    if cfg!(target_os = "windows") {
        root.join(".venv").join("Scripts").join("python.exe")
    } else {
        root.join(".venv").join("bin").join("python")
    }
}

pub fn expand_path(raw: &str) -> PathBuf {
    let trimmed = raw.trim();
    if trimmed == "~"
        && let Some(home) = dirs::home_dir()
    {
        return home;
    }
    if let Some(rest) = trimmed.strip_prefix("~/")
        && let Some(home) = dirs::home_dir()
    {
        return home.join(rest);
    }
    PathBuf::from(trimmed)
}

pub fn absolute_path(path: &Path) -> PathBuf {
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(path)
    };
    crate::paths::canonicalize(&joined).unwrap_or(joined)
}

fn absolute_path_keep_last(path: &Path) -> PathBuf {
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(path)
    };
    if let (Some(parent), Some(name)) = (joined.parent(), joined.file_name())
        && let Ok(parent) = crate::paths::canonicalize(parent)
    {
        return parent.join(name);
    }
    joined
}

pub fn resolve_python(root: &Path, python_override: &str) -> PathBuf {
    if python_override.trim().is_empty() {
        absolute_path_keep_last(&default_python(root))
    } else {
        absolute_path_keep_last(&expand_path(python_override))
    }
}

pub fn report_matches(report: &InstallReport, root: &str, python_override: &str) -> bool {
    if !report.valid || root.trim().is_empty() {
        return false;
    }
    let root_path = absolute_path(&expand_path(root));
    if !crate::paths::same_path(&report.root, &root_path) {
        return false;
    }
    let python = resolve_python(&root_path, python_override);
    crate::paths::same_path(&python, Path::new(&report.python))
}

/// The install report that belongs to the currently selected settings.
pub fn active_report<'a>(
    report: Option<&'a InstallReport>,
    root: &str,
    python_override: &str,
) -> Option<&'a InstallReport> {
    report.filter(|report| report_matches(report, root, python_override))
}

/// Root of the currently selected install, if it has been validated.
pub fn active_root<'a>(
    report: Option<&'a InstallReport>,
    root: &str,
    python_override: &str,
) -> Option<&'a Path> {
    active_report(report, root, python_override).map(|report| report.root.as_path())
}

fn is_basalt_engine(name: &str) -> bool {
    matches!(
        name,
        "basalt" | "basalt.exe" | "basalt-optimize" | "basalt-optimize.exe"
    )
}

fn looks_like_root(path: &Path) -> bool {
    if path.join("bin").join("basalt").is_file() || path.join("bin").join("basalt.exe").is_file() {
        return true;
    }
    if path.join("include").join("basalt").is_dir()
        && path.join("tools").is_dir()
        && (path.join("CMakeLists.txt").is_file() || path.join("Cargo.toml").is_file())
    {
        return true;
    }
    false
}

pub fn resolve_root(input: &str) -> Result<PathBuf, String> {
    let raw = input.trim();
    if raw.is_empty() {
        return Err("Choose the Basalt folder or the basalt binary.".into());
    }
    let path = expand_path(raw);
    let canonical = crate::paths::canonicalize(&path)
        .map_err(|_| format!("This path does not exist: {}", path.display()))?;
    if canonical.is_file() {
        let name = canonical
            .file_name()
            .and_then(|v| v.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        if name.ends_with(".basalt") {
            return Err(
                "A .basalt file is a model pack, not the Basalt install. Choose the Basalt folder or binary."
                    .into(),
            );
        }
        if !is_basalt_engine(&name) {
            return Err(format!(
                "{} is not the basalt or basalt-optimize binary.",
                canonical.display()
            ));
        }
        let parent = canonical.parent().unwrap_or(&canonical);
        let mut candidates = Vec::new();
        if parent.file_name().and_then(|v| v.to_str()) == Some("bin")
            && let Some(root) = parent.parent()
        {
            candidates.push(root.to_path_buf());
        }
        candidates.push(parent.to_path_buf());
        if let Some(grand) = parent.parent() {
            candidates.push(grand.to_path_buf());
        }
        if let Some(root) = candidates.iter().find(|p| looks_like_root(p)) {
            return Ok(crate::paths::canonicalize(root).unwrap_or_else(|_| root.clone()));
        }
        return Err(format!(
            "Could not find a Basalt install around {}. Choose the Basalt project folder.",
            canonical.display()
        ));
    }
    if !canonical.is_dir() {
        return Err(format!("{} is not a folder or file.", canonical.display()));
    }
    let mut candidates = vec![canonical.clone()];
    if let Some(parent) = canonical.parent() {
        candidates.push(parent.to_path_buf());
        if let Some(grand) = parent.parent() {
            candidates.push(grand.to_path_buf());
        }
    }
    if let Some(root) = candidates.iter().find(|p| looks_like_root(p)) {
        return Ok(crate::paths::canonicalize(root).unwrap_or_else(|_| root.clone()));
    }
    Err(format!(
        "{} does not look like a Basalt project or install folder.",
        canonical.display()
    ))
}

fn configure_command(_cmd: &mut Command) {
    _cmd.env("PYTHONUTF8", "1").env("PYTHONIOENCODING", "utf-8");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        _cmd.creation_flags(CREATE_NO_WINDOW);
    }
}

#[cfg_attr(not(windows), allow(dead_code))]
fn collect_cublas_dirs(dir: &Path, depth: u8, out: &mut Vec<PathBuf>) {
    if depth == 0 {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut has_cublas = false;
    let mut subdirs = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            subdirs.push(path);
        } else if path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| {
                let lower = name.to_ascii_lowercase();
                lower.starts_with("cublas") && lower.ends_with(".dll")
            })
        {
            has_cublas = true;
        }
    }
    if has_cublas {
        out.push(dir.to_path_buf());
    }
    for subdir in subdirs {
        collect_cublas_dirs(&subdir, depth - 1, out);
    }
}

#[cfg_attr(not(windows), allow(dead_code))]
fn desktop_cuda_dirs(root: &Path) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let mut cursor = Some(root);
    while let Some(base) = cursor {
        let cuda = base.join("cuda");
        if cuda.is_dir() {
            collect_cublas_dirs(&cuda, 3, &mut dirs);
            dirs.push(cuda);
            break;
        }
        cursor = base.parent();
    }
    dirs.sort();
    dirs.dedup();
    dirs
}

pub(crate) fn configure_command_for(_cmd: &mut Command, root: &Path) {
    configure_command(_cmd);
    #[cfg(windows)]
    {
        let dirs = desktop_cuda_dirs(root);
        if !dirs.is_empty() {
            let mut paths = dirs;
            paths.extend(std::env::split_paths(
                &std::env::var_os("PATH").unwrap_or_default(),
            ));
            if let Ok(joined) = std::env::join_paths(paths) {
                _cmd.env("PATH", joined);
            }
        }
    }
    #[cfg(not(windows))]
    {
        let _ = root;
    }
}

pub fn scan_metadata(
    report: &InstallReport,
    packs: &mut [crate::models::ModelPack],
) -> std::io::Result<crate::models::PackMap> {
    use std::process::Stdio;
    if packs.is_empty() {
        return Ok(Default::default());
    }
    let mut cmd = Command::new(&report.python);
    configure_command_for(&mut cmd, &report.root);
    let mut child = cmd
        .arg(crate::builtin_optimizer::script_path(&report.optimizer))
        .arg("--scan-metadata")
        .arg("--basalt-root")
        .arg(&report.root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let paths: Vec<_> = packs.iter().map(|p| &p.path).collect();
    let sent = serde_json::to_writer(child.stdin.take().unwrap(), &paths);
    let output = child.wait_with_output()?;
    sent?;
    let flags: Vec<Option<crate::models::PackIdentity>> = serde_json::from_slice(&output.stdout)?;
    if !output.status.success() || flags.len() != packs.len() {
        return Err(std::io::Error::other("Incomplete model metadata"));
    }
    let mut scanned = crate::models::PackMap::new();
    for (pack, metadata) in packs.iter_mut().zip(flags) {
        if let Some(identity) = metadata {
            pack.has_vision = identity.has_vision;
            scanned.insert(pack.path.clone(), identity);
        }
    }
    Ok(scanned)
}

fn is_text_file_busy(error: &std::io::Error) -> bool {
    #[cfg(unix)]
    {
        error.raw_os_error() == Some(libc::ETXTBSY)
    }
    #[cfg(not(unix))]
    {
        let _ = error;
        false
    }
}

fn output_with_retry(cmd: &mut Command) -> std::io::Result<std::process::Output> {
    let mut attempts = 0;
    loop {
        match cmd.output() {
            Err(error) if is_text_file_busy(&error) && attempts < 8 => {
                attempts += 1;
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            other => return other,
        }
    }
}

fn run_quick(program: &Path, args: &[&str], cwd: &Path) -> Result<std::process::Output, String> {
    let mut cmd = Command::new(program);
    cmd.args(args).current_dir(cwd);
    configure_command_for(&mut cmd, cwd);
    output_with_retry(&mut cmd).map_err(|e| format!("Could not run {}: {e}", program.display()))
}

fn last_lines(stdout: &[u8], stderr: &[u8]) -> String {
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(stdout),
        String::from_utf8_lossy(stderr)
    );
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let tail = lines
        .iter()
        .rev()
        .take(3)
        .rev()
        .copied()
        .collect::<Vec<_>>()
        .join(" · ");
    if tail.len() > 260 {
        format!("{}…", &tail[..tail.floor_char_boundary(257)])
    } else {
        tail
    }
}

#[cfg(target_os = "linux")]
fn limit_ram(doc: &mut Value, root: &Path, membership: &str) {
    let Some(relative) = membership
        .lines()
        .find_map(|line| line.strip_prefix("0::/"))
    else {
        return;
    };
    if relative.split('/').any(|p| p == "..") {
        return;
    }
    let leaf = root.join(relative);
    for dir in leaf.ancestors().take_while(|p| p.starts_with(root)) {
        let read = |name: &str| {
            std::fs::read_to_string(dir.join(name))
                .ok()?
                .trim()
                .parse::<u64>()
                .ok()
        };
        if let (Some(limit), Some(used)) = (read("memory.max"), read("memory.current")) {
            for (key, bytes) in [
                ("total_mib", limit),
                ("available_mib", limit.saturating_sub(used)),
            ] {
                if let Some(host) = doc["ram"][key].as_u64() {
                    doc["ram"][key] = Value::from(host.min((bytes / 1048576).max(1)));
                }
            }
        }
    }
}

pub fn unified_gpu(gpu: &Value) -> bool {
    let name = gpu["name"]
        .as_str()
        .unwrap_or_default()
        .to_ascii_lowercase();
    gpu["arch"] == "12.1"
        || ["gb10", "dgx spark", "rtx spark", "n1x"]
            .iter()
            .any(|s| name.contains(s))
}

pub fn gpu_label(gpu: &Value) -> String {
    if unified_gpu(gpu) {
        return format!(
            "{} · Unified memory",
            gpu["name"].as_str().unwrap_or("Spark GPU")
        );
    }
    let name = gpu["name"].as_str().unwrap_or("GPU");
    match gpu["board"].as_str() {
        Some(board) => format!("{name} · {board}"),
        None => name.into(),
    }
}

// Doctor reports the visible adapters. Only attach telemetry to a matching
// adapter, since CUDA visibility can reorder devices.
fn attach_gpu_readings(doc: &mut Value, rows: &str) {
    let Some(gpus) = doc["gpus"].as_array_mut() else {
        return;
    };
    for line in rows.lines() {
        let cols: Vec<_> = line.split(',').map(str::trim).collect();
        let [idx, name, free, generation, width, extra @ ..] = cols.as_slice() else {
            continue;
        };
        let Ok(index) = idx.parse::<u64>() else {
            continue;
        };
        let normalize = |s: &str| {
            s.trim_start_matches("NVIDIA ")
                .trim_start_matches("GeForce ")
                .to_lowercase()
        };
        let Some(gpu) = gpus.iter_mut().find(|g| {
            g["index"].as_u64() == Some(index)
                && g["name"]
                    .as_str()
                    .is_some_and(|n| normalize(n) == normalize(name))
        }) else {
            continue;
        };
        if let Ok(mib) = free.parse::<u64>() {
            gpu["free_vram_mib"] = mib.into();
        }
        if let (Ok(g), Ok(w)) = (generation.parse::<u32>(), width.parse::<u32>()) {
            gpu["pcie"] = format!("Gen {g} ×{w} at scan").into();
        }
        if let [generation, width, bus, id] = extra {
            if let (Ok(g), Ok(w)) = (generation.parse::<u32>(), width.parse::<u32>()) {
                gpu["pcie_max"] = format!("Gen {g} ×{w}").into();
            }
            if bus.contains(':') {
                let maker = match u32::from_str_radix(id.trim_start_matches("0x"), 16)
                    .ok()
                    .map(|n| n & 0xffff)
                {
                    Some(0x1043) => "ASUS ",
                    Some(0x1458) => "Gigabyte ",
                    Some(0x1462) => "MSI ",
                    Some(0x10de) => "NVIDIA ",
                    Some(0x19da) => "Zotac ",
                    _ => "",
                };
                gpu["board"] = format!("{maker}PCI {}", bus.trim_start_matches("00000000:")).into();
            }
        }
    }
}

// Hardware telemetry is optional. A stuck driver must not block install checks.
fn smi_read(smi: &Path, args: &[&str]) -> Option<String> {
    use std::process::Stdio;
    let mut cmd = Command::new(smi);
    configure_command(&mut cmd);
    let mut child = cmd
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    for _ in 0..60 {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => {
                return String::from_utf8(child.wait_with_output().ok()?.stdout).ok();
            }
            Ok(Some(_)) => return None,
            Ok(None) => std::thread::sleep(std::time::Duration::from_millis(25)),
            Err(_) => break,
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    None
}

// Keep directed results, including gaps, in Basalt's visible device order.
fn peer_matrix<'a>(gpus: &[Value], matrix: &'a str) -> Vec<Vec<Option<&'a str>>> {
    let mut cells = vec![vec![None; gpus.len()]; gpus.len()];
    let position = |id| {
        gpus.iter()
            .position(|gpu| gpu["index"].as_u64() == Some(id))
    };
    let mut columns = Vec::new();
    for line in matrix.lines() {
        // nvidia-smi may underline the heading with terminal escape codes.
        let line = line
            .trim()
            .trim_start_matches("\x1b[4m")
            .trim_end_matches("\x1b[0m");
        let mut row = line.split_whitespace();
        if row.clone().nth(1).is_some_and(|s| s.starts_with("GPU")) {
            columns = row
                .map(|s| s.strip_prefix("GPU")?.parse::<u64>().ok())
                .collect();
            continue;
        }
        let Some(source) = row
            .next()
            .and_then(|s| s.strip_prefix("GPU"))
            .and_then(|s| s.parse().ok())
            .and_then(position)
        else {
            continue;
        };
        for (to, status) in row.enumerate() {
            let id = if columns.is_empty() {
                Some(to as u64)
            } else {
                columns.get(to).copied().flatten()
            };
            if let Some(target) = id.and_then(position)
                && source != target
                && peer_description(status).is_some()
            {
                cells[source][target] = Some(status);
            }
        }
    }
    cells
}

pub fn peer_description(code: &str) -> Option<&'static str> {
    Some(match code {
        "OK" => "supported",
        "NS" => "unsupported",
        "CNS" => "unsupported by chipset",
        "GNS" => "unsupported by GPU",
        "TNS" => "unsupported by topology",
        "DR" => "disabled by driver setting",
        _ => return None,
    })
}

fn peer_reads(gpus: &[Value], matrix: &str) -> (Option<bool>, Vec<String>) {
    let mut pairs = Vec::new();
    let mut supported = 0;
    for (source, row) in peer_matrix(gpus, matrix).iter().enumerate() {
        for (target, code) in row.iter().enumerate() {
            if let Some(description) = code.and_then(peer_description) {
                supported += usize::from(*code == Some("OK"));
                pairs.push(format!("GPU {source} → GPU {target}   {description}"));
            }
        }
    }
    if gpus.len() > 1 && pairs.len() == gpus.len() * (gpus.len() - 1) {
        if supported == pairs.len() {
            return (Some(true), vec![]);
        }
        if supported == 0 {
            return (Some(false), vec![]);
        }
    }
    (None, pairs)
}

fn hardware_snapshot(mut doc: Value) -> Value {
    if !doc.is_object() {
        return doc;
    }
    if doc["cpu_name"].is_null() && doc["cpu"]["name"].is_null() {
        #[cfg(target_os = "linux")]
        if let Ok(cpu) = std::fs::read_to_string("/proc/cpuinfo")
            && let Some(name) = cpu
                .lines()
                .filter_map(|l| l.split_once(':'))
                .find(|(k, _)| k.trim() == "model name")
                .map(|(_, v)| v.trim())
        {
            doc["cpu_name"] = name.into();
        }
        #[cfg(windows)]
        if let Some(cpu) = smi_read(
            &PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into()))
                .join("System32/reg.exe"),
            &[
                "query",
                r"HKLM\HARDWARE\DESCRIPTION\System\CentralProcessor\0",
                "/v",
                "ProcessorNameString",
            ],
        )
        .and_then(|s| {
            s.split_once("REG_SZ")
                .map(|(_, name)| name.trim().to_owned())
        })
        .filter(|s| !s.is_empty())
        .or_else(|| std::env::var("PROCESSOR_IDENTIFIER").ok())
        {
            doc["cpu_name"] = cpu.into();
        }
    }
    if doc["gpus"].as_array().is_none_or(Vec::is_empty) {
        return doc;
    }
    #[cfg(windows)]
    let smi = PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into()))
        .join("System32/nvidia-smi.exe");
    #[cfg(not(windows))]
    let smi = PathBuf::from("/usr/bin/nvidia-smi");
    if smi.is_file() {
        if let Some(csv) = smi_read(
            &smi,
            &[
                "--query-gpu=index,name,memory.free,pcie.link.gen.current,pcie.link.width.current,pcie.link.gen.max,pcie.link.width.max,pci.bus_id,pci.sub_device_id",
                "--format=csv,noheader,nounits",
            ],
        ) {
            attach_gpu_readings(&mut doc, &csv);
        }
        if let Some(gpus) = doc["gpus"].as_array().filter(|g| g.len() > 1)
            && let Some(matrix) = smi_read(&smi, &["topo", "-p2p", "r"])
        {
            if gpus.len() >= 3 {
                doc["peer_matrix"] = serde_json::json!(peer_matrix(gpus, &matrix));
            } else {
                let (uniform, pairs) = peer_reads(gpus, &matrix);
                doc["uniform_peer_reads"] = uniform.into();
                doc["peer_reads"] = pairs.into();
            }
        }
    }
    doc
}

fn describe_doctor(doc: &Value) -> String {
    let mut parts = Vec::new();
    if let Some(gpus) = doc["gpus"].as_array() {
        for gpu in gpus.iter().take(4) {
            if unified_gpu(gpu) {
                parts.push(gpu_label(gpu));
                continue;
            }
            let name = gpu["name"].as_str().unwrap_or("GPU");
            let mib = gpu["vram_mib"].as_u64().unwrap_or(0);
            if mib > 0 {
                parts.push(format!("{name} ({:.0} GiB)", mib as f64 / 1024.0));
            } else {
                parts.push(name.to_string());
            }
        }
    }
    if let Some(total) = doc["ram"]["total_mib"].as_u64() {
        let mut ram = format!("{:.0} GiB RAM", total as f64 / 1024.);
        if let Some(free) = doc["ram"]["available_mib"].as_u64() {
            ram.push_str(&format!(" ({:.0} GiB available)", free as f64 / 1024.));
        }
        parts.push(ram);
    }
    let driver = doc["driver"]["name"].as_str().unwrap_or("");
    let cuda = doc["driver"]["cuda"].as_str().unwrap_or("");
    if !driver.is_empty() {
        parts.push(format!("driver {driver}"));
    }
    if !cuda.is_empty() {
        parts.push(format!("CUDA {cuda}"));
    }
    if parts.is_empty() {
        if doc["ok"] == true {
            "The engine reports ready.".into()
        } else {
            "The engine did not report ready.".into()
        }
    } else {
        parts.join(" · ")
    }
}

pub fn validate_install(root: &Path, python_override: &str) -> InstallReport {
    let root = crate::paths::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let mut report = InstallReport {
        root: root.clone(),
        ..Default::default()
    };

    let engine = bin_path(&root, "basalt");
    let python_path = resolve_python(&root, python_override);
    let check_machine = |root: &Path, engine: &Path, python: &Path| {
        let interpreter = python.to_string_lossy();
        run_quick(
            engine,
            &["doctor", "--json", "--python", &interpreter],
            root,
        )
    };
    // Check the same interpreter Forge uses to launch the optimizer.
    // Collect its result last so the displayed check order stays stable.
    let doctor = engine.is_file().then(|| {
        let engine = engine.clone();
        let root = root.clone();
        let python = python_path.clone();
        std::thread::Builder::new()
            .name("basalt-doctor".into())
            .spawn(move || check_machine(&root, &engine, &python))
    });
    if engine.is_file() {
        match run_quick(&engine, &["--version"], &root) {
            Ok(out) if out.status.success() => {
                let version = String::from_utf8_lossy(&out.stdout).trim().to_string();
                report.engine_version = version.clone();
                report.checks.push(CheckItem {
                    label: "Basalt engine".into(),
                    detail: format!(
                        "bin/{} {}",
                        engine.file_name().unwrap().to_string_lossy(),
                        version
                    )
                    .trim()
                    .to_string(),
                    status: CheckStatus::Ok,
                });
            }
            Ok(out) => {
                let detail = format!(
                    "bin/basalt --version failed: {}",
                    last_lines(&out.stdout, &out.stderr)
                );
                report.errors.push(detail.clone());
                report.checks.push(CheckItem {
                    label: "Basalt engine".into(),
                    detail,
                    status: CheckStatus::Failed,
                });
            }
            Err(e) => {
                let detail = format!("Could not run bin/basalt --version: {e}");
                report.errors.push(detail.clone());
                report.checks.push(CheckItem {
                    label: "Basalt engine".into(),
                    detail,
                    status: CheckStatus::Failed,
                });
            }
        }
    } else {
        report.errors.push(format!("Missing {}.", engine.display()));
        report.checks.push(CheckItem {
            label: "Basalt engine".into(),
            detail: format!("Missing {}", engine.display()),
            status: CheckStatus::Missing,
        });
    }

    let optimizer_root = match crate::builtin_optimizer::ensure_extracted() {
        Ok(path) => {
            report.optimizer = path.clone();
            report.checks.push(CheckItem {
                label: "Optimizer".into(),
                detail: "Built-in Forge optimizer".into(),
                status: CheckStatus::Ok,
            });
            Some(path)
        }
        Err(e) => {
            let detail = format!("Built-in optimizer could not be unpacked: {e}");
            report.errors.push(detail.clone());
            report.checks.push(CheckItem {
                label: "Optimizer".into(),
                detail,
                status: CheckStatus::Failed,
            });
            None
        }
    };

    let python_exists = python_path.is_file();
    report.python = python_path.to_string_lossy().into_owned();
    if python_exists {
        report.checks.push(CheckItem {
            label: "Python environment".into(),
            detail: python_path.to_string_lossy().into_owned(),
            status: CheckStatus::Ok,
        });
    } else {
        let detail = if python_override.trim().is_empty() {
            format!(
                "Missing {}. Run uv sync in the Basalt folder, or set a Python override.",
                python_path.display()
            )
        } else {
            format!(
                "The Python override does not exist: {}",
                python_path.display()
            )
        };
        report.errors.push(detail.clone());
        report.checks.push(CheckItem {
            label: "Python environment".into(),
            detail,
            status: CheckStatus::Missing,
        });
    }

    let bench = bin_path(&root, "basalt-bench");
    if bench.is_file() {
        report.checks.push(CheckItem {
            label: "Benchmark tool".into(),
            detail: "bin/basalt-bench".into(),
            status: CheckStatus::Ok,
        });
    } else {
        let detail = "Missing bin/basalt-bench; live optimizer runs need it.".to_string();
        report.warnings.push(detail.clone());
        report.checks.push(CheckItem {
            label: "Benchmark tool".into(),
            detail,
            status: CheckStatus::Warn,
        });
    }

    let device = bin_path(&root, "basalt-device");
    if device.is_file() {
        report.checks.push(CheckItem {
            label: "Device probe".into(),
            detail: "bin/basalt-device".into(),
            status: CheckStatus::Ok,
        });
    } else {
        let detail =
            "bin/basalt-device is missing; hardware probing may be less complete.".to_string();
        report.warnings.push(detail.clone());
        report.checks.push(CheckItem {
            label: "Device probe".into(),
            detail,
            status: CheckStatus::Warn,
        });
    }

    let community = root.join("docs").join("community").join("runs");
    report.checks.push(CheckItem {
        label: "Community baselines".into(),
        detail: if community.is_dir() {
            "docs/community/runs"
        } else {
            "Using the offline community results included with Forge."
        }
        .into(),
        status: CheckStatus::Ok,
    });

    let flags = root.join("data").join("flags.toml");
    if flags.is_file() {
        report.checks.push(CheckItem {
            label: "Flag metadata".into(),
            detail: "data/flags.toml".into(),
            status: CheckStatus::Ok,
        });
    } else {
        let detail = "Missing data/flags.toml; flag defaults may be less complete.".to_string();
        report.warnings.push(detail.clone());
        report.checks.push(CheckItem {
            label: "Flag metadata".into(),
            detail,
            status: CheckStatus::Warn,
        });
    }

    if let Some(ref optimizer_root) = optimizer_root
        && python_exists
    {
        let script = crate::builtin_optimizer::script_path(optimizer_root);
        let args = crate::builtin_optimizer::selftest_args(&script);
        let mut cmd = Command::new(&python_path);
        cmd.args(&args).current_dir(&root);
        configure_command_for(&mut cmd, &root);
        match output_with_retry(&mut cmd) {
            Ok(out) if out.status.success() => report.checks.push(CheckItem {
                label: "Optimizer self-test".into(),
                detail: "Built-in optimizer self-test passed".into(),
                status: CheckStatus::Ok,
            }),
            Ok(out) => {
                let detail = format!(
                    "Optimizer self-test failed: {}",
                    last_lines(&out.stdout, &out.stderr)
                );
                report.errors.push(detail.clone());
                report.checks.push(CheckItem {
                    label: "Optimizer self-test".into(),
                    detail,
                    status: CheckStatus::Failed,
                });
            }
            Err(e) => {
                let detail = format!("Could not run the built-in optimizer: {e}");
                report.errors.push(detail.clone());
                report.checks.push(CheckItem {
                    label: "Optimizer self-test".into(),
                    detail,
                    status: CheckStatus::Failed,
                });
            }
        }
    } else {
        let detail = if optimizer_root.is_none() {
            "Skipped until the built-in optimizer is unpacked"
        } else {
            "Skipped until Python exists"
        };
        report.checks.push(CheckItem {
            label: "Optimizer self-test".into(),
            detail: detail.into(),
            status: CheckStatus::Missing,
        });
    }

    if let Some(doctor) = doctor {
        let result = match doctor {
            Ok(worker) => worker
                .join()
                .unwrap_or_else(|_| Err("Machine check interrupted".into())),
            Err(_) => check_machine(&root, &engine, &python_path),
        };
        match result {
            Ok(out) => {
                let doc: Value = serde_json::from_slice(&out.stdout).unwrap_or(Value::Null);
                #[cfg(target_os = "linux")]
                let doc = {
                    let mut doc = doc;
                    if let Ok(membership) = std::fs::read_to_string("/proc/self/cgroup") {
                        limit_ram(&mut doc, Path::new("/sys/fs/cgroup"), &membership);
                    }
                    doc
                };
                let summary = describe_doctor(&doc);
                report.ram_total_mib = doc["ram"]["total_mib"].as_u64().unwrap_or(0);
                report.ram_available_mib = doc["ram"]["available_mib"].as_u64().unwrap_or(0);
                report.doctor_summary = summary.clone();
                report.hardware = hardware_snapshot(doc.clone());
                let failures: Vec<_> = doc["checks"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|check| check["status"] == "fail")
                    .collect();
                let server_only = !failures.is_empty()
                    && failures
                        .iter()
                        .all(|c| c["id"] == "port" || c["id"] == "python");
                let messages = failures
                    .iter()
                    .filter_map(|c| c["message"].as_str().or_else(|| c["id"].as_str()))
                    .collect::<Vec<_>>()
                    .join(" · ");
                let (status, detail) = if server_only
                    && failures.iter().any(|c| c["id"] == "python")
                {
                    (
                        CheckStatus::Warn,
                        format!(
                            "{summary} · {messages} · Fix Python before running server workloads."
                        ),
                    )
                } else if server_only {
                    (
                        CheckStatus::Warn,
                        format!(
                            "{summary} · {} · Forge can select another port.",
                            messages
                                .split(": stop what holds it")
                                .next()
                                .unwrap_or(&messages)
                        ),
                    )
                } else if !out.status.success() || doc["ok"] != true || !failures.is_empty() {
                    let reason = if !messages.is_empty() {
                        messages
                    } else if doc.is_object() {
                        summary
                    } else {
                        last_lines(&out.stdout, &out.stderr)
                    };
                    (
                        CheckStatus::Failed,
                        format!("basalt doctor failed: {reason}"),
                    )
                } else if doc["gpus"].as_array().is_none_or(Vec::is_empty) {
                    (
                        CheckStatus::Warn,
                        format!("{summary} · No NVIDIA GPU was found."),
                    )
                } else {
                    (CheckStatus::Ok, summary)
                };
                if status == CheckStatus::Warn {
                    report.warnings.push(detail.clone());
                }
                if status == CheckStatus::Failed {
                    report.errors.push(detail.clone());
                }
                report.checks.push(CheckItem {
                    label: "Machine check".into(),
                    detail,
                    status,
                });
            }
            Err(e) => {
                let detail = format!("Could not run basalt doctor: {e}");
                report.errors.push(detail.clone());
                report.checks.push(CheckItem {
                    label: "Machine check".into(),
                    detail,
                    status: CheckStatus::Failed,
                });
            }
        }
    } else {
        report.checks.push(CheckItem {
            label: "Machine check".into(),
            detail: "Skipped until the Basalt engine exists".into(),
            status: CheckStatus::Missing,
        });
    }

    report.valid = report.errors.is_empty();
    report.live_ready = report.valid && bench.is_file();
    report
}

pub fn check_resume_paths(root: &Path, model: &Path, python_override: &str) -> Result<(), String> {
    let engine = bin_path(root, "basalt");
    if !engine.is_file() {
        return Err(format!(
            "The saved install no longer has {}.",
            engine.display()
        ));
    }
    if !model.is_file() {
        return Err(format!(
            "The model pack no longer exists: {}",
            model.display()
        ));
    }
    let python = resolve_python(root, python_override);
    if !python.is_file() {
        return Err(format!("Python is missing: {}", python.display()));
    }
    crate::builtin_optimizer::ensure_extracted()
        .map_err(|e| format!("The built-in optimizer could not be unpacked: {e}"))?;
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    #[test]
    fn telemetry_attaches_to_matching_cards_only() {
        let mut doc = serde_json::json!({"gpus":[{"index":1,"name":"RTX 5090"},{"index":0,"name":"RTX 5060 Ti"}]});
        attach_gpu_readings(
            &mut doc,
            "0, NVIDIA GeForce RTX 5060 Ti, 6354, 2, 4, 4, 8, 00000000:08:00.0, 0x12341043\n1, Other, 123, 4, 8\n2, RTX 5090, 77, 3, 4",
        );
        assert_eq!(doc["gpus"][1]["free_vram_mib"], 6354);
        assert_eq!(doc["gpus"][1]["pcie"], "Gen 2 ×4 at scan");
        assert_eq!(doc["gpus"][1]["pcie_max"], "Gen 4 ×8");
        assert_eq!(doc["gpus"][1]["board"], "ASUS PCI 08:00.0");
        assert!(doc["gpus"][0]["free_vram_mib"].is_null());
        let (uniform, pairs) = peer_reads(
            doc["gpus"].as_array().unwrap(),
            " GPU0 X NS OK\n GPU1 OK X NS\n GPU2 OK OK X\nLegend:",
        );
        assert_eq!(uniform, None);
        assert_eq!(
            pairs,
            ["GPU 0 → GPU 1   supported", "GPU 1 → GPU 0   unsupported"]
        );
    }
    #[test]
    fn directed_peer_matrix_preserves_unknown_and_reordered_cards() {
        let cards = [4, 0, 2].map(|index| serde_json::json!({"index":index}));
        let raw = "\x1b[4mGPU0 GPU2 GPU4\x1b[0m\nGPU0 X OK CNS\nGPU2 U X OK\nGPU4 NS DR X\n";
        assert_eq!(
            peer_matrix(&cards, raw),
            vec![
                vec![None, Some("NS"), Some("DR")],
                vec![Some("CNS"), None, Some("OK")],
                vec![Some("OK"), None, None],
            ]
        );
        let partial = peer_matrix(&cards, "GPU0 X NS OK");
        assert_eq!(partial[1], [None, None, Some("OK")]);
        assert!(partial[0].iter().all(Option::is_none));
    }

    #[test]
    fn multi_gpu_peer_reads_require_complete_results() {
        let gpus = [
            serde_json::json!({"index":0}),
            serde_json::json!({"index":1}),
        ];
        assert_eq!(
            peer_reads(&gpus, "GPU0 X NS\nGPU1 NS X"),
            (Some(false), vec![])
        );
        assert_eq!(
            peer_reads(&gpus, "GPU0 X OK\nGPU1 OK X"),
            (Some(true), vec![])
        );
        assert_eq!(peer_reads(&gpus, "GPU0 X NS\nGPU1 U X").0, None);
        assert_eq!(
            peer_reads(&gpus, "GPU0 X GNS\nGPU1 CNS X"),
            (Some(false), vec![])
        );
        assert_eq!(peer_reads(&gpus, "").0, None);
    }
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::time::{SystemTime, UNIX_EPOCH};

    struct Temp(PathBuf);

    impl Temp {
        fn new(name: &str) -> Self {
            let stamp = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let base = std::env::temp_dir().join(format!(
                "basalt-forge-install-{name}-{}-{stamp}",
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

    fn write_exec(path: &Path, content: &str) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, content).unwrap();
        let mut perms = fs::metadata(path).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(path, perms).unwrap();
    }

    fn fake_install(temp: &Temp, name: &str) -> PathBuf {
        let root = temp.path().join(name);
        fs::create_dir_all(root.join(".venv").join("bin")).unwrap();
        fs::create_dir_all(root.join("docs").join("community").join("runs")).unwrap();
        fs::create_dir_all(root.join("data")).unwrap();
        fs::create_dir_all(root.join("models")).unwrap();
        fs::write(root.join("data").join("flags.toml"), b"[engine]\n").unwrap();
        write_exec(
            &root.join(".venv").join("bin").join("python"),
            r#"#!/bin/sh
printf '%s\n' "$@" > "$(dirname "$0")/../../selftest.log"
exit 0
"#,
        );
        write_exec(
            &root.join("bin").join("basalt"),
            r#"#!/usr/bin/env bash
if [ "$1" = "--version" ]; then
  echo "v9.9.9-test"
  exit 0
fi
if [ "$1" = "doctor" ]; then
  test "$3" = "--python" && test -n "$4" || exit 1
  echo '{"ok":true,"gpus":[{"name":"Test GPU","vram_mib":16384}],"driver":{"name":"1.2","cuda":"13.0"}}'
  exit 0
fi
echo "bad engine args: $*" >&2
exit 2
"#,
        );
        write_exec(
            &root.join("bin").join("basalt-bench"),
            "#!/usr/bin/env bash\nexit 0\n",
        );
        write_exec(
            &root.join("bin").join("basalt-device"),
            "#!/usr/bin/env bash\nexit 0\n",
        );
        root
    }

    fn failed_check<'a>(report: &'a InstallReport, label: &str) -> &'a CheckItem {
        report
            .checks
            .iter()
            .find(|check| check.label == label)
            .unwrap_or_else(|| panic!("missing check {label}"))
    }

    #[test]
    fn root_resolution_accepts_folders_and_binaries_and_rejects_models() {
        let temp = Temp::new("resolve");
        let root = fake_install(&temp, "install");
        assert_eq!(resolve_root(root.to_str().unwrap()).unwrap(), root);
        assert_eq!(
            resolve_root(root.join("bin").to_str().unwrap()).unwrap(),
            root
        );
        assert_eq!(
            resolve_root(root.join("bin").join("basalt").to_str().unwrap()).unwrap(),
            root
        );

        let pack = root.join("models").join("Pack.basalt");
        fs::write(&pack, b"pack").unwrap();
        assert!(
            resolve_root(pack.to_str().unwrap())
                .unwrap_err()
                .contains("model pack")
        );

        let other = root.join("readme.txt");
        fs::write(&other, b"text").unwrap();
        assert!(
            resolve_root(other.to_str().unwrap())
                .unwrap_err()
                .contains("is not the basalt")
        );

        let plain = temp.path().join("plain");
        fs::create_dir_all(&plain).unwrap();
        assert!(
            resolve_root(plain.to_str().unwrap())
                .unwrap_err()
                .contains("does not look like")
        );
        assert!(
            resolve_root(temp.path().join("missing").to_str().unwrap())
                .unwrap_err()
                .contains("does not exist")
        );
        assert!(resolve_root("  ").unwrap_err().contains("Choose"));

        let partial = temp.path().join("partial");
        write_exec(&partial.join("bin").join("basalt"), "#!/bin/sh\nexit 0\n");
        assert_eq!(resolve_root(partial.to_str().unwrap()).unwrap(), partial);
        fs::create_dir_all(root.join("tools")).unwrap();
        assert_eq!(
            resolve_root(root.join("tools").to_str().unwrap()).unwrap(),
            root
        );
        fs::create_dir_all(root.join("tools").join("optimize")).unwrap();
        assert_eq!(
            resolve_root(root.join("tools").join("optimize").to_str().unwrap()).unwrap(),
            root
        );
    }

    #[cfg(unix)]
    #[test]
    fn python_resolution_keeps_the_venv_symlink_path() {
        let temp = Temp::new("python-symlink");
        let root = temp.path().join("install");
        fs::create_dir_all(root.join(".venv").join("bin")).unwrap();
        let target = temp.path().join("base-python");
        write_exec(&target, "#!/bin/sh\nexit 0\n");
        std::os::unix::fs::symlink(&target, root.join(".venv").join("bin").join("python")).unwrap();
        let resolved = resolve_python(&root, "");
        assert_eq!(
            resolved,
            crate::paths::canonicalize(root.join(".venv").join("bin"))
                .unwrap()
                .join("python")
        );
        assert_ne!(resolved, crate::paths::canonicalize(&target).unwrap());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn machine_summary_uses_parent_slice_limit_and_child_headroom() {
        let temp = Temp::new("slice");
        let root = temp.path();
        fs::create_dir(root.join("child")).unwrap();
        for (dir, limit, used) in [
            (root.to_owned(), 110_u64, 10_u64),
            (root.join("child"), 115, 25),
        ] {
            fs::write(dir.join("memory.max"), (limit << 30).to_string()).unwrap();
            fs::write(dir.join("memory.current"), (used << 30).to_string()).unwrap();
        }
        let mut doc = serde_json::json!({"ram":{"total_mib":129024,"available_mib":119808}});
        limit_ram(&mut doc, root, "0::/child");
        assert!(describe_doctor(&doc).contains("110 GiB RAM (90 GiB available)"));
    }

    #[test]
    fn missing_server_dependencies_allow_benchmarks() {
        let temp = Temp::new("server-python");
        let root = fake_install(&temp, "install");
        write_exec(
            &root.join("bin/basalt"),
            r#"#!/bin/sh
if [ "$1" = --version ]; then echo v1; exit 0; fi
echo '{"ok":false,"checks":[{"id":"python","status":"fail","message":"missing pypdf"}]}'
exit 1
"#,
        );
        let report = validate_install(&root, "");
        assert!(report.valid);
        assert!(report.warnings.join(" ").contains("missing pypdf"));
    }

    #[test]
    fn busy_port_is_a_warning_but_other_doctor_failures_still_block() {
        let temp = Temp::new("port");
        let root = fake_install(&temp, "install");
        for mixed in [false, true] {
            let mut doc = serde_json::json!({"ok":false,"ram":{"total_mib":32768,"available_mib":16384},
                "checks":[{"id":"port","status":"fail","message":"8080 busy"}]});
            if mixed {
                doc["checks"].as_array_mut().unwrap().push(
                    serde_json::json!({"id":"gpu","status":"fail","message":"driver missing"}),
                );
            }
            write_exec(
                &root.join("bin/basalt"),
                &format!(
                    "#!/bin/sh\nif [ \"$1\" = --version ]; then echo v1; exit 0; fi\necho '{doc}'\nexit 1\n"
                ),
            );
            let report = validate_install(&root, "");
            assert_eq!(report.valid, !mixed);
            assert!((1..=32768).contains(&report.ram_total_mib));
            assert!(report.doctor_summary.contains("GiB RAM"));
            if mixed {
                assert!(report.errors.join(" ").contains("driver missing"));
            } else {
                assert!(report.warnings.join(" ").contains("8080 busy"));
            }
        }
    }

    #[test]
    fn release_install_uses_bundled_community_results() {
        let temp = Temp::new("release");
        let root = fake_install(&temp, "install");
        fs::remove_dir(root.join("docs/community/runs")).unwrap();
        let report = validate_install(&root, "");
        let check = failed_check(&report, "Community baselines");
        assert_eq!(check.status, CheckStatus::Ok);
        assert!(check.detail.contains("offline"));
        assert!(!root.join("docs/community/runs").exists());
    }

    #[test]
    fn validation_passes_a_complete_install() {
        let temp = Temp::new("valid");
        let root = fake_install(&temp, "install");
        let report = validate_install(&root, "");
        assert!(report.valid, "errors: {:?}", report.errors);
        assert!(report.live_ready);
        assert!(report.errors.is_empty());
        assert!(report.warnings.is_empty());
        assert_eq!(report.root, root);
        assert_eq!(report.engine_version, "v9.9.9-test");
        assert_eq!(report.python, resolve_python(&root, "").to_string_lossy());
        assert!(report.doctor_summary.contains("Test GPU"));
        assert!(report.doctor_summary.contains("driver 1.2"));
        assert!(report.doctor_summary.contains("CUDA 13.0"));
        for label in [
            "Basalt engine",
            "Optimizer",
            "Python environment",
            "Benchmark tool",
            "Device probe",
            "Community baselines",
            "Flag metadata",
            "Optimizer self-test",
            "Machine check",
        ] {
            let check = failed_check(&report, label);
            assert_eq!(check.status, CheckStatus::Ok, "{label}: {}", check.detail);
        }
        let logged = fs::read_to_string(root.join("selftest.log")).unwrap();
        let lines: Vec<&str> = logged.lines().collect();
        assert_eq!(lines.first().copied(), Some("-u"));
        assert!(
            lines
                .get(1)
                .is_some_and(|line| line.ends_with("run_optimizer.py"))
        );
        assert_eq!(lines.last().copied(), Some("--selftest"));
        assert!(report_matches(&report, root.to_str().unwrap(), ""));
        assert!(!report_matches(&report, temp.path().to_str().unwrap(), ""));
        assert!(!report_matches(&report, "", ""));
        assert!(!report_matches(
            &report,
            root.to_str().unwrap(),
            "other/python"
        ));
        assert_eq!(
            active_root(Some(&report), root.to_str().unwrap(), ""),
            Some(report.root.as_path())
        );
        assert_eq!(
            active_root(Some(&report), temp.path().to_str().unwrap(), ""),
            None
        );
        assert_eq!(active_root(Some(&report), "", ""), None);
    }

    #[test]
    fn validation_uses_and_passes_the_python_override() {
        let temp = Temp::new("python");
        let root = fake_install(&temp, "install");
        let py = temp.path().join("custom py").join("python");
        write_exec(&py, "#!/bin/sh\nexit 0\n");
        let py_string = py.to_string_lossy().into_owned();
        let report = validate_install(&root, py.to_str().unwrap());
        assert!(report.valid, "errors: {:?}", report.errors);
        assert_eq!(report.python, py_string);
        assert_eq!(
            failed_check(&report, "Optimizer self-test").status,
            CheckStatus::Ok
        );
        assert!(report_matches(&report, root.to_str().unwrap(), &py_string));
        assert!(!report_matches(&report, root.to_str().unwrap(), ""));

        let missing = validate_install(&root, "/definitely/missing/python");
        assert!(!missing.valid);
        let check = failed_check(&missing, "Python environment");
        assert_eq!(check.status, CheckStatus::Missing);
        assert!(check.detail.contains("Python override does not exist"));
    }

    #[test]
    fn validation_uses_the_builtin_optimizer_without_install_tooling() {
        let temp = Temp::new("builtin-optimizer");
        let root = fake_install(&temp, "install");
        assert!(!root.join("bin").join("basalt-optimize").exists());
        assert!(!root.join("tools").join("optimize").exists());
        let report = validate_install(&root, "");
        assert!(report.valid, "errors: {:?}", report.errors);
        assert!(report.live_ready);
        let check = failed_check(&report, "Optimizer");
        assert_eq!(check.status, CheckStatus::Ok);
        assert_eq!(check.detail, "Built-in Forge optimizer");
        let selftest = failed_check(&report, "Optimizer self-test");
        assert_eq!(selftest.status, CheckStatus::Ok);
    }

    #[test]
    fn validation_warns_for_missing_bench_and_device_but_allows_plan_and_instant() {
        let temp = Temp::new("warnings");
        let root = fake_install(&temp, "install");
        fs::remove_file(root.join("bin").join("basalt-bench")).unwrap();
        fs::remove_file(root.join("bin").join("basalt-device")).unwrap();
        let report = validate_install(&root, "");
        assert!(report.valid, "errors: {:?}", report.errors);
        assert!(!report.live_ready);
        assert!(
            report
                .warnings
                .iter()
                .any(|warning| warning.contains("basalt-bench"))
        );
        assert!(
            report
                .warnings
                .iter()
                .any(|warning| warning.contains("basalt-device"))
        );
        assert_eq!(
            failed_check(&report, "Benchmark tool").status,
            CheckStatus::Warn
        );
        assert_eq!(
            failed_check(&report, "Device probe").status,
            CheckStatus::Warn
        );
    }

    #[test]
    fn desktop_cuda_directories_are_found_beside_engines() {
        let temp = Temp::new("cuda");
        let root = temp.path().join("Manager").join("engines").join("v1");
        fs::create_dir_all(root.join("bin")).unwrap();
        let cuda = temp
            .path()
            .join("Manager")
            .join("cuda")
            .join("13.0")
            .join("bin");
        fs::create_dir_all(&cuda).unwrap();
        fs::write(cuda.join("cublas64_12.dll"), b"").unwrap();
        let dirs = desktop_cuda_dirs(&root);
        assert!(
            dirs.iter().any(|path| crate::paths::same_path(path, &cuda)),
            "missing cuBLAS directory in {dirs:?}"
        );
    }

    #[test]
    fn validation_reports_selftest_doctor_and_version_failures_with_last_lines() {
        let temp = Temp::new("failures");
        let root = fake_install(&temp, "selftest");
        write_exec(
            &root.join(".venv").join("bin").join("python"),
            "#!/usr/bin/env bash\necho 'dropped line' >&2\necho 'middle line' >&2\necho 'selftest broken one' >&2\necho 'selftest broken two' >&2\nexit 7\n",
        );
        let report = validate_install(&root, "");
        assert!(!report.valid);
        let check = failed_check(&report, "Optimizer self-test");
        assert_eq!(check.status, CheckStatus::Failed);
        assert!(
            check.detail.contains("selftest broken two"),
            "{}",
            check.detail
        );
        assert!(check.detail.contains("middle line"));
        assert!(!check.detail.contains("dropped line"));

        let doctor_root = fake_install(&temp, "doctor");
        write_exec(
            &doctor_root.join("bin").join("basalt"),
            "#!/usr/bin/env bash\nif [ \"$1\" = \"--version\" ]; then echo v1; exit 0; fi\necho 'gpu driver missing' >&2\nexit 1\n",
        );
        let report = validate_install(&doctor_root, "");
        assert!(!report.valid);
        let check = failed_check(&report, "Machine check");
        assert_eq!(check.status, CheckStatus::Failed);
        assert!(check.detail.contains("gpu driver missing"));
        assert!(
            report
                .errors
                .iter()
                .any(|err| err.contains("basalt doctor failed"))
        );

        let version_root = fake_install(&temp, "version");
        write_exec(
            &version_root.join("bin").join("basalt"),
            "#!/usr/bin/env bash\necho 'unknown option' >&2\nexit 2\n",
        );
        let report = validate_install(&version_root, "");
        assert!(!report.valid);
        let check = failed_check(&report, "Basalt engine");
        assert_eq!(check.status, CheckStatus::Failed);
        assert!(check.detail.contains("bin/basalt --version failed"));
        assert!(check.detail.contains("unknown option"));
    }

    #[test]
    fn resume_path_checks_verify_install_model_and_python() {
        let temp = Temp::new("resume");
        let root = fake_install(&temp, "install");
        let model = root.join("models").join("Pack.basalt");
        fs::write(&model, b"pack").unwrap();
        assert!(check_resume_paths(&root, &model, "").is_ok());

        fs::remove_file(&model).unwrap();
        assert!(
            check_resume_paths(&root, &model, "")
                .unwrap_err()
                .contains("model pack no longer exists")
        );
        fs::write(&model, b"pack").unwrap();

        fs::remove_file(root.join("bin").join("basalt")).unwrap();
        assert!(
            check_resume_paths(&root, &model, "")
                .unwrap_err()
                .contains("no longer has")
        );
        write_exec(&root.join("bin").join("basalt"), "#!/bin/sh\nexit 0\n");
        assert!(check_resume_paths(&root, &model, "").is_ok());

        fs::remove_file(root.join(".venv").join("bin").join("python")).unwrap();
        assert!(
            check_resume_paths(&root, &model, "")
                .unwrap_err()
                .contains("Python is missing")
        );
        let py = temp.path().join("alt-python");
        write_exec(&py, "#!/bin/sh\nexit 0\n");
        assert!(check_resume_paths(&root, &model, py.to_str().unwrap()).is_ok());
    }
}
