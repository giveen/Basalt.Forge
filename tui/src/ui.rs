//! A small "document" layout layer over ratatui. A page builds lines of styled
//! text and focusable widgets; panels and columns are documents nested inside
//! other documents. The result scrolls, takes keyboard focus and mouse clicks.
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};

use ratatui::style::{Color, Modifier, Style};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::app::App;

pub const BG: u32 = 0x0a0c0f;
pub const SIDE: u32 = 0x0d0f12;
pub const WELL: u32 = 0x0c0e11;
pub const HOVER: u32 = 0x1c2026;
pub const LINE: u32 = 0x2a2f36;
pub const BORDER: u32 = 0x242931;
pub const CARD: u32 = 0x13161a;
pub const RAISE: u32 = 0x1e2228;
pub const TINT: u32 = 0x261a15;
pub const FG: u32 = 0xf0f2f4;
pub const SECOND: u32 = 0xa6afb8;
pub const SOFT: u32 = 0x9ba4ad;
pub const MUTED: u32 = 0x858f98;
pub const DIM: u32 = 0x747d86;
pub const ACCENT: u32 = 0xff7a3d;
pub const GREEN: u32 = 0x82d49c;
pub const AMBER: u32 = 0xe3b05e;
pub const RED: u32 = 0xef8074;

pub static TRUECOLOR: AtomicBool = AtomicBool::new(true);

pub fn color(hex: u32) -> Color {
    let [_, r, g, b] = hex.to_be_bytes();
    if TRUECOLOR.load(Ordering::Relaxed) {
        return Color::Rgb(r, g, b);
    }
    // Nearest xterm-256 entry: the grey ramp for near-neutral colours.
    let (max, min) = (r.max(g).max(b), r.min(g).min(b));
    if max - min < 24 {
        let grey = (u16::from(r) + u16::from(g) + u16::from(b)) / 3;
        return Color::Indexed(match grey {
            0..=7 => 16,
            248..=255 => 231,
            v => 232 + ((v - 8) / 10).min(23) as u8,
        });
    }
    let q = |v: u8| {
        if v < 48 {
            0
        } else if v < 115 {
            1
        } else {
            (v - 35) / 40
        }
    };
    Color::Indexed(16 + 36 * q(r) + 6 * q(g) + q(b))
}

pub fn fg(hex: u32) -> Style {
    Style::default().fg(color(hex))
}

pub fn bold(hex: u32) -> Style {
    fg(hex).add_modifier(Modifier::BOLD)
}

pub type Action = Rc<dyn Fn(&mut App)>;
pub type Binding = fn(&mut App) -> &mut String;

pub fn act(f: impl Fn(&mut App) + 'static) -> Action {
    Rc::new(f)
}

#[derive(Clone)]
pub struct FieldSpec {
    pub bind: Binding,
    pub multiline: bool,
    pub changed: Option<fn(&mut App)>,
    pub submit: Option<Action>,
}

#[derive(Clone)]
pub enum Kind {
    Button(Action),
    Field(FieldSpec),
}

#[derive(Clone)]
pub struct Widget {
    pub id: String,
    pub line: usize,
    pub col: u16,
    pub width: u16,
    pub height: u16,
    pub kind: Kind,
}

#[derive(Clone)]
pub struct Seg {
    pub col: u16,
    pub text: String,
    pub style: Style,
}

/// One inline item of a wrapping row.
pub enum Item {
    Button {
        id: String,
        label: String,
        style: Style,
        action: Action,
    },
    Text(String, Style),
    Disabled(String),
}

pub fn button(id: impl Into<String>, label: impl Into<String>, action: Action) -> Item {
    Item::Button {
        id: id.into(),
        label: format!("  {}  ", label.into()),
        style: fg(FG).bg(color(RAISE)),
        action,
    }
}

pub fn primary(id: impl Into<String>, label: impl Into<String>, action: Action) -> Item {
    Item::Button {
        id: id.into(),
        label: format!("  {}  ", label.into()),
        style: Style::default()
            .fg(color(BG))
            .bg(color(ACCENT))
            .add_modifier(Modifier::BOLD),
        action,
    }
}

