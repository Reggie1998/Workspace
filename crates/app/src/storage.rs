//! Platform storage backends for [`board_core::Storage`].

#[cfg(not(target_arch = "wasm32"))]
pub use native::{NativeStorage, default_data_dir};
#[cfg(target_arch = "wasm32")]
pub use web::WebStorage;

#[cfg(not(target_arch = "wasm32"))]
mod native {
    use std::fs;
    use std::path::PathBuf;

    use board_core::Storage;

    /// Every key is a file under `root`; chunks become `p/<project>/b/<board>/c/<x>_<y>.json`.
    pub struct NativeStorage {
        root: PathBuf,
    }

    impl NativeStorage {
        pub fn new(root: PathBuf) -> Self {
            if let Err(e) = fs::create_dir_all(&root) {
                log::error!("cannot create data folder {}: {e}", root.display());
            }
            Self { root }
        }

        fn path(&self, key: &str) -> PathBuf {
            self.root.join(key)
        }
    }

    impl Storage for NativeStorage {
        fn read(&self, key: &str) -> Option<Vec<u8>> {
            fs::read(self.path(key)).ok()
        }

        fn write(&mut self, key: &str, data: &[u8]) -> Result<(), String> {
            let path = self.path(key);
            if let Some(dir) = path.parent() {
                fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
            }
            // Write then rename, so a crash mid-write never leaves a half-written chunk.
            let tmp = path.with_extension("tmp");
            fs::write(&tmp, data).map_err(|e| format!("{}: {e}", tmp.display()))?;
            fs::rename(&tmp, &path).map_err(|e| format!("{}: {e}", path.display()))
        }

        fn delete(&mut self, key: &str) {
            let _ = fs::remove_file(self.path(key));
        }

        fn delete_prefix(&mut self, prefix: &str) {
            let _ = fs::remove_dir_all(self.path(prefix.trim_end_matches('/')));
        }

        fn location(&self) -> String {
            self.root.display().to_string()
        }
    }

    /// `$WORKSPACE_DATA`, else the OS's per-user app data folder.
    pub fn default_data_dir() -> PathBuf {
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
    use board_core::{MemoryStorage, Storage};

    const NS: &str = "workspace:";

    /// Browser `localStorage`. Simple and synchronous, but capped at ~5 MB per site,
    /// so large boards or many images will need IndexedDB/OPFS later.
    /// Falls back to memory if storage is unavailable (e.g. private mode).
    pub struct WebStorage {
        local: Option<web_sys::Storage>,
        fallback: MemoryStorage,
    }

    impl WebStorage {
        pub fn new() -> Self {
            let local = web_sys::window().and_then(|w| w.local_storage().ok().flatten());
            if local.is_none() {
                log::warn!("localStorage unavailable: nothing will be saved");
            }
            Self {
                local,
                fallback: MemoryStorage::default(),
            }
        }
    }

    // Values are tagged: 't' + UTF-8 text (JSON), or 'b' + base64 (images).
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
        fn read(&self, key: &str) -> Option<Vec<u8>> {
            match &self.local {
                Some(ls) => decode(&ls.get_item(&format!("{NS}{key}")).ok()??),
                None => self.fallback.read(key),
            }
        }

        fn write(&mut self, key: &str, data: &[u8]) -> Result<(), String> {
            match &self.local {
                Some(ls) => ls
                    .set_item(&format!("{NS}{key}"), &encode(data))
                    .map_err(|_| "browser storage is full (localStorage holds about 5 MB)".to_owned()),
                None => self.fallback.write(key, data),
            }
        }

        fn delete(&mut self, key: &str) {
            match &self.local {
                Some(ls) => {
                    let _ = ls.remove_item(&format!("{NS}{key}"));
                }
                None => self.fallback.delete(key),
            }
        }

        fn delete_prefix(&mut self, prefix: &str) {
            let Some(ls) = &self.local else {
                self.fallback.delete_prefix(prefix);
                return;
            };
            let full = format!("{NS}{prefix}");
            let len = ls.length().unwrap_or(0);
            let doomed: Vec<String> = (0..len)
                .filter_map(|i| ls.key(i).ok().flatten())
                .filter(|k| k.starts_with(&full))
                .collect();
            for k in doomed {
                let _ = ls.remove_item(&k);
            }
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
