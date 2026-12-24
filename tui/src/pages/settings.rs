use std::path::PathBuf;

use crate::app::{App, SettingsTab};
use crate::picker::PickerMode;
use crate::settings::Depth;
use crate::ui::{self, Doc, Item};

use super::*;

pub fn view(app: &App, d: &mut Doc) {
    let dirty = app.settings_dirty();
    let subtitle = if dirty {
        "Unsaved changes. Save applies to all tabs."
    } else {
        "Choose what appears in Optimize and manage your Basalt setup."
    };
    let actions = if dirty {
        vec![
            ui::button("settings-revert", "Revert", ui::act(App::revert_settings)),
            ui::primary(
                "settings-save",
                "Save settings",
                ui::act(App::save_settings),
            ),
        ]
    } else {
        vec![Item::Disabled("Save settings".into())]
    };
    d.header("Settings", subtitle, actions);
    d.gap();
    let tab = app.settings_tab;
    d.row(
        [
            (SettingsTab::Optimize, "Optimize"),
            (SettingsTab::Installation, "Installation"),
            (SettingsTab::Folders, "Folders"),
            (SettingsTab::About, "About"),
        ]
        .into_iter()
        .map(|(id, name)| {
            ui::tab(
                format!("stab:{name}"),
                name,
                id == tab,
                ui::act(move |a| a.settings_tab = id),
            )
        })
        .collect(),
    );
    d.gap();
    match tab {
        SettingsTab::Optimize => optimize(app, d),
        SettingsTab::Installation => installation(app, d),
        SettingsTab::Folders => folders(app, d),
        SettingsTab::About => about(app, d),
    }
}

fn optimize(app: &App, d: &mut Doc) {
    let prefs = &app.settings.defaults;
    d.panel("Show in Optimize", ui::LINE, |d| {
        d.muted("Choose which optional sections appear below the optimization depth. Hiding a section keeps its current values.");
        d.check("show-customize", "Customize optimization", prefs.show_customize, ui::act(|a| a.settings.defaults.show_customize ^= true));
        d.check("show-expert", "Expert settings", prefs.show_expert, ui::act(|a| a.settings.defaults.show_expert ^= true));
    });
    d.gap();
    d.panel("Optimization defaults", ui::LINE, |d| {
        d.muted("Defaults for new profiles. You can override them for individual runs.");
        d.styled("Depth", ui::fg(ui::SECOND));
        d.row(
            [
                (Depth::Instant, "Instant"),
                (Depth::Quick, "Quick"),
                (Depth::Full, "Full"),
            ]
            .into_iter()
            .map(|(depth, name)| {
                ui::chip(
                    format!("depth:{name}"),
                    name,
                    prefs.depth == depth,
                    ui::act(move |a| a.settings.defaults.depth = depth),
                )
            })
            .collect(),
        );
        d.field(
            "default-ram",
            "RAM reserve (MiB)",
            &prefs.reserves.ram,
            "Automatic",
            text_field(|a| &mut a.settings.defaults.reserves.ram),
        );
        d.field(
            "default-vram",
            "VRAM reserve (MiB)",
            &prefs.reserves.vram,
            "Automatic",
            text_field(|a| &mut a.settings.defaults.reserves.vram),
        );
        d.muted("Leave blank for automatic reserves.");
        d.check(
            "default-reuse",
            "Reuse matching measurements",
            prefs.reuse,
            ui::act(|a| a.settings.defaults.reuse ^= true),
        );
        d.check(
            "default-logging",
            "Advanced logging",
            prefs.logging,
            ui::act(|a| a.settings.defaults.logging ^= true),
        );
        d.muted("Review forge.log in the run folder before sharing.");
    });
}

fn installation(app: &App, d: &mut Doc) {
    d.panel("Engine install", ui::LINE, |d| {
        d.muted("The Basalt folder, tools folder or binary Forge uses for the engine tools.");
        install_fields(app, d, false);
        let check = if app.validating {
            Item::Disabled("Checking…".into())
        } else {
            ui::primary("settings-check", "Check install", ui::act(App::validate_install))
        };
        d.row(vec![ui::button("settings-browse", "Browse", ui::act(|a| a.open_picker(PickerMode::Install))), check]);
        if app.validating {
            d.muted("Checking the install and running its self-tests…");
        }
        if let Some(error) = &app.install_error {
            d.error(error);
        }
        if let Some(report) = &app.report {
            let (passed, warnings, failures) = report.check_counts();
            let (badge, hex) = if report.valid { ("READY", ui::GREEN) } else { ("NEEDS ATTENTION", ui::AMBER) };
            d.gap();
            d.styled(&format!("Install check · {badge}"), ui::bold(hex));
            let plural = if warnings == 1 { "" } else { "s" };
            d.text(&format!("{passed} passed · {warnings} warning{plural} · {failures} failed"));
            let label = if app.check_details { "▾ Hide details" } else { "▸ Show details" };
            d.row(vec![ui::link("install-details", label, ui::act(|a| a.check_details = !a.check_details))]);
            if app.check_details {
                check_list(d, report);
                d.muted(&format!("Last checked: {}", report.root.display()));
            }
        }
        d.muted("Forge saves each profile separately and leaves your current Basalt configuration unchanged.");
    });
    d.gap();
    d.panel("Python override", ui::LINE, |d| {
        install_fields(app, d, true);
        d.muted("If you choose another interpreter, it must have NumPy installed.");
    });
}

fn folders(app: &App, d: &mut Doc) {
    d.panel("Models folder", ui::LINE, |d| {
        d.muted("Optional folder Forge searches for .basalt model packs.");
        models_field(app, d);
        d.button("models-dir-browse", "Browse", ui::act(|a| a.open_picker(PickerMode::ModelsFolder)));
        d.muted("Forge also searches <install>/models and a sibling models folder. Leave this field empty to include the last selected model folder.");
    });
    d.gap();
    d.panel("Output folder", ui::LINE, |d| {
        d.muted("Each run gets its own folder here with the config, report, ledger and logs.");
        d.styled(&app.settings.runs_dir, ui::fg(ui::FG));
        let folder = PathBuf::from(&app.settings.runs_dir);
        d.row(vec![
            ui::button(
                "runs-dir-browse",
                "Browse",
                ui::act(|a| a.open_picker(PickerMode::OutputFolder)),
            ),
            ui::button(
                "runs-dir-open",
                "Open folder",
                ui::act(move |a| a.open_path(&folder)),
            ),
        ]);
    });
}

fn about(app: &App, d: &mut Doc) {
    d.panel("About", ui::LINE, |d| {
        d.styled(&format!("Basalt Forge {} · terminal edition", env!("CARGO_PKG_VERSION")), ui::bold(ui::FG));
        let engine = app.report.as_ref().map_or("Not checked", |r| r.engine_version.as_str());
        d.pair("Basalt engine", engine, ui::fg(ui::FG));
        d.text("Forge checks your hardware, compares settings and saves a separate profile. It does not install Basalt, download models or edit your active basalt_config.json.");
        d.muted("Optimizer: built into Basalt Forge, MIT (originally developed for Basalt).");
    });
}
