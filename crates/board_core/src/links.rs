//! Obsidian-style `[[wikilinks]]`: finding them in markdown and rewriting them.

/// One `[[target#heading|alias]]` (or `![[...]]` embed) in a markdown text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WikiLink {
    /// Byte range of the whole link, brackets (and `!`) included.
    pub start: usize,
    pub end: usize,
    /// Byte range of `target` (what a rename rewrites).
    pub target_range: (usize, usize),
    pub target: String,
    pub heading: Option<String>,
    pub alias: Option<String>,
    pub embed: bool,
}

/// All wikilinks in `text`, skipping fenced code blocks and inline code.
pub fn find_wikilinks(text: &str) -> Vec<WikiLink> {
    let mut out = Vec::new();
    let mut in_fence = false;
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
        } else if !in_fence {
            scan_line(line, offset, &mut out);
        }
        offset += line.len();
    }
    out
}

fn scan_line(line: &str, offset: usize, out: &mut Vec<WikiLink>) {
    let b = line.as_bytes();
    let mut i = 0;
    let mut in_code = false;
    while i < b.len() {
        if b[i] == b'`' {
            in_code = !in_code;
            i += 1;
            continue;
        }
        if !in_code && b[i] == b'[' && b.get(i + 1) == Some(&b'[') {
            let inner_start = i + 2;
            if let Some(rel) = line[inner_start..].find("]]") {
                let inner_end = inner_start + rel;
                let inner = &line[inner_start..inner_end];
                if !inner.is_empty() && !inner.contains('[') {
                    let embed = i > 0 && b[i - 1] == b'!';
                    let (main, alias) = match inner.split_once('|') {
                        Some((m, a)) => (m, Some(a.to_owned())),
                        None => (inner, None),
                    };
                    let (target, heading) = match main.split_once('#') {
                        Some((t, h)) => (t, Some(h.to_owned())),
                        None => (main, None),
                    };
                    let start = if embed { i - 1 } else { i };
                    out.push(WikiLink {
                        start: offset + start,
                        end: offset + inner_end + 2,
                        target_range: (offset + inner_start, offset + inner_start + target.len()),
                        target: target.to_owned(),
                        heading,
                        alias,
                        embed,
                    });
                }
                i = inner_end + 2;
                continue;
            }
        }
        i += 1;
    }
}

/// Replace byte ranges of `text` (non-overlapping) with new strings.
pub fn apply_edits(text: &str, mut edits: Vec<((usize, usize), String)>) -> String {
    edits.sort_by_key(|((s, _), _)| *s);
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    for ((s, e), new) in edits {
        out.push_str(&text[at..s]);
        out.push_str(&new);
        at = e;
    }
    out.push_str(&text[at..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_targets_headings_aliases_and_embeds() {
        let t = "See [[Mage Class#Spells|spells]] and ![[Pasted image 1.png]].\n`[[not a link]]`\n```\n[[nor this]]\n```\n[[API/Combat/BodyParts]]";
        let l = find_wikilinks(t);
        assert_eq!(l.len(), 3);
        assert_eq!(l[0].target, "Mage Class");
        assert_eq!(l[0].heading.as_deref(), Some("Spells"));
        assert_eq!(l[0].alias.as_deref(), Some("spells"));
        assert!(!l[0].embed);
        assert!(l[1].embed);
        assert_eq!(&t[l[1].start..l[1].end], "![[Pasted image 1.png]]");
        assert_eq!(l[2].target, "API/Combat/BodyParts");
    }

    #[test]
    fn rewrites_only_the_target() {
        let t = "a [[Old#H|alias]] b";
        let l = &find_wikilinks(t)[0];
        assert_eq!(apply_edits(t, vec![(l.target_range, "New".into())]), "a [[New#H|alias]] b");
    }
}
