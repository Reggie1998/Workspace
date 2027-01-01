//! Hearing about files that other programs change (git, an editor, Obsidian, Unity).
//!
//! The OS reports changes to a background thread, which collects the vault paths
//! and wakes the UI. The UI thread then deals with just those paths, instead of
//! walking and stat-ing the whole vault every couple of seconds.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use eframe::egui;
use notify::{EventKind, RecursiveMode, Watcher, event::ModifyKind};

#[derive(Default)]
pub struct Changes {
    /// Vault paths ('/'-separated) that changed.
    pub paths: BTreeSet<String>,
    /// Something may have been created, deleted or renamed. (Saving counts as renaming.)
    pub structure: bool,
    /// Changes were missed: everything needs another look.
    pub lost: bool,
}

pub struct DiskWatcher {
    _watcher: notify::RecommendedWatcher,
    changes: Arc<Mutex<Changes>>,
}

/// The vault path for an absolute path, or `None` for files the vault ignores
/// (anything under a dot-folder or dot-file, such as `.workspace`, `.obsidian`,
/// `.trash` and our own `.name.tmp` files written during a save; Unity's `.meta` files),
/// except the bookmarks file it shares with Obsidian.
fn vault_path(root: &Path, p: &Path) -> Option<String> {
    let rel = p.strip_prefix(root).ok()?;
    let parts: Vec<String> = rel.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
    let path = parts.join("/");
    if path == board_core::bookmarks::BOOKMARKS_FILE {
        return Some(path);
    }
    (!parts.is_empty() && !path.ends_with(".meta") && !parts.iter().any(|s| s.starts_with('.'))).then_some(path)
}

impl DiskWatcher {
    /// Start watching `root`. `None` if the OS watcher can't be set up (the app then polls).
    pub fn new(root: PathBuf, ctx: egui::Context) -> Option<Self> {
        let changes: Arc<Mutex<Changes>> = Arc::default();
        let sink = changes.clone();
        let base = root.clone();
        let mut watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
            let Ok(event) = res else { return };
            if matches!(event.kind, EventKind::Access(_)) {
                return;
            }
            let structure = matches!(
                event.kind,
                EventKind::Create(_) | EventKind::Remove(_) | EventKind::Modify(ModifyKind::Name(_)) | EventKind::Any
            );
            let mut c = sink.lock().unwrap();
            let paths: Vec<String> = event.paths.iter().filter_map(|p| vault_path(&base, p)).collect();
            // (Without any paths, it lost track of what changed.)
            if !paths.is_empty() || event.paths.is_empty() || event.need_rescan() {
                c.lost |= event.paths.is_empty() || event.need_rescan();
                c.structure |= structure;
                c.paths.extend(paths);
                drop(c);
                ctx.request_repaint();
            }
        })
        .map_err(|e| log::warn!("file watcher unavailable, polling instead: {e}"))
        .ok()?;
        watcher
            .watch(&root, RecursiveMode::Recursive)
            .map_err(|e| log::warn!("can't watch {}: {e}; polling instead", root.display()))
            .ok()?;
        Some(Self { _watcher: watcher, changes })
    }

    /// Everything reported since the last call.
    pub fn take(&self) -> Changes {
        std::mem::take(&mut *self.changes.lock().unwrap())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vault_paths_skip_hidden_folders() {
        let root = Path::new("C:/v");
        assert_eq!(vault_path(root, Path::new("C:/v/Design/A.md")).as_deref(), Some("Design/A.md"));
        assert_eq!(vault_path(root, Path::new("C:/v/.workspace/state.json")), None);
        assert_eq!(vault_path(root, Path::new("C:/v/Design/.A.md.tmp")), None);
        assert_eq!(vault_path(root, Path::new("C:/v/Design/A.md.meta")), None);
        assert_eq!(vault_path(root, Path::new("C:/other/A.md")), None);
        assert_eq!(vault_path(root, Path::new("C:/v/.obsidian/bookmarks.json")).as_deref(), Some(".obsidian/bookmarks.json"));
        assert_eq!(vault_path(root, Path::new("C:/v/.obsidian/workspace.json")), None);
    }
}
