use crate::app::{App, Page};
use crate::models::{ModelPack, display_name};
use crate::optimizer::{Ceiling, FormOptions, Goal, KvFloor, Mode, Vision};
use crate::picker::PickerMode;
use crate::settings::format_size;
use crate::ui::{self, Doc, Item};

use super::*;

include!(concat!(env!("OUT_DIR"), "/optimize.rs"));

fn text_only(app: &App) -> bool {
    app.selected_model()
        .is_some_and(|m| m.has_vision == Some(false))
}

pub fn can_preview(app: &App) -> bool {
    app.install_ready()
        && app.selected_model().is_some()
        && app.form.mode != Mode::Instant
        && app.run_options(text_only(app)).is_ok()
        && app.active_run.is_none()
        && app.verify.is_none()
}

fn blocker(app: &App) -> Option<String> {
    if !app.install_ready() {
        Some("Check the Basalt install in Settings.".into())
    } else if app.selected_model().is_none() {
        Some("Select a model to continue.".into())
    } else if let Err(e) = app.run_options(text_only(app)) {
        Some(e)
    } else if app.form.mode == Mode::Run && !app.report.as_ref().is_some_and(|r| r.live_ready) {
        Some("Live runs need bin/basalt-bench. Use Instant profile or Preview plan.".into())
    } else {
        None
    }
}

fn primary_label(app: &App, form: &FormOptions) -> &'static str {
    if app.active_run.is_some() {
        "View active run"
    } else if form.mode == Mode::Instant {
        "Generate instant profile"
    } else if form.mode == Mode::Plan {
        "Preview plan"
    } else if app.needs_placement_preview(form) {
        "Check GPU placement"
    } else {
        "Run optimizer"
    }
}

fn actions(app: &App, d: &mut Doc, place: &str) {
    d.row(action_items(app, place));
}

fn action_items(app: &App, place: &str) -> Vec<Item> {
    let form = app.form.for_run(app.has_multiple_gpus(), text_only(app));
    let mut row = Vec::new();
    if can_preview(app) {
        let label = if form.goal == Goal::MaxContext {
            "Preview capacity"
        } else {
            "Preview plan"
        };
        row.push(ui::button(
            format!("{place}:preview"),
            label,
            ui::act(App::preview),
        ));
    } else if app.verify.is_some() {
        row.push(Item::Disabled("Preview plan".into()));
    }
    let label = primary_label(app, &form);
    if app.active_run.is_some() {
        row.push(ui::primary(
            format!("{place}:start"),
            label,
            ui::act(|a| a.navigate(Page::Run)),
        ));
    } else if blocker(app).is_none() {
        row.push(ui::primary(
            format!("{place}:start"),
            label,
            ui::act(App::request_run),
        ));
    } else {
        row.push(Item::Disabled(label.into()));
    }
    row
}

pub fn view(app: &App, d: &mut Doc) {
    let subtitle = app.selected_model().map_or_else(
        || "Select a pack below to enable the profile actions.".to_owned(),
        |m| display_name(&m.name).to_owned(),
    );
    d.header("Optimize a profile", &subtitle, action_items(app, "top"));
    d.gap();
    d.columns(66, |d| left(app, d), |d| summary(app, d));
}

