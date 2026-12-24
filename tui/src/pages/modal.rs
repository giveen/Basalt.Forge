use std::path::PathBuf;

use crate::app::{App, Confirm, Modal};
use crate::optimizer::Mode;
use crate::picker::PickerMode;
use crate::ui::{self, Doc, FieldSpec, Item};

use super::*;

/// Fill the dialog body and return its title.
pub fn view(app: &App, d: &mut Doc) -> String {
    match &app.modal {
        Some(Modal::Picker) => picker(app, d),
        Some(Modal::Confirm(kind)) => confirm(app, d, *kind),
        Some(Modal::DeleteRun { warning, .. }) => delete(d, warning.as_deref()),
        Some(Modal::Help) => help(d),
        None => String::new(),
    }
}

fn buttons(d: &mut Doc, keep: &str, go: &str, destructive: bool) {
    d.gap();
    let confirm = ui::act(App::confirm_modal);
    d.row(vec![
        ui::button("modal:keep", keep, ui::act(App::close_modal)),
        if destructive {
            ui::danger("modal:go", go, confirm)
        } else {
            ui::primary("modal:go", go, confirm)
        },
    ]);
}

fn confirm(app: &App, d: &mut Doc, kind: Confirm) -> String {
    match kind {
        Confirm::Run | Confirm::Verify(_) => {
            let action = match kind {
                Confirm::Run => "Run optimizer",
                Confirm::Verify(true) => "Extended check",
                _ => "Verify profile",
            };
            if kind == Confirm::Run {
                let model = app
                    .selected_model()
                    .map_or_else(|| "Model".into(), |m| m.name);
                let depth = if app.form.full { "Full" } else { "Quick" };
                d.text(&format!(
                    "{model} · {} · {} · {depth} depth",
                    app.form.goal.label(),
                    app.form.mode.label()
                ));
            } else if let Some(res) = &app.result {
                d.text(
                    &res.record
                        .as_ref()
                        .map(|r| r.model_name.clone())
                        .unwrap_or_default(),
                );
            }
            d.gap();
            if kind == Confirm::Verify(true) {
                d.text("Tests sustained conversations and fixed answers. Vision profiles include an image. Forge saves the results without changing the ranking.");
            }
            d.warn("This uses the GPU heavily");
            d.muted(match kind {
                Confirm::Verify(_) => "Forge will load the saved profile on a temporary local server and send test requests. Close other GPU workloads first.",
                _ if app.form.isolate == "gpu" => "Forge checks peer support for this pack before benchmarking. Both orders require a resident one-GPU trial and stable measurements.",
                _ => "Close any running Basalt server or benchmark before you continue. Forge will load the model and benchmark it on your GPU.",
            });
            buttons(d, "Cancel", action, false);
            format!("{action}?")
        }
        Confirm::Stop => {
            let mode = app
                .active_run
                .as_ref()
                .map_or(Mode::Run, |r| r.request.mode);
            let (title, keep, stop) = match mode {
                Mode::Plan => ("Cancel preview?", "Keep previewing", "Cancel preview"),
                Mode::Instant => (
                    "Cancel instant profile?",
                    "Keep generating",
                    "Cancel generation",
                ),
                Mode::Run => ("Stop the optimizer?", "Keep running", "Stop run"),
            };
            d.text(stop_message(mode, false));
            buttons(d, keep, stop, true);
            title.into()
        }
        Confirm::StopAndClose => {
            let dirty = app.settings_dirty();
            let title = if let Some(run) = &app.active_run {
                d.text(stop_message(run.request.mode, true));
                match run.request.mode {
                    Mode::Plan => "A preview is in progress",
                    Mode::Instant => "An instant profile is in progress",
                    Mode::Run => "A run is in progress",
                }
            } else {
                d.text("Closing stops the profile check.");
                "A profile check is in progress"
            };
            if dirty {
                d.warn("Closing also discards your unsaved settings.");
            }
            buttons(
                d,
                "Keep open",
                if dirty {
                    "Stop, discard and close"
                } else {
                    "Stop and close"
                },
                true,
            );
            title.into()
        }
        Confirm::DiscardAndClose => {
            d.text("Closing also discards your unsaved settings.");
            buttons(d, "Keep open", "Discard and close", true);
            "Close Forge?".into()
        }
        Confirm::DiscardSettings(_) => {
            d.text("Your changes on the Settings page have not been saved.");
            buttons(d, "Keep editing", "Discard changes", true);
            "Discard unsaved settings?".into()
        }
    }
}

fn delete(d: &mut Doc, warning: Option<&str>) -> String {
    d.text("Choose Remove from history to keep all files on disk.");
    d.muted("Move to Trash also removes this run folder, including any saved profile, report and logs. Commands using that profile will stop working. The model stays in place.");
    if let Some(warning) = warning {
        d.gap();
        d.warn(warning);
    }
    d.gap();
    let mut row = vec![
        ui::button("modal:keep", "Cancel", ui::act(App::close_modal)),
        ui::button(
            "modal:remove",
            "Remove from history",
            ui::act(|a| a.delete_run(false)),
        ),
    ];
    if warning.is_none() {
        row.push(ui::danger(
            "modal:trash",
            "Move to Trash",
            ui::act(|a| a.delete_run(true)),
        ));
    }
    d.row(row);
    "Delete this entry?".into()
}

