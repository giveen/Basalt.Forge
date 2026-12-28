use super::*;
use crate::install::{gpu_label, peer_description};
use serde_json::Value;

pub(super) fn multi_gpu_summary(gpus: &[serde_json::Value]) -> String {
    let mut summary = format!("{} GPUs detected", gpus.len());
    if gpus.iter().any(crate::install::unified_gpu) {
        return format!("{summary} · Includes shared system memory");
    }
    let total = gpus.iter().try_fold(0_u64, |sum, gpu| {
        sum.checked_add(gpu["vram_mib"].as_u64().filter(|&mib| mib > 0)?)
    });
    if let Some(mib) = total {
        summary.push_str(&format!(
            "   ·   {:.1} GiB combined VRAM",
            mib as f64 / 1024.
        ));
    }
    if let Some(free) = gpus
        .iter()
        .try_fold(0_u64, |sum, gpu| sum.checked_add(free_mib(gpu)?))
    {
        summary.push_str(&format!("   ·   {:.1} GiB free", free as f64 / 1024.));
    }
    summary
}

fn free_mib(gpu: &Value) -> Option<u64> {
    let total = gpu["vram_mib"].as_u64()?;
    gpu["free_vram_mib"]
        .as_u64()
        .filter(|f| total > 0 && *f <= total)
}

fn gpu_card(i: usize, gpu: &Value, compact: bool) -> Div {
    let name = crate::install::gpu_label(gpu);
    let mut card = panel()
        .p(px(if compact { 10. } else { 14. }))
        .gap(px(if compact { 5. } else { 9. }))
        .child(
            row()
                .gap(px(8.))
                .w_full()
                .child(status_badge(format!("GPU {i}"), SECOND))
                .child(
                    label(name, 14., FG)
                        .font_family("BasaltSemibold")
                        .min_w_0()
                        .flex_1(),
                ),
        );
    if crate::install::unified_gpu(gpu) {
        card = card.child(label("CPU and GPU share system RAM", 13., SOFT));
    } else if let Some(total) = gpu["vram_mib"].as_u64().filter(|n| *n != 0) {
        let free = free_mib(gpu);
        let total_gib = total as f64 / 1024.;
        if let Some(free) = free {
            let used = (total - free) as f32 / total as f32;
            card = card
                .child(
                    row()
                        .w_full()
                        .gap(px(8.))
                        .child(
                            label(
                                format!(
                                    "{:.1} GiB free of {total_gib:.1} GiB VRAM",
                                    free as f64 / 1024.
                                ),
                                13.,
                                SOFT,
                            )
                            .flex_1(),
                        )
                        .child(label(format!("{:.0}% used", used * 100.), 12., MUTED)),
                )
                .child(
                    div()
                        .w_full()
                        .h(px(5.))
                        .bg(rgb(WELL))
                        .child(div().bg(rgb(ACCENT)).h_full().w(relative(used))),
                );
        } else {
            card = card.child(label(format!("{total_gib:.1} GiB VRAM"), 13., SOFT));
        }
    }
    let mut specs = row().flex_wrap().gap(px(6.));
    if let Some(arch) = gpu["arch"].as_str().filter(|a| !a.is_empty()) {
        specs = specs.child(spec_badge(format!("Architecture {arch}")));
    }
    if let Some(link) = gpu["pcie_max"].as_str() {
        specs = specs.child(spec_badge(format!("PCIe max {link}")));
    }
    if let Some(link) = gpu["pcie"].as_str() {
        specs = specs.child(spec_badge(format!("PCIe {link}")));
    }
    card.child(specs)
}

fn columns(count: usize, width: Pixels) -> usize {
    match count {
        0 | 1 => 1,
        2 if crate::app::window_is_narrow(width) => 1,
        2..=4 if width < px(900.) => 1,
        2..=4 => 2,
        _ => 0, // Table
    }
}

pub(super) fn gpu_overview(
    gpus: &[Value],
    width: Pixels,
    expanded: Option<usize>,
    cx: &Context<Forge>,
) -> Div {
    let n = columns(gpus.len(), width);
    if n == 0 {
        return gpu_table(gpus, expanded, cx);
    }
    let compact = gpus.len() > 2;
    let mut grid = col().w_full().gap(px(10.));
    for (group, cards) in gpus.chunks(n).enumerate() {
        let mut pair = row().items_start().w_full().gap(px(10.));
        for (slot, gpu) in cards.iter().enumerate() {
            pair = pair.child(gpu_card(group * n + slot, gpu, compact).flex_1().min_w_0());
        }
        if cards.len() < n {
            pair = pair.child(div().flex_1());
        }
        grid = grid.child(pair);
    }
    grid
}

