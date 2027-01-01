//! Claude at work on tasks. A run starts Claude Code (the `claude` command) in the
//! project folder, or in its own git worktree, and its progress streams into the app.
//! Its log is kept as a note in the vault (`_claude/<title>.md`), and every run can
//! read what the others are doing in a shared file, so tasks running side by side can
//! keep out of each other's way.

use std::collections::{BTreeSet, HashMap};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui;
use serde_json::{Value, json};

use crate::notes::NoteText;

/// Vault folder for task logs.
pub const TASK_DIR: &str = "_claude";
/// What every task is doing, for the other tasks to read. Under the vault's hidden
/// app folder, so it's never committed or shown in the file tree.
const SHARED_DIR: &str = ".workspace/claude";

pub fn is_task_path(path: &str) -> bool {
    path.starts_with("_claude/") && path.ends_with(".md")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Draft,
    /// Making its own copy of the project.
    Preparing,
    /// Waiting for another task in the same folder to finish.
    Queued,
    Running,
    /// Stopped because it wants to do something it isn't allowed to.
    NeedsYou,
    Done,
    Failed,
    Stopped,
}

impl Status {
    pub fn label(self) -> &'static str {
        match self {
            Status::Draft => "Draft",
            Status::Preparing => "Making a copy",
            Status::Queued => "Waiting",
            Status::Running => "Running",
            Status::NeedsYou => "Needs you",
            Status::Done => "Done",
            Status::Failed => "Failed",
            Status::Stopped => "Stopped",
        }
    }
    fn key(self) -> &'static str {
        match self {
            Status::Draft => "draft",
            Status::Preparing => "preparing",
            Status::Queued => "queued",
            Status::Running => "running",
            Status::NeedsYou => "needs-you",
            Status::Done => "done",
            Status::Failed => "failed",
            Status::Stopped => "stopped",
        }
    }
    fn parse(s: &str) -> Self {
        match s {
            "draft" => Status::Draft,
            "needs-you" => Status::NeedsYou,
            "done" => Status::Done,
            "failed" => Status::Failed,
            // A task that was busy when the app closed isn't any more.
            _ => Status::Stopped,
        }
    }
    pub fn color(self) -> egui::Color32 {
        use egui::Color32 as C;
        match self {
            Status::Draft | Status::Stopped => C::from_gray(170),
            Status::Preparing | Status::Queued => C::from_rgb(150, 170, 210),
            Status::Running => C::from_rgb(185, 163, 255),
            Status::NeedsYou => C::from_rgb(240, 190, 90),
            Status::Done => C::from_rgb(110, 205, 140),
            Status::Failed => C::from_rgb(240, 120, 110),
        }
    }
    pub fn is_busy(self) -> bool {
        matches!(self, Status::Preparing | Status::Queued | Status::Running)
    }
}

/// One thing Claude did: a verb and what it did it to ("Edit", "Assets/Foo.cs").
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Step {
    pub verb: String,
    pub arg: String,
}

impl Step {
    fn new(verb: &str, arg: impl Into<String>) -> Self {
        Self { verb: verb.to_owned(), arg: one_line(&arg.into(), 140) }
    }
    fn markdown(&self) -> String {
        if self.arg.is_empty() {
            self.verb.clone()
        } else if self.verb == "Say" {
            format!("*{}*", self.arg)
        } else {
            format!("{} `{}`", self.verb, self.arg.replace('`', "'"))
        }
    }
}

/// A prompt (or a reply) and what Claude did with it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Round {
    pub prompt: String,
    pub steps: Vec<Step>,
    pub result: Option<String>,
}

/// Something Claude wanted to do but wasn't allowed to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Denied {
    pub tool: String,
    pub detail: String,
}

impl Denied {
    /// The `--allowedTools` rule that allows exactly this.
    fn rule(&self) -> String {
        if self.tool == "Bash" && !self.detail.is_empty() { format!("Bash({})", self.detail) } else { self.tool.clone() }
    }
}

/// The task's own copy of the project: a git worktree on its own branch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkCopy {
    pub path: PathBuf,
    pub branch: String,
    /// The commit it started from (your project as it was, uncommitted changes included).
    pub base: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    Project,
    OwnCopy,
}

struct Proc {
    child: Child,
    rx: Receiver<Msg>,
    stderr: Arc<Mutex<String>>,
    got_result: bool,
}

enum Msg {
    Line(Value),
    Eof,
}

pub struct Task {
    pub path: String,
    pub title: String,
    pub status: Status,
    /// The project folder (a git repo's top folder, else the vault's).
    pub project: PathBuf,
    pub place: Place,
    /// Start only when no other task is busy in the same folder.
    pub wait: bool,
    pub copy: Option<WorkCopy>,
    pub session: Option<String>,
    pub rounds: Vec<Round>,
    /// The prompt (or reply) being typed.
    pub draft: String,
    pub changed: BTreeSet<String>,
    pub denied: Vec<Denied>,
    pub allowed: Vec<String>,
    pub error: Option<String>,
    /// What was sent along with the prompt, in a few words.
    pub context_note: String,
    /// Where it may record before-and-afters, outside the folder it works in.
    pub results: Option<PathBuf>,
    pub created: String,
    started: Option<Instant>,
    pub seconds: u64,
    /// The message waiting to be sent (while queued or preparing a copy).
    pending: Option<String>,
    queue_no: u64,
    proc: Option<Proc>,
    dirty: bool,
    saved_at: Option<Instant>,
    version: u64,
}

impl Task {
    fn new(path: String, project: PathBuf, created: String) -> Self {
        Self {
            path,
            title: "Claude task".into(),
            status: Status::Draft,
            project,
            place: Place::Project,
            wait: true,
            copy: None,
            session: None,
            rounds: Vec::new(),
            draft: String::new(),
            changed: BTreeSet::new(),
            denied: Vec::new(),
            allowed: Vec::new(),
            error: None,
            context_note: String::new(),
            results: None,
            created,
            started: None,
            seconds: 0,
            pending: None,
            queue_no: 0,
            proc: None,
            dirty: true,
            saved_at: None,
            version: 0,
        }
    }

    /// Where Claude works: its own copy, or the project.
    pub fn folder(&self) -> &Path {
        self.copy.as_ref().map_or(&self.project, |c| &c.path)
    }

    pub fn elapsed(&self) -> u64 {
        self.seconds + self.started.map_or(0, |s| s.elapsed().as_secs())
    }

    fn touch(&mut self) {
        self.dirty = true;
        self.version += 1;
    }

    fn set_status(&mut self, s: Status) {
        if s == Status::Running && self.started.is_none() {
            self.started = Some(Instant::now());
        } else if s != Status::Running
            && let Some(t) = self.started.take()
        {
            self.seconds += t.elapsed().as_secs();
        }
        self.status = s;
        self.touch();
    }

