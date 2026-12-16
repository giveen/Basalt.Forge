use crate::artifacts::ResultData;
use crate::install::InstallReport;
use crate::models::ModelPack;
use crate::optimizer::{FormOptions, LiveTrial, RunRequest};
use crate::picker::{Listing, PickerMode};
use crate::process::{ChildControl, ProcessEvent};
use crate::settings::{RunRecord, Settings};
use serde_json::Value;
use std::sync::Arc;
use std::time::Instant;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    Setup,
    Optimize,
    Run,
    Result,
    Runs,
    Settings,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PickPurpose {
    ConfirmRun,
    ConfirmStop,
}

#[derive(Clone, Debug)]
pub enum Modal {
    Picker,
    Confirm(PickPurpose),
}

#[derive(Clone, Debug)]
pub struct PickerState {
    pub mode: PickerMode,
    pub path_text: String,
    pub filter: String,
    pub listing: Option<Listing>,
    pub selected_file: Option<String>,
    pub loading: bool,
    pub error: Option<String>,
    pub serial: u64,
}

impl Default for PickerState {
    fn default() -> Self {
        Self {
            mode: PickerMode::Install,
            path_text: String::new(),
            filter: String::new(),
            listing: None,
            selected_file: None,
            loading: false,
            error: None,
            serial: 0,
        }
    }
}

#[derive(Clone, Debug)]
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
    pub best_tg: f64,
    pub best_pp: f64,
    pub max_ctx: u64,
}

#[derive(Clone, Debug)]
pub struct Notice {
    pub text: String,
    pub error: bool,
    pub shown_at: Instant,
}

pub enum AppEvent {
    Validated {
        serial: u64,
        result: Result<InstallReport, String>,
    },
    Listing {
        serial: u64,
        listing: Listing,
    },
    Models {
        serial: u64,
        root: String,
        models: Vec<ModelPack>,
    },
    Process {
        run_id: String,
        event: ProcessEvent,
    },
}

pub struct ForgeState {
    pub page: Page,
    pub settings: Settings,
    pub report: Option<InstallReport>,
    pub validating: bool,
    pub validate_serial: u64,
    pub install_error: Option<String>,
    pub models: Vec<ModelPack>,
    pub models_serial: u64,
    pub models_root: String,
    pub form: FormOptions,
    pub advanced_open: bool,
    pub recent: Vec<RunRecord>,
    pub active_run: Option<ActiveRun>,
    pub result: Option<ResultData>,
    pub selected_trial: Option<(String, Value)>,
    pub show_log: bool,
    pub notice: Option<Notice>,
    pub modal: Option<Modal>,
    pub picker: PickerState,
    pub pending_confirm: Option<PickPurpose>,
}

impl Default for ForgeState {
    fn default() -> Self {
        Self {
            page: Page::Setup,
            settings: Settings::default(),
            report: None,
            validating: false,
            validate_serial: 0,
            install_error: None,
            models: Vec::new(),
            models_serial: 0,
            models_root: String::new(),
            form: FormOptions::default(),
            advanced_open: false,
            recent: Vec::new(),
            active_run: None,
            result: None,
            selected_trial: None,
            show_log: false,
            notice: None,
            modal: None,
            picker: PickerState::default(),
            pending_confirm: None,
        }
    }
}
