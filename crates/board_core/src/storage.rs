//! File access for a vault. Paths are vault-relative and `/`-separated
//! (`Design/Mage Class.md`). Each platform supplies its own [`Storage`]: the real
//! folder on desktop, browser storage on the web, memory in tests.

use std::collections::{BTreeMap, BTreeSet};

/// One file or folder in the vault.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub path: String,
    pub is_dir: bool,
}

pub trait Storage {
    fn read(&self, path: &str) -> Option<Vec<u8>>;
    /// Write a file, creating parent folders as needed.
    fn write(&mut self, path: &str, data: &[u8]) -> Result<(), String>;
    fn create_dir(&mut self, path: &str) -> Result<(), String>;
    /// Move a file or folder. Parent folders of `to` are created.
    fn rename(&mut self, from: &str, to: &str) -> Result<(), String>;
    fn exists(&self, path: &str) -> bool;
    /// Every file and folder, recursively, skipping anything whose name starts
    /// with `.` (`.obsidian`, `.workspace`, `.trash`, `.git`).
    fn list(&self) -> Vec<Entry>;
    /// Modification time (ms since the epoch), to notice edits made by other programs.
    fn modified(&self, path: &str) -> Option<u64>;
    /// Human-readable description of where the vault lives.
    fn location(&self) -> String;
}

pub fn parent(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(d, _)| d)
}

pub fn file_name(path: &str) -> &str {
    path.rsplit_once('/').map_or(path, |(_, f)| f)
}

/// File name without its extension.
pub fn stem(path: &str) -> &str {
    let f = file_name(path);
    f.rsplit_once('.').map_or(f, |(s, _)| s)
}

pub fn extension(path: &str) -> String {
    let f = file_name(path);
    f.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default()
}

pub fn join(dir: &str, name: &str) -> String {
    if dir.is_empty() { name.to_owned() } else { format!("{dir}/{name}") }
}

fn hidden(path: &str) -> bool {
    path.split('/').any(|c| c.starts_with('.'))
}

/// In-memory storage, for tests and as a fallback when nothing else is available.
#[derive(Default)]
pub struct MemoryStorage {
    pub files: BTreeMap<String, Vec<u8>>,
    pub dirs: BTreeSet<String>,
    pub clock: u64,
    pub mtimes: BTreeMap<String, u64>,
}

impl MemoryStorage {
    fn add_parents(&mut self, path: &str) {
        let mut p = parent(path);
        while !p.is_empty() {
            self.dirs.insert(p.to_owned());
            p = parent(p);
        }
    }
}

impl Storage for MemoryStorage {
    fn read(&self, path: &str) -> Option<Vec<u8>> {
        self.files.get(path).cloned()
    }
    fn write(&mut self, path: &str, data: &[u8]) -> Result<(), String> {
        self.add_parents(path);
        self.clock += 1;
        self.mtimes.insert(path.to_owned(), self.clock);
        self.files.insert(path.to_owned(), data.to_vec());
        Ok(())
    }
    fn create_dir(&mut self, path: &str) -> Result<(), String> {
        self.add_parents(path);
        self.dirs.insert(path.to_owned());
        Ok(())
    }
    fn rename(&mut self, from: &str, to: &str) -> Result<(), String> {
        if self.exists(to) {
            return Err(format!("{to} already exists"));
        }
        if let Some(data) = self.files.remove(from) {
            self.mtimes.remove(from);
            return self.write(to, &data);
        }
        if !self.dirs.contains(from) {
            return Err(format!("{from} not found"));
        }
        let prefix = format!("{from}/");
        let moved: Vec<String> = self.files.keys().filter(|k| k.starts_with(&prefix)).cloned().collect();
        for k in moved {
            let data = self.files.remove(&k).unwrap_or_default();
            self.write(&format!("{to}/{}", &k[prefix.len()..]), &data)?;
        }
        let dirs: Vec<String> = self.dirs.iter().filter(|d| *d == from || d.starts_with(&prefix)).cloned().collect();
        for d in dirs {
            self.dirs.remove(&d);
            self.dirs.insert(format!("{to}{}", &d[from.len()..]));
        }
        self.add_parents(to);
        Ok(())
    }
    fn exists(&self, path: &str) -> bool {
        self.files.contains_key(path) || self.dirs.contains(path)
    }
    fn list(&self) -> Vec<Entry> {
        let dirs = self.dirs.iter().map(|d| Entry {
            path: d.clone(),
            is_dir: true,
        });
        let files = self.files.keys().map(|f| Entry {
            path: f.clone(),
            is_dir: false,
        });
        dirs.chain(files).filter(|e| !hidden(&e.path)).collect()
    }
    fn modified(&self, path: &str) -> Option<u64> {
        self.mtimes.get(path).copied()
    }
    fn location(&self) -> String {
        "memory".to_owned()
    }
}
