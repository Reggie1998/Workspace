//! What there is to know and choose about Claude: models, effort, how much it may do by
//! itself, how full its context is, its helpers, its commands, and the account's limits.

use std::path::Path;
use std::process::Stdio;
use std::sync::mpsc::channel;
use std::time::{Duration, Instant, SystemTime};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::claude::StepState;

/// What Claude does without asking.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Mode {
    #[default]
    Auto,
    Plan,
    Edits,
    Ask,
}

impl Mode {
    pub const ALL: [Mode; 4] = [Mode::Auto, Mode::Plan, Mode::Edits, Mode::Ask];

    pub fn label(self) -> &'static str {
        match self {
            Mode::Auto => "Auto",
            Mode::Plan => "Plan first",
            Mode::Edits => "Edit files",
            Mode::Ask => "Ask first",
        }
    }

    pub fn about(self) -> &'static str {
        match self {
            Mode::Auto => "Gets on with it. Claude Code checks each action itself, and holds back what looks risky.",
            Mode::Plan => "Looks around and writes a plan, and changes nothing until you approve it.",
            Mode::Edits => "Changes files freely, and asks before running commands.",
            Mode::Ask => "Asks before every change and command.",
        }
    }

    /// Claude Code's name for it.
    pub fn key(self) -> &'static str {
        match self {
            Mode::Auto => "auto",
            Mode::Plan => "plan",
            Mode::Edits => "acceptEdits",
            Mode::Ask => "default",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|m| m.key() == s)
    }
}

/// How a conversation is run. An empty model or effort: as Claude Code is set up.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Setup {
    pub model: String,
    pub effort: String,
    pub mode: Mode,
    /// What it may use without asking, whatever the mode: see [`rules`].
    pub allow: Vec<String>,
}

pub const COMMANDS: &str = "commands";
pub const UNITY: &str = "unity";
pub const WEB: &str = "web";

impl Default for Setup {
    fn default() -> Self {
        Self { model: String::new(), effort: String::new(), mode: Mode::Auto, allow: vec![UNITY.into(), "mcp:blender".into()] }
    }
}

/// Claude Code's permission rules for something that's allowed as a whole.
pub fn rules(kit: &str) -> Vec<String> {
    match kit {
        COMMANDS => vec!["Bash".into(), "PowerShell".into()],
        UNITY => vec!["Bash(unity *)".into(), "PowerShell(unity *)".into()],
        WEB => vec!["WebFetch".into(), "WebSearch".into()],
        _ => kit.strip_prefix("mcp:").map(|s| format!("mcp__{s}")).into_iter().collect(),
    }
}

/// What a tool belongs to.
pub fn kit_of(tool: &str) -> Option<String> {
    match tool {
        "Bash" | "PowerShell" => Some(COMMANDS.into()),
        "WebFetch" | "WebSearch" => Some(WEB.into()),
        _ => tool.strip_prefix("mcp__").and_then(|t| t.split_once("__")).map(|(s, _)| format!("mcp:{s}")),
    }
}

/// "all commands", "everything in Blender"
pub fn kit_label(kit: &str) -> String {
    match kit {
        COMMANDS => "all commands".into(),
        UNITY => "Unity".into(),
        WEB => "the web".into(),
        _ => capital(&kit.strip_prefix("mcp:").unwrap_or(kit).replace(['_', '-'], " ")),
    }
}

/// An agent Claude started to help it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Helper {
    pub id: String,
    pub kind: String,
    pub about: String,
    pub doing: String,
    pub tokens: u64,
    pub state: StepState,
}

/// What a conversation is like right now.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Info {
    /// The model that's answering (its full id).
    pub model: String,
    /// Tokens in its context, of how many that fit, and what they are.
    pub context: u64,
    pub window: u64,
    pub parts: Vec<(String, u64)>,
    /// What it would have cost through the API, in dollars.
    pub cost: f64,
    /// Until when Claude still has the conversation at hand (a reply after that uses more
    /// of the limits).
    pub warm_until: Option<SystemTime>,
    pub compacting: bool,
    pub helpers: Vec<Helper>,
    /// Answers to commands like `/context`, which are sent again after compacting.
    pub answers: Vec<String>,
}

