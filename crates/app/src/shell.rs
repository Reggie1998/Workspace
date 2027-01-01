//! Things asked of the desktop: show a file in the file manager, and put text on the
//! clipboard, in a way that either works or says why it didn't.

use std::path::{Path, PathBuf};

/// `path` as the OS writes it: absolute, with its own separators (a vault opened as
/// `E:/Game/Docs` would otherwise give Explorer a path it silently ignores).
pub fn os_path(path: &Path) -> PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
}

/// The path itself if it exists, else the closest folder above it that does.
fn nearest_existing(path: &Path) -> Option<&Path> {
    path.ancestors().find(|p| p.exists())
}

/// Show a file or folder in the file manager, selected. Returns something to tell the
/// user if it couldn't show exactly that. Can take a moment: call it off the UI thread.
pub fn reveal(path: &Path) -> Option<String> {
    let full = os_path(path);
    let Some(target) = nearest_existing(&full) else {
        return Some(format!("{} doesn't exist", full.display()));
    };
    if let Err(e) = open_selected(target) {
        return Some(format!("Couldn't show {}: {e}", target.display()));
    }
    (target != full).then(|| format!("{} isn't on disk any more; showing its folder", full.display()))
}

#[cfg(windows)]
fn wide(path: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    path.as_os_str().encode_wide().chain([0]).collect()
}

/// Ask the shell itself, which finds the window if the folder is already open and has no
/// trouble with commas, spaces or quotes. `explorer /select,…` gets those wrong at times,
/// so it's only the fallback.
#[cfg(windows)]
fn open_selected(target: &Path) -> Result<(), String> {
    use windows_sys::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
    use windows_sys::Win32::UI::Shell::{ILCreateFromPathW, ILFree, SHOpenFolderAndSelectItems};

    let name = wide(target);
    // SAFETY: `name` is a NUL-terminated string that outlives the calls, the item list is
    // freed once, and COM is uninitialised only if this call initialised it.
    let shown = unsafe {
        let com = CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32);
        let item = ILCreateFromPathW(name.as_ptr());
        let shown = !item.is_null() && SHOpenFolderAndSelectItems(item, 0, std::ptr::null(), 0) >= 0;
        if !item.is_null() {
            ILFree(item);
        }
        if com >= 0 {
            CoUninitialize();
        }
        shown
    };
    if shown {
        return Ok(());
    }
    use std::os::windows::process::CommandExt;
    std::process::Command::new("explorer")
        .raw_arg(format!("/select,\"{}\"", target.display()))
        .spawn()
        .map(|_| ())
        .map_err(|e| e.to_string())
}

#[cfg(target_os = "macos")]
fn open_selected(target: &Path) -> Result<(), String> {
    std::process::Command::new("open").arg("-R").arg(target).spawn().map(|_| ()).map_err(|e| e.to_string())
}

#[cfg(all(not(windows), not(target_os = "macos")))]
fn open_selected(target: &Path) -> Result<(), String> {
    let dir = if target.is_dir() { target } else { target.parent().unwrap_or(target) };
    std::process::Command::new("xdg-open").arg(dir).spawn().map(|_| ()).map_err(|e| e.to_string())
}

/// Put text on the clipboard. Another program can be holding it for a moment (clipboard
/// managers, remote desktops), so try a few times before giving up.
pub fn copy_text(text: &str) -> Result<(), String> {
    let mut last = String::new();
    for attempt in 0..10 {
        if attempt > 0 {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        match arboard::Clipboard::new().and_then(|mut c| c.set_text(text)) {
            Ok(()) => return Ok(()),
            Err(e) => last = e.to_string(),
        }
    }
    Err(last)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_files_fall_back_to_their_folder() {
        let dir = std::env::temp_dir();
        let gone = dir.join("workspace-no-such-folder").join("x.md");
        assert_eq!(nearest_existing(&gone), Some(dir.as_path()).map(|p| p.ancestors().next().unwrap()));
    }

    /// The shell must be able to find the awkward names notes really have. Opens no window.
    #[cfg(windows)]
    #[test]
    fn the_shell_finds_awkward_names() {
        use windows_sys::Win32::UI::Shell::{ILCreateFromPathW, ILFree};
        let root = std::env::temp_dir().join(format!("workspace shell, test {}", std::process::id()));
        for name in ["A, B & C.md", "Žemėlapis (1).canvas", "100% done; really.md"] {
            let dir = root.join("Notes, drafts");
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join(name), b"").unwrap();
            // As the app builds it from a vault opened with forward slashes.
            let mixed = PathBuf::from(format!("{}/Notes, drafts/{name}", root.display().to_string().replace('\\', "/")));
            let full = os_path(&mixed);
            assert!(!full.display().to_string().contains('/'), "{}", full.display());
            // SAFETY: NUL-terminated string; the list is freed once.
            unsafe {
                let item = ILCreateFromPathW(wide(&full).as_ptr());
                assert!(!item.is_null(), "{}", full.display());
                ILFree(item);
            }
        }
        std::fs::remove_dir_all(&root).unwrap();
    }
}
