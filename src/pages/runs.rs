use crate::app::Forge;
use crate::models::HistoryMetadata;
use crate::optimizer::Goal;
use crate::settings::RunRecord;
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

pub(super) fn short_time(raw: &str) -> String {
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
        "blocked" => ("UNAVAILABLE", AMBER),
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

fn model_key(record: &RunRecord) -> &str {
    if record.model.is_empty() {
        &record.model_name
    } else {
        &record.model
    }
}

// Group only for browsing. The exact path still owns all run actions.
fn pack_name(record: &RunRecord) -> &str {
    let name = if record.model_name.is_empty() {
        record.model.rsplit(['/', '\\']).next().unwrap_or_default()
    } else {
        &record.model_name
    };
    match crate::models::display_name(name) {
        "" => "Unknown model",
        name => name,
    }
}

fn split_pack(name: &str) -> (&str, &str) {
    use regex::Regex;
    use std::sync::LazyLock;
    // Keep the size and active parameter count together. For names without
    // a size, only peel off a recognized quantization, never an arbitrary word.
    static SIZE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)[-_ ](?:\d+x)?\d+(?:\.\d+)?b(?:[-_ ]a\d+(?:\.\d+)?b)?(?:[-_ ]|$)").unwrap()
    });
    static QUANT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
        r"(?i)[-_ ](?:ud[-_ ])?(?:(?:nv|mx)?fp(?:4|8|16|32)|bf16|f(?:16|32)|int[48]|i?q[1-8]|stq)(?:[-_. ]|$)"
    ).unwrap()
    });
    let end = SIZE
        .find(name)
        .map(|m| m.end() - usize::from(m.as_str().ends_with(['-', '_', ' '])))
        .or_else(|| QUANT.find(name).map(|m| m.start()));
    match end {
        Some(n) if n > 0 => (&name[..n], name[n..].trim_start_matches(['-', '_', ' '])),
        _ => (name, ""),
    }
}

fn normalized(name: &str) -> String {
    name.to_ascii_lowercase().replace([' ', '_'], "-")
}

fn after_prefix<'a>(name: &'a str, prefix: &str) -> Option<&'a str> {
    let head = name.get(..prefix.len())?;
    let rest = &name[prefix.len()..];
    let separator = |c| matches!(c, b'-' | b'_' | b' ');
    (head
        .bytes()
        .zip(prefix.bytes())
        .all(|(a, b)| a.eq_ignore_ascii_case(&b) || (separator(a) && separator(b)))
        && (rest.is_empty()
            || rest.starts_with(['-', '_', ' '])
            || rest
                .strip_prefix('.')
                .is_some_and(|s| !s.starts_with(|c: char| c.is_ascii_digit()))))
    .then(|| rest.trim_start_matches(['-', '_', ' ', '.']))
}

fn without_quant<'a>(name: &'a str, quant: &str) -> &'a str {
    if !quant.is_empty()
        && let Some(start) = name.len().checked_sub(quant.len())
        && name
            .get(start..)
            .is_some_and(|s| s.eq_ignore_ascii_case(quant))
        && start > 1
        && name[..start].ends_with(['-', '_', ' ', '.'])
    {
        return &name[..start - 1];
    }
    name
}

