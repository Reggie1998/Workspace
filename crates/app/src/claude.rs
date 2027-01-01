//! Claude at work on tasks. A run starts Claude Code (the `claude` command) in the
//! project folder, or in its own git worktree, and is a conversation from then on: what
//! it says and does streams into the app, messages can be sent while it works, it asks
//! before doing what it isn't allowed to, and it can use the app's own tools ([`tools`])
//! to make more tasks. All of it goes over the process's stdin and stdout, a JSON
//! message a line, the way Claude's own editor extensions do it. The process belongs to
//! a small host ([`crate::host`]), so it works on when the app closes.
//! Its log is kept as a note in the vault (`_claude/<title>.md`), and every run can
//! read what the others are doing in a shared file, so tasks running side by side can
//! keep out of each other's way.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant, SystemTime};

use eframe::egui;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::claude_info::{self, Catalog, Info, Mode, Setup};
use crate::host::{self, Msg, Run};
use crate::notes::NoteText;

/// Vault folder for task logs.
pub const TASK_DIR: &str = "_claude";
/// What every task is doing, for the other tasks to read. Under the vault's hidden
/// app folder, so it's never committed or shown in the file tree.
const SHARED_DIR: &str = ".workspace/claude";
/// What the app's own tools are called under, to Claude.
const SERVER: &str = "workspace";
/// A finished conversation's process is kept this long for a quick answer; after that
/// the next message starts it again where it left off.
const KEEP_IDLE: Duration = Duration::from_secs(300);
/// How much of a tool's output is kept to look at.
const MAX_DETAIL: usize = 6000;
/// How often a conversation is saved while Claude talks (what the user does is at once).
const SAVE_EVERY: Duration = Duration::from_secs(5);
/// What Claude says comes in many small pieces; drawing the window for each of them would
/// keep the graphics card busy.
const SHOW_EVERY: Duration = Duration::from_millis(120);

pub fn is_task_path(path: &str) -> bool {
    path.starts_with("_claude/") && path.ends_with(".md")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Status {
    Draft,
    /// Making its own copy of the project.
    Preparing,
    /// Waiting for the tasks it comes after to finish.
    Queued,
    Running,
    /// Waiting for the user: a permission, or an answer to a question.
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
        matches!(self, Status::Preparing | Status::Queued | Status::Running | Status::NeedsYou)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum StepState {
    #[default]
    Done,
    Running,
    Failed,
}

/// One thing Claude did: a verb and what it did it to ("Edit", "Assets/Foo.cs"), or
/// something it said ("Say" and all of the text).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Step {
    pub verb: String,
    pub arg: String,
    /// What it's for, in Claude's words ("Check the tests"). Commands come with this.
    pub about: String,
    /// What came of it: a command and its output, or a diff. Not kept in the log.
    pub detail: String,
    pub diff: bool,
    pub state: StepState,
    /// Claude's id for it, to find it again when its outcome arrives.
    id: String,
}

impl Step {
    fn new(verb: &str, arg: impl Into<String>) -> Self {
        Self { verb: verb.to_owned(), arg: one_line(&arg.into(), 140), ..Default::default() }
    }
    fn say(text: &str) -> Self {
        Self { verb: "Say".into(), arg: text.trim().to_owned(), ..Default::default() }
    }
    pub fn is_say(&self) -> bool {
        self.verb == "Say"
    }
    /// What it is, in plain words where Claude gave any.
    pub fn title(&self) -> String {
        match (self.about.is_empty(), self.arg.is_empty()) {
            (false, _) => self.about.clone(),
            (true, true) => self.verb.clone(),
            (true, false) => format!("{} {}", self.verb, self.arg),
        }
    }
    /// In a line.
    fn markdown(&self) -> String {
        if self.arg.is_empty() {
            self.verb.clone()
        } else if self.is_say() {
            format!("*{}*", one_line(&self.arg, 140).replace('*', ""))
        } else {
            let about = if self.about.is_empty() { String::new() } else { format!(" · {}", self.about) };
            format!("{} `{}`{about}", self.verb, self.arg.replace('`', "'"))
        }
    }
    /// For the log: what was said in full, indented below its bullet.
    fn log_markdown(&self) -> String {
        if !self.is_say() {
            return self.markdown();
        }
        let lines: Vec<String> = self.arg.lines().map(|l| format!("  {l}").trim_end().to_owned()).collect();
        format!("Say:\n{}", lines.join("\n"))
    }
}

/// The steps of a log, read back.
fn parse_steps(text: &str) -> Vec<Step> {
    let mut out: Vec<Step> = Vec::new();
    let mut saying = false;
    for line in text.lines() {
        let Some(l) = line.strip_prefix("- ") else {
            if saying && let Some(s) = out.last_mut() {
                s.arg.push_str(line.strip_prefix("  ").unwrap_or(line));
                s.arg.push('\n');
            }
            continue;
        };
        let l = l.trim();
        saying = l == "Say:";
        out.push(if saying {
            Step::say("")
        } else if let Some((verb, arg)) = l.split_once(" `") {
            let (arg, about) = arg.split_once("` · ").unwrap_or((arg.trim_end_matches('`'), ""));
            Step { about: about.to_owned(), ..Step::new(verb, arg) }
        } else if l.starts_with('*') {
            Step::say(l.trim_matches('*')) // as older logs have it
        } else {
            Step::new(l, "")
        });
    }
    for s in out.iter_mut().filter(|s| s.is_say()) {
        s.arg.truncate(s.arg.trim_end().len());
    }
    out
}

/// A message to Claude and what it did with it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Round {
    pub prompt: String,
    pub steps: Vec<Step>,
    pub result: Option<String>,
}

/// A question with answers to pick from, as Claude asks them.
#[derive(Clone, Debug, PartialEq)]
pub struct Question {
    pub text: String,
    /// (label, what it means)
    pub options: Vec<(String, String)>,
    pub many: bool,
}

/// A tool the way people say it: `mcp__blender__get_objects` is "Blender (get objects)".
pub fn tool_name(tool: &str) -> String {
    match tool.strip_prefix("mcp__").and_then(|t| t.split_once("__")) {
        Some((server, t)) => format!("{} ({})", claude_info::capital(&server.replace('_', " ")), t.replace('_', " ")),
        None => tool.to_owned(),
    }
}

/// Something Claude is waiting for the user to allow or answer.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Ask {
    pub id: String,
    pub tool: String,
    input: Value,
    /// Rules Claude Code suggests for allowing this from now on.
    suggestions: Vec<Value>,
}

/// The user's answer to an [`Ask`].
#[derive(Clone, Debug, PartialEq)]
pub enum Answer {
    Once,
    /// This and the like of it, for the rest of the conversation.
    Always,
    /// Everything of this sort (see [`claude_info::rules`]) for the rest of the conversation.
    Kit(String),
    /// Yes, and go on in this mode.
    Go(Mode),
    /// No, and what to tell Claude.
    No(String),
    /// An answer for each question, in order.
    Choices(Vec<String>),
}

impl Ask {
    /// Whether it's about doing something, not a question or a plan.
    pub fn is_permission(&self) -> bool {
        !matches!(self.tool.as_str(), "AskUserQuestion" | "ExitPlanMode")
    }

    /// What it wants to do, in full, and whether it's a diff.
    pub fn detail(&self) -> (String, bool) {
        let s = |k: &str| self.input[k].as_str();
        if let (Some(old), Some(new)) = (s("old_string"), s("new_string")) {
            let lines = |t: &str, c: char| t.lines().map(|l| format!("{c}{l}\n")).collect::<String>();
            return (format!("@@ {}\n{}{}", s("file_path").unwrap_or(""), lines(old, '-'), lines(new, '+')), true);
        }
        let text = s("command").or(s("code")).or(s("plan")).or(s("file_path")).or(s("url")).map(str::to_owned);
        (text.unwrap_or_else(|| serde_json::to_string_pretty(&self.input).unwrap_or_default()), false)
    }

    /// A plan to approve, in markdown.
    pub fn plan(&self) -> Option<&str> {
        if self.tool == "ExitPlanMode" { self.input["plan"].as_str() } else { None }
    }

    pub fn questions(&self) -> Vec<Question> {
        if self.tool != "AskUserQuestion" {
            return Vec::new();
        }
        let text = |v: &Value, k: &str| v[k].as_str().unwrap_or("").to_owned();
        self.input["questions"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|q| Question {
                text: text(q, "question"),
                options: q["options"].as_array().into_iter().flatten().map(|o| (text(o, "label"), text(o, "description"))).collect(),
                many: q["multiSelect"].as_bool().unwrap_or(false),
            })
            .collect()
    }