fn left(app: &App, d: &mut Doc) {
    model_panel(app, d);
    d.gap();
    d.panel_with("2  What will you use it for?", Some(guide_link("Help", "Goals")), ui::LINE, |d| {
        let columns = if d.width >= 66 { 3 } else if d.width >= 44 { 2 } else { 1 };
        let cards = Goal::ALL
            .into_iter()
            .map(|goal| (goal.label().to_owned(), goal.hint().to_owned(), app.form.goal == goal, ui::act(move |a: &mut App| a.form.goal = goal)))
            .collect();
        if app.form.mode != Mode::Instant {
            d.row(crate::optimizer::PRESETS.into_iter().enumerate().map(|(i,(name,goal,key))| {
                ui::chip(format!("preset:{i}"),name,app.form.goal == goal && app.form.workload == key,
                         ui::act(move |a|a.form.apply_preset(i)))
            }).collect());
        }
        d.cards("goal", columns, cards);
        if app.form.goal == Goal::MaxContext {
            d.muted("Preview capacity estimates the largest context that fits in VRAM and system RAM without SSD spill. It does not load the model or limit later runs.");
        }
        if app.form.goal == Goal::MultiUser {
            d.muted("For longer conversations, lower Parallel streams under Concurrency.");
        }
    });
    d.gap();
    d.panel_with(
        "3  Optimization depth",
        Some(guide_link("Help", "Depth")),
        ui::LINE,
        |d| {
            let current = if app.form.mode == Mode::Instant {
                0
            } else if app.form.full {
                2
            } else {
                1
            };
            let depths = [
                (
                    "Instant",
                    "Estimate a profile from hardware and model fit. No benchmarks.",
                ),
                (
                    "Quick",
                    "Benchmark a few promising settings on your hardware.",
                ),
                (
                    "Full",
                    "Search more settings and repeat measurements for a closer comparison.",
                ),
            ];
            d.row(
                depths
                    .iter()
                    .enumerate()
                    .map(|(i, (name, _))| {
                        ui::chip(
                            format!("depth:{i}"),
                            name,
                            i == current,
                            ui::act(move |a| {
                                a.form.mode = if i == 0 { Mode::Instant } else { Mode::Run };
                                a.form.full = i == 2;
                            }),
                        )
                    })
                    .collect(),
            );
            d.muted(depths[current].1);
            if current != 0 && !app.saved_settings.defaults.show_expert {
                toggle(
                    d,
                    "power-log",
                    "Measure GPU power and write forge.log",
                    app.form.advanced_logging,
                    |f| f.advanced_logging = !f.advanced_logging,
                );
            }
        },
    );
    customization(app, d);
}

fn model_panel(app: &App, d: &mut Doc) {
    let selected = app.selected_model();
    d.panel("1  Model pack", ui::LINE, |d| {
        if let Some(model) = &selected {
            d.styled(display_name(&model.name), ui::bold(ui::FG));
            let vision = match model.has_vision {
                Some(true) => "Supports images",
                Some(false) => "Text only",
                None => "Vision support unknown",
            };
            d.text(&format!("{}  ·  {vision}", format_size(model.size)));
            if !model.description.is_empty() {
                d.muted(&model.description);
            }
            d.muted(&model.path);
            ram_warning(app, d, model);
            if !app.picking_model {
                d.button("model:change", "Change model", ui::act(|a| a.picking_model = true));
                return;
            }
            d.gap();
        }
        let help = if app.model_help { "Hide help" } else { "Get packs" };
        let mut row = vec![
            ui::button("model:help", help, ui::act(|a| a.model_help = !a.model_help)),
            ui::button("model:folder", "Choose folder", ui::act(|a| a.open_picker(PickerMode::ModelsFolder))),
        ];
        if app.scanning {
            row.push(Item::Disabled("Scanning…".into()));
        } else {
            row.push(ui::button("model:rescan", "Rescan", ui::act(App::rescan_models)));
        }
        if selected.is_some() {
            row.push(ui::button("model:keep", "Keep selection", ui::act(|a| a.picking_model = false)));
        }
        d.row(row);
        let folder = if app.settings.models_dir.trim().is_empty() { "Automatic" } else { &app.settings.models_dir };
        d.muted(&format!("Models folder: {folder}"));
        if app.models.is_empty() {
            if app.scanning {
                d.muted("Looking for .basalt files…");
            } else {
                d.warn("No models found. Choose the folder that contains your .basalt files.");
                d.muted("Forge also searches the models folders inside and beside Basalt.");
            }
        } else {
            d.muted(&format!("{} available", app.models.len()));
            for (i, model) in app.models.iter().enumerate() {
                let path = model.path.clone();
                let on = selected.as_ref().is_some_and(|s| s.path == model.path);
                let vision = if model.has_vision == Some(false) { "  text only" } else { "" };
                let label = format!("{} {}  ·  {}{vision}  ·  {}", if on { "●" } else { "○" }, display_name(&model.name), format_size(model.size), model.dir);
                d.choice(format!("model:{i}"), &label, ui::fg(if on { ui::ACCENT } else { ui::SECOND }), ui::act(move |a| a.select_model(&path)));
            }
        }
        if app.model_help {
            d.gap();
            d.text("To download Gemma 4 12B from Hugging Face (14.4 GB), run this example with uv installed, then select Rescan.");
            let command = download_command(&app.settings.root, &app.settings.models_dir);
            d.code(&command);
            d.button("model:copy", if cfg!(windows) { "Copy PowerShell command" } else { "Copy command" }, ui::act(move |a| a.copy(command.clone(), "Command copied.")));
        }
    });
}

