//! New versions of the app while it's open. On Windows a program that's running can't be
//! replaced, so at the start it moves its own file aside (into `running/`, next to it) and
//! leaves a copy in its place: a build can then replace that one at any time. The app
//! notices, and offers to restart. Claude's work isn't touched by it (see `host`).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant, SystemTime};

/// The file this process runs from, if it was moved aside.
static ASIDE: OnceLock<PathBuf> = OnceLock::new();
static RESTART: AtomicBool = AtomicBool::new(false);

/// The program file that's running right now.
pub fn running_exe() -> Option<PathBuf> {
    ASIDE.get().cloned().or_else(|| std::env::current_exe().ok())
}

type Stamp = (SystemTime, u64);

fn stamp(p: &Path) -> Option<Stamp> {
    let m = std::fs::metadata(p).ok()?;
    Some((m.modified().ok()?, m.len()))
}

/// Make room for a new version. If anything about it fails, all stays as it was.
pub fn step_aside() {
    if cfg!(windows)
        && let Ok(exe) = std::env::current_exe()
        && let Some(p) = move_aside(&exe)
    {
        let _ = ASIDE.set(p);
    }
}

fn move_aside(exe: &Path) -> Option<PathBuf> {
    let all = exe.parent()?.join("running");
    std::fs::create_dir_all(&all).ok()?;
    // Earlier ones; those still in use can't be removed, and stay.
    for d in std::fs::read_dir(&all).ok()?.flatten().filter(|d| d.file_name().to_string_lossy().starts_with("v-")) {
        let _ = std::fs::remove_file(d.path().join(exe.file_name()?));
        let _ = std::fs::remove_dir(d.path());
    }
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).ok()?.as_millis();
    let dir = all.join(format!("v-{now}"));
    std::fs::create_dir(&dir).ok()?;
    // (Its own name: notifications and the task manager show it.)
    let (aside, copy) = (dir.join(exe.file_name()?), dir.join("new"));
    let others = other_names(exe);
    let undo = || {
        let _ = std::fs::remove_file(&copy);
        let _ = std::fs::remove_dir(&dir);
    };
    if std::fs::copy(exe, &copy).is_err() || std::fs::rename(exe, &aside).is_err() {
        undo();
        return None;
    }
    if std::fs::rename(&copy, exe).is_err() {
        let _ = std::fs::rename(&aside, exe);
        undo();
        return None;
    }
    // Cargo keeps the same file under a second name, and a build writes to that one. It gets
    // a copy too. (And with one name left, the tidying above can't take a file that's in use.)
    for other in others {
        if std::fs::copy(&aside, &copy).is_err() || std::fs::rename(&copy, &other).is_err() {
            log::warn!("{} is still the running program", other.display());
            let _ = std::fs::remove_file(&copy);
        }
    }
    Some(aside)
}

/// The other names (hard links) of a file.
#[cfg(windows)]
fn other_names(file: &Path) -> Vec<PathBuf> {
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::Storage::FileSystem::{FindClose, FindFirstFileNameW, FindNextFileNameW};
    let Ok(file) = std::path::absolute(file) else { return Vec::new() };
    // They come without their drive, which is the same for all.
    let Some(std::path::Component::Prefix(drive)) = file.components().next() else { return Vec::new() };
    let wide: Vec<u16> = file.as_os_str().encode_wide().chain([0]).collect();
    let mut name = vec![0u16; 32 * 1024];
    let mut out = Vec::new();
    let mut add = |name: &[u16]| {
        let end = name.iter().position(|c| *c == 0).unwrap_or(name.len());
        let mut p = drive.as_os_str().to_owned();
        p.push(std::ffi::OsString::from_wide(&name[..end]));
        let p = PathBuf::from(p);
        if !p.as_os_str().eq_ignore_ascii_case(file.as_os_str()) {
            out.push(p);
        }
    };
    // SAFETY: `wide` ends in a zero, `len` is how much fits in `name`, and the handle is closed once.
    unsafe {
        let mut len = name.len() as u32;
        let h = FindFirstFileNameW(wide.as_ptr(), 0, &mut len, name.as_mut_ptr());
        if h == INVALID_HANDLE_VALUE {
            return out;
        }
        loop {
            add(&name);
            len = name.len() as u32;
            if FindNextFileNameW(h, &mut len, name.as_mut_ptr()) == 0 {
                break;
            }
        }
        FindClose(h);
    }
    out
}

