//! Keeps Claude running when the app isn't. Each conversation's process belongs to a
//! small program of its own (this same executable, started with [`FLAG`]) that only passes
//! lines along: what the app appends to `in.jsonl` goes to Claude, what Claude says is
//! appended to `out.jsonl`. So the app can be closed, updated and opened again, and reads
//! on from where it was.
//!
//! A run is a folder, `.workspace/runs/<id>/`, in the vault:
//! - `run.json`: what to start, and where
//! - `in.jsonl`, `out.jsonl`: the two directions
//! - `alive`: locked for as long as the host runs
//! - `owner`: locked by the app that's showing it (two windows can't both answer)
//! - `state.json`: the conversation as the app last knew it, and how far it had read

use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// `workspace --claude-host <run folder>`
pub const FLAG: &str = "--claude-host";
/// How often either side looks for new lines.
const TICK: Duration = Duration::from_millis(30);
/// With nothing to do for this long, and no app to say so, Claude is let go. (The
/// conversation can still be picked up later; it just starts a new process.)
const LET_GO: Duration = Duration::from_secs(600);
/// Lines from the app that are for the host itself.
const CLOSE: &str = "#close";
const KILL: &str = "#kill";

#[derive(Debug, Serialize, Deserialize)]
pub struct Launch {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub folder: PathBuf,
}

fn append(path: &Path) -> std::io::Result<File> {
    OpenOptions::new().create(true).append(true).open(path)
}

/// A file locked by this process for as long as it's held, or `None` if another has it.
fn lock(path: &Path) -> Option<File> {
    let f = OpenOptions::new().create(true).truncate(false).write(true).open(path).ok()?;
    f.try_lock().ok()?;
    Some(f)
}

/// Reads whole lines as they're added to a file.
struct Tail {
    path: PathBuf,
    file: Option<File>,
    /// Where the next line starts.
    at: u64,
    rest: Vec<u8>,
}

impl Tail {
    fn new(path: PathBuf, at: u64) -> Self {
        Self { path, file: None, at, rest: Vec::new() }
    }

    /// The new lines, each with where the one after it starts.
    fn read(&mut self) -> Vec<(String, u64)> {
        if self.file.is_none() {
            let Ok(mut f) = File::open(&self.path) else { return Vec::new() };
            if f.seek(SeekFrom::Start(self.at)).is_err() {
                return Vec::new();
            }
            self.file = Some(f);
        }
        let Some(f) = self.file.as_mut() else { return Vec::new() };
        let _ = f.read_to_end(&mut self.rest);
        let mut out = Vec::new();
        while let Some(n) = self.rest.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = self.rest.drain(..=n).collect();
            self.at += line.len() as u64;
            out.push((String::from_utf8_lossy(&line).trim_end().to_owned(), self.at));
        }
        out
    }
}

// -------------------------------------------------------------------- the host's side

/// The whole life of a host: start Claude, pass lines along, and say how it ended.
pub fn run(dir: &Path) {
    // (The app looks at the lock now and then, by trying to take it.)
    let Some(_alive) = (0..40).find_map(|_| lock(&dir.join("alive")).or_else(|| { std::thread::sleep(TICK); None })) else { return };
    let Ok(mut out) = append(&dir.join("out.jsonl")) else { return };
    let end = match host(dir, &out) {
        Ok(stderr) => json!({"type": "host_exit", "stderr": stderr}),
        Err(e) => json!({"type": "host_exit", "error": e}),
    };
    let _ = writeln!(out, "{end}");
}

