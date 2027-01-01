//! Tasks and the project's GitHub issues: when to sync, and what to do with the answer.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, RichText};

use crate::app::{Action, Stage, View, WorkspaceApp};
use crate::github::{self, Content, Done, Local, Outcome};
use crate::tasks::{self, Card};

/// An edited task is sent this long after the last edit.
const PUSH_DELAY: Duration = Duration::from_secs(5);
/// While the tasks are on screen, look for changes on GitHub this often.
const PULL_EVERY: Duration = Duration::from_secs(120);

#[derive(Clone, Debug, PartialEq)]
pub enum GhCmd {
    Connect,
    Disconnect,
    Sync,
    /// Make an issue for a task.
    Create(String),
    /// Both sides changed: keep the task's text, or the issue's.
    UseMine(String),
    UseTheirs(String),
}

#[derive(Default)]
pub struct GhState {
    running: Option<Receiver<Done>>,
    /// Sync when this comes.
    due: Option<Instant>,
    last: Option<Instant>,
    error: Option<String>,
    /// `owner/name`, once looked up (`Some(None)`: the project isn't on GitHub).
    repo: Option<Option<String>>,
    looking: Option<Receiver<Option<String>>>,
    /// Tasks that changed on both sides, with what the issue says.
    pub clashes: HashMap<String, Content>,
}

/// What a task and its issue share.
fn content(path: &str, text: &str) -> Content {
    let stage = tasks::card(path, text).stage;
    Content::new(tasks::title(text, path), &tasks::body(text), stage == Stage::Done)
}

fn synced(text: &str) -> Option<u64> {
    tasks::prop(text, "synced").and_then(|s| u64::from_str_radix(s, 16).ok())
}

fn set_synced(text: &str, print: u64) -> String {
    tasks::set_prop(text, "synced", Some(&format!("{print:016x}")))
}

/// A task with an issue's title, description and open or closed state.
fn with_content(path: &str, text: &str, c: &Content) -> String {
    let t = tasks::set_body(&tasks::set_title(text, &c.title), &c.body);
    let stage = tasks::card(path, &t).stage;
    let t = match (c.done, stage) {
        (true, s) if s != Stage::Done => tasks::set_prop(&t, "stage", Some(Stage::Done.key())),
        (false, Stage::Done) => tasks::set_prop(&t, "stage", Some(Stage::Todo.key())),
        _ => t,
    };
    set_synced(&t, c.print())
}

impl WorkspaceApp {
    fn project(&self) -> PathBuf {
        self.claude.project()
    }

    pub fn issue_url(&self, n: u64) -> Option<String> {
        self.gh.repo.as_ref()?.as_ref().map(|r| format!("https://github.com/{r}/issues/{n}"))
    }

    /// A task was written: if its issue doesn't know yet, tell it soon.
    pub fn issue_changed(&mut self, path: &str) {
        if !self.vault.state.github_issues {
            return;
        }
        let Some(text) = self.vault.read_text(path, &*self.storage) else { return };
        let card = tasks::card(path, &text);
        if card.wants_issue || card.issue.is_some() && synced(&text) != Some(content(path, &text).print()) {
            self.gh.due = Some(Instant::now() + PUSH_DELAY);
        }
    }

    /// A task is being deleted: its issue stays on GitHub, and doesn't come back as a task.
    pub fn forget_issue(&mut self, path: &str) {
        if tasks::is_task(path)
            && let Some(text) = self.vault.read_text(path, &*self.storage)
            && let Some(n) = tasks::card(path, &text).issue
        {
            self.vault.edit_state(|s| {
                s.github_ignored.insert(n);
            });
        }
    }

    pub fn github_command(&mut self, c: GhCmd) {
        match c {
            GhCmd::Connect => {
                self.vault.edit_state(|s| s.github_issues = true);
                self.start_sync();
            }
            GhCmd::Disconnect => {
                self.vault.edit_state(|s| s.github_issues = false);
                (self.gh.running, self.gh.due, self.gh.error) = (None, None, None);
            }
            GhCmd::Sync => self.start_sync(),
            GhCmd::Create(path) => {
                self.edit_task(&path, |t| tasks::set_prop(t, "issue", Some("new")));
                self.start_sync();
            }
            GhCmd::UseMine(path) => {
                if let Some(remote) = self.gh.clashes.remove(&path) {
                    self.edit_task(&path, |t| set_synced(t, remote.print()));
                    self.start_sync();
                }
            }
            GhCmd::UseTheirs(path) => {
                if let Some(remote) = self.gh.clashes.remove(&path) {
                    self.edit_task(&path, |t| with_content(&path, t, &remote));
                    self.fit_task_name(&path);
                }
            }
        }
    }

