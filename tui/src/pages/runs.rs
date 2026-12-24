use crate::app::{App, Page, Resume};
use crate::models::HistoryMetadata;
use crate::optimizer::Goal;
use crate::settings::RunRecord;
use crate::ui::{self, AMBER, Doc, MUTED, RED};

include!(concat!(env!("OUT_DIR"), "/runs.rs"));

pub fn view(app: &App, d: &mut Doc) {
    d.header(
        "Profiles & runs",
        "Newest runs, or choose a model to see its variants and runs.",
        vec![ui::primary(
            "runs-new",
            "New run",
            ui::act(|a| a.navigate(Page::Optimize)),
        )],
    );
    if let Some(message) = &app.history_notice {
        d.warn(message);
    }
    d.gap();
    if app.recent.is_empty() {
        d.panel("No runs yet", ui::LINE, |d| {
            d.text("Start an Instant profile, a plan preview or a live optimizer run. Each one appears here with its files.");
        });
        return;
    }
    let records = &app.recent;
    d.row(vec![
        ui::tab(
            "runs-latest",
            "Latest",
            app.history_latest,
            ui::act(|a| {
                a.history_latest = true;
                a.history_offset = 0;
            }),
        ),
        ui::tab(
            "runs-models",
            "Models",
            !app.history_latest,
            ui::act(|a| {
                a.history_latest = false;
                a.history_offset = 0;
            }),
        ),
    ]);
    d.gap();
    if app.history_latest {
        let count = records.len();
        let range = run_page(count, app.history_offset);
        let shown = if count > RUNS_PER_PAGE {
            format!("{}–{} of {count}", range.start + 1, range.end)
        } else {
            format!("{count} run{}", if count == 1 { "" } else { "s" })
        };
        d.styled("Latest", ui::bold(ui::FG));
        d.muted(&shown);
        let mut pager = Vec::new();
        if range.start > 0 {
            pager.push(ui::button(
                "runs-newer",
                "Newer",
                ui::act(|a| {
                    a.history_latest = true;
                    a.history_offset = a.history_offset.saturating_sub(RUNS_PER_PAGE);
                }),
            ));
        }
        if range.end < count {
            pager.push(ui::button(
                "runs-older",
                "Older",
                ui::act(|a| {
                    a.history_latest = true;
                    a.history_offset += RUNS_PER_PAGE;
                }),
            ));
        }
        d.gap();
        for index in range {
            card(app, &records[index], d);
        }
        d.row(pager);
        return;
    }
    let families = families(records, &app.history_metadata);
    let (family_at, pack_at) = selection(&families, records, app.history_model.as_deref());
    let Some(family) = families.get(family_at) else {
        return;
    };

    d.panel("Models", ui::LINE, |d| {
        for (i, f) in families.iter().enumerate() {
            let on = i == family_at;
            let count: usize = f.packs.iter().map(Vec::len).sum();
            let key = model_key(&records[f.packs[0][0]]).to_owned();
            let label = format!("{} {}  ({count})", if on { "▸" } else { " " }, f.title);
            d.choice(
                format!("family:{i}"),
                &label,
                if on {
                    ui::bold(ui::ACCENT)
                } else {
                    ui::fg(ui::SECOND)
                },
                ui::act(move |a| {
                    a.history_model = Some(key.clone());
                    a.history_latest = false;
                    a.history_offset = 0;
                }),
            );
        }
    });
    if family.packs.len() > 1 {
        d.gap();
        d.styled("Variants", ui::bold(ui::MUTED));
        let tabs = variant_tabs(family, records);
        d.row(
            tabs.into_iter()
                .enumerate()
                .map(|(i, (name, record, count))| {
                    let key = model_key(&records[record]).to_owned();
                    ui::tab(
                        format!("variant:{i}"),
                        &format!("{name} ({count})"),
                        i == pack_at,
                        ui::act(move |a| {
                            a.history_model = Some(key.clone());
                            a.history_latest = false;
                            a.history_offset = 0;
                        }),
                    )
                })
                .collect(),
        );
    }
    let Some(pack) = family.packs.get(pack_at) else {
        return;
    };
    let count = pack.len();
    let range = run_page(count, app.history_offset);
    let first = &records[pack[0]];
    d.gap();
    d.styled(pack_name(first), ui::bold(ui::FG));
    d.muted(&first.model);
    let shown = if count > RUNS_PER_PAGE {
        format!("{}–{} of {count}", range.start + 1, range.end)
    } else {
        format!("{count} run{}", if count == 1 { "" } else { "s" })
    };
    d.muted(&shown);
    let pager = |start: usize, end: usize| {
        let mut row = Vec::new();
        if start > 0 {
            row.push(ui::button(
                "runs-newer",
                "Newer",
                ui::act(move |a| a.history_offset = start.saturating_sub(RUNS_PER_PAGE)),
            ));
        }
        if end < count {
            row.push(ui::button(
                "runs-older",
                "Older",
                ui::act(move |a| a.history_offset = end),
            ));
        }
        row
    };
    d.gap();
    for &index in &pack[range.clone()] {
        card(app, &records[index], d);
    }
    d.row(pager(range.start, range.end));
}

fn card(app: &App, record: &RunRecord, d: &mut Doc) {
    let active = app.active_run.as_ref().is_some_and(|r| r.id == record.id);
    let (status, hex) = status_colors(&record.status);
    let goal = Goal::ALL
        .into_iter()
        .find(|g| g.value() == record.goal)
        .map_or(record.goal.as_str(), |g| g.label());
    let is_new = app.history_new.as_deref() == Some(record.id.as_str());
    let tag = if active {
        " · ACTIVE"
    } else if is_new {
        " · NEW"
    } else {
        ""
    };
    let title = format!("{} · {status}{tag}", entry_title(record));
    let id = record.id.clone();
    d.panel(&title, if active { ui::ACCENT } else { ui::LINE }, |d| {
        if app.history_latest {
            d.styled(pack_name(record), ui::bold(ui::ACCENT));
        }
        d.styled(
            &format!("{status}  ·  {goal} · {}", short_time(&record.created)),
            ui::fg(hex),
        );
        if !record.detail.is_empty() && record.status != "done" {
            d.muted(&record.detail);
        }
        let open = if active {
            "View run"
        } else if record.mode == "plan" {
            "View plan"
        } else if record.status == "done" && !record.config_path.is_empty() {
            "Open profile"
        } else {
            "Details"
        };
        let target = id.clone();
        let mut row = vec![ui::button(
            format!("open:{id}"),
            open,
            ui::act(move |a| a.open_record(&target)),
        )];
        if record.status == "done" && record.mode != "plan" && !record.config_path.is_empty() {
            let path = record.config_path.clone();
            row.push(ui::button(
                format!("copy:{id}"),
                "Copy config path",
                ui::act(move |a| a.copy(path.clone(), "Config path copied.")),
            ));
        }
        if record.mode == "run"
            && matches!(record.status.as_str(), "cancelled" | "interrupted")
            && app.active_run.is_none()
        {
            let target = id.clone();
            row.push(ui::button(
                format!("resume:{id}"),
                "Resume",
                ui::act(move |a| a.start_stopped_run(&target, Resume::Continue)),
            ));
        }
        if !app.run_in_use(record) {
            let target = id.clone();
            row.push(ui::danger(
                format!("delete:{id}"),
                "Delete",
                ui::act(move |a| a.ask_delete_run(&target)),
            ));
        }
        d.row(row);
    });
}
