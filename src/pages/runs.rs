use crate::app::Forge;
use crate::optimizer::Goal;
use crate::settings::RunRecord;
use crate::state::Page;
use crate::theme::*;
use gpui::prelude::*;
use gpui::*;

const MUTED_GREEN: u32 = 0x7db893;

pub(super) struct PathTooltip {
    pub(super) text: SharedString,
}

impl Render for PathTooltip {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .px(px(9.))
            .py(px(5.))
            .rounded(px(6.))
            .bg(rgb(0x1c2026))
            .border_1()
            .border_color(rgba(BORDER_STRONG))
            .child(mono(self.text.clone(), 11., SOFT))
    }
}

fn short_time(raw: &str) -> String {
    raw.get(..16)
        .map(|head| head.replace('T', " "))
        .unwrap_or_else(|| raw.to_string())
}

fn mode_display(mode: &str) -> (&'static str, &'static str) {
    match mode {
        "instant" => ("bolt", "Instant profile"),
        "plan" => ("sliders", "Preview plan"),
        _ => ("sliders", "Optimized profile"),
    }
}

fn status_colors(status: &str) -> (&'static str, u32) {
    match status {
        "done" => ("DONE", MUTED_GREEN),
        "blocked" => ("UNAVAILABLE", AMBER),
        "running" => ("RUNNING", AMBER),
        "cancelled" => ("STOPPED", AMBER),
        "interrupted" => ("INTERRUPTED", AMBER),
        "failed" => ("FAILED", RED),
        _ => ("UNKNOWN", MUTED),
    }
}

fn meta_dot() -> Div {
    div()
        .size(px(2.5))
        .flex_none()
        .rounded(px(999.))
        .bg(rgb(DIM))
}

fn model_key(record: &RunRecord) -> &str {
    if record.model.is_empty() {
        &record.model_name
    } else {
        &record.model
    }
}

// Preserve history order both between models and within each group.
fn model_groups(records: &[RunRecord]) -> Vec<Vec<usize>> {
    let mut positions = std::collections::HashMap::new();
    let mut groups: Vec<Vec<usize>> = Vec::new();
    for (index, record) in records.iter().enumerate() {
        let pos = *positions.entry(model_key(record)).or_insert_with(|| {
            groups.push(Vec::new());
            groups.len() - 1
        });
        groups[pos].push(index);
    }
    groups
}

fn entry_title(record: &RunRecord) -> &'static str {
    if record.mode == "run" && record.status != "done" {
        "Benchmark run"
    } else {
        mode_display(&record.mode).1
    }
}

impl Forge {
    pub(super) fn delete_run_view(
        &self,
        id: &str,
        warning: Option<&str>,
        cx: &Context<Self>,
    ) -> Div {
        let Some(record) = self.s.recent.iter().find(|r| r.id == id) else {
            return div();
        };
        let actions = row()
            .w_full()
            .justify_end()
            .gap(px(8.))
            .child(action(
                cx,
                "cancel-delete",
                secondary_button("Cancel"),
                |ui, w, cx| ui.close_modal(w, cx),
            ))
            .child(action(
                cx,
                "remove-history",
                secondary_button("Remove from history"),
                |ui, w, cx| ui.delete_run(false, w, cx),
            ))
            .when(warning.is_none(), |row| {
                row.child(action(
                    cx,
                    "trash-run",
                    danger_button("Move to Trash"),
                    |ui, w, cx| ui.delete_run(true, w, cx),
                ))
            });
        modal_layer(col().w(px(560.)).p(px(22.)).gap(px(12.)).bg(rgb(CARD)).rounded(px(12.))
            .border_1().border_color(rgba(BORDER_STRONG)).occlude()
            .child(label("Delete this entry?", 18., FG).font_family("BasaltSemibold"))
            .child(label(format!("{} · {} · {}", crate::models::display_name(&record.model_name), entry_title(record), short_time(&record.created)), 14., FG))
            .child(mono(record.dir.clone(), 11.5, SOFT).w_full())
            .child(label("Choose Remove from history to keep all files on disk.", 13., SOFT))
            .child(if let Some(reason) = warning {
                label(reason.to_owned(), 13., AMBER)
            } else {
                label("Move to Trash also removes this run folder, including any saved profile, report and logs. Commands using that profile will stop working. The model stays in place.", 13., SOFT)
            })
            .child(actions))
    }

