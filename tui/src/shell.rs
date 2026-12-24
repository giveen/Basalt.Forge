//! The frame around the pages: navigation, scrolling, dialogs and input.
use crossterm::event::{
    KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use unicode_width::UnicodeWidthStr;

use crate::app::{App, Confirm, Modal, Page, SettingsTab};
use crate::pages;
use crate::ui::{self, Action, Doc, FieldSpec, Item, Kind, Widget, color, fg};

#[derive(Clone)]
struct Hit {
    widget: Widget,
    /// Screen rectangle; empty when scrolled out of view.
    area: Rect,
}

#[derive(Default)]
pub struct Screen {
    hits: Vec<Hit>,
    body_height: usize,
    total: usize,
    /// Scroll position of the open dialog, kept apart from the page behind it.
    dialog_scroll: usize,
    dialog_title: String,
    dialog_focus: String,
    layout_dirty: bool,
}

fn nav_items(app: &App) -> Vec<(Page, String)> {
    let mut items = vec![(Page::Optimize, "F2 Optimize".to_owned())];
    if app.report.is_none() && app.settings.root.is_empty() {
        items.insert(0, (Page::Setup, "Setup".to_owned()));
    }
    if let Some(run) = &app.active_run {
        let label = if run.request.mode == crate::optimizer::Mode::Run {
            "F3 Current run"
        } else {
            "F3 Preview"
        };
        items.push((Page::Run, label.to_owned()));
    }
    if app.result.is_some() {
        items.push((Page::Result, "F8 Open result".to_owned()));
    }
    let new = if app.unseen_run { " • New" } else { "" };
    items.push((Page::Runs, format!("F4 Profiles & runs{new}")));
    items.push((Page::Hardware, "F5 Hardware".to_owned()));
    items.push((Page::Guide, "F1 Guide & info".to_owned()));
    items.push((Page::Settings, "F6 Settings".to_owned()));
    items
}

fn status_line(app: &App) -> (&'static str, u32) {
    if app.settings.root != app.saved_settings.root
        || app.settings.python != app.saved_settings.python
    {
        ("Unsaved install changes", ui::AMBER)
    } else if app.validating {
        ("Checking install…", ui::MUTED)
    } else if app.install_ready() {
        ("Basalt install ready", ui::GREEN)
    } else {
        ("Install needs attention", ui::AMBER)
    }
}

fn sidebar(app: &App, width: u16, focus: &str) -> Doc {
    let mut d = Doc::new(width, focus, 0);
    d.gap();
    d.styled(" ▚ Basalt Forge", ui::bold(ui::FG));
    d.gap();
    for (page, label) in nav_items(app) {
        let on = app.page == page;
        // Labels arrive as "F2 Optimize"; show the key quietly at the right.
        let (key, name) = label.split_once(' ').unwrap_or(("", &label));
        let space = (width as usize).saturating_sub(name.chars().count() + key.len() + 4);
        let text = format!("  {name}{}{key} ", " ".repeat(space));
        let style = if on {
            ui::bold(ui::FG).bg(color(ui::RAISE))
        } else {
            fg(ui::SECOND)
        };
        d.choice(
            format!("nav:{page:?}"),
            &text,
            style,
            ui::act(move |a| a.navigate(page)),
        );
        if on && let Some(line) = d.lines.last_mut() {
            line.push(crate::ui::Seg {
                col: 0,
                text: "▎".into(),
                style: fg(ui::ACCENT).bg(color(ui::RAISE)),
            });
        }
    }
    d
}

/// The boxed install status (and any active run) pinned under the navigation.
fn status_card(app: &App, width: u16, focus: &str) -> Doc {
    let mut d = Doc::new(width, focus, 0);
    if let Some(card) = pages::run::side_card(app) {
        d.panel("", ui::ACCENT, |d| {
            for line in card {
                d.muted(&ui::clip(&line, d.width as usize));
            }
        });
    } else if let Some(done_id) = app.done_run.as_deref()
        && let Some(record) = app.recent.iter().find(|r| r.id == done_id)
    {
        let name = if record.model_name.is_empty() {
            record.model.rsplit(['/', '\\']).next().unwrap_or_default()
        } else {
            &record.model_name
        };
        let target = record.id.clone();
        d.panel("", ui::GREEN, |d| {
            d.styled("DONE ✓", ui::bold(ui::GREEN));
            d.text(&pages::short_model(name));
            d.row(vec![ui::link(
                "nav:open-done",
                "Open result",
                ui::act(move |a| a.open_record(&target)),
            )]);
        });
    }
    let (status, hex) = status_line(app);
    let engine = app
        .report
        .as_ref()
        .map_or_else(|| "Draft".to_owned(), |r| r.engine_version.clone());
    d.panel("", ui::LINE, |d| {
        d.styled(&ui::clip(&format!("● {status}"), d.width as usize), fg(hex));
        d.muted(&engine);
        d.row(vec![ui::link(
            "nav:change-install",
            "Change install",
            ui::act(|a| a.open_install_settings()),
        )]);
    });
    d
}

fn compact_status_card(app: &App, width: u16, focus: &str, room: u16) -> Doc {
    let mut d = Doc::new(width, focus, 0);
    if room == 0 {
        return d;
    }
    let (status, hex) = status_line(app);
    d.styled(&ui::clip(&format!("● {status}"), width as usize), fg(hex));
    if room >= 2 {
        d.row(vec![ui::link(
            "nav:change-install",
            "Change install",
            ui::act(|a| a.open_install_settings()),
        )]);
    }
    d
}

impl App {
    pub fn open_install_settings(&mut self) {
        self.settings_tab = SettingsTab::Installation;
        self.navigate(Page::Settings);
    }

    fn toggle_guide(&mut self) {
        if self.page == Page::Guide {
            self.guide_back();
        } else {
            self.navigate(Page::Guide);
        }
    }

    /// Ctrl-R: the main action of the current page.
    fn primary_action(&mut self) {
        match self.page {
            Page::Optimize => self.request_run(),
            Page::Result => pages::result::run_this_plan(self),
            _ => {}
        }
    }
}

fn paint(frame: &mut Frame, doc: &Doc, area: Rect, scroll: usize, hits: &mut Vec<Hit>) {
    let buf = frame.buffer_mut();
    for (row, line) in doc
        .lines
        .iter()
        .enumerate()
        .skip(scroll)
        .take(area.height as usize)
    {
        let y = area.y + (row - scroll) as u16;
        for seg in line {
            if seg.col < area.width {
                buf.set_stringn(
                    area.x + seg.col,
                    y,
                    &seg.text,
                    (area.width - seg.col) as usize,
                    seg.style,
                );
            }
        }
    }
    for widget in &doc.widgets {
        let top = widget.line.max(scroll);
        let bottom = (widget.line + widget.height as usize).min(scroll + area.height as usize);
        let visible = if bottom > top && widget.col < area.width {
            Rect::new(
                area.x + widget.col,
                area.y + (top - scroll) as u16,
                widget.width.min(area.width - widget.col),
                (bottom - top) as u16,
            )
        } else {
            Rect::default()
        };
        hits.push(Hit {
            widget: widget.clone(),
            area: visible,
        });
    }
}

fn fill(frame: &mut Frame, area: Rect, hex: u32) {
    let buf = frame.buffer_mut();
    for y in area.top()..area.bottom() {
        for x in area.left()..area.right() {
            buf[(x, y)].reset();
            buf[(x, y)].set_style(Style::default().bg(color(hex)).fg(color(ui::FG)));
        }
    }
}

impl Screen {
    pub fn draw(&mut self, app: &mut App, frame: &mut Frame) {
        let full = frame.area();
        fill(frame, full, ui::BG);
        if full.width < 60 || full.height < 16 {
            let msg = "Enlarge the terminal to at least 60×16.";
            frame
                .buffer_mut()
                .set_stringn(0, 0, msg, full.width as usize, fg(ui::AMBER));
            self.hits.clear();
            return;
        }
        // Keep the focus on something real before anything is painted.
        let previous = app.focus.clone();
        self.layout(app, frame);
        let ids: Vec<&str> = self.hits.iter().map(|h| h.widget.id.as_str()).collect();
        let missing = !ids.iter().any(|id| *id == app.focus);
        if missing && !ids.is_empty() {
            let first = self
                .hits
                .iter()
                .find(|h| !h.widget.id.starts_with("nav:") && h.area.height > 0);
            app.focus = first.unwrap_or(&self.hits[0]).widget.id.clone();
        }
        if app.focus != previous || app.reveal {
            // Paint again with the focus highlight (and scrolled into view).
            fill(frame, full, ui::BG);
            self.layout(app, frame);
            app.reveal = false;
        }
    }

    fn layout(&mut self, app: &mut App, frame: &mut Frame) {
        let full = frame.area();
        self.hits.clear();
        let wide = full.width >= 104;
        let footer = 2u16;
        let mut nav_hits = Vec::new();
        let body = if wide {
            let side = 28u16;
            fill(frame, Rect::new(0, 0, side, full.height - footer), ui::SIDE);
            let doc = sidebar(app, side - 2, &app.focus);
            let available = full.height - footer;
            let nav_height = (doc.lines.len() as u16).min(available);
            paint(
                frame,
                &doc,
                Rect::new(1, 0, side - 2, nav_height),
                0,
                &mut nav_hits,
            );
            let room = available.saturating_sub(doc.lines.len() as u16);
            if room > 0 {
                let card = status_card(app, side - 2, &app.focus);
                if card.lines.len() as u16 <= room {
                    let tall = card.lines.len() as u16;
                    paint(
                        frame,
                        &card,
                        Rect::new(1, available - tall, side - 2, tall),
                        0,
                        &mut nav_hits,
                    );
                } else {
                    let compact = compact_status_card(app, side - 2, &app.focus, room);
                    let tall = (compact.lines.len() as u16).min(room);
                    if tall > 0 {
                        paint(
                            frame,
                            &compact,
                            Rect::new(1, available - tall, side - 2, tall),
                            0,
                            &mut nav_hits,
                        );
                    }
                }
            }
            Rect::new(side + 2, 1, full.width - side - 3, full.height - footer - 1)
        } else {
            let mut doc = Doc::new(full.width - 2, &app.focus, 0);
            let mut items = vec![Item::Text("BASALT FORGE".into(), ui::bold(ui::ACCENT))];
            for (page, label) in nav_items(app) {
                items.push(ui::tab(
                    format!("nav:{page:?}"),
                    &label,
                    app.page == page,
                    ui::act(move |a| a.navigate(page)),
                ));
            }
            doc.row(items);
            let height = (doc.lines.len() as u16).min(4);
            paint(
                frame,
                &doc,
                Rect::new(1, 0, full.width - 2, height),
                0,
                &mut nav_hits,
            );
            Rect::new(
                1,
                height + 1,
                full.width - 2,
                full.height - footer - height - 1,
            )
        };

        let width = body.width.min(150);
        let body = Rect::new(body.x, body.y, width, body.height);
        let mut doc = Doc::new(width, &app.focus, app.cursor);
        if app.modal.is_none() {
            pages::view(app, &mut doc);
            doc.gap();
            self.total = doc.lines.len();
            self.body_height = body.height as usize;
            if app.reveal
                && let Some(w) = doc.widgets.iter().find(|w| w.id == app.focus)
            {
                let line = doc.caret.map_or(w.line, |c| c.0);
                if line < app.scroll + 1 {
                    app.scroll = line.saturating_sub(2);
                } else if line + 2 > app.scroll + self.body_height {
                    app.scroll = line + 3 - self.body_height;
                }
            }
            app.scroll = app.scroll.min(self.total.saturating_sub(self.body_height));
            paint(frame, &doc, body, app.scroll, &mut self.hits);
            self.cursor(frame, &doc, body, app.scroll);
            if self.total > self.body_height {
                let h = body.height as usize;
                let size = (h * h / self.total).max(1);
                let at = app.scroll * (h - size) / (self.total - h).max(1);
                for y in 0..h {
                    let on = y >= at && y < at + size;
                    frame.buffer_mut().set_stringn(
                        full.width - 1,
                        body.y + y as u16,
                        if on { "┃" } else { "│" },
                        1,
                        fg(if on { ui::MUTED } else { ui::LINE }),
                    );
                }
            }
            self.hits.append(&mut nav_hits);
        } else {
            pages::view(app, &mut doc);
            // Dim the page behind the dialog; only the dialog takes input.
            let mut ignored = Vec::new();
            let mut behind = doc;
            behind.lines.truncate(app.scroll + body.height as usize);
            paint(frame, &behind, body, app.scroll, &mut ignored);
            let buf = frame.buffer_mut();
            for y in full.top()..full.bottom() {
                for x in full.left()..full.right() {
                    buf[(x, y)].set_fg(color(ui::DIM));
                }
            }
            self.modal(app, frame);
        }
        if app.modal.is_none() {
            self.dialog_title.clear();
        }
        self.footer(app, frame);
    }

    fn cursor(&self, frame: &mut Frame, doc: &Doc, area: Rect, scroll: usize) {
        if let Some((line, col)) = doc.caret
            && line >= scroll
            && line < scroll + area.height as usize
        {
            frame.set_cursor_position((area.x + col, area.y + (line - scroll) as u16));
        }
    }

    fn modal(&mut self, app: &mut App, frame: &mut Frame) {
        let full = frame.area();
        let picker = matches!(app.modal, Some(Modal::Picker));
        let width = full
            .width
            .saturating_sub(6)
            .min(if picker { 100 } else { 76 });
        let mut doc = Doc::new(width - 4, &app.focus, app.cursor);
        let title = pages::modal::view(app, &mut doc);
        let mut boxed = Doc::new(width, &app.focus, app.cursor);
        boxed.panel(&title, ui::ACCENT, |p| {
            p.lines = std::mem::take(&mut doc.lines);
            p.widgets = std::mem::take(&mut doc.widgets);
            p.caret = doc.caret;
        });
        let height = (boxed.lines.len() as u16).min(full.height - 2);
        let area = Rect::new(
            (full.width - width) / 2,
            (full.height - 2 - height) / 2,
            width,
            height,
        );
        fill(frame, area, ui::SIDE);
        self.total = boxed.lines.len();
        self.body_height = height as usize;
        // A new dialog opens at its top. After that it follows the focus only
        // when the focus moves, so manual scrolling is left alone.
        if self.dialog_title != title {
            self.dialog_title = title;
            self.dialog_scroll = 0;
            self.dialog_focus.clear();
        }
        // The Keys dialog is read from the top; other dialogs open showing the
        // control that Enter would activate.
        let follow = if self.dialog_focus.is_empty() {
            !matches!(app.modal, Some(Modal::Help))
        } else {
            app.reveal || self.dialog_focus != app.focus
        };
        if follow && let Some(widget) = boxed.widgets.iter().find(|w| w.id == app.focus) {
            let line = boxed.caret.map_or(widget.line, |c| c.0);
            if line < self.dialog_scroll + 1 {
                self.dialog_scroll = line.saturating_sub(2);
            } else if line + 2 > self.dialog_scroll + self.body_height {
                self.dialog_scroll = line + 3 - self.body_height;
            }
        }
        self.dialog_focus.clone_from(&app.focus);
        self.dialog_scroll = self.dialog_scroll.min(self.total - self.body_height);
        paint(frame, &boxed, area, self.dialog_scroll, &mut self.hits);
        self.cursor(frame, &boxed, area, self.dialog_scroll);
        if self.total > self.body_height {
            let size = (self.body_height * self.body_height / self.total).max(1);
            let at =
                self.dialog_scroll * (self.body_height - size) / (self.total - self.body_height);
            for row in 0..self.body_height {
                let on = row >= at && row < at + size;
                frame.buffer_mut().set_stringn(
                    area.right(),
                    area.y + row as u16,
                    if on { "┃" } else { "│" },
                    1,
                    fg(if on { ui::FG } else { ui::MUTED }),
                );
            }
        }
    }

    /// Scrolls whatever takes input: the open dialog, otherwise the page.
    fn scroll_input(&mut self, app: &mut App, lines: isize) {
        let end = self.total.saturating_sub(self.body_height);
        let at = if app.modal.is_some() {
            &mut self.dialog_scroll
        } else {
            &mut app.scroll
        };
        let before = *at;
        *at = at.saturating_add_signed(lines).min(end);
        if *at != before {
            self.layout_dirty = true;
        }
    }

    fn footer(&self, app: &App, frame: &mut Frame) {
        let full = frame.area();
        let y = full.height - 2;
        fill(frame, Rect::new(0, y, full.width, 2), ui::SIDE);
        let buf = frame.buffer_mut();
        if let Some(n) = &app.notice {
            let text = ui::clip(
                &n.text.replace('\n', " "),
                full.width.saturating_sub(2) as usize,
            );
            buf.set_stringn(
                1,
                y,
                text,
                full.width as usize - 1,
                fg(if n.error { ui::RED } else { ui::GREEN }),
            );
        } else if let Some(h) = &app.history_notice {
            buf.set_stringn(
                1,
                y,
                ui::clip(h, full.width as usize - 2),
                full.width as usize - 1,
                fg(ui::AMBER),
            );
        }
        let mut keys =
            String::from("Tab/↑↓ move  Enter select  PgUp/PgDn scroll  ? keys  Ctrl+Q quit");
        match app.page {
            Page::Optimize => keys.push_str("  Ctrl+R run  Ctrl+P preview"),
            Page::Settings => keys.push_str("  Ctrl+S save"),
            _ => {}
        }
        if app.modal.is_some() {
            keys = if self.total > self.body_height {
                "PgUp/PgDn scroll  Tab move  Enter select  Esc close".into()
            } else {
                "Tab/←→ move  Enter select  Esc close".into()
            };
        }
        let (status, hex) = status_line(app);
        let room = full.width as usize - 2;
        buf.set_stringn(1, y + 1, ui::clip(&keys, room), room, fg(ui::MUTED));
        if keys.width() + status.width() + 3 < room {
            buf.set_stringn(
                full.width - 1 - status.width() as u16,
                y + 1,
                status,
                status.width(),
                fg(hex),
            );
        }
    }

    fn focused(&self, app: &App) -> Option<usize> {
        self.hits.iter().position(|h| h.widget.id == app.focus)
    }

    fn step(&mut self, app: &mut App, delta: isize) {
        if self.hits.is_empty() {
            return;
        }
        let at = self.focused(app).map_or(0, |i| i as isize + delta);
        let next = at.rem_euclid(self.hits.len() as isize) as usize;
        app.focus = self.hits[next].widget.id.clone();
        app.cursor = usize::MAX;
        app.reveal = true;
        self.layout_dirty = true;
    }

    fn activate(&mut self, app: &mut App, action: Action) {
        action(app);
        app.reveal = true;
        self.layout_dirty = true;
    }

    /// True once since the last draw when an event changed the input targets.
    pub fn take_layout_dirty(&mut self) -> bool {
        std::mem::take(&mut self.layout_dirty)
    }

    pub fn paste(&mut self, app: &mut App, text: &str) {
        let Some(Kind::Field(spec)) = self.focused(app).map(|i| self.hits[i].widget.kind.clone())
        else {
            return;
        };
        let text = if spec.multiline {
            text.replace("\r\n", "\n").replace('\r', "\n")
        } else {
            text.trim_matches(['\r', '\n']).replace(['\r', '\n'], " ")
        };
        edit(app, &spec, |value, at| {
            for ch in text.chars().filter(|c| *c == '\n' || !c.is_control()) {
                value.insert(*at, ch);
                *at += 1;
            }
        });
        app.reveal = true;
        if spec.multiline {
            self.layout_dirty = true;
        }
    }

    pub fn mouse(&mut self, app: &mut App, mouse: MouseEvent) {
        match mouse.kind {
            MouseEventKind::ScrollUp => self.scroll_input(app, -3),
            MouseEventKind::ScrollDown => self.scroll_input(app, 3),
            MouseEventKind::Down(MouseButton::Left) => {
                let hit = self
                    .hits
                    .iter()
                    .find(|h| h.area.contains((mouse.column, mouse.row).into()))
                    .cloned();
                if let Some(hit) = hit {
                    app.focus = hit.widget.id.clone();
                    match hit.widget.kind {
                        Kind::Button(action) => self.activate(app, action),
                        Kind::Field(_) => {
                            app.cursor = usize::MAX;
                            app.reveal = true;
                        }
                    }
                }
            }
            _ => {}
        }
    }

    pub fn key(&mut self, app: &mut App, key: KeyEvent) {
        if key.kind == KeyEventKind::Release {
            return;
        }
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Char('q' | 'c') if ctrl => {
                if matches!(
                    app.modal,
                    Some(Modal::Confirm(
                        Confirm::StopAndClose | Confirm::DiscardAndClose
                    ))
                ) {
                    app.confirm_modal();
                } else {
                    app.request_quit();
                }
                return;
            }
            KeyCode::F(10) => return app.request_quit(),
            _ => {}
        }
        let current = self.focused(app).map(|i| self.hits[i].widget.kind.clone());
        if app.modal.is_some() {
            if key.code == KeyCode::Esc {
                app.close_modal();
                self.layout_dirty = true;
                return;
            }
        } else {
            match key.code {
                KeyCode::F(1) => {
                    app.toggle_guide();
                    self.layout_dirty = true;
                    return;
                }
                KeyCode::F(2) => {
                    app.navigate(Page::Optimize);
                    self.layout_dirty = true;
                    return;
                }
                KeyCode::F(3) => {
                    app.navigate(Page::Run);
                    self.layout_dirty = true;
                    return;
                }
                KeyCode::F(4) => {
                    app.navigate(Page::Runs);
                    self.layout_dirty = true;
                    return;
                }
                KeyCode::F(5) => {
                    app.navigate(Page::Hardware);
                    self.layout_dirty = true;
                    return;
                }
                KeyCode::F(6) => {
                    app.navigate(Page::Settings);
                    self.layout_dirty = true;
                    return;
                }
                KeyCode::F(8) if app.result.is_some() => {
                    app.navigate(Page::Result);
                    self.layout_dirty = true;
                    return;
                }
                KeyCode::Char('r') if ctrl => {
                    app.primary_action();
                    self.layout_dirty = true;
                    return;
                }
                KeyCode::Char('p') if ctrl => {
                    if app.page == Page::Optimize && pages::optimize::can_preview(app) {
                        app.preview();
                        self.layout_dirty = true;
                    }
                    return;
                }
                KeyCode::Char('s') if ctrl => {
                    if app.page == Page::Settings && app.settings_dirty() {
                        app.save_settings();
                        self.layout_dirty = true;
                    }
                    return;
                }
                KeyCode::Esc => {
                    if app.selected_trial.is_some() {
                        app.selected_trial = None;
                        self.layout_dirty = true;
                    } else if app.page == Page::Guide {
                        app.guide_back();
                        self.layout_dirty = true;
                    }
                    return;
                }
                _ => {}
            }
        }
        match key.code {
            KeyCode::Tab => return self.step(app, 1),
            KeyCode::BackTab => return self.step(app, -1),
            KeyCode::PageUp => {
                return self.scroll_input(app, -(self.body_height.saturating_sub(2) as isize));
            }
            KeyCode::PageDown => {
                return self.scroll_input(app, self.body_height.saturating_sub(2) as isize);
            }
            _ => {}
        }
        match current {
            Some(Kind::Field(spec)) => self.field_key(app, &spec, key),
            current => match key.code {
                KeyCode::Down | KeyCode::Right | KeyCode::Char('j' | 'l') => self.step(app, 1),
                KeyCode::Up | KeyCode::Left | KeyCode::Char('k' | 'h') => self.step(app, -1),
                KeyCode::Enter | KeyCode::Char(' ') => {
                    if let Some(Kind::Button(action)) = current {
                        self.activate(app, action);
                    }
                }
                KeyCode::Home => self.scroll_input(app, -(self.total as isize)),
                KeyCode::End => self.scroll_input(app, self.total as isize),
                KeyCode::Char('?') if app.modal.is_none() => {
                    app.open_modal(Modal::Help);
                    self.layout_dirty = true;
                }
                KeyCode::Char('q') if app.modal.is_none() => app.request_quit(),
                _ => {}
            },
        }
    }

    fn field_key(&mut self, app: &mut App, spec: &FieldSpec, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        app.reveal = true;
        match key.code {
            KeyCode::Char('u') if ctrl => edit(app, spec, |v, at| {
                v.clear();
                *at = 0;
            }),
            KeyCode::Char(c) if !ctrl => edit(app, spec, |v, at| {
                v.insert(*at, c);
                *at += 1;
            }),
            KeyCode::Backspace => edit(app, spec, |v, at| {
                if *at > 0 {
                    *at -= 1;
                    v.remove(*at);
                }
            }),
            KeyCode::Delete => edit(app, spec, |v, at| {
                if *at < v.len() {
                    v.remove(*at);
                }
            }),
            KeyCode::Left => edit(app, spec, |_, at| *at = at.saturating_sub(1)),
            KeyCode::Right => edit(app, spec, |v, at| *at = (*at + 1).min(v.len())),
            KeyCode::Home => edit(app, spec, |v, at| {
                *at = v[..*at]
                    .iter()
                    .rposition(|c| *c == '\n')
                    .map_or(0, |p| p + 1)
            }),
            KeyCode::End => edit(app, spec, |v, at| {
                *at = v[*at..]
                    .iter()
                    .position(|c| *c == '\n')
                    .map_or(v.len(), |p| *at + p)
            }),
            KeyCode::Enter if spec.multiline => edit(app, spec, |v, at| {
                v.insert(*at, '\n');
                *at += 1;
            }),
            KeyCode::Enter => match spec.submit.clone() {
                Some(action) => self.activate(app, action),
                None => self.step(app, 1),
            },
            KeyCode::Up => self.step(app, -1),
            KeyCode::Down => self.step(app, 1),
            _ => {}
        }
        if spec.changed.is_some() || spec.multiline {
            self.layout_dirty = true;
        }
    }
}

fn edit(app: &mut App, spec: &FieldSpec, change: impl FnOnce(&mut Vec<char>, &mut usize)) {
    let mut chars: Vec<char> = (spec.bind)(app).chars().collect();
    let mut at = app.cursor.min(chars.len());
    change(&mut chars, &mut at);
    app.cursor = at;
    let value: String = chars.into_iter().collect();
    let slot = (spec.bind)(app);
    if *slot != value {
        *slot = value;
        if let Some(changed) = spec.changed {
            changed(app);
        }
    }
}
