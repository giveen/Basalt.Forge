use crate::artifacts::{self, ResultData};
use crate::input::{self, Input, InputEvent};
use crate::install;
use crate::models::{self, ModelPack};
use crate::open;
use crate::optimizer::{self, FormOptions, Mode, RunRequest};
use crate::picker::{self, PickerMode};
use crate::process::{self, ProcessEvent, StreamKind};
use crate::settings::{self, RunRecord, Settings};
use crate::state::*;
use crate::theme::*;
use async_channel::{Receiver, Sender};
use gpui::prelude::*;
use gpui::*;
use serde_json::Value;
use std::borrow::Cow;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

const FIELDS: &[(&str, &str, bool)] = &[
    (
        "install-path",
        "Basalt folder, basalt binary or basalt-optimize binary",
        false,
    ),
    (
        "python",
        "Optional Python override; .venv is used when empty",
        false,
    ),
    ("picker-path", "Path", false),
    ("picker-filter", "Filter by name", false),
    ("max-ctx", "0 = model maximum", false),
    ("parallel", "0 = automatic", false),
    ("target-tps", "Tokens per second", false),
    ("target-pp-tps", "Prefill tokens per second", false),
    ("target-ctx", "Tokens", false),
    ("min-stream-tps", "Tokens per second", false),
    ("min-tgs", "Tokens per second", false),
    ("iterate", "1", false),
    ("reps", "0 = automatic", false),
    ("levels", "0 = automatic", false),
    ("max-runs", "0 = no limit", false),
    ("timeout", "Seconds", false),
    ("pins", "kv=int8", true),
    ("factors", "kv=fp16,int8", true),
];

pub const WINDOW_WIDTH: f32 = 1280.0;
pub const WINDOW_HEIGHT: f32 = 800.0;
pub const WINDOW_MIN_WIDTH: f32 = 960.0;
pub const WINDOW_MIN_HEIGHT: f32 = 640.0;

pub struct Forge {
    pub s: ForgeState,
    pub inputs: HashMap<&'static str, Entity<Input>>,
    events: Sender<AppEvent>,
    pub focus: FocusHandle,
    _subs: Vec<Subscription>,
}

pub(crate) fn run() {
    Application::new()
        .with_assets(Assets)
        .run(move |cx: &mut App| {
            input::bindings(cx);
            cx.text_system()
                .add_fonts(vec![
                    Cow::Borrowed(include_bytes!("../assets/fonts/geist.ttf")),
                    Cow::Borrowed(include_bytes!("../assets/fonts/geist-mono.ttf")),
                    Cow::Borrowed(include_bytes!("../assets/fonts/display.ttf")),
                    Cow::Borrowed(include_bytes!("../assets/fonts/medium.ttf")),
                    Cow::Borrowed(include_bytes!("../assets/fonts/semibold.ttf")),
                ])
                .expect("Embedded Geist fonts");
            cx.on_window_closed(|cx| {
                if cx.windows().is_empty() {
                    cx.quit()
                }
            })
            .detach();
            let bounds = Bounds::centered(None, size(px(WINDOW_WIDTH), px(WINDOW_HEIGHT)), cx);
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    window_min_size: Some(size(px(WINDOW_MIN_WIDTH), px(WINDOW_MIN_HEIGHT))),
                    titlebar: Some(TitlebarOptions {
                        title: Some("Basalt Forge".into()),
                        ..Default::default()
                    }),
                    #[cfg(target_os = "linux")]
                    app_id: Some("dev.giveen.basalt-forge".into()),
                    ..Default::default()
                },
                |window, cx| cx.new(|cx| Forge::new(window, cx)),
            )
            .expect("Could not open Basalt Forge");
            cx.activate(true);
        });
}

struct Assets;

impl AssetSource for Assets {
    fn list(&self, _: &str) -> anyhow::Result<Vec<SharedString>> {
        Ok(vec![])
    }
    fn load(&self, path: &str) -> anyhow::Result<Option<Cow<'static, [u8]>>> {
        let data: Option<&'static str> = include!(concat!(env!("OUT_DIR"), "/icons.rs"));
        Ok(data.map(|s| Cow::Borrowed(s.as_bytes())))
    }
}

