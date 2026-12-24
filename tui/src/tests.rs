//! Regression tests for behaviour that only exists in the terminal edition.

use std::path::PathBuf;
use std::sync::mpsc;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::{Terminal, backend::TestBackend};

use crate::app::{App, Modal, Msg, Page, Verifying};
use crate::install::{self, InstallReport};
use crate::optimizer::Mode;
use crate::picker::Listing;
use crate::settings::Settings;
use crate::shell::Screen;
use crate::ui;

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
    let dir = crate::paths::canonicalize(scratch("preview")).unwrap();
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

#[test]
fn guide_back_opens_result_when_the_run_has_finished() {
    let mut app = app();
    app.page = Page::Run;
    app.navigate(Page::Guide);
    app.guide_back();
    assert_eq!(app.page, Page::Result);
}

#[test]
fn picker_keeps_path_edits_made_while_a_listing_is_pending() {
    let mut app = app();
    app.picker.serial = 3;
    app.picker.request_path = "A".into();
    app.picker.path_text = "B".into();
    app.picker.loading = true;
    app.handle(Msg::Listing {
        serial: 3,
        listing: Listing {
            path: "A".into(),
            parent: None,
            entries: Vec::new(),
            error: None,
        },
    });
    assert_eq!(app.picker.path_text, "B");
    assert!(!app.picker.loading);
}

fn field_doc(width: u16, value: &str, cursor: usize, multiline: bool) -> ui::Doc {
    fn bind(app: &mut App) -> &mut String {
        &mut app.form.timeout
    }
    let mut doc = ui::Doc::new(width, "field", cursor);
    doc.field(
        "field",
        "",
        value,
        "",
        ui::FieldSpec {
            bind,
            multiline,
            changed: None,
            submit: None,
        },
    );
    doc
}

#[test]
fn wrapped_caret_moves_to_the_wrapped_row() {
    let value = "a".repeat(18);
    let doc = field_doc(20, &value, 17, true);
    assert_eq!(doc.caret, Some((1, 1)));
}

#[test]
fn wide_character_scroll_keeps_the_caret_aligned() {
    let doc = field_doc(8, "a你bcde", 6, false);
    assert_eq!(doc.caret, Some((0, 5)));
}

#[test]
fn table_rows_fit_narrow_terminals() {
    let doc = ui::Doc::new(58, "", 0);
    let widths = [6u16, 13, 12, 12, 9, 7];
    let cells = ["t001", "OK", "100.0", "1500", "65536", "12s"]
        .map(String::from)
        .to_vec();
    let line = doc.table_line(&widths, &cells);
    assert!(
        line.chars().count() <= 58,
        "line was {}",
        line.chars().count()
    );
}

#[test]
fn new_run_lands_on_latest_tab_and_keeps_done_card() {
    use crate::settings::RunRecord;
    let mut app = app();
    app.recent = vec![
        RunRecord {
            id: "qwen".into(),
            model: "/models/Qwen4-35B.basalt".into(),
            model_name: "Qwen4-35B.basalt".into(),
            mode: "run".into(),
            status: "done".into(),
            goal: "auto".into(),
            created: "2026-01-02T00:00:00".into(),
            updated: "2026-01-02T00:00:00".into(),
            ..Default::default()
        },
        RunRecord {
            id: "gemma".into(),
            model: "/models/Gemma-4.basalt".into(),
            model_name: "Gemma-4.basalt".into(),
            mode: "run".into(),
            status: "done".into(),
            goal: "auto".into(),
            created: "2026-01-01T00:00:00".into(),
            updated: "2026-01-01T00:00:00".into(),
            ..Default::default()
        },
    ];
    app.history_model = Some("/models/Gemma-4.basalt".into());
    app.unseen_run = true;
    app.history_new = Some("qwen".into());
    app.done_run = Some("qwen".into());
    app.navigate(Page::Runs);
    assert_eq!(app.page, Page::Runs);
    assert!(app.history_latest && !app.unseen_run);
    let mut screen = Screen::default();
    let mut terminal = Terminal::new(TestBackend::new(120, 40)).unwrap();
    terminal.draw(|frame| screen.draw(&mut app, frame)).unwrap();
    let text: String = terminal
        .backend()
        .buffer()
        .content()
        .iter()
        .map(|cell| cell.symbol())
        .collect();
    assert!(text.contains("Latest"));
    assert!(text.contains("Models"));
    assert!(text.contains("Qwen4"), "latest rows show the model");
    assert!(text.contains("NEW"), "the finished row is marked");
    assert!(text.contains("DONE"), "sidebar keeps the done card");
}

#[test]
fn opening_a_dialog_ends_the_input_batch() {
    let mut app = app();
    let mut screen = Screen::default();
    assert!(!screen.take_layout_dirty());
    screen.key(
        &mut app,
        KeyEvent::new(KeyCode::Char('?'), KeyModifiers::NONE),
    );
    assert!(matches!(app.modal, Some(Modal::Help)));
    assert!(screen.take_layout_dirty());
}
