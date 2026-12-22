use super::*;

const TOPICS: &[(&str, &str)] = &[
    (
        "Getting started",
        "Select a .basalt pack in Optimize. Use Get packs for a download command or Choose folder for an existing collection. Rescan clears the current selection. Try Auto and Quick for your first run. In Settings → Optimize, enable Customize optimization or Expert settings for more controls. Forge saves a separate profile and leaves your active basalt_config.json unchanged.",
    ),
    (
        "Using a profile",
        "Open Profiles & runs, choose a completed run and copy its start command. Verify profile tries the saved settings on a local server. Check results stay on screen until you change runs. Stop other GPU workloads before testing.",
    ),
    (
        "Goals",
        "Auto checks reply speed and context. Single stream measures one conversation. Max context favors longer inputs. Multiple agents measures combined speed across requests. Multi-user shares memory among concurrent conversations. All three covers Single stream, Max context and Multiple agents.",
    ),
    (
        "Depth",
        "Instant estimates a profile without benchmarks. Quick tests a few promising configurations. Full explores more settings and repeats measurements. Preview plan shows the proposed Quick or Full search without benchmarking. A live run can take several minutes per trial.",
    ),
    (
        "Workloads",
        "Prefill processes the prompt. Decode generates the reply. For chat, time to first token matters. For many clients, throughput counts generated tokens across streams. Service targets count requests reaching the first token within 2 seconds and finishing within 10 seconds. Quality first ranks answer checks before speed.",
    ),
    (
        "Streams",
        "Parallel streams share memory. Multiple agents defaults to four streams and Multi-user to eight. Lower the count if conversations need more context. A minimum stream rate protects the slowest client. Context caps are in tokens, including room for the answer.",
    ),
    (
        "Memory",
        "VRAM holds model weights, working buffers and the KV cache. RAM can hold experts that do not fit on the GPU. Disk streaming can slow a run. Increasing a reserve leaves more space for other apps. Free memory changes between scans, so estimated context can vary. Use a preview for a model-specific plan.",
    ),
    (
        "GPU placement",
        "Auto prefers a single GPU when the model fits. Select One card to choose a specific visible GPU. Select One card again to let Forge choose. Peer uses another card for experts. Split distributes layers. Pool serves concurrent requests and needs Multiple agents or Multi-user. Extra transfers can outweigh the benefit. GPU placement controls model execution independently of the desktop display.",
    ),
    (
        "Comparison",
        "Choose Quick to compare GPU placement or drafting. Forge temporarily sets the option under test to Auto. Choose No comparison to restore your settings. Peer must beat one GPU by more than 3% in both load orders when one card fits. For a saved JSON profile, use Auto or Single stream with No comparison. Only open trusted profiles.",
    ),
    (
        "Vision and KV",
        "Dynamic lets supported profiles read images on demand. Off saves a text-only profile. Single-stream tests measure text. The KV cache stores attention data for previous tokens. Lower precision can save memory at a cost to accuracy. Start with Auto if unsure.",
    ),
    (
        "Quality checks",
        "Extended check tests service latency and eight text tasks, plus colors for vision profiles. For supported lossy settings it compares a temporary baseline. Review failures even if both profiles gave the same result. These prompts sample behavior and cannot guarantee accuracy on your data.",
    ),
    (
        "Search options",
        "Repetitions measure stability. Levels and factor overrides control the values tested. Morris screening estimates which settings matter. Confirm optimum checks nearby settings. Exhaustive sweeps can be expensive. Use a run limit and trial timeout to bound testing.",
    ),
    (
        "Pins and safety",
        "Pins fix one value per setting, for example kv=int8. Factor overrides list alternatives such as kv=fp16,int8. Avoid setting reserves both here and in Hardware & memory. Skipping fit pruning can cause out-of-memory failures. Lossy and experimental options can change output quality.",
    ),
    (
        "Confidence and cache",
        "The first batch can be slower before cached prompts are reused. Forge scores all fresh batches and excludes diagnostic replay. Persistent variation lowers confidence. Speculative decoding proposes several tokens at once. Code may run faster than prose when more proposals are accepted.",
    ),
    (
        "Logging and troubleshooting",
        "For memory errors, lower context or streams and close competing GPU workloads. For failed trials, check Hardware and the run error. Enable Advanced logging under Expert settings or in Settings, reproduce the problem, then open forge.log from the result. Check hardware, paths and model details before sharing. Matching measurement reuse can skip repeat work. Turn it off for a fresh test.",
    ),
];