    fn start_sync(&mut self) {
        if self.gh.running.is_some() {
            self.gh.due = Some(Instant::now() + Duration::from_secs(1)); // once this one is done
            return;
        }
        self.flush();
        self.gh.due = None;
        let mut locals = Vec::new();
        for c in self.task_cards() {
            if c.issue.is_none() && !c.wants_issue {
                continue;
            }
            if let Some(n) = self.notes.get(&c.path) {
                locals.push(Local { issue: c.issue, content: content(&c.path, &n.text), base: synced(&n.text), path: c.path });
            }
        }
        self.gh.running = Some(github::start(self.project(), locals, self.claude.egui_ctx().clone()));
    }

    pub fn poll_github(&mut self, ctx: &egui::Context) {
        if let Some(rx) = &self.gh.looking {
            match rx.try_recv() {
                Ok(r) => (self.gh.repo, self.gh.looking) = (Some(r), None),
                Err(TryRecvError::Empty) => {}
                Err(_) => self.gh.looking = None,
            }
        } else if self.gh.repo.is_none() && self.view.in_tasks() {
            let (tx, rx) = channel();
            let (project, ctx) = (self.project(), ctx.clone());
            std::thread::spawn(move || {
                let _ = tx.send(github::project_repo(&project));
                ctx.request_repaint();
            });
            self.gh.looking = Some(rx);
        }
        if !self.vault.state.github_issues {
            return;
        }
        match self.gh.running.as_ref().map(|rx| rx.try_recv()) {
            Some(Ok(done)) => {
                self.gh.running = None;
                self.gh.last = Some(Instant::now());
                self.gh.error = done.error;
                if !done.repo.is_empty() {
                    self.gh.repo = Some(Some(done.repo));
                }
                self.take_outcomes(done.outcomes);
            }
            Some(Err(TryRecvError::Disconnected)) => self.gh.running = None,
            Some(Err(TryRecvError::Empty)) => return,
            None => {}
        }
        // Look now and then while the tasks are on screen, and after edits.
        if self.view == View::Tasks && self.gh.due.is_none() {
            let next = self.gh.last.map_or(Duration::ZERO, |l| PULL_EVERY.saturating_sub(l.elapsed()));
            if next.is_zero() {
                self.gh.due = Some(Instant::now());
            } else {
                ctx.request_repaint_after(next);
            }
        }
        if let Some(due) = self.gh.due {
            let left = due.saturating_duration_since(Instant::now());
            if left.is_zero() {
                self.start_sync();
            } else {
                ctx.request_repaint_after(left);
            }
        }
    }

    /// Bring the tasks in line with what a sync found.
    pub fn take_outcomes(&mut self, outcomes: Vec<Outcome>) {
        self.save_note(true);
        self.gh.clashes.clear();
        let mut new = 0;
        for o in outcomes {
            match o {
                Outcome::Agreed { path, number, print } => {
                    self.edit_task(&path, |t| set_synced(&tasks::set_prop(t, "issue", Some(&number.to_string())), print));
                }
                Outcome::Pulled { path, was, content: c } => {
                    // Edited here while the sync ran: the next one sorts it out.
                    let now = self.vault.read_text(&path, &*self.storage).map(|t| content(&path, &t).print());
                    if now == Some(was) {
                        self.edit_task(&path, |t| with_content(&path, t, &c));
                        self.fit_task_name(&path);
                    }
                }
                Outcome::Clash { path, remote } => {
                    self.gh.clashes.insert(path, remote);
                }
                Outcome::New(issue) => {
                    if self.vault.state.github_ignored.contains(&issue.number)
                        || self.task_cards().iter().any(|c| c.issue == Some(issue.number))
                    {
                        continue;
                    }
                    let c = &issue.content;
                    let seed = tasks::TaskSeed { title: c.title.clone(), body: c.body.clone() };
                    let text = tasks::new_text(&seed, Stage::Todo, issue.number as f64);
                    let text = tasks::set_prop(&text, "issue", Some(&issue.number.to_string()));
                    let text = set_synced(&text, c.print());
                    let path = self.vault.unique_path(tasks::DIR, &tasks::file_name_for(&c.title), "md", &*self.storage);
                    match self.vault.create_file(&path, text.as_bytes(), &mut *self.storage) {
                        Ok(()) => {
                            self.notes.forget(&path);
                            new += 1;
                        }
                        Err(e) => self.gh.error = Some(format!("Could not create {path}: {e}")),
                    }
                }
                Outcome::Failed(e) => self.gh.error = Some(e),
            }
        }
        if new > 0 {
            self.notify(if new == 1 { "1 new issue from GitHub".to_owned() } else { format!("{new} new issues from GitHub") });
        }
    }

