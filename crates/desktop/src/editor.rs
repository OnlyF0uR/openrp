//! Text-editing state for input fields, independent of rendering.
//!
//! Positions are byte offsets that always sit on `char` boundaries; the
//! caret moves by user-perceived character (see `cluster_end` for its limit).

use std::ops::Range;

use crate::font::{is_emoji_joiner, is_regional_indicator};

/// Undo steps an editor keeps at most; the oldest go first.
const HISTORY_STEPS: usize = 200;
/// Bytes of text the undo steps of one editor hold at most.
const HISTORY_BYTES: usize = 1 << 20;

/// What an editor held at one moment: a step of its history.
#[derive(Debug, Clone)]
struct Step {
    text: String,
    cursor: usize,
    anchor: usize,
    mark: Option<usize>,
}

/// A change the next of its kind joins, so that one undo takes them all.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Run {
    /// Characters typed one after another.
    Typing,
    /// Characters deleted one after another.
    Erasing,
}

/// An editable string with a caret, an optional selection and a history
/// of its changes to undo and redo.
#[derive(Debug, Clone, Default)]
pub struct Editor {
    text: String,
    /// Caret position.
    cursor: usize,
    /// Other end of the selection; equal to `cursor` when nothing is selected.
    anchor: usize,
    /// Maximum number of chars, if limited.
    max_chars: Option<usize>,
    /// Only chars passing this filter are inserted.
    filter: Option<fn(char) -> bool>,
    /// A position that moves with the text around it (see [`Editor::mark`]).
    mark: Option<usize>,
    /// What it held before each change, oldest first (see [`Editor::undo`]).
    undone: Vec<Step>,
    /// What undoing took away, to bring back.
    redone: Vec<Step>,
    /// The kind of the last change and where it left the caret: the next
    /// of its kind there joins it.
    run: Option<(Run, usize)>,
}

impl Editor {
    /// An editor limited to `max_chars` chars that pass `filter`.
    #[must_use]
    pub fn restricted(max_chars: usize, filter: fn(char) -> bool) -> Self {
        Self { max_chars: Some(max_chars), filter: Some(filter), ..Self::default() }
    }

    /// An unrestricted editor holding `text`, the caret at its end. The
    /// text is where it starts: there is nothing to undo.
    #[must_use]
    pub fn holding(text: &str) -> Self {
        Self::default().filled(text)
    }

    /// This editor holding `text` (as much as it accepts) with nothing to
    /// undo: what a field opens with.
    #[must_use]
    pub fn filled(mut self, text: &str) -> Self {
        self.insert(text);
        self.forget();
        self
    }

    /// Forgets the history: what it holds now is where it starts.
    pub fn forget(&mut self) {
        self.undone.clear();
        self.redone.clear();
        self.run = None;
    }

    /// What it holds now, as a step of the history.
    fn step(&self) -> Step {
        Step { text: self.text.clone(), cursor: self.cursor, anchor: self.anchor, mark: self.mark }
    }

    /// Puts back what `step` held.
    fn restore(&mut self, step: Step) {
        (self.text, self.cursor, self.anchor, self.mark) = (step.text, step.cursor, step.anchor, step.mark);
        self.run = None;
    }

    /// Whether a change of kind `run` joins the one before it: the same
    /// kind, where that one left the caret, with nothing selected.
    fn joins(&self, run: Run) -> bool {
        self.run == Some((run, self.cursor)) && self.cursor == self.anchor
    }

    /// Records a change just made. `before` is what the editor held (not
    /// taken when the change joins the last one); a change that left the
    /// text as it was is no step.
    fn changed(&mut self, before: Option<Step>, run: Option<Run>) {
        if let Some(step) = before {
            if step.text == self.text {
                return;
            }
            self.undone.push(step);
            let mut bytes: usize = self.undone.iter().map(|s| s.text.len()).sum();
            while self.undone.len() > HISTORY_STEPS || (bytes > HISTORY_BYTES && self.undone.len() > 1) {
                bytes -= self.undone.remove(0).text.len();
            }
        }
        self.redone.clear();
        self.run = run.map(|run| (run, self.cursor));
    }

