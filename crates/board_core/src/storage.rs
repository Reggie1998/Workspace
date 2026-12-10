//! Key/value persistence. Each platform supplies its own [`Storage`]:
//! files on desktop, browser storage on the web, memory in tests.
//!
//! Layout (keys are `/`-separated, so on desktop they map straight to folders):
//!
//! ```text
//! index.json                          list of projects
//! p/<project>/manifest.json           the board tree of a project (names + parent links only)
//! p/<project>/b/<board>/index.json    chunk directory of one board (bounds, counts, previews)
//! p/<project>/b/<board>/c/<x>_<y>.json   one chunk: the widgets whose centre lies in that cell
//! p/<project>/a/<asset>               image bytes
//! ```

use std::collections::BTreeMap;

use serde::{Serialize, de::DeserializeOwned};

use crate::chunk::ChunkCoord;
use crate::ids::{AssetId, BoardId, ProjectId};

pub trait Storage {
    fn read(&self, key: &str) -> Option<Vec<u8>>;
    fn write(&mut self, key: &str, data: &[u8]) -> Result<(), String>;
    fn delete(&mut self, key: &str);
    /// Delete every key that starts with `prefix` (always a folder-like prefix ending in `/`).
    fn delete_prefix(&mut self, prefix: &str);
    /// Human-readable description of where data lives.
    fn location(&self) -> String;
}

pub fn read_json<T: DeserializeOwned>(storage: &dyn Storage, key: &str) -> Option<T> {
    let bytes = storage.read(key)?;
    match serde_json::from_slice(&bytes) {
        Ok(v) => Some(v),
        Err(e) => {
            log::warn!("corrupt {key}: {e}");
            None
        }
    }
}

pub fn write_json<T: Serialize>(storage: &mut dyn Storage, key: &str, value: &T) -> Result<(), String> {
    let bytes = serde_json::to_vec(value).map_err(|e| e.to_string())?;
    storage.write(key, &bytes)
}

pub mod keys {
    use super::*;

    pub fn workspace_index() -> String {
        "index.json".to_owned()
    }
    pub fn project_prefix(p: ProjectId) -> String {
        format!("p/{p}/")
    }
    pub fn manifest(p: ProjectId) -> String {
        format!("p/{p}/manifest.json")
    }
    pub fn board_prefix(p: ProjectId, b: BoardId) -> String {
        format!("p/{p}/b/{b}/")
    }
    pub fn board_index(p: ProjectId, b: BoardId) -> String {
        format!("p/{p}/b/{b}/index.json")
    }
    pub fn chunk(p: ProjectId, b: BoardId, c: ChunkCoord) -> String {
        format!("p/{p}/b/{b}/c/{}_{}.json", c.x, c.y)
    }
    pub fn asset(p: ProjectId, a: AssetId) -> String {
        format!("p/{p}/a/{a}")
    }
}

/// In-memory storage, for tests and as a fallback when nothing else is available.
#[derive(Default)]
pub struct MemoryStorage {
    pub map: BTreeMap<String, Vec<u8>>,
}

impl Storage for MemoryStorage {
    fn read(&self, key: &str) -> Option<Vec<u8>> {
        self.map.get(key).cloned()
    }
    fn write(&mut self, key: &str, data: &[u8]) -> Result<(), String> {
        self.map.insert(key.to_owned(), data.to_vec());
        Ok(())
    }
    fn delete(&mut self, key: &str) {
        self.map.remove(key);
    }
    fn delete_prefix(&mut self, prefix: &str) {
        self.map.retain(|k, _| !k.starts_with(prefix));
    }
    fn location(&self) -> String {
        "memory".to_owned()
    }
}
