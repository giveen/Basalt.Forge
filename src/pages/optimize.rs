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

const WORKLOADS: [(&str, &str); 12] = [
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

pub(super) fn workload_name(key: &str) -> Option<&'static str> {
    WORKLOADS
        .into_iter()
        .find(|(_, k)| *k == key && !key.is_empty())
        .map(|(name, _)| name)
}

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

pub(super) fn choice_chip(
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

pub(super) fn checkbox_row(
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

pub(super) fn field_pair(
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

pub(super) fn summary_row(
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
    fn group(
        &self,
        cx: &Context<Self>,
        key: &'static str,
        title: &'static str,
        topic: &'static str,
        content: Div,
    ) -> Div {
        let open = self.s.sections.contains(key);
        let bar = row()
            .w_full()
            .gap(px(8.))
            .child(action(
                cx,
                key,
                row()
                    .flex_1()
                    .min_w_0()
                    .gap(px(8.))
                    .py(px(6.))
                    .child(
                        icon(if open { "up" } else { "chevron" })
                            .size(px(14.))
                            .text_color(rgb(SECOND)),
                    )
                    .child(label(title, 14., FG).font_family("BasaltMedium")),
                move |ui, _, cx| {
                    if !ui.s.sections.remove(key) {
                        ui.s.sections.insert(key);
                    }
                    cx.notify();
                },
            ))
            .child(self.guide_link(cx, key, topic));
        col()
            .w_full()
            .gap(px(6.))
            .child(bar)
            .when(open, |d| d.child(content.pb(px(8.))))
    }
    fn measurement_options(&self, form: &crate::optimizer::FormOptions, cx: &Context<Self>) -> Div {
        let mut options = col().gap(px(6.));
        if form.mode == Mode::Instant {
            return options;
        }
        let server = matches!(form.goal, Goal::Agents | Goal::MultiUser);
        options = options
            .child(label("Benchmark workload", 12.5, SOFT))
            .child(
                row().flex_wrap().gap(px(6.)).children(
                    WORKLOADS
                        .into_iter()
                        .enumerate()
                        .filter(|(_, (_, key))| form.workload_allowed(key))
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
        options
    }
    fn comparison_options(&self, form: &crate::optimizer::FormOptions, cx: &Context<Self>) -> Div {
        let mut options = col().gap(px(6.));
        options = options.child(label("Quick comparison", 12.5, SOFT)).child(
            row().flex_wrap().gap(px(6.)).children(
                [
                    ("No comparison", ""),
                    ("One GPU vs peer", "gpu"),
                    ("Drafting on vs off", "spec"),
                ]
                .into_iter()
                .enumerate()
                .filter(|(_, (_, key))| match *key {
                    "gpu" => {
                        self.has_multiple_gpus() && self.placement_supported("peer") != Some(false)
                    }
                    "spec" => !self.placement_info().is_some_and(|p| {
                        p["capabilities"]["unavailable"]
                            .as_array()
                            .is_some_and(|items| items.iter().any(|v| v == "spec"))
                    }),
                    _ => true,
                })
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
        if form.isolate == "gpu" && self.placement_supported("peer") == Some(false) {
            options = options.child(
                label(
                    "Peer mode is unavailable for this pack. Select No comparison to continue.",
                    12.,
                    AMBER,
                )
                .w_full(),
            );
        } else if form.isolate == "gpu" {
            options = options.child(label("Forge uses Auto GPU mode for this comparison. Choose No comparison to restore your GPU settings. Peer must beat one GPU by more than 3% in both orders.", 12., MUTED).w_full());
        } else if !form.isolate.is_empty() {
            options = options.child(label("Forge sets drafting automatically for this comparison. Choose No comparison to restore your drafting setting. Both trials use the same context and workload.",12.,MUTED).w_full());
        }
        if form.saved_comparison() && form.isolate.is_empty() {
            options = options
                .child(label("Compare with a saved profile", 12.5, SOFT))
                .child(
                    row()
                        .w_full()
                        .gap(px(8.))
                        .child(div().flex_1().min_w_0().child(self.field("compare-config")))
                        .child(action(
                            cx,
                            "browse-profile",
                            secondary_button("Browse"),
                            |ui, window, cx| {
                                ui.open_picker(crate::picker::PickerMode::Profile, window, cx)
                            },
                        )),
                )
                .child(
                    label(
                        "Use a trusted JSON file. Forge saves the winner separately.",
                        12.,
                        MUTED,
                    )
                    .w_full(),
                );
        }
        options
    }
    fn gpu_modes(&self, cx: &Context<Self>) -> Div {
        let form = self.s.form.for_run(self.has_multiple_gpus(), false);
        if form.isolate == "gpu" {
            return col().child(
                label(
                    "Auto during One GPU vs peer. Choose No comparison to change GPU mode.",
                    12.,
                    MUTED,
                )
                .w_full(),
            );
        }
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
        let modes = row().flex_wrap().gap(px(6.)).children(
            choices
                .into_iter()
                .enumerate()
                .filter(|(_, (_, mode))| {
                    (*mode != "pool" || matches!(form.goal, Goal::Agents | Goal::MultiUser))
                        && (*mode != "split" || self.placement_supported(mode) != Some(false))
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
        );
        let mut options = col().gap(px(6.)).child(modes);
        if self.placement_supported("split") == Some(false) {
            options=options.child(label("Basalt ruled out some GPU modes for this pack. Rescan Hardware to check again.",12.,MUTED).w_full());
        }
        if selected == "peer"
            && let Some(cards) = self
                .s
                .report
                .as_ref()
                .and_then(|r| r.hardware["gpus"].as_array())
        {
            let manual = crate::optimizer::peer_devices(&form.pins);
            let preview = self.placement_info().filter(|_| manual.is_none());
            let devices = manual.or_else(|| preview?["peer_devices"].as_str());
            options = options.child(label("Select the primary GPU first, then its peers. Select Peer again for automatic selection.",12.,MUTED).w_full());
            if manual.is_none() && self.placement_supported("peer") == Some(false) {
                options = options.child(
                    label(
                        "Automatic placement failed. Select cards manually or choose Auto.",
                        12.,
                        MUTED,
                    )
                    .w_full(),
                );
            }
            for (index, gpu) in cards.iter().enumerate() {
                let position =
                    devices.and_then(|ids| ids.split(',').position(|id| id.parse() == Ok(index)));
                let role = match position {
                    Some(0) => "Primary",
                    Some(_) => "Peer",
                    None if devices.is_some() => "Excluded",
                    None => "Automatic",
                };
                let name = crate::install::gpu_label(gpu);
                options = options.child(choice_chip(
                    cx,
                    ("peer-device", index),
                    format!("GPU {index} · {name} · {role}"),
                    position.is_some(),
                    move |ui, cx| {
                        let pins = toggle_peer(&ui.s.form.pins, index);
                        ui.s.form.pins = pins.clone();
                        ui.set_input("pins", &pins, cx);
                        cx.notify();
                    },
                ));
                if let Some(reason) =
                    preview.and_then(|info| info["rejected"][index.to_string()].as_str())
                {
                    options = options.child(label(reason.to_owned(), 12., MUTED).w_full());
                }
            }
            if let Some(reason) = preview.and_then(|info| info["group_error"].as_str()) {
                options =
                    options.child(label(format!("Using one peer. {reason}"), 12., MUTED).w_full());
            }
        }
        if selected == "single"
            && let Some(cards) = self
                .s
                .report
                .as_ref()
                .and_then(|r| r.hardware["gpus"].as_array())
        {
            let device = gpu_device(&form.pins);
            options = options
                .child(label(
                    "Optional. Select a GPU below to pin it. Select One card again for automatic selection.",
                    12.,
                    MUTED,
                ))
                .child(
                    row()
                        .flex_wrap()
                        .gap(px(6.))
                        .children(cards.iter().enumerate().map(|(index, gpu)| {
                            let name = crate::install::gpu_label(gpu);
                            let mark = if device == Some(index) { "✓ " } else { "" };
                            choice_chip(
                                cx,
                                ("device", index),
                                format!("{mark}GPU {index} · {name}"),
                                device == Some(index),
                                move |ui, cx| {
                                    let pins = with_gpu_mode(&ui.s.form.pins, "single");
                                    ui.s.form.pins = format!("{pins}\ngpu_device={index}");
                                    ui.set_input("pins", &ui.s.form.pins.clone(), cx);
                                },
                            )
                        })),
                );
        }
        options
    }

    fn scroll_models(&mut self, delta: f32, cx: &mut Context<Self>) {
        let content = model_content_height(self.s.models.len());
        let max = (content - MODEL_LIST_H).max(0.0);
        let current = -f32::from(self.s.models_scroll.offset().y);
        let next = (current + delta).clamp(0.0, max);
        self.s.models_scroll.set_offset(point(px(0.), px(-next)));
        cx.notify();
    }

    fn pack_picker(&self, selected: Option<&crate::models::ModelPack>, cx: &Context<Self>) -> Div {
        let s = &self.s;
        let mut model_panel;
        if let Some(pack) = selected.filter(|_| !s.picking_model && !s.scanning) {
            model_panel = panel().child(
                row()
                    .w_full()
                    .gap(px(12.))
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(4.))
                            .child(label("1   Model pack", 12., MUTED))
                            .child(
                                label(crate::models::display_name(&pack.name).to_owned(), 16., FG)
                                    .font_family("BasaltSemibold")
                                    .truncate(),
                            )
                            .child(label(
                                format!(
                                    "{}  ·  {}",
                                    format_size(pack.size),
                                    match pack.has_vision {
                                        Some(true) => "Supports images",
                                        Some(false) => "Text only",
                                        None => "Vision support unknown",
                                    }
                                ),
                                12.,
                                SOFT,
                            )),
                    )
                    .child(action(
                        cx,
                        "change-model",
                        secondary_button("Change model"),
                        |ui, _, cx| {
                            ui.s.picking_model = true;
                            cx.notify();
                        },
                    )),
            );
        } else {
            model_panel = panel().child(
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
                        format!("Models folder: {}", s.settings.models_dir),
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
            if selected.is_some() {
                model_panel = model_panel.child(action(
                    cx,
                    "keep-pack",
                    secondary_button("Keep selection"),
                    |ui, _, cx| {
                        ui.s.picking_model = false;
                        cx.notify();
                    },
                ));
            }
        }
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
        model_panel
    }

    fn optional_controls(
        &self,
        form: &crate::optimizer::FormOptions,
        text_only: bool,
        cx: &Context<Self>,
    ) -> Div {
        let s = &self.s;
        let bench = form.mode != Mode::Instant;
        let defaults = &s.saved_settings.defaults;
        let initial = defaults.form();
        let changed = custom_changes(&s.form, &initial)
            + usize::from(s.reserves.ram != defaults.reserves.ram)
            + usize::from(s.reserves.vram != defaults.reserves.vram);
        let expert_count = expert_changes(&s.form, &initial);
        let section = |key: &'static str, title: &'static str, count: usize| {
            let open = s.sections.contains(key);
            panel().child(action(
                cx,
                key,
                row()
                    .w_full()
                    .gap(px(8.))
                    .child(icon(if open { "up" } else { "chevron" }).size(px(15.)))
                    .child(label(title, 15., FG).font_family("BasaltSemibold").flex_1())
                    .child(label(
                        match count {
                            0 => "Defaults".into(),
                            1 => "1 change".into(),
                            _ => format!("{count} changes"),
                        },
                        12.,
                        if count > 0 { ACCENT } else { MUTED },
                    )),
                move |ui, _, cx| {
                    if !ui.s.sections.remove(key) {
                        ui.s.sections.insert(key);
                    }
                    cx.notify();
                },
            ))
        };
        let mut customize = section("custom", "Customize optimization", changed);
        if defaults.show_customize && s.sections.contains("custom") {
            let performance = col()
                .gap(px(8.))
                .child(label("Maximum context (tokens)", 12.5, SOFT))
                .child(self.field("max-ctx"))
                .when(bench, |d| {
                    d.when(form.goal != Goal::All, |d| {
                        d.child(self.measurement_options(form, cx))
                    })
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
                        "Minimum decode rate",
                        "min-tgs",
                        self,
                    ))
                });
            customize = customize.child(self.group(
                cx,
                "performance",
                "Performance",
                "Workloads",
                performance,
            ));
            if form.streams() {
                let streams = col()
                    .gap(px(6.))
                    .child(label("Parallel streams", 12.5, SOFT))
                    .child(self.field("parallel"))
                    .when(bench, |d| {
                        d.child(label("Minimum stream rate", 12.5, SOFT))
                            .child(self.field("min-stream-tps"))
                    });
                customize =
                    customize.child(self.group(cx, "streams", "Concurrency", "Streams", streams));
            }
            let caps = self.placement_info().map(|p| &p["capabilities"]);
            let hardware = col()
                .gap(px(8.))
                .when(self.has_multiple_gpus(), |d| {
                    d.child(label("GPU mode", 12.5, SOFT))
                        .child(self.gpu_modes(cx))
                })
                .child(field_pair(
                    "RAM reserve (MiB)",
                    "reserve-ram",
                    "VRAM reserve (MiB)",
                    "reserve-vram",
                    self,
                ))
                .child(label("Leave blank for automatic reserves.", 12., MUTED));
            customize =
                customize.child(self.group(cx, "gpu", "Hardware & memory", "Memory", hardware));
            let features = col().gap(px(8.))
                .child(
                    col()
                        .gap(px(6.))
                        .child(label("KV format", 12.5, SOFT))
                        .child(label(
                            if caps.is_some_and(|c| c["fixed_kv"] == true) {
                                "This model uses fixed f32 storage. Auto leaves KV selection to Basalt."
                            } else {
                                "Auto prefers int8 and nvfp4. Choose Near lossless to avoid nvfp4, or pick a format to keep it fixed."
                            },
                            11.5,
                            MUTED,
                        ))
                        .child(row().flex_wrap().gap(px(6.)).children(
                            KvFloor::ALL.iter().enumerate().filter(|(_, kv)| {
                                form.min_kv == **kv || kv.available(caps, form.include_experimental)
                            }).map(|(i, kv)| {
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
        .when(!text_only,|d| {
            d.child(label("Vision",12.5,SOFT))
            .child(label("Dynamic reads images on demand. Off saves a text-only profile.",12.,MUTED).w_full())
            .child(row().flex_wrap().gap(px(6.)).children(
                            Vision::ALL.iter().enumerate().map(|(i, vision)| {
                                choice_chip(
                                    cx,
                                    ("vision", i),
                                    vision.label().into(),
                                    form.vision == *vision,
                                    move |ui, cx| ui.set_vision(*vision, cx),
                                )
                            }),
            ))
        })
                .child(label(
                    "Saved profile port · leave blank to choose an available port",
                    12.,
                    SOFT,
                ))
                .child(self.field("serve-port"));
            customize = customize.child(self.group(
                cx,
                "model-features",
                "Model features",
                "Vision",
                features,
            ));
            if form.quick_comparison() {
                customize = customize.child(self.group(
                    cx,
                    "compare",
                    "Comparison",
                    "Comparison",
                    self.comparison_options(form, cx),
                ));
            }
        }
        let mut advanced = section("expert", "Expert settings", expert_count);
        if defaults.show_expert && s.sections.contains("expert") {
            if bench {
                let search = col()
                    .gap(px(8.))
                    .child(label("Iterate passes", 12., SOFT))
                    .child(self.field("iterate"))
                    .child(field_pair("Repetitions", "reps", "Levels", "levels", self))
                    .child(field_pair(
                        "Maximum runs",
                        "max-runs",
                        "Timeout (seconds)",
                        "timeout",
                        self,
                    ))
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
                advanced = advanced.child(self.group(
                    cx,
                    "search-options",
                    "Search & limits",
                    "Search options",
                    search,
                ));
            }
            let safety = col()
                .gap(px(8.))
                .child(
                    row()
                        .flex_wrap()
                        .gap_x(px(18.))
                        .gap_y(px(4.))
                        .w_full()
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
                        )),
                )
                .child(
                    col()
                        .gap(px(5.))
                        .child(label("Pins (one NAME=VALUE per line)", 12.5, SOFT))
                        .child(self.field("pins"))
                        .child(label(
                            "For example, kv=int8 fixes the KV format.",
                            12.,
                            MUTED,
                        )),
                );
            let logging = col()
                .gap(px(6.))
                .when(bench, |d| {
                    d.child(checkbox_row(
                        cx,
                        6,
                        "Reuse matching measurements",
                        form.reuse_measurements,
                        |ui, cx| ui.toggle_bool("reuse-measurements", cx),
                    ))
                })
                .child(checkbox_row(
                    cx,
                    7,
                    "GPU power and advanced logging",
                    form.advanced_logging,
                    |ui, cx| ui.toggle_bool("advanced-logging", cx),
                ))
                .child(
                    label(
                        "Samples GPU watts and estimates tokens per joule. Review forge.log before sharing.",
                        12.,
                        MUTED,
                    )
                    .w_full(),
                );
            advanced = advanced
                .child(self.group(cx, "overrides", "Safety & pins", "Pins", safety))
                .child(self.group(cx, "logging", "Diagnostics & reuse", "Logging", logging));
        }
        col()
            .w_full()
            .gap(px(14.))
            .when(defaults.show_customize, |d| d.child(customize))
            .when(defaults.show_expert, |d| d.child(advanced))
            .when((!defaults.show_customize && changed > usize::from(s.form.preset_selected() && s.form.workload != initial.workload))
                || (!defaults.show_expert && expert_count > usize::from(bench && s.form.advanced_logging != initial.advanced_logging)), |d| {
                d.child(label("Hidden options have changes. Show them in Settings → Optimize to review them, or reset to defaults.", 12., AMBER).w_full())
            })
            .when(
                changed + expert_count > 0
                    || form.full != initial.full
                    || form.mode != initial.mode,
                |d| {
                    d.child(action(
                        cx,
                        "reset-options",
                        secondary_button("Reset to defaults"),
                        |ui, _, cx| ui.reset_options(cx),
                    ))
                },
            )
    }
    pub fn optimize_page(&self, width: Pixels, cx: &Context<Self>) -> Div {
        let s = &self.s;

        // Render the last scan. request_run and start_run check the actual files.
        let selected = s.models.iter().find(|m| {
            crate::paths::same_path(
                std::path::Path::new(&m.path),
                std::path::Path::new(&s.settings.model_path),
            )
        });
        let narrow = window_is_narrow(width);
        let text_only = selected.is_some_and(|m| m.has_vision == Some(false));
        let form = &s.form.for_run(self.has_multiple_gpus(), text_only);
        let valid = self.run_options(text_only);
        let install_ready = s.report.as_ref().is_some_and(|r| r.valid);
        let can_preview = install_ready
            && selected.is_some()
            && form.mode != Mode::Instant
            && valid.is_ok()
            && s.active_run.is_none();
        let blocker = if !install_ready {
            Some("Check the Basalt install in Settings.".to_string())
        } else if selected.is_none() {
            Some("Select a model to continue.".to_string())
        } else if let Err(err) = valid {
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
            Mode::Run if self.needs_placement_preview(form) => "Check GPU placement",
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
            Some(
                row()
                    .gap(px(8.))
                    .when(can_preview, |d| {
                        d.child(action(
                            cx,
                            "preview-plan",
                            secondary_button(if form.goal == Goal::MaxContext {
                                "Preview capacity"
                            } else {
                                "Preview plan"
                            }),
                            |ui, w, cx| ui.preview(w, cx),
                        ))
                    })
                    .child(start_control)
                    .into_any_element(),
            ),
        );
        let model_panel = self.pack_picker(selected, cx);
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
        let goal_panel = panel()
            .child(
                row()
                    .w_full()
                    .child(section_title("2   What will you use it for?", "").flex_1())
                    .child(self.guide_link(cx, "goals", "Goals")),
            )
            .when(form.mode != Mode::Instant, |d| d.child(
                row().flex_wrap().gap(px(6.)).children(crate::optimizer::PRESETS.into_iter().enumerate().map(|(i,(title, goal, workload))| {
                    choice_chip(cx, ("preset", i), title.into(), form.goal == goal && form.workload == workload, move |ui, cx| {
                        ui.s.form.apply_preset(i);
                        ui.set_input("compare-config", "", cx);
                        cx.notify();
                    })
                }))
            ))
            .child(goal_grid)
            .when(form.goal == Goal::MaxContext && form.mode != Mode::Instant, |d| {
                d.child(label("Preview capacity estimates the largest context that fits in VRAM and system RAM without SSD spill. It does not load the model or limit later runs.", 12., SOFT).w_full())
            })
            .when(form.goal == Goal::MultiUser, |d| {
                d.child(
                    label(
                        "For longer conversations, lower Parallel streams under Concurrency.",
                        12.,
                        SOFT,
                    )
                    .w_full(),
                )
            });
        let depth = if form.mode == Mode::Instant {
            "Instant"
        } else if form.full {
            "Full"
        } else {
            "Quick"
        };
        let mode_panel = panel()
            .child(
                row()
                    .w_full()
                    .child(section_title("3   Optimization depth", "").flex_1())
                    .child(self.guide_link(cx, "depth", "Depth")),
            )
            .child(row().flex_wrap().gap(px(8.)).children(
                ["Instant", "Quick", "Full"].into_iter().map(|name| {
                    choice_chip(cx, name, name.into(), depth == name, move |ui, cx| {
                        ui.s.form.full = name == "Full";
                        ui.set_form_mode(
                            if name == "Instant" {
                                Mode::Instant
                            } else {
                                Mode::Run
                            },
                            cx,
                        );
                    })
                }),
            ))
            .child(
                label(
                    match depth {
                        "Instant" => {
                            "Estimate a profile from hardware and model fit. No benchmarks."
                        }
                        "Full" => {
                            "Search more settings and repeat measurements for a closer comparison."
                        }
                        _ => "Benchmark a few promising settings on your hardware.",
                    },
                    12.5,
                    SOFT,
                )
                .w_full(),
            )
            .when(
                form.mode != Mode::Instant && !self.s.saved_settings.defaults.show_expert,
                |d| {
                    d.child(checkbox_row(
                        cx,
                        17,
                        "Measure GPU power and write forge.log",
                        form.advanced_logging,
                        |ui, cx| ui.toggle_bool("advanced-logging", cx),
                    ))
                },
            );

        let mut summary = panel()
            .gap(px(6.))
            .child(section_title("Your profile", ""))
            .child(summary_row(
                "Model",
                selected
                    .as_ref()
                    .map(|m| crate::models::display_name(&m.name).to_owned())
                    .unwrap_or_else(|| "Not chosen".to_string()),
                FG,
                false,
            ))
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
            .when(!form.workload.is_empty(), |d| {
                d.child(summary_row(
                    "Workload",
                    workload_name(&form.workload).unwrap_or("Goal default"),
                    FG,
                    false,
                ))
            })
            .child(summary_row("Depth", depth, FG, false))
            .child(summary_row(
                "GPU mode",
                gpu_device(&form.pins)
                    .map(|id| {
                        self.s
                            .report
                            .as_ref()
                            .and_then(|r| r.hardware["gpus"].get(id))
                            .map_or_else(
                                || format!("GPU {id} only"),
                                |g| format!("GPU {id} · {}", crate::install::gpu_label(g)),
                            )
                    })
                    .unwrap_or_else(|| {
                        form.pins
                            .lines()
                            .filter_map(|s| s.split_once('='))
                            .filter(|(k, _)| k.trim() == "gpu_topology")
                            .map(|(_, v)| v.trim().to_string())
                            .next_back()
                            .unwrap_or_else(|| "Automatic".into())
                    }),
                FG,
                false,
            ))
            .child(action(
                cx,
                "summary-hardware",
                label("View hardware", 13., SECOND),
                |ui, w, cx| ui.navigate(Page::Hardware, w, cx),
            ));
        if let Some(msg) = blocker.as_ref() {
            summary = summary.child(label(msg.clone(), 12., AMBER).w_full());
        } else {
            summary = summary.child(label("Ready to run", 13., GREEN));
        }
        if form.advanced_logging {
            summary = summary.child(spec_badge("Logging enabled"));
        }
        if form.allow_lossy {
            summary = summary.child(label(
                "Lossy settings allowed. Quick may skip them. Pin a value to test it.",
                12.,
                AMBER,
            ));
        }
        if form.no_fit_prune {
            summary = summary.child(label("Fit pruning disabled", 12., AMBER));
        }
        if form.pins.trim() != s.form.pins.trim() {
            summary = summary.child(
                label(
                    match form.isolate.as_str() {
                        "gpu" => "One GPU vs peer temporarily uses Auto GPU mode.",
                        "spec" => "Drafting on vs off temporarily uses automatic drafting.",
                        _ => "Incompatible GPU settings are inactive for this hardware or goal.",
                    },
                    12.,
                    AMBER,
                )
                .w_full(),
            );
        }
        if !install_ready {
            summary = summary.child(action(
                cx,
                "summary-settings",
                secondary_button("Install settings"),
                |ui, w, cx| ui.open_install_settings(w, cx),
            ));
        }
        let main_col = col()
            .flex_1()
            .min_w_0()
            .gap(px(14.))
            .child(model_panel)
            .child(goal_panel)
            .child(mode_panel)
            .child(self.optional_controls(form, text_only, cx));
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
.when(selected.is_none(),|d|d.child(label("Try Auto and Quick first. Your active profile stays unchanged.",12.5,SOFT).w_full()))
.when_some(blocker.filter(|_|selected.is_some()),|d,message|d.child(label(message,12.,AMBER).w_full()))
                    ),
            )
            .child(self.page_scroll("optimize-scroll", width, content).w_full())
    }
}

fn custom_changes(f: &crate::optimizer::FormOptions, d: &crate::optimizer::FormOptions) -> usize {
    [
        f.pins.lines().any(|s| {
            s.split_once('=').is_some_and(|(key, _)| {
                matches!(key.trim(), "gpu_topology" | "gpu_device" | "peer_devices")
            })
        }),
        f.max_ctx != d.max_ctx,
        f.parallel != d.parallel,
        f.workload != d.workload,
        f.target_tps != d.target_tps,
        f.target_pp_tps != d.target_pp_tps,
        f.target_ctx != d.target_ctx,
        f.min_tgs != d.min_tgs,
        f.min_stream_tps != d.min_stream_tps,
        f.min_kv != d.min_kv,
        f.vision != d.vision,
        f.isolate != d.isolate,
        f.compare_config != d.compare_config,
        f.serve_port != d.serve_port,
    ]
    .into_iter()
    .filter(|x| *x)
    .count()
}
fn expert_changes(f: &crate::optimizer::FormOptions, d: &crate::optimizer::FormOptions) -> usize {
    [
        f.iterate != d.iterate,
        f.reps != d.reps,
        f.levels != d.levels,
        f.max_runs != d.max_runs,
        f.timeout != d.timeout,
        f.screen != d.screen,
        f.confirm != d.confirm,
        f.exhaustive != d.exhaustive,
        f.include_experimental != d.include_experimental,
        f.allow_lossy != d.allow_lossy,
        f.no_fit_prune != d.no_fit_prune,
        f.ceiling != d.ceiling,
        with_gpu_mode(&f.pins, "") != with_gpu_mode(&d.pins, ""),
        f.factors != d.factors,
        f.advanced_logging != d.advanced_logging,
        f.reuse_measurements != d.reuse_measurements,
    ]
    .into_iter()
    .filter(|x| *x)
    .count()
}
fn gpu_device(pins: &str) -> Option<usize> {
    pins.lines()
        .filter_map(|s| s.split_once('='))
        .rfind(|(k, _)| k.trim() == "gpu_device")
        .and_then(|(_, v)| v.trim().parse().ok())
}
fn toggle_peer(pins: &str, index: usize) -> String {
    let mut ids: Vec<_> = crate::optimizer::peer_devices(pins)
        .into_iter()
        .flat_map(|v| v.split(','))
        .collect();
    let id = index.to_string();
    if ids.contains(&id.as_str()) {
        ids.retain(|v| *v != id);
    } else {
        ids.push(&id);
    }
    let mut pins = with_gpu_mode(pins, "peer");
    if !ids.is_empty() {
        pins.push_str(&format!("\npeer_devices={}", ids.join(",")));
    }
    pins
}

fn with_gpu_mode(pins: &str, mode: &str) -> String {
    let mut lines = pins
        .lines()
        .filter(|line| {
            !line.split_once('=').is_some_and(|(key, _)| {
                matches!(key.trim(), "gpu_topology" | "gpu_device" | "peer_devices")
            })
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
    fn peer_selection_preserves_order_and_resets_with_mode() {
        let first = super::toggle_peer("kv=int8", 2);
        let pair = super::toggle_peer(&first, 0);
        assert_eq!(pair, "kv=int8\ngpu_topology=peer\npeer_devices=2,0");
        assert_eq!(super::toggle_peer(&pair, 0), first);
        assert_eq!(
            super::with_gpu_mode(&pair, "peer"),
            "kv=int8\ngpu_topology=peer"
        );
        assert_eq!(super::with_gpu_mode(&pair, ""), "kv=int8");
    }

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
        let pinned = "gpu_topology=single\ngpu_device=1\nkv=int8";
        assert_eq!(super::gpu_device(pinned), Some(1));
        assert_eq!(super::with_gpu_mode(pinned, ""), "kv=int8");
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
