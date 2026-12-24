use super::gpu::{gpu_overview, multi_gpu_summary};
use super::*;
use crate::install::InstallReport;
use crate::state::HardwareTab;

fn detail(text: impl Into<SharedString>) -> Div {
    label(text, 13., SOFT)
        .w_full()
        .min_w_0()
        .line_height(px(20.))
}

fn compatibility_status(report: &InstallReport) -> (String, u32) {
    let (passed, warnings, failures) = report.check_counts();
    if failures > 0 || !report.valid || !report.errors.is_empty() {
        ("Checks need attention".into(), RED)
    } else if warnings > 0 || !report.warnings.is_empty() {
        ("Compatibility warnings".into(), AMBER)
    } else if passed > 0 {
        (
            format!(
                "{passed} check{} passed",
                if passed == 1 { "" } else { "s" }
            ),
            GREEN,
        )
    } else {
        ("No checks reported".into(), MUTED)
    }
}

impl Forge {
    pub fn hardware_page(&self, width: Pixels, cx: &Context<Self>) -> Div {
        let busy = self.s.validating || self.s.active_run.is_some() || self.s.verify.is_some();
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
        let multi = self
            .s
            .report
            .as_ref()
            .and_then(|r| r.hardware["gpus"].as_array())
            .is_some_and(|g| g.len() >= 3);
        let active = if self.s.hardware_tab == HardwareTab::MultiGpu && !multi {
            HardwareTab::Overview
        } else {
            self.s.hardware_tab
        };
        let last = active == HardwareTab::LastRun;
        let header = self.page_header(
            "Hardware",
            if last {
                "Saved when the run started. Current hardware and free memory may differ."
            } else {
                "Snapshot from the last install check. Rescan to refresh."
            }
            .into(),
            Some(
                row()
                    .gap(px(8.))
                    .when(!last, |d| {
                        d.child(action(
                            cx,
                            "hardware-settings",
                            secondary_button("Install settings"),
                            |ui, w, cx| ui.open_install_settings(w, cx),
                        ))
                        .child(scan)
                    })
                    .when(last, |d| {
                        d.child(action(
                            cx,
                            "hardware-runs",
                            secondary_button("Profiles & runs"),
                            |ui, w, cx| ui.navigate(Page::Runs, w, cx),
                        ))
                    })
                    .into_any_element(),
            ),
        );
        let tabs = [
            (HardwareTab::Overview, "Overview"),
            (HardwareTab::MultiGpu, "Multi-GPU"),
            (HardwareTab::Compatibility, "Compatibility"),
            (HardwareTab::LastRun, "Last opened run"),
        ];
        let mut navigation = row().w_full().flex_wrap().gap(px(8.)).children(
            tabs.into_iter()
                .filter(|(tab, _)| multi || *tab != HardwareTab::MultiGpu)
                .map(|(tab, title)| {
                    super::optimize::choice_chip(
                        cx,
                        title,
                        title.into(),
                        active == tab,
                        move |ui, _| ui.s.hardware_tab = tab,
                    )
                }),
        );
        if !last && let Some(report) = &self.s.report {
            let (text, color) = compatibility_status(report);
            navigation = navigation.child(action(
                cx,
                "hardware-review",
                status_pill(text, color),
                |ui, _, _| ui.s.hardware_tab = HardwareTab::Compatibility,
            ));
        }
        let (scroll_id, content) = match (active, self.s.report.as_ref()) {
            (HardwareTab::LastRun, _) => ("hardware-last", self.last_run_hardware()),
            (HardwareTab::MultiGpu, Some(report)) => {
                ("hardware-multi", self.multi_gpu_page(&report.hardware, cx))
            }
            (_, None) => (
                "hardware-empty",
                panel().child(detail(if self.s.validating {
                    "Checking hardware and compatibility…"
                } else {
                    "Rescan or open Install settings to check your hardware."
                })),
            ),
            (HardwareTab::Compatibility, Some(report)) => (
                "hardware-checks",
                panel()
                    .gap(px(4.))
                    .child(super::setup::hardware_checks(report)),
            ),
            (HardwareTab::Overview, Some(report)) => (
                "hardware-overview",
                self.hardware_overview(report, width, cx),
            ),
        };
        col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .items_center()
            .child(
                col()
                    .w_full()
                    .flex_none()
                    .max_w(px(1440.))
                    .px(crate::app::content_padding(width))
                    .pt(px(24.))
                    .child(header)
                    .child(navigation)
                    .when_some(
                        self.s.install_error.as_ref().filter(|_| !last),
                        |d, error| d.child(label(error.clone(), 13., RED).w_full().mt(px(8.))),
                    ),
            )
            .child(self.page_scroll(scroll_id, width, content).w_full())
    }

