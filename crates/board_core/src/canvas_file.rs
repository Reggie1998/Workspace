//! Reading and writing JSON Canvas (`.canvas`) files, the format Obsidian uses.
//!
//! Round trips are exact: every node and edge keeps the JSON object it was read
//! from, and only fields whose value actually changed are written back. Saving a
//! board you didn't touch reproduces the file byte for byte, and editing one card
//! changes one line in `git diff`. Files keep their formatting: Obsidian's own
//! (one node per line) or fully pretty-printed with tabs; new files use Obsidian's.

use serde::Serialize;
use serde_json::{Map, Value};

use crate::board::{Board, CanvasDoc};
use crate::geom::{Rect, V2};
use crate::ids::{BoardId, IdGen};
use crate::model::{Edge, Side, Widget, WidgetKind};

pub const IMAGE_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "gif", "webp", "bmp", "svg"];

pub fn is_image_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    IMAGE_EXTENSIONS.iter().any(|e| lower.ends_with(&format!(".{e}")))
}

fn num(m: &Map<String, Value>, k: &str) -> f64 {
    m.get(k).and_then(Value::as_f64).unwrap_or(0.0)
}

fn string(m: &Map<String, Value>, k: &str) -> Option<String> {
    m.get(k).and_then(Value::as_str).map(str::to_owned)
}

/// Parse a `.canvas` file into a board.
pub fn parse(bytes: &[u8], id: BoardId, path: String, ids: &mut IdGen) -> Result<Board, String> {
    let text = std::str::from_utf8(bytes).map_err(|e| e.to_string())?;
    let mut top = if text.trim().is_empty() {
        Map::new() // Obsidian creates new canvases as empty files
    } else {
        match serde_json::from_str::<Value>(text).map_err(|e| e.to_string())? {
            Value::Object(m) => m,
            _ => return Err("not a JSON object".into()),
        }
    };
    let nodes = match top.get_mut("nodes").map(Value::take) {
        Some(Value::Array(a)) => a,
        _ => Vec::new(),
    };
    let edges = match top.get_mut("edges").map(Value::take) {
        Some(Value::Array(a)) => a,
        _ => Vec::new(),
    };

    let mut widgets = Vec::with_capacity(nodes.len());
    for node in nodes {
        let Value::Object(raw) = node else { continue };
        widgets.push(node_to_widget(raw, ids));
    }

    let mut doc = CanvasDoc {
        raw: top,
        trailing_newline: text.ends_with('\n'),
        pretty: text.contains("\"nodes\": ["),
        orphan_edges: Vec::new(),
    };
    let lookup: std::collections::HashMap<&str, crate::WidgetId> =
        widgets.iter().map(|w| (w.node_id.as_str(), w.id)).collect();
    let mut parsed_edges = Vec::with_capacity(edges.len());
    for e in edges {
        let Value::Object(raw) = e else { continue };
        let from = raw.get("fromNode").and_then(Value::as_str).and_then(|n| lookup.get(n));
        let to = raw.get("toNode").and_then(Value::as_str).and_then(|n| lookup.get(n));
        let (Some(&from), Some(&to)) = (from, to) else {
            doc.orphan_edges.push(raw);
            continue;
        };
        parsed_edges.push(Edge {
            id: string(&raw, "id").unwrap_or_else(|| ids.canvas_id()),
            from,
            to,
            from_side: raw.get("fromSide").and_then(Value::as_str).and_then(Side::parse),
            to_side: raw.get("toSide").and_then(Value::as_str).and_then(Side::parse),
            from_arrow: raw.get("fromEnd").and_then(Value::as_str) == Some("arrow"),
            to_arrow: raw.get("toEnd").and_then(Value::as_str) != Some("none"),
            label: string(&raw, "label"),
            color: string(&raw, "color"),
            raw,
        });
    }
    let n_widgets = widgets.len();
    let board = Board::from_parts(id, path, widgets, parsed_edges, doc);
    debug_assert_eq!(board.widget_count(), n_widgets);
    Ok(board)
}

