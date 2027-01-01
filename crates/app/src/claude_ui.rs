//! The app side of Claude working on tasks: starting it, what it gets told about the
//! things a task refers to, the tools it gets for the user's tasks, and saving its log.

use board_core::{Rect, V2, WidgetId, WidgetKind, links::find_wikilinks, storage::stem};
use eframe::egui::{self, Color32, RichText};

use crate::app::{Action, Stage, TaskSeed, View, WorkspaceApp};
use crate::claude::{self, Answer, Place, Status, TASK_DIR, Tasks, ToolCall};
use crate::claude_info::{Mode, Setup};
use crate::tasks;

#[derive(Clone, Debug, PartialEq)]
pub enum ClaudeCmd {
    Reply,
    /// To something it asked (by id).
    Answer(String, Answer),
    /// To everything it's asking to do.
    AllowWaiting(Answer),
    Setup(Setup),
    /// Instead of waiting for other tasks.
    StartNow,
    Stop,
    Apply,
    Discard,
}

/// How the next run works, chosen before it starts.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RunOptions {
    pub place: Place,
    /// Until those that are busy in the same folder now are done.
    pub wait: bool,
}

impl Default for RunOptions {
    fn default() -> Self {
        Self { place: Place::Project, wait: false }
    }
}

/// Tasks that Claude starts can start tasks themselves, but no deeper than this, so a
/// misunderstanding can't keep multiplying.
const MAX_DEPTH: usize = 2;
/// And one conversation starts at most this many.
const MAX_STARTED: usize = 6;

/// At most this many linked notes and images are described.
const MAX_LINKED: usize = 20;

pub fn prompt_id(log: &str) -> egui::Id {
    egui::Id::unique(("claude-prompt", log))
}

fn clip(s: &str, max: usize) -> String {
    let s = s.trim();
    if s.chars().count() <= max {
        return s.to_owned();
    }
    let mut out: String = s.chars().take(max).collect();
    out.push('…');
    out
}

/// "2026-12-10 21:30 UTC", without a date library.
fn now_utc() -> String {
    let secs = web_time::SystemTime::now().duration_since(web_time::UNIX_EPOCH).map_or(0, |d| d.as_secs()) as i64;
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Howard Hinnant's civil-from-days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02} {:02}:{:02} UTC", rem / 3600, rem % 3600 / 60)
}

impl WorkspaceApp {
    /// The log of Claude's work on the open task.
    pub fn open_task_log(&self) -> Option<String> {
        let View::Task(p) = &self.view else { return None };
        let n = self.note.as_ref()?;
        tasks::card(p, &n.text).claude
    }

    /// Read a run's log, if it isn't known yet (after a restart).
    pub fn load_log(&mut self, log: &str) {
        if self.claude.get(log).is_none()
            && self.vault.contains(log)
            && let Some(text) = self.vault.read_text(log, &*self.storage)
        {
            self.claude.load(log, &text);
        }
    }

    /// Hand a task to Claude: its title and description are the prompt.
    pub fn run_task(&mut self, path: &str) {
        let waits = self.claude_opts.wait && self.claude_opts.place == Place::Project;
        self.claude_opts.wait = false; // it was about the ones busy now
        let after = if waits { self.claude.busy_in(&self.claude.project()).iter().map(|t| t.path.clone()).collect() } else { Vec::new() };
        self.run_task_with(path, self.claude_opts.place, after, self.config.claude.clone());
        self.task_details = false; // show the conversation
    }