    /// Takes back the last change: a word typed, a run of deletions, a
    /// paste. Returns whether there was one.
    pub fn undo(&mut self) -> bool {
        let Some(step) = self.undone.pop() else {
            return false;
        };
        self.redone.push(self.step());
        self.restore(step);
        true
    }

    /// Makes the change last undone again. Returns whether there was one.
    pub fn redo(&mut self) -> bool {
        let Some(step) = self.redone.pop() else {
            return false;
        };
        self.undone.push(self.step());
        self.restore(step);
        true
    }

    /// Whether typing `c` would insert it.
    #[must_use]
    pub fn accepts(&self, c: char) -> bool {
        self.filter.map_or(c == '\n' || c == '\t' || !c.is_control(), |f| f(c))
    }

    /// Current contents.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Caret byte offset.
    #[must_use]
    pub fn cursor(&self) -> usize {
        self.cursor
    }

    /// Selected byte range (empty when nothing is selected).
    #[must_use]
    pub fn selection(&self) -> Range<usize> {
        self.cursor.min(self.anchor)..self.cursor.max(self.anchor)
    }

    /// The selected text.
    #[must_use]
    pub fn selected_text(&self) -> &str {
        &self.text[self.selection()]
    }

    /// The marked position, if any: it stays with the text around it as
    /// the text changes, and text typed right at it lands after it.
    #[must_use]
    pub fn mark(&self) -> Option<usize> {
        self.mark
    }

    /// Marks the position `at` (snapped to a char boundary), or clears the mark.
    pub fn set_mark(&mut self, at: Option<usize>) {
        self.mark = at.map(|at| self.floor(at));
    }

    /// `at`, moved back to the end of the text or the char boundary before it.
    fn floor(&self, at: usize) -> usize {
        let mut at = at.min(self.text.len());
        while !self.text.is_char_boundary(at) {
            at -= 1;
        }
        at
    }

    /// Empties the editor (clearing the mark and the history) and returns
    /// what it held.
    pub fn take(&mut self) -> String {
        self.cursor = 0;
        self.anchor = 0;
        self.mark = None;
        self.forget();
        std::mem::take(&mut self.text)
    }

    /// Replaces the selection with `input`, honouring the filter and limit.
    ///
    /// Characters typed one by one are undone a word at a time: one joins
    /// the step of the one before it, unless it begins a word or a line.
    pub fn insert(&mut self, input: &str) {
        let mut chars = input.chars();
        let typed = match (chars.next(), chars.next()) {
            (Some(c), None) if c != '\n' && c != '\r' => Some(c),
            _ => None,
        };
        let begins_word = |c: char| !c.is_whitespace() && self.text[..self.cursor].ends_with(char::is_whitespace);
        let joins = typed.is_some_and(|c| self.joins(Run::Typing) && !begins_word(c));
        let before = (!joins).then(|| self.step());
        self.delete_selection();
        let budget = self.max_chars.map_or(usize::MAX, |max| max.saturating_sub(self.text.chars().count()));
        let filtered: String = input
            .replace("\r\n", "\n")
            .chars()
            .map(|c| if c == '\r' { '\n' } else { c })
            .filter(|&c| self.accepts(c))
            .take(budget)
            .collect();
        self.text.insert_str(self.cursor, &filtered);
        if let Some(mark) = self.mark.as_mut().filter(|mark| **mark > self.cursor) {
            *mark += filtered.len();
        }
        self.cursor += filtered.len();
        self.anchor = self.cursor;
        self.changed(before, typed.map(|_| Run::Typing));
    }

    /// Deletes the selection, or the char/word before the caret.
    pub fn backspace(&mut self, word: bool) {
        self.erase(word, false);
    }

    /// Deletes the selection, or the char/word after the caret.
    pub fn delete(&mut self, word: bool) {
        self.erase(word, true);
    }

