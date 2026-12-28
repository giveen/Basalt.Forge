use std::path::Path;

use serde_json::Value;

use crate::app::{App, HardwareTab, Page};
use crate::install::{InstallReport, gpu_label, peer_description};
use crate::ui::{self, AMBER, Doc, GREEN, Item, MUTED, RED};

use super::*;

include!(concat!(env!("OUT_DIR"), "/gpu.rs"));
include!(concat!(env!("OUT_DIR"), "/info.rs"));

fn gpus(hw: &Value) -> &[Value] {
    hw["gpus"].as_array().map(Vec::as_slice).unwrap_or_default()
}

pub fn view(app: &App, d: &mut Doc) {
    let multi = app
        .report
        .as_ref()
        .is_some_and(|r| gpus(&r.hardware).len() >= 3);
    let tab = if app.hw_tab == HardwareTab::MultiGpu && !multi {
        HardwareTab::Overview
    } else {
        app.hw_tab
    };
    let last = tab == HardwareTab::LastRun;
    let subtitle = if last {
        "Saved when the run started. Current hardware and free memory may differ."
    } else {
        "Snapshot from the last install check. Rescan to refresh."
    };
    let busy = app.active_run.is_some() || app.verify.is_some();
    let mut row = Vec::new();
    if app.validating {
        row.push(Item::Disabled("Scanning…".into()));
    } else if busy {
        row.push(Item::Disabled("Run in progress".into()));
    } else {
        row.push(ui::primary(
            "hw-scan",
            "Rescan",
            ui::act(App::validate_install),
        ));
    }
    row.push(ui::button(
        "hw-settings",
        "Install settings",
        ui::act(App::open_install_settings),
    ));
    if last {
        row.push(ui::button(
            "hw-runs",
            "Profiles & runs",
            ui::act(|a| a.navigate(Page::Runs)),
        ));
    }
    d.header("Hardware", subtitle, row);
    if !last && let Some(report) = &app.report {
        let (status, hex) = compatibility_status(report);
        d.styled(&format!("● {status}"), ui::fg(hex));
    }
    d.gap();
    let mut tabs = vec![(HardwareTab::Overview, "Overview")];
    if multi {
        tabs.push((HardwareTab::MultiGpu, "Multi-GPU"));
    }
    tabs.extend([
        (HardwareTab::Compatibility, "Compatibility"),
        (HardwareTab::LastRun, "Last opened run"),
    ]);
    d.row(
        tabs.into_iter()
            .map(|(id, name)| {
                ui::tab(
                    format!("hwtab:{name}"),
                    name,
                    id == tab,
                    ui::act(move |a| a.hw_tab = id),
                )
            })
            .collect(),
    );
    d.gap();
    if last {
        return last_run(app, d);
    }
    let Some(report) = &app.report else {
        d.muted(if app.validating {
            "Checking hardware and compatibility…"
        } else {
            "Rescan or open Install settings to check your hardware."
        });
        return;
    };
    match tab {
        HardwareTab::Compatibility => d.panel("Compatibility", ui::LINE, |d| check_list(d, report)),
        HardwareTab::MultiGpu => multi_gpu(app, report, d),
        _ => overview(app, report, d),
    }
}

fn gpu_card(app: &App, index: usize, gpu: &Value, d: &mut Doc) {
    d.panel(
        &format!("GPU {index} · {}", gpu_label(gpu)),
        ui::LINE,
        |d| {
            let (memory, used) = memory_cells(gpu);
            d.pair("Memory free", &memory, ui::fg(ui::FG));
            if crate::install::unified_gpu(gpu) {
                d.muted("CPU and GPU share system RAM.");
            } else if let (Some(total), Some(free)) = (gpu["vram_mib"].as_u64(), free_mib(gpu)) {
                let fraction = (total - free) as f64 / total as f64;
                d.bar("VRAM used", &used, fraction, ui::ACCENT);
            }
            if let Some(arch) = gpu["arch"].as_str() {
                d.pair("Architecture", arch, ui::fg(ui::SECOND));
            }
            if let Some(max) = gpu["pcie_max"].as_str() {
                d.pair("PCIe max", max, ui::fg(ui::SECOND));
            }
            if let Some(current) = gpu["pcie"].as_str() {
                d.pair("PCIe", current, ui::fg(ui::SECOND));
            }
            let _ = app;
        },
    );
}

