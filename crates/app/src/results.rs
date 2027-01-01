//! What a task changed, before and after: pictures, text or measurements. Kept as a
//! note (`_tasks/results/<task>/results.md`) that Claude or you can write:
//!
//! ```text
//! ## Frame time
//! | Metric | Before | After |
//! |---|---|---|
//! | Forest | 16.4 ms | 9.2 ms |
//!
//! ## Dash trail
//! ### Before
//! ![[before.png]]
//! ### After
//! ![[after.png]]
//! ```

use crate::markdown::{self, Block, Inline, Style, Tone};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Comparison {
    pub title: String,
    /// What's said about it, tables included.
    pub notes: String,
    pub before: Option<String>,
    pub after: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    Title,
    Notes,
    Before,
    After,
}

impl Comparison {
    pub fn part(&self, p: Part) -> &str {
        match p {
            Part::Title => &self.title,
            Part::Notes => &self.notes,
            Part::Before => self.before.as_deref().unwrap_or(""),
            Part::After => self.after.as_deref().unwrap_or(""),
        }
    }

    pub fn set(&mut self, p: Part, text: String) {
        match p {
            Part::Title => self.title = text.replace('\n', " ").trim().to_owned(),
            Part::Notes => self.notes = text,
            Part::Before => self.before = Some(text),
            Part::After => self.after = Some(text),
        }
    }

    /// Whether it's shown as two sides.
    pub fn two_sided(&self) -> bool {
        self.before.is_some() || self.after.is_some()
    }
}

pub fn parse(text: &str) -> Vec<Comparison> {
    let mut out: Vec<Comparison> = Vec::new();
    let mut part = Part::Notes;
    let mut fenced = false;
    for line in text.lines() {
        let t = line.trim();
        if t.starts_with("```") || t.starts_with("~~~") {
            fenced = !fenced;
        }
        if !fenced {
            if let Some(title) = line.strip_prefix("## ") {
                out.push(Comparison { title: title.trim().to_owned(), ..Default::default() });
                part = Part::Notes;
                continue;
            }
            if let Some(h) = line.strip_prefix("### ") {
                let side = match h.trim().trim_end_matches(':').to_lowercase().as_str() {
                    "before" => Some(Part::Before),
                    "after" => Some(Part::After),
                    _ => None,
                };
                if let (Some(s), Some(c)) = (side, out.last_mut()) {
                    part = s;
                    if c.part(s).is_empty() {
                        c.set(s, String::new());
                    }
                    continue;
                }
            }
        }
        if out.is_empty() {
            // Above the first heading: the file's own title, or something said about it all.
            if t.is_empty() || line.starts_with("# ") {
                continue;
            }
            out.push(Comparison::default());
        }
        if let Some(c) = out.last_mut() {
            let s = format!("{}{line}\n", c.part(part));
            c.set(part, s);
        }
    }
    for c in &mut out {
        c.notes = c.notes.trim().to_owned();
        for side in [&mut c.before, &mut c.after].into_iter().flatten() {
            *side = side.trim().to_owned();
        }
    }
    out
}

pub fn write(list: &[Comparison]) -> String {
    let mut out = String::new();
    for (i, c) in list.iter().enumerate() {
        if i > 0 || !c.title.is_empty() {
            out += &format!("## {}\n", if c.title.is_empty() { "Comparison" } else { &c.title });
        }
        if !c.notes.trim().is_empty() {
            out += &format!("{}\n", c.notes.trim());
        }
        for (name, side) in [("Before", &c.before), ("After", &c.after)] {
            if let Some(s) = side {
                out += &format!("\n### {name}\n{}\n", s.trim());
            }
        }
        out.push('\n');
    }
    out.trim_end().to_owned() + "\n"
}

/// The picture, if that's all there is on a side.
pub fn only_image(md: &str) -> Option<String> {
    match markdown::parse(md).as_slice() {
        [Block::Para(v)] => match v.as_slice() {
            [Inline::Embed { dest, .. }] => Some(dest.clone()),
            _ => None,
        },
        _ => None,
    }
}

/// A number and its unit: "16.4 ms", "1,200", "-3%".
fn measure(s: &str) -> Option<(f64, String)> {
    let s = s.trim().trim_start_matches(['~', '≈', ' ']);
    let end = s.find(|c: char| !(c.is_ascii_digit() || matches!(c, '.' | ',' | '-' | '+'))).unwrap_or(s.len());
    let n: f64 = s[..end].replace(',', "").parse().ok()?;
    Some((n, s[end..].trim().to_lowercase()))
}

/// Whether less is better, going by the unit and what's measured. `None`: can't tell.
fn less_is_better(what: &str, unit: &str) -> Option<bool> {
    let what = what.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| what.contains(w));
    if unit.starts_with("fps") || unit.ends_with("/s") || has(&["fps", "frame rate", "framerate", "throughput", "per second", "coverage", "score", "hit rate"]) {
        return Some(false);
    }
    let first = unit.split(|c: char| !c.is_alphanumeric() && c != 'µ').next().unwrap_or("");
    let cost = ["ns", "us", "µs", "ms", "s", "sec", "secs", "seconds", "min", "b", "bytes", "kb", "mb", "gb", "kib", "mib", "gib"];
    if cost.contains(&first) || has(&["time", "memory", "alloc", "size", "latency", "draw call", "error", "warning", "vertices", "triangles", "batches", "usage", "duration"]) {
        return Some(true);
    }
    None
}