fn scroll_table(id: &'static str, min_width: f32, content: Div) -> Div {
    div().w_full().min_w_0().child(
        col()
            .id(id)
            .w_full()
            .overflow_x_scroll()
            .child(div().w_full().min_w(px(min_width)).child(content)),
    )
}

fn link(gpu: &Value) -> &str {
    gpu["pcie"]
        .as_str()
        .unwrap_or("—")
        .trim_end_matches(" at scan")
}

fn memory_cells(gpu: &Value) -> (String, String) {
    let Some(total) = gpu["vram_mib"].as_u64().filter(|n| *n > 0) else {
        return ("—".into(), "—".into());
    };
    let gib = total as f64 / 1024.;
    match free_mib(gpu) {
        Some(free) => (
            format!("{:.1} / {gib:.1} GiB", free as f64 / 1024.),
            format!("{:.0}%", (total - free) as f64 * 100. / total as f64),
        ),
        None => (format!("— / {gib:.1} GiB"), "—".into()),
    }
}

fn gpu_table(gpus: &[Value], expanded: Option<usize>, cx: &Context<Forge>) -> Div {
    let columns = |name: &str, memory: &str, speed: &str, usage: &str, color| {
        row()
            .flex_1()
            .min_w_0()
            .gap(px(8.))
            .child(
                label(name.to_owned(), 13., color)
                    .flex_1()
                    .min_w_0()
                    .truncate(),
            )
            .child(label(memory.to_owned(), 13., color).w(px(155.)))
            .child(label(speed.to_owned(), 13., color).w(px(119.)))
            .child(label(usage.to_owned(), 13., color).w(px(84.)).text_right())
    };
    let mut table = col().w_full().child(
        row()
            .w_full()
            .px(px(8.))
            .pb(px(6.))
            .child(label("GPU", 12., MUTED).w(px(72.)))
            .child(columns(
                "Model",
                "Free / total VRAM",
                "PCIe at scan",
                "VRAM used",
                SOFT,
            )),
    );
    for (i, gpu) in gpus.iter().enumerate() {
        let open = expanded == Some(i);
        let (memory, usage) = memory_cells(gpu);
        let line = row()
            .w_full()
            .px(px(8.))
            .py(px(8.))
            .border_t_1()
            .border_color(rgba(DIVIDER))
            .hover(|d| d.bg(rgb(HOVER)))
            .child(
                row()
                    .w(px(72.))
                    .gap(px(9.))
                    .child(icon(if open { "down" } else { "chevron" }).size(px(13.)))
                    .child(mono(i.to_string(), 12., SECOND)),
            )
            .child(columns(
                gpu["name"].as_str().unwrap_or("Unknown"),
                &memory,
                link(gpu),
                &usage,
                FG,
            ));
        table = table.child(action(cx, ("gpu-row", i), line, move |ui, _, _| {
            ui.s.expanded_gpu = (!open).then_some(i)
        }));
        if open {
            table = table.child(gpu_card(i, gpu, true).bg(rgb(WELL)).mb(px(6.)));
        }
    }
    panel()
        .p(px(12.))
        .child(scroll_table("gpu-table", 620., table))
}

fn peer_grid(hw: &Value, count: usize) -> Div {
    let matrix = &hw["peer_matrix"];
    let mut card = panel().gap(px(8.)).child(section_title("Direct P2P reads", "Rows read from columns. A dash marks the same GPU and ? means the driver did not report a result."));
    if !matrix.as_array().is_some_and(|rows| {
        rows.iter().any(|r| {
            r.as_array()
                .is_some_and(|cells| cells.iter().any(Value::is_string))
        })
    }) {
        return panel().child(section_title(
            "Direct P2P reads",
            "No pair data was reported by NVIDIA.",
        ));
    }
    let cell = |text: String, color| {
        mono(text, 12., color)
            .flex_1()
            .min_w_0()
            .text_center()
            .py(px(3.))
    };
    let mut grid = col().gap(px(2.)).w_full().child(
        row()
            .w_full()
            .child(div().w(px(68.)))
            .children((0..count).map(|i| cell(format!("GPU {i}"), SOFT))),
    );
    let mut legend = std::collections::BTreeSet::new();
    for i in 0..count {
        let mut line = row()
            .w_full()
            .bg(rgb(WELL))
            .child(mono(format!("GPU {i}"), 12., SOFT).pl(px(6.)).w(px(68.)));
        for j in 0..count {
            let (text, color) = if i == j {
                ("—", MUTED)
            } else if let Some(code) = matrix[i][j].as_str()
                && let Some(description) = peer_description(code)
            {
                legend.insert(format!("{code} = {description}"));
                (code, if code == "OK" { GREEN } else { AMBER })
            } else {
                ("?", SOFT)
            };
            line = line.child(cell(text.to_owned(), color));
        }
        grid = grid.child(line);
    }
    card = card.child(scroll_table(
        "gpu-peer-grid",
        68. + count as f32 * 60.,
        grid,
    ));
    card.child(
        label(
            legend.into_iter().collect::<Vec<_>>().join("   ·   "),
            12.,
            SOFT,
        )
        .w_full(),
    )
}

