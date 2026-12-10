//! Bookmarks, stored the way Obsidian stores them (`.obsidian/bookmarks.json`), so
//! the two apps share one list.
//!
//! The file is kept as raw JSON: entries this app doesn't show (searches, graphs,
//! headings…) and fields it doesn't know survive every save untouched. Files and
//! folders are shown, including those inside bookmark groups.

use serde_json::{Map, Value, json};

use crate::storage::Storage;

pub const BOOKMARKS_FILE: &str = ".obsidian/bookmarks.json";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bookmark {
    pub path: String,
    pub folder: bool,
    /// Obsidian's own title for it, if one was given.
    pub title: Option<String>,
    /// The bookmark group it sits in, if any.
    pub group: Option<String>,
}

#[derive(Debug, Default)]
pub struct Bookmarks {
    root: Map<String, Value>,
    /// What was last read or written, to tell whether the file changed on disk.
    on_disk: Option<Vec<u8>>,
}

impl Bookmarks {
    pub fn load(storage: &dyn Storage) -> Self {
        let bytes = storage.read(BOOKMARKS_FILE);
        let root = bytes
            .as_deref()
            .and_then(|b| serde_json::from_slice::<Value>(b).ok())
            .and_then(|v| match v {
                Value::Object(m) => Some(m),
                _ => None,
            })
            .unwrap_or_default();
        Self { root, on_disk: bytes }
    }

    /// Re-read the file if another program (say Obsidian) changed it. True if it did.
    pub fn reload_if_changed(&mut self, storage: &dyn Storage) -> bool {
        if storage.read(BOOKMARKS_FILE) == self.on_disk {
            return false;
        }
        *self = Self::load(storage);
        true
    }

    fn items(&self) -> &[Value] {
        self.root.get("items").and_then(Value::as_array).map_or(&[], Vec::as_slice)
    }

    fn items_mut(&mut self) -> &mut Vec<Value> {
        let items = self.root.entry("items").or_insert_with(|| Value::Array(Vec::new()));
        if !items.is_array() {
            *items = Value::Array(Vec::new());
        }
        items.as_array_mut().expect("just made an array")
    }

    /// File and folder bookmarks in Obsidian's order, groups flattened in place.
    pub fn list(&self) -> Vec<Bookmark> {
        fn walk(items: &[Value], group: Option<&str>, out: &mut Vec<Bookmark>) {
            for it in items {
                let ty = it.get("type").and_then(Value::as_str).unwrap_or("");
                let title = it.get("title").and_then(Value::as_str).filter(|t| !t.is_empty());
                match ty {
                    "file" | "folder" => {
                        // A bookmarked heading or block inside a note still opens the note.
                        if let Some(path) = it.get("path").and_then(Value::as_str) {
                            out.push(Bookmark {
                                path: path.to_owned(),
                                folder: ty == "folder",
                                title: title.map(str::to_owned),
                                group: group.map(str::to_owned),
                            });
                        }
                    }
                    "group" => {
                        let inner = it.get("items").and_then(Value::as_array).map_or(&[][..], Vec::as_slice);
                        walk(inner, title.or(group), out);
                    }
                    _ => {}
                }
            }
        }
        let mut out = Vec::new();
        walk(self.items(), None, &mut out);
        out
    }

    pub fn contains(&self, path: &str) -> bool {
        self.list().iter().any(|b| b.path == path)
    }

    /// Bookmark a file or folder (at the end, like Obsidian). `now_ms`: Unix time in ms.
    pub fn add(&mut self, path: &str, folder: bool, now_ms: u64) {
        if self.contains(path) {
            return;
        }
        let ty = if folder { "folder" } else { "file" };
        self.items_mut().push(json!({ "type": ty, "ctime": now_ms, "path": path }));
    }

    /// Remove every bookmark of `path`, wherever it is. True if there was one.
    pub fn remove(&mut self, path: &str) -> bool {
        fn walk(items: &mut Vec<Value>, path: &str) -> bool {
            let before = items.len();
            items.retain(|it| {
                !matches!(it.get("type").and_then(Value::as_str), Some("file" | "folder"))
                    || it.get("path").and_then(Value::as_str) != Some(path)
            });
            let mut removed = items.len() != before;
            for it in items.iter_mut() {
                if let Some(inner) = it.get_mut("items").and_then(Value::as_array_mut) {
                    removed |= walk(inner, path);
                }
            }
            removed
        }
        walk(self.items_mut(), path)
    }

