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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResultTab {
    Summary,
    Performance,
    Memory,
    Trials,
    Diagnostics,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HardwareTab {
    Overview,
    MultiGpu,
    Compatibility,
    LastRun,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsTab {
    Optimize,
    Installation,
    Folders,
    About,
}

pub fn page_after_result_delete(page: Page) -> Option<Page> {
    (page == Page::Result).then_some(Page::Runs)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PickPurpose {
    ConfirmRun,
    ConfirmVerify(bool),
    ConfirmStop,
    DiscardSettings(Page),
    DiscardAndClose,
    StopAndClose,
}

pub fn close_prompt(dirty: bool, busy: bool) -> Option<PickPurpose> {
    if busy {
        Some(PickPurpose::StopAndClose)
    } else if dirty {
        Some(PickPurpose::DiscardAndClose)
    } else {
        None
    }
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

impl PickerState {
    pub fn confirm_path(&self) -> Option<&str> {
        let listing = self.listing.as_ref()?;
        if self.loading
            || self.error.is_some()
            || listing.error.is_some()
            || listing.path != self.path_text
        {
            return None;
        }
        let path = match self.mode {
            PickerMode::Install => self.selected_file.as_deref().unwrap_or(&listing.path),
            PickerMode::Profile => self.selected_file.as_deref()?,
            PickerMode::ModelsFolder | PickerMode::OutputFolder => &listing.path,
        };
        (!path.trim().is_empty()).then_some(path)
    }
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
    pub before_retry: Option<RunRecord>,
    pub id: String,
    pub request: RunRequest,
    pub control: Arc<ChildControl>,
    pub started: Instant,
    pub live_trials: Vec<LiveTrial>,
    pub log: Vec<LogLine>,
}

#[derive(Clone, Debug)]
pub struct VerifyState {
    pub environment: crate::checks::Environment,
    pub extended: bool,
    pub serial: u64,
}

#[derive(Clone, Debug)]
pub struct Notice {
    pub text: String,
    pub error: bool,
    pub shown_at: Instant,
    pub result_id: Option<String>,
}

pub enum AppEvent {
    BenchmarkHistory(String, Vec<String>),
    CommunityUpdated(Result<String, String>),
    Validated {
        serial: u64,
        result: Result<InstallReport, String>,
    },
    Listing {
        serial: u64,
        listing: Listing,
    },
    HistoryMetadata(crate::models::PackMap),
    Models {
        serial: u64,
        key: String,
        models: Vec<ModelPack>,
        catalog: Vec<String>,
        scanned: crate::models::PackMap,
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
    pub settings_tab: SettingsTab,
    pub hardware_tab: HardwareTab,
    pub expanded_gpu: Option<usize>,
    pub settings: Settings,
    pub saved_settings: Settings,
    pub unseen_run: bool,
    pub report: Option<InstallReport>,
    pub bootstrapping: bool,
    pub validating: bool,
    pub refreshing_community: bool,
    pub community_info: String,
    pub validate_serial: u64,
    pub install_error: Option<String>,
    pub models: Vec<ModelPack>,
    pub scanning: bool,
    pub setup_options: bool,
    pub models_serial: u64,
    pub placement: Option<(String, Value)>,
    pub models_root: String,
    pub models_scroll: ScrollHandle,
    pub form: FormOptions,
    pub reserves: crate::settings::Reserves,
    pub sections: std::collections::HashSet<&'static str>,
    pub guide_search: String,
    pub guide_tab: usize,
    pub guide_open: Option<&'static str>,
    pub guide_result: Option<&'static str>,
    pub guide_return: Option<Page>,
    pub picking_model: bool,
    pub show_pack_help: bool,
    pub install_details: Option<bool>,
    pub recent: Vec<RunRecord>,
    pub history_notice: Option<String>,
    pub history_detail: Option<String>,
    pub history_model: Option<String>,
    pub history_latest: bool,
    pub history_new: Option<String>,
    pub done_run: Option<String>,
    pub history_metadata: crate::models::HistoryMetadata,
    pub history_offset: usize,
    pub active_run: Option<ActiveRun>,
    pub result: Option<ResultData>,
    pub benchmark_history: Vec<String>,
    pub result_tab: ResultTab,
    pub selected_trial: Option<(String, Value)>,
    pub verify: Option<VerifyState>,
    pub verify_serial: u64,
    pub show_log: bool,
    pub show_settings_detail: bool,
    pub memory_preview: usize,
    pub notice: Option<Notice>,
    pub modal: Option<Modal>,
    pub picker: PickerState,
}

impl ForgeState {
    pub fn history_saved(&mut self, saved: anyhow::Result<()>) {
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

    pub fn dismiss_modal(&mut self) {
        if matches!(self.modal.take(), Some(Modal::Picker)) {
            self.picker.serial += 1;
        }
    }

    /// Return whether the finished run should replace the loaded result.
    pub fn finish_run_view(&mut self) -> bool {
        if matches!(self.modal, Some(Modal::Confirm(PickPurpose::ConfirmStop))) {
            self.dismiss_modal();
        }
        let watching = self.page == Page::Run;
        self.unseen_run = !watching && self.page != Page::Runs;
        if watching {
            self.page = Page::Result;
        } else if self.result.is_some() {
            return false;
        }
        self.show_settings_detail = false;
        self.memory_preview = 0;
        self.selected_trial = None;
        true
    }
}

impl Default for ForgeState {
    fn default() -> Self {
        Self {
            page: Page::Setup,
            settings_tab: SettingsTab::Optimize,
            hardware_tab: HardwareTab::Overview,
            expanded_gpu: None,
            settings: Settings::default(),
            saved_settings: Settings::default(),
            unseen_run: false,
            report: None,
            bootstrapping: false,
            validating: false,
            refreshing_community: false,
            community_info: crate::builtin_optimizer::community_info(),
            validate_serial: 0,
            install_error: None,
            models: Vec::new(),
            scanning: false,
            setup_options: false,
            models_serial: 0,
            placement: None,
            models_root: String::new(),
            models_scroll: ScrollHandle::new(),
            form: FormOptions::default(),
            reserves: Default::default(),
            sections: Default::default(),
            guide_search: String::new(),
            guide_tab: 0,
            guide_open: None,
            guide_result: None,
            guide_return: None,
            picking_model: false,
            show_pack_help: false,
            install_details: None,
            recent: Vec::new(),
            history_notice: None,
            history_detail: None,
            history_model: None,
            history_latest: false,
            history_new: None,
            done_run: None,
            history_metadata: Default::default(),
            history_offset: 0,
            active_run: None,
            result: None,
            benchmark_history: Vec::new(),
            result_tab: ResultTab::Summary,
            selected_trial: None,
            verify: None,
            verify_serial: 0,
            show_log: false,
            show_settings_detail: false,
            memory_preview: 0,
            notice: None,
            modal: None,
            picker: PickerState::default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn close_prompt_prioritizes_active_work() {
        assert_eq!(close_prompt(false, false), None);
        assert_eq!(
            close_prompt(true, false),
            Some(PickPurpose::DiscardAndClose)
        );
        assert_eq!(close_prompt(false, true), Some(PickPurpose::StopAndClose));
        assert_eq!(close_prompt(true, true), Some(PickPurpose::StopAndClose));
    }

    #[test]
    fn picker_only_commits_the_current_ready_listing() {
        let mut picker = PickerState {
            path_text: "A".into(),
            listing: Some(Listing {
                path: "A".into(),
                parent: None,
                entries: vec![],
                error: None,
            }),
            ..Default::default()
        };
        for mode in [
            PickerMode::Install,
            PickerMode::ModelsFolder,
            PickerMode::OutputFolder,
            PickerMode::Profile,
        ] {
            picker.mode = mode;
            picker.selected_file = Some("A/file".into());
            assert!(picker.confirm_path().is_some());
            picker.loading = true;
            assert!(picker.confirm_path().is_none());
            picker.loading = false;
            picker.path_text = "B".into();
            assert!(picker.confirm_path().is_none());
            picker.path_text = "A".into();
            picker.listing.as_mut().unwrap().error = Some("failed".into());
            assert!(picker.confirm_path().is_none());
            picker.listing.as_mut().unwrap().error = None;
        }
        picker.selected_file = None;
        assert!(picker.confirm_path().is_none());
    }

    #[test]
    fn background_completion_preserves_the_open_trial() {
        let mut state = ForgeState {
            page: Page::Result,
            result: Some(ResultData::default()),
            selected_trial: Some(("single".into(), Value::Null)),
            show_settings_detail: true,
            ..Default::default()
        };
        assert!(!state.finish_run_view());
        assert!(state.unseen_run && state.show_settings_detail && state.selected_trial.is_some());
        state.page = Page::Run;
        assert!(state.finish_run_view());
        assert_eq!(state.page, Page::Result);
        assert!(!state.unseen_run);
        assert!(state.selected_trial.is_none() && !state.show_settings_detail);
    }

    #[test]
    fn history_errors_survive_modal_dismissal_until_a_save() {
        let mut state = ForgeState {
            modal: Some(Modal::Picker),
            install_error: Some("missing root".into()),
            ..Default::default()
        };
        state.history_saved(Err(anyhow::anyhow!("disk full")));
        state.dismiss_modal();
        assert!(state.modal.is_none());
        assert_eq!(state.install_error.as_deref(), Some("missing root"));
        assert!(
            state
                .history_notice
                .as_deref()
                .unwrap()
                .starts_with("Could not save run history.")
        );
        assert!(
            state
                .history_detail
                .as_deref()
                .unwrap()
                .contains("disk full")
        );
        state.history_saved(Ok(()));
        assert!(state.history_notice.is_none() && state.history_detail.is_none());
    }

    #[test]
    fn deleting_the_open_result_returns_to_runs() {
        assert_eq!(page_after_result_delete(Page::Result), Some(Page::Runs));
        assert_eq!(page_after_result_delete(Page::Runs), None);
    }
}
