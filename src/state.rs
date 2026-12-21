use crate::artifacts::ResultData;
use crate::install::InstallReport;
use crate::models::ModelPack;
use crate::optimizer::{FormOptions, LiveTrial, RunRequest};
use crate::picker::{Listing, PickerMode};
use crate::process::{ChildControl, ProcessEvent};
use crate::settings::{RunRecord, Settings};
use crate::verify::VerifyReport;
use gpui::ScrollHandle;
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
    Hardware,
    Guide,
    Settings,
}

pub fn page_after_result_delete(page: Page) -> Option<Page> {
    (page == Page::Result).then_some(Page::Runs)
}

#[cfg(test)]
mod tests {
    use super::{Page, page_after_result_delete};

    #[test]
    fn deleting_the_open_result_returns_to_runs() {
        assert_eq!(page_after_result_delete(Page::Result), Some(Page::Runs));
        assert_eq!(page_after_result_delete(Page::Runs), None);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PickPurpose {
    ConfirmRun,
    ConfirmStop,
    DiscardSettings(Page),
    DiscardAndClose,
    StopAndClose,
}

#[derive(Clone, Debug)]
pub enum Modal {
    Picker,
    Confirm(PickPurpose),
    DeleteRun { id: String, warning: Option<String> },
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
}

#[derive(Clone, Debug)]
pub struct VerifyState {
    pub serial: u64,
    pub running: bool,
    pub report: Option<VerifyReport>,
    pub error: Option<String>,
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
        key: String,
        models: Vec<ModelPack>,
    },
    Process {
        run_id: String,
        event: ProcessEvent,
    },
    Verified {
        serial: u64,
        result: Result<VerifyReport, String>,
    },
}

pub struct ForgeState {
    pub page: Page,
    pub settings: Settings,
    pub saved_settings: Settings,
    pub unseen_run: bool,
    pub report: Option<InstallReport>,
    pub bootstrapping: bool,
    pub validating: bool,
    pub validate_serial: u64,
    pub install_error: Option<String>,
    pub models: Vec<ModelPack>,
    pub scanning: bool,
    pub setup_options: bool,
    pub models_serial: u64,
    pub models_root: String,
    pub models_scroll: ScrollHandle,
    pub form: FormOptions,
    pub reserves: crate::settings::Reserves,
    pub sections: std::collections::HashSet<&'static str>,
    pub guide_search: String,
    pub guide_return: Option<Page>,
    pub picking_model: bool,
    pub show_pack_help: bool,
    pub install_details: Option<bool>,
    pub recent: Vec<RunRecord>,
    pub history_notice: Option<String>,
    pub visible_runs: std::collections::HashMap<String, usize>,
    pub collapsed_models: std::collections::HashSet<String>,
    pub active_run: Option<ActiveRun>,
    pub result: Option<ResultData>,
    pub selected_trial: Option<(String, Value)>,
    pub verify: Option<VerifyState>,
    pub verify_serial: u64,
    pub show_log: bool,
    pub show_settings_detail: bool,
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
            saved_settings: Settings::default(),
            unseen_run: false,
            report: None,
            bootstrapping: false,
            validating: false,
            validate_serial: 0,
            install_error: None,
            models: Vec::new(),
            scanning: false,
            setup_options: false,
            models_serial: 0,
            models_root: String::new(),
            models_scroll: ScrollHandle::new(),
            form: FormOptions::default(),
            reserves: Default::default(),
            sections: Default::default(),
            guide_search: String::new(),
            guide_return: None,
            picking_model: false,
            show_pack_help: false,
            install_details: None,
            recent: Vec::new(),
            history_notice: None,
            visible_runs: Default::default(),
            collapsed_models: Default::default(),
            active_run: None,
            result: None,
            selected_trial: None,
            verify: None,
            verify_serial: 0,
            show_log: false,
            show_settings_detail: false,
            notice: None,
            modal: None,
            picker: PickerState::default(),
            pending_confirm: None,
        }
    }
}