fn node_to_widget(raw: Map<String, Value>, ids: &mut IdGen) -> Widget {
    let rect = Rect::from_min_size(
        V2::new(num(&raw, "x"), num(&raw, "y")),
        V2::new(num(&raw, "width").max(1.0), num(&raw, "height").max(1.0)),
    );
    let kind = match raw.get("type").and_then(Value::as_str).unwrap_or("") {
        "text" => {
            let text = string(&raw, "text").unwrap_or_default();
            if raw.get("wsStyle").and_then(Value::as_str) == Some("label") {
                WidgetKind::Label {
                    text,
                    font_size: raw.get("fontSize").and_then(Value::as_f64).unwrap_or(28.0) as f32,
                }
            } else {
                WidgetKind::Card { text }
            }
        }
        "file" => {
            let path = string(&raw, "file").unwrap_or_default();
            if path.to_ascii_lowercase().ends_with(".canvas") {
                WidgetKind::Board { path }
            } else if is_image_path(&path) {
                WidgetKind::Image { path }
            } else {
                WidgetKind::File {
                    path,
                    subpath: string(&raw, "subpath"),
                }
            }
        }
        "link" => WidgetKind::Link {
            url: string(&raw, "url").unwrap_or_default(),
        },
        "group" => WidgetKind::Group {
            label: string(&raw, "label").unwrap_or_default(),
        },
        other => WidgetKind::Other { kind: other.to_owned() },
    };
    Widget {
        id: ids.widget(),
        rect,
        z: 0,
        kind,
        color: string(&raw, "color"),
        node_id: string(&raw, "id").unwrap_or_else(|| ids.canvas_id()),
        raw,
    }
}

/// Set `key` to `v` unless it already holds an equal value (numbers compare by value,
/// so `120` stays `120` rather than becoming `120.0`). New keys go at the end.
fn set(m: &mut Map<String, Value>, key: &str, v: Value) {
    let same = match (m.get(key), &v) {
        (Some(Value::Number(a)), Value::Number(b)) => a.as_f64() == b.as_f64(),
        (Some(a), b) => a == b,
        (None, _) => false,
    };
    if !same {
        m.insert(key.to_owned(), v);
    }
}

fn set_opt(m: &mut Map<String, Value>, key: &str, v: Option<&str>) {
    match v {
        Some(v) => set(m, key, Value::from(v)),
        None => {
            m.shift_remove(key);
        }
    }
}

fn int(v: f64) -> Value {
    if v.fract() == 0.0 && v.abs() < 9.0e15 {
        Value::from(v as i64)
    } else {
        Value::from(v.round() as i64)
    }
}

fn widget_to_node(w: &Widget) -> Map<String, Value> {
    let mut m = w.raw.clone();
    let type_name = match &w.kind {
        WidgetKind::Card { .. } | WidgetKind::Label { .. } => "text",
        WidgetKind::Image { .. } | WidgetKind::File { .. } | WidgetKind::Board { .. } => "file",
        WidgetKind::Link { .. } => "link",
        WidgetKind::Group { .. } => "group",
        WidgetKind::Other { kind } => kind.as_str(),
    };
    set(&mut m, "id", Value::from(w.node_id.as_str()));
    set(&mut m, "type", Value::from(type_name));
    match &w.kind {
        WidgetKind::Card { text } => {
            set(&mut m, "text", Value::from(text.as_str()));
            m.shift_remove("wsStyle");
            m.shift_remove("fontSize");
        }
        WidgetKind::Label { text, font_size } => {
            set(&mut m, "text", Value::from(text.as_str()));
            set(&mut m, "wsStyle", Value::from("label"));
            let fs = *font_size as f64;
            set(&mut m, "fontSize", if fs.fract() == 0.0 { int(fs) } else { Value::from(fs) });
        }
        WidgetKind::Image { path } | WidgetKind::Board { path } => set(&mut m, "file", Value::from(path.as_str())),
        WidgetKind::File { path, subpath } => {
            set(&mut m, "file", Value::from(path.as_str()));
            set_opt(&mut m, "subpath", subpath.as_deref());
        }
        WidgetKind::Link { url } => set(&mut m, "url", Value::from(url.as_str())),
        WidgetKind::Group { label } => {
            if label.is_empty() {
                m.shift_remove("label");
            } else {
                set(&mut m, "label", Value::from(label.as_str()));
            }
        }
        WidgetKind::Other { .. } => {}
    }
    set(&mut m, "x", int(w.rect.min.x));
    set(&mut m, "y", int(w.rect.min.y));
    set(&mut m, "width", int(w.rect.width()));
    set(&mut m, "height", int(w.rect.height()));
    set_opt(&mut m, "color", w.color.as_deref());
    m
}

