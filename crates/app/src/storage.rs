//! Platform backends for [`board_core::Storage`]: a real folder on desktop,
//! `localStorage` in the browser.

#[cfg(not(target_arch = "wasm32"))]
pub use native::{NativeStorage, app_data_dir};
#[cfg(target_arch = "wasm32")]
pub use web::WebStorage;

#[cfg(not(target_arch = "wasm32"))]
mod native {
    use std::fs;
    use std::path::{Path, PathBuf};

    use board_core::Storage;
    use board_core::storage::Entry;

    /// A vault folder on disk. Paths map straight to files under `root`.
    pub struct NativeStorage {
        root: PathBuf,
    }

    impl NativeStorage {
        pub fn new(root: PathBuf) -> Self {
            if let Err(e) = fs::create_dir_all(&root) {
                log::error!("cannot create {}: {e}", root.display());
            }
            Self { root }
        }

        pub fn path(&self, rel: &str) -> PathBuf {
            if rel.is_empty() { self.root.clone() } else { self.root.join(rel) }
        }
    }

    fn walk(root: &Path, dir: &Path, out: &mut Vec<Entry>) {
        let Ok(rd) = fs::read_dir(dir) else { return };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            let p = e.path();
            let Ok(rel) = p.strip_prefix(root) else { continue };
            let rel = rel.to_string_lossy().replace('\\', "/");
            let is_dir = e.file_type().is_ok_and(|t| t.is_dir());
            out.push(Entry { path: rel, is_dir });
            if is_dir {
                walk(root, &p, out);
            }
        }
    }

    impl Storage for NativeStorage {
        fn read(&self, path: &str) -> Option<Vec<u8>> {
            fs::read(self.path(path)).ok()
        }

        fn write(&mut self, path: &str, data: &[u8]) -> Result<(), String> {
            let full = self.path(path);
            if let Some(dir) = full.parent() {
                fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
            }
            // Write a temp file then rename, so a crash never leaves a half-written file.
            // The temp name starts with '.' so Unity and the file tree ignore it.
            let tmp = full.with_file_name(format!(
                ".{}.tmp",
                full.file_name().map(|n| n.to_string_lossy()).unwrap_or_default()
            ));
            fs::write(&tmp, data).map_err(|e| format!("{}: {e}", tmp.display()))?;
            fs::rename(&tmp, &full).map_err(|e| format!("{}: {e}", full.display()))
        }

        fn create_dir(&mut self, path: &str) -> Result<(), String> {
            fs::create_dir_all(self.path(path)).map_err(|e| e.to_string())
        }

        fn rename(&mut self, from: &str, to: &str) -> Result<(), String> {
            let dest = self.path(to);
            if dest.exists() {
                return Err(format!("{to} already exists"));
            }
            if let Some(dir) = dest.parent() {
                fs::create_dir_all(dir).map_err(|e| e.to_string())?;
            }
            fs::rename(self.path(from), dest).map_err(|e| format!("{from}: {e}"))
        }

        fn exists(&self, path: &str) -> bool {
            self.path(path).exists()
        }

        fn list(&self) -> Vec<Entry> {
            let mut out = Vec::new();
            walk(&self.root, &self.root, &mut out);
            out
        }

        fn modified(&self, path: &str) -> Option<u64> {
            let t = fs::metadata(self.path(path)).ok()?.modified().ok()?;
            Some(t.duration_since(std::time::UNIX_EPOCH).ok()?.as_millis() as u64)
        }

        fn location(&self) -> String {
            self.root.display().to_string()
        }
    }

    /// Where the app keeps its own settings (not vault data):
    /// `$WORKSPACE_DATA`, else the OS's per-user app data folder.
    pub fn app_data_dir() -> PathBuf {
        if let Some(dir) = std::env::var_os("WORKSPACE_DATA") {
            return PathBuf::from(dir);
        }
        if let Some(appdata) = std::env::var_os("APPDATA") {
            return PathBuf::from(appdata).join("Workspace");
        }
        if let Some(xdg) = std::env::var_os("XDG_DATA_HOME") {
            return PathBuf::from(xdg).join("workspace");
        }
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home).join(".local/share/workspace");
        }
        PathBuf::from("workspace-data")
    }
}

#[cfg(target_arch = "wasm32")]
mod web {
    use base64::{Engine, engine::general_purpose::STANDARD};
    use board_core::storage::{Entry, parent};
    use board_core::{MemoryStorage, Storage};

    /// A vault in browser `localStorage`, one key per file under `workspace:vault/<name>/`.
    /// Capped at ~5 MB per site, so this is for trying the app out; falls back to
    /// memory if storage is unavailable (e.g. private mode).
    pub struct WebStorage {
        local: Option<web_sys::Storage>,
        prefix: String,
        fallback: MemoryStorage,
    }