    fn hardware_overview(&self, report: &InstallReport, width: Pixels, cx: &Context<Self>) -> Div {
        let mut page = col().w_full().gap(px(12.));
        let hw = &report.hardware;
        let gpus = hw["gpus"].as_array().map(Vec::as_slice).unwrap_or_default();
        if gpus.is_empty() {
            page = page.child(panel().child(detail("No GPU information was reported.")));
        }
        if !gpus.is_empty() {
            page = page.child(gpu_overview(gpus, width, self.s.expanded_gpu, cx));
        }
        if gpus.len() >= 3 {
            page = page.child(action(
                cx,
                "gpu-topology",
                row()
                    .w_full()
                    .gap(px(8.))
                    .py(px(4.))
                    .child(label(multi_gpu_summary(gpus), 13., FG).flex_1().min_w_0())
                    .child(label("Multi-GPU details", 13., SECOND))
                    .child(icon("chevron").size(px(12.))),
                |ui, _, _| ui.s.hardware_tab = HardwareTab::MultiGpu,
            ));
        } else if gpus.len() == 2 {
            let mut placement = panel().gap(px(6.)).p(px(14.)).child(
                row()
                    .w_full()
                    .gap(px(8.))
                    .child(
                        label(multi_gpu_summary(gpus), 14., FG)
                            .font_family("BasaltSemibold")
                            .flex_1(),
                    )
                    .child(self.guide_link(cx, "placement", "GPU placement")),
            );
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
            page = page.child(placement.child(label(
                "Direct peer reads are optional. Preview a plan to check which GPUs your model can use.", 12., MUTED).w_full()));
        }
        let mut system = panel().gap(px(6.)).p(px(14.)).child(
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
        let mut versions = Vec::new();
        for (name, value) in [
            ("Basalt", Some(report.engine_version.as_str())),
            ("Driver", hw["driver"]["name"].as_str()),
            ("CUDA", hw["driver"]["cuda"].as_str()),
        ] {
            if let Some(value) = value.filter(|s| !s.is_empty()) {
                versions.push(format!("{name} {value}"));
            }
        }
        if !versions.is_empty() {
            system = system.child(label(versions.join("   ·   "), 12., SOFT).w_full());
        }
        page.child(system)
    }

    pub(super) fn last_run_hardware(&self) -> Div {
        if let Some(result) = &self.s.result {
            let probe = &result.probe;
            let lines = super::result::hardware_lines(probe);
            let modes = probe["valid_modes"]
                .as_array()
                .or_else(|| result.outcome["valid_modes"].as_array())
                .filter(|m| !m.is_empty());
            let capacity = result.outcome["memory_context"]["tokens"].as_u64();
            if !lines.is_empty() || modes.is_some() || capacity.is_some() {
                let heading = result
                    .record
                    .as_ref()
                    .map(|record| {
                        format!(
                            "{}   ·   {}",
                            crate::models::display_name(&record.model_name),
                            super::runs::short_time(&record.created)
                        )
                    })
                    .unwrap_or_else(|| "Run snapshot".to_owned());
                let mut snapshot = panel()
                    .gap(px(8.))
                    .child(section_title("PC used for this run", heading))
                    .children(lines.into_iter().map(detail));
                if let Some(tokens) = capacity {
                    snapshot = snapshot.child(detail(format!(
                        "Estimated without SSD spill   {} tokens",
                        crate::settings::grouped_number(tokens)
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
                        snapshot = snapshot.child(detail(format!(
                            "{title}   {} tokens",
                            crate::settings::grouped_number(n)
                        )));
                    }
                }
                let memory = &probe["gpu_plan"]["memory"];
                if let Some(total) = memory["experts"]["total"]
                    .as_u64()
                    .filter(|total| *total > 0)
                {
                    let host = memory["host"]["experts"].as_u64().unwrap_or(0);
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
                return snapshot;
            }
        }
        panel().child(detail("Open a benchmark or plan with hardware details in Profiles & runs to see its snapshot."))
    }
}

#[cfg(test)]
mod tests {
    use super::multi_gpu_summary;
    #[test]
    fn compatibility_summary_prioritizes_failures_over_warnings() {
        use crate::install::{CheckItem, CheckStatus, InstallReport};
        let mut report = InstallReport {
            valid: true,
            ..Default::default()
        };
        let check = |status| CheckItem {
            label: String::new(),
            detail: String::new(),
            status,
        };
        assert_eq!(super::compatibility_status(&report).1, super::MUTED);
        report.checks.push(check(CheckStatus::Ok));
        assert_eq!(super::compatibility_status(&report).1, super::GREEN);
        report.checks.push(check(CheckStatus::Warn));
        assert_eq!(super::compatibility_status(&report).1, super::AMBER);
        report.checks.push(check(CheckStatus::Missing));
        report.checks.push(check(CheckStatus::Failed));
        assert_eq!(report.check_counts(), (1, 1, 2));
        assert_eq!(super::compatibility_status(&report).1, super::RED);
        report.checks.clear();
        report.valid = false;
        assert_eq!(super::compatibility_status(&report).1, super::RED);
    }
    #[test]
    fn multi_gpu_summary_requires_all_memory_sizes() {
        let mut gpus = [
            serde_json::json!({"name":"NVIDIA GeForce RTX 5090","vram_mib":32768}),
            serde_json::json!({"name":"NVIDIA GeForce RTX 5060 Ti","vram_mib":8192}),
        ];
        let summary = multi_gpu_summary(&gpus);
        assert_eq!(summary, "2 GPUs detected   ·   40.0 GiB combined VRAM");
        gpus[1]["vram_mib"] = 0.into();
        assert_eq!(multi_gpu_summary(&gpus), "2 GPUs detected");
    }
}