impl Forge {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        focus.focus(window);
        let mut inputs = HashMap::new();
        for &(key, hint, multiline) in FIELDS {
            let field = cx.new(|cx| {
                let mut input = Input::new(cx);
                input.set_multiline(multiline);
                if multiline {
                    input.newline_on_enter();
                }
                input.set_mono(matches!(
                    key,
                    "install-path" | "python" | "picker-path" | "pins" | "factors"
                ));
                input.set_font_size(if multiline { 13. } else { 14. });
                input.set_row_limits(
                    1,
                    if multiline { 6 } else { 1 },
                    if multiline { 20. } else { 21. },
                );
                input.placeholder(hint, cx);
                input
            });
            inputs.insert(key, field);
        }
        let (events, rx) = async_channel::unbounded::<AppEvent>();
        let s = ForgeState {
            settings: Settings::load(),
            recent: settings::load_recent(),
            form: FormOptions::default(),
            page: Page::Setup,
            ..Default::default()
        };
        let mut ui = Self {
            s,
            inputs,
            events,
            focus,
            _subs: Vec::new(),
        };
        ui.set_input("install-path", &ui.s.settings.root.clone(), cx);
        ui.set_input("python", &ui.s.settings.python.clone(), cx);
        let mut subs = Vec::new();
        for &(key, _, _) in FIELDS {
            let field = ui.inputs[key].clone();
            subs.push(cx.subscribe_in(
                &field,
                window,
                move |ui, field, ev: &InputEvent, window, cx| {
                    ui.on_input(key, field, ev, window, cx);
                },
            ));
        }
        ui._subs = subs;
        let receiver: Receiver<AppEvent> = rx;
        cx.spawn_in(window, async move |this, cx| {
            while let Ok(event) = receiver.recv().await {
                if this
                    .update_in(cx, |ui, window, cx| ui.handle_event(event, window, cx))
                    .is_err()
                {
                    return;
                }
            }
        })
        .detach();
        cx.spawn_in(window, async move |this, cx| {
            loop {
                Timer::after(Duration::from_millis(450)).await;
                let result = this.update_in(cx, |ui, _window, cx| {
                    let mut changed = false;
                    if let Some(notice) = &ui.s.notice
                        && !notice.error
                        && notice.shown_at.elapsed() > Duration::from_secs(3)
                    {
                        ui.s.notice = None;
                        changed = true;
                    }
                    if ui.s.active_run.is_some() || ui.s.validating || changed {
                        cx.notify();
                    }
                });
                if result.is_err() {
                    return;
                }
            }
        })
        .detach();
        if !ui.s.settings.root.trim().is_empty() {
            ui.validate_install(cx);
        }
        ui
    }

    pub fn set_input(&mut self, key: &'static str, value: &str, cx: &mut Context<Self>) {
        if let Some(field) = self.inputs.get(key).cloned() {
            field.update(cx, |input, cx| {
                if input.text() != value {
                    input.set_text(value.to_string(), cx);
                }
            });
        }
    }

    pub fn field(&self, key: &'static str) -> Div {
        field_box(self.inputs[key].clone())
    }

    fn on_input(
        &mut self,
        key: &'static str,
        field: &Entity<Input>,
        ev: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let value = field.read(cx).text().to_owned();
        match ev {
            InputEvent::Changed => match key {
                "install-path" => self.s.settings.root = value,
                "python" => self.s.settings.python = value,
                "picker-path" => self.s.picker.path_text = value,
                "picker-filter" => self.s.picker.filter = value,
                "max-ctx" => self.s.form.max_ctx = value,
                "parallel" => self.s.form.parallel = value,
                "target-tps" => self.s.form.target_tps = value,
                "target-pp-tps" => self.s.form.target_pp_tps = value,
                "target-ctx" => self.s.form.target_ctx = value,
                "min-stream-tps" => self.s.form.min_stream_tps = value,
                "min-tgs" => self.s.form.min_tgs = value,
                "iterate" => self.s.form.iterate = value,
                "reps" => self.s.form.reps = value,
                "levels" => self.s.form.levels = value,
                "max-runs" => self.s.form.max_runs = value,
                "timeout" => self.s.form.timeout = value,
                "pins" => self.s.form.pins = value,
                "factors" => self.s.form.factors = value,
                _ => {}
            },
            InputEvent::Submit => match key {
                "install-path" => self.validate_install(cx),
                "picker-path" => self.picker_browse(value, cx),
                _ => {
                    if matches!(self.s.modal, Some(Modal::Confirm(_))) {
                        self.confirm_modal(window, cx);
                    }
                }
            },
            InputEvent::Escape => self.escape(window, cx),
            _ => {}
        }
        cx.notify();
    }

    pub fn notice(&mut self, text: impl Into<String>, error: bool) {
        self.s.notice = Some(Notice {
            text: text.into(),
            error,
            shown_at: std::time::Instant::now(),
        });
    }

    pub fn clear_notice(&mut self) {
        self.s.notice = None;
    }

    pub fn escape(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.s.modal.is_some() {
            self.s.modal = None;
            self.s.pending_confirm = None;
            self.s.install_error = None;
            window.focus(&self.focus);
            cx.notify();
            return;
        }
        if self.s.selected_trial.is_some() {
            self.s.selected_trial = None;
            cx.notify();
        }
    }

    pub fn close_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.s.modal = None;
        self.s.pending_confirm = None;
        self.s.install_error = None;
        window.focus(&self.focus);
        cx.notify();
    }

    pub fn navigate(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        if page == Page::Run && self.s.active_run.is_none() {
            return;
        }
        self.s.page = page;
        if page == Page::Optimize
            && !self.s.settings.root.is_empty()
            && self.s.models_root != self.s.settings.root
        {
            self.discover_models(cx);
        }
        window.focus(&self.focus);
        cx.notify();
    }

    pub fn validate_install(&mut self, cx: &mut Context<Self>) {
        let input = self.s.settings.root.trim().to_string();
        if input.is_empty() {
            self.s.install_error = Some("Choose the Basalt folder or the basalt binary.".into());
            self.s.report = None;
            self.s.validating = false;
            cx.notify();
            return;
        }
        self.s.validate_serial += 1;
        let serial = self.s.validate_serial;
        self.s.validating = true;
        self.s.install_error = None;
        self.s.report = None;
        let python = self.s.settings.python.clone();
        let sender = self.events.clone();
        std::thread::spawn(move || {
            let result =
                install::resolve_root(&input).map(|root| install::validate_install(&root, &python));
            let _ = sender.send_blocking(AppEvent::Validated { serial, result });
        });
        cx.notify();
    }

    pub fn discover_models(&mut self, cx: &mut Context<Self>) {
        let root = self.s.settings.root.clone();
        if root.trim().is_empty() {
            return;
        }
        self.s.models_serial += 1;
        let serial = self.s.models_serial;
        let extra = self.s.settings.last_model_dir.clone();
        let sender = self.events.clone();
        std::thread::spawn(move || {
            let root_path = PathBuf::from(&root);
            let models = models::discover(&root_path, &extra);
            let _ = sender.send_blocking(AppEvent::Models {
                serial,
                root,
                models,
            });
        });
        cx.notify();
    }

    pub fn selected_model(&self) -> Option<ModelPack> {
        let raw = self.s.settings.model_path.trim();
        if raw.is_empty() {
            return None;
        }
        let path = PathBuf::from(raw);
        if !path.is_file() {
            return None;
        }
        if let Some(found) = self.s.models.iter().find(|m| m.path == raw) {
            return Some(found.clone());
        }
        let meta = fs::metadata(&path).ok();
        let canonical = fs::canonicalize(&path).unwrap_or(path);
        Some(ModelPack {
            path: canonical.to_string_lossy().into_owned(),
            name: canonical
                .file_name()
                .map(|v| v.to_string_lossy().into_owned())
                .unwrap_or_else(|| "Model".into()),
            dir: canonical
                .parent()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default(),
            size: meta.as_ref().map(|m| m.len()).unwrap_or(0),
            modified: 0,
        })
    }

    pub fn select_model(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        let path_buf = PathBuf::from(path);
        if !path_buf.is_file() {
            self.notice(format!("The model pack does not exist: {path}"), true);
            return;
        }
        let canonical = fs::canonicalize(&path_buf).unwrap_or(path_buf.clone());
        let text = canonical.to_string_lossy().into_owned();
        self.s.settings.model_path = text;
        self.s.settings.last_model_dir = canonical
            .parent()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        if let Err(e) = self.s.settings.save() {
            self.notice(format!("Could not save settings: {e}"), true);
        } else {
            let name = canonical
                .file_name()
                .map(|v| v.to_string_lossy().into_owned())
                .unwrap_or_else(|| "Model".into());
            self.notice(format!("Model selected: {name}"), false);
        }
        window.focus(&self.focus);
        cx.notify();
    }

    fn handle_event(&mut self, event: AppEvent, _window: &mut Window, cx: &mut Context<Self>) {
        match event {
            AppEvent::Validated { serial, result } => {
                if serial != self.s.validate_serial {
                    return;
                }
                self.s.validating = false;
                match result {
                    Ok(report) => {
                        self.s.install_error = None;
                        let was_setup = self.s.page == Page::Setup;
                        let valid = report.valid;
                        let root_string = report.root.to_string_lossy().into_owned();
                        self.s.report = Some(report);
                        if valid {
                            self.s.settings.root = root_string.clone();
                            self.set_input("install-path", &root_string, cx);
                            if let Err(e) = self.s.settings.save() {
                                self.notice(format!("Could not save settings: {e}"), true);
                            }
                            if was_setup {
                                self.s.page = Page::Optimize;
                            }
                            self.discover_models(cx);
                        } else if was_setup {
                            self.s.page = Page::Setup;
                        }
                    }
                    Err(e) => {
                        self.s.report = None;
                        self.s.install_error = Some(e);
                    }
                }
                cx.notify();
            }
            AppEvent::Listing { serial, listing } => {
                if serial != self.s.picker.serial {
                    return;
                }
                self.s.picker.loading = false;
                self.s.picker.selected_file = None;
                if let Some(err) = &listing.error {
                    self.s.picker.error = Some(err.clone());
                } else {
                    self.s.picker.error = None;
                    self.s.picker.path_text = listing.path.clone();
                    self.set_input("picker-path", &listing.path.clone(), cx);
                }
                self.s.picker.listing = Some(listing);
                cx.notify();
            }
            AppEvent::Models {
                serial,
                root,
                models,
            } => {
                if serial != self.s.models_serial || root != self.s.settings.root {
                    return;
                }
                self.s.models = models;
                self.s.models_root = root;
                cx.notify();
            }
            AppEvent::Process { run_id, event } => {
                if self.s.active_run.as_ref().map(|r| r.id.as_str()) != Some(run_id.as_str()) {
                    return;
                }
                match event {
                    ProcessEvent::Line { stream, text } => {
                        let active = self.s.active_run.as_mut().unwrap();
                        active.log.push(LogLine {
                            err: stream == StreamKind::Stderr,
                            text: text.clone(),
                        });
                        if active.log.len() > 1400 {
                            active.log.drain(0..300);
                        }
                        if stream == StreamKind::Stderr
                            && let Some(trial) = optimizer::parse_trial_line(&text)
                        {
                            if trial.status == "OK" {
                                if trial.tg > active.best_tg {
                                    active.best_tg = trial.tg;
                                }
                                if trial.pp > active.best_pp {
                                    active.best_pp = trial.pp;
                                }
                                if trial.ctx > active.max_ctx {
                                    active.max_ctx = trial.ctx;
                                }
                            }
                            if let Some(existing) = active
                                .live_trials
                                .iter_mut()
                                .find(|item| item.id == trial.id)
                            {
                                *existing = trial;
                            } else {
                                active.live_trials.push(trial);
                            }
                        }
                        cx.notify();
                    }
                    ProcessEvent::Finished {
                        code,
                        cancelled,
                        stdout,
                    } => {
                        self.finish_run(code, cancelled, stdout, cx);
                    }
                }
            }
        }
    }

    fn finish_run(
        &mut self,
        code: Option<i32>,
        cancelled: bool,
        stdout: String,
        cx: &mut Context<Self>,
    ) {
        let Some(active) = self.s.active_run.take() else {
            return;
        };
        let run_dir = PathBuf::from(&active.request.run_dir);
        let parsed: Option<Value> = serde_json::from_str(stdout.trim()).ok();
        if let Some(value) = &parsed {
            let _ = crate::artifacts::save_result_json(&run_dir, value);
        }
        let status = if cancelled {
            "cancelled"
        } else if code == Some(0) {
            "done"
        } else {
            "failed"
        };
        let detail = if cancelled {
            "Run stopped. The ledger is saved, so you can resume this live run.".to_string()
        } else if status == "done" {
            match active.request.mode {
                Mode::Run => "Profile and report saved.".to_string(),
                Mode::Instant => "Instant profile saved.".to_string(),
                Mode::Plan => "Plan generated.".to_string(),
            }
        } else {
            let parsed_error = parsed
                .as_ref()
                .and_then(|v| v.get("error"))
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            let parsed_invalid = parsed
                .as_ref()
                .and_then(|v| v.get("valid"))
                .and_then(|v| v.as_bool())
                == Some(false);
            let tail = active
                .log
                .iter()
                .rev()
                .filter(|line| !line.text.trim().is_empty())
                .take(3)
                .map(|line| line.text.trim())
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect::<Vec<_>>()
                .join(" · ");
            let mut message = if let Some(code) = code {
                format!("Optimizer exited with code {code}.")
            } else {
                "The optimizer stopped before it finished.".to_string()
            };
            if let Some(err) = parsed_error {
                message = format!("{message} {err}");
            } else if parsed_invalid {
                message = format!("{message} The generated config did not pass validation.");
            } else if !tail.is_empty() {
                message = format!("{message} {tail}");
            }
            if message.len() > 400 {
                message.truncate(message.floor_char_boundary(397));
                message.push('…');
            }
            message
        };
        let now = chrono::Local::now().to_rfc3339();
        let updated = if let Some(record) = self
            .s
            .recent
            .iter_mut()
            .find(|record| record.id == active.id)
        {
            record.status = status.to_string();
            record.detail = detail.clone();
            record.updated = now.clone();
            record.clone()
        } else {
            let model_name = active
                .request
                .model_path()
                .file_name()
                .map(|v| v.to_string_lossy().into_owned())
                .unwrap_or_else(|| "Model".into());
            let record = RunRecord {
                id: active.id.clone(),
                dir: active.request.run_dir.clone(),
                created: active.request.created.clone(),
                updated: now.clone(),
                model: active.request.model.clone(),
                model_name,
                mode: active.request.mode.as_str().to_string(),
                goal: active.request.goal.clone(),
                status: status.to_string(),
                detail: detail.clone(),
                config_path: active.request.config_path.clone(),
                report_path: active.request.report_path.clone(),
            };
            self.s.recent.insert(0, record.clone());
            record
        };
        settings::upsert_recent(&mut self.s.recent, updated.clone());
        let result = artifacts::load_result(&run_dir, Some(updated));
        self.s.show_log = status != "done";
        self.s.selected_trial = None;
        self.s.result = Some(result);
        self.s.page = Page::Result;
        if status == "done" {
            self.notice(
                "The optimizer finished. Review the generated profile below.",
                false,
            );
        } else if status == "cancelled" {
            self.notice("Run stopped. You can resume it from the Runs page.", false);
        } else {
            self.notice(
                "The optimizer failed. Open the log below for details.",
                true,
            );
        }
        cx.notify();
    }

    pub fn request_run(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.clear_notice();
        let root_ok = self.s.report.as_ref().is_some_and(|r| {
            install::report_matches(r, &self.s.settings.root, &self.s.settings.python)
        });
        if !root_ok {
            self.notice(
                "Check the Basalt install in Settings before starting a run.",
                true,
            );
            return;
        }
        let Some(model) = self.selected_model() else {
            self.notice("Choose a .basalt model pack first.", true);
            return;
        };
        let _ = model;
        if let Err(e) = optimizer::validate_options(&self.s.form) {
            self.notice(e, true);
            return;
        }
        if self.s.form.mode == Mode::Run && !self.s.report.as_ref().is_some_and(|r| r.live_ready) {
            self.notice(
                "Live runs need bin/basalt-bench. Add it to the Basalt install, or use Instant profile or Preview plan.",
                true,
            );
            return;
        }
        if self.s.form.mode == Mode::Run {
            self.s.modal = Some(Modal::Confirm(PickPurpose::ConfirmRun));
            self.s.pending_confirm = Some(PickPurpose::ConfirmRun);
            window.focus(&self.focus);
            cx.notify();
        } else {
            self.start_run(window, cx);
        }
    }

    pub fn start_run(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(report) = self.s.report.clone() else {
            self.notice("Check the Basalt install first.", true);
            return;
        };
        if !install::report_matches(&report, &self.s.settings.root, &self.s.settings.python) {
            self.notice(
                "The Basalt install changed since it was checked. Check it again in Settings.",
                true,
            );
            return;
        }
        if self.s.form.mode == Mode::Run && !report.live_ready {
            self.notice("Live runs need bin/basalt-bench.", true);
            return;
        }
        let model = match self.selected_model() {
            Some(m) => m,
            None => {
                self.notice("Choose a .basalt model pack first.", true);
                return;
            }
        };
        let model_buf = PathBuf::from(&model.path);
        let runs_base = PathBuf::from(&self.s.settings.runs_dir);
        let request = match optimizer::prepare_request(
            &report.root,
            &model_buf,
            &self.s.form,
            &self.s.settings.python,
            &runs_base,
        ) {
            Ok(request) => request,
            Err(e) => {
                self.notice(e, true);
                return;
            }
        };
        let now = chrono::Local::now().to_rfc3339();
        let record = RunRecord {
            id: request.id.clone(),
            dir: request.run_dir.clone(),
            created: request.created.clone(),
            updated: now,
            model: request.model.clone(),
            model_name: model.name.clone(),
            mode: request.mode.as_str().to_string(),
            goal: request.goal.clone(),
            status: "running".into(),
            detail: "Starting the optimizer…".into(),
            config_path: request.config_path.clone(),
            report_path: request.report_path.clone(),
        };
        settings::upsert_recent(&mut self.s.recent, record);
        self.spawn_request(request, window, cx);
    }

    fn spawn_request(&mut self, request: RunRequest, window: &mut Window, cx: &mut Context<Self>) {
        let root = request.root_path();
        let program = install::optimizer_path(&root);
        let log_path = Path::new(&request.run_dir).join("forge-output.log");
        let (tx, rx) = async_channel::unbounded::<ProcessEvent>();
        let control =
            match process::spawn_streaming(&program, &request.args, &root, tx, Some(log_path)) {
                Ok(control) => control,
                Err(e) => {
                    let now = chrono::Local::now().to_rfc3339();
                    if let Some(record) = self.s.recent.iter_mut().find(|r| r.id == request.id) {
                        record.status = "failed".into();
                        record.detail = e.clone();
                        record.updated = now;
                        let updated = record.clone();
                        settings::upsert_recent(&mut self.s.recent, updated);
                    }
                    self.notice(format!("Could not start the optimizer. {e}"), true);
                    self.s.page = Page::Optimize;
                    return;
                }
            };
        let app_tx = self.events.clone();
        let run_id = request.id.clone();
        std::thread::spawn(move || {
            while let Ok(event) = rx.recv_blocking() {
                if app_tx
                    .send_blocking(AppEvent::Process {
                        run_id: run_id.clone(),
                        event,
                    })
                    .is_err()
                {
                    break;
                }
            }
        });
        self.s.result = None;
        self.s.selected_trial = None;
        self.s.show_log = false;
        self.s.active_run = Some(ActiveRun {
            id: request.id.clone(),
            request,
            control,
            started: std::time::Instant::now(),
            live_trials: Vec::new(),
            log: Vec::new(),
            best_tg: 0.0,
            best_pp: 0.0,
            max_ctx: 0,
        });
        self.s.page = Page::Run;
        self.s.notice = None;
        window.focus(&self.focus);
        cx.notify();
    }

    pub fn confirm_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let modal = self.s.modal.take();
        self.s.pending_confirm = None;
        match modal {
            Some(Modal::Confirm(PickPurpose::ConfirmRun)) => {
                self.start_run(window, cx);
            }
            Some(Modal::Confirm(PickPurpose::ConfirmStop)) => {
                if let Some(active) = &self.s.active_run {
                    active.control.stop();
                    if let Some(record) = self.s.recent.iter_mut().find(|r| r.id == active.id) {
                        record.detail = "Stopping…".into();
                        record.updated = chrono::Local::now().to_rfc3339();
                    }
                    settings::save_recent(&self.s.recent).ok();
                    self.notice("Stopping the optimizer and its benchmark processes…", false);
                }
                window.focus(&self.focus);
            }
            _ => {}
        }
        cx.notify();
    }

    pub fn ask_stop(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.s.active_run.is_some() {
            self.s.modal = Some(Modal::Confirm(PickPurpose::ConfirmStop));
            self.s.pending_confirm = Some(PickPurpose::ConfirmStop);
            window.focus(&self.focus);
            cx.notify();
        }
    }

    pub fn resume_record(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.clear_notice();
        if self.s.active_run.is_some() {
            self.notice("Stop the current run before resuming another.", true);
            return;
        }
        let Some(record) = self.s.recent.iter().find(|r| r.id == id).cloned() else {
            self.notice("That run is no longer in the list.", true);
            return;
        };
        let Some(request) = artifacts::load_request(Path::new(&record.dir)) else {
            self.notice("The saved run request is missing.", true);
            return;
        };
        if request.mode != Mode::Run {
            self.notice("Only live optimizer runs can be resumed.", true);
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
        let args = match optimizer::resume_args(&request) {
            Ok(args) => args,
            Err(e) => {
                self.notice(e, true);
                return;
            }
        };
        let mut resume_request = request;
        resume_request.args = args;
        let now = chrono::Local::now().to_rfc3339();
        if let Some(slot) = self.s.recent.iter_mut().find(|r| r.id == id) {
            slot.status = "running".into();
            slot.detail = "Resuming…".into();
            slot.updated = now;
        }
        settings::save_recent(&self.s.recent).ok();
        self.spawn_request(resume_request, window, cx);
    }

    pub fn open_record(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.s.active_run.as_ref().is_some_and(|run| run.id == id) {
            self.s.page = Page::Run;
            cx.notify();
            return;
        }
        let Some(record) = self.s.recent.iter().find(|r| r.id == id).cloned() else {
            return;
        };
        let dir = record.dir.clone();
        let result = artifacts::load_result(Path::new(&dir), Some(record));
        self.s.show_log = result.status != "done";
        self.s.selected_trial = None;
        self.s.result = Some(result);
        self.s.page = Page::Result;
        window.focus(&self.focus);
        cx.notify();
    }

    pub fn open_picker(&mut self, mode: PickerMode, window: &mut Window, cx: &mut Context<Self>) {
        let start = match mode {
            PickerMode::Install => {
                let p = PathBuf::from(&self.s.settings.root);
                if p.is_file() {
                    p.parent()
                        .map(|x| x.to_path_buf())
                        .unwrap_or_else(picker::home_path)
                } else if p.is_dir() {
                    p
                } else {
                    picker::home_path()
                }
            }
            PickerMode::Model => {
                let last = PathBuf::from(&self.s.settings.last_model_dir);
                if last.is_dir() {
                    last
                } else {
                    let models = PathBuf::from(&self.s.settings.root).join("models");
                    if models.is_dir() {
                        models
                    } else if let Some(parent) = PathBuf::from(&self.s.settings.model_path).parent()
                        && parent.is_dir()
                    {
                        parent.to_path_buf()
                    } else {
                        picker::home_path()
                    }
                }
            }
            PickerMode::OutputFolder => {
                let dir = PathBuf::from(&self.s.settings.runs_dir);
                let _ = fs::create_dir_all(&dir);
                if dir.is_dir() {
                    dir
                } else {
                    picker::home_path()
                }
            }
        };
        self.s.modal = Some(Modal::Picker);
        self.s.picker = PickerState {
            serial: self.s.picker.serial,
            mode,
            path_text: start.to_string_lossy().into_owned(),
            filter: String::new(),
            listing: None,
            selected_file: None,
            loading: true,
            error: None,
        };
        let path_text = self.s.picker.path_text.clone();
        self.set_input("picker-path", &path_text, cx);
        self.set_input("picker-filter", "", cx);
        window.focus(&self.focus);
        self.picker_load(start, cx);
    }

    fn picker_load(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.s.picker.serial += 1;
        let serial = self.s.picker.serial;
        let mode = self.s.picker.mode;
        self.s.picker.loading = true;
        self.s.picker.error = None;
        self.s.picker.selected_file = None;
        let sender = self.events.clone();
        std::thread::spawn(move || {
            let listing = picker::list_dir(&path, mode);
            let _ = sender.send_blocking(AppEvent::Listing { serial, listing });
        });
        cx.notify();
    }

    pub fn picker_browse(&mut self, path: String, cx: &mut Context<Self>) {
        let path = path.trim().to_string();
        if path.is_empty() {
            self.s.picker.error = Some("Type a folder path.".into());
            return;
        }
        self.set_input("picker-path", &path, cx);
        self.s.picker.path_text = path.clone();
        self.set_input("picker-filter", "", cx);
        self.s.picker.filter.clear();
        let path_buf = install::expand_path(&path);
        self.picker_load(path_buf, cx);
    }

    pub fn picker_up(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if let Some(parent) = self
            .s
            .picker
            .listing
            .as_ref()
            .and_then(|list| list.parent.clone())
        {
            let path = PathBuf::from(&parent);
            self.set_input("picker-path", &parent, cx);
            self.s.picker.path_text = parent;
            self.picker_load(path, cx);
        }
    }

    pub fn picker_open_dir(&mut self, path: String, cx: &mut Context<Self>) {
        let path_buf = PathBuf::from(&path);
        self.set_input("picker-path", &path, cx);
        self.s.picker.path_text = path;
        self.set_input("picker-filter", "", cx);
        self.s.picker.filter.clear();
        self.picker_load(path_buf, cx);
    }

    pub fn picker_select_file(&mut self, path: &str, cx: &mut Context<Self>) {
        if self.s.picker.selected_file.as_deref() == Some(path) {
            self.s.picker.selected_file = None;
        } else {
            self.s.picker.selected_file = Some(path.to_string());
        }
        cx.notify();
    }

    pub fn confirm_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mode = self.s.picker.mode;
        let current = self.s.picker.listing.as_ref().and_then(|list| {
            (!list.error.is_some() && !list.path.is_empty()).then(|| list.path.clone())
        });
        let selected = self.s.picker.selected_file.clone();
        let path = match mode {
            PickerMode::Model => match selected {
                Some(p) => p,
                None => {
                    self.s.picker.error = Some("Choose a .basalt file.".into());
                    cx.notify();
                    return;
                }
            },
            PickerMode::Install => selected.or(current).unwrap_or_default(),
            PickerMode::OutputFolder => current.unwrap_or_default(),
        };
        if path.trim().is_empty() {
            self.s.picker.error = Some("Choose a folder first.".into());
            cx.notify();
            return;
        }
        match mode {
            PickerMode::Model => {
                self.s.modal = None;
                self.select_model(&path, window, cx);
            }
            PickerMode::OutputFolder => {
                self.s.settings.runs_dir = path.clone();
                let _ = fs::create_dir_all(Path::new(&path));
                match self.s.settings.save() {
                    Ok(()) => self.notice(format!("Runs folder set to {path}"), false),
                    Err(e) => self.notice(format!("Could not save settings: {e}"), true),
                }
                self.s.modal = None;
                window.focus(&self.focus);
                cx.notify();
            }
            PickerMode::Install => {
                self.s.settings.root = path.clone();
                self.set_input("install-path", &path, cx);
                self.s.modal = None;
                window.focus(&self.focus);
                self.validate_install(cx);
            }
        }
    }

    pub fn picker_confirm_label(&self) -> &'static str {
        match self.s.picker.mode {
            PickerMode::Model => "Use model",
            PickerMode::Install if self.s.picker.selected_file.is_some() => "Use this file",
            PickerMode::Install => "Use this folder",
            PickerMode::OutputFolder => "Use this folder",
        }
    }

    pub fn picker_can_confirm(&self) -> bool {
        let listing_ok = self
            .s
            .picker
            .listing
            .as_ref()
            .is_some_and(|l| l.error.is_none() && !l.path.is_empty());
        match self.s.picker.mode {
            PickerMode::Model => self.s.picker.selected_file.is_some(),
            PickerMode::Install => listing_ok || self.s.picker.selected_file.is_some(),
            PickerMode::OutputFolder => listing_ok,
        }
    }

    pub fn save_settings(&mut self, cx: &mut Context<Self>) {
        let _ = fs::create_dir_all(Path::new(&self.s.settings.runs_dir));
        match self.s.settings.save() {
            Ok(()) => self.notice("Settings saved.", false),
            Err(e) => self.notice(format!("Could not save settings: {e}"), true),
        }
        cx.notify();
    }

    pub fn open_path(&mut self, path: &Path, cx: &mut Context<Self>) {
        if let Err(e) = open::open_path(path) {
            self.notice(e, true);
        }
        cx.notify();
    }

    pub fn copy_text(&mut self, text: String, message: &'static str, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.notice(message, false);
        cx.notify();
    }

    pub fn set_form_mode(&mut self, mode: Mode, cx: &mut Context<Self>) {
        self.s.form.mode = mode;
        self.clear_notice();
        cx.notify();
    }

    pub fn set_form_goal(&mut self, goal: crate::optimizer::Goal, cx: &mut Context<Self>) {
        self.s.form.goal = goal;
        cx.notify();
    }

    pub fn set_min_kv(&mut self, kv: crate::optimizer::KvFloor, cx: &mut Context<Self>) {
        self.s.form.min_kv = kv;
        cx.notify();
    }

    pub fn set_ceiling(&mut self, ceiling: crate::optimizer::Ceiling, cx: &mut Context<Self>) {
        self.s.form.ceiling = ceiling;
        cx.notify();
    }

    pub fn toggle_bool(&mut self, key: &'static str, cx: &mut Context<Self>) {
        match key {
            "screen" => self.s.form.screen = !self.s.form.screen,
            "confirm" => self.s.form.confirm = !self.s.form.confirm,
            "exhaustive" => self.s.form.exhaustive = !self.s.form.exhaustive,
            "experimental" => self.s.form.include_experimental = !self.s.form.include_experimental,
            "lossy" => self.s.form.allow_lossy = !self.s.form.allow_lossy,
            "noprune" => self.s.form.no_fit_prune = !self.s.form.no_fit_prune,
            "full" => self.s.form.full = !self.s.form.full,
            "advanced" => self.s.advanced_open = !self.s.advanced_open,
            _ => {}
        }
        cx.notify();
    }
}