    fn step(&mut self, s: Step) {
        if let Some(r) = self.rounds.last_mut() {
            r.steps.push(s);
        }
        self.touch();
    }

    fn rel(&self, p: &str) -> String {
        let p = p.replace('\\', "/");
        let base = self.folder().to_string_lossy().replace('\\', "/");
        let base = base.trim_end_matches('/');
        match p.get(..base.len()) {
            Some(head) if head.eq_ignore_ascii_case(base) && p[base.len()..].starts_with('/') => p[base.len() + 1..].to_owned(),
            _ => p,
        }
    }

    /// One line of Claude Code's `stream-json` output.
    fn handle(&mut self, v: &Value) {
        match v["type"].as_str() {
            Some("system") => {
                if let Some(id) = v["session_id"].as_str() {
                    self.session = Some(id.to_owned());
                }
            }
            Some("assistant") => {
                for c in v["message"]["content"].as_array().into_iter().flatten() {
                    match c["type"].as_str() {
                        Some("text") => {
                            let t = c["text"].as_str().unwrap_or("").trim();
                            if !t.is_empty() {
                                self.step(Step::new("Say", t));
                            }
                        }
                        Some("tool_use") => {
                            let s = self.describe_tool(c["name"].as_str().unwrap_or("?"), &c["input"]);
                            self.step(s);
                        }
                        _ => {}
                    }
                }
            }
            Some("result") => {
                if let Some(p) = self.proc.as_mut() {
                    p.got_result = true;
                }
                if let Some(id) = v["session_id"].as_str() {
                    self.session = Some(id.to_owned());
                }
                let text = v["result"].as_str().unwrap_or("").trim().to_owned();
                // The last "Say" step is usually the same text as the result.
                if let Some(r) = self.rounds.last_mut() {
                    if r.steps.last().is_some_and(|s| s.verb == "Say" && text.starts_with(s.arg.trim_end_matches('…'))) {
                        r.steps.pop();
                    }
                    r.result = Some(text.clone());
                }
                self.denied = v["permission_denials"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|d| {
                        let tool = d["tool_name"].as_str().unwrap_or("?").to_owned();
                        let input = &d["tool_input"];
                        let detail = input["command"]
                            .as_str()
                            .or(input["file_path"].as_str())
                            .or(input["url"].as_str())
                            .unwrap_or("")
                            .to_owned();
                        Denied { tool, detail }
                    })
                    .collect();
                self.denied.dedup();
                let failed = v["is_error"].as_bool().unwrap_or(false);
                if failed {
                    self.error = Some(if text.is_empty() { "Claude Code reported an error.".into() } else { text });
                }
                self.set_status(if !self.denied.is_empty() {
                    Status::NeedsYou
                } else if failed {
                    Status::Failed
                } else {
                    Status::Done
                });
            }
            _ => {}
        }
    }

    fn describe_tool(&mut self, name: &str, input: &Value) -> Step {
        let s = |k: &str| input[k].as_str().unwrap_or("").to_owned();
        match name {
            "Read" => Step::new("Read", self.rel(&s("file_path"))),
            "Edit" | "MultiEdit" | "Write" | "NotebookEdit" => {
                let key = if name == "NotebookEdit" { "notebook_path" } else { "file_path" };
                let f = self.rel(&s(key));
                if !f.is_empty() {
                    self.changed.insert(f.clone());
                }
                Step::new(if name == "Write" { "Write" } else { "Edit" }, f)
            }
            "Grep" => Step::new("Search", format!("\"{}\"", s("pattern"))),
            "Glob" => Step::new("Find", s("pattern")),
            "Bash" => Step::new("Run", s("command")),
            "WebFetch" => Step::new("Fetch", s("url")),
            "WebSearch" => Step::new("Search the web", s("query")),
            "TodoWrite" => Step::new("Update its plan", ""),
            "Task" | "Agent" => Step::new("Start a helper", s("description")),
            other => Step::new(other, ""),
        }
    }

    /// What the card on the board shows: status, prompt, the latest steps, the result.
    fn card_markdown(&self) -> String {
        let mut out = format!("**{}**", self.status.label());
        let secs = self.elapsed();
        if secs > 0 {
            out += &format!(" · {}:{:02}", secs / 60, secs % 60);
        }
        if self.copy.is_some() {
            out += " · *own copy*";
        }
        out += "\n\n";
        let Some(r) = self.rounds.last() else {
            out += "*Not started.*";
            return out;
        };
        out += &format!("> {}\n\n", one_line(&r.prompt, 160));
        const SHOWN: usize = 8;
        if r.steps.len() > SHOWN {
            out += &format!("*…{} earlier steps*\n", r.steps.len() - SHOWN);
        }
        for s in r.steps.iter().skip(r.steps.len().saturating_sub(SHOWN)) {
            out += &format!("- {}\n", s.markdown());
        }
        match self.status {
            Status::Queued => out += "\n*Waiting for the other task in this folder to finish.*\n",
            Status::Preparing => out += "\n*Making its own copy of the project…*\n",
            Status::NeedsYou => {
                out += "\n**Wants to:**\n";
                for d in &self.denied {
                    out += &format!("- {} `{}`\n", d.tool, d.detail.replace('`', "'"));
                }
                out += "\n*Allow it in the panel on the right.*\n";
            }
            _ => {}
        }
        if let Some(e) = &self.error {
            out += &format!("\n**Problem:** {e}\n");
        }
        if let Some(res) = r.result.as_deref().filter(|_| !self.status.is_busy()) {
            out += &format!("\n{}\n", clip(res, 700));
        }
        if !self.changed.is_empty() && !self.status.is_busy() {
            let files: Vec<String> = self.changed.iter().map(|f| format!("`{}`", board_core::storage::file_name(f))).collect();
            out += &format!("\n**Changed:** {}\n", files.join(", "));
        }
        out
    }

    /// The log note, readable in Obsidian too. Read back by [`Task::from_note`].
    pub fn note_markdown(&self) -> String {
        let mut out = String::from("---\nclaude-task: true\n");
        out += &format!("status: {}\n", self.status.key());
        if let Some(s) = &self.session {
            out += &format!("session: {s}\n");
        }
        out += &format!("project: {}\n", self.project.display());
        if let Some(c) = &self.copy {
            out += &format!("copy: {}\nbranch: {}\nbase: {}\n", c.path.display(), c.branch, c.base);
        }
        if !self.allowed.is_empty() {
            out += &format!("allowed: {}\n", serde_json::to_string(&self.allowed).unwrap_or_default());
        }
        if let Some(r) = &self.results {
            out += &format!("results: {}\n", r.display());
        }
        out += &format!("seconds: {}\ncreated: {}\n---\n# {}\n", self.elapsed(), self.created, self.title);
        for (i, r) in self.rounds.iter().enumerate() {
            out += &format!("\n## {}\n{}\n", if i == 0 { "Prompt" } else { "Reply" }, keep_sections(r.prompt.trim()));
            if !r.steps.is_empty() {
                out += "\n## Steps\n";
                for s in &r.steps {
                    out += &format!("- {}\n", s.markdown());
                }
            }
            if let Some(res) = &r.result {
                out += &format!("\n## Result\n{}\n", keep_sections(res.trim()));
            }
        }
        if !self.changed.is_empty() {
            out += "\n## Changed files\n";
            for f in &self.changed {
                out += &format!("- `{f}`\n");
            }
        }
        out
    }