fn host(dir: &Path, out: &File) -> Result<String, String> {
    let text = std::fs::read(dir.join("run.json")).map_err(|e| e.to_string())?;
    let launch: Launch = serde_json::from_slice(&text).map_err(|e| e.to_string())?;
    let mut child = crate::claude::quiet(&launch.program)
        .args(&launch.args)
        .current_dir(&launch.folder)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Couldn't start Claude Code ({}): {e}", launch.program.display()))?;

    // Claude's lines, straight to the file.
    let (stdout, mut sink) = (child.stdout.take(), out.try_clone().map_err(|e| e.to_string())?);
    let resting = Arc::new(AtomicBool::new(false));
    let rests = resting.clone();
    let reader = std::thread::spawn(move || {
        let Some(stdout) = stdout else { return };
        for mut l in BufReader::new(stdout).split(b'\n').map_while(Result::ok) {
            let quick = l.windows(15).any(|w| w == br#""type":"result""#);
            if quick && serde_json::from_slice::<Value>(&l).is_ok_and(|v| v["type"] == "result") {
                rests.store(true, Ordering::Relaxed);
            }
            l.push(b'\n');
            if sink.write_all(&l).is_err() {
                break;
            }
        }
    });
    let stderr = child.stderr.take();
    let errors = Arc::new(Mutex::new(String::new()));
    let sink = errors.clone();
    std::thread::spawn(move || {
        let Some(stderr) = stderr else { return };
        for l in BufReader::new(stderr).lines().map_while(Result::ok) {
            let mut s = sink.lock().unwrap_or_else(|e| e.into_inner());
            if s.len() < 8000 {
                s.push_str(&l);
                s.push('\n');
            }
        }
    });

    let mut stdin = child.stdin.take();
    let mut input = Tail::new(dir.join("in.jsonl"), 0);
    let mut active = Instant::now();
    loop {
        for (l, _) in input.read() {
            if l.contains(r#""type":"user""#) {
                resting.store(false, Ordering::Relaxed);
            }
            match l.as_str() {
                CLOSE => stdin = None,
                KILL => kill_tree(&mut child),
                _ => {
                    if let Some(i) = stdin.as_mut()
                        && writeln!(i, "{l}").and_then(|()| i.flush()).is_err()
                    {
                        stdin = None;
                    }
                }
            }
        }
        if !resting.load(Ordering::Relaxed) {
            active = Instant::now();
        } else if active.elapsed() > LET_GO {
            stdin = None;
        }
        if child.try_wait().map_err(|e| e.to_string())?.is_some() {
            break;
        }
        std::thread::sleep(TICK);
    }
    // (Something it left running can hold its output open; don't wait for that.)
    let since = Instant::now();
    while !reader.is_finished() && since.elapsed() < Duration::from_secs(2) {
        std::thread::sleep(TICK);
    }
    Ok(errors.lock().unwrap_or_else(|e| e.into_inner()).trim().to_owned())
}

/// Stop a process, and on Windows anything it started.
fn kill_tree(child: &mut std::process::Child) {
    #[cfg(windows)]
    {
        let _ = crate::claude::quiet("taskkill").args(["/PID", &child.id().to_string(), "/T", "/F"]).output();
    }
    let _ = child.kill();
}

// --------------------------------------------------------------------- the app's side

pub enum Msg {
    /// A line, and where the next one starts.
    Line(Value, u64),
    /// Claude is gone; what it said on its way out.
    Gone(String),
}

/// Take a run for this window, for as long as the file is held. `None` if another has it.
pub fn claim(dir: &Path) -> Option<File> {
    make_dir(dir).ok()?;
    lock(&dir.join("owner"))
}

/// A conversation's process, as the app holds it.
pub struct Run {
    pub dir: PathBuf,
    pub rx: Receiver<Msg>,
    input: Mutex<Option<File>>,
    /// Ends the thread that reads for us.
    done: Arc<AtomicBool>,
}

impl Run {
    /// Start Claude in a host of its own.
    pub fn start(dir: PathBuf, launch: &Launch, wake: impl Fn() + Send + 'static) -> Result<Self, String> {
        let io = |e: std::io::Error| format!("Couldn't start Claude Code: {e}");
        for f in ["in.jsonl", "out.jsonl"] {
            File::create(dir.join(f)).map_err(io)?;
        }
        std::fs::write(dir.join("run.json"), serde_json::to_vec(launch).map_err(|e| e.to_string())?).map_err(io)?;
        let mut c = command(&dir)?;
        c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        c.spawn().map_err(io)?;
        Self::resume(dir, 0, wake)
    }

    /// Go on with one that was started earlier, from `at`.
    pub fn resume(dir: PathBuf, at: u64, wake: impl Fn() + Send + 'static) -> Result<Self, String> {
        let input = append(&dir.join("in.jsonl")).map_err(|e| e.to_string())?;
        let (tx, rx) = channel();
        let done = Arc::new(AtomicBool::new(false));
        let (stop, from) = (done.clone(), dir.clone());
        std::thread::spawn(move || follow(&from, at, &tx, &stop, &wake));
        Ok(Self { dir, rx, input: Mutex::new(Some(input)), done })
    }

    fn line(&self, l: &str) {
        if let Some(f) = self.input.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            let _ = f.write_all(format!("{l}\n").as_bytes());
        }
    }

    pub fn send(&self, v: &Value) {
        self.line(&v.to_string());
    }

    /// Let it finish, and exit.
    pub fn close(&self) {
        self.line(CLOSE);
        *self.input.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    pub fn is_open(&self) -> bool {
        self.input.lock().unwrap_or_else(|e| e.into_inner()).is_some()
    }

    /// Stop it now, and wait until it has.
    pub fn kill(&self) {
        self.line(KILL);
        let since = Instant::now();
        while is_alive(&self.dir) && since.elapsed() < Duration::from_secs(8) {
            std::thread::sleep(TICK);
        }
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        self.done.store(true, Ordering::Relaxed);
    }
}

/// Whether a host is at work in this folder.
pub fn is_alive(dir: &Path) -> bool {
    dir.join("alive").exists() && lock(&dir.join("alive")).is_none()
}

/// Pass on lines until Claude has exited, or nobody wants them any more.
fn follow(dir: &Path, at: u64, tx: &Sender<Msg>, stop: &AtomicBool, wake: &impl Fn()) {
    let mut out = Tail::new(dir.join("out.jsonl"), at);
    let started = Instant::now();
    let mut looked = Instant::now();
    let mut dead = false;
    while !stop.load(Ordering::Relaxed) {
        let lines = out.read();
        let any = !lines.is_empty();
        for (l, next) in lines {
            let Ok(v) = serde_json::from_str::<Value>(&l) else { continue };
            let gone = v["type"] == "host_exit";
            let m = if gone { Msg::Gone(v["error"].as_str().or(v["stderr"].as_str()).unwrap_or("").to_owned()) } else { Msg::Line(v, next) };
            if tx.send(m).is_err() || gone {
                return wake();
            }
        }
        if any {
            wake();
        } else if dead {
            // Killed from outside, or the computer was restarted.
            let _ = tx.send(Msg::Gone(String::new()));
            return wake();
        }
        if looked.elapsed() > Duration::from_secs(1) && started.elapsed() > Duration::from_secs(5) {
            looked = Instant::now();
            dead = !is_alive(dir); // (reads once more before it's believed)
        }
        std::thread::sleep(TICK);
    }
}

/// Where a vault's runs are.
pub fn runs_dir(vault: &Path) -> PathBuf {
    vault.join(".workspace").join("runs")
}

/// A folder for a new run.
pub fn new_dir(vault: &Path) -> PathBuf {
    static N: AtomicU64 = AtomicU64::new(0);
    let now = web_time::SystemTime::now().duration_since(web_time::UNIX_EPOCH).map_or(0, |d| d.as_millis());
    runs_dir(vault).join(format!("{now}-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)))
}

fn make_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    // What's in here is only for this computer, and only while it runs.
    if let Some(ignore) = dir.parent().map(|p| p.join(".gitignore")).filter(|p| !p.exists()) {
        std::fs::write(ignore, "*\n")?;
    }
    Ok(())
}

/// Replace a run's saved state in one go.
pub fn save_state(dir: &Path, state: &impl Serialize) -> std::io::Result<()> {
    make_dir(dir)?;
    let new = dir.join("state.new");
    std::fs::write(&new, serde_json::to_vec(state)?)?;
    std::fs::rename(new, dir.join("state.json"))
}

/// The runs a vault has, with their saved states.
pub fn saved<T: for<'a> Deserialize<'a>>(vault: &Path) -> Vec<(PathBuf, T)> {
    let Ok(dirs) = std::fs::read_dir(runs_dir(vault)) else { return Vec::new() };
    let mut dirs: Vec<PathBuf> = dirs.flatten().map(|d| d.path()).collect();
    dirs.sort(); // oldest first
    dirs.into_iter().filter_map(|d| Some((d.clone(), load_state(&d)?))).collect()
}

pub fn load_state<T: for<'a> Deserialize<'a>>(dir: &Path) -> Option<T> {
    serde_json::from_slice(&std::fs::read(dir.join("state.json")).ok()?).ok()
}

/// A run is over: nothing of it is needed again.
pub fn retire(dir: &Path) {
    let _ = std::fs::remove_file(dir.join("state.json"));
    clean(dir);
}

/// Tidy up what earlier runs couldn't (their host was still finishing).
pub fn sweep(vault: &Path) {
    for d in std::fs::read_dir(runs_dir(vault)).into_iter().flatten().flatten() {
        let old = d.metadata().and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|e| e > Duration::from_secs(60)));
        if old && !d.path().join("state.json").exists() && d.path().join("owner").exists() && claim(&d.path()).is_some() {
            clean(&d.path());
        }
    }
}