    /// The permission updates that allow this from now on, for this conversation only
    /// (never written to the user's settings), and the same as `--allowedTools` rules.
    fn always(&self) -> (Vec<Value>, Vec<String>) {
        let mut updates = self.suggestions.clone();
        if updates.is_empty() {
            let mut rule = json!({"toolName": self.tool});
            if let Some(c) = self.input["command"].as_str() {
                rule["ruleContent"] = json!(c); // this command, not every command
            }
            updates.push(json!({"type": "addRules", "rules": [rule], "behavior": "allow"}));
        }
        let mut rules = Vec::new();
        for u in &mut updates {
            u["destination"] = json!("session");
            for r in u["rules"].as_array().into_iter().flatten() {
                let Some(tool) = r["toolName"].as_str() else { continue };
                rules.push(r["ruleContent"].as_str().map_or(tool.to_owned(), |c| format!("{tool}({c})")));
            }
        }
        (updates, rules)
    }

    fn response(&self, a: &Answer) -> Value {
        match a {
            Answer::Once => json!({"behavior": "allow", "updatedInput": self.input}),
            Answer::Always => json!({"behavior": "allow", "updatedInput": self.input, "updatedPermissions": self.always().0}),
            Answer::Kit(k) => {
                let rules: Vec<Value> = claude_info::rules(k).into_iter().map(|t| json!({"toolName": t})).collect();
                let add = json!([{"type": "addRules", "rules": rules, "behavior": "allow", "destination": "session"}]);
                json!({"behavior": "allow", "updatedInput": self.input, "updatedPermissions": add})
            }
            Answer::Go(m) => {
                let set = json!([{"type": "setMode", "mode": m.key(), "destination": "session"}]);
                json!({"behavior": "allow", "updatedInput": self.input, "updatedPermissions": set})
            }
            Answer::No(why) => json!({"behavior": "deny", "message": why}),
            Answer::Choices(v) => {
                let answers: serde_json::Map<String, Value> =
                    self.questions().into_iter().zip(v).map(|(q, a)| (q.text, json!(a))).collect();
                let mut input = self.input.clone();
                input["answers"] = Value::Object(answers);
                json!({"behavior": "allow", "updatedInput": input})
            }
        }
    }
}

/// Claude using one of the app's tools; answered with [`Tasks::answer_tool`].
#[derive(Clone, Debug)]
pub struct ToolCall {
    /// The log of the conversation it came from.
    pub log: String,
    pub name: String,
    pub args: Value,
    request: String,
    rpc: Value,
}

/// The app's own tools, as Claude gets them described.
fn tools() -> Value {
    let task = json!({"type": "string", "description": "The task's path (_tasks/….md) or its title"});
    let always = json!({"anthropic/alwaysLoad": true});
    json!([
        {
            "name": "create_task",
            "description": "Add a task to the user's task list in their notes app, linked to the one you're working on. Use it to split out work that stands on its own (a separate part of a big job, or something worth doing that's outside your task), not for steps of your own plan. With start, another Claude works on it in a conversation of its own, which the user can follow and talk to.",
            "inputSchema": {"type": "object", "required": ["title", "description"], "properties": {
                "title": {"type": "string", "description": "Short, as you'd put it on a to-do list"},
                "description": {"type": "string", "description": "Markdown. Everything someone needs who hasn't seen this conversation: what to do, where, and what done looks like"},
                "priority": {"type": "integer", "minimum": 1, "maximum": 3, "description": "1 is the most important. Leave it out unless you have a reason"},
                "start": {"type": "boolean", "description": "Have another Claude start on it. Leave it out for something the user should decide on first"},
                "own_copy": {"type": "boolean", "description": "With start: work right away in a separate copy of the project (a git worktree), whose changes the user applies afterwards. Otherwise it works in the same folder, and waits until you and the others you started have finished"}
            }},
            "_meta": always
        },
        {
            "name": "list_tasks",
            "description": "The user's tasks: title, path, stage, priority (1 is the most important), the task each is under, and how Claude is getting on with each.",
            "inputSchema": {"type": "object", "properties": {}},
            "_meta": always
        },
        {
            "name": "read_task",
            "description": "One task in full: its description, and what Claude last said and changed if it has worked on it.",
            "inputSchema": {"type": "object", "required": ["task"], "properties": {"task": task}},
            "_meta": always
        }
    ])
}

/// The task's own copy of the project: a git worktree on its own branch.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkCopy {
    pub path: PathBuf,
    pub branch: String,
    /// The commit it started from (your project as it was, uncommitted changes included).
    pub base: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Place {
    Project,
    OwnCopy,
}

/// Claude's process, which runs in a host of its own (see [`crate::host`]).
struct Proc {
    run: Run,
    /// Since when it has had nothing to do.
    idle: Option<Instant>,
    /// It was told to stop what it's doing.
    stopping: Option<Instant>,
}

impl Proc {
    fn send(&self, v: &Value) {
        self.run.send(v);
    }
    fn respond(&self, request: &str, response: Value) {
        self.send(&json!({"type": "control_response", "response": {"subtype": "success", "request_id": request, "response": response}}));
    }
    fn ask(&self, id: &str, request: Value) {
        self.send(&json!({"type": "control_request", "request_id": id, "request": request}));
    }
    fn user(&self, text: &str) {
        self.send(&json!({"type": "user", "message": {"role": "user", "content": [{"type": "text", "text": text}]}}));
    }
    /// Whether another message can be sent to it.
    fn listening(&self) -> bool {
        self.run.is_open() && self.stopping.is_none()
    }
}

/// A conversation. Saved as it is while Claude works, so the app can close meanwhile.
#[derive(Serialize, Deserialize)]
#[serde(default)]
pub struct Task {
    pub path: String,
    pub title: String,
    pub status: Status,
    /// The project folder (a git repo's top folder, else the vault's).
    pub project: PathBuf,
    pub place: Place,
    /// Start once these tasks (their logs) are done. Only its start waits for them: after
    /// that, it works alongside any others.
    pub after: Vec<String>,
    pub copy: Option<WorkCopy>,
    pub session: Option<String>,
    pub rounds: Vec<Round>,
    /// The prompt (or reply) being typed.
    pub draft: String,
    /// Images to send along with it.
    pub images: Vec<Attached>,
    pub changed: BTreeSet<String>,
    /// What it's waiting for the user to allow or answer.
    pub asks: Vec<Ask>,
    /// Rules for what it may do without asking, in this conversation.
    pub allowed: Vec<String>,
    /// What it's saying right now, as it comes in.
    pub live: String,
    pub error: Option<String>,
    /// What was sent along with the prompt, in a few words.
    pub context_note: String,
    /// Where it may record before-and-afters, outside the folder it works in.
    pub results: Option<PathBuf>,
    pub created: String,
    /// Model, effort, and what it may do.
    pub setup: Setup,
    pub info: Info,
    started: Option<SystemTime>,
    pub seconds: u64,
    /// The message waiting to be sent (while queued or preparing a copy).
    pending: Option<String>,
    /// How much of what Claude said has been taken in.
    read: u64,
    /// The folder of its run, from when it's started (or queued) until it's over.
    #[serde(skip)]
    run: Option<PathBuf>,
    /// Keeps other windows of the app off it.
    #[serde(skip)]
    claim: Option<std::fs::File>,
    /// Another window of the app has it.
    #[serde(skip)]
    pub elsewhere: bool,
    /// Save the run's state: right away, or some time soon.
    #[serde(skip)]
    urgent: bool,
    #[serde(skip)]
    unsaved: bool,
    #[serde(skip)]
    persisted: Option<Instant>,
    #[serde(skip)]
    proc: Option<Proc>,
    #[serde(skip)]
    dirty: bool,
    #[serde(skip)]
    saved_at: Option<Instant>,
    #[serde(skip)]
    version: u64,
    /// When its latest step began, if the app was there to see it.
    #[serde(skip)]
    acting_since: Option<Instant>,
    /// Everything said while the app was closed has been taken in.
    #[serde(skip)]
    caught_up: bool,
    /// It was asked how much fits in its context.
    #[serde(skip)]
    asked_context: bool,
}

impl Default for Task {
    fn default() -> Self {
        Self::new(String::new(), PathBuf::new(), String::new())
    }
}