    pub fn from_note(path: &str, text: &str, project: PathBuf) -> Option<Self> {
        let rest = text.strip_prefix("---\n").or_else(|| text.strip_prefix("---\r\n"))?;
        let end = rest.find("\n---")?;
        let mut t = Task::new(path.to_owned(), project, String::new());
        let mut copy = (None, None, None);
        for line in rest[..end].lines() {
            let Some((k, v)) = line.split_once(':') else { continue };
            let v = v.trim().to_owned();
            match k.trim() {
                "status" => t.status = Status::parse(&v),
                "session" => t.session = Some(v),
                "project" => t.project = PathBuf::from(v),
                "copy" => copy.0 = Some(PathBuf::from(v)),
                "branch" => copy.1 = Some(v),
                "base" => copy.2 = Some(v),
                "allowed" => t.allowed = serde_json::from_str(&v).unwrap_or_default(),
                "seconds" => t.seconds = v.parse().unwrap_or(0),
                "created" => t.created = v,
                "results" => t.results = Some(PathBuf::from(v)),
                _ => {}
            }
        }
        if !text.contains("claude-task: true") {
            return None;
        }
        if let (Some(path), Some(branch), Some(base)) = copy {
            t.copy = Some(WorkCopy { path, branch, base });
        }
        let body = &rest[end + 4..];
        let mut section = "";
        let mut buf = String::new();
        let flush = |t: &mut Task, section: &str, buf: &mut String| {
            let text = buf.trim().to_owned();
            buf.clear();
            match section {
                "Prompt" | "Reply" => t.rounds.push(Round { prompt: text, ..Default::default() }),
                "Result" => {
                    if let Some(r) = t.rounds.last_mut() {
                        r.result = Some(text);
                    }
                }
                "Steps" => {
                    for l in text.lines() {
                        let l = l.trim_start_matches("- ").trim();
                        let step = match l.split_once(" `") {
                            Some((verb, arg)) => Step::new(verb, arg.trim_end_matches('`')),
                            None if l.starts_with('*') => Step::new("Say", l.trim_matches('*')),
                            None => Step::new(l, ""),
                        };
                        if let Some(r) = t.rounds.last_mut() {
                            r.steps.push(step);
                        }
                    }
                }
                "Changed files" => {
                    for l in text.lines() {
                        let f = l.trim_start_matches("- ").trim().trim_matches('`');
                        if !f.is_empty() {
                            t.changed.insert(f.to_owned());
                        }
                    }
                }
                _ => {}
            }
        };
        for line in body.lines() {
            // Prompts and answers have headings of their own; only these are ours.
            if section.is_empty()
                && let Some(title) = line.strip_prefix("# ")
            {
                t.title = title.trim().to_owned();
            } else if let Some(name) = line.strip_prefix("## ").and_then(|h| SECTIONS.iter().find(|s| **s == h.trim())) {
                flush(&mut t, section, &mut buf);
                section = name;
            } else {
                buf.push_str(line);
                buf.push('\n');
            }
        }
        flush(&mut t, section, &mut buf);
        t.dirty = false;
        Some(t)
    }
}

/// The headings of a log note.
const SECTIONS: [&str; 5] = ["Prompt", "Reply", "Steps", "Result", "Changed files"];

/// Text for a log note, with any heading that would pass for one of the note's own
/// made one level smaller.
fn keep_sections(text: &str) -> String {
    let ours = |l: &str| l.strip_prefix("## ").is_some_and(|h| SECTIONS.contains(&h.trim()));
    text.lines().map(|l| if ours(l) { format!("#{l}") } else { l.to_owned() }).collect::<Vec<_>>().join("\n")
}

/// Everything needed to start the `claude` command.
#[derive(Clone, Debug)]
struct Launcher {
    program: PathBuf,
}

/// Finds Claude Code: `WORKSPACE_CLAUDE`, then `PATH`, then the usual install folders.
fn find_claude() -> Option<Launcher> {
    if let Ok(p) = std::env::var("WORKSPACE_CLAUDE") {
        return Some(Launcher { program: PathBuf::from(p) });
    }
    let names: &[&str] = if cfg!(windows) { &["claude.exe", "claude.cmd", "claude.bat"] } else { &["claude"] };
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default();
    if let Some(home) = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }) {
        dirs.push(PathBuf::from(&home).join(".local").join("bin"));
        dirs.push(PathBuf::from(&home).join(".claude").join("local"));
    }
    if let Some(appdata) = std::env::var_os("APPDATA") {
        dirs.push(PathBuf::from(appdata).join("npm"));
    }
    dirs.iter().flat_map(|d| names.iter().map(move |n| d.join(n))).find(|p| p.is_file()).map(|program| Launcher { program })
}

pub const INSTALL_HINT: &str = "Claude Code isn't installed. Install it (for example `npm install -g @anthropic-ai/claude-code`), run `claude` once in a terminal to sign in, then press Run again.";

/// A command that doesn't flash a console window on Windows.
pub fn quiet(program: impl AsRef<std::ffi::OsStr>) -> Command {
    #[allow(unused_mut)]
    let mut c = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    c
}

pub fn git(dir: &Path, args: &[&str], input: Option<&[u8]>) -> Result<String, String> {
    let mut c = quiet("git");
    c.arg("-C").arg(dir).args(args).stdout(Stdio::piped()).stderr(Stdio::piped());
    c.stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() });
    let mut child = c.spawn().map_err(|e| format!("couldn't run git: {e}"))?;
    if let (Some(data), Some(mut stdin)) = (input, child.stdin.take()) {
        stdin.write_all(data).map_err(|e| e.to_string())?;
    }
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_owned())
    }
}

fn git_bytes(dir: &Path, args: &[&str]) -> Result<Vec<u8>, String> {
    let out = quiet("git").arg("-C").arg(dir).args(args).output().map_err(|e| format!("couldn't run git: {e}"))?;
    if out.status.success() { Ok(out.stdout) } else { Err(String::from_utf8_lossy(&out.stderr).trim().to_owned()) }
}