impl Forge {
    pub(super) fn multi_gpu_page(&self, hw: &Value, cx: &Context<Self>) -> Div {
        let gpus = hw["gpus"].as_array().map(Vec::as_slice).unwrap_or_default();
        let mut placement = panel().gap(px(6.)).child(row().w_full()
            .child(section_title(multi_gpu_summary(gpus), "Combined VRAM is the sum across cards. Usable capacity depends on the model and placement.").flex_1())
            .child(self.guide_link(cx,"multi-gpu","GPU placement")));
        if let Some((path, support)) = &self.s.placement
            && path == &self.s.settings.model_path
        {
            let name = std::path::Path::new(path)
                .file_name()
                .unwrap_or_default()
                .to_string_lossy();
            placement =
                placement.child(label(format!("Basalt preview · {name}"), 13., FG).w_full());
            let mut modes = row().gap(px(8.)).flex_wrap();
            for (mode, title) in [("peer", "Peer"), ("split", "Split")] {
                let (state, color) = match support[mode].as_bool() {
                    Some(true) => ("supported", GREEN),
                    Some(false) => ("unavailable", AMBER),
                    None => ("unknown", SOFT),
                };
                modes = modes.child(status_badge(format!("{title} · {state}"), color));
            }
            placement = placement.child(modes);
        } else {
            placement = placement.child(label("Preview a plan in Optimize with automatic GPU selection to check Peer and Split for that model.",13.,SOFT).w_full());
        }
        let cells = |first: String, current: &str, max: &str, color| {
            row()
                .w_full()
                .gap(px(10.))
                .py(px(4.))
                .child(label(first, 13., color).flex_1().min_w_0())
                .child(label(current.to_owned(), 13., color).w(px(126.)))
                .child(label(max.to_owned(), 13., color).w(px(126.)))
        };
        let mut links = col().w_full().child(cells(
            "GPU and PCI address".into(),
            "PCIe at scan",
            "PCIe max",
            SOFT,
        ));
        for (i, gpu) in gpus.iter().enumerate() {
            links = links.child(cells(
                format!("{i}   ·   {}", gpu_label(gpu)),
                link(gpu),
                gpu["pcie_max"].as_str().unwrap_or("—"),
                FG,
            ));
        }
        col()
            .w_full()
            .gap(px(10.))
            .child(placement)
            .child(peer_grid(hw, gpus.len()))
            .child(
                panel()
                    .p(px(12.))
                    .child(scroll_table("gpu-links", 540., links)),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{columns, memory_cells, multi_gpu_summary};
    use gpui::px;
    use serde_json::json;

    #[test]
    fn switch_to_a_table_after_four_cards() {
        assert_eq!(columns(1, px(1280.)), 1);
        for n in 2..=4 {
            assert_eq!(columns(n, px(1280.)), 2);
            assert_eq!(columns(n, px(800.)), 1);
        }
        for n in [5, 6, 8, 16] {
            assert_eq!(columns(n, px(1280.)), 0);
        }
    }

    #[test]
    fn sum_free_memory_only_when_all_readings_are_valid() {
        let mut cards = vec![json!({"vram_mib":8192,"free_vram_mib":6144}); 6];
        assert_eq!(
            multi_gpu_summary(&cards),
            "6 GPUs detected   ·   48.0 GiB combined VRAM   ·   36.0 GiB free"
        );
        assert_eq!(
            memory_cells(&cards[0]),
            ("6.0 / 8.0 GiB".into(), "25%".into())
        );
        cards[3]["free_vram_mib"] = 9000.into();
        assert!(!multi_gpu_summary(&cards).contains("free"));
        assert_eq!(memory_cells(&cards[3]).1, "—");
        cards[3]["free_vram_mib"] = 0.into();
        assert_eq!(memory_cells(&cards[3]).1, "100%");
    }
}