pub fn danger(id: impl Into<String>, label: impl Into<String>, action: Action) -> Item {
    Item::Button {
        id: id.into(),
        label: format!("  {}  ", label.into()),
        style: fg(RED).bg(color(RAISE)),
        action,
    }
}

pub fn link(id: impl Into<String>, label: impl Into<String>, action: Action) -> Item {
    Item::Button {
        id: id.into(),
        label: label.into(),
        style: fg(ACCENT).add_modifier(Modifier::UNDERLINED),
        action,
    }
}

pub fn chip(id: impl Into<String>, label: &str, on: bool, action: Action) -> Item {
    Item::Button {
        id: id.into(),
        label: format!(" {} {label} ", if on { "●" } else { "○" }),
        style: if on {
            bold(ACCENT).bg(color(TINT))
        } else {
            fg(SECOND).bg(color(RAISE))
        },
        action,
    }
}

pub fn tab(id: impl Into<String>, label: &str, on: bool, action: Action) -> Item {
    Item::Button {
        id: id.into(),
        label: format!(" {label} "),
        style: if on {
            bold(ACCENT).add_modifier(Modifier::UNDERLINED)
        } else {
            fg(MUTED)
        },
        action,
    }
}

pub fn wrap(text: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut out = Vec::new();
    for raw in text.split('\n') {
        let raw = clean(raw);
        let (mut line, mut used) = (String::new(), 0);
        for word in raw.split_inclusive(' ') {
            let w = word.width();
            if used + word.trim_end().width() > width && used > 0 {
                out.push(line.trim_end().to_owned());
                line.clear();
                used = 0;
            }
            if w <= width {
                line.push_str(word);
                used += w;
                continue;
            }
            for ch in word.chars() {
                let cw = ch.width().unwrap_or(0);
                if used + cw > width {
                    out.push(std::mem::take(&mut line));
                    used = 0;
                }
                line.push(ch);
                used += cw;
            }
        }
        out.push(line.trim_end().to_owned());
    }
    out
}

/// Text from logs and result files must never carry terminal control codes.
pub fn clean(text: &str) -> String {
    text.chars()
        .filter_map(|c| match c {
            '\t' => Some(' '),
            c if c.is_control() => None,
            '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' => None,
            c => Some(c),
        })
        .collect()
}

pub fn clip(text: &str, width: usize) -> String {
    let text = clean(text);
    if text.width() <= width {
        return text;
    }
    let mut out = String::new();
    let mut used = 1;
    for ch in text.chars() {
        used += ch.width().unwrap_or(0);
        if used > width {
            break;
        }
        out.push(ch);
    }
    out.push('…');
    out
}

#[derive(Default)]
pub struct Doc {
    pub width: u16,
    pub lines: Vec<Vec<Seg>>,
    pub widgets: Vec<Widget>,
    pub focus: String,
    /// Cursor position within the focused text field.
    pub cursor: usize,
    /// Screen position of the text cursor, in document coordinates.
    pub caret: Option<(usize, u16)>,
}

impl Doc {
    pub fn new(width: u16, focus: &str, cursor: usize) -> Self {
        Doc {
            width: width.max(8),
            focus: focus.to_owned(),
            cursor,
            ..Doc::default()
        }
    }

    pub fn sub(&self, width: u16) -> Doc {
        Doc::new(width, &self.focus, self.cursor)
    }

    fn push(&mut self, col: u16, text: impl Into<String>, style: Style) {
        let text = text.into();
        if let Some(line) = self.lines.last_mut() {
            line.push(Seg { col, text, style });
        }
    }

    pub fn gap(&mut self) {
        self.lines.push(Vec::new());
    }

    pub fn styled(&mut self, text: &str, style: Style) {
        for line in wrap(text, self.width as usize) {
            self.gap();
            self.push(0, line, style);
        }
    }

    pub fn text(&mut self, text: &str) {
        self.styled(text, fg(SECOND));
    }
    pub fn muted(&mut self, text: &str) {
        self.styled(text, fg(MUTED));
    }
    pub fn warn(&mut self, text: &str) {
        self.styled(text, fg(AMBER));
    }
    pub fn error(&mut self, text: &str) {
        self.styled(text, fg(RED));
    }