    /// Deletes the selection, or the char/word after (`forward`) or before
    /// the caret. Characters deleted one by one are one step to undo.
    fn erase(&mut self, word: bool, forward: bool) {
        let single = !word && self.selection().is_empty();
        let before = (!(single && self.joins(Run::Erasing))).then(|| self.step());
        if self.selection().is_empty() {
            self.anchor = match (forward, word) {
                (true, true) => self.word_right(self.cursor),
                (true, false) => self.next(self.cursor),
                (false, true) => self.word_left(self.cursor),
                (false, false) => self.prev(self.cursor),
            };
        }
        self.delete_selection();
        self.changed(before, single.then_some(Run::Erasing));
    }

    /// Moves left by a char or word; collapses an unextended selection to its start.
    pub fn left(&mut self, word: bool, select: bool) {
        let target = if !select && !self.selection().is_empty() {
            self.selection().start
        } else if word {
            self.word_left(self.cursor)
        } else {
            self.prev(self.cursor)
        };
        self.set_cursor(target, select);
    }

    /// Moves right by a char or word; collapses an unextended selection to its end.
    pub fn right(&mut self, word: bool, select: bool) {
        let target = if !select && !self.selection().is_empty() {
            self.selection().end
        } else if word {
            self.word_right(self.cursor)
        } else {
            self.next(self.cursor)
        };
        self.set_cursor(target, select);
    }

    /// Moves to the start of the current logical line.
    pub fn home(&mut self, select: bool) {
        let start = self.text[..self.cursor].rfind('\n').map_or(0, |i| i + 1);
        self.set_cursor(start, select);
    }

    /// Moves to the end of the current logical line.
    pub fn end(&mut self, select: bool) {
        let end = self.text[self.cursor..].find('\n').map_or(self.text.len(), |i| self.cursor + i);
        self.set_cursor(end, select);
    }

    /// Selects everything.
    pub fn select_all(&mut self) {
        self.anchor = 0;
        self.cursor = self.text.len();
    }

    /// Places the caret at `byte` (snapped to a char boundary), extending the
    /// selection when `select` is set.
    pub fn set_cursor(&mut self, byte: usize, select: bool) {
        let byte = self.floor(byte);
        self.cursor = byte;
        if !select {
            self.anchor = byte;
        }
    }

    fn delete_selection(&mut self) {
        let range = self.selection();
        self.text.replace_range(range.clone(), "");
        if let Some(mark) = self.mark.as_mut().filter(|mark| **mark > range.start) {
            *mark = mark.saturating_sub(range.len()).max(range.start);
        }
        self.cursor = range.start;
        self.anchor = range.start;
    }

    /// Selects the word around the caret (or the character, if not in a word).
    pub fn select_word(&mut self) {
        let is_word = |c: char| c.is_alphanumeric() || c == '_' || is_combining(c);
        let at = self.cursor;
        let start = self.text[..at]
            .rfind(|c: char| !is_word(c))
            .map_or(0, |i| i + self.text[i..].chars().next().map_or(1, char::len_utf8));
        let end = self.text[at..].find(|c: char| !is_word(c)).map_or(self.text.len(), |i| at + i);
        let (start, end) = if start == end { (at, self.next(at)) } else { (start, end) };
        self.anchor = start;
        self.cursor = end;
    }

    /// Start of the character cluster before `i`.
    fn prev(&self, i: usize) -> usize {
        // Clusters are found scanning forward; composer drafts are small.
        let mut boundary = 0;
        let mut at = 0;
        while at < i {
            boundary = at;
            at = cluster_end(&self.text, at);
        }
        boundary
    }

    /// End of the character cluster starting at `i`.
    fn next(&self, i: usize) -> usize {
        cluster_end(&self.text, i)
    }

    /// Start of the word before `i`, skipping whitespace first.
    fn word_left(&self, i: usize) -> usize {
        let head = self.text[..i].trim_end();
        head.rfind(char::is_whitespace).map_or(0, |j| j + head[j..].chars().next().map_or(1, char::len_utf8))
    }

    /// End of the word after `i`, skipping whitespace first.
    fn word_right(&self, i: usize) -> usize {
        let tail = &self.text[i..];
        let skipped = tail.len() - tail.trim_start().len();
        let rest = &tail[skipped..];
        i + skipped + rest.find(char::is_whitespace).unwrap_or(rest.len())
    }
}