impl Render for Forge {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let window_width = window.viewport_size().width;
        let body = if self.s.page == Page::Setup {
            self.setup_page(cx)
        } else {
            let content = match self.s.page {
                Page::Optimize => self.optimize_page(window_width, cx),
                Page::Run => self.run_page(cx),
                Page::Result => self.result_page(window_width, cx),
                Page::Runs => self.runs_page(cx),
                Page::Settings => self.settings_page(cx),
                Page::Setup => unreachable!(),
            };
            row()
                .size_full()
                .items_start()
                .bg(rgb(BG))
                .font_family("Geist")
                .child(self.sidebar(window_width, cx))
                .child(
                    col()
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .overflow_hidden()
                        .child(content),
                )
        };
        let mut root = col()
            .relative()
            .size_full()
            .overflow_hidden()
            .bg(rgb(BG))
            .font_family("Geist")
            .text_color(rgb(FG))
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|ui, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    ui.escape(window, cx);
                } else if event.keystroke.key == "enter"
                    && matches!(ui.s.modal, Some(Modal::Confirm(_)))
                {
                    ui.confirm_modal(window, cx);
                }
            }))
            .child(body);
        if let Some(notice) = &self.s.notice {
            let color = if notice.error { RED } else { GREEN };
            root = root.child(
                row()
                    .absolute()
                    .right(px(22.))
                    .bottom(px(20.))
                    .max_w(px(460.))
                    .gap(px(10.))
                    .px(px(14.))
                    .py(px(10.))
                    .rounded(px(8.))
                    .bg(rgb(0x1c1e22))
                    .border_1()
                    .border_color(rgb(color))
                    .occlude()
                    .child(label(notice.text.clone(), 13.5, FG).flex_1())
                    .child(action(
                        cx,
                        "notice-close",
                        secondary_button("OK").h(px(28.)).px(px(10.)),
                        |ui, _, cx| {
                            ui.clear_notice();
                            cx.notify();
                        },
                    )),
            );
        }
        if self.s.modal.is_some() {
            root = root.child(self.modal_view(window, cx));
        }
        root
    }
}

