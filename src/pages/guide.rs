use super::*;

struct Topic {
    key: &'static str,
    question: &'static str,
    answer: &'static str,
}

struct Category {
    name: &'static str,
    topics: &'static [Topic],
}

const GUIDE: &[Category] = &[
    Category {
        name: "Getting started",
        topics: &[
            Topic {
                key: "Getting started",
                question: "How do I create my first profile?",
                answer: "Select a .basalt pack in Optimize. Use Get packs for a download command or Choose folder for an existing collection. Rescan clears the current selection. Try Auto and Quick for your first run. In Settings → Optimize, enable Customize optimization or Expert settings for more controls. Forge saves a separate profile and leaves your active basalt_config.json unchanged.",
            },
            Topic {
                key: "Using a profile",
                question: "How do I verify and use a saved profile?",
                answer: "Open a profile in Profiles & runs. Stop competing GPU workloads and choose Verify profile for a short local test or Extended check for service and answer checks. Summary shows the latest result of each type. Diagnostics keeps the measurements. If the model, profile, software or GPUs change, rescan Hardware and check again. Copy command starts Basalt when you run it in a terminal.",
            },
        ],
    },
    Category {
        name: "Optimization",
        topics: &[
            Topic {
                key: "Goals",
                question: "Which optimization goal should I choose?",
                answer: "Auto checks reply speed and context. Single stream measures one conversation. Max context favors longer inputs. Multiple agents measures combined speed across requests. Multi-user shares memory among concurrent conversations. All three covers Single stream, Max context and Multiple agents.",
            },
            Topic {
                key: "Depth",
                question: "Should I use Instant, Quick or Full?",
                answer: "Instant estimates a profile without benchmarks. Quick tests a few promising configurations. Full explores more settings and repeats measurements. Preview plan shows the proposed Quick or Full search without benchmarking. A live run can take several minutes per trial.",
            },
            Topic {
                key: "Workloads",
                question: "How does my workload affect the results?",
                answer: "Prefill processes the prompt. Decode generates the reply. For chat, time to first token matters. For many clients, throughput counts generated tokens across streams. Service targets count requests reaching the first token within 2 seconds and finishing within 10 seconds. Quality first ranks answer checks before speed.",
            },
            Topic {
                key: "Streams",
                question: "How many parallel streams should I use?",
                answer: "Parallel streams share memory. Multiple agents defaults to four streams and Multi-user to eight. Lower the count if conversations need more context. A minimum stream rate protects the slowest client. Context caps are in tokens, including room for the answer.",
            },
            Topic {
                key: "Comparison",
                question: "How do I compare GPU placement or drafting?",
                answer: "Choose Quick to compare GPU placement or drafting. Forge temporarily sets the option under test to Auto. Choose No comparison to restore your settings. Peer must beat one GPU by more than 3% in both load orders when one card fits. For a saved JSON profile, use Auto or Single stream with No comparison. Only open trusted profiles.",
            },
        ],
    },
    Category {
        name: "Hardware & memory",
        topics: &[
            Topic {
                key: "Memory",
                question: "How much context will fit in memory?",
                answer: "VRAM holds model weights, working buffers and the KV cache. RAM can hold experts that do not fit on the GPU. Disk streaming can slow a run. Increasing a reserve leaves more space for other apps. Free memory changes between scans, so estimated context can vary. Use a preview for a model-specific plan.",
            },
            Topic {
                key: "GPU placement",
                question: "How does Forge choose between GPUs?",
                answer: "Auto prefers a single GPU when the model fits. Select One card to choose a specific visible GPU. Select One card again to let Forge choose. Peer uses another card for experts. Split distributes layers. Pool serves concurrent requests and needs Multiple agents or Multi-user. Extra transfers can outweigh the benefit. GPU placement controls model execution independently of the desktop display.",
            },
            Topic {
                key: "Vision",
                question: "How do vision and KV cache settings affect my profile?",
                answer: "Dynamic lets supported profiles read images on demand. Off saves a text-only profile. Single-stream tests measure text. The KV cache stores attention data for previous tokens. Lower precision can save memory at a cost to accuracy. Start with Auto if unsure.",
            },
        ],
    },
    Category {
        name: "Advanced",
        topics: &[
            Topic {
                key: "Quality checks",
                question: "What do quality checks measure?",
                answer: "Extended check tests service latency and eight text tasks, plus colors for vision profiles. For supported lossy settings it compares a temporary baseline. Review failures even if both profiles gave the same result. These prompts sample behavior and cannot guarantee accuracy on your data.",
            },
            Topic {
                key: "Search options",
                question: "How can I control the search and limit testing time?",
                answer: "Repetitions measure stability. Levels and factor overrides control the values tested. Morris screening estimates which settings matter. Confirm optimum checks nearby settings. Exhaustive sweeps can be expensive. Use a run limit and trial timeout to bound testing.",
            },
            Topic {
                key: "Pins",
                question: "When should I override automatic settings?",
                answer: "Start with Auto. Use a pin to reproduce a known configuration or test a specific value. Pins fix one value per setting, for example kv=int8. Factor overrides list alternatives such as kv=fp16,int8. Avoid setting reserves both here and in Hardware & memory. Skipping fit pruning can cause out-of-memory failures. Lossy and experimental options can change output quality.",
            },
        ],
    },
    Category {
        name: "Troubleshooting",
        topics: &[
            Topic {
                key: "Confidence and cache",
                question: "Why do speeds vary between runs?",
                answer: "The first batch can be slower before cached prompts are reused. Forge scores all fresh batches and excludes diagnostic replay. Persistent variation lowers confidence. Speculative decoding proposes several tokens at once. Code may run faster than prose when more proposals are accepted.",
            },
            Topic {
                key: "Logging",
                question: "How do I diagnose a failed run and collect logs?",
                answer: "For memory errors, lower context or streams and close competing GPU workloads. For failed trials, check Hardware and the run error. Enable Advanced logging under Expert settings or in Settings, reproduce the problem, then open forge.log from the result. Check hardware, paths and model details before sharing. Matching measurement reuse can skip repeat work. Turn it off for a fresh test.",
            },
        ],
    },
];

