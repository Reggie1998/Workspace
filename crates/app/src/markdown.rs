//! Markdown, Obsidian flavour: `[[wikilinks]]`, `![[embeds]]`, callouts,
//! frontmatter, task lists and tables.
//!
//! Parsed once into a small block tree ([`parse`]), then either
//! * shown as interactive egui widgets on a note page ([`show`]), or
//! * flattened into styled runs ([`flatten`]) and painted at any zoom on board
//!   cards ([`card_job`]).

use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

use eframe::egui::{
    self, Align, Color32, FontFamily, FontId, RichText, Stroke, TextFormat, text::LayoutJob,
};
use pulldown_cmark::{CodeBlockKind, Event, HeadingLevel, LinkType, Options, Parser, Tag, TagEnd};

use crate::images::TextureCache;
use crate::reading::{body, letters, prose, row};
use crate::render::ACCENT;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Style {
    pub bold: bool,
    pub italic: bool,
    pub strike: bool,
    pub tone: Tone,
}

/// Colour given to a measured change: better or worse.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Tone {
    #[default]
    Plain,
    Good,
    Bad,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Inline {
    Text(String, Style),
    Code(String),
    Link { text: String, dest: String, wiki: bool, style: Style },
    /// `![[file]]` / `![](file)`. `alt` carries Obsidian's `|300` size.
    Embed { dest: String, alt: String, wiki: bool },
    Break,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ListItem {
    /// `Some(done)` for `- [ ]` tasks, with the byte offset of the `[` in the source.
    pub task: Option<(bool, usize)>,
    pub blocks: Vec<Block>,
    /// Where the item is in the source (byte offsets), nested items included.
    pub span: Range<usize>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Block {
    Heading(u8, Vec<Inline>),
    Para(Vec<Inline>),
    List { start: Option<u64>, items: Vec<ListItem> },
    Code { lang: String, text: String },
    Quote(Vec<Block>),
    Table { head: Vec<Vec<Inline>>, rows: Vec<Vec<Vec<Inline>>> },
    Rule,
    Front(String),
}

enum Frame {
    Blocks(Vec<Block>),
    Quote(Vec<Block>),
    List(Option<u64>, Vec<ListItem>),
    Item(ListItem, Vec<Inline>),
    Inlines(Option<u8>, Vec<Inline>), // heading level, or paragraph
    Table { head: Vec<Vec<Inline>>, rows: Vec<Vec<Vec<Inline>>>, row: Vec<Vec<Inline>>, in_head: bool },
    Cell(Vec<Inline>),
    Code(String, String),
    Front(String),
    Skip,
}

pub fn options() -> Options {
    Options::ENABLE_TABLES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_WIKILINKS
        | Options::ENABLE_YAML_STYLE_METADATA_BLOCKS
}

fn level(l: HeadingLevel) -> u8 {
    match l {
        HeadingLevel::H1 => 1,
        HeadingLevel::H2 => 2,
        HeadingLevel::H3 => 3,
        HeadingLevel::H4 => 4,
        HeadingLevel::H5 => 5,
        HeadingLevel::H6 => 6,
    }
}

/// Parse markdown into blocks.
pub fn parse(text: &str) -> Vec<Block> {
    parse_spanned(text).into_iter().map(|(b, _)| b).collect()
}

/// A block's range without the blank space around it, starting at its line's start.
fn tidy_span(text: &str, r: Range<usize>) -> Range<usize> {
    let end = r.start + text[r.clone()].trim_end().len();
    let line = text[..r.start].rfind('\n').map_or(0, |i| i + 1);
    let start = if text[line..r.start].trim().is_empty() { line } else { r.start };
    start..end.max(start)
}

/// Parse markdown into its top-level blocks, each with where it is in `text` (byte
/// offsets), so a block can be edited in place.
pub fn parse_spanned(text: &str) -> Vec<(Block, Range<usize>)> {
    let mut spans: Vec<Range<usize>> = Vec::new();
    let mut depth = 0usize;
    let mut outer = 0..0;
    let mut stack: Vec<Frame> = vec![Frame::Blocks(Vec::new())];
    let mut style = Style::default();
    // Open link/image: (dest, wiki, collected text).
    let mut link: Option<(String, bool, String)> = None;
    let mut image: Option<(String, bool, String)> = None;

    fn push_inline(stack: &mut [Frame], i: Inline) {
        for f in stack.iter_mut().rev() {
            match f {
                Frame::Inlines(_, v) | Frame::Item(_, v) | Frame::Cell(v) => {
                    v.push(i);
                    return;
                }
                Frame::Skip | Frame::Code(..) | Frame::Front(_) => return,
                _ => {}
            }
        }
    }
    fn push_block(stack: &mut [Frame], b: Block) {
        match stack.last_mut() {
            Some(Frame::Blocks(v) | Frame::Quote(v)) => v.push(b),
            Some(Frame::Item(item, pending)) => {
                if !pending.is_empty() {
                    item.blocks.push(Block::Para(std::mem::take(pending)));
                }
                item.blocks.push(b);
            }
            _ => {}
        }
    }

    for (ev, range) in Parser::new_ext(text, options()).into_offset_iter() {
        let closes = matches!(ev, Event::End(_));
        if matches!(ev, Event::Start(_)) {
            if depth == 0 {
                outer = range.clone();
            }
            depth += 1;
        } else if depth == 0 {
            outer = range.clone(); // a rule: no start and end
        }
        match ev {
            Event::Start(tag) => match tag {
                Tag::Paragraph => stack.push(Frame::Inlines(None, Vec::new())),
                Tag::Heading { level: l, .. } => stack.push(Frame::Inlines(Some(level(l)), Vec::new())),
                Tag::BlockQuote(_) => stack.push(Frame::Quote(Vec::new())),
                Tag::CodeBlock(kind) => {
                    let lang = match kind {
                        CodeBlockKind::Fenced(l) => l.to_string(),
                        CodeBlockKind::Indented => String::new(),
                    };
                    stack.push(Frame::Code(lang, String::new()));
                }
                Tag::List(start) => stack.push(Frame::List(start, Vec::new())),
                Tag::Item => stack.push(Frame::Item(ListItem { task: None, blocks: Vec::new(), span: tidy_span(text, range.clone()) }, Vec::new())),
                Tag::Table(_) => stack.push(Frame::Table { head: Vec::new(), rows: Vec::new(), row: Vec::new(), in_head: false }),
                Tag::TableHead => {
                    if let Some(Frame::Table { in_head, .. }) = stack.last_mut() {
                        *in_head = true;
                    }
                }
                Tag::TableRow => {}
                Tag::TableCell => stack.push(Frame::Cell(Vec::new())),
                Tag::Emphasis => style.italic = true,
                Tag::Strong => style.bold = true,
                Tag::Strikethrough => style.strike = true,
                Tag::Link { link_type, dest_url, .. } => {
                    link = Some((dest_url.to_string(), matches!(link_type, LinkType::WikiLink { .. }), String::new()));
                }
                Tag::Image { link_type, dest_url, .. } => {
                    image = Some((dest_url.to_string(), matches!(link_type, LinkType::WikiLink { .. }), String::new()));
                }
                Tag::MetadataBlock(_) => stack.push(Frame::Front(String::new())),
                _ => stack.push(Frame::Skip),
            },
            Event::End(end) => match end {
                TagEnd::Paragraph | TagEnd::Heading(_) => {
                    if let Some(Frame::Inlines(h, v)) = stack.pop() {
                        let b = match h {
                            Some(l) => Block::Heading(l, v),
                            None => Block::Para(v),
                        };
                        push_block(&mut stack, b);
                    }
                }
                TagEnd::BlockQuote(_) => {
                    if let Some(Frame::Quote(v)) = stack.pop() {
                        push_block(&mut stack, Block::Quote(v));
                    }
                }
                TagEnd::CodeBlock => {
                    if let Some(Frame::Code(lang, text)) = stack.pop() {
                        push_block(&mut stack, Block::Code { lang, text });
                    }
                }
                TagEnd::List(_) => {
                    if let Some(Frame::List(start, items)) = stack.pop() {
                        push_block(&mut stack, Block::List { start, items });
                    }
                }
                TagEnd::Item => {
                    if let Some(Frame::Item(mut item, pending)) = stack.pop() {
                        if !pending.is_empty() {
                            item.blocks.push(Block::Para(pending));
                        }
                        if let Some(Frame::List(_, items)) = stack.last_mut() {
                            items.push(item);
                        }
                    }
                }
                TagEnd::TableCell => {
                    if let Some(Frame::Cell(v)) = stack.pop()
                        && let Some(Frame::Table { row, .. }) = stack.last_mut()
                    {
                        row.push(v);
                    }
                }
                TagEnd::TableHead | TagEnd::TableRow => {
                    if let Some(Frame::Table { head, rows, row, in_head }) = stack.last_mut() {
                        let r = std::mem::take(row);
                        if *in_head {
                            *head = r;
                            *in_head = false;
                        } else {
                            rows.push(r);
                        }
                    }
                }
                TagEnd::Table => {
                    if let Some(Frame::Table { head, rows, .. }) = stack.pop() {
                        push_block(&mut stack, Block::Table { head, rows });
                    }
                }
                TagEnd::Emphasis => style.italic = false,
                TagEnd::Strong => style.bold = false,
                TagEnd::Strikethrough => style.strike = false,
                TagEnd::Link => {
                    if let Some((dest, wiki, text)) = link.take() {
                        push_inline(&mut stack, Inline::Link { text, dest, wiki, style });
                    }
                }
                TagEnd::Image => {
                    if let Some((dest, wiki, alt)) = image.take() {
                        push_inline(&mut stack, Inline::Embed { dest, alt, wiki });
                    }
                }
                TagEnd::MetadataBlock(_) => {
                    if let Some(Frame::Front(t)) = stack.pop() {
                        push_block(&mut stack, Block::Front(t));
                    }
                }
                _ => {
                    if matches!(stack.last(), Some(Frame::Skip)) {
                        stack.pop();
                    }
                }
            },
            Event::Text(t) => {
                if let Some((_, _, s)) = image.as_mut() {
                    s.push_str(&t);
                } else if let Some((_, _, s)) = link.as_mut() {
                    s.push_str(&t);
                } else {
                    match stack.last_mut() {
                        Some(Frame::Code(_, s) | Frame::Front(s)) => s.push_str(&t),
                        _ => {
                            for i in autolink(&t, style) {
                                push_inline(&mut stack, i);
                            }
                        }
                    }
                }
            }
            Event::Code(t) => {
                if let Some((_, _, s)) = link.as_mut() {
                    s.push_str(&t);
                } else {
                    push_inline(&mut stack, Inline::Code(t.to_string()));
                }
            }
            Event::InlineMath(t) | Event::DisplayMath(t) => push_inline(&mut stack, Inline::Code(t.to_string())),
            Event::SoftBreak => {
                if let Some((_, _, s)) = link.as_mut() {
                    s.push(' ');
                } else {
                    // Obsidian shows single newlines as line breaks.
                    push_inline(&mut stack, Inline::Break);
                }
            }
            Event::HardBreak => push_inline(&mut stack, Inline::Break),
            Event::Rule => push_block(&mut stack, Block::Rule),
            Event::TaskListMarker(done) => {
                if let Some(Frame::Item(item, _)) = stack.last_mut() {
                    item.task = Some((done, range.start));
                }
            }
            Event::Html(h) | Event::InlineHtml(h) => {
                // Shown as plain text (Obsidian renders HTML; we don't).
                let h = h.trim();
                if !h.is_empty() && !h.starts_with("<!--") {
                    push_inline(&mut stack, Inline::Text(h.to_owned(), Style::default()));
                }
            }
            Event::FootnoteReference(_) => {}
        }
        if closes {
            depth = depth.saturating_sub(1);
        }
        // Not everything makes a block (HTML is skipped), so go by how many there are.
        if depth == 0
            && let Some(Frame::Blocks(v)) = stack.first()
        {
            while spans.len() < v.len() {
                spans.push(tidy_span(text, outer.clone()));
            }
        }
    }
    match stack.into_iter().next() {
        Some(Frame::Blocks(v)) => v.into_iter().zip(spans).collect(),
        _ => Vec::new(),
    }
}

/// Split text so bare `http(s)://` URLs become links (Obsidian links them too).
fn autolink(t: &str, style: Style) -> Vec<Inline> {
    let mut out = Vec::new();
    let mut rest = t;
    while let Some(start) = ["https://", "http://"].iter().filter_map(|p| rest.find(p)).min() {
        let len = rest[start..].find(char::is_whitespace).unwrap_or(rest.len() - start);
        let url = rest[start..start + len].trim_end_matches(['.', ',', ';', ':', ')', '!', '?', '\'', '"']);
        if start > 0 {
            out.push(Inline::Text(rest[..start].to_owned(), style));
        }
        out.push(Inline::Link { text: url.to_owned(), dest: url.to_owned(), wiki: false, style });
        rest = &rest[start + url.len()..];
    }
    if !rest.is_empty() {
        out.push(Inline::Text(rest.to_owned(), style));
    }
    out
}

pub fn plain(inlines: &[Inline]) -> String {
    let mut s = String::new();
    for i in inlines {
        match i {
            Inline::Text(t, _) | Inline::Code(t) => s.push_str(t),
            Inline::Link { text, dest, .. } => s.push_str(if text.is_empty() { dest } else { text }),
            Inline::Embed { dest, .. } => s.push_str(dest),
            Inline::Break => s.push('\n'),
        }
    }
    s
}

/// Headings of a note, for the outline.
pub fn outline<'a>(blocks: impl Iterator<Item = &'a Block>) -> Vec<(u8, String)> {
    blocks
        .filter_map(|b| match b {
            Block::Heading(l, v) => Some((*l, plain(v))),
            _ => None,
        })
        .collect()
}

/// An Obsidian callout (`> [!note] Title`) at the start of a quote: kind, title, and
/// the first paragraph with the marker line removed.
fn callout(blocks: &[Block]) -> Option<(String, String, Vec<Inline>)> {
    let Some(Block::Para(first)) = blocks.first() else { return None };
    let text = plain(first);
    let rest = text.strip_prefix("[!")?;
    let close = rest.find(']')?;
    let kind = rest[..close].trim_end_matches(['+', '-']).to_lowercase();
    let after = &rest[close + 1..];
    let title_end = after.find('\n').unwrap_or(after.len());
    let title = after[..title_end].trim().to_owned();
    // Drop the marker line from the inlines: everything up to the first break.
    let mut body = Vec::new();
    let mut skipping = true;
    for i in first {
        if skipping {
            if matches!(i, Inline::Break) {
                skipping = false;
            }
            continue;
        }
        body.push(i.clone());
    }
    let title = if title.is_empty() { capitalise(&kind) } else { title };
    Some((kind, title, body))
}

fn capitalise(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

fn callout_color(kind: &str) -> Color32 {
    match kind {
        "warning" | "caution" | "attention" => Color32::from_rgb(233, 151, 63),
        "danger" | "error" | "bug" | "failure" | "fail" | "missing" => Color32::from_rgb(251, 70, 76),
        "success" | "check" | "done" => Color32::from_rgb(68, 207, 110),
        "question" | "help" | "faq" => Color32::from_rgb(224, 222, 113),
        "example" => Color32::from_rgb(168, 130, 255),
        "quote" | "cite" => Color32::from_gray(150),
        "tip" | "hint" | "important" => Color32::from_rgb(83, 223, 221),
        _ => ACCENT,
    }
}

// ------------------------------------------------------------------ note pages

/// What a click on rendered markdown asks for.
pub enum MdClick {
    Wiki { target: String },
    Url(String),
    ToggleTask(usize),
    /// An image was clicked (selects it, for Ctrl+C), or double-clicked (opens it).
    Image { path: String, open: bool },
    /// Play a video in the place with this key, or stop it.
    Video { key: u64, video: crate::videos::Video },
    StopVideo,
}

pub struct MdCtx<'a> {
    pub resolve: &'a dyn Fn(&str) -> Option<String>,
    pub load_text: &'a dyn Fn(&str) -> Option<String>,
    pub textures: &'a mut TextureCache,
    /// Shows links to videos as videos, where there are any to show.
    pub videos: Option<&'a mut crate::videos::Videos>,
    pub storage: &'a dyn board_core::Storage,
    pub frame: u64,
    pub clicks: &'a mut Vec<MdClick>,
    /// Heading to scroll to (from the outline).
    pub scroll_to: Option<String>,
    /// Embedded notes nest at most this deep.
    pub depth: u32,
    pub tasks_clickable: bool,
    /// The image shown as selected.
    pub selected_image: Option<String>,
    /// Filled in while drawing: where list items ended up, with their source ranges...
    pub items: Vec<(egui::Rect, Range<usize>)>,
    /// ...and images, with their files.
    pub images: Vec<(egui::Rect, String)>,
}

pub fn heading_size(l: u8) -> f32 {
    body() * [1.6, 1.4, 1.2, 1.1][(l as usize).clamp(1, 4) - 1]
}

/// The blank space between two blocks: about a line, on top of what's always between
/// things.
pub fn gap(ui: &egui::Ui) -> f32 {
    (body() * 0.95 - ui.spacing().item_spacing.y).max(4.0)
}

fn rich(t: &str, s: Style, size: f32) -> RichText {
    let mut r = prose(t, size);
    if s.bold {
        r = r.strong().family(crate::theme::bold());
    }
    if s.italic {
        r = r.italics();
    }
    if s.strike {
        r = r.strikethrough();
    }
    match s.tone {
        Tone::Plain => r,
        Tone::Good => r.color(GOOD),
        Tone::Bad => r.color(BAD),
    }
}

pub const GOOD: Color32 = Color32::from_rgb(120, 213, 150);
pub const BAD: Color32 = Color32::from_rgb(255, 160, 144);

pub fn show(ui: &mut egui::Ui, blocks: &[Block], md: &mut MdCtx<'_>) {
    for (i, b) in blocks.iter().enumerate() {
        if i > 0 {
            // (A list within a list follows right on.)
            ui.add_space(if matches!(b, Block::List { .. }) && ui.spacing().item_spacing.y < 3.0 { 0.0 } else { gap(ui) });
        }
        show_block(ui, b, md);
    }
}

pub fn show_block(ui: &mut egui::Ui, b: &Block, md: &mut MdCtx<'_>) {
    match b {
        Block::Heading(l, v) => {
            ui.add_space(body() * if *l <= 2 { 0.7 } else { 0.4 });
            let title = plain(v);
            let r = ui.label(prose(&title, heading_size(*l)).family(crate::theme::bold()));
            if md.scroll_to.as_deref() == Some(title.as_str()) {
                r.scroll_to_me(Some(Align::TOP));
                md.scroll_to = None;
            }
            if *l <= 2 {
                ui.separator();
            }
        }
        Block::Para(v) => show_para(ui, v, body(), md),
        Block::List { start, items } => {
            let between = ui.spacing().item_spacing.y;
            ui.spacing_mut().item_spacing.y = between.min(4.0);
            for (n, item) in items.iter().enumerate() {
                let row = ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    ui.spacing_mut().interact_size.y = row(body()); // the box is beside its first line
                    match (item.task, start) {
                        (Some((done, offset)), _) => {
                            let mut d = done;
                            let r = ui.add_enabled(md.tasks_clickable, egui::Checkbox::without_text(&mut d));
                            if r.clicked() {
                                md.clicks.push(MdClick::ToggleTask(offset));
                            }
                        }
                        (None, Some(s)) => {
                            ui.label(prose(format!("{}.", s + n as u64), body()).weak());
                        }
                        (None, None) => {
                            ui.label(prose("•", body()).weak());
                        }
                    }
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 2.0;
                        show(ui, &item.blocks, md);
                    });
                });
                if md.depth == 0 {
                    md.items.push((row.response.rect, item.span.clone()));
                }
            }
            ui.spacing_mut().item_spacing.y = between;
        }
        Block::Code { text, .. } => {
            egui::Frame::new()
                .fill(crate::theme::WELL)
                .corner_radius(4.0)
                .inner_margin(egui::Margin::same(10))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.add(egui::Label::new(prose(text.trim_end(), body() * 0.875).monospace()).wrap());
                });
        }
        Block::Quote(inner) => {
            let (color, title, said) = match callout(inner) {
                Some((kind, title, first)) => {
                    let mut rest = inner[1..].to_vec();
                    if !first.is_empty() {
                        rest.insert(0, Block::Para(first));
                    }
                    (callout_color(&kind), Some(title), rest)
                }
                None => (Color32::from_gray(90), None, inner.clone()),
            };
            let fill = if title.is_some() { color.gamma_multiply(0.12) } else { Color32::TRANSPARENT };
            let r = egui::Frame::new()
                .fill(fill)
                .corner_radius(4.0)
                .inner_margin(egui::Margin { left: 14, right: 10, top: 8, bottom: 8 })
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    if let Some(t) = &title {
                        ui.label(prose(t, body()).family(crate::theme::bold()).color(color));
                    }
                    show(ui, &said, md);
                });
            let rect = r.response.rect;
            ui.painter().line_segment(
                [rect.left_top() + egui::vec2(2.0, 2.0), rect.left_bottom() + egui::vec2(2.0, -2.0)],
                Stroke::new(3.0, color),
            );
        }
        Block::Table { head, rows } => show_table(ui, head, rows, md),
        Block::Rule => {
            ui.separator();
        }
        Block::Front(yaml) => {
            if md.depth > 0 {
                return;
            }
            egui::CollapsingHeader::new(RichText::new("Properties").small().weak())
                .default_open(false)
                .id_salt("frontmatter")
                .show(ui, |ui| {
                    egui::Grid::new("props").spacing([12.0, 3.0]).show(ui, |ui| {
                        for line in yaml.lines().filter(|l| !l.trim().is_empty()) {
                            match line.split_once(':') {
                                Some((k, v)) if !line.starts_with(' ') && !line.starts_with('-') => {
                                    ui.label(RichText::new(k.trim()).weak());
                                    ui.label(v.trim());
                                }
                                _ => {
                                    ui.label("");
                                    ui.label(line.trim());
                                }
                            }
                            ui.end_row();
                        }
                    });
                });
        }
    }
}