fn edge_to_json(e: &Edge, board: &Board) -> Option<Map<String, Value>> {
    let from = &board.widget(e.from)?.node_id;
    let to = &board.widget(e.to)?.node_id;
    let mut m = e.raw.clone();
    set(&mut m, "id", Value::from(e.id.as_str()));
    set(&mut m, "fromNode", Value::from(from.as_str()));
    set_opt(&mut m, "fromSide", e.from_side.map(Side::as_str));
    set(&mut m, "toNode", Value::from(to.as_str()));
    set_opt(&mut m, "toSide", e.to_side.map(Side::as_str));
    if e.from_arrow {
        set(&mut m, "fromEnd", Value::from("arrow"));
    } else if m.contains_key("fromEnd") {
        set(&mut m, "fromEnd", Value::from("none"));
    }
    if !e.to_arrow {
        set(&mut m, "toEnd", Value::from("none"));
    } else if m.contains_key("toEnd") {
        set(&mut m, "toEnd", Value::from("arrow"));
    }
    set_opt(&mut m, "label", e.label.as_deref().filter(|l| !l.is_empty()));
    set_opt(&mut m, "color", e.color.as_deref());
    Some(m)
}

/// Serialise a board back to `.canvas` JSON.
pub fn serialize(board: &Board) -> Vec<u8> {
    let mut top = board.doc.raw.clone();
    let nodes: Vec<Value> = board
        .all_widgets()
        .into_iter()
        .map(|w| Value::Object(widget_to_node(w)))
        .collect();
    let mut edges: Vec<Value> = board
        .edges()
        .iter()
        .filter_map(|e| edge_to_json(e, board))
        .map(Value::Object)
        .collect();
    edges.extend(board.doc.orphan_edges.iter().cloned().map(Value::Object));
    // Keep "nodes"/"edges" where they were; new files get them in Obsidian's order.
    top.insert("nodes".into(), Value::Array(nodes));
    top.insert("edges".into(), Value::Array(edges));

    let mut out = Vec::new();
    if board.doc.pretty {
        let fmt = serde_json::ser::PrettyFormatter::with_indent(b"\t");
        let mut ser = serde_json::Serializer::with_formatter(&mut out, fmt);
        Value::Object(top)
            .serialize(&mut ser)
            .expect("serialising JSON to memory cannot fail");
    } else {
        write_obsidian_style(&top, &mut out);
    }
    if board.doc.trailing_newline {
        out.push(b'\n');
    }
    out
}

