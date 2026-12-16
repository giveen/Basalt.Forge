// Byte offsets internally, UTF-16 offsets at the platform input boundary.
use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;

#[derive(Clone, Default)]
struct Snapshot {
    text: String,
    anchor: usize,
    head: usize,
}

#[derive(Default)]
pub(super) struct Buffer {
    current: Snapshot,
    pub marked: Option<Range<usize>>,
    pub multiline: bool,
    undo: Vec<Snapshot>,
    redo: Vec<Snapshot>,
}

fn byte_offset(s: &str, units: usize) -> usize {
    let mut consumed = 0;
    for (i, ch) in s.char_indices() {
        if consumed >= units {
            return i;
        }
        consumed += ch.len_utf16();
    }
    s.len()
}

fn utf8_range(s: &str, units: Range<usize>) -> Range<usize> {
    let start = byte_offset(s, units.start);
    start..byte_offset(s, units.end).max(start)
}

impl Buffer {
    pub fn text(&self) -> &str {
        &self.current.text
    }

    pub fn caret(&self) -> usize {
        self.current.head
    }

    pub fn selection(&self) -> Range<usize> {
        let Snapshot { anchor, head, .. } = self.current;
        anchor.min(head)..anchor.max(head)
    }

    pub fn utf16(&self, range: Range<usize>) -> Range<usize> {
        let start = self.text()[..range.start].encode_utf16().count();
        start..start + self.text()[range].encode_utf16().count()
    }

    pub fn utf8(&self, range: Range<usize>) -> Range<usize> {
        utf8_range(self.text(), range)
    }

    fn normalize(&self, value: &str) -> String {
        let value = value.replace("\r\n", "\n").replace('\r', "\n");
        if self.multiline {
            value
        } else {
            value.replace('\n', " ")
        }
    }

    pub fn reset(&mut self, value: String) -> bool {
        let text = if value.contains(['\r', '\n']) {
            self.normalize(&value)
        } else {
            value
        };
        if self.text() == text {
            return false;
        }
        self.current = Snapshot {
            anchor: text.len(),
            head: text.len(),
            text,
        };
        self.undo.clear();
        self.redo.clear();
        self.marked = None;
        true
    }

    pub fn move_to(&mut self, offset: usize, extend: bool) {
        let offset = self
            .text()
            .floor_char_boundary(offset.min(self.text().len()));
        if !extend {
            self.current.anchor = offset;
        }
        self.current.head = offset;
    }

    pub fn select(&mut self, range: Range<usize>) {
        self.move_to(range.start, false);
        self.move_to(range.end, true);
    }

    pub fn word_at(&self, offset: usize) -> Range<usize> {
        let text = self.text();
        let offset = offset.min(text.len().saturating_sub(1));
        text.split_word_bound_indices()
            .find(|(start, word)| offset < start + word.len())
            .map_or(0..0, |(start, word)| start..start + word.len())
    }

    pub fn paragraph_at(&self, offset: usize) -> Range<usize> {
        let start = self.text()[..offset].rfind('\n').map_or(0, |i| i + 1);
        let end = self.text()[offset..]
            .find('\n')
            .map_or(self.text().len(), |i| offset + i + 1);
        start..end
    }

    pub fn adjacent(&self, forward: bool, by_word: bool) -> usize {
        let offset = self.caret();
        let text = self.text();
        if by_word {
            if forward {
                text[offset..]
                    .unicode_word_indices()
                    .next()
                    .map_or(text.len(), |(i, w)| offset + i + w.len())
            } else {
                text[..offset]
                    .unicode_word_indices()
                    .next_back()
                    .map_or(0, |(i, _)| i)
            }
        } else if forward {
            text[offset..]
                .graphemes(true)
                .next()
                .map_or(text.len(), |g| offset + g.len())
        } else {
            text[..offset]
                .grapheme_indices(true)
                .next_back()
                .map_or(0, |(i, _)| i)
        }
    }

    pub fn horizontal(&mut self, forward: bool, by_word: bool, extend: bool) {
        let selection = self.selection();
        let target = if selection.is_empty() || extend || by_word {
            self.adjacent(forward, by_word)
        } else if forward {
            selection.end
        } else {
            selection.start
        };
        self.move_to(target, extend);
    }

