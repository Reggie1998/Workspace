//! Writing in a note: the text side of it, with no UI state of its own.
//!
//! A note page shows its blocks rendered, and the block being written in as its
//! markdown source, right where it is. Everything outside that block stays byte for
//! byte as it was in the file.

use std::ops::Range;
use std::sync::Arc;

use eframe::egui::{self, Color32, FontFamily, FontId, Pos2, TextFormat, text::LayoutJob};

use crate::markdown::{self, Block};
use crate::reading::{self, body};
use crate::render::ACCENT;

pub type Spanned = Arc<Vec<(Block, Range<usize>)>>;

/// Where the cursor goes when a block is opened for writing.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CursorAt {
    /// Where the page was clicked.
    Pos(Pos2),
    /// In a list item: its character offset in the block, and the click relative to
    /// the item's top (y) and the page (x).
    Item { chars: usize, x: f32, dy: f32 },
    /// A character offset.
    Char(usize),
    End,
}

/// The block being written in.
pub struct BlockEdit {
    /// The note before and after the block.
    before: String,
    after: String,
    pub text: String,
    pub before_blocks: Spanned,
    pub after_blocks: Spanned,
    /// Where to put the cursor, until the editor has been shown once.
    pub cursor: Option<CursorAt>,
    /// Text selected in it, as of the last frame without a right-click.
    pub selection: String,
    /// The editor's widget id: each edit has its own undo history.
    pub id: egui::Id,
    /// The whole note when a new block was added, to go back to if nothing is written.
    fresh: Option<String>,
    crlf: bool,
}

fn spanned(text: &str) -> Spanned {
    Arc::new(markdown::parse_spanned(text))
}

fn uses_crlf(text: &str) -> bool {
    text.contains("\r\n")
}

fn newlines(text: &str) -> &'static str {
    if uses_crlf(text) { "\r\n\r\n" } else { "\n\n" }
}

impl BlockEdit {
    /// Write in the block at `range` of `note`.
    pub fn open(note: &str, range: Range<usize>, cursor: CursorAt, serial: u64) -> Option<Self> {
        let text = note.get(range.clone())?.replace("\r\n", "\n");
        Some(Self::new(note[..range.start].to_owned(), text, note[range.end..].to_owned(), cursor, serial, None, uses_crlf(note)))
    }

    /// Write a new block at byte `at` of `note`, starting with `text`.
    pub fn insert(note: &str, at: usize, text: &str, serial: u64) -> Option<Self> {
        let (head, tail) = (note.get(..at)?.trim_end(), note.get(at..)?.trim_start_matches(['\r', '\n']));
        let gap = newlines(note);
        let before = if head.is_empty() { String::new() } else { format!("{head}{gap}") };
        let after = if tail.is_empty() { gap[..gap.len() / 2].to_owned() } else { format!("{gap}{tail}") };
        Some(Self::new(before, text.to_owned(), after, CursorAt::End, serial, Some(note.to_owned()), uses_crlf(note)))
    }

    fn new(before: String, text: String, after: String, cursor: CursorAt, serial: u64, fresh: Option<String>, crlf: bool) -> Self {
        Self {
            before_blocks: spanned(&before),
            after_blocks: spanned(&after),
            before,
            after,
            text,
            cursor: Some(cursor),
            selection: String::new(),
            id: egui::Id::unique(("note-block", serial)),
            fresh,
            crlf,
        }
    }

    fn body(&self) -> String {
        if self.crlf { self.text.replace('\n', "\r\n") } else { self.text.clone() }
    }

    /// The whole note as it now is.
    pub fn compose(&self) -> String {
        format!("{}{}{}", self.before, self.body(), self.after)
    }

    pub fn start(&self) -> usize {
        self.before.len()
    }

    /// Where the blocks after this one start counting from.
    pub fn after_offset(&self) -> usize {
        self.before.len() + self.body().len()
    }

    /// Change what comes before the block (a task's status and title live there).
    pub fn edit_before(&mut self, f: impl FnOnce(&str) -> String) {
        self.before = f(&self.before);
        self.before_blocks = spanned(&self.before);
        if let Some(whole) = &mut self.fresh {
            // Going back to the note without the new block must keep this change.
            *whole = join(&[&self.before, &self.after], self.crlf);
        }
    }