fn history_labels(record: &RunRecord, metadata: &HistoryMetadata) -> (String, String) {
    let filename = pack_name(record);
    let path = model_key(record);
    let blank = crate::models::PackIdentity::default();
    let scanned = metadata.scanned.get(path).unwrap_or(&blank);
    let pack = metadata.saved.get(path).unwrap_or(scanned);
    let useful = |s: &str| {
        !s.is_empty()
            && !s.eq_ignore_ascii_case(&pack.arch)
            && !matches!(
                s.to_ascii_lowercase().as_str(),
                "unknown" | "ckpt" | "model"
            )
    };
    let catalog = |name: &str| {
        metadata
            .catalog
            .iter()
            .filter(|id| after_prefix(name, id).is_some())
            .max_by_key(|id| id.len())
            .map(String::as_str)
    };
    let (fallback, suffix) = split_pack(filename);
    let quant = [
        &pack.quant,
        &scanned.quant,
        &pack.declared_quant,
        &scanned.declared_quant,
    ]
    .into_iter()
    .map(|s| s.trim())
    .find(|s| !s.is_empty())
    .unwrap_or_default();
    let embedded = if pack.name.is_empty() {
        &scanned.name
    } else {
        &pack.name
    }
    .trim();
    // Architecture alone can describe several unrelated models. Prefer the
    // declared base model, engine ID and finally the longest catalog match.
    let identity = [pack.base.trim(), pack.model.trim(), scanned.base.trim()]
        .into_iter()
        .find(|id| useful(id));
    let family = identity
        .map(|id| catalog(id).unwrap_or_else(|| split_pack(without_quant(id, quant)).0))
        .or_else(|| catalog(embedded))
        .or_else(|| catalog(filename))
        .unwrap_or_else(|| {
            if useful(embedded) && (suffix.is_empty() || after_prefix(filename, embedded).is_none())
            {
                split_pack(without_quant(embedded, quant)).0
            } else {
                without_quant(fallback, quant)
            }
        });
    let mut variant = after_prefix(filename, family)
        .filter(|s| !s.is_empty())
        .or_else(|| after_prefix(embedded, family).filter(|s| !s.is_empty()))
        .unwrap_or(suffix)
        .to_owned();
    let tune = if pack.tune.is_empty() {
        &scanned.tune
    } else {
        &pack.tune
    };
    let draft = if pack.drafter_label.is_empty() {
        &scanned.drafter_label
    } else {
        &pack.drafter_label
    };
    for tag in [tune.trim(), quant, draft.trim()] {
        if !tag.is_empty() && !normalized(&variant).contains(&normalized(tag)) {
            if !variant.is_empty() {
                variant.push_str(" · ");
            }
            variant.push_str(tag);
        }
    }
    if variant.is_empty() {
        variant = filename.to_owned();
    }
    (family.to_owned(), variant)
}

struct Family {
    title: String,
    packs: Vec<Vec<usize>>,
    variants: Vec<String>,
}

fn families(records: &[RunRecord], metadata: &HistoryMetadata) -> Vec<Family> {
    let mut result = Vec::new();
    let mut positions = std::collections::HashMap::new();
    for indices in model_groups(records) {
        let (title, variant) = history_labels(&records[indices[0]], metadata);
        let pos = *positions.entry(normalized(&title)).or_insert_with(|| {
            result.push(Family {
                title,
                packs: Vec::new(),
                variants: Vec::new(),
            });
            result.len() - 1
        });
        result[pos].packs.push(indices);
        result[pos].variants.push(variant);
    }
    result
}

fn selection(families: &[Family], records: &[RunRecord], key: Option<&str>) -> (usize, usize) {
    families
        .iter()
        .enumerate()
        .find_map(|(i, family)| {
            family
                .packs
                .iter()
                .position(|pack| Some(model_key(&records[pack[0]])) == key)
                .map(|j| (i, j))
        })
        .unwrap_or_default()
}

const RUNS_PER_PAGE: usize = 5;

fn run_page(count: usize, offset: usize) -> std::ops::Range<usize> {
    let start = offset.min(count.saturating_sub(1)) / RUNS_PER_PAGE * RUNS_PER_PAGE;
    start..(start + RUNS_PER_PAGE).min(count)
}

fn variant_tabs(family: &Family, records: &[RunRecord]) -> Vec<(String, usize, usize)> {
    let mut names = std::collections::HashMap::new();
    let mut tabs = Vec::new();
    for (pack, title) in family.packs.iter().zip(&family.variants) {
        names.entry(title).or_insert_with(Vec::new).push(tabs.len());
        tabs.push((title.to_owned(), pack[0], pack.len()));
    }
    // Same filename in multiple folders. Prefer a visible folder over a
    // sequence number that would change whenever the history is reordered.
    for copies in names.values().filter(|v| v.len() > 1) {
        for &i in copies {
            let (title, index, _) = &mut tabs[i];
            let path = model_key(&records[*index]);
            let folder = path.rsplit(['/', '\\']).nth(1).unwrap_or("Unknown folder");
            title.push_str(" · ");
            title.push_str(folder);
        }
    }
    tabs
}

// Preserve history order both between models and within each group.
fn model_groups(records: &[RunRecord]) -> Vec<Vec<usize>> {
    let mut positions = std::collections::HashMap::new();
    let mut groups: Vec<Vec<usize>> = Vec::new();
    for (index, record) in records.iter().enumerate() {
        let pos = *positions.entry(model_key(record)).or_insert_with(|| {
            groups.push(Vec::new());
            groups.len() - 1
        });
        groups[pos].push(index);
    }
    groups
}