fn ram_warning(app: &App, d: &mut Doc, model: &ModelPack) {
    let Some(report) = &app.report else { return };
    let mib = model.size / (1024 * 1024);
    if report.ram_total_mib > 0 && mib > report.ram_total_mib {
        d.warn("This pack exceeds system RAM. Experts may stream from disk, so loading and trials can take longer. Default Quick limits retries and stops after a host RAM failure.");
    } else if report.ram_available_mib > 0 && mib > report.ram_available_mib {
        d.warn("This pack exceeds currently available RAM. Other processes or memory limits may force disk streaming and longer trials.");
    }
}

/// A collapsible group with its help link.
fn group(
    app: &App,
    d: &mut Doc,
    key: &'static str,
    title: &str,
    topic: &'static str,
    body: impl FnOnce(&mut Doc),
) {
    let open = app.open_sections.contains(key);
    let mark = if open { "▾" } else { "▸" };
    d.row(vec![
        ui::link(
            format!("group:{key}"),
            format!("{mark} {title}"),
            ui::act(move |a| {
                if !a.open_sections.remove(key) {
                    a.open_sections.insert(key);
                }
            }),
        ),
        guide_link("help", topic),
    ]);
    if open {
        let mut inner = d.sub(d.width.saturating_sub(2));
        body(&mut inner);
        d.indent(inner, 2);
        d.gap();
    }
}

fn input(d: &mut Doc, id: &str, label: &str, value: &str, bind: ui::Binding) {
    d.field(id, label, value, "Default", text_field(bind));
}

fn toggle(d: &mut Doc, id: &str, label: &str, on: bool, flip: fn(&mut FormOptions)) {
    d.check(id, label, on, ui::act(move |a| flip(&mut a.form)));
}

fn customization(app: &App, d: &mut Doc) {
    let defaults = &app.saved_settings.defaults;
    let base = defaults.form();
    let count = |n: usize| match n {
        0 => "Defaults".to_owned(),
        1 => "1 change".to_owned(),
        n => format!("{n} changes"),
    };
    let section = |d: &mut Doc, key: &'static str, title: &str, note: String| {
        let open = app.open_sections.contains(key);
        let mark = if open { "▾" } else { "▸" };
        d.gap();
        d.panel("", ui::LINE, |d| {
            let left = format!("{mark} {title}");
            let space =
                (d.width as usize).saturating_sub(left.chars().count() + note.chars().count());
            d.choice(
                format!("section:{key}"),
                &format!("{left}{}{note}", " ".repeat(space)),
                ui::bold(ui::FG),
                ui::act(move |a| {
                    if !a.open_sections.remove(key) {
                        a.open_sections.insert(key);
                    }
                }),
            );
        });
        open
    };
    let changed = custom_changes(&app.form, &base);
    let expert_changed = expert_changes(&app.form, &base);
    let reserves_changed = app.reserves != defaults.reserves;
    if defaults.show_customize && section(d, "custom", "Customize optimization", count(changed)) {
        custom_groups(app, d);
    }
    if defaults.show_expert && section(d, "expert", "Expert settings", count(expert_changed)) {
        expert_groups(app, d);
    }
    if (!defaults.show_customize
        && (changed
            > usize::from(app.form.preset_selected() && app.form.workload != base.workload)
            || reserves_changed))
        || (!defaults.show_expert
            && expert_changed
                > usize::from(
                    app.form.mode != Mode::Instant
                        && app.form.advanced_logging != base.advanced_logging,
                ))
    {
        d.warn("Hidden options have changes. Show them in Settings → Optimize to review them, or reset to defaults.");
    }
    if changed > 0 || expert_changed > 0 || reserves_changed {
        d.button(
            "reset-options",
            "Reset to defaults",
            ui::act(App::reset_options),
        );
    }
}