    /// The note once writing here is over: a block left empty goes away.
    pub fn finish(&self) -> String {
        if !self.text.trim().is_empty() {
            return self.compose();
        }
        match &self.fresh {
            Some(whole) => whole.clone(),
            None => join(&[&self.before, &self.after], self.crlf),
        }
    }
}

/// Pieces of a note put together with a blank line between them.
fn join(parts: &[&str], crlf: bool) -> String {
    let (gap, end) = if crlf { ("\r\n\r\n", "\r\n") } else { ("\n\n", "\n") };
    let parts: Vec<&str> = parts
        .iter()
        .map(|p| p.trim_end().trim_start_matches(['\r', '\n']))
        .filter(|p| !p.is_empty())
        .collect();
    if parts.is_empty() { String::new() } else { parts.join(gap) + end }
}

/// `note` without the block at `range`.
pub fn remove_block(note: &str, range: Range<usize>) -> String {
    join(&[&note[..range.start], &note[range.end..]], uses_crlf(note))
}

/// `note` with the block at `range` moved to byte `to` (another block's start, or the end).
pub fn move_block(note: &str, range: Range<usize>, to: usize) -> String {
    let piece = &note[range.clone()];
    let crlf = uses_crlf(note);
    if to < range.start {
        join(&[&note[..to], piece, &note[to..range.start], &note[range.end..]], crlf)
    } else if to > range.end {
        join(&[&note[..range.start], &note[range.end..to], piece, &note[to..]], crlf)
    } else {
        note.to_owned()
    }
}

/// The marker a list, task or quote line starts with (its indent included), and the
/// marker the next line should get.
fn line_marker(line: &str) -> Option<(usize, String)> {
    let indent = line.len() - line.trim_start().len();
    let rest = &line[indent..];
    let pad = &line[..indent];
    for box_ in ["[ ] ", "[x] ", "[X] "] {
        for b in ["- ", "* ", "+ "] {
            if rest.starts_with(b) && rest[2..].starts_with(box_) {
                return Some((indent + 6, format!("{pad}{b}[ ] ")));
            }
        }
    }
    for b in ["- ", "* ", "+ ", "> "] {
        if rest.starts_with(b) {
            return Some((indent + 2, format!("{pad}{b}")));
        }
    }
    let digits = rest.chars().take_while(char::is_ascii_digit).count();
    if (1..=6).contains(&digits) && rest[digits..].starts_with(". ") {
        let n: u32 = rest[..digits].parse().ok()?;
        return Some((indent + digits + 2, format!("{pad}{}. ", n + 1)));
    }
    None
}

fn byte_of(text: &str, chars: usize) -> usize {
    text.char_indices().nth(chars).map_or(text.len(), |(b, _)| b)
}

/// Enter was just pressed, leaving the cursor at character `cursor`: carry a list on,
/// or end it if its last item was left empty. Returns the new cursor.
pub fn continue_list(text: &mut String, cursor: usize) -> Option<usize> {
    let at = byte_of(text, cursor);
    let line_end = text[..at].strip_suffix('\n')?.len();
    let line_start = text[..line_end].rfind('\n').map_or(0, |i| i + 1);
    let (len, next) = line_marker(&text[line_start..line_end])?;
    if text[line_start + len..line_end].trim().is_empty() {
        text.replace_range(line_start..at, "");
        Some(text[..line_start].chars().count())
    } else {
        text.insert_str(at, &next);
        Some(cursor + next.chars().count())
    }
}

/// A piece of markdown as a task's title and description: the first line without its
/// list or heading marks, and the rest.
pub fn title_and_body(text: &str) -> (String, String) {
    let text = text.trim();
    let (first, rest) = text.split_once('\n').unwrap_or((text, ""));
    let first = first.trim();
    let mut title = &first[line_marker(first).map_or(0, |(n, _)| n)..];
    title = title.trim_start_matches(['#', '>', ' ']).trim();
    if let Some(after) = title.strip_prefix("[!") {
        // A callout: its title, if it has one.
        title = after.split_once(']').map_or("", |(_, t)| t.trim_start_matches(['+', '-']).trim());
    }
    let clean: String = title.replace("**", "").replace("[[", "").replace("]]", "").replace(['`', '*'], "");
    let clean = clean.trim_start_matches('!').trim();
    const MAX: usize = 80;
    if clean.chars().count() <= MAX {
        return (clean.to_owned(), rest.trim_end().trim_start_matches(['\r', '\n']).to_owned());
    }
    // Too long for a title: cut it at a word, and keep the whole text below.
    let mut short = String::new();
    for w in clean.split_whitespace() {
        if short.chars().count() + w.chars().count() + 1 > MAX {
            break;
        }
        if !short.is_empty() {
            short.push(' ');
        }
        short.push_str(w);
    }
    if short.is_empty() {
        short = clean.chars().take(MAX).collect();
    }
    (short + "…", text.to_owned())
}