    impl WebStorage {
        pub fn new(vault: &str) -> Self {
            let local = web_sys::window().and_then(|w| w.local_storage().ok().flatten());
            if local.is_none() {
                log::warn!("localStorage unavailable: nothing will be saved");
            }
            Self {
                local,
                prefix: format!("workspace:vault/{vault}/"),
                fallback: MemoryStorage::default(),
            }
        }

        fn keys(&self) -> Vec<String> {
            let Some(ls) = &self.local else { return Vec::new() };
            let len = ls.length().unwrap_or(0);
            (0..len)
                .filter_map(|i| ls.key(i).ok().flatten())
                .filter_map(|k| k.strip_prefix(&self.prefix).map(str::to_owned))
                .collect()
        }
    }

    // Values are tagged: 't' + UTF-8 text, or 'b' + base64 (images). Folders are 'd'.
    fn encode(data: &[u8]) -> String {
        match std::str::from_utf8(data) {
            Ok(s) => format!("t{s}"),
            Err(_) => format!("b{}", STANDARD.encode(data)),
        }
    }

    fn decode(s: &str) -> Option<Vec<u8>> {
        match s.as_bytes().first()? {
            b't' => Some(s.as_bytes()[1..].to_vec()),
            b'b' => STANDARD.decode(&s[1..]).ok(),
            _ => None,
        }
    }

    impl Storage for WebStorage {
        fn read(&self, path: &str) -> Option<Vec<u8>> {
            match &self.local {
                Some(ls) => decode(&ls.get_item(&format!("{}{path}", self.prefix)).ok()??),
                None => self.fallback.read(path),
            }
        }

        fn write(&mut self, path: &str, data: &[u8]) -> Result<(), String> {
            match &self.local {
                Some(ls) => ls
                    .set_item(&format!("{}{path}", self.prefix), &encode(data))
                    .map_err(|_| "browser storage is full (localStorage holds about 5 MB)".to_owned()),
                None => self.fallback.write(path, data),
            }
        }

        fn create_dir(&mut self, path: &str) -> Result<(), String> {
            match &self.local {
                Some(ls) => ls
                    .set_item(&format!("{}{path}", self.prefix), "d")
                    .map_err(|_| "browser storage is full".to_owned()),
                None => self.fallback.create_dir(path),
            }
        }

        fn rename(&mut self, from: &str, to: &str) -> Result<(), String> {
            let Some(ls) = self.local.clone() else { return self.fallback.rename(from, to) };
            if self.exists(to) {
                return Err(format!("{to} already exists"));
            }
            let sub = format!("{from}/");
            for k in self.keys() {
                let new = if k == from {
                    to.to_owned()
                } else if let Some(rest) = k.strip_prefix(&sub) {
                    format!("{to}/{rest}")
                } else {
                    continue;
                };
                let (old_key, new_key) = (format!("{}{k}", self.prefix), format!("{}{new}", self.prefix));
                if let Ok(Some(v)) = ls.get_item(&old_key) {
                    ls.set_item(&new_key, &v).map_err(|_| "browser storage is full".to_owned())?;
                    let _ = ls.remove_item(&old_key);
                }
            }
            Ok(())
        }

        fn exists(&self, path: &str) -> bool {
            match &self.local {
                Some(ls) => {
                    ls.get_item(&format!("{}{path}", self.prefix)).ok().flatten().is_some()
                        || self.keys().iter().any(|k| k.starts_with(&format!("{path}/")))
                }
                None => self.fallback.exists(path),
            }
        }

        fn list(&self) -> Vec<Entry> {
            let Some(ls) = &self.local else { return self.fallback.list() };
            let mut dirs = std::collections::BTreeSet::new();
            let mut out = Vec::new();
            for k in self.keys() {
                if k.split('/').any(|c| c.starts_with('.')) {
                    continue;
                }
                let is_dir = ls.get_item(&format!("{}{k}", self.prefix)).ok().flatten().as_deref() == Some("d");
                let mut p = parent(&k);
                while !p.is_empty() {
                    dirs.insert(p.to_owned());
                    p = parent(p);
                }
                if is_dir {
                    dirs.insert(k);
                } else {
                    out.push(Entry { path: k, is_dir: false });
                }
            }
            out.extend(dirs.into_iter().map(|d| Entry { path: d, is_dir: true }));
            out
        }

        fn modified(&self, _path: &str) -> Option<u64> {
            None // nothing else edits browser storage
        }

        fn location(&self) -> String {
            if self.local.is_some() {
                "browser localStorage".into()
            } else {
                "memory (not saved)".into()
            }
        }
    }
}