    pub fn runs_page(&self, width: Pixels, cx: &Context<Self>) -> Div {
        let narrow = width < px(1180.);
        let header = self.page_header(
            "Profiles & runs",
            "Grouped by model, most recent first. Select a model to collapse or expand its runs."
                .into(),
            Some(
                action(
                    cx,
                    "runs-new",
                    primary_button("New run"),
                    |ui, window, cx| ui.navigate(Page::Optimize, window, cx),
                )
                .into_any_element(),
            ),
        );
        let mut body = col().w_full().gap(px(10.)).child(header);
        if let Some(message) = &self.s.history_notice {
            body = body.child(label(message.clone(), 13., AMBER).w_full());
        }
        if self.s.recent.is_empty() {
            body = body.child(
                panel()
                    .gap(px(6.))
                    .child(label("No runs yet.", 15.5, FG).font_family("BasaltSemibold"))
                    .child(label(
                        "Start an Instant profile, a plan preview or a live optimizer run. Each one appears here with its files.",
                        13.5,
                        SOFT,
                    )),
            );
        } else {
            for indices in model_groups(&self.s.recent) {
                let first = indices[0];
                let record = &self.s.recent[first];
                let key = model_key(record).to_owned();
                let path = key.clone();
                let collapsed = self.s.collapsed_models.contains(&key);
                let limit = self.s.visible_runs.get(&key).copied().unwrap_or(5);
                let count = indices.len();
                let title = row()
                    .w_full()
                    .min_w_0()
                    .gap(px(9.))
                    .mt(px(5.))
                    .px(px(8.))
                    .py(px(8.))
                    .rounded(px(7.))
                    .hover(|d| d.bg(rgb(HOVER)))
                    .child(
                        icon(if collapsed { "chevron" } else { "down" })
                            .size(px(14.))
                            .text_color(rgb(SOFT)),
                    )
                    .child(
                        label(
                            crate::models::display_name(&record.model_name).to_owned(),
                            15.,
                            FG,
                        )
                        .font_family("BasaltSemibold")
                        .flex_1()
                        .min_w_0()
                        .truncate(),
                    )
                    .child(label(
                        format!("{count} run{}", if count == 1 { "" } else { "s" }),
                        12.,
                        MUTED,
                    ));
                body = body.child(
                    action(cx, ("model-runs", first), title, move |ui, _, _| {
                        if !ui.s.collapsed_models.remove(&key) {
                            ui.s.collapsed_models.insert(key.clone());
                        }
                    })
                    .tooltip(move |_, cx| {
                        cx.new(|_| PathTooltip {
                            text: path.clone().into(),
                        })
                        .into()
                    }),
                );
                if !collapsed {
                    for index in indices.into_iter().take(limit) {
                        body = body.child(self.run_card(index, narrow, cx));
                    }
                    if count > limit {
                        let key = model_key(record).to_owned();
                        body = body.child(action(
                            cx,
                            ("older-runs", first),
                            secondary_button("Show older runs"),
                            move |ui, _, cx| {
                                ui.s.visible_runs.insert(key.clone(), limit + 20);
                                cx.notify();
                            },
                        ));
                    }
                }
            }
        }
        self.page_scroll("runs-scroll", width, body)
    }