/// Combining marks: accents typed as separate code points.
fn is_combining(c: char) -> bool {
    matches!(c as u32, 0x0300..=0x036F | 0x1AB0..=0x1AFF | 0x1DC0..=0x1DFF | 0x20D0..=0x20FF | 0xFE20..=0xFE2F)
}

/// End of the user-perceived character starting at `i`: a base character
/// plus combining marks, variation selectors, skin tones and ZWJ-joined
/// emoji; flags are pairs of regional indicators.
///
/// ponytail: a practical subset of Unicode grapheme rules (UAX #29), not all
/// of it; Hangul jamo and Indic clusters move per code point.
fn cluster_end(text: &str, i: usize) -> usize {
    let mut chars = text[i..].char_indices().map(|(j, c)| (i + j, c)).peekable();
    let Some((_, first)) = chars.next() else {
        return i;
    };
    let mut end = i + first.len_utf8();
    let mut prev = first;
    while let Some(&(j, c)) = chars.peek() {
        let joins = is_emoji_joiner(c)
            || is_combining(c)
            || prev == '\u{200D}'
            || (is_regional_indicator(prev) && is_regional_indicator(c) && j == i + first.len_utf8());
        if !joins {
            break;
        }
        end = j + c.len_utf8();
        prev = c;
        chars.next();
    }
    end
}

#[cfg(test)]
mod tests {
    use super::{Editor, HISTORY_BYTES, HISTORY_STEPS};

    #[test]
    fn moves_over_whole_clusters() {
        let mut e = Editor::default();
        let family = "👨\u{200D}👩\u{200D}👧";
        e.insert(&format!("a{family}e\u{301}🇳🇱👍🏽"));
        e.home(false);
        e.right(false, false);
        e.right(false, false);
        assert_eq!(e.cursor(), 1 + family.len(), "the family is one step");
        e.right(false, false);
        assert_eq!(&e.text()[..e.cursor()], format!("a{family}e\u{301}"));
        e.end(false);
        e.backspace(false);
        e.backspace(false);
        assert_eq!(e.text(), format!("a{family}e\u{301}"), "skin-toned thumb and flag delete whole");
        e.left(false, false);
        e.select_word();
        assert_eq!(e.selected_text(), "e\u{301}");
    }

    #[test]
    fn typing_and_deleting() {
        let mut e = Editor::default();
        e.insert("héllo world");
        e.backspace(false);
        assert_eq!(e.text(), "héllo worl");
        e.backspace(true);
        assert_eq!(e.text(), "héllo ");
        e.left(false, false);
        e.left(false, false);
        e.delete(false);
        assert_eq!(e.text(), "héll ");
        e.home(false);
        e.delete(true);
        assert_eq!(e.text(), " ");
    }

    #[test]
    fn selection_replace_and_navigation() {
        let mut e = Editor::default();
        e.insert("one two\nthree");
        e.home(false);
        e.end(true);
        assert_eq!(e.selected_text(), "three");
        e.insert("3");
        assert_eq!(e.text(), "one two\n3");
        e.select_all();
        e.left(false, false);
        assert_eq!(e.cursor(), 0);
        e.right(true, true);
        assert_eq!(e.selected_text(), "one");
        assert_eq!(e.take(), "one two\n3");
        assert_eq!(e.cursor(), 0);
    }

    #[test]
    fn restricted_input() {
        let mut e = Editor::restricted(6, |c| c.is_ascii_digit());
        e.insert("12a3-45 678");
        assert_eq!(e.text(), "123456");
        e.insert("9");
        assert_eq!(e.text(), "123456");
    }

    #[test]
    fn the_mark_moves_with_the_text() {
        let mut e = Editor::default();
        e.insert("I knock.");
        e.set_mark(Some(e.cursor()));
        e.insert(" Make it tense");
        assert_eq!(&e.text()[e.mark().unwrap_or_default()..], " Make it tense", "typed at the mark lands after it");
        e.home(false);
        e.insert("Loudly, ");
        assert_eq!(&e.text()[e.mark().unwrap_or_default()..], " Make it tense", "typed before it moves it");
        e.set_cursor(4, false);
        e.set_cursor(20, true);
        e.backspace(false);
        assert_eq!(e.text(), "Loude it tense");
        assert_eq!(e.mark(), Some(4), "a deleted mark sits where the deletion was");
        e.end(false);
        e.backspace(true);
        assert_eq!(e.mark(), Some(4), "deleting after it leaves it");
        e.set_mark(Some(99));
        assert_eq!(e.mark(), Some(e.text().len()));
        e.take();
        assert_eq!(e.mark(), None);
    }

