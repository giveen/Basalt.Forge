use crate::app::Forge;
use crate::optimizer::Goal;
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

impl Forge {
    pub fn runs_page(&self, width: Pixels, cx: &Context<Self>) -> Div {
        let narrow = width < px(1180.);
        let header = self.page_header(
            "Profiles & runs",
            "Open a saved profile, review a preview or resume a stopped run.".into(),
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
                let (mode_icon_name, mode_title) = mode_display(&record.mode);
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
                    .child(label(
                        if record.mode == "run" && record.status != "done" {
                            "Benchmark run"
                        } else {
                            mode_title
                        },
                        12.,
                        SOFT,
                    ))
                    .child(meta_dot())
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
                                label(
                                    crate::models::display_name(&record.model_name).to_owned(),
                                    14.,
                                    FG,
                                )
                                .font_family("BasaltMedium")
                                .truncate(),
                            )
                            .child(status_pill(status_label, status_color))
                            .when(active, |d| d.child(status_pill("ACTIVE", ACCENT))),
                    )
                    .child(meta_row);
                if !record.detail.is_empty() && record.status != "done" {
                    info_col = info_col.child(
                        label(super::result::readable_error(&record.detail), 12., MUTED).truncate(),
                    );
                }
                let compact_open = secondary_button(if active {
                    "View run"
                } else if record.status == "done" && !record.config_path.is_empty() {
                    "Open profile"
                } else if record.mode == "plan" {
                    "View plan"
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
                let mut actions = row().flex_none().gap(px(6.));
                if record.status == "done"
                    && record.mode != "plan"
                    && !record.config_path.is_empty()
                {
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
                let card = if narrow {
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
                        .child(row().w_full().justify_end().child(actions))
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
                };
                body = body.child(card);
            }
        }
        self.page_scroll("runs-scroll", width, body)
    }
}
