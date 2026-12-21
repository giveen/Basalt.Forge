use crate::app::{Forge, content_padding, window_is_narrow};
use crate::optimizer::{Ceiling, Goal, KvFloor, Mode, Vision};
use crate::settings::format_size;
use crate::state::Page;
use crate::theme::*;
use gpui::prelude::*;
use gpui::*;

const MODEL_ROW_H: f32 = 44.0;
const MODEL_ROW_GAP: f32 = 2.0;
const MODEL_LIST_PAD: f32 = 8.0;
const MODEL_LIST_H: f32 = 236.0;

fn download_command(root: &str, models_dir: &str) -> String {
    let folder = if models_dir.trim().is_empty() {
        std::path::Path::new(root).join("models")
    } else {
        std::path::PathBuf::from(models_dir)
    };
    let path = folder.to_string_lossy();
    let quoted = if cfg!(windows) {
        super::powershell_literal(&path)
    } else {
        format!("'{}'", path.replace('\'', "'\\''"))
    };
    format!(
        "uv tool run --from huggingface-hub hf download jesdga/Gemma-4-Basalt Gemma-4-12B-it-F8.basalt --local-dir {quoted}"
    )
}

fn model_content_height(count: usize) -> f32 {
    if count == 0 {
        0.0
    } else {
        count as f32 * MODEL_ROW_H + (count - 1) as f32 * MODEL_ROW_GAP + MODEL_LIST_PAD
    }
}

// Reserve space for offscreen rows so scrolling only builds a viewport of GPUI elements.
fn model_window(count: usize, offset: f32) -> std::ops::Range<usize> {
    let stride = MODEL_ROW_H + MODEL_ROW_GAP;
    let first = (offset / stride) as usize;
    let visible = (MODEL_LIST_H / stride).ceil() as usize;
    first.saturating_sub(2).min(count)..(first + visible + 2).min(count)
}

fn model_spacer(rows: usize) -> Div {
    div()
        .flex_none()
        .h(px(model_content_height(rows) - MODEL_LIST_PAD))
}

fn goal_icon(goal: Goal) -> &'static str {
    match goal {
        Goal::Auto => "sparkle",
        Goal::Single => "stream",
        Goal::MaxContext => "corners",
        Goal::Agents => "layers",
        Goal::MultiUser => "users",
        Goal::All => "grid",
    }
}

fn hardware_badges(summary: &str) -> Vec<String> {
    summary
        .split('·')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .map(|part| {
            let mut text = part
                .rfind(" (")
                .and_then(|open| {
                    part[open + 2..]
                        .strip_suffix(')')
                        .map(|size| format!("{} · {}", part[..open].trim(), size.trim()))
                })
                .unwrap_or_else(|| part.to_string());
            if let Some(rest) = text.strip_prefix("driver ") {
                text = format!("Driver {rest}");
            }
            text
        })
        .collect()
}

fn tiny_icon_button(name: &'static str) -> Div {
    row()
        .size(px(22.))
        .justify_center()
        .rounded(px(5.))
        .bg(rgb(WELL))
        .border_1()
        .border_color(rgba(BORDER_SUBTLE))
        .hover(|d| d.bg(rgb(HOVER)))
        .child(icon(name).size(px(12.)))
}

fn goal_chip(cx: &Context<Forge>, index: usize, goal: Goal, selected: bool) -> Stateful<Div> {
    let chip = col()
        .flex_1()
        .min_w_0()
        .min_h(px(72.))
        .gap(px(6.))
        .p(px(10.))
        .rounded(px(8.))
        .bg(if selected {
            rgba(0xff7a3d10)
        } else {
            rgb(WELL)
        })
        .border_1()
        .border_color(if selected {
            rgba(0xff7a3d99)
        } else {
            rgba(BORDER)
        })
        .hover(|d| {
            d.border_color(if selected {
                rgb(ACCENT)
            } else {
                rgba(BORDER_STRONG)
            })
        })
        .child(
            row()
                .w_full()
                .min_w_0()
                .gap(px(8.))
                .child(
                    icon(goal_icon(goal))
                        .size(px(15.))
                        .text_color(rgb(if selected { ACCENT } else { MUTED })),
                )
                .child(
                    label(goal.label(), 13., if selected { FG } else { SOFT })
                        .font_family("BasaltMedium")
                        .flex_1()
                        .min_w_0()
                        .truncate(),
                ),
        )
        .child(
            label(goal.hint(), 12., SOFT)
                .line_height(px(15.))
                .w_full()
                .min_w_0(),
        );
    action(cx, ("goal", index), chip, move |ui, _, cx| {
        ui.set_form_goal(goal, cx);
    })
}

fn mode_chip(cx: &Context<Forge>, index: usize, mode: Mode, selected: bool) -> Stateful<Div> {
    let hint = match mode {
        Mode::Instant => "Save a profile based on your hardware. No benchmarks.",
        Mode::Plan => "Review the settings Forge will test. No benchmarks.",
        Mode::Run => "Test settings and save the best profile for your goal.",
    };
    let chip = col()
        .min_w(px(155.))
        .flex_1()
        .gap(px(3.))
        .p(px(10.))
        .rounded(px(7.))
        .bg(if selected {
            rgba(0xff7a3d1a)
        } else {
            rgb(WELL)
        })
        .border_1()
        .border_color(if selected { rgb(ACCENT) } else { rgba(BORDER) })
        .hover(|d| {
            d.border_color(if selected {
                rgb(ACCENT)
            } else {
                rgba(BORDER_STRONG)
            })
        })
        .child(
            label(mode.label(), 13., if selected { FG } else { SOFT }).font_family("BasaltMedium"),
        )
        .child(label(hint, 12., SOFT).line_height(px(16.)));
    action(cx, ("mode", index), chip, move |ui, _, cx| {
        ui.set_form_mode(mode, cx);
    })
}