    #[test]
    fn line_endings_and_control_chars() {
        let mut e = Editor::default();
        e.insert("a\r\n\r\nb\u{1}\tc\rd");
        assert_eq!(e.text(), "a\n\nb\tc\nd");
    }

    /// Types `text` a character at a time, as the keyboard does.
    fn type_in(e: &mut Editor, text: &str) {
        let mut bytes = [0; 4];
        for c in text.chars() {
            e.insert(c.encode_utf8(&mut bytes));
        }
    }

    #[test]
    fn typing_is_undone_a_word_at_a_time() {
        let mut e = Editor::default();
        assert!(!e.undo() && !e.redo(), "nothing to undo in a new field");
        type_in(&mut e, "I knock twice.");
        assert!(e.undo());
        assert_eq!(e.text(), "I knock ");
        assert!(e.undo());
        assert_eq!(e.text(), "I ");
        assert!(e.redo());
        assert_eq!((e.text(), e.cursor()), ("I knock ", 8));
        // Typing after an undo leaves nothing to redo.
        type_in(&mut e, "once");
        assert!(!e.redo());
        assert_eq!(e.text(), "I knock once");
        assert!(e.undo() && e.undo() && e.undo() && !e.undo());
        assert_eq!(e.text(), "");
        assert!(e.redo() && e.redo() && e.redo() && !e.redo());
        assert_eq!(e.text(), "I knock once");
    }

    #[test]
    fn deletions_pastes_and_selections_are_steps() {
        let mut e = Editor::holding("one two three");
        assert!(!e.undo(), "what a field opens with is not a change");
        // A run of backspaces is one step, and so is a run of deletes.
        e.backspace(false);
        e.backspace(false);
        e.home(false);
        e.delete(false);
        e.delete(false);
        assert_eq!(e.text(), "e two thr");
        assert!(e.undo());
        assert_eq!((e.text(), e.cursor()), ("one two thr", 0));
        assert!(e.undo());
        assert_eq!((e.text(), e.cursor()), ("one two three", 13));
        // A paste over a selection comes back whole, selection and all.
        e.select_all();
        e.insert("gone\nagain");
        assert!(e.undo());
        assert_eq!(e.selected_text(), "one two three");
        assert!(e.redo());
        assert_eq!(e.text(), "gone\nagain");
        // A word deleted, and a cut of nothing, which is no step.
        e.backspace(true);
        e.insert("");
        assert_eq!(e.text(), "gone\n");
        assert!(e.undo());
        assert_eq!(e.text(), "gone\nagain");
        // Sending empties the field for good.
        e.take();
        assert!(!e.undo() && !e.redo());
    }

    #[test]
    fn history_is_bounded_and_keeps_the_mark() {
        let mut e = Editor::default();
        for i in 0..HISTORY_STEPS + 50 {
            e.insert(&format!("line {i}\n"));
        }
        let mut steps = 0;
        while e.undo() {
            steps += 1;
        }
        assert_eq!(steps, HISTORY_STEPS);
        assert!(e.text().starts_with("line 0\n") && !e.text().is_empty(), "the oldest steps are gone");
        // Text too long to keep many copies of keeps the latest step.
        let mut e = Editor::default();
        let big = "x".repeat(HISTORY_BYTES);
        e.insert(&big);
        e.insert("\n");
        e.insert(&big);
        assert!(e.undo() && !e.undo());
        assert_eq!(e.text().len(), HISTORY_BYTES + 1);
        // The mark comes back with the text it was in.
        let mut e = Editor::holding("I knock.");
        e.set_mark(Some(8));
        e.insert(" Make it tense");
        e.select_all();
        e.backspace(false);
        assert_eq!(e.mark(), Some(0));
        assert!(e.undo());
        assert_eq!(e.mark(), Some(8));
    }
}