fn matches_topic(title: &str, body: &str, query: &str) -> bool {
    let text = format!("{title} {body}").to_lowercase();
    query
        .split_whitespace()
        .all(|word| text.contains(&word.to_lowercase()))
}

fn detail(text: impl Into<SharedString>) -> Div {
    label(text, 13., SOFT)
        .w_full()
        .min_w_0()
        .line_height(px(20.))
}

fn multi_gpu_summary(gpus: &[serde_json::Value]) -> (String, String) {
    let mut summary = format!("{} GPUs detected", gpus.len());
    let total = gpus.iter().try_fold(0_u64, |sum, gpu| {
        sum.checked_add(gpu["vram_mib"].as_u64().filter(|&mib| mib > 0)?)
    });
    if let Some(mib) = total {
        summary.push_str(&format!(
            "   ·   {:.1} GiB combined VRAM",
            mib as f64 / 1024.
        ));
    }
    let names = gpus
        .iter()
        .map(|gpu| {
            let name = crate::install::gpu_label(gpu);
            name.trim().trim_start_matches("NVIDIA GeForce ").to_owned()
        })
        .collect::<Vec<_>>()
        .join(" + ");
    (summary, names)
}

impl Forge {
    pub fn open_guide(&mut self, topic: &str, w: &mut Window, cx: &mut Context<Self>) {
        self.s.guide_search = topic.to_owned();
        self.set_input("guide-search", topic, cx);
        self.navigate(Page::Guide, w, cx);
    }

    pub fn leave_guide(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let previous = self.s.guide_return.unwrap_or(Page::Optimize);
        let back = if previous == Page::Run && self.s.active_run.is_none() {
            Page::Runs
        } else {
            previous
        };
        self.navigate(back, w, cx);
    }

    pub(super) fn guide_link(
        &self,
        cx: &Context<Self>,
        id: &'static str,
        topic: &'static str,
    ) -> Stateful<Div> {
        action(
            cx,
            SharedString::from(format!("help-{id}")),
            label("Help", 12., SECOND).px(px(6.)).py(px(4.)),
            move |ui, w, cx| ui.open_guide(topic, w, cx),
        )
    }

    pub fn guide_page(&self, width: Pixels, cx: &Context<Self>) -> Div {
        let header = self.page_header(
            "Guide & info",
            "Search offline. Press F1 to open this guide or return to your work.".into(),
            Some(
                action(cx, "guide-back", secondary_button("Back"), |ui, w, cx| {
                    ui.leave_guide(w, cx)
                })
                .into_any_element(),
            ),
        );
        let query = self.s.guide_search.trim();
        let mut list = col().w_full().gap(px(12.));
        let mut found = false;
        let mut topics = TOPICS
            .iter()
            .filter(|(title, body)| matches_topic(title, body, query))
            .collect::<Vec<_>>();
        topics.sort_by_key(|(title, _)| !title.to_lowercase().starts_with(&query.to_lowercase()));
        for &(title, body) in topics {
            found = true;
            list = list.child(panel().child(section_title(title, "")).child(detail(body)));
        }
        if !found {
            list = list.child(detail(
                "No matching topics. Try a shorter phrase or clear the search.",
            ));
        }
        col()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .child(
                col()
                    .flex_none()
                    .px(crate::app::content_padding(width))
                    .pt(px(20.))
                    .child(header)
                    .child(
                        row()
                            .gap(px(8.))
                            .child(div().flex_1().min_w_0().child(self.field("guide-search")))
                            .child(action(
                                cx,
                                "guide-clear",
                                secondary_button("All topics"),
                                |ui, _, cx| {
                                    ui.s.guide_search.clear();
                                    ui.set_input("guide-search", "", cx);
                                },
                            )),
                    ),
            )
            .child(self.page_scroll("guide-scroll", width, list))
    }