fn custom_groups(app: &App, d: &mut Doc) {
    let form = &app.form;
    let bench = form.mode != Mode::Instant;
    group(app, d, "performance", "Performance", "Workloads", |d| {
        input(
            d,
            "max-ctx",
            "Maximum context (tokens)",
            &form.max_ctx,
            |a| &mut a.form.max_ctx,
        );
        if !bench {
            return;
        }
        if form.goal != Goal::All {
            let server = matches!(form.goal, Goal::Agents | Goal::MultiUser);
            d.styled("Benchmark workload", ui::fg(ui::SECOND));
            let chips = WORKLOADS
                .into_iter()
                .enumerate()
                .filter(|(_, (_, key))| form.workload_allowed(key))
                .map(|(i, (name, key))| {
                    ui::chip(
                        format!("workload:{i}"),
                        name,
                        form.workload == key,
                        ui::act(move |a| a.form.workload = key.into()),
                    )
                })
                .collect();
            d.row(chips);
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
                d.muted(hint);
            }
        }
        input(
            d,
            "target-tps",
            "Target decode rate",
            &form.target_tps,
            |a| &mut a.form.target_tps,
        );
        input(
            d,
            "target-pp-tps",
            "Target prefill rate",
            &form.target_pp_tps,
            |a| &mut a.form.target_pp_tps,
        );
        input(d, "target-ctx", "Target context", &form.target_ctx, |a| {
            &mut a.form.target_ctx
        });
        input(d, "min-tgs", "Minimum decode rate", &form.min_tgs, |a| {
            &mut a.form.min_tgs
        });
    });
    if form.streams() {
        group(app, d, "streams", "Concurrency", "Streams", |d| {
            input(d, "parallel", "Parallel streams", &form.parallel, |a| {
                &mut a.form.parallel
            });
            if bench {
                input(
                    d,
                    "min-stream-tps",
                    "Minimum stream rate",
                    &form.min_stream_tps,
                    |a| &mut a.form.min_stream_tps,
                );
            }
        });
    }
    group(app, d, "gpu", "Hardware & memory", "Memory", |d| {
        d.styled("GPU mode", ui::fg(ui::SECOND));
        gpu_modes(app, d);
        d.field(
            "reserve-ram",
            "RAM reserve (MiB)",
            &app.reserves.ram,
            "Automatic",
            text_field(|a| &mut a.reserves.ram),
        );
        d.field(
            "reserve-vram",
            "VRAM reserve (MiB)",
            &app.reserves.vram,
            "Automatic",
            text_field(|a| &mut a.reserves.vram),
        );
        d.muted("Leave blank for automatic reserves.");
    });
    group(app, d, "model-features", "Model features", "Vision", |d| {
        d.styled("KV format", ui::fg(ui::SECOND));
        let caps = app.placement_info().map(|p| &p["capabilities"]);
        d.row(
            KvFloor::ALL
                .into_iter()
                .enumerate()
                .filter(|(_, kv)| {
                    form.min_kv == *kv || kv.available(caps, form.include_experimental)
                })
                .map(|(i, kv)| {
                    ui::chip(
                        format!("kv:{i}"),
                        kv.label(),
                        form.min_kv == kv,
                        ui::act(move |a| a.form.min_kv = kv),
                    )
                })
                .collect(),
        );
        d.muted(if caps.is_some_and(|c| c["fixed_kv"] == true) {
            "This model uses fixed f32 storage. Auto leaves KV selection to Basalt."
        } else {
            "Auto prefers int8 and nvfp4. Choose Near lossless to avoid nvfp4, or pick a format to keep it fixed."
        });
        if !text_only(app) {
            d.styled("Vision", ui::fg(ui::SECOND));
            d.row(
                Vision::ALL
                    .into_iter()
                    .enumerate()
                    .map(|(i, v)| {
                        ui::chip(
                            format!("vision:{i}"),
                            v.label(),
                            form.vision == v,
                            ui::act(move |a| a.form.vision = v),
                        )
                    })
                    .collect(),
            );
            d.muted("Dynamic reads images on demand. Off saves a text-only profile.");
        }
        input(
            d,
            "serve-port",
            "Saved profile port · leave blank to choose an available port",
            &form.serve_port,
            |a| &mut a.form.serve_port,
        );
    });
    if form.quick_comparison() {
        group(app, d, "compare", "Comparison", "Comparison", |d| {
            comparison(app, d)
        });
    }
}

