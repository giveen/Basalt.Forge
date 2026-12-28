use crate::artifacts;
use crate::builtin_optimizer;
use crate::input::{self, Input, InputEvent};
use crate::install;
use crate::models::{self, ModelPack};
use crate::open;
use crate::optimizer::{self, FormOptions, Mode, RunRequest};
use crate::picker::{self, PickerMode};
use crate::process::{self, ProcessEvent, StreamKind};
use crate::settings::{self, RunRecord, Settings, WindowPlacement};
use crate::state::*;
use crate::theme::*;
use crate::verify;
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
    ("guide-search", "Search all help topics", false),
    ("default-ram", "Automatic", false),
    ("default-vram", "Automatic", false),
    ("reserve-ram", "Automatic", false),
    ("reserve-vram", "Automatic", false),
    (
        "install-path",
        "Basalt folder, tools folder or basalt binary",
        false,
    ),
    (
        "python",
        "Optional Python override; .venv is used when empty",
        false,
    ),
    (
        "models-dir",
        "Optional models folder; <install>/models is also searched",
        false,
    ),
    ("picker-path", "Path", false),
    ("picker-filter", "Filter by name", false),
    ("serve-port", "Auto (prefer 8080)", false),
    (
        "compare-config",
        "Optional path to a trusted Basalt profile (.json)",
        false,
    ),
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
pub const WINDOW_MARGIN: f32 = 48.0;