/// The folder a task works in: the git repo around the vault, else the vault itself.
pub fn project_folder(vault_root: &Path) -> PathBuf {
    let mut dir = Some(vault_root);
    while let Some(d) = dir {
        if d.join(".git").exists() {
            return d.to_path_buf();
        }
        dir = d.parent();
    }
    vault_root.to_path_buf()
}

/// Make a worktree of `project` holding the project as it is now (uncommitted
/// changes to tracked files included), on a new branch `claude/<slug>`.
fn make_copy(project: &Path, slug: &str) -> Result<WorkCopy, String> {
    git(project, &["rev-parse", "--show-toplevel"], None).map_err(|_| "Only a git repository can have its own copy.".to_owned())?;
    // `stash create` makes a commit of the working tree without touching it.
    let stash = git(project, &["stash", "create"], None)?;
    let base = if stash.is_empty() { git(project, &["rev-parse", "HEAD"], None)? } else { stash };
    let name = project.file_name().map_or("project".into(), |n| n.to_string_lossy().into_owned());
    let root = project.with_file_name(format!("{name}.claude"));
    let (mut path, mut branch, mut n) = (root.join(slug), format!("claude/{slug}"), 2);
    while path.exists() || git(project, &["rev-parse", "--verify", "--quiet", &format!("refs/heads/{branch}")], None).is_ok() {
        path = root.join(format!("{slug}-{n}"));
        branch = format!("claude/{slug}-{n}");
        n += 1;
    }
    let p = path.to_string_lossy().into_owned();
    git(project, &["worktree", "add", "-b", &branch, &p, &base], None)?;
    Ok(WorkCopy { path, branch, base })
}

/// Bring a copy's changes into the project as ordinary uncommitted changes.
fn apply_copy(project: &Path, copy: &WorkCopy) -> Result<usize, String> {
    git(&copy.path, &["add", "-A"], None)?;
    let diff = git_bytes(&copy.path, &["diff", "--cached", "--binary", &copy.base])?;
    if diff.is_empty() {
        return Ok(0);
    }
    let files = String::from_utf8_lossy(&diff).lines().filter(|l| l.starts_with("diff --git")).count();
    git(project, &["apply", "--whitespace=nowarn", "-"], Some(&diff)).map_err(|e| {
        format!("The changes don't apply cleanly, probably because those files changed in the project meanwhile. Nothing was changed. ({e})")
    })?;
    Ok(files)
}

fn remove_copy(project: &Path, copy: &WorkCopy) -> Result<(), String> {
    let p = copy.path.to_string_lossy().into_owned();
    git(project, &["worktree", "remove", "--force", &p], None)?;
    let _ = git(project, &["branch", "-D", &copy.branch], None);
    Ok(())
}

pub struct Tasks {
    tasks: HashMap<String, Task>,
    /// Card text for tasks this app is running, shown in place of the note.
    pub overlays: HashMap<String, NoteText>,
    ctx: egui::Context,
    vault_root: PathBuf,
    shared_version: u64,
    copies: Vec<(String, Receiver<Result<WorkCopy, String>>)>,
    queue_no: u64,
}

impl Tasks {
    pub fn new(ctx: egui::Context, vault_root: PathBuf) -> Self {
        Self {
            tasks: HashMap::new(),
            overlays: HashMap::new(),
            ctx,
            vault_root,
            shared_version: 0,
            copies: Vec::new(),
            queue_no: 0,
        }
    }

    pub fn egui_ctx(&self) -> &egui::Context {
        &self.ctx
    }

    pub fn project(&self) -> PathBuf {
        project_folder(&self.vault_root)
    }

    pub fn get(&self, path: &str) -> Option<&Task> {
        self.tasks.get(path)
    }

    pub fn get_mut(&mut self, path: &str) -> Option<&mut Task> {
        self.tasks.get_mut(path)
    }

    pub fn any_busy(&self) -> bool {
        self.tasks.values().any(|t| t.status.is_busy())
    }

    /// Other busy tasks working directly in `folder`.
    pub fn busy_in(&self, folder: &Path, except: &str) -> Vec<String> {
        self.tasks
            .values()
            .filter(|t| t.path != except && t.status.is_busy() && t.copy.is_none() && t.place == Place::Project && t.folder() == folder)
            .map(|t| t.title.clone())
            .collect()
    }

    /// Whether a task is running right in `folder` (not in a copy).
    fn running_in(&self, folder: &Path) -> bool {
        self.tasks.values().any(|t| t.status == Status::Running && t.copy.is_none() && t.project == folder)
    }

    pub fn create(&mut self, path: &str, created: String) {
        let t = Task::new(path.to_owned(), self.project(), created);
        self.tasks.insert(path.to_owned(), t);
        self.refresh_overlay(path);
    }

    /// Pick up a task from its note (after a restart). True if it is one.
    pub fn load(&mut self, path: &str, text: &str) -> bool {
        if self.tasks.contains_key(path) {
            return true;
        }
        match Task::from_note(path, text, self.project()) {
            Some(t) => {
                self.tasks.insert(path.to_owned(), t);
                true
            }
            None => false,
        }
    }

    pub fn rename(&mut self, from: &str, to: &str) {
        if let Some(mut t) = self.tasks.remove(from) {
            t.path = to.to_owned();
            t.touch();
            self.tasks.insert(to.to_owned(), t);
            self.overlays.remove(from);
            self.refresh_overlay(to);
        }
    }

    pub fn forget(&mut self, path: &str) {
        if let Some(mut t) = self.tasks.remove(path) {
            kill(&mut t);
        }
        self.overlays.remove(path);
    }

    fn shared_dir(&self) -> PathBuf {
        SHARED_DIR.split('/').fold(self.vault_root.clone(), |p, part| p.join(part))
    }

    fn shared_file(&self) -> PathBuf {
        self.shared_dir().join("tasks.md")
    }

    /// The first message of a task: where it is, its context, the others, the prompt.
    fn first_message(&self, t: &Task, context: &str, prompt: &str) -> String {
        let mut m = format!(
            "You're working on a task from the user's notes app. The notes are an Obsidian vault at {}.\n\n",
            self.vault_root.display()
        );
        m += context;
        m += &format!(
            "\n\nOther Claude tasks may be working on this project at the same time. What each one is doing and which files it has changed so far is kept up to date in {}. Read it before you start editing, and again if a build or test fails. Don't edit files another task is changing unless you must, and never \"fix\" errors in files another task is in the middle of editing: say so in your answer instead.\n",
            self.shared_file().display()
        );
        if let Some(c) = &t.copy {
            m += &format!(
                "\nYou're working in your own copy of the project (a git worktree at {}). The user brings your changes into the real project when they accept them, so don't commit or switch branches.\n",
                c.path.display()
            );
        }
        if let Some(r) = &t.results {
            m += &crate::results::instructions(&r.join("results.md").display().to_string());
        }
        m += &format!(
            "\nThe app keeps your log in {TASK_DIR}/ and the tasks themselves in {}/ in the vault; don't edit those notes.\n\nThe task:\n{prompt}",
            crate::tasks::DIR
        );
        m
    }