    /// `after`: the conversations it waits for.
    fn run_task_with(&mut self, path: &str, place: Place, after: Vec<String>, setup: Setup) {
        self.flush();
        let Some(text) = self.vault.read_text(path, &*self.storage) else {
            return self.notify(format!("{path} doesn't exist"));
        };
        let card = tasks::card(path, &text);
        if let Some(log) = &card.claude {
            self.load_log(log);
            if self.claude.get(log).is_some_and(|t| t.status.is_busy()) {
                return self.notify("Claude is already working on this");
            }
        }
        let body = tasks::body(&text);
        let log = self.vault.unique_path(TASK_DIR, &tasks::file_name_for(&card.title), "md", &*self.storage);
        let results = card.results.clone().unwrap_or_else(|| self.new_results_dir(path));
        let full_results = self.full_path(&results);

        self.claude.create(&log, now_utc());
        if let Some(t) = self.claude.get_mut(&log) {
            (t.place, t.after, t.results) = (place, after, Some(full_results));
            t.title = card.title.clone();
            t.setup = setup;
        }
        let first = self.claude.get(&log).map(|t| t.note_markdown()).unwrap_or_default();
        if let Err(e) = self.vault.create_file(&log, first.as_bytes(), &mut *self.storage) {
            self.claude.forget(&log);
            return self.notify(format!("Could not create {log}: {e}"));
        }
        self.edit_task(path, |t| {
            let t = tasks::set_prop(t, "claude", Some(&tasks::link_prop(&log)));
            tasks::set_prop(&t, "results", Some(&results))
        });
        if card.stage != Stage::Doing {
            self.move_task(path, Stage::Doing, None);
        }

        self.load_ref_boards(&body);
        let (linked, n_linked) = self.linked_context(&body, path);
        let (refs, n_refs) = self.refs_context(&body, &log);
        let mut note = vec![path.to_owned()];
        if n_linked > 0 {
            note.push(format!("{n_linked} linked"));
        }
        if n_refs > 0 {
            note.push(format!("{n_refs} board items"));
        }
        let prompt = format!("{}\n\n{body}", card.title);
        self.claude.run(&log, &card.title, &prompt, &format!("{linked}{refs}"), note.join(", "));
        self.claude_seen.insert(log, Status::Queued);
        self.poll_logs();
    }

    /// The task whose conversation `log` is.
    fn task_of(&mut self, log: &str) -> Option<tasks::Card> {
        self.task_cards().into_iter().find(|c| c.claude.as_deref() == Some(log))
    }

    /// Claude using one of the app's tools.
    fn claude_tool(&mut self, c: &ToolCall) -> Result<String, String> {
        let text = |k: &str| c.args[k].as_str().unwrap_or("").trim().to_owned();
        let flag = |k: &str| c.args[k].as_bool().unwrap_or(false);
        match c.name.as_str() {
            "create_task" => {
                let title = text("title");
                if title.is_empty() {
                    return Err("It needs a title.".into());
                }
                let parent = self.task_of(&c.log);
                let path = self.create_task(&TaskSeed { title: title.clone(), body: text("description") }).ok_or("The app couldn't create the task's file.")?;
                if let Some(p) = &parent {
                    self.edit_task(&path, |t| tasks::set_prop(t, "parent", Some(&tasks::link_prop(&p.path))));
                }
                if let Some(p) = c.args["priority"].as_u64().filter(|p| (1..=3).contains(p)) {
                    self.set_priority(&path, Some(p as u8));
                }
                let made = format!("Added \"{title}\" to the user's tasks ({path}).");
                if !flag("start") {
                    self.notify(format!("Claude added a task: \"{title}\""));
                    return Ok(format!("{made} Nobody is working on it yet."));
                }
                if let Some(why) = parent.as_ref().and_then(|p| self.why_not_start(p)) {
                    self.notify(format!("Claude added a task: \"{title}\""));
                    return Ok(format!("{made} It was NOT started: {why} The user can start it."));
                }
                let own = flag("own_copy");
                // It may do what this one may. (It has no use for a plan nobody asked for.)
                let mut setup = self.claude.get(&c.log).map_or_else(|| self.config.claude.clone(), |t| t.setup.clone());
                if setup.mode == Mode::Plan {
                    setup.mode = Mode::Edits;
                }
                // In the same folder, parts of one job go one after another.
                let mut after = Vec::new();
                if !own {
                    after.push(c.log.clone());
                    let others = self.task_cards().into_iter().filter(|o| parent.as_ref().is_some_and(|p| o.parent.as_deref() == Some(p.path.as_str())));
                    after.extend(others.filter_map(|o| o.claude));
                }
                self.run_task_with(&path, if own { Place::OwnCopy } else { Place::Project }, after, setup);
                self.notify(format!("Claude split off a task: \"{title}\""));
                let how = if own {
                    "Another Claude is starting on it now, in its own copy of the project. Its changes aren't in this folder until the user applies them."
                } else {
                    "Another Claude starts on it in this same folder once you have finished, so don't wait for it."
                };
                Ok(format!("{made} {how}"))
            }
            "list_tasks" => {
                let cards = self.task_cards();
                let lines: Vec<String> = cards
                    .iter()
                    .map(|t| {
                        let run = t.claude.as_ref().and_then(|l| self.claude.get(l)).map_or(String::new(), |r| format!(", Claude: {}", r.status.label().to_lowercase()));
                        let part = t.parent.as_ref().map_or(String::new(), |p| format!(", part of {p}"));
                        let priority = t.priority.map_or(String::new(), |p| format!(", priority {p}"));
                        format!("- {} ({}): {}{priority}{run}{part}", t.title, t.path, t.stage.label())
                    })
                    .collect();
                Ok(if lines.is_empty() { "There are no tasks.".into() } else { lines.join("\n") })
            }
            "read_task" => {
                let want = text("task");
                let card = self.task_cards().into_iter().find(|t| t.path == want || t.title.eq_ignore_ascii_case(&want)).ok_or(format!("There's no task \"{want}\"."))?;
                let note = self.vault.read_text(&card.path, &*self.storage).unwrap_or_default();
                let mut out = format!("# {} ({}), {}\n\n{}", card.title, card.path, card.stage.label(), tasks::body(&note));
                if let Some(log) = &card.claude {
                    self.load_log(log);
                    if let Some(t) = self.claude.get(log) {
                        out += &format!("\n\n---\nClaude: {}", t.status.label().to_lowercase());
                        if let Some(r) = t.rounds.iter().rev().find_map(|r| r.result.as_ref()) {
                            out += &format!("\nLast answer:\n{}", clip(r, 6000));
                        }
                        if !t.changed.is_empty() {
                            out += &format!("\nChanged files: {}", t.changed.iter().cloned().collect::<Vec<_>>().join(", "));
                        }
                        if t.copy.is_some() {
                            out += &format!("\nThese changes are only in its own copy, {}.", t.folder().display());
                        }
                    }
                }
                Ok(out)
            }
            other => Err(format!("There's no tool called {other}.")),
        }
    }