fn entry_title(record: &RunRecord) -> &'static str {
    if record.mode == "run" && record.status == "done" && record.config_path.is_empty() {
        "Benchmark report"
    } else if record.mode == "run" && record.status != "done" {
        "Benchmark run"
    } else {
        mode_display(&record.mode).1
    }
}

impl Forge {
    pub(super) fn delete_run_view(
        &self,
        id: &str,
        warning: Option<&str>,
        cx: &Context<Self>,
    ) -> Div {
        let Some(record) = self.s.recent.iter().find(|r| r.id == id) else {
            return div();
        };
        let actions = row()
            .w_full()
            .justify_end()
            .gap(px(8.))
            .child(action(
                cx,
                "cancel-delete",
                secondary_button("Cancel"),
                |ui, w, cx| ui.close_modal(w, cx),
            ))
            .child(action(
                cx,
                "remove-history",
                secondary_button("Remove from history"),
                |ui, w, cx| ui.delete_run(false, w, cx),
            ))
            .when(warning.is_none(), |row| {
                row.child(action(
                    cx,
                    "trash-run",
                    danger_button("Move to Trash"),
                    |ui, w, cx| ui.delete_run(true, w, cx),
                ))
            });
        modal_layer(col().w(px(560.)).p(px(22.)).gap(px(12.)).bg(rgb(CARD)).rounded(px(12.))
            .border_1().border_color(rgba(BORDER_STRONG)).occlude()
            .child(label("Delete this entry?", 18., FG).font_family("BasaltSemibold"))
            .child(label(format!("{} · {} · {}", crate::models::display_name(&record.model_name), entry_title(record), short_time(&record.created)), 14., FG))
            .child(mono(record.dir.clone(), 11.5, SOFT).w_full())
            .child(label("Choose Remove from history to keep all files on disk.", 13., SOFT))
            .child(if let Some(reason) = warning {
                label(reason.to_owned(), 13., AMBER)
            } else {
                label("Move to Trash also removes this run folder, including any saved profile, report and logs. Commands using that profile will stop working. The model stays in place.", 13., SOFT)
            })
            .child(actions))
    }