fn destination(key: &str) -> (usize, &'static str) {
    GUIDE
        .iter()
        .enumerate()
        .find_map(|(index, category)| {
            category
                .topics
                .iter()
                .find(|topic| topic.key == key)
                .map(|topic| (index, topic.key))
        })
        .unwrap_or((0, GUIDE[0].topics[0].key))
}

fn visible_topics(tab: usize, query: &str) -> Vec<(&'static str, &'static Topic)> {
    let query = query.trim().to_lowercase();
    let mut results = Vec::new();
    for (index, category) in GUIDE.iter().enumerate() {
        if query.is_empty() && index != tab {
            continue;
        }
        for topic in category.topics {
            if !query.is_empty() {
                let text = format!(
                    "{} {} {} {}",
                    category.name, topic.key, topic.question, topic.answer
                )
                .to_lowercase();
                if !query.split_whitespace().all(|word| text.contains(word)) {
                    continue;
                }
            }
            results.push((category.name, topic));
        }
    }
    if !query.is_empty() {
        results.sort_by_key(|(_, t)| !t.key.to_lowercase().starts_with(&query));
    }
    results
}

impl Forge {
    fn select_guide_tab(&mut self, tab: usize, key: &'static str, cx: &mut Context<Self>) {
        self.s.guide_tab = tab;
        self.s.guide_open = Some(key);
        self.clear_guide_search(cx);
    }

    fn clear_guide_search(&mut self, cx: &mut Context<Self>) {
        self.s.guide_result = None;
        self.s.guide_search.clear();
        self.set_input("guide-search", "", cx);
    }