/// Column widths for a table, the way browsers size tables automatically: every
/// column at its natural (unwrapped) width if that fits in `avail`; otherwise each column
/// keeps at least its longest word and the spare room goes to the columns in proportion
/// to how much wider they'd like to be. If even the longest words don't fit, the table
/// is wider than `avail` (and scrolls).
fn table_widths(min: &[f32], natural: &[f32], avail: f32) -> Vec<f32> {
    let (smin, snat): (f32, f32) = (min.iter().sum(), natural.iter().sum());
    if snat <= avail {
        natural.to_vec()
    } else if smin >= avail {
        min.to_vec()
    } else {
        let share = (avail - smin) / (snat - smin);
        min.iter().zip(natural).map(|(lo, hi)| lo + (hi - lo) * share).collect()
    }
}

fn show_table(ui: &mut egui::Ui, head: &[Vec<Inline>], rows: &[Vec<Vec<Inline>>], md: &mut MdCtx<'_>) {
    const PAD_X: f32 = 10.0;
    const PAD_Y: i8 = 6;
    let ncols = rows.iter().map(Vec::len).chain([head.len()]).max().unwrap_or(0);
    if ncols == 0 {
        return;
    }

    // Measure each column: its widest cell unwrapped, and its longest single word.
    let painter = ui.painter().clone();
    let width_of = |t: &str, size: f32| {
        painter.layout_no_wrap(t.to_owned(), FontId::proportional(size), Color32::WHITE).size().x + letters(size) * t.chars().count() as f32
    };
    let mut min = vec![0.0f32; ncols];
    let mut natural = vec![0.0f32; ncols];
    let cells = head.iter().map(|c| (c, body())).enumerate();
    let small = body() - 1.0;
    let rest = rows.iter().flat_map(|r| r.iter().enumerate().map(|(i, c)| (i, (c, small))));
    for (col, (cell, size)) in cells.chain(rest) {
        let text = plain(cell);
        for line in text.lines() {
            natural[col] = natural[col].max(width_of(line, size));
        }
        for word in text.split_whitespace() {
            min[col] = min[col].max(width_of(word, size));
        }
    }
    // Room for the cell padding, plus a little slack so text at exactly its natural
    // width doesn't wrap (cells are drawn as several labels, which round differently).
    for (lo, hi) in min.iter_mut().zip(natural.iter_mut()) {
        *lo = (*lo + 2.0).ceil() + 2.0 * PAD_X;
        *hi = (*hi + 4.0).ceil().max(*lo - 2.0 * PAD_X) + 2.0 * PAD_X;
    }
    let widths = table_widths(&min, &natural, (ui.available_width() - 2.0).max(1.0));

    let border = Color32::from_gray(52);
    egui::Frame::new()
        .stroke(Stroke::new(1.0, Color32::from_gray(64)))
        .corner_radius(4.0)
        .show(ui, |ui| {
            egui::ScrollArea::horizontal().id_salt(ui.next_auto_id()).show(ui, |ui| {
                ui.spacing_mut().item_spacing = egui::vec2(0.0, 0.0);
                let mut row_rects = Vec::with_capacity(rows.len() + 1);
                let all_rows = std::iter::once((true, head)).chain(rows.iter().map(|r| (false, r.as_slice())));
                for (n, (is_head, row)) in all_rows.enumerate() {
                    let background = ui.painter().add(egui::Shape::Noop);
                    let rect = ui
                        .horizontal_top(|ui| {
                            for (col, &w) in widths.iter().enumerate() {
                                ui.allocate_ui_with_layout(egui::vec2(w, 0.0), egui::Layout::top_down(Align::Min), |ui| {
                                    ui.set_width(w);
                                    egui::Frame::new()
                                        .inner_margin(egui::Margin::symmetric(PAD_X as i8, PAD_Y))
                                        .show(ui, |ui| {
                                            ui.set_width(w - 2.0 * PAD_X);
                                            match row.get(col) {
                                                Some(cell) if is_head => {
                                                    ui.label(prose(plain(cell), body()).strong());
                                                }
                                                Some(cell) => show_para(ui, cell, small, md),
                                                None => {}
                                            }
                                        });
                                });
                            }
                        })
                        .response
                        .rect;
                    if is_head {
                        ui.painter().set(background, egui::Shape::rect_filled(rect, 0.0, Color32::from_white_alpha(6)));
                    } else if n % 2 == 0 {
                        ui.painter().set(background, egui::Shape::rect_filled(rect, 0.0, Color32::from_white_alpha(3)));
                    }
                    row_rects.push(rect);
                }
                // Grid lines between rows and between columns.
                let (Some(first), Some(last)) = (row_rects.first(), row_rects.last()) else { return };
                let (top, bottom) = (first.top(), last.bottom());
                for (i, r) in row_rects.iter().enumerate().take(row_rects.len() - 1) {
                    let col = if i == 0 { Color32::from_gray(72) } else { border };
                    ui.painter().hline(r.x_range(), r.bottom(), Stroke::new(1.0, col));
                }
                let mut x = first.left();
                for w in &widths[..widths.len() - 1] {
                    x += w;
                    ui.painter().vline(x, top..=bottom, Stroke::new(1.0, border));
                }
            });
        });
}