impl Task {
    fn new(path: String, project: PathBuf, created: String) -> Self {
        Self {
            path,
            title: "Claude task".into(),
            status: Status::Draft,
            project,
            place: Place::Project,
            after: Vec::new(),
            copy: None,
            session: None,
            rounds: Vec::new(),
            draft: String::new(),
            images: Vec::new(),
            changed: BTreeSet::new(),
            asks: Vec::new(),
            allowed: Vec::new(),
            live: String::new(),
            error: None,
            context_note: String::new(),
            results: None,
            created,
            setup: Setup::default(),
            info: Info::default(),
            started: None,
            seconds: 0,
            pending: None,
            read: 0,
            run: None,
            claim: None,
            elsewhere: false,
            urgent: false,
            unsaved: false,
            persisted: None,
            acting_since: None,
            caught_up: false,
            asked_context: false,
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
        self.seconds + self.started.and_then(|s| s.elapsed().ok()).map_or(0, |d| d.as_secs())
    }

    fn touch(&mut self) {
        self.dirty = true;
        self.version += 1;
    }

    fn set_status(&mut self, s: Status) {
        if s == Status::Running && self.started.is_none() {
            self.started = Some(SystemTime::now());
        } else if s != Status::Running
            && let Some(t) = self.started.take()
        {
            self.seconds += t.elapsed().map_or(0, |d| d.as_secs());
        }
        self.status = s;
        self.urgent = true;
        self.touch();
    }

    fn fail(&mut self, why: String) {
        self.error = Some(why);
        self.set_status(Status::Failed);
    }

    /// Have a folder for the run, held by this window.
    fn hold(&mut self, vault: &Path) -> bool {
        if self.run.is_none() {
            let dir = host::new_dir(vault);
            self.claim = host::claim(&dir);
            self.run = self.claim.is_some().then_some(dir);
        }
        self.run.is_some()
    }

    /// What it's doing right now, and for how long if that's known.
    pub fn acting(&self) -> Option<(&Step, Option<Duration>)> {
        let s = self.rounds.last()?.steps.iter().rev().take_while(|s| !s.is_say()).find(|s| s.state == StepState::Running)?;
        Some((s, self.acting_since.map(|t| t.elapsed())))
    }

    fn step(&mut self, s: Step) {
        self.acting_since = self.caught_up.then(Instant::now);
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

    /// One line of Claude Code's `stream-json` output. Returns a use of the app's tools.
    pub fn handle(&mut self, v: &Value) -> Option<ToolCall> {
        // A helper Claude started itself: only what it changes matters here.
        let helper = v["parent_tool_use_id"].is_string();
        match v["type"].as_str() {
            Some("system") => {
                if let Some(id) = v["session_id"].as_str() {
                    self.session = Some(id.to_owned());
                }
                // It can change by itself, when a plan is approved.
                if let Some(m) = v["permissionMode"].as_str().and_then(Mode::parse) {
                    self.setup.mode = m;
                }
                match v["subtype"].as_str() {
                    Some("init") => {
                        self.info.model = v["model"].as_str().unwrap_or("").to_owned();
                        self.back_to_work();
                    }
                    Some("status") => self.info.compacting = v["status"] == "compacting",
                    Some("compact_boundary") => {
                        let n = |k: &str| claude_info::short(v["compact_metadata"][k].as_u64().unwrap_or(0));
                        self.step(Step::new("Compact", format!("{} to {} tokens", n("pre_tokens"), n("post_tokens"))));
                    }
                    Some("task_started" | "task_progress" | "task_notification") => self.info.take_helper(v),
                    _ => {}
                }
            }
            Some("stream_event") if !helper => match v["event"]["type"].as_str() {
                Some("message_start") => self.live.clear(),
                Some("content_block_delta") => {
                    if let Some(t) = v["event"]["delta"]["text"].as_str() {
                        self.live.push_str(t);
                    }
                }
                _ => {}
            },
            Some("assistant") => {
                if !helper {
                    self.info.take_usage(&v["message"]["usage"]);
                    // How full that makes it is known once a round is over; don't wait for it.
                    if self.info.window == 0
                        && !self.asked_context
                        && let Some(p) = self.proc.as_ref()
                    {
                        p.ask("context", json!({"subtype": "get_context_usage"}));
                        self.asked_context = true;
                    }
                }
                if v["message"]["model"] == "<synthetic>"
                    && let Some(id) = v["uuid"].as_str()
                {
                    if self.info.answers.iter().any(|a| a == id) {
                        return None; // said before
                    }
                    self.info.answers.push(id.to_owned());
                }
                for c in v["message"]["content"].as_array().into_iter().flatten() {
                    match c["type"].as_str() {
                        Some("text") if !helper => {
                            self.live.clear();
                            let t = c["text"].as_str().unwrap_or("").trim();
                            if !t.is_empty() {
                                self.back_to_work();
                                self.step(Step::say(t));
                            }
                        }
                        Some("tool_use") => {
                            let mut s = self.describe_tool(c["name"].as_str().unwrap_or("?"), &c["input"]);
                            if !helper {
                                self.back_to_work();
                                s.id = c["id"].as_str().unwrap_or("").to_owned();
                                s.state = StepState::Running;
                                self.step(s);
                            }
                        }
                        _ => {}
                    }
                }
            }
            Some("user") if !helper => {
                for c in v["message"]["content"].as_array().into_iter().flatten().filter(|c| c["type"] == "tool_result") {
                    self.outcome(c, &v["tool_use_result"]);
                }
            }
            Some("control_request") => return self.control(v),
            Some("control_response") => {
                let r = &v["response"];
                let failed = r["subtype"] == "error";
                match r["request_id"].as_str() {
                    Some("context") => self.info.take_context(&r["response"]),
                    Some("model") if !failed => self.info.model = r["response"]["model"].as_str().unwrap_or("").to_owned(),
                    Some(what @ ("model" | "mode" | "effort" | "allow")) if failed => {
                        self.error = Some(format!("Claude Code couldn't change the {what}: {}", r["error"].as_str().unwrap_or("no reason given")));
                    }
                    _ => {}
                }
            }
            Some("control_cancel_request") => {
                self.asks.retain(|a| Some(a.id.as_str()) != v["request_id"].as_str());
                if self.asks.is_empty() && self.status == Status::NeedsYou {
                    self.set_status(Status::Running);
                }
            }
            Some("result") => {
                let stopped = self.proc.as_ref().is_some_and(|p| p.stopping.is_some());
                if let Some(p) = self.proc.as_mut() {
                    p.idle = Some(Instant::now());
                    if stopped {
                        p.run.close();
                    } else {
                        p.ask("context", json!({"subtype": "get_context_usage"}));
                    }
                }
                self.info.cost = v["total_cost_usd"].as_f64().unwrap_or(self.info.cost);
                self.info.compacting = false;
                if let Some(id) = v["session_id"].as_str() {
                    self.session = Some(id.to_owned());
                }
                let text = v["result"].as_str().unwrap_or("").trim().to_owned();
                self.settle();
                let failed = v["is_error"].as_bool().unwrap_or(false);
                if let Some(r) = self.rounds.last_mut().filter(|_| !text.is_empty() && !failed) {
                    // The last thing it said is the result.
                    if r.steps.last().is_some_and(|s| s.is_say() && s.arg == text) {
                        r.steps.pop();
                    }
                    r.result = Some(text.clone());
                }
                if stopped {
                    self.set_status(Status::Stopped);
                } else if failed {
                    self.error = Some(if text.is_empty() { "Claude Code reported an error.".into() } else { text });
                    self.set_status(Status::Failed);
                } else {
                    self.set_status(Status::Done);
                }
            }
            _ => {}
        }
        None
    }

    /// It started on something again by itself (a message sent just as it finished).
    fn back_to_work(&mut self) {
        let Some(p) = self.proc.as_mut().filter(|p| p.stopping.is_none()) else { return };
        p.idle = None;
        if !self.status.is_busy() {
            self.set_status(Status::Running);
        }
    }

    /// Nothing is going on any more.
    fn settle(&mut self) {
        self.live.clear();
        self.asks.clear();
        for s in self.rounds.iter_mut().flat_map(|r| &mut r.steps).filter(|s| s.state == StepState::Running) {
            s.state = StepState::Done;
        }
    }

    /// What came of a step: its output, or the change it made.
    fn outcome(&mut self, c: &Value, extra: &Value) {
        let Some(id) = c["tool_use_id"].as_str().filter(|i| !i.is_empty()) else { return };
        let Some(s) = self.rounds.iter_mut().rev().flat_map(|r| r.steps.iter_mut().rev()).find(|s| s.id == id) else { return };
        let failed = c["is_error"].as_bool().unwrap_or(false);
        s.state = if failed { StepState::Failed } else { StepState::Done };
        let mut patch = String::new();
        for h in extra["structuredPatch"].as_array().into_iter().flatten() {
            patch += &format!("@@ line {}\n", h["newStart"]);
            for l in h["lines"].as_array().into_iter().flatten().filter_map(Value::as_str) {
                patch += l;
                patch.push('\n');
            }
        }
        if patch.is_empty() && extra["type"] == "create" {
            patch = extra["content"].as_str().unwrap_or("").lines().map(|l| format!("+{l}\n")).collect();
        }
        if !failed && !patch.is_empty() {
            (s.detail, s.diff) = (clip(&patch, MAX_DETAIL), true);
        } else {
            let out = match &c["content"] {
                Value::String(t) => t.clone(),
                v => v.as_array().into_iter().flatten().filter_map(|p| p["text"].as_str()).collect::<Vec<_>>().join("\n"),
            };
            if !s.detail.is_empty() {
                s.detail.push('\n');
            }
            s.detail = clip(&format!("{}{}", s.detail, out.trim_end()), MAX_DETAIL);
        }
        self.touch();
    }

    /// Claude Code asking the app for something.
    fn control(&mut self, v: &Value) -> Option<ToolCall> {
        let (id, r) = (v["request_id"].as_str()?.to_owned(), &v["request"]);
        let p = self.proc.as_ref();
        match r["subtype"].as_str() {
            Some("can_use_tool") => {
                self.asks.push(Ask {
                    id,
                    tool: r["tool_name"].as_str().unwrap_or("?").to_owned(),
                    input: r["input"].clone(),
                    suggestions: r["permission_suggestions"].as_array().cloned().unwrap_or_default(),
                });
                self.set_status(Status::NeedsYou);
            }
            Some("mcp_message") => {
                let m = &r["message"];
                let result = match m["method"].as_str() {
                    Some("initialize") => json!({
                        "protocolVersion": m["params"]["protocolVersion"],
                        "capabilities": {"tools": {}},
                        "serverInfo": {"name": SERVER, "version": env!("CARGO_PKG_VERSION")}
                    }),
                    Some("tools/list") => json!({"tools": tools()}),
                    Some("tools/call") => {
                        return Some(ToolCall {
                            log: self.path.clone(),
                            name: m["params"]["name"].as_str().unwrap_or("").to_owned(),
                            args: m["params"]["arguments"].clone(),
                            request: id,
                            rpc: m["id"].clone(),
                        });
                    }
                    _ => json!({}),
                };
                if let Some(p) = p {
                    p.respond(&id, json!({"mcp_response": {"jsonrpc": "2.0", "id": m["id"], "result": result}}));
                }
            }
            _ => {
                if let Some(p) = p {
                    p.send(&json!({"type": "control_response", "response": {"subtype": "error", "request_id": id, "error": "not supported"}}));
                }
            }
        }
        None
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
            "Bash" | "PowerShell" => {
                Step { about: one_line(&s("description"), 140), detail: format!("$ {}", s("command")), ..Step::new("Run", s("command")) }
            },
            "WebFetch" => Step::new("Fetch", s("url")),
            "WebSearch" => Step::new("Search the web", s("query")),
            "TodoWrite" => Step::new("Update its plan", ""),
            "Task" | "Agent" => Step::new("Start a helper", s("description")),
            "AskUserQuestion" => Step::new("Ask you", s("question")),
            "ExitPlanMode" => Step::new("Propose a plan", ""),
            "ToolSearch" => Step::new("Look for a tool", ""),
            "Skill" => Step::new("Use a skill", s("skill")),
            "mcp__workspace__create_task" => Step::new(MAKE_TASK, s("title")),
            "mcp__workspace__list_tasks" => Step::new("Look at your tasks", ""),
            "mcp__workspace__read_task" => Step::new("Read the task", s("task")),
            // mcp__server__some_tool
            other => match other.strip_prefix("mcp__").and_then(|o| o.split_once("__")) {
                Some((server, tool)) => Step::new("Use", format!("{}: {}", server, tool.replace('_', " "))),
                None => Step::new(other, ""),
            },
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
            Status::Queued => out += "\n*Waiting for another task to finish.*\n",
            Status::Preparing => out += "\n*Making its own copy of the project…*\n",
            Status::NeedsYou => {
                out += "\n**Waits for you:**\n";
                for a in &self.asks {
                    out += &format!("- {} `{}`\n", a.tool, one_line(&a.detail().0, 140).replace('`', "'"));
                }
                out += "\n*Answer in the panel on the right.*\n";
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
        out += &format!("mode: {}\n", self.setup.mode.key());
        for (k, v) in [("model", &self.setup.model), ("effort", &self.setup.effort)] {
            if !v.is_empty() {
                out += &format!("{k}: {v}\n");
            }
        }
        out += &format!("may-use: {}\n", self.setup.allow.join(", "));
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
                    out += &format!("- {}\n", s.log_markdown());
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
        t.setup.mode = Mode::Edits; // from before there was a choice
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
                "mode" => t.setup.mode = Mode::parse(&v).unwrap_or_default(),
                "model" => t.setup.model = v,
                "effort" => t.setup.effort = v,
                "may-use" => t.setup.allow = v.split(", ").filter(|k| !k.is_empty()).map(str::to_owned).collect(),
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
                    if let Some(r) = t.rounds.last_mut() {
                        r.steps.extend(parse_steps(&text));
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

/// The step that adds a task (its argument is the title).
pub const MAKE_TASK: &str = "Make a task";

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
pub struct Launcher {
    pub program: PathBuf,
}

/// Finds Claude Code: `WORKSPACE_CLAUDE`, then `PATH`, then the usual install folders.
pub fn find_claude() -> Option<Launcher> {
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
    let installed = dirs.iter().flat_map(|d| names.iter().map(move |n| d.join(n))).find(|p| p.is_file());
    installed.or_else(in_an_editor).map(|program| Launcher { program })
}

/// The Claude Code that comes with its VS Code extension (the newest, in any editor).
fn in_an_editor() -> Option<PathBuf> {
    let home = PathBuf::from(std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })?);
    let exe = if cfg!(windows) { "claude.exe" } else { "claude" };
    [".vscode", ".vscode-insiders", ".cursor", ".windsurf"]
        .iter()
        .filter_map(|d| std::fs::read_dir(home.join(d).join("extensions")).ok())
        .flat_map(|dir| dir.flatten())
        .filter_map(|e| Some((extension_version(&e.file_name().to_string_lossy())?, e.path().join("resources").join("native-binary").join(exe))))
        .filter(|(_, p)| p.is_file())
        .max()
        .map(|(_, p)| p)
}

/// `anthropic.claude-code-2.1.358-win32-x64` is version 2.1.358.
fn extension_version(folder: &str) -> Option<Vec<u32>> {
    let v = folder.strip_prefix("anthropic.claude-code-")?.split('-').next()?;
    v.split('.').map(|n| n.parse().ok()).collect()
}

pub const INSTALL_HINT: &str = "Claude Code isn't installed. Install it (for example `npm install -g @anthropic-ai/claude-code`), run `claude` once in a terminal to sign in, then try again. The one in the VS Code extension works too.";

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

/// An image that goes along with a message. The text can speak of it as `[name]`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Attached {
    /// In the vault.
    pub path: String,
    pub name: String,
}

impl Attached {
    /// How the text speaks of it.
    pub fn mark(&self) -> String {
        format!("[{}]", self.name)
    }
}

/// What's written but not sent yet, kept in `.workspace/drafts.json`.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Unsent {
    text: String,
    images: Vec<Attached>,
}

pub struct Tasks {
    tasks: HashMap<String, Task>,
    /// By conversation, also those that aren't open.
    unsent: BTreeMap<String, Unsent>,
    /// Since when that's different from what's on disk.
    unsent_changed: Option<Instant>,
    /// Card text for tasks this app is running, shown in place of the note.
    pub overlays: HashMap<String, NoteText>,
    ctx: egui::Context,
    vault_root: PathBuf,
    shared_version: u64,
    copies: Vec<(String, Receiver<Result<WorkCopy, String>>)>,
    /// Uses of the app's tools, waiting for the app.
    calls: Vec<ToolCall>,
    pub catalog: Catalog,
    asking: Option<Receiver<Option<Catalog>>>,
    asked: Option<Instant>,
    /// When it was last looked whether another window let go of something.
    looked: Instant,
}

impl Tasks {
    pub fn new(ctx: egui::Context, vault_root: PathBuf) -> Self {
        let unsent = std::fs::read(drafts_file(&vault_root)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        let mut tasks = Self {
            tasks: HashMap::new(),
            unsent,
            unsent_changed: None,
            overlays: HashMap::new(),
            ctx,
            vault_root,
            shared_version: 0,
            copies: Vec::new(),
            calls: Vec::new(),
            catalog: Catalog::default(),
            asking: None,
            asked: None,
            looked: Instant::now(),
        };
        tasks.restore();
        tasks
    }

    fn put(&mut self, mut t: Task) {
        if let Some(u) = self.unsent.get(&t.path) {
            (t.draft, t.images) = (u.text.clone(), u.images.clone());
        }
        self.tasks.insert(t.path.clone(), t);
    }

    /// Save what's written but not sent: soon, or right `now`.
    pub fn keep_unsent(&mut self, now: bool) {
        for t in self.tasks.values().filter(|t| !t.elsewhere && t.status != Status::Draft) {
            let none = t.draft.trim().is_empty() && t.images.is_empty();
            let same = self.unsent.get(&t.path).map_or(none, |u| !none && u.text == t.draft && u.images == t.images);
            if same {
                continue;
            }
            if none {
                self.unsent.remove(&t.path);
            } else {
                self.unsent.insert(t.path.clone(), Unsent { text: t.draft.clone(), images: t.images.clone() });
            }
            self.unsent_changed.get_or_insert_with(Instant::now);
        }
        let Some(since) = self.unsent_changed else { return };
        const SOON: Duration = Duration::from_secs(1);
        if !now && since.elapsed() < SOON {
            return self.ctx.request_repaint_after(SOON);
        }
        self.unsent_changed = None;
        let file = drafts_file(&self.vault_root);
        let new = file.with_extension("new");
        let saved = std::fs::create_dir_all(file.parent().unwrap_or(&file))
            .and_then(|()| std::fs::write(&new, serde_json::to_vec_pretty(&self.unsent)?))
            .and_then(|()| std::fs::rename(&new, &file));
        if let Err(e) = saved {
            log::warn!("couldn't save {}: {e}", file.display());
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

    /// Every conversation that's going on, and where it's at.
    pub fn busy(&self) -> impl Iterator<Item = (&str, Status)> {
        self.tasks.values().filter(|t| t.status.is_busy()).map(|t| (t.path.as_str(), t.status))
    }

    pub fn take_calls(&mut self) -> Vec<ToolCall> {
        std::mem::take(&mut self.calls)
    }

    /// Tell Claude what came of using one of the app's tools.
    pub fn answer_tool(&mut self, c: &ToolCall, r: Result<String, String>) {
        let Some(t) = self.tasks.get_mut(&c.log) else { return };
        let Some(p) = t.proc.as_ref() else { return };
        let (text, failed) = match r {
            Ok(t) => (t, false),
            Err(t) => (t, true),
        };
        let result = json!({"content": [{"type": "text", "text": text}], "isError": failed});
        p.respond(&c.request, json!({"mcp_response": {"jsonrpc": "2.0", "id": c.rpc, "result": result}}));
        persist(t);
    }

    /// Busy tasks working directly in `folder`.
    pub fn busy_in(&self, folder: &Path) -> Vec<&Task> {
        self.tasks.values().filter(|t| t.status.is_busy() && t.copy.is_none() && t.place == Place::Project && t.folder() == folder).collect()
    }

    /// The tasks this one still waits for before it starts.
    pub fn waits_for(&self, path: &str) -> Vec<&Task> {
        let Some(t) = self.tasks.get(path) else { return Vec::new() };
        t.after.iter().filter(|p| *p != path).filter_map(|p| self.tasks.get(p)).filter(|o| o.status.is_busy()).collect()
    }

    /// Don't wait any longer.
    pub fn start_now(&mut self, path: &str) {
        if self.tasks.get(path).is_some_and(|t| t.status == Status::Queued) {
            self.launch(path);
            self.refresh_overlay(path);
        }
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
                self.put(t);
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
            if self.unsent.remove(from).is_some() {
                self.unsent_changed = Some(Instant::now());
            }
            self.overlays.remove(from);
            self.refresh_overlay(to);
        }
    }

    pub fn forget(&mut self, path: &str) {
        if let Some(mut t) = self.tasks.remove(path) {
            kill(&mut t);
        }
        if self.unsent.remove(path).is_some() {
            self.unsent_changed = Some(Instant::now());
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
            "\n\nOther Claude tasks may be working on this project at the same time. What each one is doing and which files it has changed so far is kept up to date in {}. Read it before you start editing, and again if a build or test fails. Don't edit files another task is changing unless you must, and never \"fix\" errors in files another task is in the middle of editing: say so in your answer instead. You also share the programs that are open, such as a Unity Editor or Blender: don't close or restart one, and don't switch its scene or file or start play mode while another task is using it.\n",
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
        m += "\nIf part of this stands on its own, or you come across something worth doing that's outside the task, you can add it to the user's task list with the create_task tool, and have another Claude start on it where that makes sense. Keep what you can simply do yourself. The user follows this conversation in the app and can write to you while you work.\n";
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
        t.images.clear();
        t.context_note = context_note;
        t.error = None;
        t.pending = Some(msg);
        self.schedule(path);
    }

    /// Send what's typed: an answer to what it's asking, something more while it works,
    /// or the next message of the conversation. `context` describes the board items and
    /// notes the message refers to (may be empty).
    pub fn reply(&mut self, path: &str, context: &str) {
        let Some(t) = self.tasks.get_mut(path) else { return };
        let text = t.draft.trim().to_owned();
        if text.is_empty() {
            return;
        }
        t.draft.clear();
        let full = if context.is_empty() { text.clone() } else { format!("{text}\n\n{context}") };
        if !t.asks.is_empty() {
            for a in t.asks.clone() {
                let n = a.questions().len();
                let answer = if n > 0 { Answer::Choices(vec![full.clone(); n]) } else { Answer::No(format!("The user doesn't want this, and says: {full}")) };
                self.answer(path, &a.id, answer);
            }
            let t = self.tasks.get_mut(path).expect("checked");
            t.rounds.push(Round { prompt: text, ..Default::default() });
            t.touch();
            return self.refresh_overlay(path);
        }
        t.rounds.push(Round { prompt: text, ..Default::default() });
        t.error = None;
        t.touch();
        match t.status {
            Status::Running => {
                if let Some(p) = &t.proc {
                    p.user(&full);
                }
                persist(t);
                self.refresh_overlay(path);
            }
            Status::Queued | Status::Preparing => {
                let m = t.pending.get_or_insert_default();
                *m = format!("{m}\n\n{full}");
                t.urgent = true;
                persist(t);
            }
            _ => {
                t.pending = Some(full);
                self.schedule(path);
            }
        }
    }

    /// Let a working Claude know of something, without the user having written it.
    pub fn tell(&mut self, path: &str, what: &str, text: &str) {
        if let Some(t) = self.tasks.get_mut(path)
            && matches!(t.status, Status::Running | Status::NeedsYou)
            && let Some(p) = t.proc.as_ref().filter(|p| p.listening())
        {
            p.user(text);
            t.step(Step::new("Hears that", what));
            persist(t);
        }
    }

    /// Answer something it asked.
    pub fn answer(&mut self, path: &str, ask: &str, a: Answer) {
        let Some(t) = self.tasks.get_mut(path) else { return };
        let Some(i) = t.asks.iter().position(|x| x.id == ask) else { return };
        let asked = t.asks.remove(i);
        if let Some(p) = &t.proc {
            p.respond(&asked.id, asked.response(&a));
        }
        match &a {
            Answer::Always => {
                for rule in asked.always().1 {
                    if !t.allowed.contains(&rule) {
                        t.allowed.push(rule);
                    }
                }
            }
            Answer::Kit(k) => {
                if !t.setup.allow.contains(k) {
                    t.setup.allow.push(k.clone());
                }
            }
            Answer::Go(m) => t.setup.mode = *m,
            Answer::Choices(v) => t.step(Step::new("You answered", v.join("; "))),
            _ => {}
        }
        if t.asks.is_empty() {
            t.set_status(Status::Running);
        }
        persist(t);
        // That goes for what else it's waiting for, too.
        if let Answer::Kit(k) = &a {
            let same: Vec<String> = t.asks.iter().filter(|x| claude_info::kit_of(&x.tool).as_ref() == Some(k)).map(|x| x.id.clone()).collect();
            for id in same {
                self.answer(path, &id, Answer::Once);
            }
        }
        self.refresh_overlay(path);
    }

    /// Have it stop what it's doing. The conversation can go on from there.
    pub fn stop(&mut self, path: &str) {
        if let Some(t) = self.tasks.get_mut(path) {
            t.pending = None;
            t.settle();
            if let Some(p) = t.proc.as_mut().filter(|p| p.listening()) {
                p.send(&json!({"type": "control_request", "request_id": "stop", "request": {"subtype": "interrupt"}}));
                p.stopping = Some(Instant::now());
            }
            t.set_status(Status::Stopped);
            if t.proc.is_none() {
                retire(t);
            }
        }
        self.refresh_overlay(path);
    }

    pub fn apply(&mut self, path: &str) -> Result<String, String> {
        let t = self.tasks.get_mut(path).ok_or("No such task")?;
        let copy = t.copy.clone().ok_or("This task has no copy")?;
        kill(t); // it's idle, but its folder can't be removed while it's in there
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
        kill(t);
        remove_copy(&t.project, &copy)?;
        t.copy = None;
        t.changed.clear();
        t.touch();
        self.refresh_overlay(path);
        Ok(())
    }

    /// Start now, make its copy first, or wait for the tasks it comes after.
    fn schedule(&mut self, path: &str) {
        let root = self.vault_root.clone();
        let t = self.tasks.get_mut(path).expect("scheduled tasks exist");
        if !t.hold(&root) {
            t.fail(format!("Couldn't write to {}", host::runs_dir(&root).display()));
            return self.refresh_overlay(path);
        }
        let t = self.tasks.get(path).expect("exists");
        if t.place == Place::OwnCopy && t.copy.is_none() {
            let (tx, rx) = channel();
            let (project, slug, ctx) = (t.project.clone(), slug(&t.title), self.ctx.clone());
            std::thread::spawn(move || {
                let _ = tx.send(make_copy(&project, &slug));
                ctx.request_repaint();
            });
            self.copies.push((path.to_owned(), rx));
            self.tasks.get_mut(path).expect("exists").set_status(Status::Preparing);
        } else if t.copy.is_none() && !self.waits_for(path).is_empty() {
            self.tasks.get_mut(path).expect("exists").set_status(Status::Queued);
        } else {
            self.launch(path);
        }
        if let Some(t) = self.tasks.get_mut(path).filter(|t| t.proc.is_none() && t.status.is_busy()) {
            persist(t);
        }
        self.refresh_overlay(path);
    }

    fn launch(&mut self, path: &str) {
        let shared_dir = self.shared_dir();
        let Some(t) = self.tasks.get_mut(path) else { return };
        let Some(msg) = t.pending.take() else { return };
        t.after.clear();
        if let Some(p) = t.proc.as_mut().filter(|p| p.listening()) {
            p.user(&msg);
            p.idle = None;
            t.set_status(Status::Running);
            return persist(t);
        }
        if t.proc.is_some() {
            kill(t); // on its way out
        }
        if !t.hold(&self.vault_root) {
            return t.fail("Couldn't make a folder for the run.".into());
        }
        let Some(launcher) = find_claude() else {
            t.fail(INSTALL_HINT.into());
            return retire(t);
        };
        let _ = std::fs::create_dir_all(&shared_dir);
        // (In a file: quotes don't survive every way `claude` is installed.)
        let config = shared_dir.join("tools.json");
        let servers = json!({"mcpServers": {SERVER: {"type": "sdk", "name": SERVER}}});
        let _ = std::fs::write(&config, servers.to_string());
        let path = |p: &Path| p.to_string_lossy().into_owned();
        let mut args: Vec<String> = ["-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose", "--include-partial-messages"]
            .map(str::to_owned)
            .to_vec();
        args.extend(["--permission-prompt-tool".into(), "stdio".into(), "--permission-mode".into(), t.setup.mode.key().into()]);
        for (flag, v) in [("--model", &t.setup.model), ("--effort", &t.setup.effort)] {
            if !v.is_empty() && v != "default" {
                args.extend([flag.to_owned(), v.clone()]);
            }
        }
        args.extend(["--mcp-config".into(), path(&config), "--add-dir".into(), path(&shared_dir)]);
        if let Some(r) = &t.results {
            let _ = std::fs::create_dir_all(r);
            args.push(path(r));
        }
        if let Some(s) = &t.session {
            args.extend(["--resume".into(), s.clone()]);
        }
        args.extend(["--allowedTools".into(), format!("mcp__{SERVER}")]);
        args.extend(t.setup.allow.iter().flat_map(|k| claude_info::rules(k)));
        args.extend(t.allowed.iter().cloned());
        let launch = host::Launch { program: launcher.program, args, folder: t.folder().to_path_buf() };
        let (Some(dir), ctx) = (t.run.clone(), self.ctx.clone()) else { return };
        let run = match Run::start(dir, &launch, move || ctx.request_repaint_after(SHOW_EVERY)) {
            Ok(r) => r,
            Err(e) => {
                t.fail(e);
                return retire(t);
            }
        };
        let p = Proc { run, idle: None, stopping: None };
        p.ask("start", json!({"subtype": "initialize", "sdkMcpServers": [SERVER]}));
        p.user(&msg);
        (t.proc, t.read, t.caught_up) = (Some(p), 0, true);
        t.info.helpers.clear();
        t.set_status(Status::Running);
        persist(t);
    }

    /// Pick up what was going on when the app was last open.
    fn restore(&mut self) {
        host::sweep(&self.vault_root);
        for (dir, mut t) in host::saved::<Task>(&self.vault_root) {
            t.run = Some(dir.clone());
            match host::claim(&dir) {
                Some(c) => self.pick_up(t, c),
                None => {
                    t.elsewhere = true;
                    self.put(t);
                }
            }
        }
    }

    fn pick_up(&mut self, mut t: Task, claim: std::fs::File) {
        let Some(dir) = t.run.clone() else { return };
        t.claim = Some(claim);
        let (path, status) = (t.path.clone(), t.status);
        // (One that waits its turn may have Claude resting from before; it goes on with that.)
        if !matches!(status, Status::Queued | Status::Preparing) || host::is_alive(&dir) {
            if !status.is_busy() && !host::is_alive(&dir) {
                return retire(&mut t); // it had finished; its note says it all
            }
            let ctx = self.ctx.clone();
            match Run::resume(dir, t.read, move || ctx.request_repaint_after(SHOW_EVERY)) {
                Ok(run) => t.proc = Some(Proc { run, idle: (!matches!(status, Status::Running | Status::NeedsYou)).then(Instant::now), stopping: None }),
                Err(e) => t.fail(e),
            }
        }
        t.touch();
        self.put(t);
        if status == Status::Preparing {
            self.schedule(&path);
        }
        self.refresh_overlay(&path);
    }

    /// Take over what another window was showing, once it has let go of it.
    fn take_over(&mut self) {
        if self.looked.elapsed() < Duration::from_secs(1) {
            return;
        }
        self.looked = Instant::now();
        let theirs: Vec<(String, PathBuf)> =
            self.tasks.values().filter(|t| t.elsewhere).filter_map(|t| Some((t.path.clone(), t.run.clone()?))).collect();
        for (path, dir) in theirs {
            if !dir.exists() {
                self.tasks.remove(&path); // finished there
                self.overlays.remove(&path);
            } else if let Some(c) = host::claim(&dir) {
                self.tasks.remove(&path);
                self.overlays.remove(&path);
                match host::load_state::<Task>(&dir) {
                    Some(mut t) => {
                        t.run = Some(dir);
                        self.pick_up(t, c);
                    }
                    None => {
                        drop(c);
                        host::retire(&dir);
                    }
                }
            }
        }
    }

    /// Change how a conversation is run, right away if it's going on.
    pub fn set_setup(&mut self, path: &str, new: Setup) {
        let Some(t) = self.tasks.get_mut(path) else { return };
        let old = std::mem::replace(&mut t.setup, new);
        if let Some(p) = t.proc.as_ref().filter(|p| p.listening()) {
            if old.model != t.setup.model {
                let m = if t.setup.model.is_empty() { "default" } else { &t.setup.model };
                p.ask("model", json!({"subtype": "set_model", "model": m}));
            }
            if old.mode != t.setup.mode {
                p.ask("mode", json!({"subtype": "set_permission_mode", "mode": t.setup.mode.key()}));
            }
            if old.effort != t.setup.effort && !t.setup.effort.is_empty() {
                p.ask("effort", json!({"subtype": "apply_flag_settings", "settings": {"effortLevel": t.setup.effort}}));
            }
            if old.allow != t.setup.allow {
                let rules: Vec<String> = t.setup.allow.iter().flat_map(|k| claude_info::rules(k)).collect();
                p.ask("allow", json!({"subtype": "apply_flag_settings", "settings": {"permissions": {"allow": rules}}}));
            }
        }
        t.urgent = true;
        t.touch();
    }

    /// Say yes to everything it's asking to do (not to questions or plans).
    pub fn allow_waiting(&mut self, path: &str, a: &Answer) {
        let ids: Vec<String> = self.tasks.get(path).into_iter().flat_map(|t| &t.asks).filter(|a| a.is_permission()).map(|a| a.id.clone()).collect();
        for id in ids {
            self.answer(path, &id, a.clone());
        }
    }

    /// What Claude Code offers and how much of the limits is used, looked up again when
    /// it's older than `age`.
    pub fn refresh_catalog(&mut self, age: Duration) {
        if let Some(rx) = &self.asking {
            match rx.try_recv() {
                Ok(c) => {
                    self.asking = None;
                    match c {
                        Some(mut c) if !c.models.is_empty() => {
                            c.at = Some(Instant::now());
                            self.catalog = c;
                        }
                        Some(c) if !c.limits.is_empty() => self.catalog.limits = c.limits,
                        _ => {}
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => return,
                Err(_) => self.asking = None,
            }
        }
        if self.asked.is_some_and(|a| a.elapsed() < age.max(Duration::from_secs(5))) {
            return;
        }
        self.asked = Some(Instant::now());
        // All of it now and then; otherwise just how much is used.
        let all = self.catalog.at.is_none_or(|a| a.elapsed() > Duration::from_secs(900));
        // (Tests only ever talk to the stand-in, unless they say so.)
        if cfg!(test) && std::env::var_os("WORKSPACE_CLAUDE").is_none() && std::env::var_os("WORKSPACE_REAL_CLAUDE").is_none() {
            return;
        }
        let Some(l) = find_claude() else { return };
        let (tx, rx) = channel();
        let (folder, ctx) = (self.project(), self.ctx.clone());
        std::thread::spawn(move || {
            let _ = tx.send(claude_info::ask(&l.program, &folder, all));
            ctx.request_repaint();
        });
        self.asking = Some(rx);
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
                    t.pending = None;
                    t.fail(format!("Couldn't make a copy: {e}"));
                    retire(t);
                }
            }
        }

        // Output of running tasks.
        self.take_over();
        for t in self.tasks.values_mut() {
            let Some(p) = t.proc.as_mut() else { continue };
            let mut lines = Vec::new();
            let mut gone = None;
            while let Ok(m) = p.run.rx.try_recv() {
                match m {
                    Msg::Line(v, next) => lines.push((v, next)),
                    Msg::Gone(why) => gone = Some(why),
                }
            }
            t.caught_up |= lines.is_empty();
            for (v, next) in &lines {
                if v["type"] == "control_response" && v["response"]["request_id"] == "start" {
                    self.catalog.learn(&v["response"]["response"]);
                }
                self.calls.extend(t.handle(v));
                t.read = *next;
                t.unsaved = true;
            }
            let p = t.proc.as_mut().expect("checked");
            if p.run.is_open() && t.info.helping() == 0 && p.idle.is_some_and(|i| i.elapsed() > KEEP_IDLE) {
                p.run.close();
            }
            if p.stopping.is_some_and(|s| s.elapsed() > Duration::from_secs(5)) {
                kill(t); // it isn't listening
            } else if let Some(why) = gone {
                t.proc = None;
                if matches!(t.status, Status::Running | Status::NeedsYou) {
                    let tail: String = why.lines().rev().take(6).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join("\n");
                    t.settle();
                    t.fail(if tail.is_empty() { "Claude Code stopped without an answer.".into() } else { tail });
                }
                if matches!(t.status, Status::Queued | Status::Preparing) {
                    persist(t); // it still has a turn to come
                } else {
                    retire(t);
                }
            } else if t.urgent || (t.unsaved && t.persisted.is_none_or(|p| p.elapsed() > SAVE_EVERY)) {
                persist(t);
            }
        }

        // Start what has nothing left to wait for.
        let queued = self.tasks.values().filter(|t| t.status == Status::Queued);
        let ready: Vec<String> = queued.filter(|t| self.waits_for(&t.path).is_empty()).map(|t| t.path.clone()).collect();
        for path in ready {
            self.launch(&path);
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
            if t.dirty && due && t.status != Status::Draft && !t.elsewhere {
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
    /// Claude works on without the app.
    fn drop(&mut self) {
        for t in self.tasks.values_mut().filter(|t| !t.elsewhere && t.run.is_some()) {
            if t.proc.as_ref().is_some_and(|p| p.stopping.is_some()) {
                kill(t);
            } else {
                persist(t);
            }
        }
    }
}

fn overlay_key(t: &Task) -> u64 {
    crate::text_cache::key(("claude-card", &t.path, t.version, t.elapsed()))
}

/// Stop a task's process, and anything it started.
fn kill(t: &mut Task) {
    if let Some(p) = t.proc.take() {
        p.run.kill();
    }
    retire(t);
}

/// Its run is over; the note has all there is to keep.
fn retire(t: &mut Task) {
    t.claim = None;
    if let Some(d) = t.run.take() {
        host::retire(&d);
    }
}

/// Keep the conversation as it is now, and how far Claude's words have been read.
fn drafts_file(vault: &Path) -> PathBuf {
    vault.join(".workspace").join("drafts.json")
}

fn persist(t: &mut Task) {
    (t.urgent, t.unsaved, t.persisted) = (false, false, Some(Instant::now()));
    let Some(dir) = t.run.clone().filter(|_| !t.elsewhere) else { return };
    if let Err(e) = host::save_state(&dir, t) {
        log::warn!("couldn't save {}: {e}", dir.display());
    }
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
        assert_eq!(t.status, Status::Done);
        assert_eq!(t.rounds[0].result.as_deref(), Some("Roll has two charges now."));
    }

    #[test]
    fn edits_become_diffs_and_commands_keep_their_output() {
        let mut t = task();
        for l in [
            r#"{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"Let me "}},"parent_tool_use_id":null}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"see"}},"parent_tool_use_id":null}"#,
        ] {
            t.handle(&serde_json::from_str(l).unwrap());
        }
        assert_eq!(t.live, "Let me see");
        for l in [
            r#"{"type":"assistant","message":{"content":[{"type":"text","text":"Let me see\n\n- one"}]}}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"e","name":"Edit","input":{"file_path":"E:/Game/A.cs"}}]}}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"b","name":"Bash","input":{"command":"dotnet build"}}]}}"#,
            r#"{"type":"assistant","parent_tool_use_id":"x","message":{"content":[{"type":"tool_use","id":"h","name":"Edit","input":{"file_path":"E:/Game/B.cs"}}]}}"#,
            r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"b","content":"2 errors","is_error":true}]},"tool_use_result":"Error"}"#,
            r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"e","content":"ok"}]},"tool_use_result":{"structuredPatch":[{"oldStart":3,"newStart":3,"lines":[" a","-b","+c"]}]}}"#,
        ] {
            t.handle(&serde_json::from_str(l).unwrap());
        }
        let s = &t.rounds[0].steps;
        assert_eq!((t.live.as_str(), s.len()), ("", 3), "a helper's steps aren't listed");
        assert_eq!(s[0].arg, "Let me see\n\n- one");
        assert_eq!((s[1].detail.as_str(), s[1].diff, s[1].state), ("@@ line 3\n a\n-b\n+c\n", true, StepState::Done));
        assert_eq!((s[2].detail.as_str(), s[2].state), ("$ dotnet build\n2 errors", StepState::Failed));
        assert!(t.changed.contains("B.cs"), "but what it changed counts");
    }

    #[test]
    fn asking_and_answering() {
        let mut t = task();
        t.handle(&json!({"type": "control_request", "request_id": "1", "request": {"subtype": "can_use_tool", "tool_name": "Bash",
            "input": {"command": "dotnet build"},
            "permission_suggestions": [{"type": "addRules", "rules": [{"toolName": "Bash", "ruleContent": "dotnet build"}], "behavior": "allow", "destination": "localSettings"}]}}));
        assert_eq!(t.status, Status::NeedsYou);
        assert!(t.status.is_busy(), "its folder isn't free meanwhile");
        let a = &t.asks[0];
        assert_eq!(a.detail(), ("dotnet build".into(), false));
        assert_eq!(a.always().1, ["Bash(dotnet build)"]);
        let r = a.response(&Answer::Always);
        assert_eq!(r["updatedPermissions"][0]["destination"], "session", "never saved to the user's settings");
        assert_eq!(a.response(&Answer::No("no".into())), json!({"behavior": "deny", "message": "no"}));
        // Without a suggestion, only that very command.
        let plain = Ask { suggestions: Vec::new(), ..a.clone() };
        assert_eq!(plain.always().1, ["Bash(dotnet build)"]);

        let q = Ask {
            id: "2".into(),
            tool: "AskUserQuestion".into(),
            input: json!({"questions": [{"question": "Which?", "options": [{"label": "A", "description": "a"}, {"label": "B"}], "multiSelect": false}]}),
            suggestions: Vec::new(),
        };
        assert_eq!(q.questions()[0].options[0], ("A".to_owned(), "a".to_owned()));
        assert_eq!(q.response(&Answer::Choices(vec!["B".into()]))["updatedInput"]["answers"], json!({"Which?": "B"}));
    }

    #[test]
    fn the_newest_extension_is_used() {
        assert!(extension_version("anthropic.claude-code-2.1.358-win32-x64") > extension_version("anthropic.claude-code-2.1.99"));
        assert_eq!(extension_version("anthropic.other-1.0.0"), None);
    }

    #[test]
    fn the_log_note_reads_back() {
        let mut t = task();
        t.session = Some("abc".into());
        t.rounds[0].steps = vec![Step::new("Read", "Assets/Roll.cs"), Step::say("Looking at **the** roll:\n\n- one\n## Steps\n  - two")];
        t.rounds[0].result = Some("Done it.".into());
        t.rounds.push(Round {
            prompt: "Also the HUD".into(),
            steps: vec![Step::new("Edit", "Hud.cs"), Step { about: "Build it · fast".into(), ..Step::new("Run", "dotnet build") }],
            result: None,
        });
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
        assert_eq!(parse_steps("- *Old style*\n- Read `a`"), [Step::say("Old style"), Step::new("Read", "a")]);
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
            assert!(start.elapsed() < Duration::from_secs(20), "timed out waiting for {what}: {:?}", tasks.tasks.values().map(|t| (&t.path, t.status, &t.error, &t.asks, t.rounds.last().map(|r| &r.prompt), t.proc.is_some())).collect::<Vec<_>>());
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
        for (name, place, after) in [("a", Place::Project, None), ("b", Place::Project, Some("_claude/a.md")), ("c", Place::OwnCopy, None), ("e", Place::Project, None)] {
            let path = format!("_claude/{name}.md");
            tasks.create(&path, "now".into());
            let t = tasks.get_mut(&path).unwrap();
            t.place = place;
            t.after = after.map(str::to_owned).into_iter().collect();
            t.setup.mode = Mode::Edits; // it asks before running things
            t.results = Some(vault.join("_tasks").join("results").join(name));
            let prompt = format!("Task {name}");
            tasks.run(&path, &prompt, &prompt, "(context)", String::new());
        }
        assert_eq!(tasks.get("_claude/a.md").unwrap().status, Status::Running);
        assert_eq!(tasks.get("_claude/b.md").unwrap().status, Status::Queued, "b waits for a");
        assert_eq!(tasks.get("_claude/c.md").unwrap().status, Status::Preparing, "c makes its own copy");
        assert_eq!(tasks.get("_claude/e.md").unwrap().status, Status::Running, "e runs alongside a");

        // Something to add while it works.
        wait_until(&mut tasks, "a to say something", |t| !t.get("_claude/a.md").unwrap().rounds[0].steps.is_empty());
        tasks.get_mut("_claude/a.md").unwrap().draft = "and the HUD".into();
        tasks.reply("_claude/a.md", "");

        // a asks to run a command, and keeps its folder while it waits.
        wait_until(&mut tasks, "a to ask", |t| t.get("_claude/a.md").unwrap().status == Status::NeedsYou);
        assert_eq!(tasks.get("_claude/b.md").unwrap().status, Status::Queued);
        let shared = std::fs::read_to_string(vault.join(".workspace").join("claude").join("tasks.md")).unwrap();
        assert!(shared.contains("## Task a (needs you)") && shared.contains("fake_output.txt"), "{shared}");
        let ask = tasks.get("_claude/a.md").unwrap().asks[0].id.clone();
        tasks.answer("_claude/a.md", &ask, Answer::Always);
        wait_until(&mut tasks, "b to get its turn", |t| t.get("_claude/b.md").unwrap().status == Status::Running);
        let a = tasks.get("_claude/a.md").unwrap();
        assert_eq!(a.status, Status::Done, "{:?}", a.error);
        assert_eq!(a.allowed, ["Bash(echo build)"]);
        assert_eq!(a.rounds.len(), 2);
        assert_eq!(a.rounds[1].result.as_deref(), Some("Built it. Everything passes. Also: and the HUD"));
        let edit = a.rounds.iter().flat_map(|r| &r.steps).find(|s| s.verb == "Edit").unwrap();
        assert!(edit.diff && edit.detail.contains("+edited by the fake task"), "{edit:?}");

        // The others may not; b is told what to do instead.
        for n in ["b", "c", "e"] {
            let path = format!("_claude/{n}.md");
            wait_until(&mut tasks, "the others to ask", |t| t.get(&path).unwrap().status == Status::NeedsYou);
            if n == "b" {
                tasks.get_mut(&path).unwrap().draft = "leave building to me".into();
                tasks.reply(&path, "");
            } else {
                let ask = tasks.get(&path).unwrap().asks[0].id.clone();
                tasks.answer(&path, &ask, Answer::No("no".into()));
            }
        }
        wait_until(&mut tasks, "everything to finish", |t| t.busy().next().is_none());
        let b = tasks.get("_claude/b.md").unwrap();
        assert_eq!(b.rounds.last().unwrap().result.as_deref(), Some("I didn't build it."));
        assert!(b.rounds.iter().flat_map(|r| &r.steps).any(|s| s.state == StepState::Failed && s.detail.contains("leave building to me")));

        // The conversation goes on in the same process, and after it has gone.
        for (again, prompt) in ["more", "and more"].into_iter().enumerate() {
            if again == 1 {
                kill(tasks.get_mut("_claude/a.md").unwrap());
            }
            tasks.get_mut("_claude/a.md").unwrap().draft = prompt.into();
            tasks.reply("_claude/a.md", "");
            wait_until(&mut tasks, "the next answer", |t| t.busy().next().is_none());
            assert_eq!(tasks.get("_claude/a.md").unwrap().rounds.last().unwrap().result.as_deref(), Some("Built it. Everything passes."));
        }

        // Stopping it ends what it's doing, not the conversation.
        tasks.get_mut("_claude/b.md").unwrap().draft = "SLOW".into();
        tasks.reply("_claude/b.md", "");
        wait_until(&mut tasks, "b to start", |t| !t.get("_claude/b.md").unwrap().rounds.last().unwrap().steps.is_empty());
        tasks.stop("_claude/b.md");
        assert_eq!(tasks.get("_claude/b.md").unwrap().status, Status::Stopped);
        wait_until(&mut tasks, "b to have stopped", |t| t.get("_claude/b.md").unwrap().proc.is_none());
        let b = tasks.get("_claude/b.md").unwrap();
        assert_eq!((b.status, b.error.as_deref()), (Status::Stopped, None));

        // Claude works on while the app is closed, and is there when it opens again: here
        // it's asked something, and closed before it's answered.
        tasks.get_mut("_claude/b.md").unwrap().draft = "TWO more".into();
        tasks.reply("_claude/b.md", "");
        tasks.get_mut("_claude/a.md").unwrap().draft = "alongside b".into();
        tasks.reply("_claude/a.md", "");
        assert_eq!(tasks.get("_claude/a.md").unwrap().status, Status::Running, "replies don't wait for other tasks");
        for (name, after) in [("d", "_claude/b.md"), ("f", "_claude/b.md")] {
            let path = format!("_claude/{name}.md");
            tasks.create(&path, "now".into());
            let t = tasks.get_mut(&path).unwrap();
            t.after = vec![after.to_owned()];
            t.setup.allow.push(claude_info::COMMANDS.into());
            tasks.run(&path, name, name, "(context)", String::new());
            assert_eq!(tasks.get(&path).unwrap().status, Status::Queued);
        }
        tasks.start_now("_claude/f.md");
        assert_eq!(tasks.get("_claude/f.md").unwrap().status, Status::Running);
        wait_until(&mut tasks, "b to say something", |t| !t.get("_claude/b.md").unwrap().rounds.last().unwrap().steps.is_empty());
        let other = Tasks::new(egui::Context::default(), vault.clone());
        assert!(other.get("_claude/b.md").unwrap().elsewhere, "one window at a time");
        drop(other);
        drop(tasks);
        std::thread::sleep(Duration::from_millis(1500));
        let mut tasks = Tasks::new(egui::Context::default(), vault.clone());
        let b = tasks.get("_claude/b.md").unwrap();
        assert_eq!((b.status, b.rounds.last().unwrap().prompt.as_str(), b.elsewhere), (Status::Running, "TWO more", false));
        assert!(b.rounds.iter().flat_map(|r| &r.steps).any(|s| s.diff), "diffs are still there");
        wait_until(&mut tasks, "both questions", |t| t.get("_claude/b.md").unwrap().asks.len() == 2);
        assert_eq!(tasks.get("_claude/d.md").unwrap().status, Status::Queued, "it still waits for b");
        tasks.allow_waiting("_claude/b.md", &Answer::Once);
        wait_until(&mut tasks, "b to ask about building", |t| t.get("_claude/b.md").unwrap().status == Status::NeedsYou);
        let ask = tasks.get("_claude/b.md").unwrap().asks[0].id.clone();
        tasks.answer("_claude/b.md", &ask, Answer::Kit(claude_info::COMMANDS.into()));
        wait_until(&mut tasks, "b and then d to finish", |t| t.busy().next().is_none());
        for n in ["a", "b", "d", "f"] {
            let t = tasks.get(&format!("_claude/{n}.md")).unwrap();
            assert_eq!(t.rounds.last().unwrap().result.as_deref(), Some("Built it. Everything passes."), "{n}: {:?}", t.error);
        }
        // From now on it may run anything.
        tasks.get_mut("_claude/b.md").unwrap().draft = "TWO HELP".into();
        tasks.reply("_claude/b.md", "");
        wait_until(&mut tasks, "b to finish without asking", |t| t.get("_claude/b.md").unwrap().status == Status::Done && t.get("_claude/b.md").unwrap().info.parts.len() == 2);
        let b = tasks.get("_claude/b.md").unwrap();
        assert_eq!((b.info.helpers.len(), b.info.helpers[0].state, b.info.window), (1, StepState::Done, 200_000));
        assert_eq!(b.info.warm_minutes(), Some(60));

        // A plan is approved first, and then it gets on with it.
        let plan = Setup { mode: Mode::Plan, ..tasks.get("_claude/a.md").unwrap().setup.clone() };
        tasks.set_setup("_claude/a.md", plan);
        tasks.get_mut("_claude/a.md").unwrap().draft = "plan it".into();
        tasks.reply("_claude/a.md", "");
        wait_until(&mut tasks, "the plan", |t| t.get("_claude/a.md").unwrap().status == Status::NeedsYou);
        let ask = tasks.get("_claude/a.md").unwrap().asks[0].clone();
        assert!(ask.plan().unwrap().contains("Edit the file") && !ask.is_permission());
        tasks.answer("_claude/a.md", &ask.id, Answer::Go(Mode::Auto));
        wait_until(&mut tasks, "a to finish by itself", |t| t.busy().next().is_none());
        let a = tasks.get("_claude/a.md").unwrap();
        assert_eq!((a.status, a.setup.mode), (Status::Done, Mode::Auto));

        // c worked in its own copy, which has the uncommitted edit; applying brings its change over.
        let c = tasks.get("_claude/c.md").unwrap();
        let copy = c.copy.clone().expect("c has a copy");
        assert_eq!(c.folder(), copy.path);
        assert_eq!(std::fs::read_to_string(copy.path.join("Docs").join("Home.md")).unwrap().replace("\r\n", "\n"), "home, edited\n");
        let before = std::fs::read_to_string(repo.join("fake_output.txt")).unwrap();
        assert_eq!(before.lines().count(), 11, "a (five times), b (three times), d, e and f wrote here, c didn't");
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

        // Nothing of the runs is left once they're over.
        for n in ["a", "b", "c", "d", "e", "f"] {
            tasks.forget(&format!("_claude/{n}.md"));
        }
        drop(tasks);
        host::sweep(&vault);
        let left: Vec<_> = std::fs::read_dir(host::runs_dir(&vault)).unwrap().flatten().filter(|d| d.path().join("state.json").exists()).collect();
        assert!(left.is_empty(), "{left:?}");
        let _ = std::fs::remove_dir_all(&root);
    }
}