#[derive(Clone, Copy)]
enum RunResume<'a> {
    Continue,
    RetryFlagged,
    RetryTrial(&'a str),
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

// Keep a run on the group its placement preview showed instead of probing again.
fn bind_previewed_peer_group(options: &mut FormOptions, cards: &str) {
    if options.mode != Mode::Run
        || requested_placement(options) != Some("peer")
        || optimizer::peer_devices(&options.pins).is_some()
        || cards.split(',').count() < 2
        || options.factors.lines().any(|line| {
            line.split_once('=')
                .is_some_and(|(k, _)| k.trim() == "gpu_topology")
        })
    {
        return;
    }
    let mut bound = options.clone();
    if !bound.pins.is_empty() {
        bound.pins.push('\n');
    }
    bound.pins.push_str(&format!("peer_devices={cards}"));
    if optimizer::validate_options(&bound).is_ok() {
        *options = bound;
    }
}

pub struct Forge {
    pub s: ForgeState,
    pub inputs: HashMap<&'static str, Entity<Input>>,
    events: Sender<AppEvent>,
    verify_control: Option<(String, std::sync::Arc<process::ChildControl>)>,
    pub focus: FocusHandle,
    window_dirty: bool,
    _subs: Vec<Subscription>,
}

fn verify_is_current(control_id: Option<&str>, open_id: Option<&str>) -> bool {
    control_id.is_some() && control_id == open_id
}

fn bounds_tuple(bounds: Bounds<Pixels>) -> (f32, f32, f32, f32) {
    (
        f32::from(bounds.origin.x),
        f32::from(bounds.origin.y),
        f32::from(bounds.size.width),
        f32::from(bounds.size.height),
    )
}

pub(crate) fn resolve_window_placement(
    saved: &WindowPlacement,
    displays: &[(f32, f32, f32, f32)],
    primary: (f32, f32, f32, f32),
) -> WindowPlacement {
    let valid_size = saved.width.is_finite()
        && saved.height.is_finite()
        && saved.width >= WINDOW_MIN_WIDTH
        && saved.height >= WINDOW_MIN_HEIGHT;
    let (width, height) = if valid_size {
        (saved.width, saved.height)
    } else {
        (WINDOW_WIDTH, WINDOW_HEIGHT)
    };
    if valid_size
        && saved.x.is_finite()
        && saved.y.is_finite()
        && let Some(&(dx, dy, dw, dh)) = displays.iter().find(|&&(dx, dy, dw, dh)| {
            saved.x < dx + dw && saved.x + width > dx && saved.y < dy + dh && saved.y + height > dy
        })
    {
        let width = width.min(dw.max(WINDOW_MIN_WIDTH));
        let height = height.min((dh - WINDOW_MARGIN).max(WINDOW_MIN_HEIGHT));
        let max_x = (dx + dw - width).max(dx);
        let max_y = (dy + dh - height).max(dy);
        return WindowPlacement {
            x: saved.x.clamp(dx, max_x),
            y: saved.y.clamp(dy, max_y),
            width,
            height,
        };
    }
    let (dx, dy, dw, dh) = primary;
    let width = width.min(dw.max(WINDOW_MIN_WIDTH));
    let height = height.min((dh - 2.0 * WINDOW_MARGIN).max(WINDOW_MIN_HEIGHT));
    WindowPlacement {
        x: dx + WINDOW_MARGIN.min((dw - width).max(0.0)),
        y: dy + WINDOW_MARGIN.min((dh - height).max(0.0)),
        width,
        height,
    }
}

#[cfg(any(target_os = "linux", test))]
fn should_use_x11(display: Option<&str>, native_retry: bool) -> bool {
    !native_retry && display.is_some_and(|value| !value.is_empty())
}

#[cfg(target_os = "linux")]
const NATIVE_RETRY: &str = "--forge-native-wayland";

#[cfg(target_os = "linux")]
const GPU_RETRY: &str = "--forge-x11-device";

#[cfg(target_os = "linux")]
fn prefer_x11_for_window_position() -> (bool, Option<std::ffi::OsString>) {
    let wayland = std::env::var_os("WAYLAND_DISPLAY").filter(|s| !s.is_empty());
    let x11 = should_use_x11(
        std::env::var("DISPLAY").ok().as_deref(),
        wayland.is_some() && std::env::args_os().any(|arg| arg == NATIVE_RETRY),
    );
    if x11 {
        // SAFETY: called once before the app starts threads. Native Wayland
        // does not let clients place windows, so use XWayland for placement.
        unsafe {
            std::env::remove_var("WAYLAND_DISPLAY");
        }
    }
    (x11, wayland.filter(|_| x11))
}

pub(crate) fn run() {
    #[cfg(target_os = "linux")]
    let (x11_positioning, wayland_fallback) = prefer_x11_for_window_position();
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
                    // Defer quit out of the X11 close callback, which still holds
                    // the X11 client state borrow during this notification.
                    cx.spawn(async move |cx| {
                        let _ = cx.update(|cx| cx.quit());
                    })
                    .detach();
                }
            })
            .detach();
            let settings = Settings::load();
            let displays: Vec<(f32, f32, f32, f32)> = cx
                .displays()
                .iter()
                .map(|display| bounds_tuple(display.bounds()))
                .collect();
            let primary = cx
                .primary_display()
                .map(|display| bounds_tuple(display.bounds()))
                .or_else(|| displays.first().copied())
                .unwrap_or((0.0, 0.0, WINDOW_WIDTH, WINDOW_HEIGHT));
            let placement = resolve_window_placement(&settings.window, &displays, primary);
            #[cfg(target_os = "linux")]
            let target_position = (placement.x.round() as i32, placement.y.round() as i32);
            let bounds = Bounds::new(
                point(px(placement.x), px(placement.y)),
                size(px(placement.width), px(placement.height)),
            );
            let opened = cx.open_window(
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
                move |window, cx| {
                    let view = cx.new(|cx| Forge::new(window, cx, settings));
                    let close_view = view.clone();
                    window.on_window_should_close(cx, move |window, cx| {
                        close_view.update(cx, |ui, cx| {
                            if let Some(purpose) = close_prompt(
                                ui.settings_dirty(),
                                ui.s.active_run.is_some() || ui.verify_control.is_some(),
                            ) {
                                ui.s.modal = Some(Modal::Confirm(purpose));
                                window.focus(&ui.focus);
                                cx.notify();
                                return false;
                            }
                            ui.capture_window_bounds(window);
                            ui.persist_window();
                            true
                        })
                    });
                    view
                },
            );
            #[cfg(target_os = "linux")]
            if let (Err(error), Some(display)) = (&opened, wayland_fallback) {
                use std::os::unix::process::CommandExt;
                // GPUI chooses its device and backend at startup. Preserve
                // desktop-managed borders if another GPU can present to X11.
                let exe = std::env::current_exe().expect("Locate Basalt Forge for display retry");
                let mut restart = std::process::Command::new(exe);
                restart
                    .args(std::env::args_os().skip(1))
                    .env("WAYLAND_DISPLAY", display);
                let retried = std::env::args_os().any(|arg| arg == GPU_RETRY);
                if !retried
                    && std::env::var_os("ZED_DEVICE_ID").is_none()
                    && let Some(id) = crate::x11_position::presentation_device()
                {
                    eprintln!("X11 window failed ({error:#}), retrying with display GPU {id:#x}");
                    restart
                        .arg(GPU_RETRY)
                        .env("ZED_DEVICE_ID", format!("{id:#x}"));
                } else {
                    eprintln!("X11 window failed ({error:#}), retrying on Wayland");
                    if retried {
                        restart.env_remove("ZED_DEVICE_ID");
                    }
                    restart.arg(NATIVE_RETRY);
                }
                let error = restart.exec();
                panic!("Could not restart Basalt Forge: {error}");
            }
            opened.expect("Could not open Basalt Forge");
            #[cfg(target_os = "linux")]
            if x11_positioning {
                crate::x11_position::reposition_after_map(
                    std::process::id(),
                    target_position.0,
                    target_position.1,
                );
            }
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
    fn new(window: &mut Window, cx: &mut Context<Self>, settings: Settings) -> Self {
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
                    "install-path" | "python" | "models-dir" | "picker-path" | "pins" | "factors"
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
        let saved_settings = settings.clone();
        let (recent, history_notice) = settings::load_recent();
        if !recent.is_empty() {
            let history = recent.clone();
            let sender = events.clone();
            std::thread::spawn(move || {
                let _ = sender.send_blocking(AppEvent::HistoryMetadata(models::history_metadata(
                    &history,
                )));
            });
        }
        let s = ForgeState {
            bootstrapping: !settings.root.trim().is_empty(),
            form: settings.defaults.form(),
            reserves: settings.defaults.reserves.clone(),
            settings,
            saved_settings,
            recent,
            history_notice,
            page: Page::Setup,
            ..Default::default()
        };
        let mut ui = Self {
            s,
            inputs,
            events,
            verify_control: None,
            focus,
            window_dirty: false,
            _subs: Vec::new(),
        };
        ui.set_input("install-path", &ui.s.settings.root.clone(), cx);
        ui.set_input("python", &ui.s.settings.python.clone(), cx);
        ui.set_input("models-dir", &ui.s.settings.models_dir.clone(), cx);
        ui.sync_defaults(cx);
        ui.sync_reserves(cx);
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
        let bounds_sub = cx.observe_window_bounds(window, |ui, window, _cx| {
            ui.capture_window_bounds(window);
        });
        ui._subs.push(bounds_sub);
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
                let result = this.update_in(cx, |ui, window, cx| {
                    if fs::remove_dir(settings::data_dir().join("activate-window")).is_ok() {
                        cx.activate(true);
                        window.activate_window();
                    }
                    let mut changed = false;
                    if let Some(notice) = &ui.s.notice {
                        let limit = if notice.error {
                            Duration::from_secs(20)
                        } else {
                            Duration::from_secs(3)
                        };
                        if notice.result_id.is_none() && notice.shown_at.elapsed() > limit {
                            ui.s.notice = None;
                            changed = true;
                        }
                    }
                    if ui.window_dirty {
                        ui.window_dirty = false;
                        ui.persist_window();
                    }
                    if ui.s.active_run.is_some() || changed {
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

    fn capture_window_bounds(&mut self, window: &Window) {
        let WindowBounds::Windowed(bounds) = window.window_bounds() else {
            return;
        };
        let placement = WindowPlacement {
            x: f32::from(bounds.origin.x),
            y: f32::from(bounds.origin.y),
            width: f32::from(bounds.size.width),
            height: f32::from(bounds.size.height),
        };
        if !placement.width.is_finite()
            || !placement.height.is_finite()
            || placement.width < WINDOW_MIN_WIDTH
            || placement.height < WINDOW_MIN_HEIGHT
        {
            return;
        }
        if placement != self.s.settings.window {
            self.s.settings.window = placement;
            self.window_dirty = true;
        }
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

    pub fn field_inline(&self, key: &'static str) -> Div {
        div().w_full().min_w_0().child(self.inputs[key].clone())
    }

    pub fn settings_dirty(&self) -> bool {
        !self.s.settings.form_matches(&self.s.saved_settings)
    }

    fn persist_window(&mut self) {
        if let Err(error) = self.s.saved_settings.save_window(
            self.s.settings.window,
            &settings::data_dir().join("settings.json"),
        ) {
            self.notice(format!("Could not save window placement: {error}"), true);
        }
    }

    fn persist_settings(&mut self) -> Result<(), String> {
        self.s.settings.save().map_err(|e| e.to_string())?;
        self.s.saved_settings = self.s.settings.clone();
        Ok(())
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
        // Invalidate stale checks before a background result can overwrite user edits.
        if matches!(ev, InputEvent::Changed)
            && ((key == "install-path" && value != self.s.settings.root)
                || (key == "python" && value != self.s.settings.python))
        {
            self.s.validate_serial += 1;
            self.s.report = None;
            self.s.validating = false;
            self.s.install_error = None;
        }
        match ev {
            InputEvent::Changed => match key {
                "guide-search" => {
                    self.s.guide_search = value;
                    self.s.guide_result = None;
                }
                "default-ram" => self.s.settings.defaults.reserves.ram = value,
                "default-vram" => self.s.settings.defaults.reserves.vram = value,
                "reserve-ram" => self.s.reserves.ram = value,
                "reserve-vram" => self.s.reserves.vram = value,
                "install-path" => self.s.settings.root = value,
                "python" => self.s.settings.python = value,
                "models-dir" => self.s.settings.models_dir = value,
                "picker-path" => self.s.picker.path_text = value,
                "picker-filter" => self.s.picker.filter = value,
                "serve-port" => self.s.form.serve_port = value,
                "compare-config" => self.s.form.compare_config = value,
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
                "models-dir" if self.s.page != Page::Settings => {
                    let _ = self.persist_settings();
                    self.discover_models(cx);
                }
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
            result_id: None,
        });
    }

    pub fn notice_result(&mut self, text: impl Into<String>, error: bool, result_id: String) {
        self.s.notice = Some(Notice {
            text: text.into(),
            error,
            shown_at: std::time::Instant::now(),
            result_id: Some(result_id),
        });
    }

    pub fn clear_notice(&mut self) {
        self.s.notice = None;
    }

    fn reset_verify(&mut self) {
        if let Some((_, control)) = self.verify_control.take() {
            control.stop();
        }
        self.s.verify = None;
        self.s.verify_serial = self.s.verify_serial.wrapping_add(1);
    }

    pub fn verify_running(&self) -> bool {
        let control_id = self.verify_control.as_ref().map(|(id, _)| id.as_str());
        let open_id = self
            .s
            .result
            .as_ref()
            .and_then(|res| res.request.as_ref().map(|r| r.id.as_str()));
        verify_is_current(control_id, open_id)
    }

    pub fn ask_verify(&mut self, extended: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.s.modal = Some(Modal::Confirm(PickPurpose::ConfirmVerify(extended)));
        window.focus(&self.focus);
        cx.notify();
    }

    pub fn verify_profile(&mut self, extended: bool, cx: &mut Context<Self>) {
        if self.s.active_run.is_some() {
            self.notice("Stop the active run before checking a profile.", true);
            return;
        }
        if self.verify_control.is_some() {
            self.notice("A profile check is already running.", false);
            return;
        }
        let Some(res) = self.s.result.as_ref() else {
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
            self.s.report.as_ref(),
            &self.s.settings.root,
            &self.s.settings.python,
        )
        .cloned();
        let (root, python, python_override) = match &current {
            Some(report) => (
                report.root.clone(),
                std::path::PathBuf::from(&report.python),
                self.s.settings.python.clone(),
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
        self.s.verify_serial = self.s.verify_serial.wrapping_add(1);
        let serial = self.s.verify_serial;
        self.s.result_tab = crate::state::ResultTab::Diagnostics;
        self.s.verify = Some(VerifyState {
            environment,
            extended,
            serial,
        });
        self.clear_notice();
        self.notice("Checking the saved profile…", false);
        let (tx, rx) = async_channel::unbounded();
        let mut args = verify::verify_args(&script, &root, &config_path);
        if extended {
            args.extend(["--sustained".into(), "--quality".into()]);
        }
        if request.options.advanced_logging {
            args.extend(["--log-dir".into(), request.run_dir.clone()]);
        }
        match process::spawn_streaming(&python, &args, &root, tx, None) {
            Ok(control) => self.verify_control = Some((request.id, control)),
            Err(error) => {
                self.finish_check(Err(error), cx);
                return;
            }
        }
        let sender = self.events.clone();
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
                let _ = std::fs::remove_file(path);
            }
            if let Some(result) = result {
                let _ = sender.send_blocking(AppEvent::Verified { serial, result });
            }
        });
        cx.notify();
    }

    pub fn escape(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.s.modal.is_some() {
            self.close_modal(window, cx);
            return;
        }
        if self.s.selected_trial.is_some() {
            self.s.selected_trial = None;
            cx.notify();
        }
    }

    pub fn close_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.s.dismiss_modal();
        window.focus(&self.focus);
        cx.notify();
    }

    pub fn open_install_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.s.settings_tab = SettingsTab::Installation;
        self.navigate(Page::Settings, window, cx);
    }

    pub fn navigate(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        if page == Page::Run && self.s.active_run.is_none() {
            return;
        }
        if self.s.page == Page::Settings && page != Page::Settings && self.settings_dirty() {
            self.s.modal = Some(Modal::Confirm(PickPurpose::DiscardSettings(page)));
            window.focus(&self.focus);
            cx.notify();
            return;
        }
        if page == Page::Runs {
            if self.s.unseen_run {
                self.s.history_latest = true;
                self.s.history_offset = 0;
                if self.s.history_model.is_none() {
                    self.s.history_model = self.s.recent.first().map(|r| r.model.clone());
                }
            }
            self.s.unseen_run = false;
        }
        if page == Page::Guide && self.s.page != Page::Guide {
            self.s.guide_return = Some(self.s.page);
        }
        self.s.page = page;
        if page == Page::Result
            && let Some(res) = self.s.result.as_mut()
        {
            res.refresh_checks(self.s.report.as_ref());
        }
        if page == Page::Optimize
            && !self.s.settings.root.is_empty()
            && self.s.models_root
                != format!("{}\n{}", self.s.settings.root, self.s.settings.models_dir)
        {
            self.discover_models(cx);
        }
        window.focus(&self.focus);
        cx.notify();
    }

    pub fn validate_install(&mut self, cx: &mut Context<Self>) {
        let input = self.s.settings.root.trim().to_string();
        if input.is_empty() {
            self.s.install_error =
                Some("Choose the Basalt folder, tools folder or basalt binary.".into());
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

    pub fn refresh_community(&mut self, cx: &mut Context<Self>) {
        if self.s.refreshing_community {
            return;
        }
        let Some(report) = self.s.report.as_ref().filter(|r| r.valid) else {
            self.notice("Validate your installation to select Python first.", true);
            return;
        };
        self.s.refreshing_community = true;
        let python = report.python.clone();
        let sender = self.events.clone();
        std::thread::spawn(move || {
            let result = builtin_optimizer::ensure_extracted().and_then(|root| {
                let output = std::process::Command::new(python)
                    .args(["-I", "-X", "utf8"])
                    .arg(root.join("refresh_community.py"))
                    .output()
                    .map_err(|e| e.to_string())?;
                if output.status.success() {
                    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
                } else {
                    Err(String::from_utf8_lossy(&output.stderr).trim().to_owned())
                }
            });
            let _ = sender.send_blocking(AppEvent::CommunityUpdated(result));
        });
        cx.notify();
    }

    pub fn rescan_models(&mut self, cx: &mut Context<Self>) {
        if !self.s.settings.model_path.trim().is_empty() {
            self.s.settings.model_path.clear();
            if let Err(e) = self.persist_settings() {
                self.notice(format!("Could not save settings: {e}"), true);
            }
        }
        self.discover_models(cx);
    }

    pub fn discover_models(&mut self, cx: &mut Context<Self>) {
        let root = self.s.settings.root.clone();
        if root.trim().is_empty() {
            return;
        }
        self.s.scanning = true;
        self.s.models_serial += 1;
        let serial = self.s.models_serial;
        let models_dir = self.s.settings.models_dir.clone();
        let last_model_dir = self.s.settings.last_model_dir.clone();
        let report = self
            .s
            .report
            .as_ref()
            .filter(|r| r.valid && r.root == Path::new(&root))
            .cloned();
        let key = format!("{root}\n{models_dir}");
        let sender = self.events.clone();
        std::thread::spawn(move || {
            let root_path = PathBuf::from(&root);
            let mut extra = Vec::new();
            if !models_dir.trim().is_empty() {
                extra.push(models_dir);
            } else if !last_model_dir.trim().is_empty() {
                extra.push(last_model_dir);
            }
            let mut models = models::discover(&root_path, &extra);
            let scanned = report
                .map(|r| {
                    install::scan_metadata(&r, &mut models).unwrap_or_else(|err| {
                        eprintln!("Could not read model metadata: {err}");
                        Default::default()
                    })
                })
                .unwrap_or_default();
            let catalog = models::describe(&root_path, &mut models);
            let _ = sender.send_blocking(AppEvent::Models {
                serial,
                key,
                models,
                catalog,
                scanned,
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
        if let Some(found) = self
            .s
            .models
            .iter()
            .find(|m| crate::paths::same_path(Path::new(&m.path), Path::new(raw)))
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
        let canonical = crate::paths::canonicalize(&path_buf).unwrap_or(path_buf.clone());
        let text = canonical.to_string_lossy().into_owned();
        self.s.settings.model_path = text;
        self.s.picking_model = false;
        self.s.settings.last_model_dir = canonical
            .parent()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        if let Err(e) = self.persist_settings() {
            self.notice(format!("Could not save settings: {e}"), true);
        }
        window.focus(&self.focus);
        cx.notify();
    }

    fn handle_event(&mut self, event: AppEvent, _window: &mut Window, cx: &mut Context<Self>) {
        match event {
            AppEvent::BenchmarkHistory(id, rows) => {
                if self
                    .s
                    .result
                    .as_ref()
                    .and_then(|r| r.record.as_ref())
                    .is_some_and(|r| r.id == id)
                {
                    self.s.benchmark_history = rows;
                }
            }
            AppEvent::CommunityUpdated(result) => {
                self.s.refreshing_community = false;
                match result {
                    Ok(info) => {
                        self.s.community_info = info;
                        self.notice("Community benchmarks updated.", false);
                    }
                    Err(error) => self.notice(error, true),
                }
            }
            AppEvent::Validated { serial, result } => {
                if serial != self.s.validate_serial {
                    return;
                }
                self.s.validating = false;
                self.s.bootstrapping = false;
                self.s.expanded_gpu = None;
                match result {
                    Ok(report) => {
                        self.s.install_error = None;
                        let was_setup = self.s.page == Page::Setup;
                        let valid = report.valid;
                        let root_string = report.root.to_string_lossy().into_owned();
                        self.s.report = Some(report);
                        if let Some(res) = &mut self.s.result {
                            res.refresh_checks(self.s.report.as_ref());
                        }
                        self.s.placement = None;
                        if valid {
                            self.s.settings.root = root_string.clone();
                            self.set_input("install-path", &root_string, cx);
                            if matches!(self.s.page, Page::Settings | Page::Hardware) {
                                cx.notify();
                                return;
                            }
                            if let Err(e) = self.persist_settings() {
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
                        if let Some(res) = self.s.result.as_mut() {
                            res.refresh_checks(None);
                        }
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
            AppEvent::HistoryMetadata(packs) => {
                for (path, pack) in packs {
                    self.s.history_metadata.saved.entry(path).or_insert(pack);
                }
                cx.notify();
            }
            AppEvent::Models {
                serial,
                key,
                models,
                catalog,
                scanned,
            } => {
                if serial != self.s.models_serial {
                    return;
                }
                self.s.scanning = false;
                if key != format!("{}\n{}", self.s.settings.root, self.s.settings.models_dir) {
                    return;
                }
                if self.s.models_root != key {
                    self.s.models_scroll.set_offset(point(px(0.), px(0.)));
                }
                self.s.models = models;
                self.s.history_metadata.catalog = catalog;
                self.s.history_metadata.scanned = scanned;
                self.s.models_root = key;
                cx.notify();
            }
            AppEvent::Process { run_id, event } => {
                if self.s.active_run.as_ref().map(|r| r.id.as_str()) != Some(run_id.as_str()) {
                    return;
                }
                match event {
                    ProcessEvent::Line { stream, text } => {
                        let active = self.s.active_run.as_mut().unwrap();
                        if stream == StreamKind::Stderr
                            && let Some(trial) = optimizer::parse_trial_line(&text)
                        {
                            let mut trial = trial;
                            if let Some(existing) = active
                                .live_trials
                                .iter_mut()
                                .find(|item| item.id == trial.id)
                            {
                                trial.started_at = existing.started_at;
                                trial.retry = existing.retry.take().or(trial.retry);
                                trial.anomalies |= existing.anomalies;
                                *existing = trial;
                            } else {
                                if trial.status == "RUNNING" {
                                    trial.started_at = Some(std::time::Instant::now());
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
                        // The run timer coalesces bursts of log events into one repaint.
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
            AppEvent::Verified { serial, result } => {
                // Ignore a check that was stopped or replaced by another result.
                if self.s.verify.as_ref().map(|verify| verify.serial) != Some(serial) {
                    cx.notify();
                    return;
                }
                self.finish_check(result, cx);
            }
        }
    }

    fn finish_check(
        &mut self,
        result: Result<verify::VerifyReport, String>,
        cx: &mut Context<Self>,
    ) {
        self.verify_control = None;
        let (Some(verify), Some(res)) = (self.s.verify.take(), self.s.result.as_mut()) else {
            return;
        };
        res.refresh_checks(self.s.report.as_ref());
        let (report, mut error) = match result {
            Ok(report) => (Some(report), None),
            Err(error) => (None, Some(error)),
        };
        if res.checks.current.as_ref() != Some(&verify.environment) && error.is_none() {
            error = Some("Profile or environment changed during verification. Reopen the run and check again.".into());
        }
        let check = crate::checks::Check {
            date: chrono::Local::now()
                .format("%Y-%m-%d %H:%M:%S %:z")
                .to_string(),
            environment: verify.environment,
            report,
            error,
        };
        let passed = check.passed(verify.extended);
        let message = if let Some(error) = &check.error {
            format!("Profile check failed: {error}")
        } else if passed {
            "Profile check finished.".into()
        } else {
            "Check finished. Review the service targets and answer checks.".into()
        };
        if let Err(e) = res.save_check(check, verify.extended) {
            self.notice(format!("Could not save check results. {e}"), true);
        } else {
            self.notice(message, !passed);
        }
        cx.notify();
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
        let elapsed_secs = Some(active.started.elapsed().as_secs());
        let run_dir = PathBuf::from(&active.request.run_dir);
        let mut parsed = serde_json::from_str::<Value>(stdout.trim()).unwrap_or(Value::Null);
        if let Ok(pack) =
            serde_json::from_value::<models::PackIdentity>(parsed["pack_identity"].clone())
        {
            self.s
                .history_metadata
                .saved
                .insert(active.request.model.clone(), pack);
        }
        // Preserve visible indices and board identity when history is reopened on another machine.
        if parsed.is_object()
            && let Some(cards) = self
                .s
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
            && active.request.root == self.s.settings.root
            && parsed["placement_support"].is_object()
        {
            let mut support = parsed["placement_support"].clone();
            support["capabilities"] = parsed["capabilities"].clone();
            support["root"] = Value::String(active.request.root.clone());
            self.s.placement = Some((active.request.model.clone(), support));
        }
        if !cancelled
            && code == Some(0)
            && parsed["retry_unchanged"] == true
            && let Some(previous) = active.before_retry
        {
            artifacts::log_process(&active.request, "retry_unchanged", code);
            self.publish_run_record(previous, cx);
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
                        .map_or_else(|| reason.to_owned(), |error| format!("{reason} {error}"));
                    ("failed", detail)
                }
            }
        } else {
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
        crate::artifacts::log_process(&active.request, status, code);
        let now = chrono::Local::now().to_rfc3339();
        let updated = if let Some(record) = self
            .s
            .recent
            .iter_mut()
            .find(|record| record.id == active.id)
        {
            record.status = status.to_string();
            if let Some(state) = snapshot {
                record.snapshot = state;
            }
            record.detail = detail.clone();
            record.updated = now.clone();
            record.elapsed_secs = elapsed_secs;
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
                elapsed_secs,
                previous_secs: 0,
                previous_ledger_bytes: 0,
                snapshot: snapshot.unwrap_or_default(),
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
        self.publish_run_record(updated, cx);
    }

    fn publish_run_record(&mut self, updated: RunRecord, cx: &mut Context<Self>) {
        let saved = settings::upsert_recent(&mut self.s.recent, updated.clone());
        self.s.history_saved(saved);
        let load = self.s.finish_run_view();
        let unseen = self.s.unseen_run;
        if unseen {
            self.s.history_latest = true;
            self.s.history_new = Some(updated.id.clone());
            self.s.history_model = Some(updated.model.clone());
            self.s.done_run = Some(updated.id.clone());
            self.notice_result(
                format!("{} Open Profiles & runs for details.", updated.detail),
                updated.status == "failed",
                updated.id.clone(),
            );
        }
        if load {
            if !unseen {
                self.s.done_run = None;
                self.s.notice = None;
            }
            self.s.show_log = !matches!(updated.status.as_str(), "done" | "blocked");
            self.reset_verify();
            let run_dir = PathBuf::from(&updated.dir);
            self.s.result_tab = crate::state::ResultTab::Summary;
            let mut result = artifacts::load_result(&run_dir, Some(updated));
            result.refresh_checks(self.s.report.as_ref());
            self.load_benchmark_history(&result);
            self.s.result = Some(result);
        }
        cx.notify();
    }

    pub fn has_multiple_gpus(&self) -> bool {
        // Older doctor versions may omit the list. Don't hide valid controls then.
        self.s
            .report
            .as_ref()
            .and_then(|r| r.hardware["gpus"].as_array())
            .is_none_or(|g| g.len() != 1)
    }

    pub fn placement_info(&self) -> Option<&Value> {
        let (model, modes) = self.s.placement.as_ref()?;
        if model != &self.s.settings.model_path
            || modes["root"].as_str() != Some(self.s.settings.root.as_str())
        {
            return None;
        }
        Some(modes)
    }

    pub fn placement_supported(&self, mode: &str) -> Option<bool> {
        self.placement_info()?[mode].as_bool()
    }

    pub fn needs_placement_preview(&self, form: &FormOptions) -> bool {
        if let Some(cards) = optimizer::peer_devices(&form.pins) {
            return self.placement_supported(&format!("peer:{cards}")) != Some(true);
        }
        requested_placement(form).is_some_and(|mode| self.placement_supported(mode).is_none())
    }

    pub fn run_options(&self, text_only: bool) -> Result<FormOptions, String> {
        let mut f = self.s.form.for_run(self.has_multiple_gpus(), text_only);
        f.reserve_memory(&self.s.reserves)?;
        optimizer::validate_options(&f)?;
        if let Some(mode) = requested_placement(&f)
            && optimizer::peer_devices(&f.pins).is_none()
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

    pub fn preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let previous = self.s.form.mode;
        self.s.form.mode = Mode::Plan;
        self.request_run(window, cx);
        self.s.form.mode = previous;
    }

    pub fn request_run(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.clear_notice();
        if self.verify_control.is_some() {
            self.notice(
                "Wait for the profile check to finish before starting a run.",
                true,
            );
            return;
        }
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
                self.preview(window, cx);
                return;
            }
            _ => {}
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
            window.focus(&self.focus);
            cx.notify();
        } else {
            self.start_run(window, cx);
        }
    }

    fn load_benchmark_history(&mut self, result: &artifacts::ResultData) {
        self.s.benchmark_history.clear();
        let sender = self.events.clone();
        crate::benchmarks::load_history(result, &self.s.recent, move |id, rows| {
            let _ = sender.send_blocking(AppEvent::BenchmarkHistory(id, rows));
        });
    }

    pub fn export_markdown(&mut self, cx: &mut Context<Self>) {
        let Some(result) = &self.s.result else { return };
        match crate::benchmarks::export(result, &self.s.benchmark_history) {
            Ok(path) => self.notice(format!("Saved {}", path.display()), false),
            Err(error) => self.notice(error, true),
        }
        cx.notify();
    }

    pub fn rebenchmark(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.s.active_run.is_some() || self.verify_control.is_some() {
            return;
        }
        let Some(result) = &self.s.result else { return };
        match crate::benchmarks::replay(result, self.s.report.as_ref(), &self.s.settings) {
            Ok((root, model, name, opts)) => self.launch_fresh(root, model, name, opts, window, cx),
            Err(error) => self.notice(error, true),
        }
    }

    pub fn start_run(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.s.active_run.is_some() {
            self.navigate(Page::Run, window, cx);
            return;
        }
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
        let mut options = match self.run_options(model.has_vision == Some(false)) {
            Ok(f) => f,
            Err(err) => {
                self.notice(err, true);
                return;
            }
        };
        if let Some(cards) = self
            .s
            .placement
            .as_ref()
            .filter(|(model, _)| model == &self.s.settings.model_path)
            .filter(|(_, info)| info["peer"].as_bool() == Some(true))
            .and_then(|(_, info)| info["peer_devices"].as_str())
        {
            bind_previewed_peer_group(&mut options, cards);
        }
        self.launch_fresh(
            report.root,
            model_buf,
            model.name.clone(),
            options,
            window,
            cx,
        );
    }

    fn launch_fresh(
        &mut self,
        root: PathBuf,
        model_buf: PathBuf,
        model_name: String,
        options: FormOptions,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let runs_base = PathBuf::from(&self.s.settings.runs_dir);
        let request = match optimizer::prepare_request(
            &root,
            &model_buf,
            &options,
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
            elapsed_secs: None,
            previous_secs: 0,
            previous_ledger_bytes: 0,
            snapshot: settings::SnapshotState::Current,
            updated: now,
            model: request.model.clone(),
            model_name,
            mode: request.mode.as_str().to_string(),
            goal: request.goal.clone(),
            status: "running".into(),
            detail: "Starting the optimizer…".into(),
            config_path: request.config_path.clone(),
            report_path: request.report_path.clone(),
        };
        let saved = settings::upsert_recent(&mut self.s.recent, record);
        self.s.history_saved(saved);
        self.spawn_request(request, None, window, cx);
    }

    fn spawn_request(
        &mut self,
        request: RunRequest,
        before_retry: Option<RunRecord>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        crate::artifacts::log_process(&request, "launch", None);
        self.s.history_model = Some(request.model.clone());
        self.s.history_offset = 0;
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
                let now = chrono::Local::now().to_rfc3339();
                if let Some(record) = self.s.recent.iter_mut().find(|r| r.id == request.id) {
                    record.status = "failed".into();
                    record.detail = e.clone();
                    record.updated = now;
                    let updated = record.clone();
                    let saved = settings::upsert_recent(&mut self.s.recent, updated);
                    self.s.history_saved(saved);
                }
                self.notice(format!("Could not start the optimizer. {e}"), true);
                crate::artifacts::log_process(&request, "extraction_failed", None);
                self.s.page = Page::Optimize;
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
                crate::artifacts::log_process(&request, "spawn_failed", None);
                let now = chrono::Local::now().to_rfc3339();
                if let Some(record) = self.s.recent.iter_mut().find(|r| r.id == request.id) {
                    record.status = "failed".into();
                    record.detail = e.clone();
                    record.updated = now;
                    let updated = record.clone();
                    let saved = settings::upsert_recent(&mut self.s.recent, updated);
                    self.s.history_saved(saved);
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
        self.reset_verify();
        self.s.show_log = false;
        self.s.active_run = Some(ActiveRun {
            before_retry,
            id: request.id.clone(),
            request,
            control,
            started: std::time::Instant::now(),
            live_trials,
            log: Vec::new(),
        });
        self.s.page = Page::Run;
        self.s.notice = None;
        window.focus(&self.focus);
        cx.notify();
    }

    pub fn confirm_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let modal = self.s.modal.take();
        match modal {
            Some(Modal::Confirm(PickPurpose::DiscardAndClose | PickPurpose::StopAndClose)) => {
                if let Some(active) = &self.s.active_run {
                    active.control.stop();
                    if let Some(record) = self.s.recent.iter_mut().find(|r| r.id == active.id) {
                        record.detail = "Stopping…".into();
                        record.updated = chrono::Local::now().to_rfc3339();
                    }
                    let saved = settings::save_recent(&self.s.recent);
                    self.s.history_saved(saved);
                }
                if let Some((_, control)) = self.verify_control.take() {
                    control.stop();
                }
                self.capture_window_bounds(window);
                self.persist_window();
                window.remove_window();
            }
            Some(Modal::Confirm(PickPurpose::DiscardSettings(page))) => {
                self.revert_settings(cx);
                self.navigate(page, window, cx);
            }
            Some(Modal::Confirm(PickPurpose::ConfirmVerify(extended))) => {
                self.verify_profile(extended, cx)
            }
            Some(Modal::Confirm(PickPurpose::ConfirmRun)) => {
                self.start_run(window, cx);
            }
            Some(Modal::Confirm(PickPurpose::ConfirmStop)) => {
                let stopping = self.s.active_run.as_ref().map(|active| {
                    active.control.stop();
                    let message = match active.request.mode {
                        Mode::Run => "Stopping the optimizer…",
                        Mode::Plan => "Canceling preview…",
                        Mode::Instant => "Canceling instant profile…",
                    };
                    (active.id.clone(), message)
                });
                if let Some((active_id, message)) = stopping {
                    if let Some(record) = self.s.recent.iter_mut().find(|r| r.id == active_id) {
                        record.detail = "Stopping…".into();
                        record.updated = chrono::Local::now().to_rfc3339();
                    }
                    let saved = settings::save_recent(&self.s.recent);
                    self.s.history_saved(saved);
                    self.notice(message, false);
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
            window.focus(&self.focus);
            cx.notify();
        }
    }

    pub fn resume_record(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.start_stopped_run(id, RunResume::Continue, window, cx);
    }

    pub fn rerun_trial(
        &mut self,
        id: &str,
        trial_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.start_stopped_run(id, RunResume::RetryTrial(trial_id), window, cx);
    }

    pub fn rerun_flagged(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.start_stopped_run(id, RunResume::RetryFlagged, window, cx);
    }

    fn start_stopped_run(
        &mut self,
        id: &str,
        resume: RunResume<'_>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.clear_notice();
        if self.verify_control.is_some() {
            self.notice(
                "Wait for the profile check to finish before resuming a run.",
                true,
            );
            return;
        }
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
        let args = match resume {
            RunResume::Continue => optimizer::resume_args(&request),
            RunResume::RetryFlagged => optimizer::retry_flagged_args(&request, None),
            RunResume::RetryTrial(trial_id) => {
                optimizer::retry_flagged_args(&request, Some(trial_id))
            }
        };
        let args = match args {
            Ok(args) => args,
            Err(e) => {
                self.notice(e, true);
                return;
            }
        };
        let mut resume_request = request;
        resume_request.args = args;
        let now = chrono::Local::now().to_rfc3339();
        let detail = match resume {
            RunResume::Continue => "Resuming…".into(),
            RunResume::RetryFlagged => "Re-measuring unstable trials…".into(),
            RunResume::RetryTrial(trial_id) => format!("Re-measuring trial {trial_id}…"),
        };
        if let Some(slot) = self.s.recent.iter_mut().find(|r| r.id == id) {
            slot.status = "running".into();
            slot.detail = detail;
            slot.previous_secs = slot
                .previous_secs
                .saturating_add(slot.elapsed_secs.unwrap_or_default());
            slot.previous_ledger_bytes =
                fs::metadata(Path::new(&slot.dir).join("trials.jsonl")).map_or(0, |m| m.len());
            slot.elapsed_secs = Some(0);
            slot.updated = now;
        }
        let saved = settings::save_recent(&self.s.recent);
        self.s.history_saved(saved);
        let before_retry = (!matches!(resume, RunResume::Continue)).then_some(record);
        self.spawn_request(resume_request, before_retry, window, cx);
    }

    pub fn run_in_use(&self, record: &RunRecord) -> bool {
        record.status == "running"
            || self.s.active_run.as_ref().is_some_and(|run| {
                run.id == record.id
                    || (!record.config_path.is_empty()
                        && crate::paths::same_path(
                            Path::new(run.request.options.compare_config.trim()),
                            Path::new(&record.config_path),
                        ))
            })
            || self
                .verify_control
                .as_ref()
                .is_some_and(|(id, _)| id == &record.id)
    }

    pub fn ask_delete_run(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(record) = self.s.recent.iter().find(|r| r.id == id) else {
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
        self.s.modal = Some(Modal::DeleteRun {
            id: id.to_owned(),
            warning,
        });
        window.focus(&self.focus);
        cx.notify();
    }

    pub fn delete_run(&mut self, with_files: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Modal::DeleteRun { id, warning }) = self.s.modal.take() else {
            return;
        };
        window.focus(&self.focus);
        if (with_files && warning.is_some())
            || self
                .s
                .recent
                .iter()
                .any(|r| r.id == id && self.run_in_use(r))
        {
            self.notice("This run can no longer be deleted.", true);
            return;
        }
        if let Err(err) = settings::remove_run(&mut self.s.recent, &id, with_files) {
            self.notice(format!("Could not remove run. {err:#}"), true);
            return;
        }
        self.s.history_saved(Ok(()));
        let removed_open = self
            .s
            .result
            .as_ref()
            .and_then(|r| r.record.as_ref())
            .is_some_and(|r| r.id == id);
        if removed_open {
            self.s.result = None;
            self.s.selected_trial = None;
            self.reset_verify();
            if let Some(page) = crate::state::page_after_result_delete(self.s.page) {
                self.navigate(page, window, cx);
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
        cx.notify();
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
        self.s.history_model = Some(record.model.clone());
        self.s.history_latest = false;
        self.s.unseen_run = false;
        if self.s.history_new.as_deref() == Some(id) {
            self.s.history_new = None;
        }
        if self.s.done_run.as_deref() == Some(id) {
            self.s.done_run = None;
        }
        let dir = record.dir.clone();
        let mut result = artifacts::load_result(Path::new(&dir), Some(record));
        result.refresh_checks(self.s.report.as_ref());
        self.s.result_tab = crate::state::ResultTab::Summary;
        self.s.show_log = !matches!(result.status.as_str(), "done" | "blocked");
        self.s.show_settings_detail = false;
        self.s.memory_preview = 0;
        self.s.selected_trial = None;
        if self
            .s
            .result
            .as_ref()
            .and_then(|r| r.record.as_ref())
            .is_none_or(|r| r.id != id)
        {
            if self.verify_control.is_some() {
                self.notice(
                    "Profile check stopped when you opened another result.",
                    false,
                );
            }
            self.reset_verify();
        }
        self.load_benchmark_history(&result);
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
            PickerMode::ModelsFolder => {
                let configured = PathBuf::from(&self.s.settings.models_dir);
                if configured.is_dir() {
                    configured
                } else {
                    let models = PathBuf::from(&self.s.settings.root).join("models");
                    if models.is_dir() {
                        models
                    } else {
                        picker::home_path()
                    }
                }
            }
            PickerMode::Profile => Path::new(&self.s.form.compare_config)
                .parent()
                .filter(|p| p.is_dir())
                .map(Path::to_owned)
                .or_else(|| Some(PathBuf::from(&self.s.settings.runs_dir)).filter(|p| p.is_dir()))
                .unwrap_or_else(picker::home_path),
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
        self.s.picker.listing = None;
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
        let Some(path) = self.s.picker.confirm_path().map(str::to_owned) else {
            return;
        };
        match mode {
            PickerMode::Profile => {
                self.set_input("compare-config", &path, cx);
                self.s.form.compare_config = path;
                self.s.modal = None;
                window.focus(&self.focus);
                cx.notify();
            }
            PickerMode::OutputFolder => {
                self.s.settings.runs_dir = path;
                self.s.modal = None;
                window.focus(&self.focus);
                cx.notify();
            }
            PickerMode::ModelsFolder => {
                self.s.settings.models_dir = path.clone();
                self.set_input("models-dir", &path, cx);
                if self.s.page == Page::Settings {
                    self.close_modal(window, cx);
                    return;
                }
                match self.persist_settings() {
                    Ok(()) => self.notice(format!("Models folder set to {path}"), false),
                    Err(e) => self.notice(format!("Could not save settings: {e}"), true),
                }
                self.s.modal = None;
                window.focus(&self.focus);
                self.discover_models(cx);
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
            PickerMode::Install if self.s.picker.selected_file.is_some() => "Use this file",
            PickerMode::Profile => "Use this profile",
            PickerMode::Install => "Use this folder",
            PickerMode::ModelsFolder | PickerMode::OutputFolder => "Use this folder",
        }
    }

    pub fn revert_settings(&mut self, cx: &mut Context<Self>) {
        self.s.validate_serial += 1;
        self.s.validating = false;
        self.s.settings = self.s.saved_settings.clone();
        let saved = self.s.saved_settings.clone();
        self.set_input("install-path", &saved.root, cx);
        self.set_input("models-dir", &saved.models_dir, cx);
        self.set_input("python", &saved.python, cx);
        self.sync_defaults(cx);
        self.clear_notice();
        self.validate_install(cx);
    }

    pub fn save_settings(&mut self, cx: &mut Context<Self>) {
        let old = self.s.saved_settings.defaults.clone();
        let new = self.s.settings.defaults.clone();
        if let Err(e) = new.reserves.validate() {
            self.s.settings_tab = SettingsTab::Optimize;
            self.notice(e, true);
            cx.notify();
            return;
        }
        if (!crate::paths::same_path(
            Path::new(&self.s.settings.root),
            Path::new(&self.s.saved_settings.root),
        ) || !crate::paths::same_path(
            Path::new(&self.s.settings.python),
            Path::new(&self.s.saved_settings.python),
        )) && !self.s.report.as_ref().is_some_and(|r| {
            install::report_matches(r, &self.s.settings.root, &self.s.settings.python)
        }) {
            self.s.settings_tab = SettingsTab::Installation;
            self.notice("Check the new install successfully before saving.", true);
            return;
        }
        if let Err(e) = fs::create_dir_all(Path::new(&self.s.settings.runs_dir)) {
            self.s.settings_tab = SettingsTab::Folders;
            self.notice(format!("Cannot create output folder: {e}"), true);
            return;
        }
        match self.persist_settings() {
            Ok(()) => {
                if old.logging != new.logging {
                    self.s.form.advanced_logging = new.logging;
                }
                if old.reuse != new.reuse {
                    self.s.form.reuse_measurements = new.reuse;
                }
                if old.depth != new.depth {
                    let defaults = new.form();
                    self.s.form.mode = defaults.mode;
                    self.s.form.full = defaults.full;
                }
                if old.reserves != new.reserves {
                    if old.reserves.ram != new.reserves.ram {
                        self.s.reserves.ram = new.reserves.ram;
                    }
                    if old.reserves.vram != new.reserves.vram {
                        self.s.reserves.vram = new.reserves.vram;
                    }
                    self.sync_reserves(cx);
                }
                self.notice("Settings saved.", false);
            }
            Err(e) => self.notice(format!("Could not save settings: {e}"), true),
        }
        if self.s.report.is_none() && !self.s.settings.root.trim().is_empty() {
            self.validate_install(cx);
        } else if !self.s.settings.root.trim().is_empty() {
            self.discover_models(cx);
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

    fn sync_defaults(&mut self, cx: &mut Context<Self>) {
        let d = self.s.settings.defaults.reserves.clone();
        self.set_input("default-ram", &d.ram, cx);
        self.set_input("default-vram", &d.vram, cx);
    }

    fn sync_reserves(&mut self, cx: &mut Context<Self>) {
        let d = self.s.reserves.clone();
        self.set_input("reserve-ram", &d.ram, cx);
        self.set_input("reserve-vram", &d.vram, cx);
    }

    pub fn reset_options(&mut self, cx: &mut Context<Self>) {
        let goal = self.s.form.goal;
        self.s.form = self.s.saved_settings.defaults.form();
        self.s.form.goal = goal;
        self.s.reserves = self.s.saved_settings.defaults.reserves.clone();
        self.sync_reserves(cx);
        for key in [
            "serve-port",
            "compare-config",
            "max-ctx",
            "parallel",
            "target-tps",
            "target-pp-tps",
            "target-ctx",
            "min-stream-tps",
            "min-tgs",
            "iterate",
            "reps",
            "levels",
            "max-runs",
            "timeout",
            "pins",
            "factors",
        ] {
            self.set_input(key, "", cx);
        }
        self.clear_notice();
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

    pub fn set_vision(&mut self, vision: crate::optimizer::Vision, cx: &mut Context<Self>) {
        self.s.form.vision = vision;
        cx.notify();
    }

    pub fn toggle_bool(&mut self, key: &'static str, cx: &mut Context<Self>) {
        match key {
            "screen" => self.s.form.screen = !self.s.form.screen,
            "advanced-logging" => self.s.form.advanced_logging = !self.s.form.advanced_logging,
            "confirm" => self.s.form.confirm = !self.s.form.confirm,
            "reuse-measurements" => {
                self.s.form.reuse_measurements = !self.s.form.reuse_measurements
            }
            "exhaustive" => self.s.form.exhaustive = !self.s.form.exhaustive,
            "experimental" => self.s.form.include_experimental = !self.s.form.include_experimental,
            "lossy" => self.s.form.allow_lossy = !self.s.form.allow_lossy,
            "noprune" => self.s.form.no_fit_prune = !self.s.form.no_fit_prune,
            "full" => self.s.form.full = !self.s.form.full,
            "install-details" => {
                let open = self
                    .s
                    .install_details
                    .unwrap_or_else(|| self.s.report.as_ref().is_some_and(|r| !r.valid));
                self.s.install_details = Some(!open);
            }
            _ => {}
        }
        cx.notify();
    }
}

impl Render for Forge {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let window_width = window.viewport_size().width;
        let body = if self.s.bootstrapping {
            col()
                .size_full()
                .items_center()
                .justify_center()
                .gap(px(12.))
                .child(label("Basalt Forge", 24., FG).font_family("BasaltSemibold"))
                .child(label("Checking your saved Basalt setup…", 14., SOFT))
        } else if self.s.page == Page::Setup {
            self.setup_page(window_width, cx)
        } else {
            let content = match self.s.page {
                Page::Optimize => self.optimize_page(window_width, cx),
                Page::Run => self.run_page(window_width, cx),
                Page::Result => self.result_page(window_width, cx),
                Page::Runs => self.runs_page(window_width, cx),
                Page::Settings => self.settings_page(window_width, cx),
                Page::Hardware => self.hardware_page(window_width, cx),
                Page::Guide => self.guide_page(window_width, cx),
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
                if event.keystroke.key == "f1" && ui.s.modal.is_none() && ui.s.page != Page::Setup {
                    if ui.s.page == Page::Guide {
                        ui.leave_guide(window, cx);
                    } else {
                        ui.open_guide("", window, cx);
                    }
                } else if event.keystroke.key == "escape" {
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
            let copy_notice = notice.text.clone();
            let view_result = notice.result_id.clone();
            let mut row = row()
                .absolute()
                .right(px(22.))
                .bottom(px(20.))
                .max_w(relative(0.86))
                .gap(px(10.))
                .px(px(14.))
                .py(px(10.))
                .rounded(px(8.))
                .bg(rgb(CARD))
                .border_1()
                .border_color(rgba((color << 8) | 0x59))
                .occlude()
                .child(label(notice.text.clone(), 13., SOFT).flex_1().min_w_0());
            if notice.error {
                row = row.child(action(
                    cx,
                    "notice-copy",
                    secondary_button("Copy").h(px(28.)).px(px(10.)),
                    move |ui, _, cx| ui.copy_text(copy_notice.clone(), "Error copied.", cx),
                ));
            }
            if let Some(result_id) = view_result {
                row = row.child(action(
                    cx,
                    "notice-view-result",
                    secondary_button("View result").h(px(28.)).px(px(10.)),
                    move |ui, window, cx| {
                        ui.clear_notice();
                        ui.open_record(&result_id, window, cx);
                    },
                ));
            }
            row = row.child(action(
                cx,
                "notice-close",
                secondary_button("OK").h(px(28.)).px(px(10.)),
                |ui, _, cx| {
                    ui.clear_notice();
                    cx.notify();
                },
            ));
            root = root.child(row);
        }
        if self.s.modal.is_some() {
            root = root.child(self.modal_view(window, cx));
        }
        #[cfg(target_os = "linux")]
        if matches!(window.window_decorations(), Decorations::Client { .. })
            && !window.is_fullscreen()
            && !window.is_maximized()
        {
            // GNOME leaves the frame to the client on native Wayland.
            // Keep the middle transparent to clicks, including over modals.
            for (edge, cursor, bounds) in resize_handles(window.viewport_size()) {
                root = root.child(
                    div()
                        .absolute()
                        .left(bounds.origin.x)
                        .top(bounds.origin.y)
                        .w(bounds.size.width)
                        .h(bounds.size.height)
                        .occlude()
                        .cursor(cursor)
                        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                            cx.stop_propagation();
                            window.start_window_resize(edge);
                        }),
                );
            }
        }
        root
    }
}

#[cfg(target_os = "linux")]
fn resize_handles(viewport: Size<Pixels>) -> [(ResizeEdge, CursorStyle, Bounds<Pixels>); 8] {
    use CursorStyle::*;
    use ResizeEdge::*;
    let (w, h) = (viewport.width, viewport.height);
    let (zero, grip, corner) = (px(0.), px(6.), px(14.));
    let horizontal = (w - corner * 2.).max(zero);
    let vertical = (h - corner * 2.).max(zero);
    let rect = |x, y, width, height| Bounds::new(point(x, y), size(width, height));
    [
        (Top, ResizeUpDown, rect(corner, zero, horizontal, grip)),
        (
            Bottom,
            ResizeUpDown,
            rect(corner, h - grip, horizontal, grip),
        ),
        (Left, ResizeLeftRight, rect(zero, corner, grip, vertical)),
        (
            Right,
            ResizeLeftRight,
            rect(w - grip, corner, grip, vertical),
        ),
        (
            TopLeft,
            ResizeUpLeftDownRight,
            rect(zero, zero, corner, corner),
        ),
        (
            TopRight,
            ResizeUpRightDownLeft,
            rect(w - corner, zero, corner, corner),
        ),
        (
            BottomLeft,
            ResizeUpRightDownLeft,
            rect(zero, h - corner, corner, corner),
        ),
        (
            BottomRight,
            ResizeUpLeftDownRight,
            rect(w - corner, h - corner, corner, corner),
        ),
    ]
}

#[cfg(all(test, target_os = "linux"))]
mod resize_tests {
    use super::resize_handles;
    use gpui::{ResizeEdge, point, px, size};
    #[test]
    fn resize_handles_follow_the_window_and_leave_the_content_alone() {
        use ResizeEdge::*;
        for (w, h) in [(960., 640.), (1650., 920.)] {
            let handles = resize_handles(size(px(w), px(h)));
            let hit = |x, y| {
                handles
                    .iter()
                    .find(|(_, _, b)| b.contains(&point(px(x), px(y))))
                    .map(|h| h.0)
            };
            for (x, y, edge) in [
                (1., 1., TopLeft),
                (w - 1., 1., TopRight),
                (1., h - 1., BottomLeft),
                (w - 1., h - 1., BottomRight),
                (w / 2., 1., Top),
                (w / 2., h - 1., Bottom),
                (1., h / 2., Left),
                (w - 1., h / 2., Right),
            ] {
                assert_eq!(hit(x, y), Some(edge));
            }
            assert_eq!(hit(w / 2., h / 2.), None);
            assert_eq!(hit(w - 7., h / 2.), None);
        }
    }
}

pub fn content_padding(width: Pixels) -> Pixels {
    if width < px(720.) {
        px(16.)
    } else if width < px(1100.) {
        px(20.)
    } else if width < px(1440.) {
        px(28.)
    } else {
        px(32.)
    }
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
                        .max_w(px(1440.))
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
                    .child(label(detail, 14., SOFT).w_full().min_w_0()),
            )
            .when_some(right, |d, r| {
                d.child(div().min_w_0().flex_shrink().child(r))
            })
    }
}

pub(crate) fn json_pretty(value: &Value) -> String {
    serde_json::to_string_pretty(value).unwrap_or_else(|_| "{}".into())
}

#[cfg(test)]
mod tests {
    #[test]
    fn placement_checks_use_the_effective_pin() {
        let mut form = super::FormOptions {
            pins: "gpu_topology=peer\ngpu_topology=single".into(),
            ..Default::default()
        };
        assert_eq!(super::requested_placement(&form), None);
        form.pins.push_str("\ngpu_topology = split");
        assert_eq!(super::requested_placement(&form), Some("split"));
    }

    #[test]
    fn run_binds_the_previewed_automatic_peer_group() {
        let options = |pins: &str, factors: &str, mode: super::Mode| {
            let mut options = super::FormOptions {
                mode,
                pins: pins.into(),
                factors: factors.into(),
                ..Default::default()
            };
            super::bind_previewed_peer_group(&mut options, "0,2");
            options
        };
        assert_eq!(
            options("gpu_topology=peer", "", super::Mode::Run).pins,
            "gpu_topology=peer\npeer_devices=0,2"
        );
        assert_eq!(
            options("gpu_topology=peer\npeer_devices=2,0", "", super::Mode::Run).pins,
            "gpu_topology=peer\npeer_devices=2,0"
        );
        assert_eq!(
            options("gpu_topology=peer", "", super::Mode::Plan).pins,
            "gpu_topology=peer"
        );
        assert_eq!(
            options("gpu_topology=split", "", super::Mode::Run).pins,
            "gpu_topology=split"
        );
        assert_eq!(
            options("gpu_topology=peer", "gpu_topology=split", super::Mode::Run).pins,
            "gpu_topology=peer"
        );
    }

    use super::{
        WINDOW_HEIGHT, WINDOW_MIN_HEIGHT, WINDOW_MIN_WIDTH, WINDOW_WIDTH, resolve_window_placement,
        should_use_x11,
    };
    use crate::settings::WindowPlacement;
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
        assert!(ui_part.contains("resolve_window_placement(&settings.window"));
        assert!(ui_part.contains("reposition_after_map"));
        assert!(ui_part.contains("px(WINDOW_MIN_WIDTH), px(WINDOW_MIN_HEIGHT)"));
        assert!(!ui_part.contains("Bounds::centered"));
        assert!(ui_part.contains("titlebar: Some(TitlebarOptions {"));
        assert!(ui_part.contains("title: Some(\"Basalt Forge\""));
        assert!(!ui_part.contains("WindowDecorations::Client"));
    }

    #[test]
    fn window_placement_opens_off_center_and_restores_or_clamps_saved_bounds() {
        let primary = (0.0, 0.0, 1920.0, 1080.0);
        let displays = [primary];
        let default = resolve_window_placement(&WindowPlacement::default(), &displays, primary);
        assert_eq!(
            (default.x, default.y, default.width, default.height),
            (48.0, 48.0, 1280.0, 800.0)
        );
        assert_ne!(default.x, 320.0); // not centered at (1920 - 1280) / 2

        let saved = WindowPlacement {
            x: 700.0,
            y: 300.0,
            width: 1100.0,
            height: 700.0,
        };
        assert_eq!(resolve_window_placement(&saved, &displays, primary), saved);

        let second_display = (1920.0, 0.0, 1920.0, 1080.0);
        let on_second = WindowPlacement {
            x: 2200.0,
            y: 120.0,
            width: 1100.0,
            height: 700.0,
        };
        assert_eq!(
            resolve_window_placement(&on_second, &[primary, second_display], primary),
            on_second
        );

        let partly_off = WindowPlacement {
            x: 1900.0,
            y: -100.0,
            width: 1000.0,
            height: 700.0,
        };
        let clamped = resolve_window_placement(&partly_off, &displays, primary);
        assert_eq!((clamped.x, clamped.y), (920.0, 0.0));

        let tiny = WindowPlacement {
            x: 500.0,
            y: 500.0,
            width: 100.0,
            height: 100.0,
        };
        assert_eq!(resolve_window_placement(&tiny, &displays, primary), default);

        let gone = WindowPlacement {
            x: 5000.0,
            y: 5000.0,
            width: 1100.0,
            height: 700.0,
        };
        assert_eq!(
            resolve_window_placement(&gone, &displays, primary),
            WindowPlacement {
                x: 48.0,
                y: 48.0,
                width: 1100.0,
                height: 700.0,
            }
        );
    }

    #[test]
    fn window_fits_when_moving_to_a_laptop_display() {
        let display = (0., 0., 1366., 768.);
        let oversized = WindowPlacement {
            x: 0.,
            y: 0.,
            width: 1920.,
            height: 1080.,
        };
        for saved in [WindowPlacement::default(), oversized] {
            let placement = resolve_window_placement(&saved, &[display], display);
            assert!(placement.x + placement.width <= display.2);
            assert!(placement.y + placement.height <= display.3);
            assert!(placement.height >= WINDOW_MIN_HEIGHT);
        }
    }

    #[test]
    fn window_positioning_uses_x11_when_display_is_available() {
        assert!(should_use_x11(Some(":0"), false));
        assert!(should_use_x11(Some("localhost:10.0"), false));
        assert!(!should_use_x11(Some(""), false));
        assert!(!should_use_x11(None, false));
        assert!(!should_use_x11(Some(":0"), true));
    }

    #[test]
    fn verify_running_ignores_a_check_from_another_result() {
        assert!(super::verify_is_current(Some("run-a"), Some("run-a")));
        assert!(!super::verify_is_current(Some("run-a"), Some("run-b")));
        assert!(!super::verify_is_current(Some("run-a"), None));
        assert!(!super::verify_is_current(None, Some("run-a")));
        assert!(!super::verify_is_current(None, None));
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
            "bolt", "bulb", "check", "chevron", "clock", "copy", "corners", "down", "file",
            "folder", "gear", "grid", "layers", "play", "search", "sliders", "sparkle", "stream",
            "up", "users", "x",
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