pub fn content_padding(width: Pixels) -> Pixels {
    if width < px(720.) { px(16.) } else { px(32.) }
}

pub fn window_is_narrow(width: Pixels) -> bool {
    width < px(1140.)
}

impl Forge {
    pub fn page_scroll(&self, id: &'static str, width: Pixels, child: Div) -> Div {
        col().flex_1().min_h_0().min_w_0().h_full().child(
            col()
                .id(id)
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .w_full()
                .items_center()
                .child(
                    div()
                        .w_full()
                        .max_w(px(1000.))
                        .px(content_padding(width))
                        .py(px(24.))
                        .child(child),
                ),
        )
    }

    pub fn page_header(
        &self,
        title: &'static str,
        detail: String,
        right: Option<AnyElement>,
    ) -> Div {
        row()
            .w_full()
            .items_end()
            .justify_between()
            .gap(px(16.))
            .mb(px(20.))
            .child(
                col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(4.))
                    .child(
                        label(title, 30., FG)
                            .font_family("BasaltSemibold")
                            .line_height(px(36.)),
                    )
                    .child(label(detail, 14., SOFT)),
            )
            .when_some(right, |d, r| d.child(r))
    }
}

// Keep the import used for results page helpers.
pub(crate) fn _result_type_hint(_: Option<&ResultData>) {}

