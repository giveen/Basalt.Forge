// GPUI owns focus, key dispatch and the platform input session. The parent owns form submission.
mod buffer;
mod layout;

use buffer::Buffer;
use gpui::{prelude::*, *};
use layout::{Field, Layout};
use std::{ops::Range, time::Duration};

#[derive(Clone, Debug)]
pub enum InputEvent {
    PasteImage(Image),
    Changed,
    Submit,
    Escape,
    Tab(bool),
    EmptyBackspace,
    Navigate(bool),
}

actions!(
    basalt_input,
    [Copy, Cut, Paste, SelectAll, Undo, Redo, CharacterPalette]
);

pub fn bindings(cx: &mut App) {
    let context = Some("BasaltInput");
    let cmd = if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    };
    cx.bind_keys([
        KeyBinding::new(&format!("{cmd}-a"), SelectAll, context),
        KeyBinding::new(&format!("{cmd}-x"), Cut, context),
        KeyBinding::new(&format!("{cmd}-c"), Copy, context),
        KeyBinding::new(&format!("{cmd}-v"), Paste, context),
        KeyBinding::new(&format!("{cmd}-z"), Undo, context),
        KeyBinding::new(&format!("{cmd}-shift-z"), Redo, context),
        KeyBinding::new("ctrl-cmd-space", CharacterPalette, context),
    ]);
    #[cfg(not(target_os = "macos"))]
    cx.bind_keys([KeyBinding::new("ctrl-y", Redo, context)]);
}

type Highlighter = fn(&str, TextRun) -> Vec<TextRun>;

pub struct Input {
    highlighter: Option<Highlighter>,
    right_aligned: bool,
    focus: FocusHandle,
    buffer: Buffer,
    placeholder: SharedString,
    read_only: bool,
    newline_on_enter: bool,
    mono: bool,
    replace_on_paste: bool,
    font_size: f32,
    row_limits: (usize, usize),
    line_height: Pixels,
    layout: Option<Layout>,
    dragging: bool,
    follow: bool,
    goal: Option<Pixels>,
    caret_visible: bool,
    blink: Option<Task<()>>,
}

impl EventEmitter<InputEvent> for Input {}

