use crate::app::App;
use crate::ui::{self, Doc};

use super::*;

include!(concat!(env!("OUT_DIR"), "/guide.rs"));

fn search_changed(app: &mut App) {
    app.scroll = 0;
}

pub fn view(app: &App, d: &mut Doc) {
    d.header(
        "Guide & info",
        "Search offline. Press F1 to open this guide or return to your work.",
        vec![ui::button("guide-back", "Back", ui::act(App::guide_back))],
    );
    let spec = crate::ui::FieldSpec {
        changed: Some(search_changed),
        ..text_field(|a| &mut a.guide_search)
    };
    d.field(
        "guide-search",
        "Search",
        &app.guide_search,
        "Type to search every topic",
        spec,
    );
    let searching = !app.guide_search.trim().is_empty();
    if searching {
        d.button("guide-clear", "Clear", ui::act(|a| a.guide_search.clear()));
    } else {
        d.row(
            GUIDE
                .iter()
                .enumerate()
                .map(|(i, c)| {
                    ui::tab(
                        format!("guide-tab:{i}"),
                        c.name,
                        i == app.guide_tab,
                        ui::act(move |a| a.guide_tab = i),
                    )
                })
                .collect(),
        );
    }
    d.gap();
    let topics = visible_topics(app.guide_tab, &app.guide_search);
    if topics.is_empty() {
        d.muted("No matching topics. Try a shorter phrase or clear the search.");
        return;
    }
    let mut previous = "";
    for (category, topic) in topics {
        if searching && category != previous {
            d.heading(category);
            previous = category;
        }
        let question = topic.question;
        let open = app.guide_open.contains(question);
        let mark = if open { "▾" } else { "▸" };
        d.choice(
            format!("q:{question}"),
            &format!("{mark} {question}"),
            if open {
                ui::bold(ui::ACCENT)
            } else {
                ui::fg(ui::FG)
            },
            ui::act(move |a| {
                if !a.guide_open.remove(question) {
                    a.guide_open.insert(question.to_owned());
                }
            }),
        );
        if open {
            let mut inner = d.sub(d.width.saturating_sub(4).min(96));
            inner.text(topic.answer);
            d.indent(inner, 2);
            d.gap();
        }
    }
}
