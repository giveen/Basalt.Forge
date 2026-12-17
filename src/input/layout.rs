// Text measurement, selection, hit testing and IME bounds share one set of wrapped rows.
use super::Input;
use gpui::*;
use std::ops::Range;

#[cfg(test)]
const LINE: Pixels = px(24.);
const CARET: Pixels = px(1.5);

pub(super) struct Field(pub Entity<Input>);

struct Row {
    line: usize,
    offset: usize,
    bytes: Range<usize>,
    x: Pixels,
}

pub(super) struct Layout {
    height: Pixels,
    bounds: Bounds<Pixels>,
    lines: Vec<WrappedLine>,
    rows: Vec<Row>,
    pub scroll: Point<Pixels>,
    max_scroll: Point<Pixels>,
}

impl Layout {
    fn new(
        lines: Vec<WrappedLine>,
        bounds: Bounds<Pixels>,
        previous: Point<Pixels>,
        height: Pixels,
    ) -> Self {
        let mut rows = vec![];
        let mut width = Pixels::ZERO;
        let mut offset = 0;
        for (i, line) in lines.iter().enumerate() {
            let mut start = 0;
            let mut x = Pixels::ZERO;
            for b in line.wrap_boundaries() {
                let glyph = &line.runs()[b.run_ix].glyphs[b.glyph_ix];
                rows.push(Row {
                    line: i,
                    offset,
                    bytes: offset + start..offset + glyph.index,
                    x,
                });
                start = glyph.index;
                x = glyph.position.x;
            }
            rows.push(Row {
                line: i,
                offset,
                bytes: offset + start..offset + line.len(),
                x,
            });
            offset += line.len() + 1;
            width = width.max(line.width());
        }
        let max_scroll = point(
            (width + CARET - bounds.size.width).max(px(0.)),
            (height * rows.len() - bounds.size.height).max(px(0.)),
        );
        let scroll = point(previous.x.min(max_scroll.x), previous.y.min(max_scroll.y));
        Self {
            bounds,
            lines,
            rows,
            scroll,
            max_scroll,
            height,
        }
    }

    pub fn scroll_by(&mut self, delta: Point<Pixels>) -> bool {
        let old = self.scroll;
        self.scroll.x = (old.x - delta.x).clamp(px(0.), self.max_scroll.x);
        self.scroll.y = (old.y - delta.y).clamp(px(0.), self.max_scroll.y);
        old != self.scroll
    }

    fn row_for(&self, index: usize) -> usize {
        self.rows
            .partition_point(|row| row.bytes.start <= index)
            .saturating_sub(1)
    }

    fn x(&self, row: &Row, index: usize) -> Pixels {
        let line = &self.lines[row.line].unwrapped_layout;
        line.x_for_index(index.saturating_sub(row.offset)) - row.x
    }

    fn position(&self, index: usize) -> Point<Pixels> {
        let i = self.row_for(index);
        point(self.x(&self.rows[i], index), self.height * i)
    }

    fn reveal(&mut self, index: usize) {
        let p = self.position(index);
        self.scroll.x =
            follow(self.scroll.x, p.x, CARET, self.bounds.size.width).min(self.max_scroll.x);
        self.scroll.y =
            follow(self.scroll.y, p.y, self.height, self.bounds.size.height).min(self.max_scroll.y);
    }

    pub fn range_bounds(&self, range: Range<usize>) -> Bounds<Pixels> {
        let start = self.position(range.start);
        let end = self.position(range.end);
        let right = if start.y == end.y {
            end.x
        } else {
            self.bounds.size.width
        };
        Bounds::new(
            self.bounds.origin + start - self.scroll,
            size((right - start.x).max(CARET), self.height),
        )
    }

    fn index_at(&self, i: usize, x: Pixels) -> usize {
        let row = &self.rows[i];
        let line = &self.lines[row.line].unwrapped_layout;
        let local = line.closest_index_for_x(row.x + x);
        (row.offset + local).clamp(row.bytes.start, row.bytes.end)
    }