    pub fn replace(
        &mut self,
        range_utf16: Option<Range<usize>>,
        value: &str,
        composing: bool,
        relative_selection: Option<Range<usize>>,
    ) -> bool {
        let range = range_utf16
            .map(|r| self.utf8(r))
            .or_else(|| self.marked.clone())
            .unwrap_or_else(|| self.selection());
        let inserted = self.normalize(value);
        if inserted.is_empty() && range.is_empty() && self.marked.is_none() {
            return false;
        }

        // A whole IME composition is one edit, including its final replacement.
        if self.marked.is_none() {
            if self.undo.len() == 100 {
                self.undo.remove(0);
            }
            self.undo.push(self.current.clone());
            self.redo.clear();
        }
        let start = range.start;
        let end = start + inserted.len();
        self.current.text.replace_range(range, &inserted);
        self.marked = (composing && !inserted.is_empty()).then_some(start..end);
        if let Some(relative) = relative_selection {
            let selected = utf8_range(&inserted, relative);
            self.select(start + selected.start..start + selected.end);
        } else {
            self.move_to(end, false);
        }
        true
    }

    pub fn undo(&mut self, redo: bool) -> bool {
        let (from, to) = if redo {
            (&mut self.redo, &mut self.undo)
        } else {
            (&mut self.undo, &mut self.redo)
        };
        let Some(prior) = from.pop() else {
            return false;
        };
        to.push(std::mem::replace(&mut self.current, prior));
        self.marked = None;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::Buffer;

    #[test]
    fn platform_replacement_overrides_selection_and_respects_utf16_offsets() {
        let mut b = Buffer::default();
        b.reset("🪨abc🪨".into());
        b.select(0..4);
        b.replace(Some(2..5), "é", false, None);
        assert_eq!(b.text(), "🪨é🪨");
        assert_eq!(b.caret(), 6);
        assert!(b.undo(false));
        assert_eq!(b.text(), "🪨abc🪨");
        assert_eq!(b.selection(), 0..4);
    }

    #[test]
    fn utf16_conversions_include_surrogate_pairs_and_clamp_overflow() {
        let mut b = Buffer::default();
        b.reset("🪨abc愛".into());
        assert_eq!(b.utf8(0..2), 0..4);
        assert_eq!(b.utf16(4..10), 2..6);
        assert_eq!(b.utf8(1..usize::MAX), 4..10);
        assert_eq!(b.utf8(usize::MAX..usize::MAX), 10..10);
    }

    #[test]
    fn mark_relative_selection_is_relative_to_the_replacement_text() {
        let mut b = Buffer::default();
        b.reset("🏜️abc!".into());
        let start = "🏜️".len();
        b.select(start..start + 3);
        b.replace(None, "愛🪨", true, Some(1..3));
        assert_eq!(b.marked, Some(start..start + 7));
        assert_eq!(&b.text()[b.selection()], "🪨");
        b.replace(None, "哀", true, Some(1..1));
        b.replace(None, "愛", false, None);
        assert_eq!(b.text(), "🏜️愛!");
        assert!(b.marked.is_none());
        assert!(b.undo(false));
        assert_eq!(b.text(), "🏜️abc!");
        assert_eq!(&b.text()[b.selection()], "abc");
        assert!(b.undo(true));
        assert_eq!(b.text(), "🏜️愛!");
    }

    #[test]
    fn reversed_selection_and_grapheme_navigation() {
        let mut b = Buffer::default();
        b.reset("e\u{301}🧑🏽‍💻!".into());
        b.horizontal(false, false, false);
        b.horizontal(false, false, true);
        assert_eq!(b.caret(), b.selection().start);
        assert_eq!(&b.text()[b.selection()], "🧑🏽‍💻");
        b.replace(None, "", false, None);
        assert_eq!(b.text(), "e\u{301}!");
        assert_eq!(b.adjacent(false, false), 0);
        b.move_to(0, false);
        assert_eq!(b.adjacent(true, false), 3);
    }

    #[test]
    fn line_endings_and_undo_are_confined_to_one_document() {
        let mut b = Buffer::default();
        b.replace(None, "one\r\ntwo\rthree", false, None);
        assert_eq!(b.text(), "one two three");
        assert!(!b.reset("one\r\ntwo\rthree".into()));
        b.multiline = true;
        b.reset("one\r\ntwo\rthree".into());
        assert_eq!(b.text(), "one\ntwo\nthree");
        assert!(!b.undo(false));
        assert_eq!(&b.text()[b.paragraph_at(5)], "two\n");
        assert_eq!(&b.text()[b.word_at(10)], "three");
        assert_eq!(b.adjacent(false, true), 8);
        b.replace(Some(4..7), "deux", false, None);
        assert_eq!(b.text(), "one\ndeux\nthree");
        assert!(b.undo(false));
        b.replace(None, "!", false, None);
        assert!(!b.undo(true));
    }
}