fn show_para(ui: &mut egui::Ui, v: &[Inline], size: f32, md: &mut MdCtx<'_>) {
    if md.videos.is_some()
        && let Some(video) = lone_video(v)
    {
        return show_video(ui, video, md);
    }
    // A paragraph of only embeds (the usual `![[image.png]]` line) shows them as blocks.
    let only_embeds = v.iter().all(|i| match i {
        Inline::Embed { .. } | Inline::Break => true,
        Inline::Text(t, _) => t.trim().is_empty(),
        _ => false,
    }) && v.iter().any(|i| matches!(i, Inline::Embed { .. }));
    if only_embeds {
        for i in v {
            if let Inline::Embed { dest, alt, wiki } = i {
                show_embed(ui, dest, alt, *wiki, md);
            }
        }
        return;
    }
    // An embed on a line of its own inside a paragraph is shown too, between the text.
    let lines: Vec<&[Inline]> = v.split(|i| matches!(i, Inline::Break)).collect();
    let videos = md.videos.is_some();
    let is_embed = |l: &[Inline]| matches!(l, [Inline::Embed { .. }]) || (videos && lone_video(l).is_some());
    if lines.iter().any(|l| is_embed(l)) {
        let mut at = 0;
        while at < lines.len() {
            let n = lines[at..].iter().take_while(|l| !is_embed(l)).count();
            if n > 0 {
                let text: Vec<Inline> = lines[at..at + n].join(&Inline::Break);
                if !text.is_empty() {
                    show_para(ui, &text, size, md);
                }
                at += n;
            } else {
                show_para(ui, lines[at], size, md);
                at += 1;
            }
        }
        return;
    }
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        for i in v {
            match i {
                Inline::Text(t, s) => {
                    ui.label(rich(t, *s, size));
                }
                Inline::Code(t) => {
                    ui.label(prose(t, size).code().size(size * 0.9));
                }
                Inline::Link { text, dest, wiki, style } => {
                    let resolved = !*wiki || (md.resolve)(dest.split('#').next().unwrap_or(dest)).is_some();
                    let shown = if text.is_empty() { dest.as_str() } else { text.as_str() };
                    let color = if resolved { ACCENT } else { ACCENT.gamma_multiply(0.55) };
                    let r = ui
                        .add(egui::Label::new(rich(shown, *style, size).color(color)).sense(egui::Sense::click()))
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .on_hover_text(if resolved { dest.clone() } else { format!("{dest} (not created yet)") });
                    if r.clicked() {
                        md.clicks.push(if *wiki { MdClick::Wiki { target: dest.clone() } } else { link_click(dest) });
                    }
                }
                Inline::Embed { dest, .. } => {
                    if ui.link(prose(format!("[{dest}]"), size)).clicked() {
                        md.clicks.push(MdClick::Wiki { target: dest.clone() });
                    }
                }
                Inline::Break => ui.end_row(),
            }
        }
    });
}