    pub fn hit(&self, position: Point<Pixels>) -> usize {
        let p = position - self.bounds.origin + self.scroll;
        if p.y < px(0.) {
            return 0;
        }
        let i = (p.y / self.height) as usize;
        if i >= self.rows.len() {
            return self.rows.last().map_or(0, |r| r.bytes.end);
        }
        self.index_at(i, p.x)
    }

    pub fn vertical(&self, caret: usize, down: bool, goal: &mut Option<Pixels>) -> usize {
        let i = self.row_for(caret);
        let x = *goal.get_or_insert_with(|| self.x(&self.rows[i], caret));
        if down {
            if i + 1 == self.rows.len() {
                self.rows[i].bytes.end
            } else {
                self.index_at(i + 1, x)
            }
        } else if i == 0 {
            0
        } else {
            self.index_at(i - 1, x)
        }
    }

    pub fn edge(&self, caret: usize, end: bool) -> usize {
        let row = &self.rows[self.row_for(caret)];
        if end { row.bytes.end } else { row.bytes.start }
    }

    fn draw(&self, input: &Input, window: &mut Window, cx: &mut App) {
        let focused = input.focus.is_focused(window);
        let range = input.buffer.selection();
        let origin = self.bounds.origin - self.scroll;
        if !range.is_empty() {
            for (i, r) in self.rows.iter().enumerate() {
                if range.start > r.bytes.end || range.end <= r.bytes.start {
                    continue;
                }
                let left = self.x(r, range.start.max(r.bytes.start));
                let right = self.x(r, range.end.min(r.bytes.end));
                let pos = origin + point(left, self.height * i);
                let selection = Bounds::new(pos, size((right - left).max(px(3.)), self.height));
                window.paint_quad(fill(
                    selection,
                    rgba(if focused { 0xff7a3d59 } else { 0x59616b85 }),
                ));
            }
        }
        let mut pos = origin;
        for (index, line) in self.lines.iter().enumerate() {
            let height = line.size(self.height).height;
            if pos.y > self.bounds.bottom() {
                break;
            }
            if input.read_only && pos.y + height >= self.bounds.top() {
                let value: SharedString = (index + 1).to_string().into();
                let mut run = window.text_style().to_run(value.len());
                run.color = rgb(0x858f98).into();
                let number =
                    window
                        .text_system()
                        .shape_line(value, px(input.font_size), &[run], None);
                let _ = number.paint(
                    point(self.bounds.left() - px(14.) - number.width, pos.y),
                    self.height,
                    window,
                    cx,
                );
            }
            if pos.y + height >= self.bounds.top()
                && let Err(e) = line.paint(pos, self.height, TextAlign::Left, None, window, cx)
            {
                eprintln!("Could not paint input: {e}");
            }
            pos.y += height;
        }
        if !input.read_only && focused && range.is_empty() && input.caret_visible {
            let pos = origin + self.position(input.buffer.caret());
            window.paint_quad(fill(
                Bounds::new(
                    pos + point(px(0.), px(1.)),
                    size(CARET, self.height - px(2.)),
                ),
                rgb(0xf0f2f4),
            ));
        }
    }
}

fn follow(scroll: Pixels, position: Pixels, extent: Pixels, viewport: Pixels) -> Pixels {
    scroll.min(position).max(position + extent - viewport)
}

#[derive(Clone)]
pub(super) struct DisplayText {
    value: SharedString,
    runs: Vec<TextRun>,
    size: Pixels,
    multiline: bool,
    source: bool,
}