/// How Obsidian writes canvases: top-level keys on their own lines, each node
/// or edge as one compact line.
fn write_obsidian_style(top: &Map<String, Value>, out: &mut Vec<u8>) {
    let compact = |v: &Value| serde_json::to_string(v).expect("JSON to string");
    let mut s = String::from("{\n");
    for (i, (k, v)) in top.iter().enumerate() {
        if i > 0 {
            s.push_str(",\n");
        }
        s.push('\t');
        s.push_str(&compact(&Value::from(k.as_str())));
        s.push(':');
        match v {
            Value::Array(items) if !items.is_empty() => {
                s.push_str("[\n");
                for (j, item) in items.iter().enumerate() {
                    if j > 0 {
                        s.push_str(",\n");
                    }
                    s.push_str("\t\t");
                    s.push_str(&compact(item));
                }
                s.push_str("\n\t]");
            }
            other => s.push_str(&compact(other)),
        }
    }
    s.push_str("\n}");
    out.extend_from_slice(s.as_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "{\n\t\"nodes\": [\n\t\t{\n\t\t\t\"id\": \"g1\",\n\t\t\t\"type\": \"group\",\n\t\t\t\"label\": \"Spells\",\n\t\t\t\"x\": -40,\n\t\t\t\"y\": -500,\n\t\t\t\"width\": 380,\n\t\t\t\"height\": 900,\n\t\t\t\"color\": \"6\"\n\t\t},\n\t\t{\n\t\t\t\"id\": \"t2\",\n\t\t\t\"x\": 0,\n\t\t\t\"y\": 0,\n\t\t\t\"width\": 200,\n\t\t\t\"height\": 100,\n\t\t\t\"type\": \"text\",\n\t\t\t\"text\": \"**Fireball** · Q\\nBolt\"\n\t\t},\n\t\t{\n\t\t\t\"id\": \"f3\",\n\t\t\t\"type\": \"file\",\n\t\t\t\"file\": \"Design/Mage Class.md\",\n\t\t\t\"portal\": true,\n\t\t\t\"x\": 300,\n\t\t\t\"y\": 0,\n\t\t\t\"width\": 400,\n\t\t\t\"height\": 400\n\t\t}\n\t],\n\t\"edges\": [\n\t\t{\n\t\t\t\"id\": \"e4\",\n\t\t\t\"fromNode\": \"t2\",\n\t\t\t\"fromSide\": \"right\",\n\t\t\t\"toNode\": \"f3\",\n\t\t\t\"toSide\": \"left\",\n\t\t\t\"label\": \"kit\"\n\t\t}\n\t]\n}";

    fn load(s: &str) -> Board {
        parse(s.as_bytes(), BoardId(1), "A.canvas".into(), &mut IdGen::new(7)).unwrap()
    }

    #[test]
    fn untouched_board_round_trips_byte_for_byte() {
        let b = load(SAMPLE);
        assert_eq!(b.widget_count(), 3);
        assert_eq!(b.edges().len(), 1);
        assert_eq!(String::from_utf8(serialize(&b)).unwrap(), SAMPLE);
    }

    #[test]
    fn moving_a_card_changes_only_its_coordinates() {
        let mut b = load(SAMPLE);
        let id = b.widget_by_node("t2").unwrap();
        let w = b.widget_mut(id).unwrap();
        w.rect = w.rect.translate(V2::new(10.0, 0.0));
        b.update_geometry(id);
        let out = String::from_utf8(serialize(&b)).unwrap();
        assert_eq!(out, SAMPLE.replacen("\"x\": 0,", "\"x\": 10,", 1));
    }

    #[test]
    fn kinds_and_edges_are_recognised() {
        let b = load(SAMPLE);
        let kinds: Vec<&str> = b.all_widgets().iter().map(|w| w.kind_name()).collect();
        assert_eq!(kinds, ["Group", "Card", "Note"]);
        let e = &b.edges()[0];
        assert_eq!((e.from_side, e.to_side, e.to_arrow), (Some(Side::Right), Some(Side::Left), true));
    }

    #[test]
    fn deleting_a_node_drops_its_edges() {
        let mut b = load(SAMPLE);
        let id = b.widget_by_node("f3").unwrap();
        b.remove(id);
        let out = String::from_utf8(serialize(&b)).unwrap();
        assert!(!out.contains("f3") && !out.contains("e4"));
    }

    #[test]
    fn empty_file_is_an_empty_board() {
        let b = load("");
        assert_eq!(b.widget_count(), 0);
        assert_eq!(String::from_utf8(serialize(&b)).unwrap(), "{\n\t\"nodes\":[],\n\t\"edges\":[]\n}");
    }

    #[test]
    fn obsidian_style_round_trips() {
        let s = "{\n\t\"nodes\":[\n\t\t{\"id\":\"a\",\"x\":-482,\"y\":-307,\"width\":250,\"height\":507,\"type\":\"text\",\"text\":\"Shroom\\nlv1\"},\n\t\t{\"id\":\"b\",\"x\":0,\"y\":0,\"width\":10,\"height\":10,\"type\":\"file\",\"file\":\"_attachments/Pasted image 1.png\"}\n\t],\n\t\"edges\":[]\n}";
        assert_eq!(String::from_utf8(serialize(&load(s))).unwrap(), s);
    }
}