    /// A reason for the task `parent` not to start another one.
    pub fn why_not_start(&mut self, parent: &tasks::Card) -> Option<&'static str> {
        let cards = self.task_cards();
        let mut depth = 0;
        let mut up = parent.parent.clone();
        while let Some(p) = up.filter(|_| depth < MAX_DEPTH) {
            depth += 1;
            up = cards.iter().find(|c| c.path == p).and_then(|c| c.parent.clone());
        }
        let started = cards.iter().filter(|c| c.parent.as_deref() == Some(parent.path.as_str()) && c.claude.is_some()).count();
        if depth >= MAX_DEPTH {
            Some("this task was itself split off from a split-off task, and it stops there.")
        } else if started >= MAX_STARTED {
            Some("you have started as many as one conversation can.")
        } else {
            None
        }
    }

    /// The notes (in full) and images that `[[links]]` in a task's description point at.
    fn linked_context(&self, text: &str, from: &str) -> (String, usize) {
        let root = self.storage.location();
        let mut seen: Vec<String> = Vec::new();
        for l in find_wikilinks(text) {
            if let Some(p) = self.vault.resolve(&l.target, from)
                && !seen.contains(&p)
                && p != from
            {
                seen.push(p);
            }
        }
        if seen.is_empty() {
            return (String::new(), 0);
        }
        let mut out = String::from("The task links to these:\n");
        for p in seen.iter().take(MAX_LINKED) {
            if p.ends_with(".md") {
                let t = self.vault.read_text(p, &*self.storage).unwrap_or_default();
                out += &format!("\n--- The note {p} (on disk: {root}/{p}):\n{}\n", clip(&t, 6000));
            } else if board_core::canvas_file::is_image_path(p) {
                out += &format!("\n--- The image {p} (on disk: {root}/{p}). Look at it with the Read tool, which shows images.\n");
            } else {
                out += &format!("\n--- The file {p} (on disk: {root}/{p})\n");
            }
        }
        if seen.len() > MAX_LINKED {
            out += &format!("\n--- and {} more files it names\n", seen.len() - MAX_LINKED);
        }
        out += "---\n\n";
        (out, seen.len())
    }

    /// What was going on when the app was last open goes on.
    pub fn meet_claude(&mut self) {
        self.claude_seen = self.claude.busy().map(|(p, s)| (p.to_owned(), s)).collect();
    }

    pub fn claude_command(&mut self, path: String, cmd: ClaudeCmd) {
        if self.claude.get(&path).is_some_and(|t| t.elsewhere) {
            return self.notify("This is open in another window of the app. Close that one to go on here.");
        }
        match cmd {
            ClaudeCmd::Reply => {
                // The images go below the text, as in a note.
                let images = self.claude.get_mut(&path).map(|t| std::mem::take(&mut t.images)).unwrap_or_default();
                let links: Vec<String> = images.iter().map(|i| format!("![[{}|{}]]", self.vault.link_text(&i.path), i.name)).collect();
                let names: String = images.iter().map(|i| format!("[{}] is the image {}\n", i.name, i.path)).collect();
                if let Some(t) = self.claude.get_mut(&path).filter(|_| !links.is_empty()) {
                    t.draft = format!("{}\n\n{}", t.draft.trim(), links.join(" ")).trim().to_owned();
                }
                let text = self.claude.get(&path).map(|t| t.draft.clone()).unwrap_or_default();
                self.load_ref_boards(&text);
                let (refs, _) = self.refs_context(&text, &path);
                let (linked, _) = self.linked_context(&text, &path);
                self.claude.reply(&path, &format!("{names}{linked}{refs}"));
                // Back from review, if it was there.
                if let Some(c) = self.task_of(&path).filter(|c| c.stage == Stage::Review) {
                    self.move_task(&c.path, Stage::Doing, None);
                }
            }
            ClaudeCmd::Answer(ask, a) => self.claude.answer(&path, &ask, a),
            ClaudeCmd::AllowWaiting(a) => self.claude.allow_waiting(&path, &a),
            ClaudeCmd::Setup(s) => {
                // The next task starts the same way.
                self.config.claude = s.clone();
                crate::save_config(&self.config);
                self.claude.set_setup(&path, s);
            }
            ClaudeCmd::StartNow => self.claude.start_now(&path),
            ClaudeCmd::Stop => self.claude.stop(&path),
            ClaudeCmd::Apply => match self.claude.apply(&path) {
                Ok(msg) => self.notify(msg),
                Err(e) => self.notify(e),
            },
            ClaudeCmd::Discard => {
                if let Err(e) = self.claude.discard(&path) {
                    self.notify(format!("Couldn't remove the copy: {e}"));
                }
            }
        }
    }

    /// Save the logs, keep running ones ticking, and move tasks along when Claude is done
    /// with them. Called every frame.
    pub fn poll_claude(&mut self, ctx: &egui::Context) {
        self.poll_logs();
        for c in self.claude.take_calls() {
            let answer = self.claude_tool(&c);
            self.claude.answer_tool(&c, answer);
        }
        let mut ended = Vec::new();
        for (log, now) in self.claude.busy() {
            let seen = self.claude_seen.entry(log.to_owned()).or_insert(Status::Queued);
            if now == Status::NeedsYou && *seen != now {
                ended.push((log.to_owned(), now));
            }
        }
        self.claude_seen.retain(|log, seen| {
            let Some(now) = self.claude.get(log).map(|t| t.status) else { return false };
            if seen.is_busy() && !now.is_busy() {
                ended.push((log.clone(), now));
            }
            *seen = now;
            now.is_busy()
        });
        for (log, status) in ended {
            let Some(card) = self.task_of(&log) else { continue };
            if !status.is_busy()
                && let Some(parent) = card.parent.as_ref().and_then(|p| self.task_cards().into_iter().find(|c| c.path == *p)).and_then(|c| c.claude)
            {
                self.tell_parent(&parent, &log, &card, status);
            }
            if status == Status::Done && card.stage == Stage::Doing {
                self.move_task(&card.path, Stage::Review, None);
            }
            if matches!(status, Status::Done | Status::NeedsYou | Status::Failed) {
                self.alert(ctx, &card.path, &log, &card.title, status);
            }
        }
        if self.claude.busy().next().is_some() {
            ctx.request_repaint_after(std::time::Duration::from_secs(1));
        }
    }

    /// A task that Claude split off has ended: let it know, if it's still at work.
    fn tell_parent(&mut self, parent: &str, log: &str, card: &tasks::Card, status: Status) {
        let Some(t) = self.claude.get(log) else { return };
        let last = t.rounds.last().and_then(|r| r.result.as_deref()).unwrap_or("");
        let copy = if t.copy.is_some() { " Its changes are in its own copy; the user applies them." } else { "" };
        let text = format!(
            "(From the app, not the user.) The task you split off, \"{}\", has ended: {}.{copy}\n\n{}",
            card.title,
            status.label().to_lowercase(),
            clip(last, 2000)
        );
        self.claude.tell(parent, &format!("\"{}\" ended: {}", card.title, status.label().to_lowercase()), &text);
    }

    fn poll_logs(&mut self) {
        for (path, text) in self.claude.poll() {
            if self.vault.contains(&path) {
                if let Err(e) = self.vault.write_text(&path, &text, &mut *self.storage) {
                    self.notify(format!("Couldn't save {path}: {e}"));
                }
                self.notes.forget(&path);
            }
        }
    }

    /// Describe a widget for Claude: in full (`full`) or in a line.
    fn describe_widget(&self, all: &[&board_core::Widget], w: &board_core::Widget, full: bool, task_path: &str) -> String {
        let root = self.storage.location();
        let n = if full { 6000 } else { 240 };
        match &w.kind {
            WidgetKind::Card { text } => format!("A card:\n{}", clip(text, n)),
            WidgetKind::Label { text, .. } => format!("Text on the board: {}", clip(text, n)),
            WidgetKind::File { path, .. } if claude::is_task_path(path) && path != task_path => {
                format!("The log of other work by Claude: {path}")
            }
            WidgetKind::File { path, .. } if path.ends_with(".md") => match self.vault.read_text(path, &*self.storage) {
                Some(t) => format!("The note {path}:\n{}", clip(&t, n)),
                None => format!("The note {path} (missing)"),
            },
            WidgetKind::File { path, .. } => format!("The file {path} (on disk: {root}/{path})"),
            WidgetKind::Image { path } if full => {
                format!("The image {path} (on disk: {root}/{path}). Look at it with the Read tool, which shows images.")
            }
            WidgetKind::Image { path } => format!("The image {path}"),
            WidgetKind::Board { path } => format!("The board {path} (on disk: {root}/{path}, a JSON Canvas file)"),
            WidgetKind::Link { url } => format!("The link {url}"),
            WidgetKind::Group { label } => {
                let inside: Vec<&&board_core::Widget> =
                    all.iter().filter(|o| o.id != w.id && w.rect.contains(o.rect.center())).collect();
                let name = if label.is_empty() { "A group".to_owned() } else { format!("The group \"{label}\"") };
                if full {
                    let mut out = format!("{name}, holding {} items:", inside.len());
                    for o in inside.iter().take(40) {
                        let d = match &o.kind {
                            WidgetKind::Group { label } => format!("The group \"{label}\" (inside this one)"),
                            _ => self.describe_widget(all, o, false, task_path),
                        };
                        out += &format!("\n- {}", d.replace('\n', " "));
                    }
                    if inside.len() > 40 {
                        out += &format!("\n- … and {} more", inside.len() - 40);
                    }
                    out
                } else {
                    let names: Vec<String> = inside
                        .iter()
                        .map(|o| match &o.kind {
                            WidgetKind::Card { text } | WidgetKind::Label { text, .. } => clip(text, 120),
                            WidgetKind::File { path, .. } | WidgetKind::Image { path } | WidgetKind::Board { path } => path.clone(),
                            _ => o.kind_name().to_owned(),
                        })
                        .collect();
                    format!("{name}, holding: {}", names.join("; "))
                }
            }
            WidgetKind::Other { kind } => format!("A {kind} node"),
        }
    }

    /// Load the boards that references in `text` point at, so they can be described.
    fn load_ref_boards(&mut self, text: &str) {
        for (_, r) in claude::find_refs(text) {
            if self.vault.contains(&r.board) {
                let id = self.vault.board_id(&r.board);
                let _ = self.vault.board(id, &*self.storage, &mut self.ids);
            }
        }
    }

    /// The board items that references in `text` point at, in full, and how many.
    fn refs_context(&self, text: &str, task_path: &str) -> (String, usize) {
        let refs = claude::find_refs(text);
        if refs.is_empty() {
            return (String::new(), 0);
        }
        let mut out = String::from(
            "The user pointed at these board items with links like [name](<board.canvas#id>) in what they wrote:\n",
        );
        for (_, r) in &refs {
            out += &format!("\n--- [{}] on the board {}\n", r.label, r.board);
            let board = self.vault.known_board_id(&r.board).and_then(|id| self.vault.loaded_board(id));
            let Some(board) = board else {
                out += "(That board is missing.)\n";
                continue;
            };
            let all = board.all_widgets();
            match &r.target {
                claude::RefTarget::Node(id) => match all.iter().find(|w| w.node_id == *id) {
                    Some(w) => out += &format!("{}\n", self.describe_widget(&all, w, true, task_path)),
                    None => out += "(It's no longer on that board.)\n",
                },
                claude::RefTarget::Area([x, y, w, h]) => {
                    let area = Rect::from_min_size(V2::new(*x, *y), V2::new(*w, *h));
                    let mut inside: Vec<&&board_core::Widget> = all.iter().filter(|o| area.contains(o.rect.center())).collect();
                    // Top to bottom, left to right, as read.
                    inside.sort_by(|a, b| (a.rect.min.y, a.rect.min.x).partial_cmp(&(b.rect.min.y, b.rect.min.x)).unwrap_or(std::cmp::Ordering::Equal));
                    out += &format!("A part of the board holding {} items:\n", inside.len());
                    for o in inside.iter().take(30) {
                        let d = match &o.kind {
                            // Its contents are listed on their own.
                            WidgetKind::Group { label } => format!("The group \"{label}\" (what's in it is listed here too)"),
                            WidgetKind::Card { text } => format!("A card:\n{}", clip(text, 1500)),
                            _ => self.describe_widget(&all, o, true, task_path),
                        };
                        out += &format!("\n* {d}\n");
                    }
                    if inside.len() > 30 {
                        out += &format!("\n* … and {} more\n", inside.len() - 30);
                    }
                }
            }
        }
        out += "---\n";
        (out, refs.len())
    }

    /// The reference link for an item on the current board, or for what's on screen.
    pub fn board_ref(&self, target: Option<WidgetId>) -> Option<claude::BoardRef> {
        let b = self.vault.loaded_board(self.current_board()?)?;
        let target_ref = match target {
            Some(id) => {
                let w = b.widget(id)?;
                let label = match &w.kind {
                    WidgetKind::Card { text } | WidgetKind::Label { text, .. } => {
                        let first = text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("card");
                        clip(first.trim_start_matches(['#', ' ', '-', '*']), 40)
                    }
                    WidgetKind::File { path, .. } | WidgetKind::Board { path } => stem(path).to_owned(),
                    WidgetKind::Image { path } => path.rsplit('/').next().unwrap_or(path).to_owned(),
                    WidgetKind::Group { label } if !label.is_empty() => format!("group {label}"),
                    WidgetKind::Link { url } => clip(url, 40),
                    _ => w.kind_name().to_owned(),
                };
                (label, claude::RefTarget::Node(w.node_id.clone()))
            }
            None => {
                let min = self.screen_to_world(self.canvas_rect.min)?;
                let max = self.screen_to_world(self.canvas_rect.max)?;
                let r = Rect::from_min_max(min, max);
                (format!("part of {}", stem(&b.path)), claude::RefTarget::Area([r.min.x, r.min.y, r.width(), r.height()]))
            }
        };
        Some(claude::BoardRef { label: target_ref.0, board: b.path.clone(), target: target_ref.1 })
    }

    /// Put a reference to an item (or to what's on screen) on the clipboard.
    pub fn copy_claude_ref(&mut self, target: Option<WidgetId>) {
        let Some(r) = self.board_ref(target) else { return };
        let ctx = self.claude.egui_ctx().clone();
        self.copy_text(&r.to_link(), &format!("Copied a reference to \"{}\": paste it into a task or a note", r.label), &ctx);
    }

    /// Add a reference to an item (or to what's on screen) to a task's description.
    pub fn add_claude_ref(&mut self, target: Option<WidgetId>, task: &str) {
        let Some(r) = self.board_ref(target) else { return };
        self.edit_task(task, |t| tasks::set_body(t, &format!("{}\n\n{}", tasks::body(t), r.to_link())));
        self.notify(format!("Added \"{}\" to {}", r.label, stem(task)));
    }
}

