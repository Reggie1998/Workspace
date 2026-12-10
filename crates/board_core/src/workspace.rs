use serde::{Deserialize, Serialize};

use crate::ids::ProjectId;
use crate::storage::{Storage, keys, read_json, write_json};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProjectEntry {
    pub id: ProjectId,
    pub name: String,
}

/// The list of projects (`index.json`).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct WorkspaceIndex {
    pub projects: Vec<ProjectEntry>,
    pub last_open: Option<ProjectId>,
}

impl WorkspaceIndex {
    pub fn load(storage: &dyn Storage) -> Self {
        read_json(storage, &keys::workspace_index()).unwrap_or_default()
    }

    pub fn save(&self, storage: &mut dyn Storage) -> Result<(), String> {
        write_json(storage, &keys::workspace_index(), self)
    }

    pub fn rename(&mut self, id: ProjectId, name: &str) {
        if let Some(e) = self.projects.iter_mut().find(|e| e.id == id) {
            e.name = name.to_owned();
        }
    }
}