    /// Start on a prompt. `context` is what the task refers to.
    pub fn run(&mut self, path: &str, title: &str, prompt: &str, context: &str, context_note: String) {
        let Some(t) = self.tasks.get(path) else { return };
        let prompt = prompt.trim().to_owned();
        if prompt.is_empty() {
            return;
        }
        let msg = self.first_message(t, context, &prompt);
        let t = self.tasks.get_mut(path).expect("checked");
        t.title = title.to_owned();
        t.rounds.push(Round { prompt, ..Default::default() });
        t.draft.clear();
        t.context_note = context_note;
        t.error = None;
        t.pending = Some(msg);
        self.schedule(path);
    }

    /// A follow-up in the same conversation. `context` describes the board items
    /// the reply refers to (may be empty).
    pub fn reply(&mut self, path: &str, context: &str) {
        let Some(t) = self.tasks.get_mut(path) else { return };
        let text = t.draft.trim().to_owned();
        if text.is_empty() || t.status.is_busy() {
            return;
        }
        t.rounds.push(Round { prompt: text.clone(), ..Default::default() });
        t.draft.clear();
        t.error = None;
        t.denied.clear();
        t.pending = Some(if context.is_empty() { text } else { format!("{text}\n\n{context}") });
        self.schedule(path);
    }

    /// Allow what it asked for, and let it carry on.
    pub fn allow(&mut self, path: &str) {
        let Some(t) = self.tasks.get_mut(path) else { return };
        let what: Vec<String> = t.denied.iter().map(|d| format!("{} {}", d.tool, d.detail)).collect();
        for d in std::mem::take(&mut t.denied) {
            let rule = d.rule();
            if !t.allowed.contains(&rule) {
                t.allowed.push(rule);
            }
        }
        t.pending = Some(format!("You now have permission for: {}. Carry on where you left off.", what.join("; ")));
        // Same round: it carries on with the same request.
        if let Some(r) = t.rounds.last_mut() {
            r.result = None;
            r.steps.push(Step::new("You allowed", what.join("; ")));
        }
        self.schedule(path);
    }

    pub fn deny(&mut self, path: &str) {
        if let Some(t) = self.tasks.get_mut(path) {
            t.denied.clear();
            t.set_status(Status::Done);
        }
        self.refresh_overlay(path);
    }

    pub fn stop(&mut self, path: &str) {
        if let Some(t) = self.tasks.get_mut(path) {
            kill(t);
            t.pending = None;
            t.set_status(Status::Stopped);
        }
        self.refresh_overlay(path);
    }

    pub fn apply(&mut self, path: &str) -> Result<String, String> {
        let t = self.tasks.get_mut(path).ok_or("No such task")?;
        let copy = t.copy.clone().ok_or("This task has no copy")?;
        let n = apply_copy(&t.project, &copy)?;
        remove_copy(&t.project, &copy)?;
        t.copy = None;
        t.touch();
        self.refresh_overlay(path);
        Ok(format!("Applied {n} changed file{} to the project", if n == 1 { "" } else { "s" }))
    }

    pub fn discard(&mut self, path: &str) -> Result<(), String> {
        let t = self.tasks.get_mut(path).ok_or("No such task")?;
        let copy = t.copy.clone().ok_or("This task has no copy")?;
        remove_copy(&t.project, &copy)?;
        t.copy = None;
        t.changed.clear();
        t.touch();
        self.refresh_overlay(path);
        Ok(())
    }

    /// Start now, make its copy first, or wait for the folder to be free.
    fn schedule(&mut self, path: &str) {
        let t = self.tasks.get(path).expect("scheduled tasks exist");
        if t.place == Place::OwnCopy && t.copy.is_none() {
            let (tx, rx) = channel();
            let (project, slug, ctx) = (t.project.clone(), slug(&t.title), self.ctx.clone());
            std::thread::spawn(move || {
                let _ = tx.send(make_copy(&project, &slug));
                ctx.request_repaint();
            });
            self.copies.push((path.to_owned(), rx));
            self.tasks.get_mut(path).expect("exists").set_status(Status::Preparing);
        } else if t.wait && t.copy.is_none() && !self.busy_in(&t.project.clone(), path).is_empty() {
            self.queue_no += 1;
            let n = self.queue_no;
            let t = self.tasks.get_mut(path).expect("exists");
            t.queue_no = n;
            t.set_status(Status::Queued);
        } else {
            self.launch(path);
        }
        self.refresh_overlay(path);
    }

    fn launch(&mut self, path: &str) {
        let shared_dir = self.shared_dir();
        let Some(t) = self.tasks.get_mut(path) else { return };
        let Some(msg) = t.pending.take() else { return };
        let Some(launcher) = find_claude() else {
            t.error = Some(INSTALL_HINT.into());
            t.set_status(Status::Failed);
            return;
        };
        let _ = std::fs::create_dir_all(&shared_dir);
        let mut c = quiet(&launcher.program);
        c.current_dir(t.folder())
            .args(["-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose"])
            .args(["--permission-mode", "acceptEdits"])
            .arg("--add-dir")
            .arg(&shared_dir);
        if let Some(r) = &t.results {
            let _ = std::fs::create_dir_all(r);
            c.arg(r);
        }
        if let Some(s) = &t.session {
            c.args(["--resume", s]);
        }
        if !t.allowed.is_empty() {
            c.arg("--allowedTools").args(&t.allowed);
        }
        c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = match c.spawn() {
            Ok(c) => c,
            Err(e) => {
                t.error = Some(format!("Couldn't start Claude Code ({}): {e}", launcher.program.display()));
                t.set_status(Status::Failed);
                return;
            }
        };
        let line = json!({"type": "user", "message": {"role": "user", "content": [{"type": "text", "text": msg}]}});
        if let Some(mut stdin) = child.stdin.take() {
            // Closing stdin after the one message lets Claude Code finish when it's done.
            let _ = writeln!(stdin, "{line}");
        }
        let (tx, rx) = channel();
        spawn_reader(child.stdout.take(), tx, self.ctx.clone());
        let stderr = Arc::new(Mutex::new(String::new()));
        if let Some(err) = child.stderr.take() {
            let sink = stderr.clone();
            std::thread::spawn(move || {
                for l in BufReader::new(err).lines().map_while(Result::ok) {
                    let mut s = sink.lock().unwrap_or_else(|e| e.into_inner());
                    if s.len() < 8000 {
                        s.push_str(&l);
                        s.push('\n');
                    }
                }
            });
        }
        t.proc = Some(Proc { child, rx, stderr, got_result: false });
        t.set_status(Status::Running);
    }