impl Info {
    pub fn fill(&self) -> Option<f32> {
        (self.window > 0).then(|| (self.context as f32 / self.window as f32).clamp(0.0, 1.0))
    }

    pub fn warm_minutes(&self) -> Option<u64> {
        let left = self.warm_until?.duration_since(SystemTime::now()).ok()?;
        Some(left.as_secs().div_ceil(60))
    }

    pub fn helping(&self) -> usize {
        self.helpers.iter().filter(|h| h.state == StepState::Running).count()
    }

    /// An answer's own account of what it was given.
    pub fn take_usage(&mut self, u: &Value) {
        let n = |k: &str| u[k].as_u64().unwrap_or(0);
        let all = n("input_tokens") + n("cache_read_input_tokens") + n("cache_creation_input_tokens") + n("output_tokens");
        if all == 0 {
            return; // a command, not an answer
        }
        self.context = all;
        // Kept for an hour or for five minutes; reading it starts that again.
        let hour = u["cache_creation"]["ephemeral_1h_input_tokens"].as_u64().unwrap_or(0) > 0;
        let short = u["cache_creation"]["ephemeral_5m_input_tokens"].as_u64().unwrap_or(0) > 0;
        if hour || short {
            self.warm_until = Some(SystemTime::now() + Duration::from_secs(if hour { 3600 } else { 300 }));
        }
    }

    pub fn take_context(&mut self, r: &Value) {
        let Some(total) = r["totalTokens"].as_u64() else { return };
        self.context = total;
        self.window = r["maxTokens"].as_u64().unwrap_or(0);
        self.parts = r["categories"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|c| c["kind"] == "used")
            .filter_map(|c| Some((c["name"].as_str()?.to_owned(), c["tokens"].as_u64()?)))
            .filter(|(_, n)| *n > 0)
            .collect();
    }

