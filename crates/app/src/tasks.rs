//! The project's tasks. Each is a note in `_tasks/`, so it has everything a note has
//! (links, images, checklists), works in git and Obsidian, and can be tied to a GitHub
//! issue. Its stage and links are properties at the top of the file:
//!
//! ```text
//! ---
//! task: true
//! stage: doing
//! order: 3
//! issue: 12
//! ---
//! # Title
//!
//! Description
//! ```

use std::collections::HashMap;

use board_core::storage::stem;

/// Vault folder for tasks.
pub const DIR: &str = "_tasks";
/// What tasks changed, before and after: one folder per task.
pub const RESULTS_DIR: &str = "_tasks/results";

pub fn is_task(path: &str) -> bool {
    path.strip_prefix("_tasks/").is_some_and(|f| f.ends_with(".md") && !f.contains('/'))
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Stage {
    #[default]
    Todo,
    Doing,
    Review,
    Done,
}

impl Stage {
    pub const ALL: [Stage; 4] = [Stage::Todo, Stage::Doing, Stage::Review, Stage::Done];

    pub fn label(self) -> &'static str {
        match self {
            Stage::Todo => "To do",
            Stage::Doing => "Doing",
            Stage::Review => "Review",
            Stage::Done => "Done",
        }
    }
    pub fn key(self) -> &'static str {
        match self {
            Stage::Todo => "todo",
            Stage::Doing => "doing",
            Stage::Review => "review",
            Stage::Done => "done",
        }
    }
    fn parse(s: &str) -> Self {
        Self::ALL.into_iter().find(|x| x.key() == s.trim().to_lowercase()).unwrap_or_default()
    }
}

/// What a new task starts with.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TaskSeed {
    pub title: String,
    pub body: String,
}

/// A link to a vault file that a rename keeps working.
fn wikilink(path: &str) -> String {
    format!("[[{}]]", path.strip_suffix(".md").unwrap_or(path))
}

impl TaskSeed {
    /// From something written in the note `from`.
    pub fn from_text(text: &str, from: &str) -> Self {
        let (title, body) = crate::editor::title_and_body(text);
        Self { title, body: format!("{body}\n\nFrom {}", wikilink(from)).trim().to_owned() }
    }

    pub fn about_file(path: &str) -> Self {
        let embed = if board_core::canvas_file::is_image_path(path) { "!" } else { "" };
        Self { title: stem(path).to_owned(), body: format!("About {embed}{}", wikilink(path)) }
    }
}

// ---------------------------------------------------------------- the file's text

/// Byte ranges of the lines between the `---` marks, and where the text after them starts.
fn front_lines(text: &str) -> Option<(Vec<std::ops::Range<usize>>, usize)> {
    let mut at = 0;
    let mut lines = Vec::new();
    for (i, line) in text.split_inclusive('\n').enumerate() {
        let (start, end) = (at, at + line.len());
        at = end;
        let t = line.trim_end();
        match i {
            0 if t != "---" => return None,
            0 => {}
            _ if t == "---" => return Some((lines, end)),
            _ => lines.push(start..end),
        }
    }
    None
}

fn key_of(line: &str) -> Option<(&str, &str)> {
    line.split_once(':').map(|(k, v)| (k.trim(), v.trim()))
}

/// A property's value.
pub fn prop<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    let (lines, _) = front_lines(text)?;
    lines.into_iter().filter_map(|r| key_of(&text[r])).find(|(k, v)| *k == key && !v.is_empty()).map(|(_, v)| v)
}

/// The text with a property set, or removed (`None`). Everything else stays as it is.
pub fn set_prop(text: &str, key: &str, value: Option<&str>) -> String {
    let nl = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let new = value.map(|v| format!("{key}: {v}{nl}")).unwrap_or_default();
    let mut out = text.to_owned();
    match front_lines(text) {
        Some((lines, body)) => {
            let old = lines.into_iter().find(|r| key_of(&text[r.clone()]).is_some_and(|(k, _)| k == key));
            match old {
                Some(r) => out.replace_range(r, &new),
                None => {
                    // Just above the closing `---`.
                    let close = text[..body].trim_end().rfind("---").unwrap_or(0);
                    out.insert_str(close, &new);
                }
            }
        }
        None if value.is_some() => out = format!("---{nl}{new}---{nl}{text}"),
        None => {}
    }
    out
}