fn comparison(app: &App, d: &mut Doc) {
    let form = &app.form;
    let peer_ok = app.has_multiple_gpus() && app.placement_supported("peer") != Some(false);
    d.row(
        [
            ("No comparison", ""),
            ("One GPU vs peer", "gpu"),
            ("Drafting on vs off", "spec"),
        ]
        .into_iter()
        .enumerate()
        .filter(|(_, (_, key))| *key != "gpu" || peer_ok)
        .map(|(i, (name, key))| {
            ui::chip(
                format!("isolate:{i}"),
                name,
                form.isolate == key,
                ui::act(move |a| a.form.isolate = key.into()),
            )
        })
        .collect(),
    );
    if form.isolate == "gpu" && app.placement_supported("peer") == Some(false) {
        d.warn("Peer mode is unavailable for this pack. Select No comparison to continue.");
    } else if form.isolate == "gpu" {
        d.muted("Forge uses Auto GPU mode for this comparison. Choose No comparison to restore your GPU settings. Peer must beat one GPU by more than 3% in both orders.");
    } else if !form.isolate.is_empty() {
        d.muted("Forge sets drafting automatically for this comparison. Choose No comparison to restore your drafting setting. Both trials use the same context and workload.");
    }
    if form.saved_comparison() && form.isolate.is_empty() {
        input(
            d,
            "compare-config",
            "Compare with a saved profile",
            &form.compare_config,
            |a| &mut a.form.compare_config,
        );
        d.button(
            "browse-profile",
            "Browse",
            ui::act(|a| a.open_picker(PickerMode::Profile)),
        );
        d.muted("Use a trusted JSON file. Forge saves the winner separately.");
    }
}

