//! Tasks and GitHub issues, through the GitHub CLI (`gh`), which already knows who you
//! are. One sync compares each linked task with its issue and the state they last
//! agreed on, so an edit on either side reaches the other and a clash is never
//! settled by guessing. Runs on its own thread.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::mpsc::{Receiver, channel};

use eframe::egui;
use serde_json::Value;

use crate::claude::{git, quiet};

/// A task as sent to the sync.
#[derive(Clone, Debug, PartialEq)]
pub struct Local {
    pub path: String,
    /// `None`: make an issue for it.
    pub issue: Option<u64>,
    pub content: Content,
    /// Fingerprint of what both sides last agreed on.
    pub base: Option<u64>,
}

/// What a task and its issue have in common.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Content {
    pub title: String,
    pub body: String,
    pub done: bool,
}

impl Content {
    pub fn new(title: &str, body: &str, done: bool) -> Self {
        Self { title: title.trim().to_owned(), body: body.replace("\r\n", "\n").trim().to_owned(), done }
    }

    /// The same on every machine and version (it's kept in the task's file).
    pub fn print(&self) -> u64 {
        let all = format!("{}\n{}\n{}", self.title, self.done, self.body);
        all.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Issue {
    pub number: u64,
    pub content: Content,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Same,
    /// The issue changed: bring it here.
    Pull,
    /// The task changed: send it.
    Push,
    /// Both did.
    Clash,
}

pub fn decide(base: Option<u64>, local: u64, remote: u64) -> Step {
    match base {
        _ if local == remote => Step::Same,
        Some(b) if b == local => Step::Pull,
        Some(b) if b == remote => Step::Push,
        _ => Step::Clash,
    }
}

/// What a sync found or did, applied on the UI thread.
#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    /// Task and issue now agree on this. `number`: the issue, when it was just made.
    Agreed { path: String, number: u64, print: u64 },
    Pulled { path: String, was: u64, content: Content },
    Clash { path: String, remote: Content },
    /// An open issue with no task yet.
    New(Issue),
    Failed(String),
}

pub struct Done {
    pub repo: String,
    pub outcomes: Vec<Outcome>,
    /// It couldn't run at all.
    pub error: Option<String>,
}

/// `owner/name` of a GitHub remote.
pub fn repo_of(url: &str) -> Option<String> {
    let url = url.trim().trim_end_matches('/');
    let rest = url.split_once("github.com").map(|(_, r)| r)?;
    let path = rest.trim_start_matches([':', '/']).trim_end_matches(".git");
    let mut parts = path.split('/');
    match (parts.next(), parts.next(), parts.next()) {
        (Some(o), Some(n), None) if !o.is_empty() && !n.is_empty() => Some(format!("{o}/{n}")),
        _ => None,
    }
}

pub fn project_repo(project: &Path) -> Option<String> {
    repo_of(&git(project, &["remote", "get-url", "origin"], None).ok()?)
}

fn find_gh() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("WORKSPACE_GH") {
        return Some(p.into());
    }
    let name = if cfg!(windows) { "gh.exe" } else { "gh" };
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default();
    if let Some(p) = std::env::var_os("ProgramFiles") {
        dirs.push(PathBuf::from(p).join("GitHub CLI"));
    }
    dirs.extend(["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from));
    dirs.iter().map(|d| d.join(name)).find(|p| p.is_file())
}

const NO_GH: &str = "The GitHub CLI isn't installed. Install it from cli.github.com, then run `gh auth login` in a terminal.";
pub const SIGN_IN: &str = "Not signed in to GitHub. Run `gh auth login` in a terminal, then sync again.";

struct Gh {
    program: PathBuf,
    repo: String,
}

impl Gh {
    fn run(&self, args: &[String], input: Option<&str>) -> Result<String, String> {
        let mut c = quiet(&self.program);
        c.args(args).arg("--repo").arg(&self.repo);
        c.env("GH_PROMPT_DISABLED", "1").env("NO_COLOR", "1");
        c.stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() }).stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = c.spawn().map_err(|e| format!("Couldn't run the GitHub CLI: {e}"))?;
        if let (Some(text), Some(mut stdin)) = (input, child.stdin.take()) {
            stdin.write_all(text.as_bytes()).map_err(|e| e.to_string())?;
        }
        let out = child.wait_with_output().map_err(|e| e.to_string())?;
        if out.status.success() {
            return Ok(String::from_utf8_lossy(&out.stdout).into_owned());
        }
        let err = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        Err(if err.contains("gh auth login") || err.contains("HTTP 401") { SIGN_IN.to_owned() } else { format!("GitHub: {err}") })
    }

