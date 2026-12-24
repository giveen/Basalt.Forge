use crate::app::{App, Page};
use crate::picker::PickerMode;
use crate::ui::{self, Doc, Item};

use super::*;

pub fn view(app: &App, d: &mut Doc) {
    d.title("Connect Basalt");
    d.text("A profile is a set of model-serving settings for this computer. Forge benchmarks candidate settings and saves a separate profile without changing your active Basalt configuration. Start by selecting your Basalt installation; Forge does not install Basalt or download models.");
    d.gap();
    d.panel("Engine install", ui::LINE, |d| {
        install_fields(app, d, false);
        d.muted("You can also select the tools folder or the Basalt executable. Forge checks the installation automatically when you browse.");
        d.gap();
        let mut row = Vec::new();
        if app.settings_dirty() && !app.saved_settings.root.is_empty() {
            row.push(ui::button("restore", "Use previous install", ui::act(App::revert_settings)));
        }
        row.push(ui::button("browse", "Browse", ui::act(|a| a.open_picker(PickerMode::Install))));
        if app.validating {
            row.push(Item::Disabled("Checking…".into()));
        } else {
            row.push(ui::primary("check", "Check install", ui::act(App::validate_install)));
        }
        d.row(row);
        d.gap();
        let mark = if app.setup_custom { "▾" } else { "▸" };
        d.row(vec![ui::link("custom", format!("{mark} Custom Python or models folder"), ui::act(|a| a.setup_custom = !a.setup_custom))]);
        if app.setup_custom {
            install_fields(app, d, true);
            models_field(app, d);
            d.button("models-browse", "Browse", ui::act(|a| a.open_picker(PickerMode::ModelsFolder)));
        }
    });
    if app.validating {
        d.gap();
        d.muted("Checking the Basalt install and running its self-tests…");
    }
    if let Some(error) = &app.install_error {
        d.gap();
        d.panel("Could not use this path", ui::RED, |d| d.error(error));
    }
    if let Some(report) = &app.report {
        d.gap();
        checklist(d, report);
        d.gap();
        if report.valid {
            d.row(vec![
                ui::primary(
                    "continue",
                    "Continue to Optimize",
                    ui::act(|a| a.navigate(Page::Optimize)),
                ),
                ui::button("recheck", "Check again", ui::act(App::validate_install)),
            ]);
        } else {
            d.muted("Fix the missing pieces above, then check again. The optimizer is built into Forge; the selected Basalt folder supplies the engine, benchmark tools and metadata.");
            d.button("recheck", "Check again", ui::act(App::validate_install));
        }
    }
}