fn gpu_modes(app: &App, d: &mut Doc) {
    let form = app.form.for_run(app.has_multiple_gpus(), false);
    if form.isolate == "gpu" {
        d.muted("Auto during One GPU vs peer. Choose No comparison to change GPU mode.");
        return;
    }
    let selected = form
        .pins
        .lines()
        .filter_map(|s| s.split_once('='))
        .rfind(|(k, _)| k.trim() == "gpu_topology")
        .map_or("", |(_, v)| v.trim())
        .to_owned();
    let multi = app.has_multiple_gpus();
    let pooled = matches!(form.goal, Goal::Agents | Goal::MultiUser);
    d.row(
        [
            ("Auto", ""),
            ("One card", "single"),
            ("Peer", "peer"),
            ("Split", "split"),
            ("Pool", "pool"),
        ]
        .into_iter()
        .enumerate()
        .filter(|(_, (_, mode))| match *mode {
            "" | "single" => true,
            "pool" => multi && pooled,
            _ => multi && app.placement_supported(mode) != Some(false),
        })
        .map(|(i, (name, mode))| {
            ui::chip(
                format!("gpu-mode:{i}"),
                name,
                selected == mode,
                ui::act(move |a| a.form.pins = with_gpu_mode(&a.form.pins, mode)),
            )
        })
        .collect(),
    );
    if app.placement_supported("peer") == Some(false)
        || app.placement_supported("split") == Some(false)
    {
        d.muted("Basalt ruled out some GPU modes for this pack. Rescan Hardware to check again.");
    }
    if selected == "single"
        && let Some(cards) = app
            .report
            .as_ref()
            .and_then(|r| r.hardware["gpus"].as_array())
    {
        let device = gpu_device(&form.pins);
        d.muted("Optional. Select a GPU below to pin it. Select One card again for automatic selection.");
        for (index, gpu) in cards.iter().enumerate() {
            let on = device == Some(index);
            d.row(vec![ui::chip(
                format!("device:{index}"),
                &format!("GPU {index} · {}", crate::install::gpu_label(gpu)),
                on,
                ui::act(move |a| {
                    let pins = with_gpu_mode(&a.form.pins, "single");
                    a.form.pins = format!("{pins}\ngpu_device={index}");
                }),
            )]);
        }
    }
}

fn expert_groups(app: &App, d: &mut Doc) {
    let form = &app.form;
    let bench = form.mode != Mode::Instant;
    if bench {
        group(
            app,
            d,
            "search-options",
            "Search & limits",
            "Search options",
            |d| {
                input(d, "iterate", "Iterate passes", &form.iterate, |a| {
                    &mut a.form.iterate
                });
                input(d, "reps", "Repetitions", &form.reps, |a| &mut a.form.reps);
                input(d, "levels", "Levels", &form.levels, |a| &mut a.form.levels);
                input(d, "max-runs", "Maximum runs", &form.max_runs, |a| {
                    &mut a.form.max_runs
                });
                input(d, "timeout", "Timeout (seconds)", &form.timeout, |a| {
                    &mut a.form.timeout
                });
                d.styled("Context ceiling probe", ui::fg(ui::SECOND));
                d.row(
                    [
                        ("Default", Ceiling::Default),
                        ("On", Ceiling::On),
                        ("Off", Ceiling::Off),
                    ]
                    .into_iter()
                    .enumerate()
                    .map(|(i, (name, c))| {
                        ui::chip(
                            format!("ceil:{i}"),
                            name,
                            form.ceiling == c,
                            ui::act(move |a| a.form.ceiling = c),
                        )
                    })
                    .collect(),
                );
                toggle(d, "screen", "Morris screening", form.screen, |f| {
                    f.screen = !f.screen
                });
                toggle(d, "confirm", "Confirm optimum", form.confirm, |f| {
                    f.confirm = !f.confirm
                });
                toggle(d, "exhaustive", "Exhaustive sweep", form.exhaustive, |f| {
                    f.exhaustive = !f.exhaustive
                });
                d.field(
                    "factors",
                    "Factor overrides (one NAME=v1,v2 per line)",
                    &form.factors,
                    "",
                    area_field(|a| &mut a.form.factors),
                );
                d.muted("Override a factor grid, for example kv=fp16,int8.");
            },
        );
    }
    group(app, d, "overrides", "Safety & pins", "Pins", |d| {
        toggle(
            d,
            "experimental",
            "Include experimental",
            form.include_experimental,
            |f| f.include_experimental = !f.include_experimental,
        );
        toggle(d, "lossy", "Allow lossy settings", form.allow_lossy, |f| {
            f.allow_lossy = !f.allow_lossy
        });
        toggle(d, "noprune", "Skip fit pruning", form.no_fit_prune, |f| {
            f.no_fit_prune = !f.no_fit_prune
        });
        d.field(
            "pins",
            "Pins (one NAME=VALUE per line)",
            &form.pins,
            "",
            area_field(|a| &mut a.form.pins),
        );
        d.muted("For example, kv=int8 fixes the KV format.");
    });
    group(app, d, "logging", "Diagnostics & reuse", "Logging", |d| {
        if bench {
            toggle(
                d,
                "reuse-measurements",
                "Reuse matching measurements",
                form.reuse_measurements,
                |f| f.reuse_measurements = !f.reuse_measurements,
            );
        }
        toggle(
            d,
            "advanced-logging",
            "GPU power and advanced logging",
            form.advanced_logging,
            |f| f.advanced_logging = !f.advanced_logging,
        );
        d.muted("Writes forge.log to the run folder. Review it before sharing.");
    });
}