    fn issues(&self) -> Result<Vec<Issue>, String> {
        let args = ["issue", "list", "--state", "all", "--limit", "1000", "--json", "number,title,body,state"].map(str::to_owned);
        let v: Value = serde_json::from_str(&self.run(&args, None)?).map_err(|e| format!("GitHub: {e}"))?;
        Ok(v.as_array().into_iter().flatten().filter_map(issue).collect())
    }

    fn create(&self, c: &Content) -> Result<u64, String> {
        let args = ["issue".into(), "create".into(), format!("--title={}", c.title), "--body-file=-".into()];
        let out = self.run(&args, Some(&c.body))?;
        out.trim().rsplit('/').next().and_then(|n| n.parse().ok()).ok_or_else(|| format!("GitHub: unexpected answer: {}", out.trim()))
    }

    /// Send only what differs.
    fn update(&self, number: u64, c: &Content, was: &Content) -> Result<(), String> {
        let n = number.to_string();
        if c.title != was.title || c.body != was.body {
            let args = ["issue".into(), "edit".into(), n.clone(), format!("--title={}", c.title), "--body-file=-".into()];
            self.run(&args, Some(&c.body))?;
        }
        if c.done != was.done {
            self.run(&["issue".into(), if c.done { "close" } else { "reopen" }.into(), n], None)?;
        }
        Ok(())
    }
}

fn issue(v: &Value) -> Option<Issue> {
    Some(Issue {
        number: v["number"].as_u64()?,
        content: Content::new(
            v["title"].as_str()?,
            v["body"].as_str().unwrap_or(""),
            v["state"].as_str().is_some_and(|s| s.eq_ignore_ascii_case("closed")),
        ),
    })
}

fn sync(gh: &Gh, locals: Vec<Local>) -> Result<Vec<Outcome>, String> {
    let issues = gh.issues()?;
    let mut out = Vec::new();
    for i in &issues {
        if !i.content.done && !locals.iter().any(|l| l.issue == Some(i.number)) {
            out.push(Outcome::New(i.clone()));
        }
    }
    for l in locals {
        let print = l.content.print();
        let Some(number) = l.issue else {
            out.push(match gh.create(&l.content) {
                // A new issue is open; a finished task's is closed by the next sync.
                Ok(number) => Outcome::Agreed { path: l.path, number, print: Content { done: false, ..l.content }.print() },
                Err(e) => Outcome::Failed(e),
            });
            continue;
        };
        let Some(remote) = issues.iter().find(|i| i.number == number) else {
            out.push(Outcome::Failed(format!("Issue {number} of \"{}\" isn't on GitHub", l.content.title)));
            continue;
        };
        match decide(l.base, print, remote.content.print()) {
            Step::Same if l.base == Some(print) => {}
            Step::Same => out.push(Outcome::Agreed { path: l.path, number, print }),
            Step::Pull => out.push(Outcome::Pulled { path: l.path, was: print, content: remote.content.clone() }),
            Step::Push => out.push(match gh.update(number, &l.content, &remote.content) {
                Ok(()) => Outcome::Agreed { path: l.path, number, print },
                Err(e) => Outcome::Failed(e),
            }),
            Step::Clash => out.push(Outcome::Clash { path: l.path, remote: remote.content.clone() }),
        }
    }
    Ok(out)
}