fn choice_chip(
    cx: &Context<Forge>,
    id: impl Into<ElementId>,
    title: String,
    selected: bool,
    handler: impl Fn(&mut Forge, &mut Context<Forge>) + 'static,
) -> Stateful<Div> {
    let chip = row()
        .h(px(28.))
        .px(px(9.))
        .rounded(px(6.))
        .bg(if selected {
            rgba(0xff7a3d1a)
        } else {
            rgb(WELL)
        })
        .border_1()
        .border_color(if selected { rgb(ACCENT) } else { rgba(BORDER) })
        .text_color(rgb(if selected { FG } else { SOFT }))
        .text_size(px(12.))
        .child(title);
    action(cx, id, chip, move |ui, _, cx| handler(ui, cx))
}

fn checkbox_row(
    cx: &Context<Forge>,
    index: usize,
    title: &'static str,
    checked: bool,
    handler: impl Fn(&mut Forge, &mut Context<Forge>) + 'static,
) -> Stateful<Div> {
    let face = row()
        .gap(px(9.))
        .h(px(32.))
        .px(px(4.))
        .child(
            row()
                .size(px(17.))
                .justify_center()
                .rounded(px(4.))
                .bg(rgb(if checked { ACCENT } else { WELL }))
                .border_1()
                .border_color(if checked {
                    rgb(ACCENT)
                } else {
                    rgba(BORDER_STRONG)
                })
                .when(checked, |d| {
                    d.child(icon("check").size(px(12.)).text_color(rgb(0x111111)))
                }),
        )
        .child(label(title, 13.5, if checked { FG } else { SOFT }));
    action(cx, ("check", index), face, move |ui, _, cx| handler(ui, cx))
}

fn field_pair(
    label1: &'static str,
    key1: &'static str,
    label2: &'static str,
    key2: &'static str,
    forge: &Forge,
) -> Div {
    row()
        .items_start()
        .gap(px(12.))
        .w_full()
        .child(
            col()
                .flex_1()
                .min_w_0()
                .gap(px(4.))
                .child(label(label1, 12.5, SOFT))
                .child(forge.field(key1)),
        )
        .child(
            col()
                .flex_1()
                .min_w_0()
                .gap(px(4.))
                .child(label(label2, 12.5, SOFT))
                .child(forge.field(key2)),
        )
}

fn summary_row(
    name: &'static str,
    value: impl Into<SharedString>,
    color: u32,
    monospace: bool,
) -> Div {
    let value = if monospace {
        mono(value, 12., color)
    } else {
        label(value, 12.5, color)
    };
    col()
        .w_full()
        .min_w_0()
        .gap(px(1.))
        .py(px(6.))
        .border_b_1()
        .border_color(rgba(DIVIDER))
        .child(label(name, 12., MUTED))
        .child(value.w_full().min_w_0())
}

impl Forge {
    fn measurement_options(&self, cx: &Context<Self>) -> Div {
        let form = &self.s.form;
        let mut options = col().gap(px(6.));
        if form.mode == Mode::Instant {
            return options;
        }
        let server = matches!(form.goal, Goal::Agents | Goal::MultiUser);
        let workloads = [
            ("Default", ""),
            ("Conversation", "conv"),
            ("Prose", "prose"),
            ("Structured output", "struct"),
            ("Coding", "coding"),
            ("Interactive chat", "chat"),
            ("Agent follow-ups", "followup"),
            ("Service targets", "service"),
            ("Long prefill", "prefill"),
            ("Throughput", "throughput"),
            ("GPU headroom", "memory"),
            ("Quality first", "quality"),
        ];
        options = options
            .child(label("Benchmark workload", 12.5, SOFT))
            .child(
                row().flex_wrap().gap(px(6.)).children(
                    workloads
                        .into_iter()
                        .enumerate()
                        .filter(|(_, (_, key))| {
                            key.is_empty()
                                || form.workload == *key
                                || (form.goal != Goal::All
                                    && match *key {
                                        "coding" | "chat" | "followup" | "service" | "quality" => {
                                            form.goal != Goal::MaxContext
                                        }
                                        "memory" | "throughput" => true,
                                        _ => !server,
                                    })
                        })
                        .map(|(i, (name, key))| {
                            choice_chip(
                                cx,
                                ("workload", i),
                                name.into(),
                                form.workload == key,
                                move |ui, cx| {
                                    ui.s.form.workload = key.into();
                                    cx.notify();
                                },
                            )
                        }),
                ),
            );
        let hint = match form.workload.as_str() {
            "chat" => "Prefer a faster first token. Slowest stream speed breaks ties.",
            "followup" => {
                "Prefer lower follow-up latency in two-turn conversations. Cache reuse breaks ties."
            }
            "service" => {
                "Prefer more requests per second with first token within 2 s and completion within 10 s."
            }
            "prefill" => "Prefer faster prompt processing at the largest shared test depth.",
            "memory" => "Prefer more estimated free VRAM on the tightest card.",
            "quality" => {
                "Run answer checks on each candidate. Most correct answers wins, then speed."
            }
            "throughput" => "Prefer the highest measured throughput among eligible settings.",
            "coding" => "Measure Python generation speed. Forge never executes model output.",
            _ if server => {
                "Fresh prompts determine speed. The final replay measures cache reuse separately."
            }
            _ => "",
        };
        if !hint.is_empty() {
            options = options.child(label(hint, 12., MUTED).w_full());
        }
        if (!form.full && form.goal != Goal::All) || !form.isolate.is_empty() {
            options = options.child(label("Quick comparison", 12.5, SOFT)).child(
                row().flex_wrap().gap(px(6.)).children(
                    [
                        ("Default", ""),
                        ("One GPU vs peer", "gpu"),
                        ("Drafting on vs off", "spec"),
                    ]
                    .into_iter()
                    .enumerate()
                    .map(|(i, (name, key))| {
                        choice_chip(
                            cx,
                            ("isolate", i),
                            name.into(),
                            form.isolate == key,
                            move |ui, cx| {
                                ui.s.form.isolate = key.into();
                                cx.notify();
                            },
                        )
                    }),
                ),
            );
            if form.isolate == "gpu" {
                options = options.child(label("One GPU, peer, peer, one GPU. Each load uses the same settings and defaults to three passes. Peer must beat one GPU by more than 3% in both orders.", 12., MUTED).w_full());
            } else if !form.isolate.is_empty() {
                options = options.child(label("Both trials use the same context and workload. The default is three passes. Clear pins for the setting being compared.",12.,MUTED).w_full());
            }
        }
        options
    }