    /// Right end of the Tasks tab's title row (laid out right to left).
    pub fn github_bar(&mut self, ui: &mut egui::Ui) {
        let Some(Some(repo)) = self.gh.repo.clone() else {
            if self.gh.repo.is_some() {
                ui.label(RichText::new("Not a GitHub project").small().weak()).on_hover_text("Its git repository has no `origin` on github.com");
            }
            return;
        };
        if !self.vault.state.github_issues {
            if ui
                .button("Connect GitHub issues")
                .on_hover_text(format!("Brings in the open issues of {repo} and keeps them in step. Tasks you make here stay here unless you create an issue for them."))
                .clicked()
            {
                self.actions.push(Action::Github(GhCmd::Connect));
            }
            return;
        }
        ui.menu_button(&repo, |ui| {
            if ui.button("Open on GitHub").clicked() {
                ui.ctx().open_url(egui::OpenUrl::new_tab(format!("https://github.com/{repo}/issues")));
                ui.close();
            }
            let mut every = self.vault.state.github_new;
            if ui.checkbox(&mut every, "Create an issue for every new task").changed() {
                self.vault.edit_state(|s| s.github_new = every);
            }
            ui.separator();
            if ui.button("Disconnect").on_hover_text("Tasks and issues stay as they are").clicked() {
                self.actions.push(Action::Github(GhCmd::Disconnect));
                ui.close();
            }
        });
        let busy = self.gh.running.is_some();
        if ui.add_enabled(!busy, egui::Button::new("Sync")).clicked() {
            self.actions.push(Action::Github(GhCmd::Sync));
        }
        if busy {
            ui.label(RichText::new("syncing…").small().weak());
        } else if let Some(e) = &self.gh.error {
            ui.add(egui::Label::new(RichText::new(e).small().color(Color32::from_rgb(240, 190, 90))).truncate()).on_hover_text(e);
        } else if !self.gh.clashes.is_empty() {
            let n = self.gh.clashes.len();
            ui.label(RichText::new(format!("{n} changed on both sides: open to choose")).small().color(Color32::from_rgb(240, 190, 90)));
        } else if let Some(l) = self.gh.last {
            let m = l.elapsed().as_secs() / 60;
            ui.label(RichText::new(if m == 0 { "synced just now".to_owned() } else { format!("synced {m} min ago") }).small().weak());
        }
    }

    /// The open task's issue, in the side panel.
    pub fn github_section(&mut self, ui: &mut egui::Ui, card: &Card) {
        if !self.vault.state.github_issues {
            return;
        }
        crate::panels::heading(ui, "GITHUB");
        ui.separator();
        let path = card.path.clone();
        if let Some(n) = card.issue {
            let text = format!("Issue #{n}");
            match self.issue_url(n) {
                Some(url) => {
                    ui.hyperlink_to(text, url);
                }
                None => {
                    ui.label(text);
                }
            }
            if let Some(remote) = self.gh.clashes.get(&path) {
                ui.label(RichText::new("It changed here and on GitHub.").color(Color32::from_rgb(240, 190, 90)));
                egui::CollapsingHeader::new("What GitHub says").id_salt("gh-clash").show(ui, |ui| {
                    ui.label(RichText::new(&remote.title).strong());
                    ui.label(&remote.body);
                    ui.label(RichText::new(if remote.done { "Closed" } else { "Open" }).weak());
                });
                ui.horizontal(|ui| {
                    if ui.button("Use mine").clicked() {
                        self.actions.push(Action::Github(GhCmd::UseMine(path.clone())));
                    }
                    if ui.button("Use GitHub's").clicked() {
                        self.actions.push(Action::Github(GhCmd::UseTheirs(path.clone())));
                    }
                });
            } else {
                ui.label(RichText::new("Title, description and done or not stay in step.").small().weak());
            }
        } else if card.wants_issue {
            ui.label(RichText::new("Creating an issue…").weak());
        } else if ui.button("Create GitHub issue").on_hover_text("Sends the title and description. Images stay here.").clicked() {
            self.actions.push(Action::Github(GhCmd::Create(path)));
        }
        if let Some(e) = &self.gh.error {
            ui.label(RichText::new(e).small().color(Color32::from_rgb(240, 190, 90)));
        }
        ui.add_space(12.0);
    }
}