pub(crate) fn json_pretty(value: &Value) -> String {
    serde_json::to_string_pretty(value).unwrap_or_else(|_| "{}".into())
}

#[cfg(test)]
mod tests {
    use super::{WINDOW_HEIGHT, WINDOW_MIN_HEIGHT, WINDOW_MIN_WIDTH, WINDOW_WIDTH};
    use std::collections::BTreeSet;
    use std::fs;

    fn collect_ui_source(dir: &std::path::Path, out: &mut String) {
        let mut entries = fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect::<Vec<_>>();
        entries.sort();
        for path in entries {
            if path.is_dir() {
                collect_ui_source(&path, out);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                let content = fs::read_to_string(&path).unwrap();
                let ui_part = content
                    .split_once("\n#[cfg(test)]")
                    .map(|(before, _)| before)
                    .unwrap_or(&content);
                out.push_str(ui_part);
                out.push('\n');
            }
        }
    }

    #[test]
    fn window_defaults_use_native_frame_constants() {
        assert_eq!((WINDOW_WIDTH, WINDOW_HEIGHT), (1280.0, 800.0));
        assert_eq!((WINDOW_MIN_WIDTH, WINDOW_MIN_HEIGHT), (960.0, 640.0));
        let app =
            fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/app.rs"))
                .unwrap();
        let ui_part = app
            .split_once("\n#[cfg(test)]")
            .map(|(before, _)| before)
            .unwrap_or(&app);
        assert!(ui_part.contains("px(WINDOW_WIDTH), px(WINDOW_HEIGHT)"));
        assert!(ui_part.contains("px(WINDOW_MIN_WIDTH), px(WINDOW_MIN_HEIGHT)"));
        assert!(ui_part.contains("titlebar: Some(TitlebarOptions {"));
        assert!(ui_part.contains("title: Some(\"Basalt Forge\""));
        assert!(!ui_part.contains("WindowDecorations::Client"));
    }