    pub fn title(&mut self, text: &str) {
        self.styled(text, bold(FG));
    }

    pub fn heading(&mut self, text: &str) {
        self.gap();
        self.styled(&text.to_uppercase(), bold(MUTED));
    }

    /// Verbatim lines (logs, JSON, commands), wrapped but never reflowed.
    pub fn code(&mut self, text: &str) {
        let width = self.width.saturating_sub(2) as usize;
        for raw in text.split('\n') {
            for line in wrap(raw, width) {
                self.gap();
                self.push(0, "│", fg(LINE));
                self.push(2, line, fg(SOFT));
            }
        }
    }

    /// A label column followed by a wrapped value.
    pub fn pair(&mut self, label: &str, value: &str, style: Style) {
        let left = (self.width / 3).clamp(8, 26);
        let lines = wrap(value, self.width.saturating_sub(left + 1) as usize);
        for (i, line) in lines.into_iter().enumerate() {
            self.gap();
            if i == 0 {
                self.push(0, clip(label, left as usize), fg(MUTED));
            }
            self.push(left + 1, line, style);
        }
    }

    pub fn row(&mut self, items: Vec<Item>) {
        if items.is_empty() {
            return;
        }
        self.gap();
        let mut col = 0u16;
        for item in items {
            let (label, style, widget) = match item {
                Item::Button {
                    id,
                    label,
                    style,
                    action,
                } => (label, style, Some((id, action))),
                Item::Text(text, style) => (text, style, None),
                Item::Disabled(text) => (format!("  {text}  "), fg(DIM).bg(color(WELL)), None),
            };
            let label = clip(&label, self.width as usize);
            let w = label.width() as u16;
            if col > 0 && col + w > self.width {
                self.gap();
                col = 0;
            }
            if let Some((id, action)) = widget {
                let style = if id == self.focus {
                    style.add_modifier(Modifier::REVERSED | Modifier::BOLD)
                } else {
                    style
                };
                self.widgets.push(Widget {
                    id,
                    line: self.lines.len() - 1,
                    col,
                    width: w,
                    height: 1,
                    kind: Kind::Button(action),
                });
                self.push(col, label, style);
            } else {
                self.push(col, label, style);
            }
            col += w + 2;
        }
    }

    pub fn button(&mut self, id: impl Into<String>, label: impl Into<String>, action: Action) {
        self.row(vec![button(id, label, action)]);
    }

    pub fn check(&mut self, id: &str, label: &str, on: bool, action: Action) {
        self.row(vec![Item::Button {
            id: id.to_owned(),
            label: format!("[{}] {label}", if on { "x" } else { " " }),
            style: fg(if on { FG } else { SECOND }),
            action,
        }]);
    }

    /// Full-width clickable line, used for list and table rows.
    pub fn choice(&mut self, id: impl Into<String>, label: &str, style: Style, action: Action) {
        let id = id.into();
        let label = clip(label, self.width as usize);
        let style = if id == self.focus {
            style.bg(color(HOVER)).add_modifier(Modifier::BOLD)
        } else {
            style
        };
        let pad = " ".repeat((self.width as usize).saturating_sub(label.width()));
        self.gap();
        self.widgets.push(Widget {
            id,
            line: self.lines.len() - 1,
            col: 0,
            width: self.width,
            height: 1,
            kind: Kind::Button(action),
        });
        self.push(0, label + &pad, style);
    }