    fn run_card(&self, index: usize, narrow: bool, cx: &Context<Self>) -> Div {
        let record = &self.s.recent[index];
        let (status_label, status_color) = status_colors(&record.status);
        let (mode_icon_name, _) = mode_display(&record.mode);
        let active = self
            .s
            .active_run
            .as_ref()
            .is_some_and(|run| run.id == record.id);
        let open_id = record.id.clone();
        let resume_id = record.id.clone();
        let icon_box = row()
            .size(px(30.))
            .flex_none()
            .justify_center()
            .rounded(px(7.))
            .bg(rgb(WELL))
            .border_1()
            .border_color(rgba(BORDER_SUBTLE))
            .child(icon(mode_icon_name).size(px(14.)));
        let goal = Goal::ALL
            .into_iter()
            .find(|goal| goal.value() == record.goal)
            .map(|goal| goal.label().to_string())
            .unwrap_or_else(|| record.goal.clone());
        let meta_row = row()
            .w_full()
            .min_w_0()
            .flex_wrap()
            .items_center()
            .gap_x(px(6.))
            .gap_y(px(2.))
            .child(label(goal, 12., SOFT))
            .child(meta_dot())
            .child(mono(short_time(&record.created), 10.5, MUTED));
        let mut info_col = col()
            .flex_1()
            .min_w_0()
            .gap(px(3.))
            .child(
                row()
                    .w_full()
                    .min_w_0()
                    .gap(px(8.))
                    .child(
                        label(entry_title(record), 14., FG)
                            .font_family("BasaltMedium")
                            .truncate(),
                    )
                    .child(status_pill(status_label, status_color))
                    .when(active, |d| d.child(status_pill("ACTIVE", ACCENT))),
            )
            .child(meta_row);
        if !record.detail.is_empty() && record.status != "done" {
            info_col = info_col
                .child(label(super::result::readable_error(&record.detail), 12., MUTED).truncate());
        }
        let compact_open = secondary_button(if active {
            "View run"
        } else if record.mode == "plan" {
            "View plan"
        } else if record.status == "done" && !record.config_path.is_empty() {
            "Open profile"
        } else {
            "Details"
        })
        .h(px(30.))
        .px(px(10.))
        .text_size(px(12.));
        let compact_resume = secondary_button("Resume")
            .h(px(30.))
            .px(px(10.))
            .text_size(px(12.));
        let mut actions = row().flex_none().gap(px(6.)).flex_wrap();
        if record.status == "done" && record.mode != "plan" && !record.config_path.is_empty() {
            let tip_text = record.config_path.clone();
            let copy_path = record.config_path.clone();
            let chip = action(
                cx,
                ("run-config-copy", index),
                row()
                    .h(px(24.))
                    .px(px(7.))
                    .gap(px(5.))
                    .rounded(px(5.))
                    .bg(rgb(WELL))
                    .border_1()
                    .border_color(rgba(BORDER_SUBTLE))
                    .hover(|d| d.bg(rgb(HOVER)).border_color(rgba(BORDER_STRONG)))
                    .child(icon("copy").size(px(11.)).text_color(rgb(MUTED)))
                    .child(label("Copy config path", 12., SOFT)),
                move |ui, _, cx| ui.copy_text(copy_path.clone(), "Config path copied.", cx),
            )
            .tooltip(move |_, cx| {
                cx.new(|_| PathTooltip {
                    text: tip_text.clone().into(),
                })
                .into()
            });
            actions = actions.child(chip);
        }
        actions = actions
            .child(action(
                cx,
                ("run-open", index),
                compact_open,
                move |ui, window, cx| ui.open_record(&open_id, window, cx),
            ))
            .when(
                record.mode == "run"
                    && matches!(record.status.as_str(), "cancelled" | "interrupted"),
                |d| {
                    d.child(action(
                        cx,
                        ("run-resume", index),
                        compact_resume,
                        move |ui, window, cx| ui.resume_record(&resume_id, window, cx),
                    ))
                },
            );
        if !self.run_in_use(record) {
            let id = record.id.clone();
            actions = actions.child(action(
                cx,
                ("delete-run", index),
                secondary_button("Delete")
                    .h(px(30.))
                    .px(px(10.))
                    .text_size(px(12.))
                    .text_color(rgb(RED)),
                move |ui, w, cx| ui.ask_delete_run(&id, w, cx),
            ));
        }
        if narrow {
            panel()
                .gap(px(8.))
                .p(px(12.))
                .child(
                    row()
                        .items_start()
                        .w_full()
                        .gap(px(10.))
                        .child(icon_box)
                        .child(info_col),
                )
                .child(actions.w_full().justify_end())
        } else {
            panel().gap(px(0.)).p(px(12.)).child(
                row()
                    .items_center()
                    .w_full()
                    .gap(px(10.))
                    .child(icon_box)
                    .child(info_col)
                    .child(actions),
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{RunRecord, model_groups};

    #[test]
    fn groups_preserve_recency_and_distinct_model_paths() {
        let records = ["/a/q.basalt", "/b/q.basalt", "/a/q.basalt", "", ""].map(|path| RunRecord {
            model: path.into(),
            model_name: "q.basalt".into(),
            ..Default::default()
        });
        assert_eq!(model_groups(&records), [vec![0, 2], vec![1], vec![3, 4]]);
    }
}
