//! Regression tests for behaviour that only exists in the terminal edition.

use std::path::PathBuf;
use std::sync::mpsc;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::{Terminal, backend::TestBackend};

use crate::app::{App, Modal, Verifying};
use crate::install::{self, InstallReport};
use crate::optimizer::Mode;
use crate::settings::Settings;
use crate::shell::Screen;

fn app() -> App {
    let (tx, _rx) = mpsc::channel();
    App::with_state(tx, Settings::default(), Vec::new(), None)
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("basalt-forge-tui-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn preview_during_verification_keeps_the_check_running() {
    let dir = scratch("preview");
    let model = dir.join("model.basalt");
    std::fs::write(&model, b"pack").unwrap();

    let mut app = app();
    app.settings.root = dir.to_string_lossy().into_owned();
    app.settings.runs_dir = dir.join("runs").to_string_lossy().into_owned();
    app.settings.model_path = model.to_string_lossy().into_owned();
    app.form.mode = Mode::Run;
    app.report = Some(InstallReport {
        root: dir.clone(),
        python: install::resolve_python(&dir, "")
            .to_string_lossy()
            .into_owned(),
        valid: true,
        ..Default::default()
    });
    assert!(
        crate::pages::optimize::can_preview(&app),
        "the setup must allow a preview"
    );

    // A short-lived, harmless process stands in for the checker.
    let (tx, _events) = async_channel::unbounded();
    let control = crate::process::spawn_streaming(
        &std::env::current_exe().unwrap(),
        &["--list".into()],
        &dir,
        tx,
        None,
    )
    .unwrap();
    app.verify = Some(Verifying {
        environment: serde_json::from_value(serde_json::json!({
            "profile": "", "pack": null, "engine": null, "engine_version": "",
            "optimizer": "", "driver": "", "gpus": []
        }))
        .unwrap(),
        extended: false,
        serial: 7,
        id: "check".into(),
        control,
    });

    assert!(!crate::pages::optimize::can_preview(&app));
    app.preview();
    assert_eq!(app.verify.as_ref().map(|v| v.serial), Some(7));
    assert!(app.active_run.is_none());
    assert!(app.recent.is_empty());
    assert!(
        app.form.mode == Mode::Run,
        "a refused preview leaves the mode alone"
    );

    drop(app);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn keys_dialog_scrolls_at_60_by_16() {
    let mut app = app();
    let mut screen = Screen::default();
    let mut terminal = Terminal::new(TestBackend::new(60, 16)).unwrap();
    let mut render = |app: &mut App, screen: &mut Screen| -> String {
        terminal.draw(|frame| screen.draw(app, frame)).unwrap();
        terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect()
    };
    let press = |app: &mut App, screen: &mut Screen, code| {
        screen.key(app, KeyEvent::new(code, KeyModifiers::NONE));
    };

    render(&mut app, &mut screen);
    app.open_modal(Modal::Help);
    let top = render(&mut app, &mut screen);
    assert!(
        top.contains("Next / previous control"),
        "the dialog opens at its top"
    );

    press(&mut app, &mut screen, KeyCode::PageDown);
    let paged = render(&mut app, &mut screen);
    assert_ne!(paged, top, "PgDn moves the dialog");

    press(&mut app, &mut screen, KeyCode::End);
    let bottom = render(&mut app, &mut screen);
    assert!(!bottom.contains("Next / previous control"));
    assert!(bottom.contains("Close"), "the last control is reachable");

    press(&mut app, &mut screen, KeyCode::Home);
    assert_eq!(render(&mut app, &mut screen), top);
    assert_eq!(app.scroll, 0, "the page behind the dialog does not move");
}