/// Where the title's line (`# Title`) is, and where the description starts.
fn title_at(text: &str) -> (Option<std::ops::Range<usize>>, usize) {
    let body = front_lines(text).map_or(0, |(_, b)| b);
    let rest = &text[body..];
    let skip = rest.len() - rest.trim_start().len();
    let line = rest[skip..].split_inclusive('\n').next().unwrap_or("");
    if line.starts_with("# ") || line.trim_end() == "#" {
        let start = body + skip;
        (Some(start..start + line.trim_end().len()), start + line.len())
    } else {
        (None, body)
    }
}

pub fn title<'a>(text: &'a str, path: &'a str) -> &'a str {
    match title_at(text).0 {
        Some(r) if r.len() > 2 => text[r][1..].trim(),
        _ => stem(path),
    }
}

pub fn set_title(text: &str, title: &str) -> String {
    let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out = text.to_owned();
    match title_at(text) {
        (Some(r), _) => out.replace_range(r, &format!("# {title}")),
        (None, at) => out.insert_str(at, &format!("# {title}\n\n")),
    }
    out
}

/// The description, with plain newlines and no space around it.
pub fn body(text: &str) -> String {
    text[title_at(text).1..].replace("\r\n", "\n").trim().to_owned()
}

pub fn set_body(text: &str, body: &str) -> String {
    let nl = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let head = text[..title_at(text).1].trim_end();
    let body = body.replace("\r\n", "\n").trim().replace('\n', nl);
    if body.is_empty() {
        return format!("{head}{nl}");
    }
    format!("{head}{nl}{nl}{body}{nl}")
}

pub fn new_text(seed: &TaskSeed, stage: Stage, order: f64) -> String {
    let head = format!("---\ntask: true\nstage: {}\norder: {order}\n---\n# \n", stage.key());
    set_body(&set_title(&head, &seed.title), &seed.body)
}

/// A file name for a title.
pub fn file_name_for(title: &str) -> String {
    let clean: String = title
        .chars()
        .map(|c| if matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' | '#' | '^' | '[' | ']') || c.is_control() { ' ' } else { c })
        .collect();
    let clean = clean.split_whitespace().collect::<Vec<_>>().join(" ");
    let short: String = clean.chars().take(70).collect();
    let short = short.trim_matches(['.', ' ']).to_owned();
    if short.is_empty() { "New task".into() } else { short }
}

// ---------------------------------------------------------------- cards

/// A task as the board of tasks shows it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Card {
    pub path: String,
    pub title: String,
    pub stage: Stage,
    pub order: f64,
    pub issue: Option<u64>,
    /// An issue is to be made for it (`issue: new`).
    pub wants_issue: bool,
    /// The log of Claude's work on it (a vault path).
    pub claude: Option<String>,
    /// The folder with its before-and-afters.
    pub results: Option<String>,
    /// Ticked and all checklist items.
    pub checks: (usize, usize),
    pub has_body: bool,
}

pub fn card(path: &str, text: &str) -> Card {
    let body = body(text);
    let mut checks = (0, 0);
    for l in body.lines() {
        let t = l.trim_start().trim_start_matches(['-', '*', '+']).trim_start();
        if l.trim_start().starts_with(['-', '*', '+']) {
            checks.1 += usize::from(t.starts_with("[ ]") || t.starts_with("[x]") || t.starts_with("[X]"));
            checks.0 += usize::from(t.starts_with("[x]") || t.starts_with("[X]"));
        }
    }
    Card {
        path: path.to_owned(),
        title: title(text, path).to_owned(),
        stage: prop(text, "stage").map(Stage::parse).unwrap_or_default(),
        order: prop(text, "order").and_then(|o| o.parse().ok()).filter(|o: &f64| o.is_finite()).unwrap_or(0.0),
        issue: prop(text, "issue").and_then(|i| i.parse().ok()),
        wants_issue: prop(text, "issue") == Some("new"),
        claude: prop(text, "claude").map(linked_path),
        results: prop(text, "results").map(str::to_owned),
        checks,
        has_body: !body.is_empty(),
    }
}

/// `"[[_claude/Roll charges]]"`, as the log is linked so renames follow it, to its path.
fn linked_path(v: &str) -> String {
    let p = v.trim_matches(['"', '\'']).trim_start_matches("[[").trim_end_matches("]]");
    if p.ends_with(".md") { p.to_owned() } else { format!("{p}.md") }
}