    fn gpu_modes(&self, cx: &Context<Self>) -> Div {
        let form = &self.s.form;
        let selected = form
            .pins
            .lines()
            .filter_map(|s| s.split_once('='))
            .filter(|(k, _)| k.trim() == "gpu_topology")
            .map(|(_, v)| v.trim())
            .next_back()
            .unwrap_or("");
        let choices = [
            ("Auto", ""),
            ("One card", "single"),
            ("Peer", "peer"),
            ("Split", "split"),
            ("Pool", "pool"),
        ];
        row().flex_wrap().gap(px(6.)).children(
            choices
                .into_iter()
                .enumerate()
                .filter(|(_, (_, mode))| {
                    *mode != "pool"
                        || selected == "pool"
                        || matches!(form.goal, Goal::Agents | Goal::MultiUser)
                })
                .map(|(i, (name, mode))| {
                    choice_chip(
                        cx,
                        ("gpu-mode", i),
                        name.into(),
                        selected == mode,
                        move |ui, cx| {
                            let pins = with_gpu_mode(&ui.s.form.pins, mode);
                            ui.s.form.pins = pins.clone();
                            ui.set_input("pins", &pins, cx);
                            cx.notify();
                        },
                    )
                }),
        )
    }

    fn scroll_models(&mut self, delta: f32, cx: &mut Context<Self>) {
        let content = model_content_height(self.s.models.len());
        let max = (content - MODEL_LIST_H).max(0.0);
        let current = -f32::from(self.s.models_scroll.offset().y);
        let next = (current + delta).clamp(0.0, max);
        self.s.models_scroll.set_offset(point(px(0.), px(-next)));
        cx.notify();
    }