/// The video, if a link to one is all there is.
fn lone_video(v: &[Inline]) -> Option<crate::videos::Video> {
    let mut all = v.iter().filter(|i| !matches!(i, Inline::Text(t, _) if t.trim().is_empty()));
    match (all.next()?, all.next()) {
        (Inline::Link { text, dest, wiki: false, .. }, None) if text == dest => crate::videos::Video::of_link(dest),
        (Inline::Embed { dest, wiki: false, .. }, None) => crate::videos::Video::of_link(dest),
        _ => None,
    }
}

fn show_video(ui: &mut egui::Ui, video: crate::videos::Video, md: &mut MdCtx<'_>) {
    use crate::videos;
    let Some(all) = md.videos.as_deref_mut() else { return };
    let key = videos::key(("page", &video.id));
    let playing = all.is_playing(key);
    let width = ui.available_width().min(680.0);
    let tall = (width * 9.0 / 16.0).round() + if playing { videos::BAR } else { 0.0 };
    let (r, hit) = ui.allocate_exact_size(egui::vec2(width, tall), egui::Sense::click());
    if !ui.is_rect_visible(r) {
        return;
    }
    let title = all.about(ui.ctx(), &video.id).title.clone();
    let title = if title.is_empty() { "YouTube video".to_owned() } else { title };
    let tex = all.picture(ui.ctx(), md.textures, &video.id, md.frame);
    let bar = egui::Rect::from_min_size(r.min, egui::vec2(width, videos::BAR));
    let round = egui::CornerRadius::same(8);
    let p = ui.painter();
    if playing {
        let body = egui::Rect::from_min_max(bar.left_bottom(), r.max);
        p.rect_filled(r, round, crate::theme::BAR);
        videos::paint_picture(p, body, tex, egui::CornerRadius::ZERO);
        all.show_at(body, ui.clip_rect());
    } else {
        videos::paint_picture(p, r, tex, round);
        p.rect_filled(bar, egui::CornerRadius { sw: 0, se: 0, ..round }, Color32::from_black_alpha(185));
        videos::paint_button(p, videos::layout(r).button(), hit.hovered());
    }
    let ink = Color32::from_gray(232);
    let mut job = egui::text::LayoutJob::simple_singleline(title, egui::FontId::proportional(15.0), ink);
    job.wrap = egui::text::TextWrapping::truncate_at_width(width - 20.0 - if playing { 2.0 * videos::BAR } else { 0.0 });
    let g = p.layout_job(job);
    p.galley(egui::pos2(bar.left() + 10.0, bar.center().y - g.size().y * 0.5), g, ink);
    if playing {
        match videos::bar_buttons(ui, bar, hit.id) {
            Some(videos::Pressed::Stop) => md.clicks.push(MdClick::StopVideo),
            Some(videos::Pressed::Browser) => md.clicks.extend([MdClick::StopVideo, MdClick::Url(video.url())]),
            None => {}
        }
        return;
    }
    hit.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Play the video"));
    if hit.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
        md.clicks.push(MdClick::Video { key, video });
    }
}