/// Markdown source as shown while writing: the same sizes as on the page, marks dimmed.
pub fn source_job(text: &str, wrap: f32) -> LayoutJob {
    let ink = crate::theme::text();
    let dim = Color32::from_gray(125);
    let plain = |size: f32, color: Color32| reading::format(FontId::new(size, FontFamily::Proportional), size, color);
    let mono = |color: Color32| {
        let size = body() * 0.875;
        reading::format(FontId::new(size, FontFamily::Monospace), size, color)
    };
    let mut job = LayoutJob::default();
    job.wrap.max_width = wrap;
    job.keep_trailing_whitespace = true;
    let mut fenced = false;
    for line in text.split_inclusive('\n') {
        let t = line.trim_start();
        if t.starts_with("```") || t.starts_with("~~~") {
            fenced = !fenced;
            job.append(line, 0.0, mono(dim));
            continue;
        }
        // Tables line up in a fixed-width font.
        if fenced || t.starts_with('|') {
            job.append(line, 0.0, mono(ink));
            continue;
        }
        let hashes = line.chars().take_while(|c| *c == '#').count();
        let (size, color, mark) = if (1..=6).contains(&hashes) && line[hashes..].starts_with(' ') {
            (markdown::heading_size(hashes as u8), ink, hashes + 1)
        } else {
            (body(), ink, line_marker(line).map_or(0, |(n, _)| n))
        };
        job.append(&line[..mark], 0.0, plain(size, dim));
        let mut words = plain(size, color);
        if hashes > 0 && mark > hashes {
            words.font_id.family = crate::theme::bold();
        }
        inline_marks(&line[mark..], &mut job, &words, &plain(size, dim));
    }
    if text.is_empty() {
        job.append("", 0.0, plain(body(), ink));
    }
    job
}

