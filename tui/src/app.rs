//! Application state and actions: a terminal port of the desktop app's `app.rs`
//! and `state.rs`, built on the same core modules.
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::artifacts::ResultData;
use crate::install::{self, InstallReport};
use crate::models::{self, HistoryMetadata, ModelPack, PackMap};
use crate::optimizer::{self, FormOptions, LiveTrial, Mode, RunRequest};
use crate::picker::{self, Listing, PickerMode};
use crate::process::{self, ChildControl, ProcessEvent, StreamKind};
use crate::settings::{self, RunRecord, Settings};
use crate::{artifacts, builtin_optimizer, verify};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Page {
    #[default]
    Setup,
    Optimize,
    Run,
    Result,
    Runs,
    Hardware,
    Guide,
    Settings,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ResultTab {
    #[default]
    Summary,
    Performance,
    Memory,
    Trials,
    Diagnostics,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum HardwareTab {
    #[default]
    Overview,
    MultiGpu,
    Compatibility,
    LastRun,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum SettingsTab {
    #[default]
    Optimize,
    Installation,
    Folders,
    About,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Confirm {
    Run,
    Verify(bool),
    Stop,
    DiscardSettings(Page),
    DiscardAndClose,
    StopAndClose,
}

#[derive(Clone, Debug)]
pub enum Modal {
    Picker,
    Confirm(Confirm),
    DeleteRun { id: String, warning: Option<String> },
    Help,
}

#[derive(Default)]
pub struct Picker {
    pub mode: Option<PickerMode>,
    pub path_text: String,
    pub request_path: String,
    pub filter: String,
    pub listing: Option<Listing>,
    pub selected_file: Option<String>,
    pub loading: bool,
    pub error: Option<String>,
    pub serial: u64,
}

impl Picker {
    /// Only a current, successfully listed folder can be confirmed.
    pub fn confirm_path(&self) -> Option<&str> {
        let listing = self.listing.as_ref()?;
        if self.loading || self.error.is_some() || self.path_text != listing.path {
            return None;
        }
        if let Some(file) = &self.selected_file {
            return Some(file);
        }
        match self.mode? {
            PickerMode::Profile => None,
            _ => Some(&listing.path),
        }
    }

    pub fn confirm_label(&self) -> &'static str {
        match self.mode {
            Some(PickerMode::Install) if self.selected_file.is_some() => "Use this file",
            Some(PickerMode::Profile) => "Use this profile",
            _ => "Use this folder",
        }
    }
}

pub struct LogLine {
    pub err: bool,
    pub text: String,
}

pub struct ActiveRun {
    pub id: String,
    pub request: RunRequest,
    pub control: Arc<ChildControl>,
    pub started: Instant,
    pub live_trials: Vec<LiveTrial>,
    pub log: Vec<LogLine>,
    pub before_retry: Option<RunRecord>,
}

pub struct Verifying {
    pub environment: crate::checks::Environment,
    pub extended: bool,
    pub serial: u64,
    pub id: String,
    pub control: Arc<ChildControl>,
}

pub enum Resume {
    Continue,
    RetryFlagged,
    RetryTrial(String),
}

pub enum Msg {
    BenchmarkHistory(String, Vec<String>),
    Validated {
        serial: u64,
        result: Result<InstallReport, String>,
    },
    Listing {
        serial: u64,
        listing: Listing,
    },
    HistoryMetadata(PackMap),
    Models {
        serial: u64,
        key: String,
        models: Vec<ModelPack>,
        catalog: Vec<String>,
        scanned: PackMap,
    },
    Process {
        run_id: String,
        event: ProcessEvent,
    },
    Verified {
        serial: u64,
        result: Result<verify::VerifyReport, String>,
    },
}

pub struct Notice {
    pub text: String,
    pub error: bool,
    pub at: Instant,
}

pub struct App {
    pub tx: Sender<Msg>,
    pub page: Page,
    pub result_tab: ResultTab,
    pub hw_tab: HardwareTab,
    pub settings_tab: SettingsTab,
    pub modal: Option<Modal>,
    pub settings: Settings,
    pub saved_settings: Settings,
    pub report: Option<InstallReport>,
    pub install_error: Option<String>,
    pub validating: bool,
    pub bootstrapping: bool,
    validate_serial: u64,
    pub models: Vec<ModelPack>,
    models_serial: u64,
    pub models_root: String,
    pub scanning: bool,
    pub history_metadata: HistoryMetadata,
    pub recent: Vec<RunRecord>,
    pub history_notice: Option<String>,
    pub history_detail: Option<String>,
    pub history_latest: bool,
    pub history_new: Option<String>,
    pub done_run: Option<String>,
    pub form: FormOptions,
    pub reserves: settings::Reserves,
    pub active_run: Option<ActiveRun>,
    pub unseen_run: bool,
    pub result: Option<ResultData>,
    pub benchmark_history: Vec<String>,
    pub verify: Option<Verifying>,
    verify_serial: u64,
    pub placement: Option<(String, Value)>,
    pub notice: Option<Notice>,
    pub picker: Picker,

    // View state.
    pub picking_model: bool,
    pub setup_custom: bool,
    pub model_help: bool,
    pub open_sections: BTreeSet<&'static str>,
    pub check_details: bool,
    pub selected_trial: Option<String>,
    pub show_log: bool,
    pub show_details: bool,
    pub expanded: BTreeSet<usize>,
    pub history_model: Option<String>,
    pub history_offset: usize,
    pub guide_search: String,
    pub guide_tab: usize,
    pub guide_open: BTreeSet<String>,
    guide_return: Page,

    pub focus: String,
    pub cursor: usize,
    pub scroll: usize,
    /// Set when the next frame should scroll the focused widget into view.
    pub reveal: bool,
    pub quit: bool,
    /// Text waiting to be sent to the terminal clipboard.
    pub clipboard: Option<String>,
}

fn requested_placement(form: &FormOptions) -> Option<&str> {
    if form.isolate == "gpu" {
        return Some("peer");
    }
    form.pins
        .lines()
        .filter_map(|line| line.split_once('='))
        .rfind(|(k, _)| k.trim() == "gpu_topology")
        .map(|(_, v)| v.trim())
        .filter(|v| matches!(*v, "peer" | "split"))
}

impl App {
    pub fn new(tx: Sender<Msg>) -> Self {
        let (recent, history_notice) = settings::load_recent();
        Self::with_state(tx, Settings::load(), recent, history_notice)
    }

    /// Builds the app from already-loaded state, so tests do not read user data.
    pub fn with_state(
        tx: Sender<Msg>,
        settings: Settings,
        recent: Vec<RunRecord>,
        history_notice: Option<String>,
    ) -> Self {
        let form = settings.defaults.form();
        let reserves = settings.defaults.reserves.clone();
        let mut app = App {
            tx,
            page: Page::Setup,
            result_tab: ResultTab::Summary,
            hw_tab: HardwareTab::Overview,
            settings_tab: SettingsTab::Optimize,
            modal: None,
            saved_settings: settings.clone(),
            settings,
            report: None,
            install_error: None,
            validating: false,
            bootstrapping: false,
            validate_serial: 0,
            models: Vec::new(),
            models_serial: 0,
            models_root: String::new(),
            scanning: false,
            history_metadata: HistoryMetadata::default(),
            recent,
            history_notice,
            history_detail: None,
            history_latest: false,
            history_new: None,
            done_run: None,
            form,
            reserves,
            active_run: None,
            unseen_run: false,
            result: None,
            benchmark_history: Vec::new(),
            verify: None,
            verify_serial: 0,
            placement: None,
            notice: None,
            picker: Picker::default(),
            picking_model: false,
            setup_custom: false,
            model_help: false,
            open_sections: BTreeSet::new(),
            check_details: false,
            selected_trial: None,
            show_log: false,
            show_details: false,
            expanded: BTreeSet::new(),
            history_model: None,
            history_offset: 0,
            guide_search: String::new(),
            guide_tab: 0,
            guide_open: BTreeSet::new(),
            guide_return: Page::Setup,
            focus: String::new(),
            cursor: 0,
            scroll: 0,
            reveal: false,
            quit: false,
            clipboard: None,
        };
        let records = app.recent.clone();
        let tx = app.tx.clone();
        std::thread::spawn(move || {
            let metadata = models::history_metadata(&records);
            let _ = tx.send(Msg::HistoryMetadata(metadata));
        });
        if !app.settings.root.trim().is_empty() {
            app.bootstrapping = true;
            app.validate_install();
        }
        app
    }

    // ----- notices and settings -----

    pub fn notice(&mut self, text: impl Into<String>, error: bool) {
        self.notice = Some(Notice {
            text: text.into(),
            error,
            at: Instant::now(),
        });
    }

    pub fn expire_notice(&mut self) {
        if self
            .notice
            .as_ref()
            .is_some_and(|n| n.at.elapsed() > Duration::from_secs(if n.error { 20 } else { 3 }))
        {
            self.notice = None;
        }
    }

    pub fn settings_dirty(&self) -> bool {
        !self.settings.form_matches(&self.saved_settings)
    }

    fn persist_settings(&mut self) -> Result<(), String> {
        self.settings.save().map_err(|e| e.to_string())?;
        self.saved_settings = self.settings.clone();
        Ok(())
    }

    fn persist_or_warn(&mut self) {
        if let Err(e) = self.persist_settings() {
            self.notice(format!("Could not save settings: {e}"), true);
        }
    }

    /// An edited install path or Python override invalidates the last check.
    pub fn install_edited(&mut self) {
        self.validate_serial += 1;
        self.report = None;
        self.validating = false;
        self.install_error = None;
    }

    pub fn install_ready(&self) -> bool {
        self.report.as_ref().is_some_and(|r| {
            r.valid && install::report_matches(r, &self.settings.root, &self.settings.python)
        })
    }

    // ----- navigation -----

    pub fn go(&mut self, page: Page) {
        self.page = page;
        self.scroll = 0;
        self.focus.clear();
    }

    pub fn navigate(&mut self, page: Page) {
        if page == Page::Run && self.active_run.is_none() {
            return;
        }
        if self.page == Page::Settings && page != Page::Settings && self.settings_dirty() {
            self.modal = Some(Modal::Confirm(Confirm::DiscardSettings(page)));
            self.focus.clear();
            return;
        }
        if page == Page::Runs {
            if self.unseen_run {
                self.history_latest = true;
                self.history_offset = 0;
                if self.history_model.is_none() {
                    self.history_model = self.recent.first().map(|r| r.model.clone());
                }
            }
            self.unseen_run = false;
        }
        if page == Page::Guide && self.page != Page::Guide {
            self.guide_return = self.page;
        }
        self.go(page);
        if page == Page::Result
            && let Some(res) = self.result.as_mut()
        {
            res.refresh_checks(self.report.as_ref());
        }
        if page == Page::Optimize
            && !self.settings.root.is_empty()
            && self.models_root != format!("{}\n{}", self.settings.root, self.settings.models_dir)
        {
            self.discover_models();
        }
    }

    pub fn guide_back(&mut self) {
        let target = if self.guide_return == Page::Run && self.active_run.is_none() {
            Page::Result
        } else {
            self.guide_return
        };
        self.navigate(target);
    }

    pub fn open_guide(&mut self, key: &str) {
        let (tab, question) = crate::pages::guide::destination(key);
        self.navigate(Page::Guide);
        self.guide_search.clear();
        self.guide_tab = tab;
        self.guide_open.insert(question.to_owned());
        self.focus = format!("q:{question}");
        self.reveal = true;
    }

    pub fn open_modal(&mut self, modal: Modal) {
        self.modal = Some(modal);
        self.focus.clear();
    }

    pub fn close_modal(&mut self) {
        if matches!(self.modal.take(), Some(Modal::Picker)) {
            self.picker.serial += 1;
        }
        self.focus.clear();
        self.reveal = true;
    }

    pub fn request_quit(&mut self) {
        let busy = self.active_run.is_some() || self.verify.is_some();
        if busy {
            self.open_modal(Modal::Confirm(Confirm::StopAndClose));
        } else if self.settings_dirty() {
            self.open_modal(Modal::Confirm(Confirm::DiscardAndClose));
        } else {
            self.quit = true;
        }
    }

    // ----- install and models -----

    pub fn validate_install(&mut self) {
        let input = self.settings.root.trim().to_string();
        if input.is_empty() {
            self.install_error =
                Some("Choose the Basalt folder, tools folder or basalt binary.".into());
            self.report = None;
            self.validating = false;
            return;
        }
        self.validate_serial += 1;
        let serial = self.validate_serial;
        self.validating = true;
        self.install_error = None;
        self.report = None;
        let python = self.settings.python.clone();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let result =
                install::resolve_root(&input).map(|root| install::validate_install(&root, &python));
            let _ = tx.send(Msg::Validated { serial, result });
        });
    }

    pub fn submit_models_dir(&mut self) {
        if self.page != Page::Settings {
            self.persist_or_warn();
            self.discover_models();
        }
    }

    pub fn rescan_models(&mut self) {
        if !self.settings.model_path.trim().is_empty() {
            self.settings.model_path.clear();
            self.persist_or_warn();
        }
        self.discover_models();
    }

    pub fn discover_models(&mut self) {
        let root = self.settings.root.clone();
        if root.trim().is_empty() {
            return;
        }
        self.scanning = true;
        self.models_serial += 1;
        let serial = self.models_serial;
        let models_dir = self.settings.models_dir.clone();
        let last = self.settings.last_model_dir.clone();
        let report = self
            .report
            .as_ref()
            .filter(|r| r.valid && r.root == Path::new(&root))
            .cloned();
        let key = format!("{root}\n{models_dir}");
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let root_path = PathBuf::from(&root);
            let mut extra = Vec::new();
            if !models_dir.trim().is_empty() {
                extra.push(models_dir);
            } else if !last.trim().is_empty() {
                extra.push(last);
            }
            let mut found = models::discover(&root_path, &extra);
            // Scanner errors must not reach the screen as raw stderr.
            let scanned = report
                .map(|r| install::scan_metadata(&r, &mut found).unwrap_or_default())
                .unwrap_or_default();
            let catalog = models::describe(&root_path, &mut found);
            let _ = tx.send(Msg::Models {
                serial,
                key,
                models: found,
                catalog,
                scanned,
            });
        });
    }

    pub fn selected_model(&self) -> Option<ModelPack> {
        let raw = self.settings.model_path.trim();
        if raw.is_empty() {
            return None;
        }
        let path = PathBuf::from(raw);
        if !path.is_file() {
            return None;
        }
        if let Some(found) = self
            .models
            .iter()
            .find(|m| crate::paths::same_path(Path::new(&m.path), &path))
        {
            return Some(found.clone());
        }
        let meta = fs::metadata(&path).ok();
        let canonical = crate::paths::canonicalize(&path).unwrap_or(path);
        Some(ModelPack {
            has_vision: None,
            description: String::new(),
            path: canonical.to_string_lossy().into_owned(),
            name: canonical
                .file_name()
                .map(|v| v.to_string_lossy().into_owned())
                .unwrap_or_else(|| "Model".into()),
            dir: canonical
                .parent()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default(),
            size: meta.map(|m| m.len()).unwrap_or(0),
            modified: 0,
        })
    }

    pub fn select_model(&mut self, path: &str) {
        let path_buf = PathBuf::from(path);
        if !path_buf.is_file() {
            self.notice(format!("The model pack does not exist: {path}"), true);
            return;
        }
        let canonical = crate::paths::canonicalize(&path_buf).unwrap_or(path_buf);
        self.settings.model_path = canonical.to_string_lossy().into_owned();
        self.picking_model = false;
        self.settings.last_model_dir = canonical
            .parent()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        self.persist_or_warn();
        self.focus.clear();
    }

    // ----- run options -----

    pub fn has_multiple_gpus(&self) -> bool {
        // Older doctor versions may omit the list. Don't hide valid controls then.
        self.report
            .as_ref()
            .and_then(|r| r.hardware["gpus"].as_array())
            .is_none_or(|g| g.len() != 1)
    }

    pub fn placement_info(&self) -> Option<&Value> {
        let (model, modes) = self.placement.as_ref()?;
        if model != &self.settings.model_path
            || modes["root"].as_str() != Some(self.settings.root.as_str())
        {
            return None;
        }
        Some(modes)
    }

    pub fn placement_supported(&self, mode: &str) -> Option<bool> {
        self.placement_info()?[mode].as_bool()
    }

    pub fn needs_placement_preview(&self, form: &FormOptions) -> bool {
        requested_placement(form).is_some_and(|mode| self.placement_supported(mode).is_none())
    }

    pub fn run_options(&self, text_only: bool) -> Result<FormOptions, String> {
        let mut f = self.form.for_run(self.has_multiple_gpus(), text_only);
        f.reserve_memory(&self.reserves)?;
        optimizer::validate_options(&f)?;
        if let Some(mode) = requested_placement(&f)
            && self.placement_supported(mode) == Some(false)
        {
            let action = if f.isolate == "gpu" {
                "Choose No comparison"
            } else {
                "Set GPU mode to Auto"
            };
            return Err(format!(
                "Basalt cannot use {mode} for this pack. {action} or rescan Hardware."
            ));
        }
        Ok(f)
    }

    pub fn reset_options(&mut self) {
        let goal = self.form.goal;
        self.form = self.saved_settings.defaults.form();
        self.form.goal = goal;
        self.reserves = self.saved_settings.defaults.reserves.clone();
        self.notice = None;
    }

    // ----- runs -----

    pub fn preview(&mut self) {
        let mode = self.form.mode;
        self.form.mode = Mode::Plan;
        self.start_run();
        self.form.mode = mode;
    }

    pub fn request_run(&mut self) {
        self.notice = None;
        if self.active_run.is_some() {
            self.navigate(Page::Run);
            return;
        }
        if self.verify.is_some() {
            self.notice(
                "Wait for the profile check to finish before starting a run.",
                true,
            );
            return;
        }
        if !self
            .report
            .as_ref()
            .is_some_and(|r| install::report_matches(r, &self.settings.root, &self.settings.python))
        {
            self.notice(
                "Check the Basalt install in Settings before starting a run.",
                true,
            );
            return;
        }
        let Some(selected) = self.selected_model() else {
            self.notice("Choose a .basalt model pack first.", true);
            return;
        };
        match self.run_options(selected.has_vision == Some(false)) {
            Err(e) => {
                self.notice(e, true);
                return;
            }
            Ok(form) if form.mode == Mode::Run && self.needs_placement_preview(&form) => {
                self.preview();
                return;
            }
            _ => {}
        }
        if self.form.mode == Mode::Run && !self.report.as_ref().is_some_and(|r| r.live_ready) {
            self.notice(
                "Live runs need bin/basalt-bench. Add it to the Basalt install, or use Instant profile or Preview plan.",
                true,
            );
            return;
        }
        if self.form.mode == Mode::Run {
            self.open_modal(Modal::Confirm(Confirm::Run));
        } else {
            self.start_run();
        }
    }

    fn load_benchmark_history(&mut self, result: &artifacts::ResultData) {
        self.benchmark_history.clear();
        let sender = self.tx.clone();
        crate::benchmarks::load_history(result, &self.recent, move |id, rows| {
            let _ = sender.send(Msg::BenchmarkHistory(id, rows));
        });
    }

    pub fn export_markdown(&mut self) {
        let Some(result) = &self.result else { return };
        match crate::benchmarks::export(result, &self.benchmark_history) {
            Ok(path) => self.notice(format!("Saved {}", path.display()), false),
            Err(error) => self.notice(error, true),
        }
    }

    pub fn rebenchmark(&mut self) {
        if self.active_run.is_some() || self.verify.is_some() {
            return;
        }
        let Some(result) = &self.result else { return };
        match crate::benchmarks::replay(result, self.report.as_ref(), &self.settings) {
            Ok((root, model, name, opts)) => self.launch_fresh(root, model, name, opts),
            Err(error) => self.notice(error, true),
        }
    }

    pub fn start_run(&mut self) {
        if self.active_run.is_some() {
            self.navigate(Page::Run);
            return;
        }
        // Launching anything would end the check, so refuse here as well as in
        // the controls that lead here.
        if self.verify.is_some() {
            self.notice(
                "Wait for the profile check to finish before starting a run.",
                true,
            );
            return;
        }
        let Some(report) = self.report.clone() else {
            self.notice("Check the Basalt install first.", true);
            return;
        };
        if !install::report_matches(&report, &self.settings.root, &self.settings.python) {
            self.notice(
                "The Basalt install changed since it was checked. Check it again in Settings.",
                true,
            );
            return;
        }
        if self.form.mode == Mode::Run && !report.live_ready {
            self.notice("Live runs need bin/basalt-bench.", true);
            return;
        }
        let Some(model) = self.selected_model() else {
            self.notice("Choose a .basalt model pack first.", true);
            return;
        };
        let options = match self.run_options(model.has_vision == Some(false)) {
            Ok(f) => f,
            Err(e) => {
                self.notice(e, true);
                return;
            }
        };
        self.launch_fresh(report.root, PathBuf::from(model.path), model.name, options);
    }

    fn launch_fresh(
        &mut self,
        root: PathBuf,
        model: PathBuf,
        model_name: String,
        options: FormOptions,
    ) {
        let request = match optimizer::prepare_request(
            &root,
            &model,
            &options,
            &self.settings.python,
            Path::new(&self.settings.runs_dir),
        ) {
            Ok(request) => request,
            Err(e) => {
                self.notice(e, true);
                return;
            }
        };
        let record = RunRecord {
            id: request.id.clone(),
            dir: request.run_dir.clone(),
            created: request.created.clone(),
            updated: chrono::Local::now().to_rfc3339(),
            model: request.model.clone(),
            model_name,
            mode: request.mode.as_str().to_string(),
            goal: request.goal.clone(),
            status: "running".into(),
            detail: "Starting the optimizer…".into(),
            config_path: request.config_path.clone(),
            report_path: request.report_path.clone(),
            ..Default::default()
        };
        let saved = settings::upsert_recent(&mut self.recent, record);
        self.history_saved(saved);
        self.spawn_request(request, None);
    }

    fn history_saved(&mut self, saved: anyhow::Result<()>) {
        match saved {
            Ok(()) => {
                self.history_notice = None;
                self.history_detail = None;
            }
            Err(error) => {
                self.history_notice = Some(
                    "Could not save run history. Check that Forge can write its data folder; new runs may be missing after a restart."
                        .into(),
                );
                self.history_detail = Some(format!("{error:#}"));
            }
        }
    }

    fn fail_launch(&mut self, id: &str, error: String) {
        if let Some(record) = self.recent.iter_mut().find(|r| r.id == id) {
            record.status = "failed".into();
            record.detail = error.clone();
            record.updated = chrono::Local::now().to_rfc3339();
            let updated = record.clone();
            let saved = settings::upsert_recent(&mut self.recent, updated);
            self.history_saved(saved);
        }
        self.notice(format!("Could not start the optimizer. {error}"), true);
        self.go(Page::Optimize);
    }

    fn spawn_request(&mut self, request: RunRequest, before_retry: Option<RunRecord>) {
        artifacts::log_process(&request, "launch", None);
        self.history_model = Some(request.model.clone());
        self.history_offset = 0;
        let root = request.root_path();
        let (program, args) = match builtin_optimizer::ensure_extracted() {
            Ok(extracted) => {
                let script = builtin_optimizer::script_path(&extracted);
                (
                    install::resolve_python(&root, &request.python_override),
                    builtin_optimizer::python_args(&script, &request.args),
                )
            }
            Err(e) => {
                artifacts::log_process(&request, "extraction_failed", None);
                self.fail_launch(&request.id, e);
                return;
            }
        };
        let log_path = Path::new(&request.run_dir).join("forge-output.log");
        let ledger = log_path.with_file_name("trials.jsonl");
        let offset = fs::metadata(&ledger).map_or(0, |m| m.len());
        let live_trials = optimizer::prior_trials(&ledger, offset);
        let (tx, rx) = async_channel::unbounded::<ProcessEvent>();
        let control = match process::spawn_streaming(&program, &args, &root, tx, Some(log_path)) {
            Ok(control) => control,
            Err(e) => {
                artifacts::log_process(&request, "spawn_failed", None);
                self.fail_launch(&request.id, e);
                return;
            }
        };
        let app_tx = self.tx.clone();
        let run_id = request.id.clone();
        std::thread::spawn(move || {
            while let Ok(event) = rx.recv_blocking() {
                if app_tx
                    .send(Msg::Process {
                        run_id: run_id.clone(),
                        event,
                    })
                    .is_err()
                {
                    break;
                }
            }
        });
        self.result = None;
        self.selected_trial = None;
        self.reset_verify();
        self.show_log = false;
        self.active_run = Some(ActiveRun {
            before_retry,
            id: request.id.clone(),
            request,
            control,
            started: Instant::now(),
            live_trials,
            log: Vec::new(),
        });
        self.go(Page::Run);
        self.notice = None;
    }

    pub fn stop_run(&mut self) {
        let Some(active) = &self.active_run else {
            return;
        };
        active.control.stop();
        let message = match active.request.mode {
            Mode::Run => "Stopping the optimizer…",
            Mode::Plan => "Canceling preview…",
            Mode::Instant => "Canceling instant profile…",
        };
        if let Some(record) = self.recent.iter_mut().find(|r| r.id == active.id) {
            record.detail = "Stopping…".into();
            record.updated = chrono::Local::now().to_rfc3339();
        }
        let saved = settings::save_recent(&self.recent);
        self.history_saved(saved);
        self.notice(message, false);
    }

    pub fn start_stopped_run(&mut self, id: &str, resume: Resume) {
        self.notice = None;
        if self.verify.is_some() {
            self.notice(
                "Wait for the profile check to finish before resuming a run.",
                true,
            );
            return;
        }
        if self.active_run.is_some() {
            self.notice("Stop the current run before resuming another.", true);
            return;
        }
        let Some(record) = self.recent.iter().find(|r| r.id == id).cloned() else {
            self.notice("That run is no longer in the list.", true);
            return;
        };
        let Some(request) = artifacts::load_request(Path::new(&record.dir)) else {
            self.notice("The saved run request is missing.", true);
            return;
        };
        if request.id != record.id || Path::new(&request.run_dir) != Path::new(&record.dir) {
            self.notice(
                "The saved request belongs to a different run folder. Start a new run instead.",
                true,
            );
            return;
        }
        if request.mode != Mode::Run {
            self.notice(
                "Only live optimizer runs can resume or re-measure trials.",
                true,
            );
            return;
        }
        if let Err(e) = install::check_resume_paths(
            &request.root_path(),
            &request.model_path(),
            &request.python_override,
        ) {
            self.notice(e, true);
            return;
        }
        let args = match &resume {
            Resume::Continue => optimizer::resume_args(&request),
            Resume::RetryFlagged => optimizer::retry_flagged_args(&request, None),
            Resume::RetryTrial(trial) => optimizer::retry_flagged_args(&request, Some(trial)),
        };
        let args = match args {
            Ok(args) => args,
            Err(e) => {
                self.notice(e, true);
                return;
            }
        };
        let mut next = request;
        next.args = args;
        let detail = match &resume {
            Resume::Continue => "Resuming…".to_owned(),
            Resume::RetryFlagged => "Re-measuring unstable trials…".to_owned(),
            Resume::RetryTrial(trial) => format!("Re-measuring trial {trial}…"),
        };
        if let Some(slot) = self.recent.iter_mut().find(|r| r.id == id) {
            slot.status = "running".into();
            slot.detail = detail;
            slot.previous_secs = slot
                .previous_secs
                .saturating_add(slot.elapsed_secs.unwrap_or_default());
            slot.previous_ledger_bytes =
                fs::metadata(Path::new(&slot.dir).join("trials.jsonl")).map_or(0, |m| m.len());
            slot.elapsed_secs = Some(0);
            slot.updated = chrono::Local::now().to_rfc3339();
        }
        let saved = settings::save_recent(&self.recent);
        self.history_saved(saved);
        let before_retry = (!matches!(resume, Resume::Continue)).then_some(record);
        self.spawn_request(next, before_retry);
    }

    pub fn run_in_use(&self, record: &RunRecord) -> bool {
        record.status == "running"
            || self.active_run.as_ref().is_some_and(|run| {
                run.id == record.id
                    || (!record.config_path.is_empty()
                        && crate::paths::same_path(
                            Path::new(run.request.options.compare_config.trim()),
                            Path::new(&record.config_path),
                        ))
            })
            || self.verify.as_ref().is_some_and(|v| v.id == record.id)
    }

    pub fn ask_delete_run(&mut self, id: &str) {
        let Some(record) = self.recent.iter().find(|r| r.id == id) else {
            return;
        };
        if self.run_in_use(record) {
            self.notice(
                "This run is in use. Wait for it to finish before deleting it.",
                true,
            );
            return;
        }
        let warning = settings::checked_run_folder(record)
            .err()
            .map(|e| e.to_string());
        self.open_modal(Modal::DeleteRun {
            id: id.to_owned(),
            warning,
        });
    }

    pub fn delete_run(&mut self, with_files: bool) {
        let Some(Modal::DeleteRun { id, warning }) = self.modal.take() else {
            return;
        };
        self.focus.clear();
        if (with_files && warning.is_some())
            || self.recent.iter().any(|r| r.id == id && self.run_in_use(r))
        {
            self.notice("This run can no longer be deleted.", true);
            return;
        }
        if let Err(err) = settings::remove_run(&mut self.recent, &id, with_files) {
            self.notice(format!("Could not remove run. {err:#}"), true);
            return;
        }
        self.history_notice = None;
        if self
            .result
            .as_ref()
            .and_then(|r| r.record.as_ref())
            .is_some_and(|r| r.id == id)
        {
            self.result = None;
            self.selected_trial = None;
            self.reset_verify();
            if self.page == Page::Result {
                self.navigate(Page::Runs);
            }
        }
        self.notice(
            if with_files {
                "Run folder moved to Trash."
            } else {
                "Removed from history. Files kept."
            },
            false,
        );
    }

    pub fn open_record(&mut self, id: &str) {
        if self.active_run.as_ref().is_some_and(|run| run.id == id) {
            self.go(Page::Run);
            return;
        }
        let Some(record) = self.recent.iter().find(|r| r.id == id).cloned() else {
            return;
        };
        self.history_model = Some(record.model.clone());
        self.history_latest = false;
        self.unseen_run = false;
        if self.history_new.as_deref() == Some(id) {
            self.history_new = None;
        }
        if self.done_run.as_deref() == Some(id) {
            self.done_run = None;
        }
        let dir = record.dir.clone();
        let mut result = artifacts::load_result(Path::new(&dir), Some(record));
        result.refresh_checks(self.report.as_ref());
        self.result_tab = ResultTab::Summary;
        self.show_log = !matches!(result.status.as_str(), "done" | "blocked");
        self.show_details = false;
        self.selected_trial = None;
        if self
            .result
            .as_ref()
            .and_then(|r| r.record.as_ref())
            .is_none_or(|r| r.id != id)
        {
            if self.verify.is_some() {
                self.notice(
                    "Profile check stopped when you opened another result.",
                    false,
                );
            }
            self.reset_verify();
        }
        self.load_benchmark_history(&result);
        self.result = Some(result);
        self.go(Page::Result);
    }

    // ----- profile checks -----

    fn reset_verify(&mut self) {
        if let Some(verify) = self.verify.take() {
            verify.control.stop();
        }
    }

    pub fn verify_profile(&mut self, extended: bool) {
        if self.active_run.is_some() {
            self.notice("Stop the active run before checking a profile.", true);
            return;
        }
        if self.verify.is_some() {
            self.notice("A profile check is already running.", false);
            return;
        }
        let Some(res) = self.result.as_ref() else {
            self.notice("Open a result before checking a profile.", true);
            return;
        };
        let Some(config_path) = res.config_path.clone() else {
            self.notice("This result has no saved profile to check.", true);
            return;
        };
        if !config_path.is_file() {
            self.notice(
                format!(
                    "The saved profile no longer exists: {}",
                    config_path.display()
                ),
                true,
            );
            return;
        }
        let Some(request) = res.request.clone() else {
            self.notice(
                "The saved run request is missing, so the profile cannot be checked.",
                true,
            );
            return;
        };
        let current = install::active_report(
            self.report.as_ref(),
            &self.settings.root,
            &self.settings.python,
        )
        .cloned();
        let (root, python, python_override) = match &current {
            Some(report) => (
                report.root.clone(),
                PathBuf::from(&report.python),
                self.settings.python.clone(),
            ),
            None => {
                let root = request.root_path();
                let python = install::resolve_python(&root, &request.python_override);
                (root, python, request.python_override.clone())
            }
        };
        if let Err(e) = install::check_resume_paths(&root, &request.model_path(), &python_override)
        {
            self.notice(e, true);
            return;
        }
        let script = match builtin_optimizer::ensure_extracted() {
            Ok(extracted) => builtin_optimizer::verify_script_path(&extracted),
            Err(e) => {
                self.notice(
                    format!("Could not unpack the built-in profile check: {e}"),
                    true,
                );
                return;
            }
        };
        let environment = match crate::checks::Environment::capture(res, current.as_ref()) {
            Ok(env) => env,
            Err(e) => {
                self.notice(format!("Cannot verify profile. {e}"), true);
                return;
            }
        };
        let totals_cleanup: Vec<_> = verify::totals_files(&config_path, &root)
            .into_iter()
            .filter(|path| !path.exists())
            .collect();
        let (tx, rx) = async_channel::unbounded();
        let mut args = verify::verify_args(&script, &root, &config_path);
        if extended {
            args.extend(["--sustained".into(), "--quality".into()]);
        }
        if request.options.advanced_logging {
            args.extend(["--log-dir".into(), request.run_dir.clone()]);
        }
        let control = match process::spawn_streaming(&python, &args, &root, tx, None) {
            Ok(control) => control,
            Err(e) => {
                self.record_check(environment, extended, Err(e));
                return;
            }
        };
        self.verify_serial = self.verify_serial.wrapping_add(1);
        let serial = self.verify_serial;
        self.result_tab = ResultTab::Diagnostics;
        self.verify = Some(Verifying {
            environment,
            extended,
            serial,
            id: request.id,
            control,
        });
        self.notice("Checking the saved profile…", false);
        let app_tx = self.tx.clone();
        std::thread::spawn(move || {
            let mut stderr = String::new();
            let mut result = None;
            while let Ok(event) = rx.recv_blocking() {
                match event {
                    ProcessEvent::Line {
                        stream: StreamKind::Stderr,
                        text,
                    } => {
                        stderr.push_str(&text);
                        stderr.push('\n');
                    }
                    ProcessEvent::Finished { code, stdout, .. } => {
                        result = Some(verify::parse_output(&stdout, &stderr, code));
                        break;
                    }
                    _ => {}
                }
            }
            for path in &totals_cleanup {
                let _ = fs::remove_file(path);
            }
            if let Some(result) = result {
                let _ = app_tx.send(Msg::Verified { serial, result });
            }
        });
    }

    pub fn stop_verify(&mut self) {
        if let Some(verify) = &self.verify {
            verify.control.stop();
        }
    }

    fn record_check(
        &mut self,
        environment: crate::checks::Environment,
        extended: bool,
        result: Result<verify::VerifyReport, String>,
    ) {
        let Some(res) = self.result.as_mut() else {
            return;
        };
        res.refresh_checks(self.report.as_ref());
        let (report, mut error) = match result {
            Ok(report) => (Some(report), None),
            Err(error) => (None, Some(error)),
        };
        if res.checks.current.as_ref() != Some(&environment) && error.is_none() {
            error = Some("Profile or environment changed during verification. Reopen the run and check again.".into());
        }
        let check = crate::checks::Check {
            date: chrono::Local::now()
                .format("%Y-%m-%d %H:%M:%S %:z")
                .to_string(),
            environment,
            report,
            error,
        };
        let passed = check.passed(extended);
        let message = if let Some(error) = &check.error {
            format!("Profile check failed: {error}")
        } else if passed {
            "Profile check finished.".into()
        } else {
            "Check finished. Review the service targets and answer checks.".into()
        };
        if let Err(e) = res.save_check(check, extended) {
            self.notice(format!("Could not save check results. {e}"), true);
        } else {
            self.notice(message, !passed);
        }
    }

    fn finish_check(&mut self, result: Result<verify::VerifyReport, String>) {
        let Some(verify) = self.verify.take() else {
            return;
        };
        self.record_check(verify.environment, verify.extended, result);
    }

    // ----- background messages -----

    pub fn handle(&mut self, msg: Msg) {
        match msg {
            Msg::Validated { serial, result } => self.validated(serial, result),
            Msg::Listing { serial, listing } => {
                if serial != self.picker.serial {
                    return;
                }
                self.picker.loading = false;
                self.picker.selected_file = None;
                self.picker.error = listing.error.clone();
                if listing.error.is_none() && self.picker.path_text == self.picker.request_path {
                    self.picker.path_text = listing.path.clone();
                }
                self.picker.listing = Some(listing);
            }
            Msg::BenchmarkHistory(id, rows) => {
                if self
                    .result
                    .as_ref()
                    .and_then(|r| r.record.as_ref())
                    .is_some_and(|record| record.id == id)
                {
                    self.benchmark_history = rows;
                }
            }
            Msg::HistoryMetadata(packs) => {
                for (path, pack) in packs {
                    self.history_metadata.saved.entry(path).or_insert(pack);
                }
            }
            Msg::Models {
                serial,
                key,
                models,
                catalog,
                scanned,
            } => {
                if serial != self.models_serial {
                    return;
                }
                self.scanning = false;
                if key != format!("{}\n{}", self.settings.root, self.settings.models_dir) {
                    return;
                }
                self.models = models;
                self.history_metadata.catalog = catalog;
                self.history_metadata.scanned = scanned;
                self.models_root = key;
            }
            Msg::Process { run_id, event } => {
                let Some(active) = self.active_run.as_mut().filter(|r| r.id == run_id) else {
                    return;
                };
                match event {
                    ProcessEvent::Line { stream, text } => {
                        if stream == StreamKind::Stderr
                            && let Some(mut trial) = optimizer::parse_trial_line(&text)
                        {
                            if let Some(existing) =
                                active.live_trials.iter_mut().find(|t| t.id == trial.id)
                            {
                                trial.started_at = existing.started_at;
                                trial.retry = existing.retry.take().or(trial.retry);
                                trial.anomalies |= existing.anomalies;
                                *existing = trial;
                            } else {
                                if trial.status == "RUNNING" {
                                    trial.started_at = Some(Instant::now());
                                }
                                active.live_trials.push(trial);
                            }
                        }
                        active.log.push(LogLine {
                            err: stream == StreamKind::Stderr,
                            text,
                        });
                        if active.log.len() > 1400 {
                            active.log.drain(0..300);
                        }
                    }
                    ProcessEvent::Finished {
                        code,
                        cancelled,
                        stdout,
                    } => self.finish_run(code, cancelled, stdout),
                }
            }
            Msg::Verified { serial, result } => {
                // Ignore a check that was stopped or replaced by another result.
                if self.verify.as_ref().map(|v| v.serial) == Some(serial) {
                    self.finish_check(result);
                }
            }
        }
    }

    fn validated(&mut self, serial: u64, result: Result<InstallReport, String>) {
        if serial != self.validate_serial {
            return;
        }
        self.validating = false;
        self.bootstrapping = false;
        match result {
            Ok(report) => {
                self.install_error = None;
                let was_setup = self.page == Page::Setup;
                let valid = report.valid;
                let root = report.root.to_string_lossy().into_owned();
                self.report = Some(report);
                if let Some(res) = &mut self.result {
                    res.refresh_checks(self.report.as_ref());
                }
                self.placement = None;
                if !valid {
                    return;
                }
                self.settings.root = root;
                if matches!(self.page, Page::Settings | Page::Hardware) {
                    return;
                }
                self.persist_or_warn();
                if was_setup {
                    self.go(Page::Optimize);
                }
                self.discover_models();
            }
            Err(e) => {
                self.report = None;
                if let Some(res) = self.result.as_mut() {
                    res.refresh_checks(None);
                }
                self.install_error = Some(e);
            }
        }
    }

    fn finish_run(&mut self, code: Option<i32>, cancelled: bool, stdout: String) {
        let Some(active) = self.active_run.take() else {
            return;
        };
        let elapsed_secs = Some(active.started.elapsed().as_secs());
        let run_dir = PathBuf::from(&active.request.run_dir);
        let mut parsed = serde_json::from_str::<Value>(stdout.trim()).unwrap_or(Value::Null);
        if let Ok(pack) =
            serde_json::from_value::<models::PackIdentity>(parsed["pack_identity"].clone())
        {
            self.history_metadata
                .saved
                .insert(active.request.model.clone(), pack);
        }
        // Preserve GPU numbering and board identity for history opened elsewhere.
        if parsed.is_object()
            && let Some(cards) = self
                .report
                .as_ref()
                .and_then(|r| r.hardware["gpus"].as_array())
        {
            parsed["gpu_labels"] = Value::Array(
                cards
                    .iter()
                    .map(|g| Value::String(install::gpu_label(g)))
                    .collect(),
            );
        }
        if !cancelled
            && code == Some(0)
            && active.request.mode == Mode::Plan
            && active.request.root == self.settings.root
            && parsed["placement_support"].is_object()
        {
            let mut support = parsed["placement_support"].clone();
            support["capabilities"] = parsed["capabilities"].clone();
            support["root"] = Value::String(active.request.root.clone());
            self.placement = Some((active.request.model.clone(), support));
        }
        if !cancelled
            && code == Some(0)
            && parsed["retry_unchanged"] == true
            && let Some(previous) = active.before_retry
        {
            artifacts::log_process(&active.request, "retry_unchanged", code);
            self.publish_run_record(previous);
            self.notice(
                "No trials needed remeasurement. The previous result is unchanged.",
                false,
            );
            return;
        }
        let (mut status, mut detail) = if cancelled {
            let message = match active.request.mode {
                Mode::Run => "Run stopped. You can resume it from Profiles & runs.",
                Mode::Instant => "Instant profile generation canceled.",
                Mode::Plan => "Preview canceled before a plan was generated.",
            };
            ("cancelled", message.to_owned())
        } else if active.request.mode == Mode::Plan
            && parsed["mode"] == "placement-blocked"
            && let Some(reason) = parsed["blocked"].as_str()
        {
            ("blocked", reason.to_owned())
        } else if code == Some(0) {
            match artifacts::completed_output(&active.request, &parsed) {
                Ok(message) => ("done", message.to_owned()),
                Err(reason) => {
                    let detail = parsed["error"]
                        .as_str()
                        .map_or_else(|| reason.to_owned(), |e| format!("{reason} {e}"));
                    ("failed", detail)
                }
            }
        } else {
            let mut tail: Vec<&str> = active
                .log
                .iter()
                .rev()
                .map(|line| line.text.trim())
                .filter(|line| !line.is_empty())
                .take(3)
                .collect();
            tail.reverse();
            let tail = tail.join(" · ");
            let mut message = match code {
                Some(code) => format!("Optimizer exited with code {code}."),
                None => "The optimizer stopped before it finished.".to_string(),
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
            let Err(err) = artifacts::save_result_json(&run_dir, &parsed) else {
                return settings::SnapshotState::Current;
            };
            if status == "done" && active.request.mode == Mode::Plan {
                status = "failed";
                detail = "The preview could not be saved.".into();
            }
            detail.push_str(&format!(" Could not save Forge’s result snapshot. {err:#}"));
            settings::SnapshotState::WriteFailed {
                at: std::time::SystemTime::now(),
                rejected: parsed["valid"] == false,
            }
        });
        artifacts::log_process(&active.request, status, code);
        let now = chrono::Local::now().to_rfc3339();
        let updated = if let Some(record) = self.recent.iter_mut().find(|r| r.id == active.id) {
            record.status = status.to_string();
            if let Some(state) = snapshot {
                record.snapshot = state;
            }
            record.detail = detail;
            record.updated = now;
            record.elapsed_secs = elapsed_secs;
            record.clone()
        } else {
            let record = RunRecord {
                id: active.id.clone(),
                dir: active.request.run_dir.clone(),
                created: active.request.created.clone(),
                elapsed_secs,
                snapshot: snapshot.unwrap_or_default(),
                updated: now,
                model: active.request.model.clone(),
                model_name: active
                    .request
                    .model_path()
                    .file_name()
                    .map(|v| v.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "Model".into()),
                mode: active.request.mode.as_str().to_string(),
                goal: active.request.goal.clone(),
                status: status.to_string(),
                detail,
                config_path: active.request.config_path.clone(),
                report_path: active.request.report_path.clone(),
                ..Default::default()
            };
            self.recent.insert(0, record.clone());
            record
        };
        self.publish_run_record(updated);
    }

    fn publish_run_record(&mut self, updated: RunRecord) {
        let saved = settings::upsert_recent(&mut self.recent, updated.clone());
        self.history_saved(saved);
        if matches!(self.modal, Some(Modal::Confirm(Confirm::Stop))) {
            self.close_modal();
        }
        let watching = self.page == Page::Run;
        self.unseen_run = !watching && self.page != Page::Runs;
        let load = watching || self.result.is_none();
        let unseen = self.unseen_run;
        if watching {
            self.go(Page::Result);
        }
        if unseen {
            self.history_latest = true;
            self.history_new = Some(updated.id.clone());
            self.history_model = Some(updated.model.clone());
            self.done_run = Some(updated.id.clone());
            self.notice(
                format!("{} Open Profiles & runs for details.", updated.detail),
                updated.status == "failed",
            );
        }
        if load {
            if !unseen {
                self.done_run = None;
                self.notice = None;
            }
            self.show_details = false;
            self.selected_trial = None;
            self.show_log = !matches!(updated.status.as_str(), "done" | "blocked");
            self.reset_verify();
            let dir = PathBuf::from(&updated.dir);
            self.result_tab = ResultTab::Summary;
            let mut result = artifacts::load_result(&dir, Some(updated));
            result.refresh_checks(self.report.as_ref());
            self.load_benchmark_history(&result);
            self.result = Some(result);
        }
    }

    // ----- file and folder chooser -----

    pub fn open_picker(&mut self, mode: PickerMode) {
        let start = match mode {
            PickerMode::Install => {
                let p = PathBuf::from(&self.settings.root);
                if p.is_file() {
                    p.parent()
                        .map(Path::to_owned)
                        .unwrap_or_else(picker::home_path)
                } else if p.is_dir() {
                    p
                } else {
                    picker::home_path()
                }
            }
            PickerMode::ModelsFolder => {
                let configured = PathBuf::from(&self.settings.models_dir);
                let models = PathBuf::from(&self.settings.root).join("models");
                if configured.is_dir() {
                    configured
                } else if models.is_dir() {
                    models
                } else {
                    picker::home_path()
                }
            }
            PickerMode::Profile => Path::new(&self.form.compare_config)
                .parent()
                .filter(|p| p.is_dir())
                .map(Path::to_owned)
                .or_else(|| Some(PathBuf::from(&self.settings.runs_dir)).filter(|p| p.is_dir()))
                .unwrap_or_else(picker::home_path),
            PickerMode::OutputFolder => {
                let dir = PathBuf::from(&self.settings.runs_dir);
                let _ = fs::create_dir_all(&dir);
                if dir.is_dir() {
                    dir
                } else {
                    picker::home_path()
                }
            }
        };
        self.picker.mode = Some(mode);
        self.open_modal(Modal::Picker);
        self.picker_load(start);
    }

    pub fn picker_load(&mut self, path: PathBuf) {
        let Some(mode) = self.picker.mode else { return };
        self.picker.serial += 1;
        let serial = self.picker.serial;
        let path_text = path.to_string_lossy().into_owned();
        self.picker.path_text = path_text.clone();
        self.picker.request_path = path_text;
        self.picker.filter.clear();
        self.picker.loading = true;
        self.picker.listing = None;
        self.picker.error = None;
        self.picker.selected_file = None;
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let listing = picker::list_dir(&path, mode);
            let _ = tx.send(Msg::Listing { serial, listing });
        });
    }

    pub fn picker_browse(&mut self) {
        let path = self.picker.path_text.trim().to_string();
        if path.is_empty() {
            self.picker.error = Some("Type a folder path.".into());
            return;
        }
        self.picker_load(install::expand_path(&path));
    }

    pub fn confirm_picker(&mut self) {
        let (Some(mode), Some(path)) = (
            self.picker.mode,
            self.picker.confirm_path().map(str::to_owned),
        ) else {
            return;
        };
        self.close_modal();
        match mode {
            PickerMode::Profile => self.form.compare_config = path,
            PickerMode::OutputFolder => self.settings.runs_dir = path,
            PickerMode::ModelsFolder => {
                self.settings.models_dir = path.clone();
                if self.page == Page::Settings {
                    return;
                }
                match self.persist_settings() {
                    Ok(()) => self.notice(format!("Models folder set to {path}"), false),
                    Err(e) => self.notice(format!("Could not save settings: {e}"), true),
                }
                self.discover_models();
            }
            PickerMode::Install => {
                self.install_edited();
                self.settings.root = path;
                self.validate_install();
            }
        }
    }

    // ----- settings page -----

    pub fn revert_settings(&mut self) {
        self.validate_serial += 1;
        self.validating = false;
        self.settings = self.saved_settings.clone();
        self.notice = None;
        if !self.settings.root.trim().is_empty() {
            self.validate_install();
        }
    }

    pub fn save_settings(&mut self) {
        let old = self.saved_settings.defaults.clone();
        let new = self.settings.defaults.clone();
        if let Err(e) = new.reserves.validate() {
            self.settings_tab = SettingsTab::Optimize;
            self.notice(e, true);
            return;
        }
        let same = |a: &str, b: &str| crate::paths::same_path(Path::new(a), Path::new(b));
        if (!same(&self.settings.root, &self.saved_settings.root)
            || !same(&self.settings.python, &self.saved_settings.python))
            && !self.report.as_ref().is_some_and(|r| {
                install::report_matches(r, &self.settings.root, &self.settings.python)
            })
        {
            self.settings_tab = SettingsTab::Installation;
            self.notice("Check the new install successfully before saving.", true);
            return;
        }
        if let Err(e) = fs::create_dir_all(Path::new(&self.settings.runs_dir)) {
            self.settings_tab = SettingsTab::Folders;
            self.notice(format!("Cannot create output folder: {e}"), true);
            return;
        }
        match self.persist_settings() {
            Ok(()) => {
                if old.logging != new.logging {
                    self.form.advanced_logging = new.logging;
                }
                if old.reuse != new.reuse {
                    self.form.reuse_measurements = new.reuse;
                }
                if old.depth != new.depth {
                    let defaults = new.form();
                    self.form.mode = defaults.mode;
                    self.form.full = defaults.full;
                }
                if old.reserves.ram != new.reserves.ram {
                    self.reserves.ram = new.reserves.ram;
                }
                if old.reserves.vram != new.reserves.vram {
                    self.reserves.vram = new.reserves.vram;
                }
                self.notice("Settings saved.", false);
            }
            Err(e) => self.notice(format!("Could not save settings: {e}"), true),
        }
        if self.settings.root.trim().is_empty() {
            return;
        }
        if self.report.is_none() {
            self.validate_install();
        } else {
            self.discover_models();
        }
    }

    // ----- confirmations and utilities -----

    pub fn confirm_modal(&mut self) {
        let Some(Modal::Confirm(kind)) = self.modal.take() else {
            return;
        };
        self.focus.clear();
        match kind {
            Confirm::DiscardAndClose => self.quit = true,
            Confirm::StopAndClose => {
                self.stop_run();
                self.stop_verify();
                self.quit = true;
            }
            Confirm::DiscardSettings(page) => {
                self.revert_settings();
                self.navigate(page);
            }
            Confirm::Verify(extended) => self.verify_profile(extended),
            Confirm::Run => self.start_run(),
            Confirm::Stop => self.stop_run(),
        }
    }

    pub fn open_path(&mut self, path: &Path) {
        // Over SSH or on a bare console there is no desktop to open files in.
        if std::env::var_os("DISPLAY").is_none()
            && std::env::var_os("WAYLAND_DISPLAY").is_none()
            && cfg!(target_os = "linux")
        {
            self.copy(
                path.display().to_string(),
                "No desktop session. Path copied instead.",
            );
            return;
        }
        let opener = if cfg!(target_os = "macos") {
            "open"
        } else if cfg!(windows) {
            "explorer"
        } else {
            "xdg-open"
        };
        let spawned = std::process::Command::new(opener)
            .arg(path)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn();
        if let Err(e) = spawned {
            self.notice(format!("Could not open {}: {e}", path.display()), true);
        }
    }

    pub fn copy(&mut self, text: String, message: &'static str) {
        self.clipboard = Some(text);
        self.notice(message, false);
    }
}

pub fn json_pretty(value: &Value) -> String {
    serde_json::to_string_pretty(value).unwrap_or_default()
}