fn link_click(dest: &str) -> MdClick {
    if dest.contains("://") || dest.starts_with("mailto:") {
        MdClick::Url(dest.to_owned())
    } else {
        // A markdown link to a vault file: `[text](Folder/Note.md)` (URL-encoded spaces).
        MdClick::Wiki { target: dest.replace("%20", " ") }
    }
}

fn show_embed(ui: &mut egui::Ui, dest: &str, alt: &str, wiki: bool, md: &mut MdCtx<'_>) {
    let target = if wiki { dest.to_owned() } else { dest.replace("%20", " ") };
    let file = target.split('#').next().unwrap_or(&target).to_owned();
    if dest.contains("://") {
        // An image on the web (GitHub issues have these): shown as a link, not downloaded.
        if ui.link(prose(format!("Image: {dest}"), body())).clicked() {
            md.clicks.push(MdClick::Url(dest.to_owned()));
        }
        return;
    }
    let Some(path) = (md.resolve)(&file) else {
        ui.label(RichText::new(format!("Missing: {file}")).weak().italics());
        return;
    };
    if board_core::canvas_file::is_image_path(&path) {
        // `|300` or `|300x200` sets the width.
        let want_w: Option<f32> = alt.split('x').next().and_then(|w| w.trim().parse().ok());
        match md.textures.get(ui.ctx(), md.storage, &path, md.frame) {
            Some(tex) => {
                let w = want_w.unwrap_or(tex.size[0] as f32).min(ui.available_width());
                let size = egui::vec2(w, w / tex.aspect());
                let r = ui.add(egui::Image::new((tex.id, size)).sense(egui::Sense::click()));
                if md.selected_image.as_deref() == Some(path.as_str()) {
                    ui.painter().rect_stroke(r.rect.expand(2.0), 3.0, Stroke::new(2.0, ACCENT), egui::StrokeKind::Outside);
                }
                if r.clicked() {
                    md.clicks.push(MdClick::Image { path: path.clone(), open: r.double_clicked() });
                }
                md.images.push((r.rect, path));
            }
            None => {
                let w = want_w.unwrap_or(320.0).min(ui.available_width());
                let (r, _) = ui.allocate_exact_size(egui::vec2(w, w * 0.6), egui::Sense::hover());
                ui.painter().rect_filled(r, 4.0, Color32::from_rgb(34, 37, 44));
            }
        }
        return;
    }
    // An embedded note: its content in a frame, one level deep.
    let title = board_core::storage::stem(&path).to_owned();
    egui::Frame::new()
        .stroke(Stroke::new(1.0, Color32::from_gray(60)))
        .corner_radius(4.0)
        .inner_margin(egui::Margin::same(10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            if ui.link(RichText::new(&title).strong()).clicked() {
                md.clicks.push(MdClick::Wiki { target: path.clone() });
            }
            if md.depth < 1
                && path.ends_with(".md")
                && let Some(text) = (md.load_text)(&path)
            {
                let blocks = parse(&text);
                md.depth += 1;
                let tasks = std::mem::replace(&mut md.tasks_clickable, false);
                show(ui, &blocks, md);
                md.tasks_clickable = tasks;
                md.depth -= 1;
            }
        });
}