    /// Take in what the running tasks said, start waiting ones whose turn it is,
    /// and keep the cards and the shared file current. Returns the notes to save.
    pub fn poll(&mut self) -> Vec<(String, String)> {
        // Copies that are ready.
        let mut ready = Vec::new();
        self.copies.retain(|(path, rx)| match rx.try_recv() {
            Ok(r) => {
                ready.push((path.clone(), r));
                false
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => true,
            Err(_) => false,
        });
        for (path, r) in ready {
            let Some(t) = self.tasks.get_mut(&path) else { continue };
            match r {
                Ok(copy) => {
                    // The first message said "the project"; tell it where it really is.
                    if let Some(m) = t.pending.as_mut() {
                        let note = format!(
                            "\n\nYou're working in your own copy of the project, a git worktree at {}. The user brings your changes into the real project when they accept them, so don't commit or switch branches.",
                            copy.path.display()
                        );
                        let at = m.rfind("\n\nThe task:\n").unwrap_or(m.len());
                        m.insert_str(at, &note);
                    }
                    t.copy = Some(copy);
                    self.launch(&path);
                }
                Err(e) => {
                    t.error = Some(format!("Couldn't make a copy: {e}"));
                    t.pending = None;
                    t.set_status(Status::Failed);
                }
            }
        }

        // Output of running tasks.
        let mut finished = Vec::new();
        for t in self.tasks.values_mut() {
            let Some(p) = t.proc.as_mut() else { continue };
            let mut lines = Vec::new();
            let mut eof = false;
            while let Ok(m) = p.rx.try_recv() {
                match m {
                    Msg::Line(v) => lines.push(v),
                    Msg::Eof => eof = true,
                }
            }
            for v in &lines {
                t.handle(v);
            }
            if eof {
                let mut p = t.proc.take().expect("checked");
                let _ = p.child.wait();
                if !p.got_result && t.status == Status::Running {
                    let err = p.stderr.lock().map(|s| s.trim().to_owned()).unwrap_or_default();
                    let tail: String = err.lines().rev().take(6).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join("\n");
                    t.error = Some(if tail.is_empty() { "Claude Code stopped without an answer.".into() } else { tail });
                    t.set_status(Status::Failed);
                }
                finished.push(t.path.clone());
            }
        }

        // Folders that just became free: start the next waiting task there.
        if !finished.is_empty() {
            let mut queued: Vec<(u64, String, PathBuf)> = self
                .tasks
                .values()
                .filter(|t| t.status == Status::Queued)
                .map(|t| (t.queue_no, t.path.clone(), t.project.clone()))
                .collect();
            queued.sort();
            for (_, path, folder) in queued {
                if !self.running_in(&folder) {
                    self.launch(&path); // one per folder: the next waits for this one
                }
            }
        }

        // Cards, notes and the shared file.
        let mut saves = Vec::new();
        let paths: Vec<String> = self.tasks.keys().cloned().collect();
        for path in paths {
            let t = &self.tasks[&path];
            if self.overlays.get(&path).is_none_or(|o| o.key != overlay_key(t)) {
                self.refresh_overlay(&path);
            }
            let t = self.tasks.get_mut(&path).expect("listed");
            let due = t.saved_at.is_none_or(|s| s.elapsed() > Duration::from_millis(800)) || !t.status.is_busy();
            if t.dirty && due && t.status != Status::Draft {
                t.dirty = false;
                t.saved_at = Some(Instant::now());
                saves.push((path.clone(), t.note_markdown()));
            }
        }
        let version: u64 = self.tasks.values().map(|t| t.version).sum::<u64>() + self.tasks.len() as u64;
        if version != self.shared_version {
            self.shared_version = version;
            self.write_shared();
        }
        saves
    }

    fn refresh_overlay(&mut self, path: &str) {
        if let Some(t) = self.tasks.get(path) {
            let mut n = NoteText::from_text(t.card_markdown());
            n.key = overlay_key(t);
            self.overlays.insert(path.to_owned(), n);
        }
    }

    fn write_shared(&self) {
        let mut out = String::from(
            "# Claude tasks\n\nKept up to date by the notes app: every task that is running, waiting or finished in this session, and the files each has changed.\n",
        );
        let mut list: Vec<&Task> = self.tasks.values().filter(|t| t.status != Status::Draft && !t.rounds.is_empty()).collect();
        list.sort_by_key(|t| (!t.status.is_busy(), t.title.clone()));
        if list.is_empty() {
            out += "\nNo tasks right now.\n";
        }
        for t in list {
            out += &format!("\n## {} ({})\n", t.title, t.status.label().to_lowercase());
            out += &format!("- Working in: {}\n", t.folder().display());
            if t.copy.is_some() {
                out += "- This is its own copy of the project; its changes aren't in the project yet.\n";
            }
            if let Some(r) = t.rounds.first() {
                out += &format!("- Task: {}\n", one_line(&r.prompt, 300));
            }
            if t.changed.is_empty() {
                out += "- Changed files: none yet\n";
            } else {
                let files: Vec<&str> = t.changed.iter().map(String::as_str).collect();
                out += &format!("- Changed files: {}\n", files.join(", "));
            }
        }
        let path = self.shared_file();
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(path, out);
    }
}

impl Drop for Tasks {
    fn drop(&mut self) {
        for t in self.tasks.values_mut() {
            kill(t);
        }
    }
}

fn overlay_key(t: &Task) -> u64 {
    crate::text_cache::key(("claude-card", &t.path, t.version, t.elapsed()))
}

/// Stop a task's process, and on Windows anything it started.
fn kill(t: &mut Task) {
    if let Some(mut p) = t.proc.take() {
        #[cfg(windows)]
        {
            let _ = quiet("taskkill").args(["/PID", &p.child.id().to_string(), "/T", "/F"]).output();
        }
        let _ = p.child.kill();
        let _ = p.child.wait();
    }
}

fn spawn_reader(out: Option<std::process::ChildStdout>, tx: Sender<Msg>, ctx: egui::Context) {
    let Some(out) = out else {
        let _ = tx.send(Msg::Eof);
        return;
    };
    std::thread::spawn(move || {
        for line in BufReader::new(out).lines().map_while(Result::ok) {
            if let Ok(v) = serde_json::from_str::<Value>(&line) {
                let _ = tx.send(Msg::Line(v));
                ctx.request_repaint();
            }
        }
        let _ = tx.send(Msg::Eof);
        ctx.request_repaint();
    });
}

fn one_line(s: &str, max: usize) -> String {
    let first = s.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
    let more = s.trim().lines().count() > 1;
    let mut out: String = first.chars().take(max).collect();
    if more || first.chars().count() > max {
        out.push('…');
    }
    out
}

fn clip(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_owned();
    }
    let mut out: String = s.chars().take(max).collect();
    out.push('…');
    out
}