    /// Follow a rename or move of `from` (a file or folder) to `to`. True if anything changed.
    pub fn rename(&mut self, from: &str, to: &str) -> bool {
        fn walk(items: &mut [Value], from: &str, to: &str) -> bool {
            let prefix = format!("{from}/");
            let mut changed = false;
            for it in items.iter_mut() {
                if let Some(p) = it.get("path").and_then(Value::as_str) {
                    let new = if p == from {
                        Some(to.to_owned())
                    } else {
                        p.strip_prefix(&prefix).map(|rest| format!("{to}/{rest}"))
                    };
                    if let Some(new) = new {
                        it["path"] = Value::String(new);
                        changed = true;
                    }
                }
                if let Some(inner) = it.get_mut("items").and_then(Value::as_array_mut) {
                    changed |= walk(inner, from, to);
                }
            }
            changed
        }
        walk(self.items_mut(), from, to)
    }

    /// Write the file in Obsidian's layout (two-space indent).
    pub fn save(&mut self, storage: &mut dyn Storage) -> Result<(), String> {
        let bytes = serde_json::to_vec_pretty(&Value::Object(self.root.clone())).map_err(|e| e.to_string())?;
        if self.on_disk.as_deref() == Some(&bytes[..]) {
            return Ok(());
        }
        if self.on_disk.is_none() && self.items().is_empty() {
            return Ok(()); // never create the file just to say there's nothing in it
        }
        storage.write(BOOKMARKS_FILE, &bytes)?;
        self.on_disk = Some(bytes);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MemoryStorage;

    const OBSIDIAN: &str = r#"{
  "items": [
    {
      "type": "file",
      "ctime": 1730000000000,
      "path": "Design/Enemies.md"
    },
    {
      "type": "search",
      "ctime": 1730000000001,
      "query": "tag:#boss"
    },
    {
      "type": "group",
      "ctime": 1730000000002,
      "items": [
        {
          "type": "folder",
          "ctime": 1730000000003,
          "path": "Design/Class Maps"
        }
      ],
      "title": "Maps"
    }
  ]
}"#;

    fn storage_with(json: &str) -> MemoryStorage {
        let mut s = MemoryStorage::default();
        s.write(BOOKMARKS_FILE, json.as_bytes()).unwrap();
        s
    }

    #[test]
    fn reads_obsidian_bookmarks_including_groups() {
        let b = Bookmarks::load(&storage_with(OBSIDIAN));
        let l = b.list();
        assert_eq!(l.len(), 2);
        assert_eq!(l[0].path, "Design/Enemies.md");
        assert!(!l[0].folder && l[0].group.is_none());
        assert_eq!(l[1].path, "Design/Class Maps");
        assert!(l[1].folder);
        assert_eq!(l[1].group.as_deref(), Some("Maps"));
    }

    #[test]
    fn unchanged_bookmarks_round_trip_byte_for_byte() {
        let mut s = storage_with(OBSIDIAN);
        let mut b = Bookmarks::load(&s);
        b.add("Design/Enemies.md", false, 1); // already there: no change
        b.save(&mut s).unwrap();
        assert_eq!(s.read(BOOKMARKS_FILE).unwrap(), OBSIDIAN.as_bytes());
    }

    #[test]
    fn add_remove_and_rename_keep_other_entries() {
        let mut s = storage_with(OBSIDIAN);
        let mut b = Bookmarks::load(&s);
        b.add("TODO.md", false, 42);
        assert!(b.rename("Design", "Game Design"));
        assert!(b.remove("Game Design/Enemies.md"));
        b.save(&mut s).unwrap();
        let again = Bookmarks::load(&s);
        let paths: Vec<_> = again.list().into_iter().map(|b| b.path).collect();
        assert_eq!(paths, ["Game Design/Class Maps", "TODO.md"]);
        let text = String::from_utf8(s.read(BOOKMARKS_FILE).unwrap()).unwrap();
        assert!(text.contains("\"query\": \"tag:#boss\""), "the search bookmark is kept");
    }

    #[test]
    fn no_file_is_created_until_something_is_bookmarked() {
        let mut s = MemoryStorage::default();
        let mut b = Bookmarks::load(&s);
        b.save(&mut s).unwrap();
        assert!(s.read(BOOKMARKS_FILE).is_none());
        b.add("Home.md", false, 7);
        b.save(&mut s).unwrap();
        assert!(Bookmarks::load(&s).contains("Home.md"));
    }
}