impl Focusable for Input {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Input {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            focus: cx.focus_handle(),
            buffer: Buffer::default(),
            placeholder: SharedString::default(),
            read_only: false,
            highlighter: None,
            right_aligned: false,
            newline_on_enter: false,
            mono: false,
            replace_on_paste: false,
            font_size: 15.,
            row_limits: (2, 8),
            line_height: px(24.),
            layout: None,
            dragging: false,
            follow: true,
            goal: None,
            caret_visible: true,
            blink: None,
        }
    }

    pub fn source(cx: &mut Context<Self>) -> Self {
        let mut input = Self::new(cx);
        input.set_multiline(true);
        input.read_only = true;
        input.mono = true;
        input.font_size = 12.5;
        input.line_height = px(21.25);
        input
    }
    pub fn text(&self) -> &str {
        self.buffer.text()
    }

    // Silent writes allow forms to normalize a value in response to Changed.
    pub fn set_text(&mut self, value: impl Into<String>, cx: &mut Context<Self>) {
        if self.buffer.reset(value.into()) {
            if self.read_only || self.highlighter.is_some() {
                self.buffer.select(0..0);
            }
            self.layout = None;
            self.reveal(cx);
        }
    }

    pub fn select_all(&mut self, cx: &mut Context<Self>) {
        self.buffer.select(0..self.text().len());
        self.reveal(cx);
    }
    pub fn placeholder(&mut self, hint: impl Into<String>, cx: &mut Context<Self>) {
        let hint = hint.into();
        if self.placeholder.as_ref() != hint {
            self.placeholder = hint.into();
            cx.notify();
        }
    }

    pub fn align_right(&mut self) {
        self.right_aligned = true;
    }
    pub fn code_editor(&mut self, highlighter: Highlighter) {
        self.newline_on_enter();
        self.mono = true;
        self.highlighter = Some(highlighter);
    }
    pub fn scroll_y(&self) -> Pixels {
        self.layout.as_ref().map_or(px(0.), |l| l.scroll.y)
    }
    pub fn jump_to_line(&mut self, line: usize, cx: &mut Context<Self>) {
        let offset = self
            .text()
            .split_inclusive('\n')
            .take(line.saturating_sub(1))
            .map(str::len)
            .sum();
        self.buffer.select(offset..offset);
        if let Some(layout) = self.layout.as_mut() {
            layout.scroll.y = self.line_height * line.saturating_sub(4);
        }
        self.reveal(cx);
    }
    pub fn set_row_limits(&mut self, min: usize, max: usize, height: f32) {
        self.line_height = px(height);
        self.row_limits = (min, max)
    }
    pub fn set_multiline(&mut self, enabled: bool) {
        if self.buffer.multiline != enabled {
            self.buffer.multiline = enabled;
            if !enabled && self.text().contains('\n') {
                self.buffer.reset(self.text().into());
            }
            self.layout = None;
        }
    }

    pub fn newline_on_enter(&mut self) {
        self.set_multiline(true);
        self.newline_on_enter = true;
    }

    pub fn replace_on_paste(&mut self) {
        self.replace_on_paste = true;
    }
    pub fn set_mono(&mut self, enabled: bool) {
        self.mono = enabled
    }
    pub fn set_font_size(&mut self, size: f32) {
        self.font_size = size
    }

    fn reveal(&mut self, cx: &mut Context<Self>) {
        self.follow = true;
        self.goal = None;
        self.caret_visible = true;
        self.blink = None;
        cx.notify();
    }

    fn edited(&mut self, cx: &mut Context<Self>) {
        self.reveal(cx);
        if self.buffer.marked.is_none() {
            cx.emit(InputEvent::Changed);
        }
    }

    fn insert(&mut self, text: &str, cx: &mut Context<Self>) {
        if self.buffer.replace(None, text, false, None) {
            self.edited(cx)
        }
    }

    fn copy(&self, cx: &mut Context<Self>) -> bool {
        let selection = self.buffer.selection();
        if selection.is_empty() {
            return false;
        }
        cx.write_to_clipboard(ClipboardItem::new_string(self.text()[selection].to_owned()));
        true
    }

    fn history(&mut self, redo: bool, cx: &mut Context<Self>) {
        if self.buffer.undo(redo) {
            self.edited(cx)
        }
    }

    fn hit(&self, p: Point<Pixels>) -> usize {
        let offset = self.layout.as_ref().map_or(0, |l| l.hit(p));
        self.text()
            .floor_char_boundary(offset.min(self.text().len()))
    }

    fn down(&mut self, e: &MouseDownEvent, w: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(w);
        let index = self.hit(e.position);
        self.dragging = true;
        match e.click_count {
            2 => self.buffer.select(self.buffer.word_at(index)),
            3.. => self.buffer.select(self.buffer.paragraph_at(index)),
            _ => self.buffer.move_to(index, e.modifiers.shift),
        }
        self.reveal(cx);
        cx.stop_propagation();
    }

    fn scroll(&mut self, e: &ScrollWheelEvent, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(l) = &mut self.layout
            && l.scroll_by(e.delta.pixel_delta(self.line_height))
        {
            self.follow = false;
            cx.stop_propagation();
            cx.notify();
        }
    }

    fn edge(&self, end: bool) -> usize {
        self.layout
            .as_ref()
            .map_or(if end { self.text().len() } else { 0 }, |l| {
                l.edge(self.buffer.caret(), end)
            })
    }

    fn key(&mut self, e: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let k = &e.keystroke;
        let m = k.modifiers;
        let key = k.key.as_str();
        if self.read_only && matches!(key, "enter" | "backspace" | "delete" | "tab" | "escape") {
            return;
        }
        let word = if cfg!(target_os = "macos") {
            m.alt
        } else {
            m.control
        };
        let line = cfg!(target_os = "macos") && m.platform;
        let mut goal = self.goal;
        match key {
            "enter" if (self.newline_on_enter || m.shift) && self.buffer.multiline => {
                self.insert("\n", cx)
            }
            "enter" => cx.emit(InputEvent::Submit),
            "escape" => cx.emit(InputEvent::Escape),
            "tab" if self.highlighter.is_some() && !m.shift => self.insert("  ", cx),
            "tab" => cx.emit(InputEvent::Tab(m.shift)),
            "backspace" if self.text().is_empty() => cx.emit(InputEvent::EmptyBackspace),
            "backspace" | "delete" => {
                let forward = key == "delete";
                if self.buffer.selection().is_empty() {
                    let index = if line {
                        self.edge(forward)
                    } else {
                        self.buffer.adjacent(forward, word)
                    };
                    self.buffer.move_to(index, true);
                }
                self.insert("", cx);
            }
            "left" | "right" if !line => self.buffer.horizontal(key == "right", word, m.shift),
            "home" | "end" | "left" | "right" => {
                let end = matches!(key, "right" | "end");
                let index = if m.control {
                    if end { self.text().len() } else { 0 }
                } else {
                    self.edge(end)
                };
                self.buffer.move_to(index, m.shift);
            }
            "up" | "down" if !self.buffer.multiline => cx.emit(InputEvent::Navigate(key == "down")),
            "up" | "down" => {
                let down = key == "down";
                let index = if line {
                    if down { self.text().len() } else { 0 }
                } else if let Some(layout) = &self.layout {
                    layout.vertical(self.buffer.caret(), down, &mut goal)
                } else {
                    return;
                };
                self.buffer.move_to(index, m.shift);
            }
            _ => return,
        }
        cx.stop_propagation();
        self.reveal(cx);
        if matches!(key, "up" | "down") {
            self.goal = goal;
        }
    }

    fn blink(&mut self, window: &Window, cx: &mut Context<Self>) {
        if !self.focus.is_focused(window) || !self.buffer.selection().is_empty() {
            self.blink = None;
            self.caret_visible = true;
        } else if self.blink.is_none() {
            self.blink = Some(cx.spawn_in(window, async move |this, cx| {
                Timer::after(Duration::from_millis(530)).await;
                let _ = this.update_in(cx, |input, w, cx| {
                    input.blink = None;
                    if input.focus.is_focused(w) && w.is_window_active() {
                        input.caret_visible = !input.caret_visible;
                        cx.notify();
                    }
                });
            }));
        }
    }
}