    pub fn field(&mut self, id: &str, label: &str, value: &str, hint: &str, spec: FieldSpec) {
        let focused = id == self.focus;
        if !label.is_empty() {
            self.styled(label, if focused { bold(ACCENT) } else { fg(SECOND) });
        }
        let inner = self.width.saturating_sub(2).max(4) as usize;
        let chars: Vec<char> = value.chars().collect();
        let cursor = if focused {
            self.cursor.min(chars.len())
        } else {
            0
        };
        // Split into display rows and find where the cursor falls.
        let mut rows = vec![String::new()];
        let (mut used, mut caret) = (0usize, (0usize, 0usize));
        for (i, &ch) in chars.iter().enumerate() {
            if ch == '\n' && spec.multiline {
                if i == cursor {
                    caret = (rows.len() - 1, used);
                }
                rows.push(String::new());
                used = 0;
                continue;
            }
            let ch = if ch.is_control() { ' ' } else { ch };
            let cw = ch.width().unwrap_or(0);
            if spec.multiline && used + cw >= inner {
                rows.push(String::new());
                used = 0;
            }
            if i == cursor {
                caret = (rows.len() - 1, used);
            }
            rows.last_mut().unwrap().push(ch);
            used += cw;
        }
        if cursor == chars.len() {
            caret = (rows.len() - 1, used);
        }
        // A single-line field scrolls sideways to keep the cursor visible.
        let mut skip = 0;
        if !spec.multiline && caret.1 >= inner {
            skip = caret.1 + 1 - inner;
            // Start at a character boundary so a wide character is not
            // half-skipped and the cursor stays aligned with the text.
            let mut at = 0;
            for ch in rows[caret.0].chars() {
                at += ch.width().unwrap_or(0);
                if at >= skip {
                    break;
                }
            }
            skip = at;
        }
        if spec.multiline {
            while rows.len() < 3 {
                rows.push(String::new());
            }
        }
        let base = Style::default().bg(color(if focused { HOVER } else { WELL }));
        let first = self.lines.len();
        let height = rows.len() as u16;
        for (r, row) in rows.iter().enumerate() {
            let mut shown = String::new();
            let (mut at, mut w) = (0, 0);
            for ch in row.chars() {
                let cw = ch.width().unwrap_or(0);
                if at >= skip && w + cw <= inner {
                    shown.push(ch);
                    w += cw;
                }
                at += cw;
            }
            let mut style = base.fg(color(FG));
            if value.is_empty() && r == 0 {
                shown = clip(hint, inner);
                w = shown.width();
                style = base.fg(color(DIM));
            }
            self.gap();
            self.push(0, if focused { "▌" } else { " " }, base.fg(color(ACCENT)));
            self.push(1, shown + &" ".repeat(inner.saturating_sub(w) + 1), style);
        }
        if focused {
            self.caret = Some((first + caret.0, 1 + (caret.1 - skip) as u16));
        }
        self.widgets.push(Widget {
            id: id.to_owned(),
            line: first,
            col: 0,
            width: self.width,
            height,
            kind: Kind::Field(spec),
        });
    }

    /// Splice a finished sub-document in at the given column, starting at `top`.
    fn place(&mut self, child: Doc, top: usize, left: u16) {
        while self.lines.len() < top + child.lines.len() {
            self.gap();
        }
        for (i, line) in child.lines.into_iter().enumerate() {
            self.lines[top + i].extend(line.into_iter().map(|mut s| {
                s.col += left;
                s
            }));
        }
        self.widgets.extend(child.widgets.into_iter().map(|mut w| {
            w.line += top;
            w.col += left;
            w
        }));
        if let Some((line, col)) = child.caret {
            self.caret = Some((line + top, col + left));
        }
    }

    /// Append a sub-document shifted right.
    pub fn indent(&mut self, child: Doc, left: u16) {
        let top = self.lines.len();
        self.place(child, top, left);
    }

    /// A filled card with a title.
    pub fn panel(&mut self, title: &str, border: u32, body: impl FnOnce(&mut Doc)) {
        self.panel_with(title, None, border, body);
    }