    pub fn optimize_page(&self, width: Pixels, cx: &Context<Self>) -> Div {
        let s = &self.s;
        let form = &s.form;
        // Render the last scan. request_run and start_run check the actual files.
        let selected = s.models.iter().find(|m| {
            crate::paths::same_path(
                std::path::Path::new(&m.path),
                std::path::Path::new(&s.settings.model_path),
            )
        });
        let narrow = window_is_narrow(width);
        let text_only = selected.is_some_and(|m| m.has_vision == Some(false));
        let install_ready = s.report.as_ref().is_some_and(|r| r.valid);
        let blocker = if !install_ready {
            Some("Check the Basalt install in Settings.".to_string())
        } else if selected.is_none() {
            Some("Select a model to continue.".to_string())
        } else if let Err(err) = crate::optimizer::validate_options(form) {
            Some(err)
        } else if form.mode == Mode::Run && !s.report.as_ref().is_some_and(|r| r.live_ready) {
            Some(
                "Live runs need bin/basalt-bench. Use Instant profile or Preview plan.".to_string(),
            )
        } else {
            None
        };
        let primary_label = match form.mode {
            Mode::Instant => "Generate instant profile",
            Mode::Plan => "Preview plan",
            Mode::Run => "Run optimizer",
        };
        let start_icon = icon(match form.mode {
            Mode::Run => "play",
            Mode::Plan => "sliders",
            Mode::Instant => "bolt",
        })
        .size(px(14.));
        let start_control: AnyElement = if s.active_run.is_some() {
            action(
                cx,
                "optimize-view",
                primary_button("View active run"),
                |ui, window, cx| ui.navigate(Page::Run, window, cx),
            )
            .into_any_element()
        } else if blocker.is_some() {
            disabled_button(primary_label)
                .child(start_icon.text_color(rgb(DIM)))
                .into_any_element()
        } else {
            action(
                cx,
                "optimize-start",
                primary_button(primary_label).child(start_icon.text_color(rgb(0x111111))),
                |ui, window, cx| ui.request_run(window, cx),
            )
            .into_any_element()
        };

        let header = self.page_header(
            "Optimize a profile",
            selected
                .map(|m| crate::models::display_name(&m.name).to_owned())
                .unwrap_or_else(|| "Select a pack below to enable the profile actions.".into()),
            Some(start_control),
        );
        let mut model_panel = panel().child(
            row()
                .w_full()
                .flex_wrap()
                .gap(px(8.))
                .child(section_title("1   Model pack", "").flex_1())
                .when(!s.models.is_empty(), |d| {
                    d.child(action(
                        cx,
                        "pack-help",
                        secondary_button(if s.show_pack_help {
                            "Hide help"
                        } else {
                            "Get packs"
                        }),
                        |ui, _, cx| {
                            ui.s.show_pack_help = !ui.s.show_pack_help;
                            cx.notify();
                        },
                    ))
                })
                .child(action(
                    cx,
                    "model-folder",
                    secondary_button("Choose folder"),
                    |ui, window, cx| {
                        ui.open_picker(crate::picker::PickerMode::ModelsFolder, window, cx)
                    },
                ))
                .when(!s.scanning, |d| {
                    d.child(action(
                        cx,
                        "model-rescan",
                        secondary_button("Rescan"),
                        |ui, _, cx| ui.rescan_models(cx),
                    ))
                })
                .when(s.scanning, |d| d.child(disabled_button("Scanning…"))),
        );
        if !s.settings.models_dir.is_empty() {
            model_panel = model_panel.child(
                mono(
                    format!("Extra models folder: {}", s.settings.models_dir),
                    11.,
                    MUTED,
                )
                .truncate(),
            );
        }
        if !s.models.is_empty() {
            let count = s.models.len();
            let content_h = model_content_height(count);
            let scroll_max = (content_h - MODEL_LIST_H).max(0.0);
            let scroll_off = (-f32::from(s.models_scroll.offset().y)).clamp(0.0, scroll_max);
            let thumb_h = if scroll_max > 0.0 {
                (MODEL_LIST_H * MODEL_LIST_H / content_h).max(28.0)
            } else {
                MODEL_LIST_H
            };
            let thumb_top = if scroll_max > 0.0 {
                scroll_off / scroll_max * (MODEL_LIST_H - thumb_h)
            } else {
                0.0
            };
            let header = row()
                .w_full()
                .min_w_0()
                .justify_between()
                .gap(px(8.))
                .child(label(format!("{count} available"), 12., MUTED))
                .when(scroll_max > 0.0, |d| {
                    d.child(
                        row()
                            .flex_none()
                            .gap(px(4.))
                            .child(action(
                                cx,
                                "models-scroll-up",
                                tiny_icon_button("up"),
                                |ui, _, cx| {
                                    ui.scroll_models(-4.0 * (MODEL_ROW_H + MODEL_ROW_GAP), cx)
                                },
                            ))
                            .child(action(
                                cx,
                                "models-scroll-down",
                                tiny_icon_button("down"),
                                |ui, _, cx| {
                                    ui.scroll_models(4.0 * (MODEL_ROW_H + MODEL_ROW_GAP), cx)
                                },
                            )),
                    )
                });
            let visible = model_window(count, scroll_off);
            let remaining = count - visible.end;
            let list = col()
                .id("models-list")
                .flex_1()
                .min_w_0()
                .max_h(px(MODEL_LIST_H))
                .overflow_y_scroll()
                .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
                .track_scroll(&s.models_scroll)
                .gap(px(MODEL_ROW_GAP))
                .p(px(4.))
                .rounded(px(8.))
                .bg(rgb(WELL))
                .border_1()
                .border_color(rgba(BORDER_SUBTLE))
                .when(visible.start > 0, |d| d.child(model_spacer(visible.start)))
                .children(visible.map(|i| {
                    let model = &s.models[i];
                    let is_selected = crate::paths::same_path(
                        std::path::Path::new(&s.settings.model_path),
                        std::path::Path::new(&model.path),
                    );
                    let path = model.path.clone();
                    let tooltip_path = if model.description.is_empty() {
                        path.clone()
                    } else {
                        format!("{}\n{path}", model.description)
                    };
                    let face = row()
                        .flex_none()
                        .w_full()
                        .gap(px(10.))
                        .px(px(10.))
                        .h(px(MODEL_ROW_H))
                        .rounded(px(7.))
                        .when(is_selected, |d| {
                            d.bg(rgba(0xff7a3d12))
                                .border_1()
                                .border_color(rgba(0xff7a3d59))
                        })
                        .hover(|d| d.bg(rgb(HOVER)))
                        .child(
                            icon(if is_selected { "check" } else { "file" })
                                .size(px(14.))
                                .text_color(rgb(if is_selected { ACCENT } else { MUTED })),
                        )
                        .child(
                            col()
                                .flex_1()
                                .min_w_0()
                                .gap(px(2.))
                                .child(
                                    label(
                                        crate::models::display_name(&model.name).to_owned(),
                                        13.5,
                                        if is_selected { ACCENT } else { FG },
                                    )
                                    .font_family("BasaltMedium")
                                    .truncate(),
                                )
                                .child(
                                    label(
                                        if model.description.is_empty() {
                                            std::path::Path::new(&model.dir)
                                                .file_name()
                                                .map(|v| v.to_string_lossy().into_owned())
                                                .unwrap_or_else(|| model.dir.clone())
                                        } else {
                                            model.description.clone()
                                        },
                                        11.5,
                                        SOFT,
                                    )
                                    .truncate(),
                                ),
                        )
                        .child(
                            mono(
                                format_size(model.size),
                                11.,
                                if is_selected { FG } else { SECOND },
                            )
                            .flex_none(),
                        );
                    action(cx, ("model-pick", i), face, move |ui, window, cx| {
                        ui.select_model(&path, window, cx);
                    })
                    .tooltip(move |_, cx| {
                        cx.new(|_| super::runs::PathTooltip {
                            text: tooltip_path.clone().into(),
                        })
                        .into()
                    })
                }))
                .when(remaining > 0, |d| d.child(model_spacer(remaining)));
            let scrollbar = div()
                .w(px(6.))
                .h(px(MODEL_LIST_H))
                .flex_none()
                .relative()
                .rounded(px(3.))
                .bg(rgb(0x111418))
                .child(
                    div()
                        .absolute()
                        .left(px(0.))
                        .top(px(thumb_top))
                        .w_full()
                        .h(px(thumb_h))
                        .rounded(px(3.))
                        .bg(rgb(0x3a4149)),
                );
            model_panel = model_panel.child(
                col().w_full().gap(px(6.)).child(header).child(
                    row()
                        .w_full()
                        .items_start()
                        .gap(px(6.))
                        .child(list)
                        .when(scroll_max > 0.0, |d| d.child(scrollbar)),
                ),
            );
        } else if s.scanning {
            model_panel = model_panel.child(label("Looking for .basalt files…", 12.5, MUTED));
        } else {
            model_panel = model_panel.child(label(
                "No models found. Choose the folder that contains your .basalt files.",
                12.5,
                MUTED,
            ));
        }
        if !s.scanning && (s.models.is_empty() || s.show_pack_help) {
            let command = download_command(&s.settings.root, &s.settings.models_dir);
            model_panel = model_panel
                .child(label("Forge also searches the models folders inside and beside Basalt. Hover over a pack to see its path.", 12., MUTED).w_full())
                .child(label("To download Gemma 4 12B from Hugging Face (14.4 GB), run this example with uv installed, then select Rescan.", 12., SOFT).w_full())
                .child(mono(command.clone(), 11., SOFT).w_full().min_w_0())
                .child(action(cx, "copy-download", secondary_button(if cfg!(windows) {
                    "Copy PowerShell command"
                } else { "Copy command" }), move |ui, _, cx| ui.copy_text(command.clone(), "Command copied.", cx)));
        }

        // Goal card
        let goal_grid = col()
            .w_full()
            .gap(px(8.))
            .children(Goal::ALL.chunks(3).enumerate().map(|(row_index, chunk)| {
                row()
                    .w_full()
                    .items_start()
                    .gap(px(8.))
                    .children(chunk.iter().enumerate().map(|(col_index, goal)| {
                        goal_chip(cx, row_index * 3 + col_index, *goal, form.goal == *goal)
                    }))
            }));
        if let (Some(model), Some(report)) = (selected, s.report.as_ref()) {
            let limit_mib = report.ram_available_mib;
            let total_mib = report.ram_total_mib;
            if total_mib > 0 && model.size > total_mib.saturating_mul(1024 * 1024) {
                model_panel = model_panel.child(label(
                    "This pack exceeds system RAM. Experts may stream from disk, so loading and trials can take longer. Default Quick limits retries and stops after a host RAM failure.",
                    12., AMBER,
                ).w_full());
            } else if limit_mib > 0 && model.size > limit_mib.saturating_mul(1024 * 1024) {
                model_panel = model_panel.child(label(
                    "This pack exceeds currently available RAM. Other processes or memory limits may force disk streaming and longer trials.",
                    12., AMBER,
                ).w_full());
            }
        }
        let goal_panel = panel()
            .child(section_title(
                "2   Goal",
                "Choose what to optimize. Longer context and more simultaneous requests both use extra memory.",
            ))
            .child(goal_grid)
            .when(form.goal == Goal::MultiUser, |d| d.child(label(
                "Forge estimates context per conversation from GPU memory and concurrent streams (8 by default). Lower Parallel streams for longer chats or pin max_context in Advanced.",
                12., SOFT,
            ).w_full()));

        // Mode and depth
        let mode_panel = panel()
            .child(section_title(
                "3   Mode",
                "Choose how to build your profile.",
            ))
            .child(
                row().w_full().flex_wrap().gap(px(8.)).children(
                    [Mode::Run, Mode::Instant, Mode::Plan]
                        .iter()
                        .enumerate()
                        .map(|(i, mode)| mode_chip(cx, i, *mode, form.mode == *mode)),
                ),
            )
            .when(form.mode == Mode::Instant, |d| d.child(label("Instant skips benchmarks. Select Run optimizer or Preview plan to choose Quick or Full.",12.5,SOFT).w_full()))
            .when(form.mode != Mode::Instant, |d| {
                d.child(
                    col()
                        .gap(px(6.))
                        .child(label("Benchmark depth", 12.5, SOFT))
                        .child(
                            row()
                                .gap(px(8.))
                                .child(choice_chip(
                                    cx,
                                    "depth-quick",
                                    "Quick".into(),
                                    !form.full,
                                    |ui, cx| {
                                        ui.s.form.full = false;
                                        cx.notify();
                                    },
                                ))
                                .child(choice_chip(
                                    cx,
                                    "depth-full",
                                    "Full".into(),
                                    form.full,
                                    |ui, cx| {
                                        ui.s.form.full = true;
                                        cx.notify();
                                    },
                                ))
                                .child(label(
                                    if form.full {
                        "Broader search with three passes and up to two final checks that change one setting at a time."
                                    } else {
                                        "Usually compares two profiles. Advanced search options can expand the run."
                                    },
                                    12.5,
                                    MUTED,
                                )),
                        ),
                )
            });

        // Advanced card
        let mut advanced = panel().child(action(
            cx,
            "advanced-toggle",
            row()
                .w_full()
                .gap(px(8.))
                .child(icon("sliders").size(px(16.)))
                .child(
                    label("Advanced options", 15.5, FG)
                        .font_family("BasaltSemibold")
                        .flex_1(),
                )
                .child(label(
                    if s.advanced_open { "Hide" } else { "Show" },
                    12.,
                    SECOND,
                )),
            |ui, _, cx| ui.toggle_bool("advanced", cx),
        ));
        if s.advanced_open {
            let inner = col()
                .w_full()
                .gap(px(12.))
                .pt(px(4.))
                .child(self.measurement_options(cx))
                .child(label(
                    "Saved profile port · leave blank to choose an available port",
                    12.,
                    SOFT,
                ))
                .child(self.field("serve-port"))
                .child(label("Compare with a saved profile", 12.5, SOFT))
                .child(row().w_full().gap(px(8.)).child(div().flex_1().min_w_0().child(self.field("compare-config")))
                    .child(action(cx, "browse-profile", secondary_button("Browse"), |ui, window, cx| {
                        ui.open_picker(crate::picker::PickerMode::Profile, window, cx)
                    })))
                .child(label("Use Quick with Auto or Single stream. Both profiles use the same context and RAM reserve. The saved profile keeps its vision settings. Forge saves the winner separately.", 12., MUTED).w_full())
                .child(field_pair(
                    "Max context cap",
                    "max-ctx",
                    "Parallel streams",
                    "parallel",
                    self,
                ))
                .child(field_pair(
                    "Target decode rate",
                    "target-tps",
                    "Target prefill rate",
                    "target-pp-tps",
                    self,
                ))
                .child(field_pair(
                    "Target context",
                    "target-ctx",
                    "Minimum stream rate",
                    "min-stream-tps",
                    self,
                ))
                .child(field_pair(
                    "Minimum decode rate",
                    "min-tgs",
                    "Iterate passes",
                    "iterate",
                    self,
                ))
                .child(field_pair("Repetitions", "reps", "Levels", "levels", self))
                .child(field_pair(
                    "Maximum runs",
                    "max-runs",
                    "Timeout (seconds)",
                    "timeout",
                    self,
                ))
                .child(
                    col()
                        .gap(px(6.))
                        .child(label("KV format", 12.5, SOFT))
                        .child(label(
                            "Specific formats are fixed; Auto, Near lossless, and Any let Forge choose.",
                            11.5,
                            MUTED,
                        ))
                        .child(row().flex_wrap().gap(px(6.)).children(
                            KvFloor::ALL.iter().enumerate().map(|(i, kv)| {
                                choice_chip(
                                    cx,
                                    ("kv", i),
                                    kv.label().into(),
                                    form.min_kv == *kv,
                                    move |ui, cx| ui.set_min_kv(*kv, cx),
                                )
                            }),
                        )),
                )
                .child(
                    col()
                        .gap(px(6.))
                        .child(label("Vision", 12.5, SOFT))
                        .child(label(
                            if text_only { "This pack accepts text only. Your vision preference is saved for other packs." }
                            else { "Dynamic lets a supported profile read images on demand. Off saves a text-only profile. Single-stream trials measure text only." },
                            11.5,
                            MUTED,
                        ))
                        .when(!text_only, |d| d.child(row().flex_wrap().gap(px(6.)).children(
                            Vision::ALL.iter().enumerate().map(|(i, vision)| {
                                choice_chip(
                                    cx,
                                    ("vision", i),
                                    vision.label().into(),
                                    form.vision == *vision,
                                    move |ui, cx| ui.set_vision(*vision, cx),
                                )
                            }),
                        ))),
                )
                .child(
                    col()
                        .gap(px(6.))
                        .child(label("GPU mode", 12.5, SOFT))
                        .child(label("Pool requires Multiple agents or Multi-user. Choose Auto to clear a GPU pin.", 11.5, MUTED))
                        .child(self.gpu_modes(cx))
                        .child(label("Context ceiling probe", 12.5, SOFT))
                        .child(
                            row()
                                .gap(px(6.))
                                .child(choice_chip(
                                    cx,
                                    "ceil-default",
                                    "Default".into(),
                                    form.ceiling == Ceiling::Default,
                                    |ui, cx| ui.set_ceiling(Ceiling::Default, cx),
                                ))
                                .child(choice_chip(
                                    cx,
                                    "ceil-on",
                                    "On".into(),
                                    form.ceiling == Ceiling::On,
                                    |ui, cx| ui.set_ceiling(Ceiling::On, cx),
                                ))
                                .child(choice_chip(
                                    cx,
                                    "ceil-off",
                                    "Off".into(),
                                    form.ceiling == Ceiling::Off,
                                    |ui, cx| ui.set_ceiling(Ceiling::Off, cx),
                                )),
                        ),
                )
                .child(
                    row()
                        .flex_wrap()
                        .gap_x(px(18.))
                        .gap_y(px(4.))
                        .w_full()
                        .child(checkbox_row(
                            cx,
                            0,
                            "Morris screening",
                            form.screen,
                            |ui, cx| ui.toggle_bool("screen", cx),
                        ))
                        .child(checkbox_row(
                            cx,
                            1,
                            "Confirm optimum",
                            form.confirm,
                            |ui, cx| ui.toggle_bool("confirm", cx),
                        ))
                        .child(checkbox_row(
                            cx,
                            2,
                            "Exhaustive sweep",
                            form.exhaustive,
                            |ui, cx| ui.toggle_bool("exhaustive", cx),
                        ))
                        .child(checkbox_row(
                            cx,
                            3,
                            "Include experimental",
                            form.include_experimental,
                            |ui, cx| ui.toggle_bool("experimental", cx),
                        ))
                        .child(checkbox_row(
                            cx,
                            4,
                            "Allow lossy settings",
                            form.allow_lossy,
                            |ui, cx| ui.toggle_bool("lossy", cx),
                        ))
                        .child(checkbox_row(
                            cx,
                            5,
                            "Skip fit pruning",
                            form.no_fit_prune,
                            |ui, cx| ui.toggle_bool("noprune", cx),
                        ))
                        .when(form.mode == Mode::Run, |d| {
                            d.child(checkbox_row(
                                cx,
                                6,
                                "Reuse matching measurements from earlier runs",
                                form.reuse_measurements,
                                |ui, cx| ui.toggle_bool("reuse-measurements", cx),
                            ))
                        }),
                )
                .child(col().gap(px(4.)).child(checkbox_row(
                    cx, 7, "Advanced logging", form.advanced_logging,
                    |ui, cx| ui.toggle_bool("advanced-logging", cx),
                )).child(label("Save hardware, model settings and timing details to forge.log in the run folder. Review it before sharing with a bug report.", 11.5, MUTED).w_full()))
                .child(
                    col()
                        .gap(px(5.))
                        .child(label("Pins (one NAME=VALUE per line)", 12.5, SOFT))
                        .child(self.field("pins"))
                        .child(label(
                                "Pin a setting, for example kv=int8 or ram_reserve_mib=12288 to reserve 12 GiB of RAM.",
                            12.,
                            MUTED,
                        )),
                )
                .child(
                    col()
                        .gap(px(5.))
                        .child(label(
                            "Factor overrides (one NAME=v1,v2 per line)",
                            12.5,
                            SOFT,
                        ))
                        .child(self.field("factors"))
                        .child(label(
                            "Override a factor grid, for example kv=fp16,int8.",
                            12.,
                            MUTED,
                        )),
                );
            advanced = advanced.child(inner);
        }

        // Summary card with validation
        let install_line = s
            .report
            .as_ref()
            .filter(|r| r.valid)
            .map(|r| {
                if r.engine_version.is_empty() {
                    "Basalt (version not reported)".into()
                } else {
                    r.engine_version.clone()
                }
            })
            .unwrap_or_else(|| "Not checked".into());
        let model_line = selected
            .as_ref()
            .map(|m| crate::models::display_name(&m.name).to_owned())
            .unwrap_or_else(|| "Not chosen".into());
        let hardware_line = s
            .report
            .as_ref()
            .map(|r| r.doctor_summary.clone())
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| "Not checked".into());
        let install_row = col()
            .w_full()
            .min_w_0()
            .gap(px(3.))
            .py(px(6.))
            .border_b_1()
            .border_color(rgba(DIVIDER))
            .child(
                row()
                    .w_full()
                    .min_w_0()
                    .justify_between()
                    .gap(px(8.))
                    .child(label("Install", 12., MUTED))
                    .child(status_badge(
                        if install_ready {
                            "READY"
                        } else {
                            "NOT CHECKED"
                        },
                        if install_ready { GREEN } else { AMBER },
                    )),
            )
            .child(mono(install_line, 12., FG).w_full().min_w_0());
        let machine_badges = hardware_badges(&hardware_line);
        let machine_row = col()
            .w_full()
            .min_w_0()
            .gap(px(6.))
            .py(px(8.))
            .child(label("Machine", 12., MUTED))
            .child(
                row()
                    .w_full()
                    .min_w_0()
                    .flex_wrap()
                    .gap(px(6.))
                    .children(machine_badges.into_iter().map(spec_badge)),
            );
        let description = match form.mode {
            Mode::Instant => "Uses the hardware probe and fit check. No benchmarks run.",
            Mode::Plan => "Runs the system probe and builds the plan. No benchmarks run.",
            Mode::Run if form.full => "Full benchmarks a wider range of settings on your GPU.",
            Mode::Run if form.isolate == "gpu" => {
                "Compare one GPU with peer mode at the same context. Both configurations must fit to measure the gain."
            }
            Mode::Run if form.isolate == "spec" => {
                "Test the same profile with speculative decoding enabled and disabled."
            }
            Mode::Run
                if form.workload == "coding"
                    || matches!(form.goal, Goal::Agents | Goal::MultiUser) =>
            {
                "Fresh requests determine the score. A separate replay measures cache reuse. Variable speeds can add two passes."
            }
            Mode::Run => {
                "Quick tries up to four settings to find two that work. Auto can stop early when the first reaches the model’s full context and matches community speeds closely."
            }
        };
        let summary_note = col()
            .w_full()
            .min_w_0()
            .gap(px(6.))
            .child(label(description, 12.5, MUTED).w_full().min_w_0())
            .when_some(blocker, |d, blocker| {
                d.child(
                    label(
                        blocker,
                        12.5,
                        if selected.is_none() && install_ready {
                            SOFT
                        } else {
                            RED
                        },
                    )
                    .w_full()
                    .min_w_0(),
                )
            });
        let summary = panel()
            .gap(px(14.))
            .child(
                row()
                    .w_full()
                    .min_w_0()
                    .justify_between()
                    .gap(px(8.))
                    .child(label("Run summary", 14., FG).font_family("BasaltSemibold"))
                    .child(status_badge(
                        match form.mode {
                            Mode::Instant => "INSTANT",
                            Mode::Plan => "PREVIEW",
                            Mode::Run if form.full => "FULL",
                            Mode::Run => "QUICK",
                        },
                        ACCENT,
                    )),
            )
            .child(
                col()
                    .w_full()
                    .min_w_0()
                    .child(install_row)
                    .child(summary_row("Model", model_line, FG, true))
                    .child(summary_row("Goal", form.goal.label(), FG, false))
                    .child(summary_row(
                        "Vision",
                        if text_only {
                            "Unavailable · text only"
                        } else {
                            match form.vision {
                                Vision::Dynamic => "Dynamic if supported",
                                Vision::Off => "Off · text only",
                            }
                        },
                        FG,
                        false,
                    ))
                    .when(form.mode != Mode::Instant, |d| {
                        d.child(summary_row(
                            "Workload",
                            match form.workload.as_str() {
                                "conv" => "Conversation",
                                "struct" => "Structured output",
                                "prose" => "Prose",
                                "coding" => "Coding",
                                "chat" => "Interactive chat",
                                "followup" => "Agent follow-ups",
                                "service" => "Service targets",
                                "prefill" => "Long prefill",
                                "throughput" => "Throughput",
                                "memory" => "GPU headroom",
                                "quality" => "Quality first",
                                _ => "Goal default",
                            },
                            FG,
                            false,
                        ))
                    })
                    .child(machine_row),
            )
            .child(div().w_full().h(px(1.)).bg(rgba(DIVIDER)))
            .child(summary_note)
            .child(div().w_full().h(px(1.)).bg(rgba(DIVIDER)))
            .child(
                row()
                    .w_full()
                    .min_w_0()
                    .flex_wrap()
                    .justify_between()
                    .gap(px(8.))
                    .child(action(
                        cx,
                        "summary-settings",
                        label("Install settings", 12., SECOND)
                            .border_b_1()
                            .border_color(rgba(BORDER_STRONG)),
                        |ui, window, cx| ui.navigate(Page::Settings, window, cx),
                    )),
            );