impl Render for Input {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.read_only {
            self.blink(window, cx);
        }
        div()
            .w_full()
            .min_w_0()
            .min_h(self.line_height)
            .overflow_hidden()
            .cursor_text()
            .font(if self.mono {
                crate::theme::mono_font()
            } else {
                font("Geist")
            })
            .text_size(px(self.font_size))
            .text_color(rgb(if self.read_only { 0xa6afb8 } else { 0xf0f2f4 }))
            .when(self.read_only || self.highlighter.is_some(), |d| d.h_full())
            .key_context("BasaltInput")
            .track_focus(&self.focus)
            .on_action(cx.listener(|input, _: &Copy, _, cx| {
                input.copy(cx);
            }))
            .on_action(cx.listener(|input, _: &Cut, _, cx| {
                if !input.read_only && input.copy(cx) {
                    input.insert("", cx)
                }
            }))
            .on_action(cx.listener(|input, _: &Paste, _, cx| {
                if input.read_only {
                    return;
                }
                let Some(item) = cx.read_from_clipboard() else {
                    return;
                };
                if let Some(value) = item.text() {
                    if input.replace_on_paste {
                        input.buffer.select(0..input.text().len());
                    }
                    input.insert(&value, cx)
                } else if let Some(ClipboardEntry::Image(image)) = item.entries().first() {
                    cx.emit(InputEvent::PasteImage(image.clone()));
                }
            }))
            .on_action(cx.listener(|input, _: &SelectAll, _, cx| {
                input.buffer.select(0..input.text().len());
                input.reveal(cx);
            }))
            .on_action(cx.listener(|input, _: &Undo, _, cx| input.history(false, cx)))
            .on_action(cx.listener(|input, _: &Redo, _, cx| input.history(true, cx)))
            .on_action(
                cx.listener(|_, _: &CharacterPalette, window, _| window.show_character_palette()),
            )
            .on_key_down(cx.listener(Self::key))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::down))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|input, _, _, _| input.dragging = false),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|input, _, _, _| input.dragging = false),
            )
            .on_scroll_wheel(cx.listener(Self::scroll))
            .child(Field(cx.entity()))
    }
}

impl EntityInputHandler for Input {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        actual: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let bytes = self.buffer.utf8(range);
        *actual = Some(self.buffer.utf16(bytes.clone()));
        Some(self.text()[bytes].into())
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let selection = self.buffer.selection();
        Some(UTF16Selection {
            reversed: self.buffer.caret() < selection.end,
            range: self.buffer.utf16(selection),
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.buffer
            .marked
            .clone()
            .map(|range| self.buffer.utf16(range))
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        if self.buffer.marked.take().is_some() {
            self.edited(cx)
        }
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.read_only && self.buffer.replace(range, text, false, None) {
            self.edited(cx)
        }
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selection: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.read_only && self.buffer.replace(range, text, true, selection) {
            self.edited(cx)
        }
    }

    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        _: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        Some(self.layout.as_ref()?.range_bounds(self.buffer.utf8(range)))
    }

    fn character_index_for_point(
        &mut self,
        p: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        self.layout.as_ref()?;
        let i = self.hit(p);
        Some(self.buffer.utf16(i..i).start)
    }
}