    pub fn open_guide(&mut self, topic: &str, w: &mut Window, cx: &mut Context<Self>) {
        let (tab, key) = destination(topic);
        self.select_guide_tab(tab, key, cx);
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
        let searching = !query.is_empty();
        let tabs = row()
            .w_full()
            .flex_wrap()
            .gap(px(8.))
            .children(GUIDE.iter().enumerate().map(|(index, category)| {
                super::optimize::choice_chip(
                    cx,
                    category.name,
                    category.name.into(),
                    !searching && self.s.guide_tab == index,
                    move |ui, cx| ui.select_guide_tab(index, category.topics[0].key, cx),
                )
            }));
        let mut list = panel().py(px(0.)).gap(px(0.));
        let topics = visible_topics(self.s.guide_tab, query);
        if topics.is_empty() {
            list = list.child(
                label(
                    "No matching topics. Try a shorter phrase or clear the search.",
                    13.,
                    SOFT,
                )
                .py(px(14.)),
            );
        }
        for (index, (category, topic)) in topics.into_iter().enumerate() {
            if index > 0 {
                list = list.child(div().w_full().h(px(1.)).bg(rgba(BORDER)));
            }
            let key = topic.key;
            let open = Some(key)
                == if searching {
                    self.s.guide_result
                } else {
                    self.s.guide_open
                };
            let heading = row()
                .w_full()
                .gap(px(10.))
                .child(
                    icon(if open { "up" } else { "chevron" })
                        .flex_none()
                        .size(px(14.))
                        .text_color(rgb(if open { ACCENT } else { SECOND })),
                )
                .child(
                    label(topic.question, 14., FG)
                        .font_family("BasaltMedium")
                        .flex_1()
                        .min_w_0(),
                )
                .when(searching, |d| d.child(label(category, 12., SECOND)));
            list = list
                .child(action(cx, key, heading.py(px(14.)), move |ui, _, _| {
                    let next = (!open).then_some(key);
                    if searching {
                        ui.s.guide_result = next;
                    } else {
                        ui.s.guide_open = next;
                    }
                }))
                .when(open, |d| {
                    d.child(
                        label(topic.answer, 13., SOFT)
                            .w_full()
                            .pl(px(24.))
                            .pb(px(16.))
                            .line_height(px(20.)),
                    )
                });
        }
        col()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .items_center()
            .child(
                col()
                    .w_full()
                    .max_w(px(1440.))
                    .flex_none()
                    .px(crate::app::content_padding(width))
                    .pt(px(24.))
                    .child(header)
                    .child(
                        row()
                            .gap(px(8.))
                            .mb(px(14.))
                            .child(div().flex_1().min_w_0().child(self.field("guide-search")))
                            .when(searching, |d| {
                                d.child(action(
                                    cx,
                                    "guide-clear",
                                    secondary_button("Clear"),
                                    |ui, _, cx| ui.clear_guide_search(cx),
                                ))
                            }),
                    )
                    .child(tabs),
            )
            .child(
                self.page_scroll(
                    if searching {
                        "guide-results"
                    } else {
                        "guide-scroll"
                    },
                    width,
                    list,
                )
                .w_full(),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{GUIDE, destination, visible_topics};

    #[test]
    fn help_links_select_unique_topics() {
        let mut keys = std::collections::HashSet::new();
        for (tab, category) in GUIDE.iter().enumerate() {
            assert!(!category.topics.is_empty());
            for topic in category.topics {
                assert!(keys.insert(topic.key));
                assert_eq!(destination(topic.key), (tab, topic.key));
            }
        }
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
            assert_eq!(destination(key).1, key);
        }
        assert_eq!(destination(""), (0, "Getting started"));
    }

    #[test]
    fn search_spans_tabs_and_clear_restores_browsing() {
        assert!(
            visible_topics(0, "PEER  gpu")
                .iter()
                .any(|(_, t)| t.key == "GPU placement")
        );
        assert_eq!(visible_topics(0, "pins reproduce")[0].1.key, "Pins");
        assert!(visible_topics(0, "unknownphrase").is_empty());
        assert_eq!(visible_topics(0, "  ").len(), GUIDE[0].topics.len());
    }
}