        let main_col = col()
            .flex_1()
            .min_w_0()
            .gap(px(14.))
            .child(model_panel)
            .child(goal_panel)
            .child(mode_panel)
            .child(advanced);
        let side_width = if width < px(1320.) {
            px(270.)
        } else {
            px(300.)
        };
        let side_col = col().w(side_width).flex_none().gap(px(12.)).child(summary);
        let content = if narrow {
            col()
                .w_full()
                .gap(px(14.))
                .child(main_col)
                .child(side_col.w_full())
        } else {
            row()
                .items_start()
                .w_full()
                .gap(px(18.))
                .child(main_col)
                .child(side_col)
        };
        // Keep the selected pack and start action in view while editing options.
        col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .items_center()
            .child(
                div()
                    .w_full()
                    .flex_none()
                    .max_w(px(1440.))
                    .px(content_padding(width))
                    .pt(px(20.))
                    .child(
                        col().w_full().gap(px(8.)).mb(px(10.))
                            .child(header)
                        .child(label("Forge saves a separate profile and leaves your active settings unchanged. Large packs can take several minutes per trial.", 12.5, SOFT).w_full()),
                    ),
            )
            .child(self.page_scroll("optimize-scroll", width, content).w_full())
    }
}

fn with_gpu_mode(pins: &str, mode: &str) -> String {
    let mut lines = pins
        .lines()
        .filter(|line| {
            !line
                .split_once('=')
                .is_some_and(|(key, _)| key.trim() == "gpu_topology")
        })
        .map(str::to_owned)
        .collect::<Vec<_>>();
    if !mode.is_empty() {
        lines.push(format!("gpu_topology={mode}"));
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    #[test]
    fn download_targets_the_selected_folder_and_quotes_it() {
        assert_eq!(
            super::super::powershell_literal("A’s ‘folder’ $x"),
            "'A’’s ‘‘folder’’ $x'"
        );
        let command = super::download_command("/basalt", "/my pack's $dir");
        assert!(command.ends_with(if cfg!(windows) {
            "'/my pack''s $dir'"
        } else {
            "'/my pack'\\''s $dir'"
        }));
        let default = super::download_command("/basalt", "");
        assert!(
            default
                .replace('\\', "/")
                .ends_with("--local-dir '/basalt/models'")
        );
    }

    #[test]
    fn switching_modes_preserves_other_pins() {
        let pins = super::with_gpu_mode("gpu_topology = peer\nkv=int8\nspec=0", "split");
        assert_eq!(pins, "kv=int8\nspec=0\ngpu_topology=split");
        assert_eq!(super::with_gpu_mode(&pins, ""), "kv=int8\nspec=0");
    }
    use super::{MODEL_LIST_H, MODEL_ROW_GAP, MODEL_ROW_H, model_content_height, model_window};

    #[test]
    fn model_rows_cover_the_viewport_without_building_the_entire_list() {
        for count in [1, 5, 6, 20, 10_000] {
            let height = model_content_height(count);
            let max = (height - MODEL_LIST_H).max(0.);
            for offset in [0., max / 2., max] {
                let visible = model_window(count, offset);
                assert!(visible.len() <= 10);
                let stride = MODEL_ROW_H + MODEL_ROW_GAP;
                assert!(visible.start as f32 * stride <= offset);
                assert!(
                    visible.end == count || visible.end as f32 * stride >= offset + MODEL_LIST_H
                );
                if offset == max {
                    assert_eq!(visible.end, count);
                }
            }
        }
    }
}
