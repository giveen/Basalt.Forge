use crate::app::Forge;
use crate::state::Page;
use crate::theme::*;
use gpui::prelude::*;
use gpui::*;

fn short_time(raw: &str) -> String {
    if raw.len() >= 16 {
        raw[..16].replace('T', " ")
    } else {
        raw.to_string()
    }
}

fn mode_title(mode: &str) -> &'static str {
    match mode {
        "instant" => "Instant profile",
        "plan" => "Preview plan",
        _ => "Run optimizer",
    }
}

fn mode_icon(mode: &str) -> &'static str {
    match mode {
        "instant" => "bolt",
        "plan" => "sliders",
        _ => "play",
    }
}

fn status_colors(status: &str) -> (&'static str, u32) {
    match status {
        "done" => ("DONE", GREEN),
        "running" => ("RUNNING", AMBER),
        "cancelled" => ("STOPPED", AMBER),
        "interrupted" => ("INTERRUPTED", AMBER),
        "failed" => ("FAILED", RED),
        _ => ("UNKNOWN", MUTED),
    }
}

impl Forge {
    pub fn runs_page(&self, cx: &Context<Self>) -> Div {
        let width = px(1280.);
        let header = self.page_header(
            "Runs",
            "Optimizer runs saved on this computer.".into(),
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
        let mut body = col().w_full().gap(px(12.)).child(header);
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
            for (index, record) in self.s.recent.iter().enumerate() {
                let (status_label, status_color) = status_colors(&record.status);
                let active = self
                    .s
                    .active_run
                    .as_ref()
                    .is_some_and(|run| run.id == record.id);
                let open_id = record.id.clone();
                let resume_id = record.id.clone();
                let mut card = panel().gap(px(8.)).p(px(14.)).child(
                    row()
                        .items_start()
                        .w_full()
                        .gap(px(12.))
                        .child(
                            row()
                                .size(px(34.))
                                .flex_none()
                                .justify_center()
                                .rounded(px(8.))
                                .bg(rgb(FIELD))
                                .child(icon(mode_icon(&record.mode)).size(px(17.))),
                        )
                        .child(
                            col()
                                .flex_1()
                                .min_w_0()
                                .gap(px(2.))
                                .child(
                                    row()
                                        .gap(px(8.))
                                        .child(
                                            label(record.model_name.clone(), 14.5, FG)
                                                .font_family("BasaltMedium")
                                                .min_w_0()
                                                .truncate(),
                                        )
                                        .child(
                                            label(status_label, 11.5, status_color)
                                                .font_family("BasaltMedium"),
                                        ),
                                )
                                .child(label(
                                    format!(
                                        "{} · {} · {}{}",
                                        mode_title(&record.mode),
                                        record.goal,
                                        short_time(&record.created),
                                        if active { " · active" } else { "" }
                                    ),
                                    12.5,
                                    SOFT,
                                ))
                                .child(
                                    label(record.detail.clone(), 12.5, MUTED).line_height(px(18.)),
                                ),
                        )
                        .child(
                            row()
                                .flex_none()
                                .gap(px(8.))
                                .child(action(
                                    cx,
                                    ("run-open", index),
                                    secondary_button(if active { "View run" } else { "Open" }),
                                    move |ui, window, cx| ui.open_record(&open_id, window, cx),
                                ))
                                .when(
                                    record.mode == "run"
                                        && record.status != "done"
                                        && record.status != "running",
                                    |d| {
                                        d.child(action(
                                            cx,
                                            ("run-resume", index),
                                            secondary_button("Resume"),
                                            move |ui, window, cx| {
                                                ui.resume_record(&resume_id, window, cx)
                                            },
                                        ))
                                    },
                                ),
                        ),
                );
                if !record.config_path.is_empty() && record.status == "done" {
                    card = card.child(
                        row().w_full().pl(px(46.)).child(
                            mono(record.config_path.clone(), 11.5, MUTED)
                                .min_w_0()
                                .truncate(),
                        ),
                    );
                }
                body = body.child(card);
            }
        }
        self.page_scroll("runs-scroll", width, body)
    }
}