fn help(d: &mut Doc) -> String {
    for (keys, what) in [
        ("Tab / Shift+Tab", "Next / previous control"),
        ("↑ ↓ ← →  or h j k l", "Move between controls"),
        ("Enter / Space", "Activate the highlighted control"),
        ("Mouse", "Click controls, wheel to scroll"),
        ("PgUp / PgDn / Home / End", "Scroll the page or dialog"),
        ("F1", "Guide & info (press again to go back)"),
        (
            "F2 F3 F4 F5 F6",
            "Optimize, Current run, Profiles & runs, Hardware, Settings",
        ),
        ("F8", "Open result"),
        (
            "Ctrl+R",
            "Run (on Optimize) or Run this plan (on a preview)",
        ),
        ("Ctrl+P", "Preview plan"),
        ("Ctrl+S", "Save settings"),
        ("Ctrl+U", "Clear the text field"),
        ("Esc", "Close dialog, trial detail or guide"),
        ("q / Ctrl+Q / F10", "Quit (asks first if work is running)"),
    ] {
        d.pair(keys, what, ui::fg(ui::SECOND));
    }
    d.gap();
    d.muted("To select text with the mouse, hold Shift (most terminals) while dragging.");
    d.button("modal:keep", "Close", ui::act(App::close_modal));
    "Keys".into()
}

fn picker(app: &App, d: &mut Doc) -> String {
    let p = &app.picker;
    let mode = p.mode.unwrap_or(PickerMode::Install);
    let spec = FieldSpec {
        submit: Some(ui::act(App::picker_browse)),
        ..text_field(|a| &mut a.picker.path_text)
    };
    d.field(
        "picker:path",
        "Path (Enter to browse)",
        &p.path_text,
        "Type a folder path",
        spec,
    );
    d.field(
        "picker:filter",
        "Filter",
        &p.filter,
        "Type to filter names",
        text_field(|a| &mut a.picker.filter),
    );
    let mut row = Vec::new();
    if let Some(parent) = p.listing.as_ref().and_then(|l| l.parent.clone()) {
        row.push(ui::button(
            "picker:up",
            "↑ Up",
            ui::act(move |a| a.picker_load(PathBuf::from(&parent))),
        ));
    }
    row.push(ui::button(
        "picker:browse",
        "Browse",
        ui::act(App::picker_browse),
    ));
    d.row(row);
    d.gap();
    if p.loading {
        d.muted("Reading folder…");
    } else if let Some(error) = &p.error {
        d.error(error);
    } else if let Some(listing) = &p.listing {
        let needle = p.filter.to_lowercase();
        let shown: Vec<_> = listing
            .entries
            .iter()
            .filter(|e| e.name.to_lowercase().contains(&needle))
            .collect();
        if shown.is_empty() {
            d.muted("Nothing here matches.");
        }
        for (i, entry) in shown.iter().take(500).enumerate() {
            let path = entry.path.clone();
            let id = format!("picker:e{i}");
            if entry.is_dir {
                d.choice(
                    id,
                    &format!("▸ {}/", entry.name),
                    ui::fg(ui::FG),
                    ui::act(move |a| a.picker_load(PathBuf::from(&path))),
                );
            } else {
                let on = p.selected_file.as_deref() == Some(entry.path.as_str());
                let label = format!(
                    "{} {}   {}",
                    if on { "●" } else { "○" },
                    entry.name,
                    crate::settings::format_size(entry.size)
                );
                d.choice(
                    id,
                    &label,
                    ui::fg(if on { ui::ACCENT } else { ui::SECOND }),
                    ui::act(move |a| {
                        let same = a.picker.selected_file.as_deref() == Some(path.as_str());
                        a.picker.selected_file = (!same).then(|| path.clone());
                    }),
                );
            }
        }
        if shown.len() > 500 {
            d.muted(&format!(
                "{} more entries. Use the filter.",
                shown.len() - 500
            ));
        }
    }
    d.gap();
    let confirm: Item = if p.confirm_path().is_some() {
        ui::primary("modal:go", p.confirm_label(), ui::act(App::confirm_picker))
    } else {
        Item::Disabled(p.confirm_label().into())
    };
    d.row(vec![
        ui::button("modal:keep", "Cancel", ui::act(App::close_modal)),
        confirm,
    ]);
    match mode {
        PickerMode::Install => "Choose a Basalt folder or binary",
        PickerMode::Profile => "Choose a saved profile",
        PickerMode::ModelsFolder => "Choose a models folder",
        PickerMode::OutputFolder => "Choose a runs folder",
    }
    .into()
}