// ------------------------------------------------------------------ board cards

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum RunKind {
    Body,
    Strong,
    Italic,
    Code,
    Link,
    Dim,
    Heading(u8),
    /// A small blank line between blocks.
    Gap,
}

#[derive(Clone, Debug)]
pub struct Run {
    pub text: String,
    pub kind: RunKind,
}

fn runs_inline(v: &[Inline], dim: bool, out: &mut Vec<Run>) {
    for i in v {
        let (text, kind) = match i {
            Inline::Text(t, s) => (
                t.clone(),
                if dim {
                    RunKind::Dim
                } else if s.bold {
                    RunKind::Strong
                } else if s.italic {
                    RunKind::Italic
                } else {
                    RunKind::Body
                },
            ),
            Inline::Code(t) => (t.clone(), RunKind::Code),
            Inline::Link { text, dest, .. } => (if text.is_empty() { dest.clone() } else { text.clone() }, RunKind::Link),
            Inline::Embed { dest, .. } => (format!("[{dest}]"), RunKind::Link),
            Inline::Break => ("\n".into(), RunKind::Body),
        };
        out.push(Run { text, kind });
    }
}

fn runs_blocks(blocks: &[Block], dim: bool, indent: &str, out: &mut Vec<Run>) {
    for (n, b) in blocks.iter().enumerate() {
        if n > 0 && indent.is_empty() {
            out.push(Run { text: "\n".into(), kind: RunKind::Gap });
        }
        match b {
            Block::Heading(l, v) => {
                out.push(Run { text: plain(v), kind: RunKind::Heading(*l) });
                out.push(Run { text: "\n".into(), kind: RunKind::Body });
            }
            Block::Para(v) => {
                runs_inline(v, dim, out);
                out.push(Run { text: "\n".into(), kind: RunKind::Body });
            }
            Block::List { start, items } => {
                for (i, item) in items.iter().enumerate() {
                    let bullet = match (item.task, start) {
                        (Some((true, _)), _) => "[x] ".to_owned(),
                        (Some((false, _)), _) => "[ ] ".to_owned(),
                        (None, Some(s)) => format!("{}. ", s + i as u64),
                        (None, None) => "• ".to_owned(),
                    };
                    out.push(Run { text: format!("{indent}{bullet}"), kind: RunKind::Dim });
                    let mut inner = Vec::new();
                    runs_blocks(&item.blocks, dim, &format!("{indent}    "), &mut inner);
                    out.extend(inner);
                }
            }
            Block::Code { text, .. } => {
                out.push(Run { text: text.trim_end().to_owned(), kind: RunKind::Code });
                out.push(Run { text: "\n".into(), kind: RunKind::Body });
            }
            Block::Quote(inner) => runs_blocks(inner, true, indent, out),
            Block::Table { head, rows } => {
                for row in std::iter::once(head).chain(rows) {
                    let line = row.iter().map(|c| plain(c)).collect::<Vec<_>>().join("  |  ");
                    out.push(Run { text: line + "\n", kind: RunKind::Body });
                }
            }
            Block::Rule => out.push(Run { text: "\n".into(), kind: RunKind::Gap }),
            Block::Front(_) => {}
        }
    }
}