fn clean(dir: &Path) {
    // Only ever a run's own folder.
    if dir.parent().and_then(Path::file_name).is_some_and(|n| n == "runs") && !is_alive(dir) {
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// The command that starts a host.
fn command(dir: &Path) -> Result<Command, String> {
    let exe = crate::update::running_exe().ok_or("Couldn't find the app's own program file.")?;
    let mut c = crate::claude::quiet(exe);
    #[cfg(not(test))]
    c.arg(FLAG).arg(dir);
    // The tests' executable has no `main` of ours; this runs `host_entry` below.
    #[cfg(test)]
    c.args(["host::tests::host_entry", "--exact", "--ignored", "--nocapture"]).env("WORKSPACE_HOST_DIR", dir);
    Ok(c)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Not a test: the host process of the other tests.
    #[test]
    #[ignore = "started by other tests"]
    fn host_entry() {
        if let Some(d) = std::env::var_os("WORKSPACE_HOST_DIR") {
            run(Path::new(&d));
        }
    }

    #[test]
    fn a_tail_reads_whole_lines_and_can_go_on_later() {
        let p = std::env::temp_dir().join(format!("workspace-tail-{}", std::process::id()));
        std::fs::write(&p, "one\ntw").unwrap();
        let mut t = Tail::new(p.clone(), 0);
        assert_eq!(t.read(), [("one".to_owned(), 4)]);
        append(&p).unwrap().write_all(b"o\nthree\n").unwrap();
        assert_eq!(t.read(), [("two".to_owned(), 8), ("three".to_owned(), 14)]);
        assert_eq!(Tail::new(p.clone(), 8).read(), [("three".to_owned(), 14)]);
        let _ = std::fs::remove_file(p);
    }

    #[test]
    fn only_ended_runs_are_cleaned_up() {
        let vault = std::env::temp_dir().join(format!("workspace-runs-{}", std::process::id()));
        let dir = new_dir(&vault);
        save_state(&dir, &json!({"n": 1})).unwrap();
        assert_eq!(saved::<Value>(&vault), [(dir.clone(), json!({"n": 1}))]);
        let held = lock(&dir.join("alive")).unwrap();
        clean(&dir);
        assert!(dir.exists(), "its host is at work");
        drop(held);
        clean(&dir);
        assert!(!dir.exists());
        let notes = vault.join("notes");
        std::fs::create_dir_all(&notes).unwrap();
        clean(&notes);
        assert!(notes.exists(), "not a run");
        let _ = std::fs::remove_dir_all(vault);
    }
}