    pub fn hardware_page(&self, width: Pixels, cx: &Context<Self>) -> Div {
        let busy = self.s.validating
            || self.s.active_run.is_some()
            || self.s.verify.as_ref().is_some_and(|v| v.running);
        let scan = if busy {
            disabled_button(if self.s.validating {
                "Scanning…"
            } else {
                "Run in progress"
            })
            .into_any_element()
        } else {
            action(
                cx,
                "hardware-scan",
                secondary_button("Rescan"),
                |ui, _, cx| ui.validate_install(cx),
            )
            .into_any_element()
        };
        let mut page = col().gap(px(12.)).w_full().child(self.page_header(
            "Hardware",
            "Snapshot from the last Basalt install check. Rescan to refresh.".into(),
            Some(scan),
        ));
        if let Some(report) = &self.s.report {
            let hw = &report.hardware;
            let gpus = hw["gpus"].as_array().map(Vec::as_slice).unwrap_or_default();
            for (i, gpu) in gpus.iter().enumerate() {
                let name = crate::install::gpu_label(gpu);
                let mut card = panel().child(section_title(format!("GPU {i}   {name}"), ""));
                if let Some(total) = gpu["vram_mib"].as_u64().filter(|n| *n != 0) {
                    let free = gpu["free_vram_mib"].as_u64().filter(|&f| f <= total);
                    let info = free
                        .map(|n| format!("   ·   {:.1} GiB free at scan", n as f64 / 1024.))
                        .unwrap_or_default();
                    card = card.child(detail(format!(
                        "{:.1} GiB VRAM{info}",
                        total as f64 / 1024.
                    )));
                    if let Some(free) = free {
                        card = card.child(
                            div().w_full().h(px(5.)).bg(rgb(WELL)).child(
                                div()
                                    .bg(rgb(ACCENT))
                                    .h_full()
                                    .w(relative(1. - free as f32 / total as f32)),
                            ),
                        );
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
                card = card.child(specs);
                page = page.child(card);
            }
            let mut system = panel().child(
                row()
                    .w_full()
                    .child(section_title("System", "").flex_1())
                    .child(self.guide_link(cx, "system", "Memory")),
            );
            if let Some(cpu) = hw["cpu"]["name"]
                .as_str()
                .or_else(|| hw["cpu_name"].as_str())
            {
                system = system.child(detail(format!("CPU   {cpu}")));
            }
            if report.ram_total_mib > 0 {
                system = system.child(detail(format!(
                    "RAM   {:.1} GiB total   ·   {:.1} GiB available",
                    report.ram_total_mib as f64 / 1024.,
                    report.ram_available_mib as f64 / 1024.
                )));
            }
            for (name, value) in [
                ("Basalt", Some(report.engine_version.as_str())),
                ("Driver", hw["driver"]["name"].as_str()),
                ("CUDA", hw["driver"]["cuda"].as_str()),
            ] {
                if let Some(value) = value.filter(|s| !s.is_empty()) {
                    system = system.child(detail(format!("{name}   {value}")));
                }
            }
            page = page.child(system);
            if gpus.len() > 1 {
                let mut placement = panel().child(
                    row()
                        .w_full()
                        .child(section_title("Multiple GPUs", "").flex_1())
                        .child(self.guide_link(cx, "placement", "GPU placement")),
                );
                let (summary, names) = multi_gpu_summary(gpus);
                placement = placement
                    .child(detail(summary).text_color(rgb(GREEN)))
                    .child(detail(names));
                if let Some(supported) = hw["uniform_peer_reads"].as_bool() {
                    placement = placement.child(if supported {
                        detail("Direct P2P reads supported").text_color(rgb(GREEN))
                    } else {
                        detail("Direct P2P reads unavailable").text_color(rgb(AMBER))
                    });
                } else if let Some(reads) = hw["peer_reads"].as_array().filter(|v| !v.is_empty()) {
                    placement = placement
                        .child(detail("Direct P2P reads reported by NVIDIA"))
                        .children(
                            reads
                                .iter()
                                .filter_map(|v| v.as_str())
                                .map(|s| detail(s.to_owned())),
                        );
                } else {
                    placement = placement.child(detail("Direct P2P read support unknown"));
                }
                page = page.child(placement.child(detail(
                    "Basalt can use multiple GPUs without direct P2P reads. Use Preview plan to check placement for your model and settings.",
                )));
            }
            page = page.child(
                panel()
                    .child(section_title("Compatibility", ""))
                    .child(super::check_rows(report)),
            );
        }
        if let Some(error) = &self.s.install_error {
            page = page.child(label(error.clone(), 13., RED).w_full());
        }
        if let Some(result) = &self.s.result {
            let probe = &result.probe;
            let lines = super::result::hardware_lines(probe);
            let modes = probe["valid_modes"]
                .as_array()
                .or_else(|| result.outcome["valid_modes"].as_array())
                .filter(|m| !m.is_empty());
            if !lines.is_empty() || modes.is_some() {
                let mut snapshot = panel()
                    .child(section_title(
                        "Last opened run",
                        "Recorded when the run started. Hardware and free memory may have changed.",
                    ))
                    .children(lines.into_iter().map(detail));
                if let Some(record) = &result.record {
                    snapshot = snapshot.child(detail(format!(
                        "{}   ·   {}",
                        record.model_name, record.created
                    )));
                }
                for (field, title) in [
                    ("resident_context", "Resident estimate"),
                    ("startup_context", "Startup estimate"),
                ] {
                    if let Some(n) = [&result.outcome, &result.summary]
                        .into_iter()
                        .find_map(|v| v["recommendation"][field].as_u64())
                    {
                        snapshot = snapshot.child(detail(format!("{title}   {n} tokens")));
                    }
                }
                let memory = &probe["gpu_plan"]["memory"];
                if let (Some(total), Some(host)) = (
                    memory["experts"]["total"].as_u64(),
                    memory["host"]["experts"].as_u64(),
                ) {
                    snapshot = snapshot.child(detail(format!(
                        "Planned expert placement   {host} of {total} experts in host memory"
                    )));
                }
                if let Some(modes) = modes {
                    snapshot = snapshot.child(detail(format!(
                        "Additional placements   {}",
                        modes
                            .iter()
                            .filter_map(|m| m.as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    )));
                }
                page = page.child(snapshot);
            }
        }
        page = page.child(action(
            cx,
            "hardware-settings",
            secondary_button("Install settings"),
            |ui, w, cx| ui.open_install_settings(w, cx),
        ));
        self.page_scroll("hardware-scroll", width, page)
    }
}

#[cfg(test)]
mod tests {
    use super::{TOPICS, matches_topic, multi_gpu_summary};
    #[test]
    fn multi_gpu_summary_requires_all_memory_sizes() {
        let mut gpus = [
            serde_json::json!({"name":"NVIDIA GeForce RTX 5090","vram_mib":32768}),
            serde_json::json!({"name":"NVIDIA GeForce RTX 5060 Ti","vram_mib":8192}),
        ];
        let (summary, names) = multi_gpu_summary(&gpus);
        assert_eq!(summary, "2 GPUs detected   ·   40.0 GiB combined VRAM");
        assert_eq!(names, "RTX 5090 + RTX 5060 Ti");
        gpus[1]["vram_mib"] = 0.into();
        assert_eq!(multi_gpu_summary(&gpus).0, "2 GPUs detected");
    }

    #[test]
    fn guide_search_supports_words_from_titles_and_body() {
        assert!(matches_topic("GPU placement", "Choose a peer", "PEER  gpu"));
        assert!(!matches_topic("Memory", "VRAM", "VRAM speed"));
        for key in [
            "Goals",
            "Depth",
            "Memory",
            "Workloads",
            "Streams",
            "Vision",
            "Comparison",
            "Search options",
            "Pins",
            "Logging",
            "GPU placement",
        ] {
            assert!(
                TOPICS.iter().any(|(title, _)| title.starts_with(key)),
                "{key}"
            );
        }
    }
}