    /// Helpers starting, getting on, and finishing.
    pub fn take_helper(&mut self, v: &Value) {
        let text = |k: &str| v[k].as_str().unwrap_or("").to_owned();
        let id = text("task_id");
        if v["subtype"] == "task_started" {
            if v["task_type"] == "local_agent" {
                let h = Helper { id, kind: text("subagent_type"), about: text("description"), state: StepState::Running, ..Default::default() };
                self.helpers.push(h);
            }
            return;
        }
        let Some(h) = self.helpers.iter_mut().find(|h| h.id == id) else { return };
        if let Some(n) = v["usage"]["total_tokens"].as_u64() {
            h.tokens = n;
        }
        match v["subtype"].as_str() {
            Some("task_progress") => h.doing = text("description"),
            Some("task_notification") => {
                h.doing.clear();
                h.state = if v["status"] == "completed" { StepState::Done } else { StepState::Failed };
            }
            _ => {}
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Model {
    pub value: String,
    pub name: String,
    pub about: String,
    /// What it stands for right now (`claude-…`).
    pub id: String,
    pub efforts: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Command {
    pub name: String,
    pub about: String,
    /// What can be written after it.
    pub hint: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Limit {
    pub name: String,
    pub percent: f32,
    pub resets: String,
}

/// What Claude Code offers in this project.
#[derive(Clone, Debug, Default)]
pub struct Catalog {
    pub models: Vec<Model>,
    pub commands: Vec<Command>,
    /// (name, what it's for)
    pub agents: Vec<(String, String)>,
    pub limits: Vec<Limit>,
    /// Programs it's connected to (MCP servers), and whether they answered.
    pub servers: Vec<(String, bool)>,
    /// What's used when nothing is chosen.
    pub model: String,
    pub effort: String,
    pub at: Option<Instant>,
}

fn text(v: &Value, k: &str) -> String {
    v[k].as_str().unwrap_or("").to_owned()
}

impl Catalog {
    /// From Claude Code's answer to `initialize`.
    pub fn learn(&mut self, r: &Value) {
        let list = |k: &str| r[k].as_array().cloned().unwrap_or_default();
        let models = list("models");
        if models.is_empty() {
            return;
        }
        let efforts = |m: &Value| m["supportedEffortLevels"].as_array().into_iter().flatten().filter_map(|e| Some(e.as_str()?.to_owned())).collect();
        self.models = models
            .iter()
            .map(|m| Model { value: text(m, "value"), name: text(m, "displayName"), about: text(m, "description"), id: text(m, "resolvedModel"), efforts: efforts(m) })
            .collect();
        self.commands = list("commands").iter().map(|c| Command { name: text(c, "name"), about: text(c, "description"), hint: text(c, "argumentHint") }).collect();
        self.agents = list("agents").iter().map(|a| (text(a, "name"), text(a, "description"))).collect();
    }

    fn learn_settings(&mut self, r: &Value) {
        self.model = text(&r["applied"], "model");
        self.effort = text(&r["applied"], "effort");
    }

    fn learn_usage(&mut self, r: &Value) {
        self.limits = r["rate_limits"]["limits"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|l| {
                let name = match l["kind"].as_str()? {
                    "session" => "5 hours".to_owned(),
                    "weekly_all" => "Week".to_owned(),
                    _ => format!("Week, {}", l["scope"]["model"]["display_name"].as_str()?),
                };
                Some(Limit { name, percent: l["percent"].as_f64()? as f32, resets: l["resets_at"].as_str().and_then(when).unwrap_or_default() })
            })
            .collect();
    }

    /// Returns whether some are still connecting.
    fn learn_servers(&mut self, r: &Value) -> bool {
        let list = r["mcpServers"].as_array().cloned().unwrap_or_default();
        self.servers = list.iter().map(|s| (text(s, "name"), s["status"] == "connected")).collect();
        list.iter().any(|s| s["status"] == "pending")
    }

    /// The model a conversation uses, or would.
    pub fn model_for(&self, setup: &Setup, info: Option<&Info>) -> Option<&Model> {
        let by_id = |id: &str| (!id.is_empty()).then(|| self.models.iter().rev().find(|m| m.id == id && m.value != "default")).flatten();
        let chosen = self.models.iter().find(|m| m.value == setup.model && m.value != "default");
        chosen.or_else(|| info.and_then(|i| by_id(&i.model))).or_else(|| by_id(&self.model))
    }

    /// "Opus 5.6 · High"
    pub fn model_label(&self, setup: &Setup, info: Option<&Info>) -> String {
        let m = self.model_for(setup, info);
        let name = m.map(|m| m.name.clone()).or_else(|| info.map(|i| i.model.clone())).filter(|n| !n.is_empty()).unwrap_or_else(|| "Model".into());
        let effort = if setup.effort.is_empty() { &self.effort } else { &setup.effort };
        if effort.is_empty() || m.is_some_and(|m| m.efforts.is_empty()) { name } else { format!("{name} · {}", capital(effort)) }
    }
}

pub fn capital(s: &str) -> String {
    let mut c = s.chars();
    c.next().map_or(String::new(), |f| f.to_uppercase().chain(c).collect())
}

/// 45331 → "45k"
pub fn short(n: u64) -> String {
    match n {
        0..1000 => n.to_string(),
        1000..1_000_000 => format!("{}k", (n + 500) / 1000),
        _ => format!("{:.1}M", n as f64 / 1e6).replace(".0M", "M"),
    }
}

/// A moment as the user's clock has it: "18:50", or "Tue 03:00" if it isn't today.
fn when(t: &str) -> Option<String> {
    let t = chrono::DateTime::parse_from_rfc3339(t).ok()?.with_timezone(&chrono::Local);
    let today = t.date_naive() == chrono::Local::now().date_naive();
    Some(t.format(if today { "%H:%M" } else { "%a %H:%M" }).to_string())
}

/// Ask Claude Code what it offers, without saying anything to Claude: this is free.
/// Takes a few seconds (it connects to Blender and the like), so call it off the UI thread.
/// Without `all`, only how much of the limits is used.
pub fn ask(program: &Path, folder: &Path, all: bool) -> Option<Catalog> {
    use std::io::{BufRead, BufReader, Write};
    let mut child = crate::claude::quiet(program)
        .args(["-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose"])
        .arg("--no-session-persistence")
        .args(if all { None } else { Some("--strict-mcp-config") })
        .current_dir(folder)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut stdin = child.stdin.take()?;
    let mut question = |q: &str| {
        let _ = writeln!(stdin, "{}", json!({"type": "control_request", "request_id": q, "request": {"subtype": q}})).and_then(|()| stdin.flush());
    };
    let questions: &[&str] = if all { &["initialize", "get_settings", "get_usage", "mcp_status"] } else { &["get_usage"] };
    for q in questions {
        question(q);
    }
    let (tx, rx) = channel();
    let stdout = child.stdout.take()?;
    std::thread::spawn(move || {
        for l in BufReader::new(stdout).lines().map_while(Result::ok) {
            if let Ok(v) = serde_json::from_str::<Value>(&l)
                && v["type"] == "control_response"
                && tx.send(v).is_err()
            {
                break;
            }
        }
    });
    let mut c = Catalog::default();
    let since = Instant::now();
    let mut left = questions.len();
    while left > 0 {
        let Ok(v) = rx.recv_timeout(Duration::from_secs(20).saturating_sub(since.elapsed())) else { break };
        let r = &v["response"]["response"];
        left -= 1;
        match v["response"]["request_id"].as_str() {
            Some("initialize") => c.learn(r),
            Some("get_settings") => c.learn_settings(r),
            Some("get_usage") => c.learn_usage(r),
            _ => {
                let pending = c.learn_servers(r);
                if pending && since.elapsed() < Duration::from_secs(12) {
                    std::thread::sleep(Duration::from_millis(500));
                    question("mcp_status");
                    left += 1;
                }
            }
        }
    }
    drop(stdin);
    let since = Instant::now();
    while since.elapsed() < Duration::from_secs(3) && matches!(child.try_wait(), Ok(None)) {
        std::thread::sleep(Duration::from_millis(50));
    }
    let _ = child.kill();
    let _ = child.wait();
    Some(c)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_claude_code_reports() {
        let mut c = Catalog::default();
        c.learn(&json!({"models": [
            {"value": "default", "resolvedModel": "claude-opus-5-6", "displayName": "Default (recommended)", "supportedEffortLevels": ["low", "high"]},
            {"value": "opus", "resolvedModel": "claude-opus-5-6", "displayName": "Opus 5.6", "supportedEffortLevels": ["low", "high"]},
            {"value": "haiku", "resolvedModel": "claude-haiku-5-5", "displayName": "Haiku 5.5"}],
            "commands": [{"name": "compact", "description": "Free up context", "argumentHint": "<what to keep>"}],
            "agents": [{"name": "Explore", "description": "Searches"}]}));
        c.learn_settings(&json!({"applied": {"model": "claude-opus-5-6", "effort": "high"}}));
        c.learn_usage(&json!({"rate_limits": {"limits": [
            {"kind": "session", "percent": 15, "resets_at": "2027-01-01T17:50:00+00:00", "scope": null},
            {"kind": "weekly_scoped", "percent": 3, "resets_at": null, "scope": {"model": {"display_name": "Fable"}}}]}}));
        assert_eq!(c.model_label(&Setup::default(), None), "Opus 5.6 · High");
        let low = Setup { effort: "low".into(), ..Default::default() };
        assert_eq!(c.model_label(&low, None), "Opus 5.6 · Low");
        let haiku = Setup { model: "haiku".into(), ..Default::default() };
        assert_eq!(c.model_label(&haiku, None), "Haiku 5.5", "it has no effort to set");
        let info = Info { model: "claude-haiku-5-5".into(), ..Default::default() };
        assert_eq!(c.model_label(&Setup::default(), Some(&info)), "Haiku 5.5");
        assert_eq!(c.limits.iter().map(|l| (l.name.as_str(), l.percent)).collect::<Vec<_>>(), [("5 hours", 15.0), ("Week, Fable", 3.0)]);
        assert_eq!([short(950), short(45_331), short(1_000_000)], ["950", "45k", "1M"]);
        assert_eq!(kit_of("mcp__blender__render").as_deref(), Some("mcp:blender"));
        assert_eq!((rules("mcp:blender"), kit_label("mcp:blender")), (vec!["mcp__blender".to_owned()], "Blender".to_owned()));
        assert_eq!((kit_of("PowerShell").as_deref(), kit_of("Edit")), (Some(COMMANDS), None));
        assert!(Mode::ALL.iter().all(|m| Mode::parse(m.key()) == Some(*m)));
    }

    #[test]
    fn context_and_helpers() {
        let mut i = Info::default();
        i.take_usage(&json!({"input_tokens": 2, "cache_read_input_tokens": 900, "cache_creation_input_tokens": 98, "output_tokens": 0, "cache_creation": {"ephemeral_1h_input_tokens": 98}}));
        assert_eq!((i.context, i.fill(), i.warm_minutes()), (1000, None, Some(60)));
        i.take_usage(&json!({"input_tokens": 0, "output_tokens": 0}));
        assert_eq!(i.context, 1000, "commands don't count");
        i.take_context(&json!({"totalTokens": 2000, "maxTokens": 8000, "categories": [{"name": "Messages", "tokens": 1500, "kind": "used"}, {"name": "Free space", "tokens": 6000, "kind": "free"}]}));
        assert_eq!((i.fill(), i.parts.len()), (Some(0.25), 1));
        i.take_helper(&json!({"subtype": "task_started", "task_id": "x", "task_type": "local_agent", "subagent_type": "Explore", "description": "Find it"}));
        i.take_helper(&json!({"subtype": "task_started", "task_id": "y", "task_type": "local_bash", "description": "npm run dev"}));
        i.take_helper(&json!({"subtype": "task_progress", "task_id": "x", "description": "Reading a.rs", "usage": {"total_tokens": 20}}));
        assert_eq!((i.helpers.len(), i.helping(), i.helpers[0].doing.as_str(), i.helpers[0].tokens), (1, 1, "Reading a.rs", 20));
        i.take_helper(&json!({"subtype": "task_notification", "task_id": "x", "status": "completed"}));
        assert_eq!((i.helping(), i.helpers[0].state), (0, StepState::Done));
    }

    /// Asks nothing of Claude itself, only of Claude Code.
    #[test]
    #[ignore = "runs the real Claude Code"]
    fn the_real_claude_tells_about_itself() {
        let l = crate::claude::find_claude().expect("Claude Code is installed");
        let c = ask(&l.program, &std::env::temp_dir(), true).expect("an answer");
        let models: Vec<_> = c.models.iter().map(|m| (&m.name, m.efforts.len())).collect();
        println!("{} · {} commands · {} agents\n{models:?}\n{:?}\n{:?}", c.model_label(&Setup::default(), None), c.commands.len(), c.agents.len(), c.limits, c.servers);
        assert!(c.models.len() > 1 && !c.commands.is_empty() && !c.agents.is_empty() && !c.limits.is_empty());
        let less = ask(&l.program, &std::env::temp_dir(), false).expect("an answer");
        assert!(!less.limits.is_empty() && less.models.is_empty());
    }
}