#[cfg(not(windows))]
fn other_names(_: &Path) -> Vec<PathBuf> {
    Vec::new()
}

/// Notices a new version of the program file.
struct Updates {
    exe: PathBuf,
    first: Option<Stamp>,
    /// A different one, and since when: it may still be being written.
    seen: Option<(Stamp, Instant)>,
}

impl Updates {
    fn new(exe: PathBuf) -> Self {
        let first = stamp(&exe);
        Self { exe, first, seen: None }
    }

    /// Look, and say whether there's a new version to start.
    fn look(&mut self) -> bool {
        self.seen = match (stamp(&self.exe), self.first, self.seen) {
            (Some(n), Some(f), _) if n == f => None,
            (Some(n), Some(_), Some((s, since))) if n == s => Some((s, since)),
            (Some(n), Some(_), _) => Some((n, Instant::now())),
            _ => None,
        };
        self.seen.is_some_and(|(_, since)| since.elapsed() > Duration::from_secs(3))
    }
}

/// Keep an eye on the program file; the flag says whether there's a new version.
pub fn watch(wake: impl Fn() + Send + 'static) -> Arc<AtomicBool> {
    let ready = Arc::new(AtomicBool::new(false));
    if let Ok(exe) = std::env::current_exe() {
        let flag = ready.clone();
        std::thread::spawn(move || {
            let mut u = Updates::new(exe);
            while Arc::strong_count(&flag) > 1 {
                let now = u.look();
                if flag.swap(now, Ordering::Relaxed) != now {
                    wake();
                }
                std::thread::sleep(Duration::from_secs(2));
            }
        });
    }
    ready
}

/// Start the app again once this one has closed.
pub fn restart_after_close() {
    RESTART.store(true, Ordering::Relaxed);
}

/// The last thing `main` does.
pub fn restart_if_asked() {
    if RESTART.load(Ordering::Relaxed)
        && let Ok(exe) = std::env::current_exe()
        && let Err(e) = std::process::Command::new(&exe).spawn()
    {
        log::error!("couldn't start {} again: {e}", exe.display());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_version_is_noticed_once_it_is_all_there() {
        let dir = std::env::temp_dir().join(format!("workspace-update-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("workspace.exe");
        std::fs::write(&exe, "old").unwrap();
        let aside = move_aside(&exe).expect("moved");
        assert_eq!(std::fs::read(&aside).unwrap(), b"old");
        assert_eq!(std::fs::read(&exe).unwrap(), b"old");

        let mut u = Updates::new(exe.clone());
        assert!(!u.look() && u.seen.is_none());
        std::fs::write(&exe, "newer").unwrap();
        assert!(!u.look() && u.seen.is_some(), "it may not be all there yet");
        let (s, since) = u.seen.unwrap();
        u.seen = Some((s, since - Duration::from_secs(4)));
        assert!(u.look());
        std::fs::remove_file(&exe).unwrap(); // a build replacing it again
        assert!(!u.look());

        // The next start tidies up after this one.
        std::fs::write(&exe, "newer").unwrap();
        let next = move_aside(&exe).unwrap();
        assert!(!aside.exists() && next.exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Cargo's own name for the program is free too, and what's running isn't tidied away.
    #[cfg(windows)]
    #[test]
    fn a_running_program_can_be_built_again() {
        let dir = std::env::temp_dir().join(format!("workspace-update-links-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("out")).unwrap();
        let (exe, built) = (dir.join("workspace.exe"), dir.join("out/workspace.exe"));
        let system = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32/cmd.exe");
        std::fs::copy(system, &built).unwrap();
        std::fs::hard_link(&built, &exe).unwrap();
        let mut c = std::process::Command::new(&exe);
        c.args(["/d", "/q", "/k"]).stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::null());
        let mut running = c.spawn().unwrap();
        assert!(std::fs::write(&built, "new").is_err(), "it's in use");

        let aside = move_aside(&exe).expect("moved");
        let writes = [std::fs::write(&built, "new"), std::fs::write(&exe, "new")];
        let next = move_aside(&exe).expect("moved again");
        let kept = aside.exists();
        let _ = running.kill();
        let _ = running.wait();
        assert!(writes.iter().all(Result::is_ok), "{writes:?}");
        assert!(kept && next.exists());
        let _ = std::fs::remove_dir_all(dir);
    }
}