fn summary(app: &App, d: &mut Doc) {
    let text_only = text_only(app);
    let form = app.form.for_run(app.has_multiple_gpus(), text_only);
    d.panel("Your profile", ui::LINE, |d| {
        let value = ui::fg(ui::FG);
        let model = app
            .selected_model()
            .map_or_else(|| "Not chosen".into(), |m| display_name(&m.name).to_owned());
        d.pair("Model", &model, value);
        d.pair("Goal", form.goal.label(), value);
        let vision = if text_only {
            "Unavailable · text only"
        } else if form.vision == Vision::Off {
            "Off · text only"
        } else {
            "Dynamic if supported"
        };
        d.pair("Vision", vision, value);
        let workload = workload_name(&form.workload).unwrap_or("Goal default");
        d.pair("Workload", workload, value);
        let depth = if form.mode == Mode::Instant {
            "Instant"
        } else if form.full {
            "Full"
        } else {
            "Quick"
        };
        d.pair("Depth", depth, value);
        let mode = form
            .pins
            .lines()
            .filter_map(|s| s.split_once('='))
            .rfind(|(k, _)| k.trim() == "gpu_topology")
            .map(|(_, v)| v.trim());
        let gpu = match (mode, gpu_device(&form.pins)) {
            (_, Some(id)) => app
                .report
                .as_ref()
                .and_then(|r| r.hardware["gpus"].get(id))
                .map_or_else(
                    || format!("GPU {id} only"),
                    |g| format!("GPU {id} · {}", crate::install::gpu_label(g)),
                ),
            (Some("single"), None) => "One card".into(),
            (Some("peer"), None) => "Peer".into(),
            (Some("split"), None) => "Split".into(),
            (Some("pool"), None) => "Pool".into(),
            (Some(other), None) => other.to_owned(),
            (None, None) => "Automatic".into(),
        };
        d.pair("GPU mode", &gpu, value);
        d.row(vec![ui::link(
            "summary-hardware",
            "View hardware",
            ui::act(|a| a.navigate(Page::Hardware)),
        )]);
        d.gap();
        match blocker(app) {
            Some(message) => d.warn(&message),
            None => d.styled("Ready to run", ui::bold(ui::GREEN)),
        }
        if form.advanced_logging {
            d.muted("Logging enabled");
        }
        if form.allow_lossy {
            d.warn("Lossy settings allowed. Quick may skip them. Pin a value to test it.");
        }
        if form.no_fit_prune {
            d.warn("Fit pruning disabled");
        }
        if form.pins.trim() != app.form.pins.trim() {
            d.muted(match form.isolate.as_str() {
                "gpu" => "One GPU vs peer temporarily uses Auto GPU mode.",
                "spec" => "Drafting on vs off temporarily uses automatic drafting.",
                _ => "Incompatible GPU settings are inactive for this hardware or goal.",
            });
        }
        if !app.install_ready() {
            d.button(
                "summary-settings",
                "Install settings",
                ui::act(App::open_install_settings),
            );
        }
        d.gap();
        actions(app, d, "summary");
        d.muted("Try Auto and Quick first. Your active profile stays unchanged.");
    });
}