/// Tables with Before and After columns get a Change column, coloured when it's clear
/// which way is better.
pub fn with_change(block: Block) -> Block {
    let Block::Table { mut head, mut rows } = block else { return block };
    let find = |name: &str| head.iter().position(|h| markdown::plain(h).trim().to_lowercase().starts_with(name));
    let (Some(b), Some(a)) = (find("before"), find("after")) else { return Block::Table { head, rows } };
    if ["change", "diff", "delta", "δ", "improvement"].iter().any(|n| find(n).is_some()) {
        return Block::Table { head, rows };
    }
    let columns = head.len();
    let column_name = markdown::plain(&head[b]);
    let mut any = false;
    for row in &mut rows {
        row.resize(columns, Vec::new());
        let cell = |i: usize| markdown::plain(&row[i]);
        let what = format!("{} {column_name}", if a.min(b) > 0 { cell(0) } else { String::new() });
        let change = match (measure(&cell(b)), measure(&cell(a))) {
            (Some((x, unit)), Some((y, unit_after))) if unit == unit_after || unit_after.is_empty() || unit.is_empty() => {
                let unit = if unit.is_empty() { unit_after } else { unit };
                let text = if x == y {
                    "same".to_owned()
                } else if x != 0.0 {
                    let pct = (y - x) / x.abs() * 100.0;
                    if pct.abs() < 10.0 { format!("{pct:+.1}%") } else { format!("{pct:+.0}%") }
                } else {
                    format!("{:+}", y - x)
                };
                let tone = match less_is_better(&what, &unit) {
                    Some(less) if x != y => if (y < x) == less { Tone::Good } else { Tone::Bad },
                    _ => Tone::Plain,
                };
                any = true;
                vec![Inline::Text(text.replace('-', "−"), Style { bold: true, tone, ..Default::default() })]
            }
            _ => Vec::new(),
        };
        row.push(change);
    }
    if any {
        head.push(vec![Inline::Text("Change".into(), Style::default())]);
    } else {
        rows.iter_mut().for_each(|r| {
            r.pop();
        });
    }
    Block::Table { head, rows }
}

/// What Claude is told about recording its work. `file`: the results note on disk.
#[cfg_attr(target_arch = "wasm32", allow(dead_code))] // only Claude needs it
pub fn instructions(file: &str) -> String {
    format!(
        "\n\nShow what changed. If the task changes how something looks, behaves or performs, record it before and after in {file} (create it if needed; keep anything already in it). The app shows that file with the task, pictures side by side and tables with the change worked out. Use exactly this format, one `##` section per comparison, leaving out what doesn't apply:\n\n\
## What is compared\nA sentence if needed. For measurements, a table:\n\n| Metric | Before | After |\n|---|---|---|\n| Frame time | 16.4 ms | 9.2 ms |\n\n\
### Before\n![[name-before.png]] (or text, or a code block)\n\n### After\n![[name-after.png]]\n\n\
Save pictures in the same folder as that file, with names of their own. Take the \"before\" ones before you change anything. Only record what you really measured or captured, never estimates or made-up numbers; if you couldn't, say so in your answer. If there's nothing to compare, don't write the file.\n"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = "# Results\n\n## Frame time\nIn the forest.\n\n| Metric | Before | After |\n|---|---|---|\n| Frame time | 16.4 ms | 9.2 ms |\n| FPS | 60 | 110 |\n| Enemies | 10 | 12 |\n\n## Trail\n### Before\n![[a.png]]\n\n### After:\n```\n## not a heading\n```\n";

    #[test]
    fn comparisons_read_and_write_back() {
        let v = parse(TEXT);
        assert_eq!(v.len(), 2);
        assert_eq!(v[0].title, "Frame time");
        assert!(v[0].notes.starts_with("In the forest.") && !v[0].two_sided());
        assert_eq!(v[1].before.as_deref(), Some("![[a.png]]"));
        assert_eq!(v[1].after.as_deref(), Some("```\n## not a heading\n```"));
        assert_eq!(parse(&write(&v)), v);
        // An empty side stays (it's where a picture goes).
        let empty = vec![Comparison { title: "New".into(), before: Some(String::new()), after: Some(String::new()), ..Default::default() }];
        assert_eq!(parse(&write(&empty)), empty);
        assert_eq!(parse("Just a remark"), vec![Comparison { notes: "Just a remark".into(), ..Default::default() }]);
        assert!(parse("").is_empty());
    }

    #[test]
    fn tables_get_a_coloured_change() {
        let t = markdown::parse(&parse(TEXT)[0].notes).into_iter().find(|b| matches!(b, Block::Table { .. })).unwrap();
        let Block::Table { head, rows } = with_change(t) else { panic!() };
        assert_eq!(head.len(), 4);
        let change = |i: usize| match &rows[i][3][0] {
            Inline::Text(t, s) => (t.as_str(), s.tone),
            _ => panic!(),
        };
        assert_eq!(change(0), ("−44%", Tone::Good));
        assert_eq!(change(1), ("+83%", Tone::Good));
        assert_eq!(change(2), ("+20%", Tone::Plain));
    }

    #[test]
    fn tables_without_numbers_stay() {
        let t = markdown::parse("| x | Before | After |\n|---|---|---|\n| a | red | blue |").remove(0);
        assert_eq!(with_change(t.clone()), t);
    }

    #[test]
    fn a_side_with_one_picture_is_a_picture() {
        assert_eq!(only_image("![[a b.png]]").as_deref(), Some("a b.png"));
        assert_eq!(only_image("![[a.png]] text"), None);
    }
}