impl DisplayText {
    fn new(input: &Input, window: &Window) -> Self {
        let placeholder = input.text().is_empty();
        let value = if placeholder {
            input.placeholder.clone()
        } else {
            input.text().to_owned().into()
        };
        let mut run = window.text_style().to_run(value.len());
        if placeholder {
            run.color = rgb(0x858f98).into();
        }
        let mut runs = vec![];
        if let Some(marked) = &input.buffer.marked {
            if marked.start != 0 {
                runs.push(TextRun {
                    len: marked.start,
                    ..run.clone()
                });
            }
            let underline = UnderlineStyle {
                thickness: px(1.),
                color: Some(run.color),
                wavy: false,
            };
            runs.push(TextRun {
                len: marked.len(),
                underline: Some(underline),
                ..run.clone()
            });
            run.len = value.len() - marked.end;
        }
        if let Some(highlight) = input
            .highlighter
            .filter(|_| !placeholder && input.buffer.marked.is_none())
        {
            runs = highlight(&value, run);
        } else {
            runs.push(run);
        }
        Self {
            value,
            runs,
            size: px(input.font_size),
            multiline: input.buffer.multiline && input.highlighter.is_none(),
            source: input.read_only,
        }
    }

    fn shape(&self, width: Pixels, window: &Window) -> Vec<WrappedLine> {
        let wrap = (self.multiline && !self.source).then_some((width - CARET).max(self.size));
        let mut lines = window
            .text_system()
            .shape_text(self.value.clone(), self.size, &self.runs, wrap, None)
            .expect("valid UTF-8 input text and runs")
            .into_vec();
        if self.source {
            for line in &mut lines {
                if line.width() > width {
                    **line = std::sync::Arc::new(wrap_source(line, width));
                }
            }
        }
        lines
    }
}

// Match pre-wrap in the source viewer. Prefer Unicode line breaks and split an
// oversized token only when needed. Keep the original offsets for selection.
fn wrap_source(line: &WrappedLine, width: Pixels) -> WrappedLineLayout {
    let mut layout = WrappedLineLayout {
        unwrapped_layout: line.unwrapped_layout.clone(),
        wrap_width: Some(width),
        ..Default::default()
    };
    let text = line.text.as_bytes();
    let mut breaks = unicode_linebreak::linebreaks(&line.text)
        .map(|(i, _)| i)
        .filter(|&i| i < text.len() && !(text[i - 1].is_ascii() && text[i].is_ascii()))
        .peekable();
    let mut glyphs = line
        .runs()
        .iter()
        .enumerate()
        .flat_map(|(run_ix, run)| {
            run.glyphs
                .iter()
                .enumerate()
                .map(move |(glyph_ix, g)| (WrapBoundary { run_ix, glyph_ix }, g))
        })
        .peekable();
    let mut start = px(0.);
    let mut candidate = None;
    while let Some((boundary, glyph)) = glyphs.next() {
        let x = glyph.position.x;
        // In markup, keep paths and attribute values intact. Adjacent tags
        // may break between the closing and opening angle brackets.
        let i = glyph.index;
        let ascii = i > 0
            && (text[i - 1].is_ascii_whitespace()
                || text[i - 1] == b'-'
                || (text[i - 1] == b'>' && text[i] == b'<'));
        let mut legal = ascii;
        while breaks.next_if(|i| *i <= glyph.index).is_some() {
            legal = true;
        }
        if legal && x > start {
            candidate = Some((boundary, x))
        }
        let end = glyphs
            .peek()
            .map_or(line.unwrapped_layout.width, |(_, g)| g.position.x);
        if end - start > width && x > start && line.text.as_bytes()[glyph.index] != b' ' {
            let (at, left) = candidate.take().unwrap_or((boundary, x));
            layout.wrap_boundaries.push(at);
            start = left;
        }
    }
    layout
}

impl IntoElement for Field {
    type Element = Self;
    fn into_element(self) -> Self {
        self
    }
}

