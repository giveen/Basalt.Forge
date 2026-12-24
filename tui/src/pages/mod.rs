//! One module per page. Each includes the desktop page's pure helpers.
pub mod guide;
pub mod hardware;
pub mod modal;
pub mod optimize;
pub mod result;
pub mod run;
pub mod runs;
pub mod settings;
pub mod setup;

use crate::app::{App, Page};
use crate::install::{CheckStatus, InstallReport};
use crate::ui::{self, Action, Binding, Doc, FieldSpec};

#[allow(dead_code)]
mod shared {
    include!(concat!(env!("OUT_DIR"), "/mod.rs"));
}
pub use shared::*;

pub fn view(app: &App, d: &mut Doc) {
    if app.bootstrapping {
        d.title("Basalt Forge");
        d.muted("Checking your saved Basalt setup…");
        return;
    }
    match app.page {
        Page::Setup => setup::view(app, d),
        Page::Optimize => optimize::view(app, d),
        Page::Run => run::view(app, d),
        Page::Result => result::view(app, d),
        Page::Runs => runs::view(app, d),
        Page::Hardware => hardware::view(app, d),
        Page::Guide => guide::view(app, d),
        Page::Settings => settings::view(app, d),
    }
}

pub fn text_field(bind: Binding) -> FieldSpec {
    FieldSpec {
        bind,
        multiline: false,
        changed: None,
        submit: None,
    }
}

pub fn area_field(bind: Binding) -> FieldSpec {
    FieldSpec {
        multiline: true,
        ..text_field(bind)
    }
}

/// The install path and Python override revoke the last check when edited.
pub fn install_fields(app: &App, d: &mut Doc, python_only: bool) {
    let spec = |bind: Binding| FieldSpec {
        bind,
        multiline: false,
        changed: Some(App::install_edited),
        submit: Some(ui::act(App::validate_install)),
    };
    if python_only {
        d.field(
            "python",
            "Python override (optional)",
            &app.settings.python,
            "Automatic",
            spec(|a| &mut a.settings.python),
        );
        d.muted("Leave this empty to use .venv/bin/python or .venv\\Scripts\\python.exe in the install.");
    } else {
        d.field(
            "install-path",
            "Basalt installation",
            &app.settings.root,
            "Folder, tools folder or basalt binary",
            spec(|a| &mut a.settings.root),
        );
    }
}

pub fn models_field(app: &App, d: &mut Doc) {
    let spec = FieldSpec {
        submit: Some(ui::act(App::submit_models_dir)),
        ..text_field(|a| &mut a.settings.models_dir)
    };
    d.field(
        "models-dir",
        "Models folder (optional)",
        &app.settings.models_dir,
        "Automatic",
        spec,
    );
    d.muted("Choose this if you store your .basalt files elsewhere.");
}

pub fn status_mark(status: CheckStatus) -> (&'static str, u32) {
    match status {
        CheckStatus::Ok => ("✓", ui::GREEN),
        CheckStatus::Warn => ("!", ui::AMBER),
        CheckStatus::Missing | CheckStatus::Failed => ("✗", ui::RED),
    }
}

pub fn check_list(d: &mut Doc, report: &InstallReport) {
    for check in &report.checks {
        let (mark, hex) = status_mark(check.status);
        d.styled(&format!("{mark} {}", check.label), ui::fg(hex));
        d.muted(&format!("  {}", check.detail));
    }
    for warning in &report.warnings {
        if !report.checks.iter().any(|check| check.detail == *warning) {
            d.warn(warning);
        }
    }
    for error in &report.errors {
        if !report.checks.iter().any(|check| check.detail == *error) {
            d.error(error);
        }
    }
}

pub fn checklist(d: &mut Doc, report: &InstallReport) {
    let (badge, hex) = if report.valid {
        ("READY", ui::GREEN)
    } else {
        ("NEEDS ATTENTION", ui::AMBER)
    };
    d.panel(&format!("Install check · {badge}"), hex, |d| {
        check_list(d, report)
    });
}

pub fn guide_link(label: &str, key: &'static str) -> crate::ui::Item {
    let action: Action = ui::act(move |a| a.open_guide(key));
    ui::link(format!("help:{key}"), label, action)
}