fn overview(app: &App, report: &InstallReport, d: &mut Doc) {
    let hw = &report.hardware;
    let cards = gpus(hw);
    if cards.is_empty() {
        d.warn("No GPU information was reported.");
    } else {
        d.styled(&multi_gpu_summary(cards), ui::bold(ui::FG));
        d.muted("Combined VRAM is the sum across cards. Usable capacity depends on the model and placement.");
    }
    if cards.len() > 4 {
        let widths = [20u16, 20, 7, 18];
        let head = d.table_line(
            &widths,
            &["GPU", "Free / total", "Used", "PCIe at scan"].map(String::from),
        );
        d.styled(&head, ui::bold(ui::MUTED));
        for (i, gpu) in cards.iter().enumerate() {
            let (memory, used) = memory_cells(gpu);
            let open = app.expanded.contains(&i);
            let cells = [
                format!("{} {i} · {}", if open { "▾" } else { "▸" }, gpu_label(gpu)),
                memory,
                used,
                link(gpu).to_owned(),
            ];
            let line = d.table_line(&widths, &cells);
            d.choice(
                format!("gpu:{i}"),
                &line,
                ui::fg(ui::FG),
                ui::act(move |a| {
                    if !a.expanded.remove(&i) {
                        a.expanded.insert(i);
                    }
                }),
            );
            if open {
                gpu_card(app, i, gpu, d);
            }
        }
    } else {
        for (i, gpu) in cards.iter().enumerate() {
            gpu_card(app, i, gpu, d);
        }
    }
    if cards.len() >= 3 {
        d.button(
            "multi-details",
            "Multi-GPU details ›",
            ui::act(|a| a.hw_tab = HardwareTab::MultiGpu),
        );
    }
    if cards.len() == 2 {
        d.gap();
        d.panel("GPU placement", ui::LINE, |d| {
            placement_preview(app, d);
            if let Some(supported) = hw["uniform_peer_reads"].as_bool() {
                d.text(if supported { "Direct P2P reads supported" } else { "Direct P2P reads unavailable" });
            } else if let Some(reads) = hw["peer_reads"].as_array().filter(|v| !v.is_empty()) {
                d.text("Direct P2P reads reported by NVIDIA");
                for read in reads {
                    let text = read.as_str().map_or_else(|| read.to_string(), str::to_owned);
                    d.muted(&text);
                }
            } else {
                d.text("Direct P2P read support unknown");
            }
            d.muted("Direct peer reads are optional. Preview a plan to check which GPUs your model can use.");
        });
    }
    d.gap();
    d.panel("System", ui::LINE, |d| {
        let value = ui::fg(ui::FG);
        let cpu = hw["cpu"]["name"]
            .as_str()
            .or_else(|| hw["cpu"].as_str())
            .or_else(|| hw["cpu_name"].as_str());
        if let Some(cpu) = cpu {
            d.pair("CPU", cpu, value);
        }
        if report.ram_total_mib > 0 {
            d.pair(
                "RAM",
                &format!(
                    "{:.1} GiB total   ·   {:.1} GiB available",
                    report.ram_total_mib as f64 / 1024.,
                    report.ram_available_mib as f64 / 1024.
                ),
                value,
            );
        }
        let text = |v: &Value| {
            v.as_str()
                .map(str::to_owned)
                .or_else(|| v.as_u64().map(|n| n.to_string()))
        };
        for (name, found) in [
            ("Basalt", Some(report.engine_version.clone())),
            (
                "Driver",
                text(&hw["driver"]["name"]).or_else(|| text(&hw["driver"])),
            ),
            (
                "CUDA",
                text(&hw["driver"]["cuda"]).or_else(|| text(&hw["cuda"])),
            ),
        ] {
            if let Some(found) = found.filter(|s| !s.is_empty()) {
                d.pair(name, &found, value);
            }
        }
    });
}

fn placement_preview(app: &App, d: &mut Doc) {
    if let Some((path, support)) = &app.placement {
        let name = Path::new(path)
            .file_name()
            .map(|v| v.to_string_lossy().into_owned())
            .unwrap_or_default();
        d.styled(&format!("Basalt preview · {name}"), ui::fg(ui::FG));
        for (mode, title) in [("peer", "Peer"), ("split", "Split")] {
            let (state, hex) = match support[mode].as_bool() {
                Some(true) => ("supported", GREEN),
                Some(false) => ("unavailable", AMBER),
                None => ("unknown", ui::SOFT),
            };
            d.styled(&format!("{title} · {state}"), ui::fg(hex));
        }
    } else {
        d.muted("Preview a plan in Optimize with automatic GPU selection to check Peer and Split for that model.");
    }
}