/// What a reference in a prompt points at: one item, or a part of a board.
#[derive(Clone, Debug, PartialEq)]
pub enum RefTarget {
    /// The node's id in the `.canvas` file.
    Node(String),
    /// A rectangle in board coordinates: x, y, width, height.
    Area([f64; 4]),
}

/// A reference to something on a board, as the user pastes it into a prompt:
/// `[label](<path/to/board.canvas#node-id>)`, a markdown link, so the log note
/// shows it as a link that opens the board at that item.
#[derive(Clone, Debug, PartialEq)]
pub struct BoardRef {
    pub label: String,
    pub board: String,
    pub target: RefTarget,
}

impl BoardRef {
    pub fn to_link(&self) -> String {
        let label: String = self.label.chars().map(|c| if matches!(c, '[' | ']' | '\n' | '\r') { ' ' } else { c }).collect();
        let label = label.split_whitespace().collect::<Vec<_>>().join(" ");
        let target = match &self.target {
            RefTarget::Node(id) => id.clone(),
            RefTarget::Area([x, y, w, h]) => format!("area={x:.0},{y:.0},{w:.0},{h:.0}"),
        };
        format!("[{label}](<{}#{target}>)", self.board)
    }
}

/// The board references in a text, with where each one is (byte range).
pub fn find_refs(text: &str) -> Vec<(std::ops::Range<usize>, BoardRef)> {
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(mid) = text[from..].find("](<").map(|i| i + from) {
        from = mid + 3;
        let Some(open) = text[..mid].rfind('[') else { continue };
        let label = &text[open + 1..mid];
        if label.contains(']') || label.contains('\n') {
            continue;
        }
        let Some(close) = text[mid + 3..].find(">)").map(|i| i + mid + 3) else { continue };
        let dest = &text[mid + 3..close];
        let Some((board, target)) = dest.rsplit_once('#') else { continue };
        if !board.ends_with(".canvas") || dest.contains('\n') || target.is_empty() {
            continue;
        }
        let target = match target.strip_prefix("area=") {
            Some(nums) => {
                let v: Vec<f64> = nums.split(',').filter_map(|n| n.trim().parse().ok()).collect();
                let Ok(a) = <[f64; 4]>::try_from(v) else { continue };
                RefTarget::Area(a)
            }
            None => RefTarget::Node(target.to_owned()),
        };
        out.push((open..close + 2, BoardRef { label: label.to_owned(), board: board.to_owned(), target }));
        from = close + 2;
    }
    out
}

fn slug(title: &str) -> String {
    let s: String = title.to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    let s = s.split('-').filter(|p| !p.is_empty()).collect::<Vec<_>>().join("-");
    if s.is_empty() { "task".into() } else { s.chars().take(40).collect() }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task() -> Task {
        let mut t = Task::new("_claude/Roll charges.md".into(), PathBuf::from("E:/Game"), "2026-12-10 21:30".into());
        t.title = "Roll charges".into();
        t.rounds.push(Round { prompt: "Give the roll two charges".into(), ..Default::default() });
        t.status = Status::Running;
        t
    }

    #[test]
    fn stream_json_becomes_steps_and_a_result() {
        let mut t = task();
        let lines = [
            r#"{"type":"system","subtype":"init","session_id":"abc"}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","name":"Read","input":{"file_path":"E:\\Game\\Assets\\Roll.cs"}}]}}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","name":"Edit","input":{"file_path":"E:/Game/Assets/Roll.cs"}}]}}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","name":"Bash","input":{"command":"dotnet build"}}]}}"#,
            r#"{"type":"result","subtype":"success","is_error":false,"result":"Roll has two charges now.","session_id":"abc","permission_denials":[{"tool_name":"Bash","tool_use_id":"x","tool_input":{"command":"dotnet build"}}]}"#,
        ];
        for l in lines {
            t.handle(&serde_json::from_str(l).unwrap());
        }
        assert_eq!(t.session.as_deref(), Some("abc"));
        let steps: Vec<String> = t.rounds[0].steps.iter().map(Step::markdown).collect();
        assert_eq!(steps, ["Read `Assets/Roll.cs`", "Edit `Assets/Roll.cs`", "Run `dotnet build`"]);
        assert!(t.changed.contains("Assets/Roll.cs"));
        assert_eq!(t.status, Status::NeedsYou);
        assert_eq!(t.denied[0].rule(), "Bash(dotnet build)");
        assert_eq!(t.rounds[0].result.as_deref(), Some("Roll has two charges now."));
    }

    #[test]
    fn the_log_note_reads_back() {
        let mut t = task();
        t.session = Some("abc".into());
        t.rounds[0].steps = vec![Step::new("Read", "Assets/Roll.cs"), Step::new("Say", "Looking at the roll")];
        t.rounds[0].result = Some("Done it.".into());
        t.rounds.push(Round { prompt: "Also the HUD".into(), steps: vec![Step::new("Edit", "Hud.cs")], result: None });
        t.changed.insert("Assets/Roll.cs".into());
        t.allowed.push("Bash(dotnet build)".into());
        t.copy = Some(WorkCopy { path: "E:/Game.claude/roll".into(), branch: "claude/roll".into(), base: "abc123".into() });
        t.status = Status::Done;
        let note = t.note_markdown();
        let back = Task::from_note(&t.path, &note, PathBuf::from("x")).unwrap();
        assert_eq!(back.title, t.title);
        assert_eq!(back.session, t.session);
        assert_eq!(back.rounds, t.rounds);
        assert_eq!(back.changed, t.changed);
        assert_eq!(back.allowed, t.allowed);
        assert_eq!(back.copy, t.copy);
        assert_eq!(back.status, Status::Done);
        assert_eq!(back.project, PathBuf::from("E:/Game"));
        assert!(Task::from_note("a.md", "# Just a note", PathBuf::new()).is_none());
    }

    #[test]
    fn references_round_trip() {
        let a = BoardRef { label: "Heavies: [3 charges]\nmore".into(), board: "Design/Class Maps/Archer Map.canvas".into(), target: RefTarget::Node("abc123".into()) };
        let b = BoardRef { label: "what's on screen".into(), board: "Forest.canvas".into(), target: RefTarget::Area([-120.4, 30.0, 800.0, 600.0]) };
        let text = format!("Look at {} and {}, then [not a ref](https://x.y) and [[Note]].", a.to_link(), b.to_link());
        assert!(text.contains("[Heavies: 3 charges more](<Design/Class Maps/Archer Map.canvas#abc123>)"), "{text}");
        let found = find_refs(&text);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].1.board, a.board);
        assert_eq!(found[0].1.target, a.target);
        assert_eq!(found[1].1.target, RefTarget::Area([-120.0, 30.0, 800.0, 600.0]));
        assert_eq!(&text[found[1].0.clone()], b.to_link());
    }

    #[test]
    fn slugs_are_safe_names() {
        assert_eq!(slug("Fix the dash: it's too fast/slow"), "fix-the-dash-it-s-too-fast-slow");
        assert_eq!(slug("   "), "task");
    }

    #[test]
    fn headings_in_prompts_and_answers_survive() {
        let mut t = task();
        t.rounds[0].prompt = "Roll\n\n# Big\n## Goal\ntwo charges\n## Steps\n1. do it".into();
        t.rounds[0].result = Some("## Summary\nDone.\n\n## Notes\nNone".into());
        t.results = Some("E:/Game/Docs/_tasks/results/Roll".into());
        let back = Task::from_note(&t.path, &t.note_markdown(), PathBuf::new()).unwrap();
        assert_eq!(back.title, "Roll charges");
        assert_eq!(back.rounds.len(), 1);
        assert_eq!(back.rounds[0].prompt, "Roll\n\n# Big\n## Goal\ntwo charges\n### Steps\n1. do it");
        assert_eq!(back.rounds[0].result, t.rounds[0].result);
        assert_eq!(back.results, t.results);
    }
}