/// Sync `locals` with the issues of the project's repo, in the background.
pub fn start(project: PathBuf, locals: Vec<Local>, ctx: egui::Context) -> Receiver<Done> {
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        let mut repo = String::new();
        let result = (|| {
            repo = project_repo(&project).ok_or("This project has no GitHub repository (no `origin` remote on github.com).")?;
            let program = find_gh().ok_or(NO_GH)?;
            sync(&Gh { program, repo: repo.clone() }, locals)
        })();
        let (outcomes, error) = match result {
            Ok(o) => (o, None),
            Err(e) => (Vec::new(), Some(e)),
        };
        let _ = tx.send(Done { repo, outcomes, error });
        ctx.request_repaint();
    });
    rx
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remotes_name_their_repo() {
        for url in ["https://github.com/a/b.git", "git@github.com:a/b.git\n", "ssh://git@github.com/a/b", "https://user@github.com/a/b/"] {
            assert_eq!(repo_of(url).as_deref(), Some("a/b"), "{url}");
        }
        assert_eq!(repo_of("https://gitlab.com/a/b.git"), None);
        assert_eq!(repo_of("https://github.com/a"), None);
    }

    #[test]
    fn edits_go_the_right_way() {
        assert_eq!(decide(Some(1), 1, 1), Step::Same);
        assert_eq!(decide(None, 2, 2), Step::Same);
        assert_eq!(decide(Some(1), 1, 2), Step::Pull);
        assert_eq!(decide(Some(1), 2, 1), Step::Push);
        assert_eq!(decide(Some(1), 2, 3), Step::Clash);
        assert_eq!(decide(None, 2, 3), Step::Clash);
    }

    #[test]
    fn line_endings_dont_count_as_edits() {
        assert_eq!(Content::new("T ", "a\r\nb\r\n", false).print(), Content::new("T", "a\nb", false).print());
        assert_ne!(Content::new("T", "a", false).print(), Content::new("T", "a", true).print());
    }

    /// Against a stand-in `gh` in `test-data` that keeps issues in a file (needs Python).
    /// `cargo test -p workspace issues_sync_both_ways -- --ignored`
    #[test]
    #[ignore = "starts processes: needs Python"]
    fn issues_sync_both_ways() {
        let data = Path::new(env!("CARGO_MANIFEST_DIR")).join("test-data");
        let dir = std::env::temp_dir().join(format!("workspace-gh-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = dir.join("issues.json");
        std::fs::write(
            &db,
            r#"[{"number":1,"title":"Old","body":"x","state":"CLOSED"},{"number":2,"title":"Edited there","body":"new\r\ntext","state":"OPEN"},
               {"number":3,"title":"Edited here","body":"","state":"OPEN"},{"number":4,"title":"No task yet","body":"hi","state":"OPEN"},
               {"number":5,"title":"Both","body":"theirs","state":"OPEN"}]"#,
        )
        .unwrap();
        // SAFETY: only this test uses the variable.
        unsafe { std::env::set_var("FAKE_GH_DB", &db) };
        let gh = Gh { program: data.join(if cfg!(windows) { "fake_gh.cmd" } else { "fake_gh.sh" }), repo: "a/b".into() };
        let local = |path: &str, issue, title: &str, body: &str, done, base: Option<Content>| Local {
            path: path.into(),
            issue,
            content: Content::new(title, body, done),
            base: base.map(|b| b.print()),
        };
        let c = |t: &str, b: &str| Content::new(t, b, false);
        let out = sync(
            &gh,
            vec![
                local("there.md", Some(2), "Edited there", "old", false, Some(c("Edited there", "old"))),
                local("here.md", Some(3), "Edited \"here\" & now", "done – ž", true, Some(c("Edited here", ""))),
                local("both.md", Some(5), "Both", "mine", false, Some(c("Both", "was"))),
                local("new.md", None, "--Brand new", "- [ ] it", false, None),
            ],
        )
        .unwrap();
        assert!(out.contains(&Outcome::New(Issue { number: 4, content: c("No task yet", "hi") })), "{out:?}");
        assert!(out.contains(&Outcome::Pulled { path: "there.md".into(), was: c("Edited there", "old").print(), content: c("Edited there", "new\ntext") }));
        assert!(out.contains(&Outcome::Clash { path: "both.md".into(), remote: c("Both", "theirs") }));
        assert!(out.contains(&Outcome::Agreed { path: "new.md".into(), number: 6, print: c("--Brand new", "- [ ] it").print() }), "{out:?}");
        assert_eq!(out.len(), 5, "{out:?}");
        let now = gh.issues().unwrap();
        let get = |n| now.iter().find(|i| i.number == n).unwrap().content.clone();
        assert_eq!(get(3), Content::new("Edited \"here\" & now", "done – ž", true));
        assert_eq!(get(5).body, "theirs", "a clash changes nothing");
        assert_eq!(get(6), c("--Brand new", "- [ ] it"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