fn multi_gpu(app: &App, report: &InstallReport, d: &mut Doc) {
    let hw = &report.hardware;
    let cards = gpus(hw);
    d.styled(&multi_gpu_summary(cards), ui::bold(ui::FG));
    d.panel("GPU placement", ui::LINE, |d| placement_preview(app, d));
    d.gap();
    d.panel("Direct P2P reads", ui::LINE, |d| {
        d.muted("Rows read from columns. A dash marks the same card or an unreported pair.");
        let matrix = &hw["peer_matrix"];
        if !matrix.as_array().is_some_and(|rows| !rows.is_empty()) {
            d.muted("Direct P2P read support unknown");
            return;
        }
        let count = cards.len();
        // Wide matrices are split so no column is cut off.
        let per = ((d.width.saturating_sub(7)) / 8).max(1) as usize;
        let mut legend = std::collections::BTreeSet::new();
        for start in (0..count).step_by(per) {
            let end = (start + per).min(count);
            let head: String = (start..end)
                .map(|j| format!("{:<8}", format!("GPU {j}")))
                .collect();
            d.styled(&format!("       {head}"), ui::bold(ui::MUTED));
            for i in 0..count {
                let mut line = format!("{:<7}", format!("GPU {i}"));
                for j in start..end {
                    let text = match matrix[i][j].as_str() {
                        Some(code) if i != j => match peer_description(code) {
                            Some(about) => {
                                legend.insert(format!("{code} = {about}"));
                                code.to_owned()
                            }
                            None => "—".into(),
                        },
                        _ => "—".into(),
                    };
                    line.push_str(&format!("{text:<8}"));
                }
                d.styled(&line, ui::fg(ui::FG));
            }
        }
        for entry in legend {
            d.muted(&entry);
        }
    });
    d.gap();
    d.panel("PCIe links", ui::LINE, |d| {
        let widths = [28u16, 18, 18];
        let head = d.table_line(
            &widths,
            &["GPU and PCI address", "PCIe at scan", "PCIe max"].map(String::from),
        );
        d.styled(&head, ui::bold(ui::MUTED));
        for (i, gpu) in cards.iter().enumerate() {
            let address = gpu["pci_bus_id"]
                .as_str()
                .or_else(|| gpu["bus_id"].as_str())
                .or_else(|| gpu["pci"].as_str())
                .unwrap_or("");
            let cells = [
                format!("{i} · {} {address}", gpu_label(gpu)),
                link(gpu).to_owned(),
                gpu["pcie_max"].as_str().unwrap_or("—").to_owned(),
            ];
            let line = d.table_line(&widths, &cells);
            d.styled(&line, ui::fg(ui::FG));
        }
    });
}

/// The hardware snapshot stored with the opened result.
pub fn last_run(app: &App, d: &mut Doc) {
    if let Some(result) = &app.result {
        let probe = &result.probe;
        let lines = crate::pages::result::hardware_lines(probe);
        let modes = probe["valid_modes"]
            .as_array()
            .or_else(|| result.outcome["valid_modes"].as_array());
        let capacity = result.outcome["memory_context"]["tokens"].as_u64();
        if !lines.is_empty() || modes.is_some() || capacity.is_some() {
            let heading = result.record.as_ref().map_or_else(String::new, |r| {
                format!(
                    "{}   ·   {}",
                    r.model_name,
                    crate::pages::runs::short_time(&r.created)
                )
            });
            d.panel("PC used for this run", ui::LINE, |d| {
                if !heading.is_empty() {
                    d.muted(&heading);
                }
                for line in &lines {
                    d.text(line);
                }
                let number = crate::settings::grouped_number;
                if let Some(tokens) = capacity {
                    d.text(&format!(
                        "Estimated without SSD spill   {} tokens",
                        number(tokens)
                    ));
                }
                for (field, title) in [
                    ("resident_context", "Resident estimate"),
                    ("startup_context", "Startup estimate"),
                ] {
                    if let Some(n) = [&result.outcome, &result.summary]
                        .into_iter()
                        .find_map(|v| v["recommendation"][field].as_u64())
                    {
                        d.text(&format!("{title}   {} tokens", number(n)));
                    }
                }
                let memory = &probe["gpu_plan"]["memory"];
                if let Some(total) = memory["experts"]["total"]
                    .as_u64()
                    .filter(|total| *total > 0)
                {
                    let host = memory["host"]["experts"].as_u64().unwrap_or(0);
                    d.text(&format!(
                        "Planned expert placement   {host} of {total} experts in host memory"
                    ));
                }
                if let Some(modes) = modes {
                    let names: Vec<String> = modes
                        .iter()
                        .map(|m| m.as_str().map_or_else(|| m.to_string(), str::to_owned))
                        .collect();
                    d.text(&format!("Additional placements   {}", names.join(", ")));
                }
            });
            return;
        }
    }
    d.panel("Run snapshot", ui::LINE, |d| {
        d.muted("Open a benchmark or plan with hardware details in Profiles & runs to see its snapshot.");
    });
}