/// Runs real processes: the stand-in Claude in `test-data` (needs Python) and git.
/// `cargo test -p workspace claude_tasks_side_by_side -- --ignored`
#[cfg(test)]
mod process_tests {
    use super::*;

    fn wait_until(tasks: &mut Tasks, what: &str, mut done: impl FnMut(&Tasks) -> bool) {
        let start = Instant::now();
        while !done(tasks) {
            assert!(start.elapsed() < Duration::from_secs(60), "timed out waiting for {what}");
            tasks.poll();
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn run_git(dir: &Path, args: &[&str]) {
        git(dir, args, None).unwrap_or_else(|e| panic!("git {args:?}: {e}"));
    }

    #[test]
    #[ignore = "starts processes: needs git and Python"]
    fn claude_tasks_side_by_side() {
        let fake = Path::new(env!("CARGO_MANIFEST_DIR")).join("test-data").join(if cfg!(windows) { "fake_claude.cmd" } else { "fake_claude.sh" });
        // SAFETY: the only test that sets these, and it doesn't run threads that read them meanwhile.
        unsafe {
            std::env::set_var("WORKSPACE_CLAUDE", &fake);
        }
        let root = std::env::temp_dir().join(format!("workspace-claude-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let repo = root.join("game");
        let vault = repo.join("Docs");
        std::fs::create_dir_all(&vault).unwrap();
        std::fs::write(vault.join("Home.md"), "home\n").unwrap();
        run_git(&repo, &["init", "-q"]);
        run_git(&repo, &["add", "-A"]);
        run_git(&repo, &["-c", "user.name=t", "-c", "user.email=t@example.com", "commit", "-qm", "start"]);
        // An uncommitted change, which an own copy should start from.
        std::fs::write(vault.join("Home.md"), "home, edited\n").unwrap();

        let mut tasks = Tasks::new(egui::Context::default(), vault.clone());
        assert_eq!(tasks.project(), repo);
        for (name, place) in [("a", Place::Project), ("b", Place::Project), ("c", Place::OwnCopy)] {
            let path = format!("_claude/{name}.md");
            tasks.create(&path, "now".into());
            let t = tasks.get_mut(&path).unwrap();
            t.place = place;
            t.results = Some(vault.join("_tasks").join("results").join(name));
            let prompt = format!("Task {name}");
            tasks.run(&path, &prompt, &prompt, "(context)", String::new());
        }
        assert_eq!(tasks.get("_claude/a.md").unwrap().status, Status::Running);
        assert_eq!(tasks.get("_claude/b.md").unwrap().status, Status::Queued, "b waits for a");
        assert_eq!(tasks.get("_claude/c.md").unwrap().status, Status::Preparing, "c makes its own copy");

        // a asks to run a command; that frees the folder, so b starts.
        wait_until(&mut tasks, "a to ask", |t| t.get("_claude/a.md").unwrap().status == Status::NeedsYou);
        wait_until(&mut tasks, "b to start", |t| t.get("_claude/b.md").unwrap().status == Status::Running);
        let shared = std::fs::read_to_string(vault.join(".workspace").join("claude").join("tasks.md")).unwrap();
        assert!(shared.contains("## Task b (running)") && shared.contains("fake_output.txt"), "{shared}");

        // Allowing it resumes the same session with that command allowed.
        tasks.allow("_claude/a.md");
        wait_until(&mut tasks, "everything to finish", |t| {
            ["a", "b", "c"].iter().all(|n| !t.get(&format!("_claude/{n}.md")).unwrap().status.is_busy())
        });
        let a = tasks.get("_claude/a.md").unwrap();
        assert_eq!(a.status, Status::Done, "{:?}", a.error);
        assert_eq!(a.allowed, ["Bash(echo build)"]);
        assert_eq!(a.rounds.len(), 1);
        assert_eq!(a.rounds[0].result.as_deref(), Some("Built it. Everything passes."));

        // c worked in its own copy, which has the uncommitted edit; applying brings its change over.
        let c = tasks.get("_claude/c.md").unwrap();
        let copy = c.copy.clone().expect("c has a copy");
        assert_eq!(c.folder(), copy.path);
        assert_eq!(std::fs::read_to_string(copy.path.join("Docs").join("Home.md")).unwrap().replace("\r\n", "\n"), "home, edited\n");
        let before = std::fs::read_to_string(repo.join("fake_output.txt")).unwrap();
        assert_eq!(before.lines().count(), 3, "a (twice: before and after allowing) and b wrote here, c didn't");
        // c made the same new file in its copy, so applying is refused and changes nothing.
        let err = tasks.apply("_claude/c.md").unwrap_err();
        assert!(err.contains("don't apply cleanly"), "{err}");
        assert_eq!(std::fs::read_to_string(repo.join("fake_output.txt")).unwrap(), before);
        assert!(copy.path.exists(), "the copy is kept when applying fails");
        // Once the clash is gone, it applies, and the copy is removed.
        std::fs::remove_file(repo.join("fake_output.txt")).unwrap();
        tasks.apply("_claude/c.md").unwrap();
        let after = std::fs::read_to_string(repo.join("fake_output.txt")).unwrap();
        assert_eq!(after.lines().count(), 1, "{after}");
        assert!(after.contains("Task c"), "{after}");
        assert!(!copy.path.exists(), "the copy is removed after applying");
        assert_eq!(std::fs::read_to_string(vault.join("Home.md")).unwrap(), "home, edited\n", "the user's edit is untouched");

        drop(tasks);
        let _ = std::fs::remove_dir_all(&root);
    }
}