/// Where a run works, what it changed and may do.
pub fn run_info(ui: &mut egui::Ui, t: &claude::Task, actions: &mut Vec<Action>) {
    egui::Grid::new("claude-info").num_columns(2).spacing([8.0, 3.0]).show(ui, |ui| {
        ui.label(RichText::new("Folder").weak());
        ui.label(RichText::new(t.folder().display().to_string()).small());
        ui.end_row();
        if !t.context_note.is_empty() {
            ui.label(RichText::new("Context").weak());
            ui.label(RichText::new(&t.context_note).small());
            ui.end_row();
        }
        if !t.allowed.is_empty() {
            ui.label(RichText::new("Allowed").weak());
            ui.label(RichText::new(t.allowed.join(", ")).small());
            ui.end_row();
        }
    });
    if !t.changed.is_empty() {
        ui.add_space(6.0);
        ui.label(RichText::new(format!("Changed files ({})", t.changed.len())).weak());
        for f in &t.changed {
            ui.label(RichText::new(f).monospace().small());
        }
    }
    ui.add_space(6.0);
    if ui.button("Open log").on_hover_text("The conversation as a note").clicked() {
        actions.push(Action::Open(t.path.clone()));
    }
}

/// A prompt or reply box that shows board references as their name in purple,
/// with the link itself small and dim. (What's around it is up to the caller.)
pub fn prompt_box(ui: &mut egui::Ui, path: &str, text: &mut String, images: &[claude::Attached], hint: &str, rows: usize) {
    let id = prompt_id(path);
    let mut layouter = |ui: &egui::Ui, buf: &dyn egui::TextBuffer, wrap: f32| {
        let text = buf.as_str();
        let size = crate::reading::body();
        let small = egui::TextStyle::Small.resolve(ui.style());
        let plain = crate::reading::format(egui::FontId::proportional(size), size, ui.visuals().text_color());
        let name = egui::TextFormat { color: Color32::from_rgb(190, 150, 255), ..plain.clone() };
        let link = egui::TextFormat { font_id: small, color: ui.visuals().weak_text_color(), ..plain.clone() };
        // (The names of its images stand out too.)
        let say = |job: &mut egui::text::LayoutJob, mut text: &str| {
            while let Some((at, n)) = images.iter().filter_map(|i| Some((text.find(&i.mark())?, i.mark().len()))).min() {
                job.append(&text[..at], 0.0, plain.clone());
                job.append(&text[at..at + n], 0.0, name.clone());
                text = &text[at + n..];
            }
            job.append(text, 0.0, plain.clone());
        };
        let mut job = egui::text::LayoutJob::default();
        let mut at = 0;
        for (range, r) in claude::find_refs(text) {
            say(&mut job, &text[at..range.start]);
            let split = range.start + 1 + r.label.len() + 1; // after "[label]"
            job.append(&text[range.start..split], 0.0, name.clone());
            job.append(&text[split..range.end], 0.0, link.clone());
            at = range.end;
        }
        say(&mut job, &text[at..]);
        job.wrap.max_width = wrap;
        ui.painter().layout_job(job)
    };
    let command = text.starts_with('/'); // Tab completes it
    ui.add(
        egui::TextEdit::multiline(text)
            .id(id)
            .hint_text(crate::reading::prose(hint, crate::reading::body()))
            .font(egui::FontId::proportional(crate::reading::body()))
            .desired_rows(rows)
            .lock_focus(command)
            .frame(egui::Frame::new().inner_margin(egui::Margin::symmetric(10, 8)))
            .desired_width(f32::INFINITY)
            .layouter(&mut layouter),
    );
}

/// How to run a task: in the project or in its own copy, and after whom.
pub fn run_options(ui: &mut egui::Ui, tasks: &Tasks, opts: &mut RunOptions) {
    let project = tasks.project();
    ui.label("Work in");
    ui.radio_value(&mut opts.place, Place::Project, "The project").on_hover_text(project.display().to_string());
    ui.radio_value(&mut opts.place, Place::OwnCopy, "Its own copy")
        .on_hover_text("A git worktree on its own branch, made from your project as it is now. You apply its changes when you're happy with them. An open Unity Editor stays on your project, not on the copy.");
    if opts.place == Place::OwnCopy {
        ui.label(
            RichText::new("Makes a full checkout of the repo next to it, which can take a while for a big project. New files you haven't added to git aren't copied. Unity won't see the changes until you apply them.")
                .weak()
                .small(),
        );
        return;
    }
    let others: Vec<&str> = tasks.busy_in(&project).iter().map(|t| t.title.as_str()).collect();
    if !others.is_empty() {
        ui.checkbox(&mut opts.wait, format!("Wait for {} to finish first", others.join(", ")))
            .on_hover_text("Otherwise it starts right away, alongside. Each can see which files the others are changing and stays out of them, but a build may catch half-finished work.");
    }
}