impl Element for Field {
    type RequestLayoutState = DisplayText;
    type PrepaintState = Option<Layout>;
    fn id(&self) -> Option<ElementId> {
        None
    }
    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, DisplayText) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        let text = DisplayText::new(self.0.read(cx), window);
        let height = self.0.read(cx).line_height;
        if self.0.read(cx).read_only || self.0.read(cx).highlighter.is_some() {
            style.size.height = relative(1.).into();
            return (window.request_layout(style, [], cx), text);
        }
        if !text.multiline {
            style.size.height = height.into();
            return (window.request_layout(style, [], cx), text);
        }
        let (min, max) = self.0.read(cx).row_limits;
        let measure = text.clone();
        let id = window.request_measured_layout(style, move |known, available, w, _| {
            let width = known.width.unwrap_or(match available.width {
                AvailableSpace::Definite(width) => width,
                _ => Pixels::MAX,
            });
            let lines = measure.shape(width, w);
            let rows: usize = lines.iter().map(|l| l.wrap_boundaries().len() + 1).sum();
            let preferred = lines.iter().map(|l| l.width()).max().unwrap_or_default();
            size(
                known.width.unwrap_or(preferred),
                height * rows.clamp(min, max),
            )
        });
        (id, text)
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        text: &mut DisplayText,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Layout> {
        let input = self.0.read(cx);
        let previous = input.layout.as_ref().map_or(Point::default(), |l| l.scroll);
        let mut content = bounds;
        if input.read_only {
            content.origin.x += px(54.);
            content.size.width = (bounds.size.width - px(68.)).max(px(1.));
        }
        let lines = text.shape(content.size.width, window);
        if input.right_aligned
            && let Some(line) = lines.first()
        {
            let offset = (content.size.width - line.width() - CARET).max(px(0.));
            content.origin.x += offset;
            content.size.width -= offset;
        }
        let mut layout = Layout::new(lines, content, previous, input.line_height);
        if input.follow
            || input
                .layout
                .as_ref()
                .is_none_or(|l| l.bounds.size != content.size)
        {
            layout.reveal(input.buffer.caret());
        }
        Some(layout)
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut DisplayText,
        layout: &mut Option<Layout>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(layout) = layout.take() else { return };
        let focus = self.0.read(cx).focus.clone();
        // A selection drag must keep working outside the input's hitbox.
        if self.0.read(cx).dragging {
            let entity = self.0.clone();
            window.on_mouse_event(move |e: &MouseMoveEvent, phase, _, cx| {
                if phase == DispatchPhase::Capture && e.pressed_button == Some(MouseButton::Left) {
                    entity.update(cx, |input, cx| {
                        if input.dragging {
                            input.buffer.move_to(input.hit(e.position), true);
                            input.reveal(cx);
                        }
                    });
                }
            });
        }
        if !self.0.read(cx).read_only {
            window.handle_input(&focus, ElementInputHandler::new(bounds, self.0.clone()), cx);
        }
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            self.0.update(cx, |input, cx| {
                layout.draw(input, window, cx);
                input.layout = Some(layout);
                input.follow = false;
            });
        });
    }
}

#[cfg(test)]
mod tests {
    use super::{Bounds, LINE, Layout, Point, WrappedLine, follow, point, px, size};

    #[test]
    fn empty_paragraphs_preserve_newline_offsets_and_scrolled_ime_coordinates() {
        let bounds = Bounds::new(point(px(10.), px(20.)), size(px(180.), LINE * 2));
        let mut layout = Layout::new(
            vec![WrappedLine::default(); 4],
            bounds,
            Point::default(),
            LINE,
        );
        assert_eq!(layout.hit(point(px(25.), px(45.))), 1);
        layout.reveal(3);
        assert_eq!(layout.scroll.y, LINE * 2);
        assert_eq!(layout.range_bounds(3..3).origin, point(px(10.), px(44.)));
        assert_eq!(layout.hit(point(px(25.), px(21.))), 2);
        assert_eq!(layout.vertical(2, false, &mut None), 1);
        assert_eq!(layout.vertical(2, true, &mut None), 3);
        assert!(!layout.scroll_by(point(px(0.), -LINE)));
        assert!(layout.scroll_by(point(px(0.), LINE * 5)));
        assert_eq!(layout.scroll.y, px(0.));
    }

    #[test]
    fn caret_scrolls_only_at_edges() {
        assert_eq!(follow(px(0.), px(140.), px(2.), px(100.)), px(42.));
        assert_eq!(follow(px(42.), px(87.), px(2.), px(100.)), px(42.));
        assert_eq!(follow(px(42.), px(8.), px(2.), px(100.)), px(8.));
    }
}