    /// A card with a control (such as "Help") at the right of its title line.
    pub fn panel_with(
        &mut self,
        title: &str,
        action: Option<Item>,
        border: u32,
        body: impl FnOnce(&mut Doc),
    ) {
        let width = self.width;
        let border = if border == LINE { BORDER } else { border };
        let mut inner = self.sub(width.saturating_sub(4));
        body(&mut inner);
        let title = if title.is_empty() {
            String::new()
        } else {
            format!(" {} ", clip(title, width.saturating_sub(16) as usize))
        };
        let top = self.lines.len();
        self.gap();
        self.push(0, "╭─", fg(border));
        self.push(2, title.clone(), bold(FG));
        let used = 2 + title.width() as u16;
        self.push(
            used,
            format!("{}╮", "─".repeat(width.saturating_sub(used + 1) as usize)),
            fg(border),
        );
        if let Some(action) = action {
            let mut side = self.sub(12);
            side.row(vec![action]);
            self.place(side, top, width.saturating_sub(14));
        }
        let body_lines = inner.lines.len();
        self.place(inner, top + 1, 2);
        for i in 0..body_lines {
            self.lines[top + 1 + i].push(Seg {
                col: 0,
                text: "│".into(),
                style: fg(border),
            });
            self.lines[top + 1 + i].push(Seg {
                col: width - 1,
                text: "│".into(),
                style: fg(border),
            });
        }
        self.gap();
        self.push(
            0,
            format!("╰{}╯", "─".repeat(width.saturating_sub(2) as usize)),
            fg(border),
        );
        // The card colour goes underneath; text drawn over it keeps it.
        let fill = " ".repeat(width as usize);
        for line in &mut self.lines[top..] {
            line.insert(
                0,
                Seg {
                    col: 0,
                    text: fill.clone(),
                    style: Style::default().bg(color(CARD)),
                },
            );
        }
    }

    /// Page heading: title and subtitle on the left, actions at the top right.
    pub fn header(&mut self, title: &str, subtitle: &str, actions: Vec<Item>) {
        let needed: usize = actions
            .iter()
            .map(|item| match item {
                Item::Button { label, .. } => label.width() + 2,
                Item::Text(text, _) => text.width() + 2,
                Item::Disabled(text) => text.width() + 6,
            })
            .sum::<usize>()
            .saturating_sub(2);
        let width = self.width as usize;
        let inline = needed > 0 && title.width() + needed + 4 <= width;
        let top = self.lines.len();
        if inline {
            let mut side = self.sub(needed as u16);
            side.width = needed as u16;
            side.row(actions);
            self.gap();
            self.push(0, clip(title, width), bold(FG));
            self.place(side, top, (width - needed) as u16);
            self.styled(subtitle, fg(MUTED));
        } else {
            self.title(title);
            self.styled(subtitle, fg(MUTED));
            self.row(actions);
        }
    }

    /// A grid of selectable cards, each a title over a short description.
    pub fn cards(&mut self, id: &str, columns: usize, items: Vec<(String, String, bool, Action)>) {
        let columns = columns.clamp(1, items.len().max(1));
        let width = (self.width as usize + 1) / columns - 1;
        let mut items = items.into_iter().enumerate().peekable();
        while items.peek().is_some() {
            let group: Vec<_> = items.by_ref().take(columns).collect();
            let texts: Vec<Vec<String>> = group
                .iter()
                .map(|(_, c)| wrap(&c.1, width.saturating_sub(4)))
                .collect();
            let body = texts.iter().map(Vec::len).max().unwrap_or(1);
            let top = self.lines.len();
            for _ in 0..body + 3 {
                self.gap();
            }
            for (slot, ((index, (title, _, on, action)), text)) in
                group.into_iter().zip(texts).enumerate()
            {
                let key = format!("{id}:{index}");
                let focused = key == self.focus;
                let left = (slot * (width + 1)) as u16;
                let back = color(if on {
                    TINT
                } else if focused {
                    HOVER
                } else {
                    CARD
                });
                let edge = fg(if focused {
                    FG
                } else if on {
                    ACCENT
                } else {
                    BORDER
                })
                .bg(back);
                let inner = width.saturating_sub(2);
                let mut put = |line: usize, col: u16, text: String, style: Style| {
                    self.lines[line].push(Seg { col, text, style });
                };
                put(top, left, format!("╭{}╮", "─".repeat(inner)), edge);
                for row in 0..=body {
                    put(
                        top + 1 + row,
                        left,
                        format!("│{}│", " ".repeat(inner)),
                        edge,
                    );
                }
                put(
                    top + body + 2,
                    left,
                    format!("╰{}╯", "─".repeat(inner)),
                    edge,
                );
                let mark = if on { "● " } else { "  " };
                put(
                    top + 1,
                    left + 2,
                    clip(&format!("{mark}{title}"), width.saturating_sub(4)),
                    bold(if on { ACCENT } else { FG }).bg(back),
                );
                for (row, line) in text.into_iter().enumerate() {
                    put(top + 2 + row, left + 2, line, fg(SECOND).bg(back));
                }
                self.widgets.push(Widget {
                    id: key,
                    line: top,
                    col: left,
                    width: width as u16,
                    height: body as u16 + 3,
                    kind: Kind::Button(action),
                });
            }
        }
    }