    #[test]
    fn bundled_fonts_icons_and_notices_exist_and_are_referenced() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut source = String::new();
        collect_ui_source(&root.join("src"), &mut source);

        let fonts = [
            ("geist.ttf", "Geist"),
            ("geist-mono.ttf", "Geist Mono"),
            ("display.ttf", "BasaltDisplay"),
            ("medium.ttf", "BasaltMedium"),
            ("semibold.ttf", "BasaltSemibold"),
        ];
        for (file, family) in fonts {
            let path = root.join("assets/fonts").join(file);
            assert!(path.is_file(), "missing font {}", path.display());
            assert!(
                fs::metadata(&path).unwrap().len() > 1000,
                "empty font {file}"
            );
            assert!(
                source.contains(&format!("../assets/fonts/{file}")),
                "font {file} is not embedded"
            );
            assert!(
                source.contains(&format!("\"{family}\"")),
                "font family {family} is not used"
            );
        }

        let ofl = fs::read_to_string(root.join("assets/fonts/OFL.txt")).unwrap();
        assert!(ofl.contains("SIL Open Font License"));
        let mit_root = fs::read_to_string(root.join("assets/LICENSE-basalt-desktop.txt")).unwrap();
        let mit_icons =
            fs::read_to_string(root.join("assets/icons/LICENSE-basalt-desktop.txt")).unwrap();
        assert!(mit_root.contains("MIT License"));
        assert_eq!(mit_root, mit_icons);
        assert!(source.contains("SIL Open Font License"));
        assert!(source.contains("MIT"));

        let icons_dir = root.join("assets/icons");
        let mut icon_names = BTreeSet::new();
        for entry in fs::read_dir(&icons_dir).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_some_and(|ext| ext == "svg") {
                let svg = fs::read_to_string(&path).unwrap();
                assert!(svg.contains("<svg"), "invalid svg {}", path.display());
                let name = path.file_stem().unwrap().to_string_lossy().into_owned();
                assert!(
                    source.contains(&format!("\"{name}\"")),
                    "icon {name} is not referenced by the UI"
                );
                icon_names.insert(name);
            }
        }
        let expected: BTreeSet<String> = [
            "bolt", "bulb", "check", "clock", "file", "folder", "gear", "play", "search",
            "sliders", "up", "x",
        ]
        .into_iter()
        .map(String::from)
        .collect();
        assert_eq!(icon_names, expected);

        let icon_literal = regex::Regex::new(r#"icon\("([a-z0-9-]+)"\)"#).unwrap();
        for caps in icon_literal.captures_iter(&source) {
            let name = &caps[1];
            assert!(
                icon_names.contains(name),
                "UI references missing icon asset {name}"
            );
        }
    }
}