/// Markdown → styled runs for painting on a card. Long notes are cut, since a card
/// only ever shows the top part.
pub fn flatten(text: &str) -> Vec<Run> {
    const MAX: usize = 2500;
    let cut = if text.len() > MAX {
        let end = text[..MAX].rfind('\n').unwrap_or(MAX);
        let mut end = end.min(MAX);
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        &text[..end]
    } else {
        text
    };
    let mut out = Vec::new();
    runs_blocks(&parse(cut), false, "", &mut out);
    if let Some(last) = out.last_mut()
        && last.text == "\n"
    {
        out.pop();
    }
    out
}

/// Caches [`flatten`] results by content key, since boards repaint every frame.
#[derive(Default)]
pub struct RunCache {
    map: HashMap<u64, Arc<Vec<Run>>>,
}

impl RunCache {
    /// Runs for content identified by `key` (see [`crate::text_cache::key`]).
    pub fn get(&mut self, key: u64, text: &str) -> Arc<Vec<Run>> {
        if self.map.len() > 4000 {
            self.map.clear();
        }
        self.map.entry(key).or_insert_with(|| Arc::new(flatten(text))).clone()
    }
}

/// Lay out runs at body size `px` for painting.
pub fn card_job(runs: &[Run], px: f32, ink: Color32, width: f32) -> LayoutJob {
    let mut job = LayoutJob::default();
    job.wrap.max_width = width;
    for r in runs {
        let mut f = TextFormat {
            font_id: FontId::new(px, FontFamily::Proportional),
            color: ink,
            ..Default::default()
        };
        match r.kind {
            RunKind::Body => {}
            RunKind::Strong => f.color = crate::theme::strong(),
            RunKind::Italic => f.italics = true,
            RunKind::Code => {
                f.font_id = FontId::new(px * 0.9, FontFamily::Monospace);
                f.background = Color32::from_black_alpha(70);
            }
            RunKind::Link => f.color = ACCENT,
            RunKind::Dim => f.color = ink.gamma_multiply(0.65),
            RunKind::Heading(l) => {
                f.font_id = FontId::new(px * [1.55, 1.35, 1.2, 1.1, 1.0, 1.0][(l as usize - 1).min(5)], FontFamily::Proportional);
                f.color = crate::theme::strong();
            }
            RunKind::Gap => f.font_id = FontId::new(px * 0.45, FontFamily::Proportional),
        }
        job.append(&r.text, 0.0, f);
    }
    job
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tables_fill_the_page_only_when_they_need_to() {
        // Fits: natural widths.
        assert_eq!(table_widths(&[50.0, 50.0], &[100.0, 200.0], 1000.0), vec![100.0, 200.0]);
        // Too wide: exactly the page width, longer columns get more, none below its longest word.
        let w = table_widths(&[60.0, 80.0], &[200.0, 2000.0], 700.0);
        assert!((w.iter().sum::<f32>() - 700.0).abs() < 0.01);
        assert!(w[0] >= 60.0 && w[1] > w[0]);
        // Longest words don't fit: minimum widths (the table scrolls).
        assert_eq!(table_widths(&[400.0, 400.0], &[900.0, 900.0], 500.0), vec![400.0, 400.0]);
    }

    #[test]
    fn bare_urls_become_links() {
        let v = autolink("see https://a.b/c. done", Style::default());
        assert_eq!(v.len(), 3);
        assert!(matches!(&v[1], Inline::Link { dest, .. } if dest == "https://a.b/c"));
        assert!(matches!(&v[2], Inline::Text(t, _) if t == ". done"));
    }

    #[test]
    fn obsidian_syntax_parses() {
        let md = "---\ntags: [a]\n---\n# Title\nSee [[Mage Class|mage]] and `code`.\n\n- [ ] task\n- item\n\n> [!warning] Careful\n> body\n\n![[pic.png|300]]\n\n| a | b |\n|---|---|\n| 1 | 2 |\n";
        let b = parse(md);
        assert!(matches!(b[0], Block::Front(_)));
        assert!(matches!(&b[1], Block::Heading(1, v) if plain(v) == "Title"));
        let Block::Para(p) = &b[2] else { panic!("{:?}", b[2]) };
        assert!(p.iter().any(|i| matches!(i, Inline::Link { text, dest, wiki: true, .. } if text == "mage" && dest == "Mage Class")));
        let Block::List { items, .. } = &b[3] else { panic!() };
        assert_eq!(items[0].task.map(|t| t.0), Some(false));
        assert_eq!(&md[items[0].task.unwrap().1..][..3], "[ ]");
        let Block::Quote(q) = &b[4] else { panic!() };
        let (kind, title, _) = callout(q).unwrap();
        assert_eq!((kind.as_str(), title.as_str()), ("warning", "Careful"));
        let Block::Para(e) = &b[5] else { panic!() };
        assert!(matches!(&e[0], Inline::Embed { dest, alt, wiki: true } if dest == "pic.png" && alt == "300"));
        assert!(matches!(&b[6], Block::Table { rows, .. } if rows.len() == 1));
    }
}