    /// Headline numbers side by side.
    pub fn tiles(&mut self, items: &[(String, String, u32)]) {
        if items.is_empty() {
            return;
        }
        let columns = if self.width >= 48 {
            items.len().min(3)
        } else {
            1
        };
        for group in items.chunks(columns) {
            let width = (self.width as usize + 1) / group.len() - 1;
            let top = self.lines.len();
            self.gap();
            self.gap();
            for (slot, (label, value, hex)) in group.iter().enumerate() {
                let left = (slot * (width + 1)) as u16;
                let back = Style::default().bg(color(WELL));
                for (row, text, style) in [
                    (0, label.as_str(), bold(*hex)),
                    (1, value.as_str(), bold(FG)),
                ] {
                    self.lines[top + row].push(Seg {
                        col: left,
                        text: " ".repeat(width),
                        style: back,
                    });
                    self.lines[top + row].push(Seg {
                        col: left + 2,
                        text: clip(text, width.saturating_sub(3)),
                        style: style.bg(color(WELL)),
                    });
                }
            }
        }
    }

    /// Two columns when there is room, stacked otherwise.
    pub fn columns(
        &mut self,
        left_share: u16,
        left: impl FnOnce(&mut Doc),
        right: impl FnOnce(&mut Doc),
    ) {
        if self.width < 100 {
            left(self);
            right(self);
            return;
        }
        let lw = (self.width - 2) * left_share / 100;
        let mut a = self.sub(lw);
        let mut b = self.sub(self.width - 2 - lw);
        left(&mut a);
        right(&mut b);
        let top = self.lines.len();
        self.place(a, top, 0);
        self.place(b, top, lw + 2);
    }

    /// A column table; the first column absorbs spare width and all columns
    /// shrink together when the terminal is narrower than the requested layout.
    pub fn table_line(&self, widths: &[u16], cells: &[String]) -> String {
        if widths.is_empty() {
            return String::new();
        }
        let gaps = widths.len().saturating_sub(1) as u16;
        let available = self.width.saturating_sub(gaps).max(1);
        let desired: u16 = widths.iter().sum();
        let cols: Vec<u16> = if desired <= available {
            let mut cols = widths.to_vec();
            cols[0] += available - desired;
            cols
        } else {
            let scaled: Vec<u16> = widths
                .iter()
                .map(|w| (u32::from(*w) * u32::from(available) / u32::from(desired)) as u16)
                .map(|w| w.max(1))
                .collect();
            let used: u16 = scaled.iter().sum();
            let mut cols = scaled;
            cols[0] += available.saturating_sub(used);
            cols
        };
        let mut out = String::new();
        for (i, cell) in cells.iter().enumerate() {
            let w = cols.get(i).copied().unwrap_or(0) as usize;
            let cell = clip(cell, w);
            out.push_str(&cell);
            out.push_str(&" ".repeat(w.saturating_sub(cell.width()) + 1));
        }
        out.truncate(out.trim_end().len());
        out
    }

    /// Horizontal bar with its label and value.
    pub fn bar(&mut self, label: &str, value: &str, fraction: f64, hex: u32) {
        let left = (self.width / 4).clamp(6, 28);
        let right = 14u16.min(self.width / 3);
        let space = self.width.saturating_sub(left + right + 2) as usize;
        let filled = (fraction.clamp(0.0, 1.0) * space as f64).round() as usize;
        self.gap();
        self.push(0, clip(label, left as usize), fg(SECOND));
        self.push(left + 1, "█".repeat(filled), fg(hex));
        self.push(
            left + 1 + filled as u16,
            "░".repeat(space - filled),
            fg(LINE),
        );
        self.push(self.width - right, clip(value, right as usize), fg(FG));
    }
}
