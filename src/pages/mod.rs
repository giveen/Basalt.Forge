mod optimize;
mod result;
mod run;
mod runs;
mod settings;
mod setup;

pub use setup::checklist;

use crate::app::Forge;
use crate::picker::PickerMode;
use crate::settings::format_size;
use crate::state::{Modal, Page, PickPurpose};
use crate::theme::*;
use gpui::prelude::*;
use gpui::*;

impl Forge {
    pub fn sidebar(&self, width: Pixels, cx: &Context<Self>) -> Div {
        let s = &self.s;
        let mut nav = col().w_full().gap(px(2.));
        let item =
            |id: &'static str, icon_name: &'static str, title: &'static str, active: bool| {
                let base = row()
                    .h(px(36.))
                    .w_full()
                    .gap(px(10.))
                    .px(px(10.))
                    .rounded(px(8.))
                    .child(icon(icon_name).size(px(16.)).text_color(rgb(if active {
                        ACCENT
                    } else {
                        SOFT
                    })))
                    .child(
                        label(title, 14., if active { FG } else { SOFT })
                            .font_family("BasaltMedium"),
                    )
                    .when(active, |d| d.bg(rgb(0x1e1f23)));
                action(cx, id, base, move |ui, window, cx| {
                    let page = match id {
                        "optimize" => Page::Optimize,
                        "run" => Page::Run,
                        "runs" => Page::Runs,
                        "settings" => Page::Settings,
                        _ => Page::Optimize,
                    };
                    ui.navigate(page, window, cx);
                })
                .hover(|d| d.bg(rgb(HOVER)))
            };
        nav = nav
            .child(item(
                "optimize",
                "sliders",
                "Optimize",
                s.page == Page::Optimize,
            ))
            .when(s.active_run.is_some(), |d| {
                d.child(item("run", "play", "Current run", s.page == Page::Run))
            })
            .child(item(
                "runs",
                "clock",
                "Runs",
                matches!(s.page, Page::Runs | Page::Result),
            ))
            .child(item(
                "settings",
                "gear",
                "Settings",
                s.page == Page::Settings,
            ));