    pub fn runs_page(&self, width: Pixels, cx: &Context<Self>) -> Div {
        let narrow = width < px(1180.);
        let header = self.page_header(
            "Profiles & runs",
            "Choose a model to see its variants and runs, newest first.".into(),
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
        if let Some(message) = &self.s.history_notice {
            body = body.child(label(message.clone(), 13., AMBER).w_full());
        }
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
            let records = &self.s.recent;
            let latest_tab = super::optimize::choice_chip(
                cx,
                "Latest",
                "Latest".into(),
                self.s.history_latest,
                |ui, _| {
                    ui.s.history_latest = true;
                    ui.s.history_offset = 0;
                },
            );
            let models_tab = super::optimize::choice_chip(
                cx,
                "Models",
                "Models".into(),
                !self.s.history_latest,
                |ui, _| {
                    ui.s.history_latest = false;
                    ui.s.history_offset = 0;
                },
            );
            body = body.child(
                row()
                    .w_full()
                    .items_center()
                    .gap(px(8.))
                    .child(latest_tab)
                    .child(models_tab)
                    .when(self.s.history_latest, |d| {
                        d.child(label("Newest runs from every model", 12., MUTED))
                    }),
            );
            if self.s.history_latest {
                let count = records.len();
                let page = run_page(count, self.s.history_offset);
                let (offset, end) = (page.start, page.end);
                let page_button = |title: &'static str, start: usize| {
                    action(
                        cx,
                        ("latest-page", start),
                        secondary_button(title).h(px(28.)),
                        move |ui, _, _| {
                            ui.s.history_latest = true;
                            ui.s.history_offset = start;
                        },
                    )
                };
                body = body.child(
                    row()
                        .w_full()
                        .min_w_0()
                        .gap(px(8.))
                        .mt(px(6.))
                        .child(
                            label("Latest", 15., FG)
                                .font_family("BasaltSemibold")
                                .flex_1(),
                        )
                        .child(label(
                            if count > RUNS_PER_PAGE {
                                format!("{}–{end} of {count}", offset + 1)
                            } else {
                                format!("{count} run{}", if count == 1 { "" } else { "s" })
                            },
                            12.,
                            SOFT,
                        ))
                        .when(offset > 0, |d| {
                            d.child(page_button("Newer", offset - RUNS_PER_PAGE))
                        })
                        .when(end < count, |d| d.child(page_button("Older", end))),
                );
                for index in offset..end {
                    body = body.child(self.run_card(index, narrow, true, cx));
                }
            } else {
                let groups = families(records, &self.s.history_metadata);
                let (model, variant) = selection(&groups, records, self.s.history_model.as_deref());
                let family = &groups[model];
                let indices = &family.packs[variant];
                let record = &records[indices[0]];
                let key = model_key(record);
                let capacity = if narrow { 4 } else { 6 };
                let models = groups
                    .iter()
                    .map(|group| {
                        (
                            group.title.to_owned(),
                            group.packs[0][0],
                            group.packs.iter().map(Vec::len).sum(),
                        )
                    })
                    .collect::<Vec<_>>();
                body = body.child(self.history_tabs("Models", &models, model, capacity, cx));
                if family.packs.len() > 1 {
                    let variants = variant_tabs(family, records);
                    body =
                        body.child(self.history_tabs("Variants", &variants, variant, capacity, cx));
                }
                let count = indices.len();
                let page = run_page(
                    count,
                    if self.s.history_model.as_deref() == Some(key) {
                        self.s.history_offset
                    } else {
                        0
                    },
                );
                let (offset, end) = (page.start, page.end);
                let pack_key = key.to_owned();
                let page_button = |title: &'static str, start: usize| {
                    let key = pack_key.clone();
                    action(
                        cx,
                        title,
                        secondary_button(title).h(px(28.)),
                        move |ui, _, _| {
                            ui.s.history_model = Some(key.clone());
                            ui.s.history_latest = false;
                            ui.s.history_offset = start;
                        },
                    )
                };
                body = body.child(
                    row()
                        .w_full()
                        .min_w_0()
                        .gap(px(8.))
                        .mt(px(6.))
                        .child(
                            col()
                                .flex_1()
                                .min_w_0()
                                .child(
                                    label(pack_name(record).to_owned(), 15., FG)
                                        .font_family("BasaltSemibold")
                                        .w_full(),
                                )
                                .child(mono(pack_key.clone(), 11., SOFT).w_full()),
                        )
                        .child(label(
                            if count > RUNS_PER_PAGE {
                                format!("{}–{end} of {count}", offset + 1)
                            } else {
                                format!("{count} run{}", if count == 1 { "" } else { "s" })
                            },
                            12.,
                            SOFT,
                        ))
                        .when(offset > 0, |d| {
                            d.child(page_button("Newer", offset - RUNS_PER_PAGE))
                        })
                        .when(end < count, |d| d.child(page_button("Older", end))),
                );
                for &index in &indices[offset..end] {
                    body = body.child(self.run_card(index, narrow, false, cx));
                }
            }
        }
        self.page_scroll("runs-scroll", width, body)
    }

    fn history_tabs(
        &self,
        title: &'static str,
        tabs: &[(String, usize, usize)],
        selected: usize,
        capacity: usize,
        cx: &Context<Self>,
    ) -> Div {
        let start = selected / capacity * capacity;
        let end = (start + capacity).min(tabs.len());
        let mut heading = row()
            .w_full()
            .gap(px(8.))
            .child(label(title, 13., SOFT).font_family("BasaltMedium").flex_1());
        if tabs.len() > capacity {
            heading = heading.child(label(
                format!("{}–{end} of {}", start + 1, tabs.len()),
                12.,
                MUTED,
            ));
            for (name, target) in [
                ("Previous", start.checked_sub(capacity)),
                ("Next", (end < tabs.len()).then_some(end)),
            ] {
                let button = secondary_button(name).h(px(26.)).text_size(px(12.));
                if let Some(index) = target {
                    let key = model_key(&self.s.recent[tabs[index].1]).to_owned();
                    heading = heading.child(action(
                        cx,
                        (title, tabs.len() + index),
                        button,
                        move |ui, _, _| {
                            ui.s.history_model = Some(key.clone());
                            ui.s.history_offset = 0;
                        },
                    ));
                } else {
                    heading = heading.child(button.opacity(0.4));
                }
            }
        }
        let buttons = tabs[start..end]
            .iter()
            .enumerate()
            .map(|(i, (name, index, count))| {
                let active = start + i == selected;
                let key = model_key(&self.s.recent[*index]).to_owned();
                let tip = if title == "Variants" {
                    key.clone()
                } else {
                    name.clone()
                };
                let button = row()
                    .min_w_0()
                    .max_w(px(260.))
                    .h(px(34.))
                    .gap(px(8.))
                    .px(px(10.))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(if active { rgb(ACCENT) } else { rgba(BORDER) })
                    .bg(if active { rgba(0xff7a3d1a) } else { rgb(WELL) })
                    .hover(|d| d.border_color(rgb(ACCENT)))
                    .child(
                        label(name.clone(), 13., if active { FG } else { SOFT })
                            .min_w_0()
                            .truncate(),
                    )
                    .child(
                        label(
                            format!("({count})"),
                            12.,
                            if active { ACCENT } else { MUTED },
                        )
                        .flex_none(),
                    );
                action(cx, (title, start + i), button, move |ui, _, _| {
                    ui.s.history_model = Some(key.clone());
                    ui.s.history_latest = false;
                    ui.s.history_offset = 0;
                })
                .tooltip(move |_, cx| {
                    cx.new(|_| PathTooltip {
                        text: tip.clone().into(),
                    })
                    .into()
                })
            });
        col()
            .gap(px(6.))
            .w_full()
            .child(heading)
            .child(row().w_full().flex_wrap().gap(px(6.)).children(buttons))
    }

    fn run_card(&self, index: usize, narrow: bool, show_model: bool, cx: &Context<Self>) -> Div {
        let record = &self.s.recent[index];
        let is_new = self.s.history_new.as_deref() == Some(record.id.as_str());
        let (status_label, status_color) = status_colors(&record.status);
        let (mode_icon_name, _) = mode_display(&record.mode);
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
            .when(show_model, |d| {
                d.child(label(pack_name(record).to_owned(), 12., SOFT))
                    .child(meta_dot())
            })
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
                        label(entry_title(record), 14., FG)
                            .font_family("BasaltMedium")
                            .truncate(),
                    )
                    .child(status_pill(status_label, status_color))
                    .when(active, |d| d.child(status_pill("ACTIVE", ACCENT)))
                    .when(is_new, |d| d.child(status_pill("NEW", ACCENT))),
            )
            .child(meta_row);
        if !record.detail.is_empty() && record.status != "done" {
            info_col = info_col
                .child(label(super::result::readable_error(&record.detail), 12., MUTED).truncate());
        }
        let compact_open = secondary_button(if active {
            "View run"
        } else if record.mode == "plan" {
            "View plan"
        } else if record.status == "done" && !record.config_path.is_empty() {
            "Open profile"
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
        let mut actions = row().flex_none().gap(px(6.)).flex_wrap();
        if record.status == "done" && record.mode != "plan" && !record.config_path.is_empty() {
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
        if !self.run_in_use(record) {
            let id = record.id.clone();
            actions = actions.child(action(
                cx,
                ("delete-run", index),
                secondary_button("Delete")
                    .h(px(30.))
                    .px(px(10.))
                    .text_size(px(12.))
                    .text_color(rgb(RED)),
                move |ui, w, cx| ui.ask_delete_run(&id, w, cx),
            ));
        }
        if narrow {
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
                .child(actions.w_full().justify_end())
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
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{RunRecord, families, model_groups, run_page, selection, split_pack, variant_tabs};

    #[test]
    fn metadata_groups_renamed_packs_and_new_quants_without_merging_architectures() {
        use crate::models::{HistoryMetadata, PackIdentity};
        let records =
            ["local.basalt", "another.basalt", "elsewhere.basalt"].map(|model| RunRecord {
                model: model.into(),
                ..Default::default()
            });
        let mut metadata = HistoryMetadata {
            catalog: vec!["local".into(), "Next-30B".into()],
            ..Default::default()
        };
        for (index, model, base, tune, quant) in [
            (0, "Next-30B", "", "", "NEW4"),
            (1, "Custom", "Next 30B", "Chat", "NEW5"),
            (2, "Other-35B", "", "", "NEW4"),
        ] {
            metadata.saved.insert(
                records[index].model.clone(),
                PackIdentity {
                    arch: "shared".into(),
                    model: model.into(),
                    base: base.into(),
                    tune: tune.into(),
                    quant: quant.into(),
                    ..Default::default()
                },
            );
        }
        let groups = families(&records, &metadata);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].title, "Next-30B");
        assert_eq!(groups[0].variants, ["NEW4", "Chat · NEW5"]);
        assert_eq!(groups[1].title, "Other-35B");
    }

    #[test]
    fn catalog_rescan_and_embedded_names_handle_unknown_formats() {
        use crate::models::{HistoryMetadata, PackIdentity};
        let record = RunRecord {
            model: "Nova-Next-ZX3.basalt".into(),
            ..Default::default()
        };
        let mut metadata = HistoryMetadata::default();
        assert_eq!(super::history_labels(&record, &metadata).0, "Nova-Next-ZX3");
        metadata.catalog = vec!["Nova".into(), "Nova-Next".into(), "Nova-Next-Z".into()];
        assert_eq!(
            super::history_labels(&record, &metadata),
            ("Nova-Next".into(), "ZX3".into())
        );
        metadata.catalog.clear();
        metadata.scanned.insert(
            record.model.clone(),
            PackIdentity {
                name: "ckpt".into(),
                quant: "ZX3".into(),
                ..Default::default()
            },
        );
        assert_eq!(
            super::history_labels(&record, &metadata),
            ("Nova-Next".into(), "ZX3".into())
        );
        assert!(super::after_prefix("Nova-3.8-Chat", "Nova-3").is_none());
    }

    #[test]
    fn distinguish_sizes_tunes_and_quants() {
        for (name, model, variant) in [
            (
                "Qwen4-35B-A3B-Unbound-NVFP4",
                "Qwen4-35B-A3B",
                "Unbound-NVFP4",
            ),
            ("Qwen4-35B-A3B-MXFP8", "Qwen4-35B-A3B", "MXFP8"),
            (
                "Gemma-4-26B-A4B-it-NVFP4-F8",
                "Gemma-4-26B-A4B",
                "it-NVFP4-F8",
            ),
            ("Qwen3.8-FN-UD-Q6_K_XL", "Qwen3.8-FN", "UD-Q6_K_XL"),
            ("Qwen3.8-FN-NVFP4", "Qwen3.8-FN", "NVFP4"),
            ("Example_7B_Q4_K_M", "Example_7B", "Q4_K_M"),
            ("Example-7B", "Example-7B", ""),
            ("Example-7Bigger", "Example-7Bigger", ""),
            ("Foo-Bar", "Foo-Bar", ""),
        ] {
            assert_eq!(split_pack(name), (model, variant));
        }
    }

    #[test]
    fn model_tabs_preserve_paths_and_recency() {
        let records = [
            "/new/Test-7B-NVFP4.basalt",
            "/new/Test-14B-NVFP4.basalt",
            "/new/Test-7B-Tune-MXFP8.basalt",
            "/old/Test-7B-NVFP4.basalt",
            "/new/Test-7B-NVFP4.basalt",
        ]
        .map(|path| RunRecord {
            model: path.into(),
            ..Default::default()
        });
        let groups = families(&records, &Default::default());
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].packs, [vec![0, 4], vec![2], vec![3]]);
        assert_eq!(
            variant_tabs(&groups[0], &records),
            [
                ("NVFP4 · new".into(), 0, 2),
                ("Tune-MXFP8".into(), 2, 1),
                ("NVFP4 · old".into(), 3, 1)
            ]
        );
        assert_eq!(
            selection(&groups, &records, Some(&records[3].model)),
            (0, 2)
        );
        assert_eq!(selection(&groups, &records, Some("deleted")), (0, 0));
    }

    #[test]
    fn pages_clamp_after_deleting_the_last_run() {
        assert_eq!(run_page(11, 5), 5..10);
        assert_eq!(run_page(11, 10), 10..11);
        assert_eq!(run_page(10, 10), 5..10);
        assert_eq!(run_page(0, 5), 0..0);
    }

    #[test]
    fn groups_preserve_recency_and_distinct_model_paths() {
        let records = ["/a/q.basalt", "/b/q.basalt", "/a/q.basalt", "", ""].map(|path| RunRecord {
            model: path.into(),
            model_name: "q.basalt".into(),
            ..Default::default()
        });
        assert_eq!(model_groups(&records), [vec![0, 2], vec![1], vec![3, 4]]);
    }
}