#[cfg_attr(target_arch = "wasm32", allow(dead_code))] // only Claude needs it
pub fn link_prop(path: &str) -> String {
    format!("\"{}\"", wikilink(path))
}

/// Parsed cards by path, kept until their text changes.
#[derive(Default)]
pub struct CardCache {
    map: HashMap<String, (u64, Card)>,
}

impl CardCache {
    pub fn get(&mut self, path: &str, note: &crate::notes::NoteText) -> Card {
        match self.map.get(path) {
            Some((k, c)) if *k == note.key => c.clone(),
            _ => {
                let c = card(path, &note.text);
                self.map.insert(path.to_owned(), (note.key, c.clone()));
                c
            }
        }
    }
}

/// The `order` that puts a card at `index` of a column (sorted, without that card).
pub fn order_at(column: &[Card], index: usize) -> f64 {
    let before = index.checked_sub(1).and_then(|i| column.get(i)).map(|c| c.order);
    let after = column.get(index).map(|c| c.order);
    match (before, after) {
        (Some(a), Some(b)) => (a + b) / 2.0,
        (Some(a), None) => a + 1.0,
        (None, Some(b)) => b - 1.0,
        (None, None) => 0.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_task_reads_back() {
        let seed = TaskSeed { title: "Fix: the  dash".into(), body: "Too fast.\n\n- [x] a\n- [ ] b\n".into() };
        let text = new_text(&seed, Stage::Doing, 2.5);
        let c = card("_tasks/Fix the dash.md", &text);
        assert_eq!((c.title.as_str(), c.stage, c.order, c.checks), ("Fix: the dash", Stage::Doing, 2.5, (1, 2)));
        assert_eq!(body(&text), "Too fast.\n\n- [x] a\n- [ ] b");
        let empty = new_text(&TaskSeed { title: "T".into(), body: String::new() }, Stage::Todo, 0.0);
        assert!(!card("x.md", &empty).has_body);
        assert_eq!(body(&set_body(&empty, "hi")), "hi");
        // Named only after it was made.
        let untitled = new_text(&TaskSeed::default(), Stage::Todo, 0.0);
        assert_eq!(title(&untitled, "_tasks/New task.md"), "New task");
        assert!(set_title(&untitled, "Now").ends_with("---\n# Now\n") && body(&set_title(&untitled, "Now")).is_empty());
    }

    #[test]
    fn properties_change_without_touching_the_rest() {
        for nl in ["\n", "\r\n"] {
            let text = "---\ntask: true\ntags: [a]\nstage: todo\n---\n# T\n\nBody --- x\n".replace('\n', nl);
            let done = set_prop(&text, "stage", Some("done"));
            assert_eq!(done, text.replace("todo", "done"));
            let with = set_prop(&text, "issue", Some("7"));
            assert_eq!(card("a.md", &with).issue, Some(7));
            assert_eq!(set_prop(&with, "issue", None), text);
            assert_eq!(body(&with), "Body --- x");
        }
        let plain = set_prop("just text", "stage", Some("doing"));
        assert_eq!(card("_tasks/Just.md", &plain).stage, Stage::Doing);
        assert_eq!(card("_tasks/Just.md", &plain).title, "Just");
        assert_eq!(set_title(&plain, "New"), "---\nstage: doing\n---\n# New\n\njust text");
    }

    #[test]
    fn only_notes_right_in_the_folder_are_tasks() {
        assert!(is_task("_tasks/A.md"));
        assert!(!is_task("_tasks/results/A/results.md"));
        assert!(!is_task("Design/A.md"));
    }

    #[test]
    fn logs_are_linked_so_renames_follow() {
        let t = set_prop("---\ntask: true\n---\n", "claude", Some(&link_prop("_claude/Roll charges.md")));
        assert!(t.contains("claude: \"[[_claude/Roll charges]]\""));
        assert_eq!(card("a.md", &t).claude.as_deref(), Some("_claude/Roll charges.md"));
    }

    #[test]
    fn cards_slot_in_between() {
        let c = |o| Card { order: o, ..Default::default() };
        let col = [c(1.0), c(2.0)];
        assert_eq!([0, 1, 2].map(|i| order_at(&col, i)), [0.0, 1.5, 3.0]);
        assert_eq!(order_at(&[], 0), 0.0);
    }

    #[test]
    fn titles_become_file_names() {
        assert_eq!(file_name_for("Fix: dash/roll [v2]?"), "Fix dash roll v2");
        assert_eq!(file_name_for(" .. "), "New task");
    }
}