        let root_name = std::path::Path::new(&s.settings.root)
            .file_name()
            .map(|v| v.to_string_lossy().into_owned())
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| "No install selected".into());
        let ready = s.report.as_ref().is_some_and(|r| {
            crate::install::report_matches(r, &s.settings.root, &s.settings.python)
        });
        let status_color = if ready { GREEN } else { AMBER };
        let status_text = if s.validating {
            "Checking install…"
        } else if ready {
            "Basalt install ready"
        } else {
            "Install needs attention"
        };
        let mut footer = col()
            .w_full()
            .gap(px(8.))
            .p(px(10.))
            .rounded(px(8.))
            .bg(rgb(0x18191c))
            .border_1()
            .border_color(rgb(0x25272c));
        footer = footer
            .child(
                row()
                    .w_full()
                    .min_w_0()
                    .gap(px(8.))
                    .child(
                        div()
                            .size(px(8.))
                            .flex_none()
                            .rounded(px(4.))
                            .bg(rgb(status_color)),
                    )
                    .child(label(status_text, 12.5, SOFT).flex_1().min_w_0().truncate()),
            )
            .child(
                row()
                    .w_full()
                    .min_w_0()
                    .child(label(root_name, 12., MUTED).flex_1().min_w_0().truncate()),
            );
        footer = footer.child(action(
            cx,
            "sidebar-change",
            row()
                .gap(px(6.))
                .child(icon("folder").size(px(13.)))
                .child(label("Change install", 12.5, FG)),
            |ui, window, cx| ui.navigate(Page::Settings, window, cx),
        ));
        if let Some(run) = &s.active_run {
            let elapsed = run.started.elapsed().as_secs();
            footer = footer.child(action(
                cx,
                "sidebar-run",
                row()
                    .gap(px(8.))
                    .h(px(32.))
                    .child(icon("play").size(px(13.)).text_color(rgb(ACCENT)))
                    .child(label(format!("Running · {elapsed}s"), 12.5, FG)),
                |ui, window, cx| ui.navigate(Page::Run, window, cx),
            ));
        }
        let side = col()
            .w(px(224.))
            .h_full()
            .flex_none()
            .bg(rgb(SIDE))
            .border_r_1()
            .border_color(rgb(0x24262b))
            .px(px(14.))
            .py(px(18.));
        side.child(
            row()
                .gap(px(9.))
                .mb(px(22.))
                .px(px(4.))
                .child(icon("bolt").size(px(20.)).text_color(rgb(ACCENT)))
                .child(label("Basalt Forge", 16.5, FG).font_family("BasaltSemibold")),
        )
        .child(nav)
        .child(div().flex_1())
        .child(footer)
        .when(width < px(1080.), |d| d.w(px(196.)))
    }

    pub fn modal_view(&self, window: &mut Window, cx: &Context<Self>) -> Div {
        match self.s.modal.as_ref() {
            Some(Modal::Picker) => self.picker_view(window, cx),
            Some(Modal::Confirm(PickPurpose::ConfirmRun)) => self.confirm_run_view(cx),
            Some(Modal::Confirm(PickPurpose::ConfirmStop)) => self.confirm_stop_view(cx),
            None => div(),
        }
    }

    fn confirm_run_view(&self, cx: &Context<Self>) -> Div {
        let model = self
            .selected_model()
            .map(|m| m.name)
            .unwrap_or_else(|| "No model".into());
        let form = &self.s.form;
        let body = col()
            .w_full()
            .gap(px(10.))
            .child(label("Run the optimizer?", 18., FG).font_family("BasaltSemibold"))
            .child(label(
                format!(
                    "{model} · {} · {} · {}",
                    form.goal.label(),
                    form.mode.label(),
                    if form.full { "Full depth" } else { "Quick depth" }
                ),
                14.,
                SOFT,
            ))
            .child(
                col()
                    .w_full()
                    .gap(px(8.))
                    .p(px(12.))
                    .rounded(px(8.))
                    .bg(rgb(0x22201c))
                    .border_1()
                    .border_color(rgb(0x5b4527))
                    .child(label("Live runs use the GPU heavily", 13.5, AMBER).font_family("BasaltMedium"))
                    .child(label(
                        "The optimizer loads the model and runs many benchmarks. It can take a long time. Close any running Basalt serve or benchmark process before you continue.",
                        13.,
                        SOFT,
                    )),
            );
        let actions = row()
            .w_full()
            .justify_end()
            .gap(px(8.))
            .mt(px(8.))
            .child(action(
                cx,
                "confirm-run-cancel",
                secondary_button("Cancel"),
                |ui, window, cx| ui.close_modal(window, cx),
            ))
            .child(action(
                cx,
                "confirm-run-start",
                primary_button("Run optimizer"),
                |ui, window, cx| ui.confirm_modal(window, cx),
            ));
        modal_layer(
            col()
                .w(px(520.))
                .max_w(relative(0.92))
                .gap(px(12.))
                .p(px(22.))
                .rounded(px(12.))
                .bg(rgb(CARD))
                .border_1()
                .border_color(rgb(0x34373d))
                .occlude()
                .child(body)
                .child(actions),
        )
    }

    fn confirm_stop_view(&self, cx: &Context<Self>) -> Div {
        let body = col()
            .w_full()
            .gap(px(10.))
            .child(label("Stop the optimizer?", 18., FG).font_family("BasaltSemibold"))
            .child(label(
                "Forge stops the optimizer and its benchmark processes. The trial ledger stays in the run folder, so you can resume this live run later.",
                14.,
                SOFT,
            ));
        let actions = row()
            .w_full()
            .justify_end()
            .gap(px(8.))
            .mt(px(8.))
            .child(action(
                cx,
                "confirm-stop-cancel",
                secondary_button("Keep running"),
                |ui, window, cx| ui.close_modal(window, cx),
            ))
            .child(action(
                cx,
                "confirm-stop-run",
                danger_button("Stop run"),
                |ui, window, cx| ui.confirm_modal(window, cx),
            ));
        modal_layer(
            col()
                .w(px(480.))
                .max_w(relative(0.92))
                .gap(px(12.))
                .p(px(22.))
                .rounded(px(12.))
                .bg(rgb(CARD))
                .border_1()
                .border_color(rgb(0x34373d))
                .occlude()
                .child(body)
                .child(actions),
        )
    }

    fn picker_view(&self, window: &Window, cx: &Context<Self>) -> Div {
        let picker = &self.s.picker;
        let (heading, location) = match picker.mode {
            PickerMode::Install => ("Choose a Basalt folder or binary", "On this PC"),
            PickerMode::Model => ("Choose a model pack", "On this PC"),
            PickerMode::ModelsFolder => ("Choose a models folder", "On this PC"),
            PickerMode::OutputFolder => ("Choose a runs folder", "On this PC"),
        };
        let narrow = window.viewport_size().width < px(860.);
        let header = row()
            .flex_none()
            .h(px(56.))
            .px(px(20.))
            .pt(px(8.))
            .gap(px(12.))
            .child(label(heading, 17., FG).font_family("BasaltSemibold"))
            .child(label(location, 12.5, MUTED))
            .child(div().flex_1())
            .child(action(
                cx,
                "picker-close",
                row()
                    .size(px(32.))
                    .justify_center()
                    .rounded(px(7.))
                    .hover(|d| d.bg(rgb(HOVER)))
                    .child(icon("x")),
                |ui, window, cx| ui.close_modal(window, cx),
            ));
        let bar = row()
            .flex_none()
            .min_h(px(48.))
            .px(px(20.))
            .pb(px(8.))
            .gap(px(8.))
            .child(action(
                cx,
                "picker-up",
                row()
                    .size(px(34.))
                    .justify_center()
                    .rounded(px(7.))
                    .bg(rgb(0x202125))
                    .border_1()
                    .border_color(rgb(0x36373b))
                    .hover(|d| d.bg(rgb(HOVER)))
                    .child(icon("up")),
                |ui, window, cx| ui.picker_up(window, cx),
            ))
            .child(div().flex_1().min_w_0().child(self.field("picker-path")))
            .child(action(
                cx,
                "picker-go",
                secondary_button("Go"),
                |ui, window, cx| {
                    let value = ui.inputs["picker-path"].read(cx).text().to_owned();
                    ui.picker_browse(value, cx);
                    window.focus(&ui.focus);
                },
            ))
            .when(!narrow, |d| {
                d.child(
                    row()
                        .flex_none()
                        .h(px(38.))
                        .w(px(190.))
                        .gap(px(8.))
                        .px(px(10.))
                        .rounded(px(8.))
                        .bg(rgb(FIELD))
                        .border_1()
                        .border_color(rgb(0x2d3036))
                        .child(icon("search").size(px(14.)))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(self.inputs["picker-filter"].clone()),
                        ),
                )
            });

        let filter = picker.filter.trim().to_lowercase();
        let mut rows: Vec<AnyElement> = Vec::new();
        if let Some(listing) = &picker.listing
            && listing.error.is_none()
        {
            for (index, entry) in listing.entries.iter().enumerate() {
                if !filter.is_empty() && !entry.name.to_lowercase().contains(&filter) {
                    continue;
                }
                let selected = picker.selected_file.as_deref() == Some(entry.path.as_str());
                let is_dir = entry.is_dir;
                let path = entry.path.clone();
                let icon_name = if is_dir {
                    "folder"
                } else if selected {
                    "check"
                } else {
                    "file"
                };
                let title = row()
                    .flex_1()
                    .min_w_0()
                    .gap(px(9.))
                    .px(px(10.))
                    .h(px(36.))
                    .rounded(px(7.))
                    .when(selected, |d| d.bg(rgb(HOVER)))
                    .hover(|d| d.bg(rgb(0x202226)))
                    .child(icon(icon_name).size(px(16.)).text_color(rgb(if selected {
                        ACCENT
                    } else {
                        0x676a71
                    })))
                    .child(
                        label(entry.name.clone(), 14., FG)
                            .min_w_0()
                            .flex_1()
                            .truncate(),
                    )
                    .when(!is_dir && entry.size > 0, |d| {
                        d.child(label(format_size(entry.size), 12., MUTED))
                    });
                rows.push(
                    action(
                        cx,
                        ("picker-entry", index),
                        title,
                        move |ui, _window, cx| {
                            let path = path.clone();
                            let buf = std::path::PathBuf::from(&path);
                            if buf.is_dir() {
                                ui.picker_open_dir(path, cx);
                            } else {
                                ui.picker_select_file(&path, cx);
                            }
                        },
                    )
                    .into_any_element(),
                );
            }
        }
        let body = if picker.loading {
            col()
                .flex_1()
                .items_center()
                .justify_center()
                .child(icon("clock").size(px(22.)))
                .child(label("Opening folder…", 14., MUTED).mt(px(10.)))
                .into_any_element()
        } else if let Some(err) = picker.error.clone().or_else(|| {
            picker
                .listing
                .as_ref()
                .and_then(|listing| listing.error.clone())
        }) {
            col()
                .flex_1()
                .items_center()
                .justify_center()
                .px(px(30.))
                .child(label(err, 14., RED).text_center())
                .into_any_element()
        } else if rows.is_empty() {
            col()
                .flex_1()
                .items_center()
                .justify_center()
                .child(label("No matching folders or files", 14., MUTED))
                .into_any_element()
        } else {
            col()
                .id("picker-list")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .px(px(14.))
                .gap(px(2.))
                .children(rows)
                .into_any_element()
        };

        let current = picker
            .listing
            .as_ref()
            .map(|listing| listing.path.clone())
            .unwrap_or_else(|| picker.path_text.clone());
        let hint = picker
            .selected_file
            .clone()
            .unwrap_or_else(|| current.clone());
        let can = self.picker_can_confirm();
        let label_text = self.picker_confirm_label();
        let footer = row()
            .flex_none()
            .h(px(66.))
            .px(px(20.))
            .gap(px(10.))
            .border_t_1()
            .border_color(rgb(0x26282d))
            .child(
                label(hint, 12.5, SOFT)
                    .font_family("Geist Mono")
                    .min_w_0()
                    .flex_1()
                    .truncate(),
            )
            .child(action(
                cx,
                "picker-cancel",
                secondary_button("Cancel"),
                |ui, window, cx| ui.close_modal(window, cx),
            ))
            .when(can, |d| {
                d.child(action(
                    cx,
                    "picker-confirm",
                    primary_button(label_text),
                    |ui, window, cx| ui.confirm_picker(window, cx),
                ))
            })
            .when(!can, |d| d.child(disabled_button(label_text)));

        modal_layer(
            col()
                .w(px(780.))
                .max_w(relative(0.94))
                .h(px(560.))
                .max_h(relative(0.88))
                .rounded(px(12.))
                .bg(rgb(CARD))
                .border_1()
                .border_color(rgb(0x34373d))
                .overflow_hidden()
                .occlude()
                .child(header)
                .child(bar)
                .child(body)
                .child(footer),
        )
    }
}