/// Bold, code and links within a line.
fn inline_marks(mut s: &str, job: &mut LayoutJob, ink: &TextFormat, dim: &TextFormat) {
    let strong = TextFormat { color: crate::theme::strong(), font_id: FontId::new(ink.font_id.size, crate::theme::bold()), ..ink.clone() };
    let code = TextFormat { background: Color32::from_black_alpha(90), ..ink.clone() };
    let link = TextFormat { color: ACCENT, ..ink.clone() };
    while !s.is_empty() {
        let found = [("**", "**", &strong), ("`", "`", &code), ("[[", "]]", &link)]
            .into_iter()
            .filter_map(|(open, close, f)| {
                let a = s.find(open)?;
                let b = s[a + open.len()..].find(close)? + a + open.len();
                (b > a + open.len()).then_some((a, b, open.len(), close.len(), f))
            })
            .min_by_key(|f| f.0);
        let Some((a, b, open, close, f)) = found else {
            job.append(s, 0.0, ink.clone());
            return;
        };
        job.append(&s[..a], 0.0, ink.clone());
        job.append(&s[a..a + open], 0.0, dim.clone());
        job.append(&s[a + open..b], 0.0, f.clone());
        job.append(&s[b..b + close], 0.0, dim.clone());
        s = &s[b + close..];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOTE: &str = "---\na: b\n---\n# Title\n\nFirst para\nsecond line\n\n- one\n- two\n  - deep\n\n---\n\nLast\n";

    fn ranges(s: &str) -> Vec<&str> {
        markdown::parse_spanned(s).into_iter().map(|(_, r)| &s[r]).collect()
    }

    #[test]
    fn blocks_know_where_they_are() {
        assert_eq!(
            ranges(NOTE),
            ["---\na: b\n---", "# Title", "First para\nsecond line", "- one\n- two\n  - deep", "---", "Last"]
        );
        // Skipped HTML doesn't shift the blocks after it, and indented code keeps its indent.
        assert_eq!(ranges("a\n\n<!-- x -->\n\n    code\n\nb"), ["a", "    code", "b"]);
        let (Block::List { items, .. }, _) = &markdown::parse_spanned(NOTE)[3] else { panic!() };
        assert_eq!(&NOTE[items[1].span.clone()], "- two\n  - deep");
    }

    #[test]
    fn writing_in_a_block_leaves_the_rest_alone() {
        let r = markdown::parse_spanned(NOTE)[2].1.clone();
        let mut e = BlockEdit::open(NOTE, r, CursorAt::End, 1).unwrap();
        assert_eq!(e.compose(), NOTE);
        e.text.push('!');
        assert_eq!(e.finish(), NOTE.replace("second line", "second line!"));
    }

    #[test]
    fn windows_line_endings_are_kept() {
        let note = NOTE.replace('\n', "\r\n");
        let r = markdown::parse_spanned(&note)[2].1.clone();
        let mut e = BlockEdit::open(&note, r, CursorAt::End, 1).unwrap();
        assert!(!e.text.contains('\r'));
        e.text.push_str("\nthird");
        assert_eq!(e.finish(), note.replace("second line", "second line\r\nthird"));
        let mut e = BlockEdit::insert(&note, note.len(), "", 2).unwrap();
        e.text = "new".into();
        assert_eq!(e.finish(), format!("{note}\r\nnew\r\n"));
    }

    #[test]
    fn a_new_block_left_empty_changes_nothing() {
        let e = BlockEdit::insert(NOTE, NOTE.len(), "", 1).unwrap();
        assert_eq!(e.finish(), NOTE);
        let mut e = BlockEdit::insert(NOTE, NOTE.find("- one").unwrap(), "", 1).unwrap();
        e.text = "between".into();
        assert!(e.finish().contains("second line\n\nbetween\n\n- one"));
        let mut e = BlockEdit::insert("", 0, "", 1).unwrap();
        e.text = "hi".into();
        assert_eq!(e.finish(), "hi\n");
    }

    #[test]
    fn emptying_a_block_removes_it() {
        let r = markdown::parse_spanned(NOTE)[2].1.clone();
        let mut e = BlockEdit::open(NOTE, r.clone(), CursorAt::End, 1).unwrap();
        e.text.clear();
        assert_eq!(e.finish(), NOTE.replace("First para\nsecond line\n\n", ""));
        assert_eq!(remove_block(NOTE, r), NOTE.replace("First para\nsecond line\n\n", ""));
    }

    #[test]
    fn blocks_move_both_ways() {
        let n = "a\n\nb\n\nc\n";
        assert_eq!(move_block(n, 0..1, n.len()), "b\n\nc\n\na\n");
        assert_eq!(move_block(n, 6..7, 0), "c\n\na\n\nb\n");
        assert_eq!(move_block(n, 0..1, 6), "b\n\na\n\nc\n");
        assert_eq!(move_block(n, 3..4, 3), n);
    }

    #[test]
    fn enter_carries_lists_on() {
        let mut t = "- [x] done\n".to_owned();
        assert_eq!(continue_list(&mut t, 11), Some(17));
        assert_eq!(t, "- [x] done\n- [ ] ");
        let mut t = "  9. ž\nrest".to_owned();
        assert_eq!(continue_list(&mut t, 7), Some(13));
        assert_eq!(t, "  9. ž\n  10. rest");
        // Enter on an empty item ends the list.
        let mut t = "- a\n- \n".to_owned();
        assert_eq!(continue_list(&mut t, 7), Some(4));
        assert_eq!(t, "- a\n");
        let mut t = "plain\n".to_owned();
        assert_eq!(continue_list(&mut t, 6), None);
    }

    #[test]
    fn notes_become_titles() {
        assert_eq!(title_and_body("- [ ] Fix the **dash**\n  it's too fast"), ("Fix the dash".into(), "  it's too fast".into()));
        assert_eq!(title_and_body("## Archer map"), ("Archer map".into(), String::new()));
        assert_eq!(title_and_body("> [!note] Camera\n> shakes"), ("Camera".into(), "> shakes".into()));
        let long = "word ".repeat(40);
        let (t, b) = title_and_body(&long);
        assert!(t.chars().count() <= 82 && t.ends_with('…'));
        assert_eq!(b, long.trim());
    }

    #[test]
    fn source_text_is_shown_unchanged() {
        let s = "# T **b**\n- [ ] x `c` [[L]]\n```\n**\n```\n| a | b |\nunclosed ** and `";
        assert_eq!(source_job(s, 300.0).text, s);
    }
}
