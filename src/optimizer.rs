use crate::settings::write_json_atomic;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    Instant,
    Plan,
    Run,
}

impl Mode {
    pub fn label(self) -> &'static str {
        match self {
            Mode::Instant => "Instant profile",
            Mode::Plan => "Preview plan",
            Mode::Run => "Run optimizer",
        }
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Mode::Instant => "instant",
            Mode::Plan => "plan",
            Mode::Run => "run",
        }
    }
    pub fn parse(value: &str) -> Mode {
        match value {
            "instant" => Mode::Instant,
            "plan" => Mode::Plan,
            _ => Mode::Run,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Goal {
    Auto,
    Single,
    MaxContext,
    Agents,
    MultiUser,
    All,
}

impl Goal {
    pub const ALL: [Goal; 6] = [
        Goal::Auto,
        Goal::Single,
        Goal::MaxContext,
        Goal::Agents,
        Goal::MultiUser,
        Goal::All,
    ];
    pub fn value(self) -> &'static str {
        match self {
            Goal::Auto => "auto",
            Goal::Single => "single",
            Goal::MaxContext => "max-context",
            Goal::Agents => "agents",
            Goal::MultiUser => "multi-user",
            Goal::All => "all",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Goal::Auto => "Auto",
            Goal::Single => "Single stream",
            Goal::MaxContext => "Max context",
            Goal::Agents => "Multiple agents",
            Goal::MultiUser => "Multi-user",
            Goal::All => "All three",
        }
    }
    pub fn hint(self) -> &'static str {
        match self {
            Goal::Auto => "Fast replies plus a context check",
            Goal::Single => "Speed for one conversation",
            Goal::MaxContext => "Longer inputs, possibly slower",
            Goal::Agents => "Total speed across 4 streams",
            Goal::MultiUser => "Share memory across 8 streams by default",
            Goal::All => "Single, context and agents",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum KvFloor {
    Auto,
    NearLossless,
    F32,
    Fp16,
    Int8,
    Fp8,
    K8v4,
    K8v5,
    Nvfp4,
    Any,
}

impl KvFloor {
    pub const ALL: [KvFloor; 10] = [
        KvFloor::Auto,
        KvFloor::NearLossless,
        KvFloor::F32,
        KvFloor::Fp16,
        KvFloor::Int8,
        KvFloor::Fp8,
        KvFloor::K8v4,
        KvFloor::K8v5,
        KvFloor::Nvfp4,
        KvFloor::Any,
    ];
    pub fn value(self) -> &'static str {
        match self {
            KvFloor::Auto => "auto",
            KvFloor::NearLossless => "near-lossless",
            KvFloor::F32 => "f32",
            KvFloor::Fp16 => "fp16",
            KvFloor::Int8 => "int8",
            KvFloor::Fp8 => "fp8",
            KvFloor::K8v4 => "k8v4",
            KvFloor::K8v5 => "k8v5",
            KvFloor::Nvfp4 => "nvfp4",
            KvFloor::Any => "any",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            KvFloor::Auto => "Auto",
            KvFloor::NearLossless => "Near lossless",
            KvFloor::F32 => "f32",
            KvFloor::Fp16 => "fp16",
            KvFloor::Int8 => "int8",
            KvFloor::Fp8 => "fp8",
            KvFloor::K8v4 => "k8v4",
            KvFloor::K8v5 => "k8v5",
            KvFloor::Nvfp4 => "nvfp4",
            KvFloor::Any => "Any",
        }
    }
    pub fn available(self, caps: Option<&Value>, experimental: bool) -> bool {
        let Some(value) = self.exact_value() else {
            return true;
        };
        let Some(caps) = caps else {
            return self != Self::K8v5 || experimental;
        };
        let supported = caps["kv"]
            .as_array()
            .is_none_or(|items| items.is_empty() || items.iter().any(|v| v == value));
        let gated = caps["experimental"]
            .as_array()
            .is_some_and(|items| items.iter().any(|v| v == value));
        supported && (experimental || !gated)
    }

    fn exact_value(self) -> Option<&'static str> {
        match self {
            KvFloor::F32
            | KvFloor::Fp16
            | KvFloor::Int8
            | KvFloor::Fp8
            | KvFloor::K8v4
            | KvFloor::K8v5
            | KvFloor::Nvfp4 => Some(self.value()),
            KvFloor::Auto | KvFloor::NearLossless | KvFloor::Any => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Ceiling {
    Default,
    On,
    Off,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Vision {
    Dynamic,
    Off,
}

impl Vision {
    pub const ALL: [Vision; 2] = [Vision::Dynamic, Vision::Off];
    pub fn label(self) -> &'static str {
        match self {
            Vision::Dynamic => "Dynamic",
            Vision::Off => "Off",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct FormOptions {
    pub workload: String,
    pub isolate: String,
    pub mode: Mode,
    pub goal: Goal,
    pub full: bool,
    pub max_ctx: String,
    pub serve_port: String,
    pub compare_config: String,
    pub parallel: String,
    pub min_kv: KvFloor,
    pub target_tps: String,
    pub target_pp_tps: String,
    pub target_ctx: String,
    pub min_stream_tps: String,
    pub min_tgs: String,
    pub iterate: String,
    pub reps: String,
    pub levels: String,
    pub max_runs: String,
    pub timeout: String,
    pub screen: bool,
    pub confirm: bool,
    pub exhaustive: bool,
    pub reuse_measurements: bool,
    pub advanced_logging: bool,
    pub include_experimental: bool,
    pub allow_lossy: bool,
    pub no_fit_prune: bool,
    pub ceiling: Ceiling,
    pub vision: Vision,
    pub pins: String,
    pub factors: String,
}

impl Default for FormOptions {
    fn default() -> Self {
        Self {
            mode: Mode::Run,
            goal: Goal::Auto,
            full: false,
            max_ctx: "0".into(),
            serve_port: String::new(),
            compare_config: String::new(),
            parallel: "0".into(),
            min_kv: KvFloor::Auto,
            target_tps: "0".into(),
            target_pp_tps: "0".into(),
            target_ctx: "0".into(),
            min_stream_tps: "0".into(),
            min_tgs: "0".into(),
            iterate: "1".into(),
            reps: "0".into(),
            levels: "0".into(),
            max_runs: "0".into(),
            timeout: "600".into(),
            screen: false,
            confirm: false,
            exhaustive: false,
            reuse_measurements: false,
            advanced_logging: false,
            workload: String::new(),
            isolate: String::new(),
            include_experimental: false,
            allow_lossy: false,
            no_fit_prune: false,
            ceiling: Ceiling::Default,
            vision: Vision::Dynamic,
            pins: String::new(),
            factors: String::new(),
        }
    }
}

struct Numbers {
    max_ctx: u64,
    parallel: u64,
    target_tps: f64,
    target_pp_tps: f64,
    target_ctx: u64,
    min_stream_tps: f64,
    min_tgs: f64,
    iterate: u64,
    reps: u64,
    levels: u64,
    max_runs: u64,
    timeout: u64,
}

fn parse_u64_field(label: &str, raw: &str, min: u64) -> Result<u64, String> {
    let value = raw.trim();
    if value.is_empty() {
        return Err(format!("{label} needs a number."));
    }
    let number = value
        .parse::<u64>()
        .map_err(|_| format!("{label} must be a whole number of 0 or more."))?;
    if number < min {
        return Err(format!("{label} must be {min} or more."));
    }
    Ok(number)
}

fn parse_rate(label: &str, raw: &str) -> Result<f64, String> {
    let value = raw.trim();
    if value.is_empty() {
        return Ok(0.0);
    }
    let number = value
        .parse::<f64>()
        .map_err(|_| format!("{label} must be a number."))?;
    if !number.is_finite() || number < 0.0 {
        return Err(format!("{label} must be 0 or more."));
    }
    Ok(number)
}

pub fn peer_devices(pins: &str) -> Option<&str> {
    pins.lines()
        .filter_map(|s| s.split_once('='))
        .rfind(|(k, _)| k.trim() == "peer_devices")
        .map(|(_, v)| v.trim())
}

fn parse_pairs(raw: &str, kind: &str) -> Result<Vec<(String, String)>, String> {
    let mut out = Vec::new();
    for (index, line) in raw.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Some((name, value)) = line.split_once('=') else {
            return Err(format!(
                "{kind} line {} must look like NAME=VALUE.",
                index + 1
            ));
        };
        let name = name.trim();
        let value = value.trim();
        if name.is_empty() || value.is_empty() {
            return Err(format!(
                "{kind} line {} needs a name and a value.",
                index + 1
            ));
        }
        if kind == "Factor" && value.split(',').any(|part| part.trim().is_empty()) {
            return Err(format!(
                "Factor line {} has an empty value in its list.",
                index + 1
            ));
        }
        out.push((name.to_string(), value.to_string()));
    }
    Ok(out)
}

type Pairs = Vec<(String, String)>;

fn validate(opts: &FormOptions) -> Result<(Numbers, Pairs, Pairs), String> {
    if !opts.compare_config.trim().is_empty()
        && (opts.full
            || opts.mode == Mode::Instant
            || !matches!(opts.goal, Goal::Auto | Goal::Single))
    {
        return Err("To compare profiles, select Quick with Auto or Single stream and choose Preview or Run.".into());
    }
    if !opts.serve_port.trim().is_empty()
        && opts
            .serve_port
            .trim()
            .parse::<std::num::NonZeroU16>()
            .is_err()
    {
        return Err("Saved profile port must be between 1 and 65535.".into());
    }
    let pins = parse_pairs(&opts.pins, "Pin")?;
    let factors = parse_pairs(&opts.factors, "Factor")?;
    if let Some((_, devices)) = pins.iter().find(|(k, _)| k == "peer_devices") {
        let mut seen = std::collections::HashSet::new();
        if !pins.iter().any(|(k, v)| k == "gpu_topology" && v == "peer")
            || factors.iter().any(|(k, _)| k == "gpu_topology")
            || pins.iter().filter(|(k, _)| k == "peer_devices").count() != 1
            || !devices
                .split(',')
                .all(|id| id.parse::<usize>().is_ok_and(|n| seen.insert(n)))
            || seen.len() < 2
        {
            return Err(
                "Choose Peer, then select a primary GPU and at least one different peer.".into(),
            );
        }
    }
    if let Some((_, gpu)) = pins.iter().find(|(k, _)| k == "gpu_device")
        && (gpu.parse::<usize>().is_err()
            || !pins
                .iter()
                .any(|(k, v)| k == "gpu_topology" && v == "single")
            || pins.iter().any(|(k, _)| k == "gpu_share")
            || factors.iter().any(|(k, _)| k == "gpu_topology"))
    {
        return Err("Choose One card and a GPU index without share or placement overrides.".into());
    }
    if let Some(kv) = opts.min_kv.exact_value()
        && let Some((_, pinned)) = pins.iter().find(|(name, _)| name == "kv")
        && pinned != kv
    {
        return Err(format!(
            "KV format {kv} conflicts with the kv={pinned} pin. Choose the same format in both places."
        ));
    }
    let numbers = Numbers {
        max_ctx: parse_u64_field("Max context", &opts.max_ctx, 0)?,
        parallel: parse_u64_field("Parallel streams", &opts.parallel, 0)?,
        target_tps: parse_rate("Target decode rate", &opts.target_tps)?,
        target_pp_tps: parse_rate("Target prefill rate", &opts.target_pp_tps)?,
        target_ctx: parse_u64_field("Target context", &opts.target_ctx, 0)?,
        min_stream_tps: parse_rate("Minimum stream rate", &opts.min_stream_tps)?,
        min_tgs: parse_rate("Minimum decode rate", &opts.min_tgs)?,
        iterate: parse_u64_field("Iterate passes", &opts.iterate, 1)?,
        reps: parse_u64_field("Repetitions", &opts.reps, 0)?,
        levels: parse_u64_field("Levels", &opts.levels, 0)?,
        max_runs: parse_u64_field("Maximum runs", &opts.max_runs, 0)?,
        timeout: parse_u64_field("Timeout", &opts.timeout, 1)?,
    };
    if opts.mode != Mode::Instant {
        if opts.workload == "memory" && opts.no_fit_prune {
            return Err(
                "GPU headroom requires fit checks. Enable fit pruning or choose another workload."
                    .into(),
            );
        }
        if !opts.workload_allowed(&opts.workload) {
            return Err("Choose the default benchmark workload for this goal.".into());
        }
        if !opts.isolate.is_empty() {
            if opts.full
                || opts.goal == Goal::All
                || !opts.compare_config.trim().is_empty()
                || opts.exhaustive
                || opts.screen
                || opts.confirm
                || numbers.max_runs == 1
                || numbers.iterate > 1
                || numbers.levels > 0
                || !factors.is_empty()
                || numbers.target_ctx > 0
                || numbers.target_tps > 0.
                || numbers.target_pp_tps > 0.
                || numbers.min_stream_tps > 0.
            {
                return Err("Choose Quick with one goal, room for two trials and no other comparison, targets or sweep overrides.".into());
            }
            if pins.iter().any(|(k, _)| match opts.isolate.as_str() {
                "gpu" => matches!(k.as_str(), "gpu_topology" | "gpu_share"),
                "spec" => k == "spec",
                _ => false,
            }) {
                return Err(if opts.isolate == "gpu" {
                    "One GPU vs peer needs Auto GPU mode and automatic GPU shares."
                } else {
                    "Drafting on vs off needs automatic drafting. Remove spec from Expert settings."
                }
                .into());
            }
        }
    }
    if !opts.compare_config.trim().is_empty()
        && (opts.exhaustive
            || opts.screen
            || opts.confirm
            || opts.min_kv != KvFloor::Auto
            || numbers.max_runs == 1
            || numbers.iterate > 1
            || numbers.levels > 0
            || !factors.is_empty()
            || numbers.target_ctx > 0
            || numbers.target_tps > 0.
            || numbers.target_pp_tps > 0.
            || numbers.min_stream_tps > 0.)
    {
        return Err(
            "Comparison needs two trials, automatic KV floor and no sweep or target overrides."
                .into(),
        );
    }
    Ok((numbers, pins, factors))
}

pub const PRESETS: [(&str, Goal, &str); 4] = [
    ("Interactive chat", Goal::Single, "chat"),
    ("Coding agent", Goal::Agents, "coding"),
    ("Document analysis", Goal::MaxContext, "prefill"),
    ("Serving", Goal::MultiUser, "service"),
];

impl FormOptions {
    pub fn preset_selected(&self) -> bool {
        self.mode != Mode::Instant
            && PRESETS
                .iter()
                .any(|(_, goal, key)| self.goal == *goal && self.workload == *key)
    }
    pub fn apply_preset(&mut self, index: usize) {
        let (_, goal, workload) = PRESETS[index];
        if self.goal == goal && self.workload == workload {
            self.workload.clear();
            return;
        }
        self.goal = goal;
        self.workload = workload.into();
        self.isolate.clear();
        self.compare_config.clear();
    }
    pub fn streams(&self) -> bool {
        matches!(self.goal, Goal::Agents | Goal::MultiUser | Goal::All)
    }
    pub fn workload_allowed(&self, key: &str) -> bool {
        key.is_empty()
            || (self.goal != Goal::All
                && match key {
                    "coding" | "chat" | "followup" | "service" | "quality" => {
                        self.goal != Goal::MaxContext
                    }
                    "memory" | "throughput" => true,
                    _ => !self.streams(),
                })
    }
    pub fn quick_comparison(&self) -> bool {
        self.mode != Mode::Instant && !self.full && self.goal != Goal::All
    }
    pub fn saved_comparison(&self) -> bool {
        self.quick_comparison() && matches!(self.goal, Goal::Auto | Goal::Single)
    }

    // Keep edited values in the form. Only the new request receives this projection.
    pub fn for_run(&self, multi_gpu: bool, text_only: bool) -> Self {
        let mut f = self.clone();
        if !self.workload_allowed(&self.workload) {
            f.workload.clear();
        }
        if !self.quick_comparison() || (!multi_gpu && self.isolate == "gpu") {
            f.isolate.clear();
        }
        if !self.saved_comparison() || !f.isolate.is_empty() {
            f.compare_config.clear();
        }
        if !self.streams() {
            f.parallel = "0".into();
            f.min_stream_tps = "0".into();
        }
        if text_only {
            f.vision = Vision::Off;
        }
        let pool_allowed = multi_gpu && matches!(self.goal, Goal::Agents | Goal::MultiUser);
        if !pool_allowed || !f.isolate.is_empty() {
            f.pins = self
                .pins
                .lines()
                .filter(|line| {
                    !line.split_once('=').is_some_and(|(k, v)| {
                        (f.isolate == "gpu"
                            && matches!(
                                k.trim(),
                                "gpu_topology" | "gpu_share" | "gpu_device" | "peer_devices"
                            ))
                            || (f.isolate == "spec" && k.trim() == "spec")
                            || (k.trim() == "gpu_topology"
                                && ((!multi_gpu && matches!(v.trim(), "peer" | "split"))
                                    || (!pool_allowed && v.trim() == "pool")))
                            || (!multi_gpu
                                && matches!(k.trim(), "gpu_share" | "gpu_device" | "peer_devices"))
                    })
                })
                .collect::<Vec<_>>()
                .join("\n");
        }
        if self.mode == Mode::Instant {
            return Self {
                mode: Mode::Instant,
                goal: f.goal,
                max_ctx: f.max_ctx,
                parallel: f.parallel,
                serve_port: f.serve_port,
                min_kv: f.min_kv,
                vision: f.vision,
                advanced_logging: f.advanced_logging,
                pins: f.pins,
                allow_lossy: f.allow_lossy,
                include_experimental: f.include_experimental,
                no_fit_prune: f.no_fit_prune,
                ..Default::default()
            };
        }
        f
    }

    pub fn matches_run(&self, mut effective: Self) -> bool {
        if self.mode != Mode::Plan || effective.mode != Mode::Run {
            return false;
        }
        effective.mode = Mode::Plan;
        self == &effective
    }

    pub fn reserve_memory(&mut self, reserves: &crate::settings::Reserves) -> Result<(), String> {
        reserves.validate()?;
        for (name, value) in [
            ("ram_reserve_mib", &reserves.ram),
            ("vram_reserve_mib", &reserves.vram),
        ] {
            if value.trim().is_empty() {
                continue;
            }
            if self
                .pins
                .lines()
                .chain(self.factors.lines())
                .any(|s| s.split_once('=').is_some_and(|(k, _)| k.trim() == name))
            {
                return Err(format!(
                    "Clear the {name} override or leave the corresponding memory reserve blank."
                ));
            }
            if !self.pins.is_empty() {
                self.pins.push('\n');
            }
            self.pins.push_str(&format!("{name}={}", value.trim()));
        }
        Ok(())
    }
}

pub fn validate_options(opts: &FormOptions) -> Result<(), String> {
    validate(opts).map(|_| ())
}

fn push_flag(args: &mut Vec<String>, flag: &str) {
    args.push(flag.to_string());
}

fn push_value(args: &mut Vec<String>, flag: &str, value: impl ToString) {
    args.push(flag.to_string());
    args.push(value.to_string());
}

fn common_args(
    args: &mut Vec<String>,
    opts: &FormOptions,
    n: &Numbers,
    pins: &[(String, String)],
    factors: &[(String, String)],
    plan_or_run: bool,
) {
    if !opts.serve_port.trim().is_empty() {
        push_value(args, "--serve-port", opts.serve_port.trim());
    }
    if !opts.compare_config.trim().is_empty() {
        push_value(args, "--compare-config", opts.compare_config.trim());
    }
    if n.max_ctx > 0 {
        push_value(args, "--max-ctx", n.max_ctx);
    }
    if n.parallel > 0 {
        push_value(args, "--parallel", n.parallel);
    }
    if opts.min_kv != KvFloor::Auto {
        push_value(args, "--min-kv", opts.min_kv.value());
    }
    if plan_or_run {
        if !opts.workload.is_empty() {
            push_value(args, "--workload", &opts.workload);
        }
        if !opts.isolate.is_empty() {
            push_value(args, "--isolate", &opts.isolate);
        }
        if n.target_tps > 0.0 {
            push_value(args, "--target-tps", n.target_tps);
        }
        if n.target_pp_tps > 0.0 {
            push_value(args, "--target-pp-tps", n.target_pp_tps);
        }
        if n.target_ctx > 0 {
            push_value(args, "--target-ctx", n.target_ctx);
        }
        if n.min_stream_tps > 0.0 {
            push_value(args, "--min-stream-tps", n.min_stream_tps);
        }
        if n.min_tgs > 0.0 {
            push_value(args, "--min-tgs", n.min_tgs);
        }
        if n.iterate != 1 {
            push_value(args, "--iterate", n.iterate);
        }
        if n.reps > 0 {
            push_value(args, "--reps", n.reps);
        }
        if n.levels > 0 {
            push_value(args, "--levels", n.levels);
        }
        if n.max_runs > 0 {
            push_value(args, "--max-runs", n.max_runs);
        }
        if n.timeout != 600 {
            push_value(args, "--timeout", n.timeout);
        }
    }
    if opts.screen {
        push_flag(args, "--screen");
    }
    if opts.confirm {
        push_flag(args, "--confirm");
    }
    if opts.exhaustive {
        push_flag(args, "--exhaustive");
    }
    if opts.include_experimental {
        push_flag(args, "--include-experimental");
    }
    if opts.allow_lossy {
        push_flag(args, "--allow-lossy");
    }
    if opts.no_fit_prune {
        push_flag(args, "--no-fit-prune");
    }
    if opts.vision == Vision::Off {
        push_flag(args, "--no-vision");
    }
    for (name, value) in pins {
        push_value(args, "--pin", format!("{name}={value}"));
    }
    if let Some(kv) = opts.min_kv.exact_value()
        && !pins.iter().any(|(name, _)| name == "kv")
    {
        push_value(args, "--pin", format!("kv={kv}"));
    }
    for (name, value) in factors {
        push_value(args, "--factor", format!("{name}={value}"));
    }
}

pub struct RunPaths {
    pub run_dir: PathBuf,
    pub config_path: PathBuf,
    pub report_path: PathBuf,
}

pub fn make_args(
    root: &Path,
    opts: &FormOptions,
    model: &Path,
    mode: Mode,
    paths: &RunPaths,
    resume: bool,
) -> Result<Vec<String>, String> {
    let (n, pins, factors) = validate(opts)?;
    if !model.is_file() {
        return Err(format!(
            "The model pack does not exist: {}",
            model.display()
        ));
    }
    let root = crate::paths::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let model = crate::paths::canonicalize(model).unwrap_or_else(|_| model.to_path_buf());
    let mut args = Vec::new();
    push_value(&mut args, "--basalt-root", root.display());
    push_value(&mut args, "--model", model.display());
    push_flag(&mut args, "--json");
    if opts.advanced_logging {
        push_flag(&mut args, "--advanced-logging");
        push_value(&mut args, "--forge-version", env!("CARGO_PKG_VERSION"));
        if mode != Mode::Run {
            push_value(&mut args, "--out", paths.run_dir.display());
        }
    }
    match mode {
        Mode::Instant => {
            push_value(&mut args, "--instant-config", paths.config_path.display());
            push_value(&mut args, "--use-case", opts.goal.value());
            common_args(&mut args, opts, &n, &pins, &factors, false);
        }
        Mode::Plan => {
            push_flag(&mut args, "--plan-only");
            push_value(&mut args, "--use-case", opts.goal.value());
            push_flag(&mut args, if opts.full { "--full" } else { "--quick" });
            common_args(&mut args, opts, &n, &pins, &factors, true);
        }
        Mode::Run => {
            push_flag(&mut args, "--run");
            if opts.reuse_measurements {
                push_flag(&mut args, "--reuse-measurements");
            }
            if resume {
                push_value(&mut args, "--resume", paths.run_dir.display());
            } else {
                push_value(&mut args, "--out", paths.run_dir.display());
            }
            push_value(&mut args, "--config-out", paths.config_path.display());
            push_value(&mut args, "--html", paths.report_path.display());
            push_value(&mut args, "--use-case", opts.goal.value());
            push_flag(&mut args, if opts.full { "--full" } else { "--quick" });
            common_args(&mut args, opts, &n, &pins, &factors, true);
            match opts.ceiling {
                Ceiling::On => push_flag(&mut args, "--probe-ceiling"),
                Ceiling::Off => push_flag(&mut args, "--no-probe-ceiling"),
                Ceiling::Default => {}
            }
        }
    }
    Ok(args)
}

fn slug(name: &str) -> String {
    let mut out = String::new();
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-') {
            out.push(ch.to_ascii_lowercase());
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    let out = out.trim_matches('-').to_string();
    if out.is_empty() { "model".into() } else { out }
}

pub fn create_run_dir(base: &Path, model: &Path) -> Result<PathBuf, String> {
    let base = if base.is_absolute() {
        base.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(base)
    };
    fs::create_dir_all(&base).map_err(|e| format!("Could not create {}: {e}", base.display()))?;
    let base = crate::paths::canonicalize(&base).unwrap_or(base);
    let stem = model
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("model");
    let name = slug(stem);
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S").to_string();
    let first = base.join(format!("{name}-{stamp}"));
    if !first.exists() {
        fs::create_dir(&first).map_err(|e| format!("Could not create {}: {e}", first.display()))?;
        return Ok(first);
    }
    for n in 2..1000 {
        let candidate = base.join(format!("{name}-{stamp}-{n}"));
        if !candidate.exists() {
            fs::create_dir(&candidate)
                .map_err(|e| format!("Could not create {}: {e}", candidate.display()))?;
            return Ok(candidate);
        }
    }
    Err("Could not choose a new run folder.".into())
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RunRequest {
    pub id: String,
    pub root: String,
    pub model: String,
    pub mode: Mode,
    pub goal: String,
    pub options: FormOptions,
    pub args: Vec<String>,
    pub run_dir: String,
    pub config_path: String,
    pub report_path: String,
    pub python_override: String,
    pub created: String,
}

impl RunRequest {
    pub fn paths(&self) -> RunPaths {
        RunPaths {
            run_dir: PathBuf::from(&self.run_dir),
            config_path: PathBuf::from(&self.config_path),
            report_path: PathBuf::from(&self.report_path),
        }
    }
    pub fn model_path(&self) -> PathBuf {
        PathBuf::from(&self.model)
    }
    pub fn root_path(&self) -> PathBuf {
        PathBuf::from(&self.root)
    }
}

pub fn prepare_request(
    root: &Path,
    model: &Path,
    opts: &FormOptions,
    python_override: &str,
    runs_base: &Path,
) -> Result<RunRequest, String> {
    let run_dir = create_run_dir(runs_base, model)?;
    let paths = RunPaths {
        config_path: run_dir.join("basalt_config.json"),
        report_path: run_dir.join("report.html"),
        run_dir: run_dir.clone(),
    };
    let args = make_args(root, opts, model, opts.mode, &paths, false)?;
    let model_abs = crate::paths::canonicalize(model).unwrap_or_else(|_| model.to_path_buf());
    let root_abs = crate::paths::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let created = chrono::Local::now().to_rfc3339();
    let id = run_dir
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("run")
        .to_string();
    let python_stored = if python_override.trim().is_empty() {
        String::new()
    } else {
        crate::install::resolve_python(Path::new(""), python_override)
            .to_string_lossy()
            .into_owned()
    };
    let request = RunRequest {
        id,
        root: root_abs.to_string_lossy().into_owned(),
        model: model_abs.to_string_lossy().into_owned(),
        mode: opts.mode,
        goal: opts.goal.value().to_string(),
        options: opts.clone(),
        args,
        run_dir: run_dir.to_string_lossy().into_owned(),
        config_path: paths.config_path.to_string_lossy().into_owned(),
        report_path: paths.report_path.to_string_lossy().into_owned(),
        python_override: python_stored,
        created,
    };
    write_json_atomic(&run_dir.join("forge-request.json"), &request)
        .map_err(|e| format!("Could not save the run request: {e}"))?;
    Ok(request)
}

pub fn resume_args(request: &RunRequest) -> Result<Vec<String>, String> {
    let model = request.model_path();
    let paths = request.paths();
    make_args(
        &request.root_path(),
        &request.options,
        &model,
        Mode::Run,
        &paths,
        true,
    )
}

pub fn retry_flagged_args(
    request: &RunRequest,
    trial_id: Option<&str>,
) -> Result<Vec<String>, String> {
    let mut args = resume_args(request)?;
    args.push("--retry-flagged".into());
    if let Some(id) = trial_id.map(str::trim).filter(|id| !id.is_empty()) {
        push_value(&mut args, "--retry-trial", id);
    }
    Ok(args)
}

#[derive(Clone, Debug)]
pub struct LiveTrial {
    pub earlier: bool,
    pub retry: Option<String>,
    pub anomalies: bool,
    pub id: String,
    pub status: String,
    pub tg: f64,
    pub aggregate: Option<f64>,
    pub pp: f64,
    pub ctx: u64,
    pub elapsed: u64,
    pub started_at: Option<std::time::Instant>,
    pub stage: Option<String>,
    pub depths: std::collections::BTreeMap<u64, f64>,
    pub ttft_ms: Option<f64>,
    pub error: Option<String>,
}

pub fn ledger_results(path: &Path, previous_bytes: u64) -> Vec<Value> {
    use std::io::{BufRead, BufReader};
    let Ok(file) = fs::File::open(path) else {
        return Vec::new();
    };
    let mut rows = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut offset = 0;
    for line in BufReader::new(file).split(b'\n').map_while(Result::ok) {
        let earlier = offset < previous_bytes;
        offset += line.len() as u64 + 1;
        if let Ok(mut row) = serde_json::from_slice::<Value>(&line)
            && matches!(row["event"].as_str(), Some("RESULT" | "ORDERED_RESULT"))
            && let Some(id) = row["trial_id"].as_str()
            && row["status"].is_string()
            && seen.insert(id.to_owned())
        {
            row["earlier"] = Value::Bool(earlier);
            rows.push(row);
        }
    }
    rows
}

fn live_trial_from_row(row: &Value, earlier: bool) -> LiveTrial {
    LiveTrial {
        earlier,
        retry: row["retry_reason"].as_str().map(str::to_owned),
        anomalies: has_anomalies(row),
        id: row["trial_id"].as_str().unwrap_or_default().into(),
        status: row["status"].as_str().unwrap_or_default().into(),
        tg: rate_of(row, "tg_tps"),
        aggregate: row["agg_tps"].as_f64(),
        pp: rate_of(row, "pp_tps"),
        ctx: context_of(row),
        elapsed: rate_of(row, "elapsed_s") as u64,
        started_at: None,
        stage: None,
        depths: serde_json::from_value(row["pp_by_depth"].clone()).unwrap_or_default(),
        ttft_ms: ttft_ms_of(row),
        error: row["error"].as_str().map(str::to_owned),
    }
}

pub fn prior_trials(path: &Path, boundary: u64) -> Vec<LiveTrial> {
    ledger_results(path, boundary)
        .into_iter()
        .map(|row| {
            let earlier = row["earlier"] == true;
            live_trial_from_row(&row, earlier)
        })
        .collect()
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn percent_decode(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%'
            && index + 2 < bytes.len()
            && let (Some(high), Some(low)) =
                (hex_value(bytes[index + 1]), hex_value(bytes[index + 2]))
        {
            out.push(high * 16 + low);
            index += 3;
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn line_field<'a>(line: &'a str, name: &str) -> Option<&'a str> {
    let (_, raw) = line.split_once(&format!(" {name}="))?;
    Some(raw.split_whitespace().next().unwrap_or(""))
}

pub fn parse_trial_line(line: &str) -> Option<LiveTrial> {
    static RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(
        r"^\[(t\d+)\]\s+(\S+)\s+tg=([0-9]+(?:\.[0-9]+)?)\s+pp=([0-9]+(?:\.[0-9]+)?)\s+ctx=(\d+)\s+\((\d+)(?:\.\d+)?s\)(?:\s+ttft=([0-9]+(?:\.[0-9]+)?)ms)?",
    )
    .expect("trial progress expression"));
    let line = line.trim();
    let caps = re.captures(line)?;
    let prefix = line
        .split_once(" stage=")
        .map_or(line, |(prefix, _)| prefix);
    let structure = prefix
        .split_once(" · ")
        .map_or(prefix, |(prefix, _)| prefix);
    let retry = line_field(structure, "retry")
        .filter(|raw| !raw.is_empty())
        .map(percent_decode);
    let anomalies = line_field(structure, "warnings")
        .filter(|raw| !raw.is_empty())
        .and_then(|raw| serde_json::from_str::<Value>(&percent_decode(raw)).ok())
        .is_some_and(|value| match value {
            Value::Array(items) => !items.is_empty(),
            Value::Null => false,
            _ => true,
        });
    Some(LiveTrial {
        earlier: false,
        retry,
        anomalies,
        id: caps.get(1)?.as_str().to_string(),
        status: caps.get(2)?.as_str().to_string(),
        tg: caps.get(3)?.as_str().parse().ok()?,
        aggregate: line[caps.get(0)?.end()..]
            .trim_start()
            .strip_prefix("agg=")
            .and_then(|rest| rest.split_whitespace().next()?.parse::<f64>().ok())
            .filter(|v| v.is_finite() && *v > 0.0),
        pp: caps.get(4)?.as_str().parse().ok()?,
        ctx: caps.get(5)?.as_str().parse().ok()?,
        elapsed: caps.get(6)?.as_str().parse().ok()?,
        started_at: None,
        ttft_ms: caps.get(7).and_then(|m| m.as_str().parse().ok()),
        depths: line
            .split_once(" depths=")
            .and_then(|(_, raw)| serde_json::from_str(raw.split_whitespace().next()?).ok())
            .unwrap_or_default(),
        stage: line
            .split_once(" stage=")
            .map(|(_, stage)| stage.trim().to_string()),
        error: line
            .split_once(" stage=")
            .map_or(line, |(prefix, _)| prefix)
            .split_once(" · ")
            .map(|(_, reason)| reason.to_string()),
    })
}

pub fn ttft_ms_of(trial: &Value) -> Option<f64> {
    trial
        .get("ttft_ms")
        .and_then(|value| value.as_f64())
        .filter(|value| *value > 0.0)
}

pub fn ordered_use_cases<I>(keys: I) -> Vec<String>
where
    I: IntoIterator<Item = String>,
{
    let keys: Vec<String> = keys.into_iter().collect();
    let mut ordered = Vec::new();
    for standard in ["single", "max-context", "agents", "multi-user"] {
        if keys.iter().any(|key| key == standard) {
            ordered.push(standard.to_string());
        }
    }
    let mut rest = keys
        .into_iter()
        .filter(|key| {
            !matches!(
                key.as_str(),
                "single" | "max-context" | "agents" | "multi-user"
            )
        })
        .collect::<Vec<_>>();
    rest.sort();
    ordered.extend(rest);
    ordered
}

pub fn metric_key(use_case: &str) -> &'static str {
    if matches!(use_case, "agents" | "multi-user") {
        "agg_tps"
    } else {
        "tg_tps"
    }
}

#[derive(Clone, Debug, Default)]
pub struct Picks {
    pub fastest: Option<Value>,
    pub balanced: Option<Value>,
    pub max_context: Option<Value>,
}

fn value_f64(v: &Value, key: &str) -> f64 {
    v.get(key)
        .and_then(|x| x.as_f64())
        .filter(|x| x.is_finite())
        .unwrap_or(0.0)
}

fn value_u64(v: &Value, key: &str) -> u64 {
    v.get(key).and_then(|x| x.as_u64()).unwrap_or(0)
}

pub fn has_anomalies(trial: &Value) -> bool {
    match trial.get("anomalies") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(v)) => *v,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|v| v != 0.0),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
    }
}

fn config_signature(trial: &Value) -> Option<String> {
    let cfg = trial.get("config")?.as_object()?;
    let mut entries = cfg
        .iter()
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect::<Vec<_>>();
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    serde_json::to_string(&entries).ok()
}

// Legacy runs have no saved view or pick events. Use the old selection rule
// only as a display fallback so their result page still has pick cards.
pub fn select_picks(trials: &[Value], metric: &str) -> Picks {
    let ok_trials: Vec<(&Value, Option<String>)> = trials
        .iter()
        .filter(|t| {
            t.get("status").and_then(|s| s.as_str()) == Some("OK") && value_f64(t, metric) > 0.0
        })
        .map(|t| (t, config_signature(t)))
        .collect();
    let clean_configs: std::collections::HashSet<String> = ok_trials
        .iter()
        .filter(|(t, _)| !has_anomalies(t))
        .filter_map(|(_, sig)| sig.clone())
        .collect();
    let ok: Vec<&Value> = ok_trials
        .iter()
        .filter(|(t, sig)| {
            !has_anomalies(t) || sig.as_ref().is_none_or(|sig| !clean_configs.contains(sig))
        })
        .map(|(t, _)| *t)
        .collect();
    if ok.is_empty() {
        return Picks::default();
    }
    // Python max keeps the first trial on ties, Rust max_by keeps the last.
    let fastest = ok
        .iter()
        .rev()
        .max_by(|a, b| value_f64(a, metric).total_cmp(&value_f64(b, metric)))
        .map(|v| (*v).clone());
    let balanced = ok
        .iter()
        .rev()
        .filter(|t| value_u64(t, "context") >= 8192)
        .max_by(|a, b| value_f64(a, metric).total_cmp(&value_f64(b, metric)))
        .map(|v| (*v).clone())
        .or_else(|| fastest.clone());
    let max_context = ok
        .iter()
        .rev()
        .max_by(|a, b| {
            value_u64(a, "context")
                .cmp(&value_u64(b, "context"))
                .then_with(|| value_f64(a, metric).total_cmp(&value_f64(b, metric)))
        })
        .map(|v| (*v).clone());
    Picks {
        fastest,
        balanced,
        max_context,
    }
}

pub fn saved_pick(trials: &[Value], metric: &str) -> Option<(String, Value)> {
    let picks = select_picks(trials, metric);
    let fastest = picks.fastest.clone();
    let balanced = picks.balanced.clone();
    let max_context = picks.max_context.clone();
    let mut best = match (balanced, fastest) {
        (Some(b), _) => (String::from("balanced"), b),
        (None, Some(f)) => (String::from("fastest"), f),
        _ => return None,
    };
    if let Some(mc) = max_context {
        let best_rate = value_f64(&best.1, metric);
        let mc_rate = value_f64(&mc, metric);
        if mc_rate >= best_rate * 0.97 {
            best = (String::from("max_context"), mc);
        }
    }
    Some(best)
}

// Trial selection lives in the Python optimizer for new runs. Forge resolves
// persisted pick cards to trial rows and uses the legacy rule only for old runs.
pub fn picks_from_cards(cards: &Value, trials: &[Value]) -> Picks {
    let pick = |key: &str| -> Option<Value> {
        let id = cards.get(key)?.get("trial_id")?.as_str()?;
        trials
            .iter()
            .find(|trial| trial.get("trial_id").and_then(Value::as_str) == Some(id))
            .cloned()
    };
    Picks {
        fastest: pick("fastest"),
        balanced: pick("balanced"),
        max_context: pick("max_context"),
    }
}

pub fn card_warnings(cards: &Value) -> Vec<String> {
    let mut warnings = Vec::new();
    for key in ["fastest", "balanced", "max_context"] {
        let Some(items) = cards
            .get(key)
            .and_then(|entry| entry.get("warnings"))
            .and_then(Value::as_array)
        else {
            continue;
        };
        for item in items {
            if let Some(text) = item.as_str().filter(|text| !text.is_empty())
                && !warnings.iter().any(|known| known == text)
            {
                warnings.push(text.to_owned());
            }
        }
    }
    warnings
}

pub fn ledger_picks(path: &Path) -> Value {
    use std::io::{BufRead, BufReader};
    let mut picks = serde_json::Map::new();
    if let Ok(file) = fs::File::open(path) {
        for line in BufReader::new(file).split(b'\n').map_while(Result::ok) {
            if let Ok(row) = serde_json::from_slice::<Value>(&line)
                && row["event"] == "PICKS"
                && let Some(use_case) = row["use_case"].as_str()
                && row["picks"].is_object()
            {
                picks.insert(use_case.to_owned(), row["picks"].clone());
            }
        }
    }
    Value::Object(picks)
}

pub fn rate_of(trial: &Value, metric: &str) -> f64 {
    value_f64(trial, metric)
}

pub fn context_of(trial: &Value) -> u64 {
    value_u64(trial, "context")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preview_matches_effective_quick_and_full_options() {
        for full in [false, true] {
            let form = FormOptions {
                full,
                parallel: "4".into(),
                ..Default::default()
            };
            let reserves = crate::settings::Reserves {
                ram: "512".into(),
                ..Default::default()
            };
            let mut run = form.for_run(false, true);
            run.reserve_memory(&reserves).unwrap();
            let mut preview = FormOptions {
                mode: Mode::Plan,
                ..form
            }
            .for_run(false, true);
            preview.reserve_memory(&reserves).unwrap();
            assert!(preview.matches_run(run.clone()));
            run.pins.clear();
            assert!(!preview.matches_run(run));
        }
    }

    #[test]
    fn changing_goals_and_hardware_only_filters_the_new_request() {
        let mut source = FormOptions {
            goal: Goal::Agents,
            workload: "followup".into(),
            parallel: "6".into(),
            min_stream_tps: "18".into(),
            pins: "gpu_topology=pool\nkv=int8".into(),
            ..Default::default()
        };
        assert_eq!(source.for_run(true, false), source);
        source.goal = Goal::MaxContext;
        let f = source.for_run(false, true);
        assert!(f.workload.is_empty());
        assert_eq!(f.parallel, "0");
        assert_eq!(f.min_stream_tps, "0");
        assert_eq!(f.pins, "kv=int8");
        assert_eq!(f.vision, Vision::Off);
        assert!(validate_options(&f).is_ok());
        source.goal = Goal::Agents;
        assert_eq!(source.for_run(true, false), source);
        assert_eq!(source.vision, Vision::Dynamic);
        assert_eq!(source.parallel, "6");
    }

    #[test]
    fn comparisons_temporarily_release_only_the_compared_settings() {
        for mode in [Mode::Plan, Mode::Run] {
            let mut form = FormOptions {
                mode,
                goal: Goal::Agents,
                isolate: "gpu".into(),
                pins: "gpu_topology=single\ngpu_device=1\nspec=4\nkv=int8".into(),
                ..Default::default()
            };
            let original = form.pins.clone();
            let gpu = form.for_run(true, false);
            assert_eq!(gpu.pins, "spec=4\nkv=int8");
            validate_options(&gpu).unwrap();
            form.isolate = "spec".into();
            let spec = form.for_run(true, false);
            assert_eq!(spec.pins, "gpu_topology=single\ngpu_device=1\nkv=int8");
            validate_options(&spec).unwrap();
            form.isolate.clear();
            assert_eq!(form.for_run(true, false).pins, original);
            form.isolate = "gpu".into();
            form.pins = "gpu_topology=peer\ngpu_share=2,1\nkv=int8".into();
            assert_eq!(form.for_run(true, false).pins, "kv=int8");
            form.isolate = "spec".into();
            form.pins = "gpu_topology=pool\nspec=4".into();
            assert_eq!(form.for_run(true, false).pins, "gpu_topology=pool");
        }
    }

    #[test]
    fn depth_switches_suspend_hidden_comparisons_and_limits() {
        let mut f = FormOptions {
            compare_config: "test.json".into(),
            reps: "4".into(),
            max_ctx: "8192".into(),
            advanced_logging: true,
            ..Default::default()
        };
        f.full = true;
        assert!(f.for_run(true, false).compare_config.is_empty());
        f.full = false;
        f.isolate = "gpu".into();
        assert!(f.for_run(true, false).compare_config.is_empty());
        assert!(f.for_run(false, false).isolate.is_empty());
        f.mode = Mode::Instant;
        f.timeout = "invalid".into();
        let instant = f.for_run(true, false);
        assert!(validate_options(&instant).is_ok());
        assert_eq!(instant.reps, "0");
        assert!(instant.advanced_logging);
        assert_eq!(instant.max_ctx, "8192");
        assert!(instant.compare_config.is_empty() && instant.isolate.is_empty());
        f.mode = Mode::Plan;
        f.isolate.clear();
        assert_eq!(f.for_run(true, false).compare_config, "test.json");
        assert!(validate_options(&f.for_run(true, false)).is_err());
    }

    #[test]
    fn reserve_fields_use_existing_pins_and_reject_conflicts() {
        let mut f = FormOptions::default();
        f.reserve_memory(&Default::default()).unwrap();
        assert!(f.pins.is_empty());
        let mut reserves = crate::settings::Reserves {
            ram: "2048".into(),
            vram: "512".into(),
        };
        f.reserve_memory(&reserves).unwrap();
        assert_eq!(f.pins, "ram_reserve_mib=2048\nvram_reserve_mib=512");
        assert!(f.reserve_memory(&reserves).is_err());
        reserves.ram = "1\nkv=int8".into();
        assert!(reserves.validate().is_err());
    }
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
                "basalt-forge-optimizer-{name}-{}-{stamp}",
                std::process::id()
            ));
            fs::create_dir_all(&base).unwrap();
            let canonical = crate::paths::canonicalize(&base).unwrap_or(base);
            Self(canonical)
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

    fn write_model(temp: &Temp) -> PathBuf {
        let dir = temp.path().join("models with space");
        fs::create_dir_all(&dir).unwrap();
        let model = dir.join("My Model.basalt");
        fs::write(&model, b"pack").unwrap();
        model
    }

    fn run_paths(temp: &Temp) -> RunPaths {
        let run_dir = temp.path().join("run dir");
        fs::create_dir_all(&run_dir).unwrap();
        RunPaths {
            run_dir: run_dir.clone(),
            config_path: run_dir.join("basalt_config.json"),
            report_path: run_dir.join("report.html"),
        }
    }

    fn flag_value(args: &[String], flag: &str) -> Option<String> {
        args.iter()
            .position(|arg| arg == flag)
            .and_then(|index| args.get(index + 1))
            .cloned()
    }

    fn flag_values(args: &[String], flag: &str) -> Vec<String> {
        args.iter()
            .enumerate()
            .filter(|(_, arg)| arg.as_str() == flag)
            .filter_map(|(index, _)| args.get(index + 1).cloned())
            .collect()
    }

    fn path_string(path: &Path) -> String {
        crate::paths::canonicalize(path)
            .unwrap_or_else(|_| path.to_path_buf())
            .to_string_lossy()
            .into_owned()
    }

    #[test]
    fn default_run_args_match_the_plan() {
        let temp = Temp::new("default-run");
        let model = write_model(&temp);
        let paths = run_paths(&temp);
        let opts = FormOptions::default();
        let args = make_args(temp.path(), &opts, &model, Mode::Run, &paths, false).unwrap();
        assert_eq!(
            args,
            vec![
                "--basalt-root".to_string(),
                path_string(temp.path()),
                "--model".to_string(),
                path_string(&model),
                "--json".to_string(),
                "--run".to_string(),
                "--out".to_string(),
                path_string(&paths.run_dir),
                "--config-out".to_string(),
                path_string(&paths.config_path),
                "--html".to_string(),
                path_string(&paths.report_path),
                "--use-case".to_string(),
                "auto".to_string(),
                "--quick".to_string(),
            ]
        );
        assert!(!args.contains(&"--auto".to_string()));
    }

    #[test]
    fn preset_requests_match_in_preview_and_run() {
        let temp = Temp::new("presets");
        let model = write_model(&temp);
        let paths = run_paths(&temp);
        for (i, (_, goal, key)) in PRESETS.into_iter().enumerate() {
            let mut opts = FormOptions {
                isolate: "spec".into(),
                compare_config: "old".into(),
                ..Default::default()
            };
            opts.apply_preset(i);
            assert!(opts.isolate.is_empty() && opts.compare_config.is_empty());
            for mode in [Mode::Plan, Mode::Run] {
                let args = make_args(temp.path(), &opts, &model, mode, &paths, false).unwrap();
                assert_eq!(
                    flag_value(&args, "--use-case").as_deref(),
                    Some(goal.value())
                );
                assert_eq!(flag_value(&args, "--workload").as_deref(), Some(key));
            }
        }
    }

    #[test]
    fn rebenchmark_uses_validated_engine_and_new_paths() {
        let temp = Temp::new("rebenchmark");
        let model = write_model(&temp);
        let mut opts = FormOptions {
            reuse_measurements: true,
            ..Default::default()
        };
        opts.apply_preset(0);
        let mut req = prepare_request(temp.path(), &model, &opts, "", temp.path()).unwrap();
        req.args.push("--resume".into());
        let record = crate::settings::RunRecord {
            id: req.id.clone(),
            dir: req.run_dir.clone(),
            model: req.model.clone(),
            ..Default::default()
        };
        let result = crate::artifacts::ResultData {
            status: "done".into(),
            record: Some(record),
            request: Some(req.clone()),
            ..Default::default()
        };
        let root = temp.path().join("new-engine");
        std::fs::create_dir_all(&root).unwrap();
        let settings = crate::settings::Settings {
            root: path_string(&root),
            python: path_string(&model),
            ..Default::default()
        };
        let scan = crate::install::InstallReport {
            valid: true,
            live_ready: true,
            python: settings.python.clone(),
            root: root.clone(),
            ..Default::default()
        };
        assert!(crate::benchmarks::replay(&result, None, &settings).is_err());
        let (updated, pack, _, options) =
            crate::benchmarks::replay(&result, Some(&scan), &settings).unwrap();
        assert_eq!(updated, root);
        let fresh = prepare_request(&updated, &pack, &options, "", temp.path()).unwrap();
        assert_ne!(fresh.run_dir, req.run_dir);
        assert!(
            !fresh
                .args
                .iter()
                .any(|arg| matches!(arg.as_str(), "--resume" | "--reuse-measurements"))
        );
        assert_eq!(fresh.options.workload, "chat");
        assert!(crate::benchmarks::export(&result, &[]).unwrap().is_file());
    }

    #[test]
    fn workload_and_control_arguments_match_preview_and_run() {
        let temp = Temp::new("workload");
        let model = write_model(&temp);
        let paths = run_paths(&temp);
        let opts = FormOptions {
            workload: "struct".into(),
            isolate: "gpu".into(),
            ..Default::default()
        };
        for mode in [Mode::Plan, Mode::Run] {
            let args = make_args(temp.path(), &opts, &model, mode, &paths, false).unwrap();
            assert_eq!(flag_value(&args, "--workload").as_deref(), Some("struct"));
            assert_eq!(flag_value(&args, "--isolate").as_deref(), Some("gpu"));
        }
    }

    #[test]
    fn instant_and_plan_args_match_the_plan() {
        let temp = Temp::new("modes");
        let model = write_model(&temp);
        let paths = run_paths(&temp);
        let opts = FormOptions::default();

        let instant = make_args(temp.path(), &opts, &model, Mode::Instant, &paths, false).unwrap();
        assert_eq!(
            instant,
            vec![
                "--basalt-root".to_string(),
                path_string(temp.path()),
                "--model".to_string(),
                path_string(&model),
                "--json".to_string(),
                "--instant-config".to_string(),
                path_string(&paths.config_path),
                "--use-case".to_string(),
                "auto".to_string(),
            ]
        );
        assert!(!instant.contains(&"--run".to_string()));
        assert!(!instant.contains(&"--out".to_string()));
        assert!(!instant.contains(&"--plan-only".to_string()));
        assert!(!instant.contains(&"--html".to_string()));
        assert!(!instant.contains(&"--quick".to_string()));

        let plan = make_args(temp.path(), &opts, &model, Mode::Plan, &paths, false).unwrap();
        assert!(!plan.contains(&"--reuse-measurements".to_string()));
        assert_eq!(
            plan,
            vec![
                "--basalt-root".to_string(),
                path_string(temp.path()),
                "--model".to_string(),
                path_string(&model),
                "--json".to_string(),
                "--plan-only".to_string(),
                "--use-case".to_string(),
                "auto".to_string(),
                "--quick".to_string(),
            ]
        );
        assert!(!plan.contains(&"--run".to_string()));
        assert!(!plan.contains(&"--out".to_string()));
        assert!(!plan.contains(&"--instant-config".to_string()));
    }

    #[test]
    fn all_modes_and_goals_use_use_case_and_never_auto_flag() {
        let temp = Temp::new("goals");
        let model = write_model(&temp);
        let paths = run_paths(&temp);
        for mode in [Mode::Instant, Mode::Plan, Mode::Run] {
            for goal in Goal::ALL {
                let opts = FormOptions {
                    mode,
                    goal,
                    ..Default::default()
                };
                let args = make_args(temp.path(), &opts, &model, mode, &paths, false).unwrap();
                assert_eq!(
                    flag_value(&args, "--use-case").as_deref(),
                    Some(goal.value()),
                    "{mode:?} {goal:?}"
                );
                assert!(!args.contains(&"--auto".to_string()), "{mode:?} {goal:?}");
                match mode {
                    Mode::Instant => {
                        assert_eq!(
                            flag_value(&args, "--instant-config").as_deref(),
                            Some(path_string(&paths.config_path).as_str())
                        );
                        assert!(!args.contains(&"--run".to_string()));
                        assert!(!args.contains(&"--plan-only".to_string()));
                    }
                    Mode::Plan => {
                        assert!(args.contains(&"--plan-only".to_string()));
                        assert!(!args.contains(&"--run".to_string()));
                        assert!(!args.contains(&"--instant-config".to_string()));
                    }
                    Mode::Run => {
                        assert!(args.contains(&"--run".to_string()));
                        assert!(!args.contains(&"--plan-only".to_string()));
                        assert!(!args.contains(&"--instant-config".to_string()));
                    }
                }
            }
        }
    }

    #[test]
    fn quick_and_full_depth_flags_apply_to_plan_and_run_only() {
        let temp = Temp::new("depth");
        let model = write_model(&temp);
        let paths = run_paths(&temp);
        for mode in [Mode::Plan, Mode::Run] {
            let quick = FormOptions {
                mode,
                full: false,
                ..Default::default()
            };
            let args = make_args(temp.path(), &quick, &model, mode, &paths, false).unwrap();
            assert!(args.contains(&"--quick".to_string()), "{mode:?}");
            assert!(!args.contains(&"--full".to_string()), "{mode:?}");
            assert!(!args.contains(&"--auto".to_string()), "{mode:?}");

            let full = FormOptions {
                mode,
                full: true,
                ..Default::default()
            };
            let args = make_args(temp.path(), &full, &model, mode, &paths, false).unwrap();
            assert!(args.contains(&"--full".to_string()), "{mode:?}");
            assert!(!args.contains(&"--quick".to_string()), "{mode:?}");
            assert!(!args.contains(&"--auto".to_string()), "{mode:?}");
        }
        let instant = make_args(
            temp.path(),
            &FormOptions {
                mode: Mode::Instant,
                full: true,
                ..Default::default()
            },
            &model,
            Mode::Instant,
            &paths,
            false,
        )
        .unwrap();
        assert!(!instant.contains(&"--quick".to_string()));
        assert!(!instant.contains(&"--full".to_string()));
    }

    #[test]
    fn kv_choices_follow_the_probed_engine() {
        let caps = serde_json::json!({"kv":["int8","k8v5"],"experimental":["k8v5"]});
        assert!(KvFloor::Auto.available(Some(&caps), false));
        assert!(KvFloor::Int8.available(Some(&caps), false));
        assert!(!KvFloor::Fp16.available(Some(&caps), true));
        assert!(!KvFloor::K8v5.available(Some(&caps), false));
        assert!(KvFloor::K8v5.available(Some(&caps), true));
    }

    #[test]
    fn explicit_kv_formats_are_pinned_and_categories_are_not() {
        let temp = Temp::new("kv");
        let model = write_model(&temp);
        let paths = run_paths(&temp);
        for kv in KvFloor::ALL {
            let opts = FormOptions {
                min_kv: kv,
                ..Default::default()
            };
            let args = make_args(temp.path(), &opts, &model, Mode::Run, &paths, false).unwrap();
            let expected = if kv == KvFloor::Auto {
                None
            } else {
                Some(kv.value().to_string())
            };
            assert_eq!(flag_value(&args, "--min-kv"), expected, "{kv:?}");
            assert_eq!(
                flag_values(&args, "--pin"),
                kv.exact_value()
                    .map(|value| vec![format!("kv={value}")])
                    .unwrap_or_default(),
                "{kv:?}"
            );
        }
    }

    #[test]
    fn vision_off_skips_vision_for_every_mode() {
        let temp = Temp::new("vision");
        let model = write_model(&temp);
        let paths = run_paths(&temp);
        let default = FormOptions::default();
        assert_eq!(default.vision, Vision::Dynamic);
        assert_eq!(Vision::ALL.map(Vision::label), ["Dynamic", "Off"]);
        let restored: FormOptions = serde_json::from_str("{}").unwrap();
        assert_eq!(restored.vision, Vision::Dynamic);
        let mut opts = FormOptions {
            vision: Vision::Off,
            ..Default::default()
        };
        for mode in [Mode::Instant, Mode::Plan, Mode::Run] {
            opts.mode = mode;
            let args = make_args(temp.path(), &opts, &model, mode, &paths, false).unwrap();
            assert!(args.contains(&"--no-vision".to_string()), "{mode:?}");
        }
        opts.mode = Mode::Run;
        opts.vision = Vision::Dynamic;
        let args = make_args(temp.path(), &opts, &model, Mode::Run, &paths, false).unwrap();
        assert!(!args.contains(&"--no-vision".to_string()));
    }

    #[test]
    fn selected_kv_rejects_conflicting_advanced_pin() {
        let opts = FormOptions {
            min_kv: KvFloor::Int8,
            pins: "kv=fp16".into(),
            ..Default::default()
        };
        assert!(validate_options(&opts).unwrap_err().contains("conflicts"));
    }

    #[test]
    fn run_defaults_omit_every_optional_advanced_flag() {
        let temp = Temp::new("advanced-defaults");
        let model = write_model(&temp);
        let paths = run_paths(&temp);
        let args = make_args(
            temp.path(),
            &FormOptions::default(),
            &model,
            Mode::Run,
            &paths,
            false,
        )
        .unwrap();
        for skipped in [
            "--max-ctx",
            "--parallel",
            "--min-kv",
            "--target-tps",
            "--target-pp-tps",
            "--target-ctx",
            "--min-stream-tps",
            "--min-tgs",
            "--iterate",
            "--reps",
            "--levels",
            "--max-runs",
            "--timeout",
            "--screen",
            "--confirm",
            "--probe-ceiling",
            "--no-probe-ceiling",
            "--reuse-measurements",
            "--exhaustive",
            "--include-experimental",
            "--allow-lossy",
            "--no-fit-prune",
            "--no-vision",
            "--pin",
            "--factor",
        ] {
            assert!(!args.contains(&skipped.to_string()), "unexpected {skipped}");
        }
    }

    #[test]
    fn every_checkbox_maps_to_its_flag_in_run_mode() {
        let temp = Temp::new("checkboxes");
        let model = write_model(&temp);
        let paths = run_paths(&temp);
        type CheckboxCase = (&'static str, fn(&mut FormOptions));
        let cases: [CheckboxCase; 8] = [
            ("--advanced-logging", |opts| opts.advanced_logging = true),
            ("--screen", |opts| opts.screen = true),
            ("--confirm", |opts| opts.confirm = true),
            ("--exhaustive", |opts| opts.exhaustive = true),
            ("--reuse-measurements", |opts| {
                opts.reuse_measurements = true
            }),
            ("--include-experimental", |opts| {
                opts.include_experimental = true;
            }),
            ("--allow-lossy", |opts| opts.allow_lossy = true),
            ("--no-fit-prune", |opts| opts.no_fit_prune = true),
        ];
        for (expected, set) in cases {
            let mut opts = FormOptions::default();
            set(&mut opts);
            let args = make_args(temp.path(), &opts, &model, Mode::Run, &paths, false).unwrap();
            assert!(args.contains(&expected.to_string()), "missing {expected}");
            for (other, _) in cases {
                if other != expected {
                    assert!(!args.contains(&other.to_string()), "unexpected {other}");
                }
            }
            assert!(!args.contains(&"--probe-ceiling".to_string()));
            assert!(!args.contains(&"--no-probe-ceiling".to_string()));
        }
    }

    #[test]
    fn quick_comparison_passes_profile_in_preview_and_run() {
        let temp = Temp::new("compare");
        let model = write_model(&temp);
        let paths = run_paths(&temp);
        let mut opts = FormOptions {
            compare_config: "saved single.json".into(),
            ..FormOptions::default()
        };
        for mode in [Mode::Plan, Mode::Run] {
            opts.mode = mode;
            let args = make_args(temp.path(), &opts, &model, mode, &paths, false).unwrap();
            assert!(
                args.windows(2)
                    .any(|p| p == ["--compare-config", "saved single.json"])
            );
            assert!(args.contains(&"--quick".to_string()));
        }
        opts.full = true;
        assert!(validate(&opts).is_err());
    }

    #[test]
    fn advanced_options_map_in_plan_and_instant_modes() {
        let temp = Temp::new("advanced-modes");
        let model = write_model(&temp);
        let paths = run_paths(&temp);
        let opts = FormOptions {
            mode: Mode::Plan,
            goal: Goal::MultiUser,
            full: true,
            max_ctx: "65536".into(),
            serve_port: "8091".into(),
            compare_config: String::new(),
            parallel: "4".into(),
            min_kv: KvFloor::Fp16,
            target_tps: "90.5".into(),
            target_pp_tps: "4000".into(),
            target_ctx: "131072".into(),
            min_stream_tps: "12.5".into(),
            min_tgs: "50.25".into(),
            iterate: "3".into(),
            reps: "2".into(),
            levels: "5".into(),
            max_runs: "40".into(),
            timeout: "900".into(),
            screen: true,
            confirm: true,
            exhaustive: true,
            reuse_measurements: true,
            advanced_logging: true,
            workload: String::new(),
            isolate: String::new(),
            include_experimental: true,
            allow_lossy: true,
            no_fit_prune: true,
            ceiling: Ceiling::Off,
            vision: Vision::Off,
            pins: "kv=fp16".into(),
            factors: "spec=6,10".into(),
        };
        let plan = make_args(temp.path(), &opts, &model, Mode::Plan, &paths, false).unwrap();
        assert!(!plan.contains(&"--reuse-measurements".to_string()));
        assert!(plan.contains(&"--advanced-logging".to_string()));
        for (flag, value) in [
            ("--serve-port", "8091"),
            ("--max-ctx", "65536"),
            ("--parallel", "4"),
            ("--min-kv", "fp16"),
            ("--target-tps", "90.5"),
            ("--target-pp-tps", "4000"),
            ("--target-ctx", "131072"),
            ("--min-stream-tps", "12.5"),
            ("--min-tgs", "50.25"),
            ("--iterate", "3"),
            ("--reps", "2"),
            ("--levels", "5"),
            ("--max-runs", "40"),
            ("--timeout", "900"),
            ("--pin", "kv=fp16"),
            ("--factor", "spec=6,10"),
        ] {
            assert_eq!(flag_value(&plan, flag).as_deref(), Some(value), "{flag}");
        }
        for flag in [
            "--full",
            "--screen",
            "--confirm",
            "--exhaustive",
            "--include-experimental",
            "--allow-lossy",
            "--no-fit-prune",
            "--no-vision",
        ] {
            assert!(plan.contains(&flag.to_string()), "missing {flag}");
        }
        assert!(!plan.contains(&"--quick".to_string()));
        assert!(!plan.contains(&"--probe-ceiling".to_string()));
        assert!(!plan.contains(&"--no-probe-ceiling".to_string()));

        let instant_opts = FormOptions {
            mode: Mode::Instant,
            ..opts.clone()
        };
        let instant = make_args(
            temp.path(),
            &instant_opts,
            &model,
            Mode::Instant,
            &paths,
            false,
        )
        .unwrap();
        assert!(!instant.contains(&"--reuse-measurements".to_string()));
        for (flag, value) in [
            ("--max-ctx", "65536"),
            ("--parallel", "4"),
            ("--min-kv", "fp16"),
            ("--pin", "kv=fp16"),
            ("--factor", "spec=6,10"),
        ] {
            assert_eq!(flag_value(&instant, flag).as_deref(), Some(value), "{flag}");
        }
        for flag in [
            "--include-experimental",
            "--allow-lossy",
            "--no-fit-prune",
            "--no-vision",
            "--screen",
            "--confirm",
            "--exhaustive",
        ] {
            assert!(instant.contains(&flag.to_string()), "missing {flag}");
        }
        for skipped in [
            "--quick",
            "--full",
            "--target-tps",
            "--target-pp-tps",
            "--target-ctx",
            "--min-stream-tps",
            "--min-tgs",
            "--iterate",
            "--reps",
            "--levels",
            "--max-runs",
            "--timeout",
            "--probe-ceiling",
            "--no-probe-ceiling",
        ] {
            assert!(
                !instant.contains(&skipped.to_string()),
                "unexpected {skipped}"
            );
        }
    }

    #[test]
    fn full_depth_and_advanced_options_build_expected_flags() {
        let temp = Temp::new("advanced");
        let model = write_model(&temp);
        let paths = run_paths(&temp);
        let mut opts = FormOptions {
            mode: Mode::Run,
            goal: Goal::Agents,
            full: true,
            max_ctx: "65536".into(),
            serve_port: String::new(),
            compare_config: String::new(),
            parallel: "4".into(),
            min_kv: KvFloor::Int8,
            target_tps: "90.5".into(),
            target_pp_tps: "4000".into(),
            target_ctx: "131072".into(),
            min_stream_tps: "12.5".into(),
            min_tgs: "50.25".into(),
            iterate: "3".into(),
            reps: "2".into(),
            levels: "5".into(),
            max_runs: "40".into(),
            timeout: "900".into(),
            screen: true,
            confirm: true,
            exhaustive: true,
            reuse_measurements: true,
            advanced_logging: false,
            workload: String::new(),
            isolate: String::new(),
            include_experimental: true,
            allow_lossy: true,
            no_fit_prune: true,
            ceiling: Ceiling::On,
            vision: Vision::Dynamic,
            pins: "kv=int8\n\n  spec = 16  \n".into(),
            factors: "kv=fp16,int8\nspec=6,10,16\n".into(),
        };
        let args = make_args(temp.path(), &opts, &model, Mode::Run, &paths, false).unwrap();
        assert!(args.contains(&"--full".to_string()));
        assert!(!args.contains(&"--quick".to_string()));
        assert_eq!(flag_value(&args, "--use-case").as_deref(), Some("agents"));
        assert_eq!(flag_value(&args, "--max-ctx").as_deref(), Some("65536"));
        assert_eq!(flag_value(&args, "--parallel").as_deref(), Some("4"));
        assert_eq!(flag_value(&args, "--min-kv").as_deref(), Some("int8"));
        assert_eq!(flag_value(&args, "--target-tps").as_deref(), Some("90.5"));
        assert_eq!(
            flag_value(&args, "--target-pp-tps").as_deref(),
            Some("4000")
        );
        assert_eq!(flag_value(&args, "--target-ctx").as_deref(), Some("131072"));
        assert_eq!(
            flag_value(&args, "--min-stream-tps").as_deref(),
            Some("12.5")
        );
        assert_eq!(flag_value(&args, "--min-tgs").as_deref(), Some("50.25"));
        assert_eq!(flag_value(&args, "--iterate").as_deref(), Some("3"));
        assert_eq!(flag_value(&args, "--reps").as_deref(), Some("2"));
        assert_eq!(flag_value(&args, "--levels").as_deref(), Some("5"));
        assert_eq!(flag_value(&args, "--max-runs").as_deref(), Some("40"));
        assert_eq!(flag_value(&args, "--timeout").as_deref(), Some("900"));
        for flag in [
            "--screen",
            "--confirm",
            "--exhaustive",
            "--include-experimental",
            "--allow-lossy",
            "--no-fit-prune",
            "--probe-ceiling",
        ] {
            assert!(args.contains(&flag.to_string()), "missing {flag}");
        }
        assert!(!args.contains(&"--no-probe-ceiling".to_string()));
        assert!(!args.contains(&"--no-vision".to_string()));
        assert_eq!(
            flag_values(&args, "--pin"),
            vec!["kv=int8".to_string(), "spec=16".to_string()]
        );
        assert_eq!(
            flag_values(&args, "--factor"),
            vec!["kv=fp16,int8".to_string(), "spec=6,10,16".to_string()]
        );

        opts.ceiling = Ceiling::Off;
        let args = make_args(temp.path(), &opts, &model, Mode::Run, &paths, false).unwrap();
        assert!(args.contains(&"--no-probe-ceiling".to_string()));
        assert!(!args.contains(&"--probe-ceiling".to_string()));

        opts.ceiling = Ceiling::Default;
        let args = make_args(temp.path(), &opts, &model, Mode::Run, &paths, false).unwrap();
        assert!(!args.contains(&"--probe-ceiling".to_string()));
        assert!(!args.contains(&"--no-probe-ceiling".to_string()));

        opts.min_kv = KvFloor::Auto;
        opts.max_ctx = "0".into();
        opts.parallel = "0".into();
        let args = make_args(temp.path(), &opts, &model, Mode::Instant, &paths, false).unwrap();
        for skipped in [
            "--max-ctx",
            "--parallel",
            "--min-kv",
            "--target-tps",
            "--target-pp-tps",
            "--target-ctx",
            "--min-stream-tps",
            "--min-tgs",
            "--iterate",
            "--reps",
            "--levels",
            "--max-runs",
            "--timeout",
        ] {
            assert!(!args.contains(&skipped.to_string()), "unexpected {skipped}");
        }
    }

    #[test]
    fn basalt_root_and_paths_are_absolute() {
        let temp = Temp::new("paths");
        let model = write_model(&temp);
        let paths = run_paths(&temp);
        let args = make_args(
            temp.path(),
            &FormOptions::default(),
            &model,
            Mode::Run,
            &paths,
            false,
        )
        .unwrap();
        assert_eq!(args[0], "--basalt-root");
        assert_eq!(args[1], path_string(temp.path()));
        assert!(Path::new(&args[1]).is_absolute());
        assert!(!args.contains(&"--python".to_string()));
        for flag in ["--model", "--out", "--config-out", "--html"] {
            let value = flag_value(&args, flag).unwrap();
            assert!(Path::new(&value).is_absolute(), "{flag} is not absolute");
        }
    }

    #[test]
    fn validation_rejects_bad_numbers_and_pin_syntax() {
        assert!(validate_options(&FormOptions::default()).is_ok());

        let mut opts = FormOptions {
            pins: "kv int8".into(),
            ..Default::default()
        };
        assert_eq!(
            validate_options(&opts).unwrap_err(),
            "Pin line 1 must look like NAME=VALUE."
        );

        opts.pins = "kv=".into();
        assert_eq!(
            validate_options(&opts).unwrap_err(),
            "Pin line 1 needs a name and a value."
        );

        opts.pins = String::new();
        opts.factors = "kv=fp16,int8\nspec=,10".into();
        assert_eq!(
            validate_options(&opts).unwrap_err(),
            "Factor line 2 has an empty value in its list."
        );

        opts.factors = "kv=fp16,int8".into();
        opts.iterate = "0".into();
        assert_eq!(
            validate_options(&opts).unwrap_err(),
            "Iterate passes must be 1 or more."
        );

        opts.iterate = "1".into();
        opts.timeout = "0".into();
        assert_eq!(
            validate_options(&opts).unwrap_err(),
            "Timeout must be 1 or more."
        );

        opts.timeout = "600".into();
        opts.max_ctx = "abc".into();
        assert!(validate_options(&opts).unwrap_err().contains("Max context"));

        opts.max_ctx = "0".into();
        opts.target_tps = "-2".into();
        assert!(
            validate_options(&opts)
                .unwrap_err()
                .contains("Target decode rate")
        );

        opts.target_tps = "NaN".into();
        assert!(
            validate_options(&opts)
                .unwrap_err()
                .contains("Target decode rate")
        );

        opts.target_tps = "abc".into();
        assert!(
            validate_options(&opts)
                .unwrap_err()
                .contains("must be a number")
        );

        opts.target_tps = String::new();
        opts.target_pp_tps = "-1".into();
        assert!(
            validate_options(&opts)
                .unwrap_err()
                .contains("Target prefill rate")
        );

        opts.target_pp_tps = "0".into();
        opts.min_stream_tps = "-0.1".into();
        assert!(
            validate_options(&opts)
                .unwrap_err()
                .contains("Minimum stream rate")
        );

        opts.min_stream_tps = "0".into();
        opts.min_tgs = "abc".into();
        assert!(
            validate_options(&opts)
                .unwrap_err()
                .contains("Minimum decode rate")
        );

        opts.min_tgs = "0".into();
        opts.target_ctx = "-5".into();
        assert!(
            validate_options(&opts)
                .unwrap_err()
                .contains("Target context")
        );

        opts.target_ctx = "0".into();
        opts.parallel = "x".into();
        assert!(
            validate_options(&opts)
                .unwrap_err()
                .contains("Parallel streams")
        );
    }

    #[test]
    fn previous_trials_ignore_pending_and_damaged_records() {
        let temp = Temp::new("prior-ledger");
        let path = temp.path().join("trials.jsonl");
        let old = concat!(
            "{bad}\n",
            r#"{"event":"RESULT","trial_id":"t001","status":"OK","agg_tps":217.2,"context":16384,"anomalies":["Throughput varied by 40%."]}"#,
            "\n",
            r#"{"event":"RESULT","trial_id":"t004","status":"OK","agg_tps":200.0,"context":8192}"#,
            "\n",
            r#"{"event":"PENDING","trial_id":"t002"}"#,
            "\n"
        );
        fs::write(&path, old).unwrap();
        let offset = old.len() as u64;
        let trials = prior_trials(&path, offset);
        assert_eq!(trials.len(), 2);
        assert!(trials[0].earlier);
        assert!(trials[0].anomalies);
        assert_eq!(trials[0].aggregate, Some(217.2));
        assert_eq!(trials[0].ctx, 16384);
        assert!(!trials[1].anomalies);
        fs::write(
            &path,
            format!(r#"{old}{{"event":"RESULT","trial_id":"t003","status":"OK"}}"#),
        )
        .unwrap();
        let rows = ledger_results(&path, offset);
        assert_eq!(rows[0]["earlier"], true);
        assert_eq!(rows[1]["earlier"], true);
        assert_eq!(rows[2]["earlier"], false);
    }

    #[test]
    fn picks_from_cards_resolve_trial_ids_and_collect_warnings() {
        let cards = json!({
            "fastest": {"trial_id": "t1", "title": "Fastest", "warnings": ["Noisy"]},
            "balanced": {"trial_id": "t1", "title": "Balanced", "warnings": ["Noisy"]},
            "max_context": {"trial_id": "missing", "title": "Longest tested", "warnings": []}
        });
        let rows = vec![json!({"trial_id": "t1", "status": "OK", "tg_tps": 100.0})];
        let picks = picks_from_cards(&cards, &rows);
        assert_eq!(picks.fastest.unwrap()["trial_id"], "t1");
        assert_eq!(picks.balanced.unwrap()["trial_id"], "t1");
        assert!(picks.max_context.is_none());
        assert_eq!(card_warnings(&cards), vec!["Noisy".to_string()]);
    }

    #[test]
    fn ledger_picks_keep_the_latest_snapshot_per_use_case() {
        let temp = Temp::new("ledger-picks");
        let path = temp.path().join("trials.jsonl");
        let lines = [
            json!({"event": "PICKS", "use_case": "single", "picks": {"fastest": {"trial_id": "t1"}}}),
            json!({"event": "PICKS", "use_case": "agents", "picks": {"fastest": {"trial_id": "t2"}}}),
            json!({"event": "PICKS", "use_case": "single", "picks": {"fastest": {"trial_id": "t3"}}}),
        ];
        fs::write(
            &path,
            lines
                .iter()
                .map(|line| format!("{line}\n"))
                .collect::<String>(),
        )
        .unwrap();
        let picks = ledger_picks(&path);
        assert_eq!(picks["single"]["fastest"]["trial_id"], "t3");
        assert_eq!(picks["agents"]["fastest"]["trial_id"], "t2");
    }

    #[test]
    fn trial_line_parser_reads_progress_and_rejects_noise() {
        let trial = parse_trial_line("  [t001] OK tg=83.5 pp=1250.0 ctx=131072 (17s)  ")
            .expect("trial line should parse");
        assert_eq!(trial.id, "t001");
        assert_eq!(trial.status, "OK");
        assert_eq!(trial.tg, 83.5);
        assert_eq!(trial.pp, 1250.0);
        assert_eq!(trial.ctx, 131072);
        assert_eq!(trial.elapsed, 17);
        assert_eq!(trial.ttft_ms, None);

        let server = parse_trial_line("[t002] OK tg=45.0 pp=0.0 ctx=65536 (8.78s) ttft=123.4ms")
            .expect("server trial line should parse");
        assert_eq!(server.ttft_ms, Some(123.4));

        let failed = parse_trial_line("[t12] FAIL tg=0 pp=0 ctx=8192 (3s)").unwrap();
        assert_eq!(failed.id, "t12");
        assert_eq!(failed.status, "FAIL");

        let flagged = parse_trial_line(
            "[t003] OK tg=50.0 pp=0.0 ctx=16384 (4s) retry=Re-measuring%20t001%20as%20t003.%20Noisy warnings=%5B%22Throughput%20varied%20by%2040%25.%22%5D",
        )
        .unwrap();
        assert_eq!(
            flagged.retry.as_deref(),
            Some("Re-measuring t001 as t003. Noisy")
        );
        assert!(flagged.anomalies);
        let clean =
            parse_trial_line("[t004] OK tg=50.0 pp=0.0 ctx=16384 (4s) warnings=%5B%5D").unwrap();
        assert!(!clean.anomalies);

        assert!(parse_trial_line("probing machine").is_none());
        let counted =
            parse_trial_line("[t005] OK tg=50.0 pp=0.0 ctx=16384 (4s) warnings=2").unwrap();
        assert!(counted.anomalies && counted.error.is_none());
        assert!(parse_trial_line("[t001] OK tg=bad pp=1 ctx=1 (1s)").is_none());
        assert!(parse_trial_line("[t001] OK tg=1 pp=1 ctx=-1 (1s)").is_none());
    }

    #[test]
    fn ttft_helper_ignores_missing_and_zero_values() {
        assert_eq!(ttft_ms_of(&json!({"ttft_ms": 42.5})), Some(42.5));
        assert_eq!(ttft_ms_of(&json!({"ttft_ms": 0.0})), None);
        assert_eq!(ttft_ms_of(&json!({})), None);
    }

    #[test]
    fn legacy_picks_prefer_a_clean_remeasurement_of_the_same_config() {
        let trials = vec![
            json!({"trial_id": "flagged", "status": "OK", "tg_tps": 200.0, "context": 16384,
                   "config": {"kv": "int8"}, "anomalies": ["Throughput varied by 40%."]}),
            json!({"trial_id": "clean", "status": "OK", "tg_tps": 180.0, "context": 16384,
                   "config": {"kv": "int8"}}),
            json!({"trial_id": "other-flagged", "status": "OK", "tg_tps": 150.0, "context": 8192,
                   "config": {"kv": "fp16"}, "anomalies": ["Noisy"]}),
            json!({"trial_id": "only-flagged", "status": "OK", "tg_tps": 100.0, "context": 32768,
                   "config": {"kv": "fp8"}, "anomalies": ["Noisy"]}),
        ];
        let picks = select_picks(&trials, "tg_tps");
        assert_eq!(picks.fastest.unwrap()["trial_id"], "clean");
        assert_eq!(picks.balanced.unwrap()["trial_id"], "clean");
        assert_eq!(picks.max_context.unwrap()["trial_id"], "only-flagged");
    }

    #[test]
    fn legacy_picks_use_decode_for_single_and_aggregate_for_server_goals() {
        let trials = vec![
            json!({"trial_id": "t1", "status": "OK", "tg_tps": 100.0, "agg_tps": 1000.0, "context": 8192}),
            json!({"trial_id": "t2", "status": "OK", "tg_tps": 90.0, "agg_tps": 2000.0, "context": 131072}),
            json!({"trial_id": "t3", "status": "FAIL", "tg_tps": 500.0, "agg_tps": 5000.0, "context": 200000}),
        ];
        let single = select_picks(&trials, metric_key("single"));
        assert_eq!(single.fastest.unwrap()["trial_id"], "t1");
        assert_eq!(single.balanced.unwrap()["trial_id"], "t1");
        assert_eq!(single.max_context.unwrap()["trial_id"], "t2");

        let server = select_picks(&trials, metric_key("agents"));
        assert_eq!(server.fastest.unwrap()["trial_id"], "t2");
        assert_eq!(server.balanced.unwrap()["trial_id"], "t2");
        assert_eq!(server.max_context.unwrap()["trial_id"], "t2");
        assert!(select_picks(&trials[2..], "tg_tps").fastest.is_none());

        let near = vec![
            json!({"trial_id": "fast", "status": "OK", "tg_tps": 100.0, "context": 65536}),
            json!({"trial_id": "long", "status": "OK", "tg_tps": 98.0, "context": 131072}),
        ];
        assert_eq!(saved_pick(&near, "tg_tps").unwrap().0, "max_context");
        let slow_long = vec![
            json!({"trial_id": "fast", "status": "OK", "tg_tps": 100.0, "context": 65536}),
            json!({"trial_id": "long", "status": "OK", "tg_tps": 80.0, "context": 131072}),
        ];
        assert_eq!(saved_pick(&slow_long, "tg_tps").unwrap().0, "balanced");
    }

    #[test]
    fn metrics_and_use_case_order_stay_stable() {
        assert_eq!(metric_key("single"), "tg_tps");
        assert_eq!(metric_key("max-context"), "tg_tps");
        assert_eq!(metric_key("auto"), "tg_tps");
        assert_eq!(metric_key("agents"), "agg_tps");
        assert_eq!(metric_key("multi-user"), "agg_tps");

        let ordered = ordered_use_cases(
            ["single", "agents", "max-context", "custom"]
                .into_iter()
                .map(String::from),
        );
        assert_eq!(ordered, vec!["single", "max-context", "agents", "custom"]);
    }

    #[test]
    fn create_run_dir_is_unique_and_slugged() {
        let temp = Temp::new("run-dir");
        let model = temp.path().join("My Model!.basalt");
        fs::write(&model, b"pack").unwrap();
        let first = create_run_dir(temp.path(), &model).unwrap();
        let second = create_run_dir(temp.path(), &model).unwrap();
        assert!(first.is_dir());
        assert!(second.is_dir());
        assert_ne!(first, second);
        let name = first.file_name().unwrap().to_string_lossy();
        assert!(name.starts_with("my-model-"), "unexpected name {name}");
        let second_name = second.file_name().unwrap().to_string_lossy();
        assert!(second_name.starts_with("my-model-"));
    }

    #[test]
    fn prepare_request_writes_the_request_and_resume_uses_resume_flag() {
        let temp = Temp::new("request");
        let model = write_model(&temp);
        let runs = temp.path().join("runs");
        let python = temp.path().join("py").join("python");
        fs::create_dir_all(python.parent().unwrap()).unwrap();
        fs::write(&python, b"#!/bin/sh\n").unwrap();
        let opts = FormOptions {
            mode: Mode::Run,
            goal: Goal::MaxContext,
            min_kv: KvFloor::Int8,
            pins: "kv=int8".into(),
            ..Default::default()
        };
        let request =
            prepare_request(temp.path(), &model, &opts, python.to_str().unwrap(), &runs).unwrap();
        let request_path = Path::new(&request.run_dir).join("forge-request.json");
        assert!(request_path.is_file());
        let saved: RunRequest = serde_json::from_slice(&fs::read(&request_path).unwrap()).unwrap();
        let entries = fs::read_dir(&request.run_dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect::<Vec<_>>();
        assert_eq!(entries, vec!["forge-request.json"]);
        assert_eq!(saved.id, request.id);
        assert_eq!(saved.mode, Mode::Run);
        assert_eq!(saved.goal, "max-context");
        assert_eq!(saved.args, request.args);
        assert_eq!(saved.options.min_kv, KvFloor::Int8);
        assert_eq!(saved.python_override, path_string(&python));
        assert_eq!(saved.root, path_string(temp.path()));
        assert_eq!(saved.model, path_string(&model));
        assert_eq!(
            flag_value(&saved.args, "--use-case").as_deref(),
            Some("max-context")
        );
        assert!(saved.args.contains(&"--out".to_string()));
        assert!(!saved.args.contains(&"--resume".to_string()));

        let resumed = resume_args(&saved).unwrap();
        assert!(resumed.contains(&"--run".to_string()));
        assert_eq!(
            flag_value(&resumed, "--resume").as_deref(),
            Some(request.run_dir.as_str())
        );
        assert!(!resumed.contains(&"--out".to_string()));
        assert_eq!(
            flag_value(&resumed, "--config-out").as_deref(),
            Some(request.config_path.as_str())
        );
        assert_eq!(
            flag_value(&resumed, "--html").as_deref(),
            Some(request.report_path.as_str())
        );
        assert_eq!(resumed[0], "--basalt-root");
        assert_eq!(resumed[1], path_string(temp.path()));
        assert!(!resumed.contains(&"--python".to_string()));
    }

    #[test]
    fn request_args_and_saved_request_use_plain_paths_with_spaces() {
        let temp = Temp::new("plain paths");
        let install = temp.path().join("Basalt Install");
        let model_dir = temp.path().join("Models With Space");
        fs::create_dir_all(&install).unwrap();
        fs::create_dir_all(&model_dir).unwrap();
        let model = model_dir.join("MoE Test.basalt");
        fs::write(&model, b"pack").unwrap();
        let runs = temp.path().join("Runs Output");
        let opts = FormOptions {
            mode: Mode::Run,
            goal: Goal::Agents,
            ..Default::default()
        };
        let request = prepare_request(&install, &model, &opts, "", &runs).unwrap();
        for value in [
            &request.root,
            &request.model,
            &request.run_dir,
            &request.config_path,
            &request.report_path,
        ] {
            assert!(Path::new(value).is_absolute(), "{value} is not absolute");
            assert!(!value.contains(r"\\?\"), "{value} has an extended prefix");
        }
        assert!(
            request.args.iter().all(|arg| !arg.contains(r"\\?\")),
            "args contain an extended prefix: {:?}",
            request.args
        );
        let saved =
            fs::read_to_string(Path::new(&request.run_dir).join("forge-request.json")).unwrap();
        assert!(!saved.contains(r"\\?\"), "{saved}");
        let resumed = resume_args(&request).unwrap();
        assert!(
            resumed.iter().all(|arg| !arg.contains(r"\\?\")),
            "resume args contain an extended prefix: {resumed:?}"
        );
    }

    #[test]
    fn retry_flagged_args_resume_the_same_run_and_select_a_trial() {
        let temp = Temp::new("retry-args");
        let model = write_model(&temp);
        let runs = temp.path().join("runs");
        let request = prepare_request(
            temp.path(),
            &model,
            &FormOptions {
                mode: Mode::Run,
                ..Default::default()
            },
            "",
            &runs,
        )
        .unwrap();
        let args = retry_flagged_args(&request, Some("t003")).unwrap();
        assert!(args.contains(&"--retry-flagged".to_string()));
        assert_eq!(flag_value(&args, "--retry-trial").as_deref(), Some("t003"));
        assert_eq!(
            flag_value(&args, "--resume").as_deref(),
            Some(request.run_dir.as_str())
        );
        let all = retry_flagged_args(&request, None).unwrap();
        assert!(all.contains(&"--retry-flagged".to_string()));
        assert!(flag_value(&all, "--retry-trial").is_none());
    }
}
