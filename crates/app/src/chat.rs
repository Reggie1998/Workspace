//! A conversation with Claude, as it happens: what it says, what it does (with diffs and
//! output to open), what it asks, and a box to write to it at any time.

use eframe::egui::{self, Color32, RichText};

use crate::app::{Action, WorkspaceApp};
use crate::claude::{tool_name, Answer, Ask, MAKE_TASK, Round, Status, Step, StepState, Task};
use crate::claude_info::{COMMANDS, Mode, kit_label, kit_of};
use crate::claude_ui::{ClaudeCmd, prompt_box, prompt_id};
use crate::markdown::{BAD, GOOD, MdClick};

const BUBBLE: Color32 = Color32::from_rgb(44, 48, 58);
/// What needs an answer. (Darker than buttons, so they stand out on it.)
const ASK: Color32 = Color32::from_rgb(28, 30, 36);
const INSET: Color32 = Color32::from_rgb(19, 20, 24);
const AMBER: Color32 = Color32::from_rgb(240, 190, 90);
/// A diff shows this many lines until it's opened.
const DIFF_PEEK: usize = 12;

/// Draw something only while it's on screen; elsewhere keep its place, at the height it
/// last had. Long conversations would otherwise be laid out in full every frame.
fn lazy(ui: &mut egui::Ui, id: egui::Id, draw: impl FnOnce(&mut egui::Ui)) {
    let width = ui.available_width();
    let key = id.with(width as i32);
    ui.push_id(id, |ui| {
        if let Some(h) = ui.data(|d| d.get_temp::<f32>(key)) {
            let place = egui::Rect::from_min_size(ui.cursor().min, egui::vec2(width, h));
            if !ui.is_rect_visible(place.expand(300.0)) {
                ui.allocate_space(place.size());
                return;
            }
        }
        let h = ui.scope(draw).response.rect.height();
        ui.data_mut(|d| d.insert_temp(key, h));
    });
}

fn diff_job(lines: &[&str], width: f32) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::default();
    job.wrap.max_width = width;
    let font = egui::FontId::monospace(12.0);
    for (i, l) in lines.iter().enumerate() {
        let l = l.strip_prefix("@@ ").unwrap_or(l); // where it is
        let (color, background) = match l.as_bytes().first() {
            Some(b'+') => (Color32::from_rgb(165, 225, 180), Color32::from_rgb(28, 52, 38)),
            Some(b'-') => (Color32::from_rgb(240, 170, 160), Color32::from_rgb(62, 32, 32)),
            Some(b' ') | None => (Color32::from_gray(165), Color32::TRANSPARENT),
            _ => (Color32::from_gray(110), Color32::TRANSPARENT),
        };
        let format = egui::TextFormat { font_id: font.clone(), color, background, ..Default::default() };
        let end = if i + 1 < lines.len() { "\n" } else { "" };
        job.append(&format!("{l}{end}"), 0.0, format);
    }
    job
}

fn inset(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::new().fill(INSET).corner_radius(5.0).inner_margin(8).show(ui, |ui| {
        ui.set_width(ui.available_width());
        add(ui);
    });
}

/// A command with its output, or a diff. Diffs start with their first lines showing.
fn detail(ui: &mut egui::Ui, text: &str, diff: bool, open: bool) {
    let lines: Vec<&str> = text.lines().collect();
    let shown = if open { lines.len() } else { lines.len().min(DIFF_PEEK) };
    inset(ui, |ui| {
        let width = ui.available_width();
        if diff {
            ui.add(egui::Label::new(diff_job(&lines[..shown], width)));
        } else {
            ui.add(egui::Label::new(RichText::new(text).monospace().size(12.0).color(Color32::from_gray(175))).wrap());
        }
        if shown < lines.len() {
            ui.label(RichText::new(format!("{} more lines", lines.len() - shown)).small().weak());
        }
    });
}

impl WorkspaceApp {
    /// A conversation, filling `ui`.
    pub fn chat(&mut self, ui: &mut egui::Ui, log: &str) {
        self.load_log(log);
        self.claude.refresh_catalog(std::time::Duration::from_secs(300));
        let Some(t) = self.claude.get(log) else {
            ui.label(RichText::new("Claude's log of this is missing.").weak());
            return;
        };
        let (status, secs, started, elsewhere) = (t.status, t.elapsed(), !t.rounds.is_empty(), t.elsewhere);
        let cmd = |c: ClaudeCmd| Action::Claude { path: log.to_owned(), cmd: c };

        ui.horizontal(|ui| {
            status_label(ui, status, 14.0);
            if secs > 0 {
                ui.label(RichText::new(format!("{}:{:02}", secs / 60, secs % 60)).weak());
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if elsewhere {
                    return;
                }
                if status.is_busy() && ui.button("Stop").on_hover_text("You can carry on from there afterwards").clicked() {
                    self.actions.push(cmd(ClaudeCmd::Stop));
                }
                self.chat_facts(ui, log);
            });
        });
        ui.add_space(4.0);

        egui::Panel::bottom(egui::Id::unique(("chat-box", log)))
            .frame(egui::Frame::NONE.inner_margin(egui::Margin { top: 8, bottom: 8, ..Default::default() }))
            .show_separator_line(false)
            .show(ui, |ui| self.composer(ui, log, started));

        // Taken out while it's drawn, as drawing markdown needs the whole app.
        let Some(t) = self.claude.get_mut(log) else { return };
        let rounds = std::mem::take(&mut t.rounds);
        let asks = t.asks.clone();
        let (live, error, has_copy, mode) = (t.live.clone(), t.error.clone(), t.copy.is_some(), t.setup.mode);
        let busy_with = if t.info.compacting { "Making room in its context…" } else { "Thinking…" };
        egui::ScrollArea::vertical().id_salt(("chat", log)).auto_shrink([false, false]).stick_to_bottom(true).show(ui, |ui| {
            ui.set_width(ui.available_width() - 6.0);
            ui.spacing_mut().item_spacing.y = 6.0;
            for (i, r) in rounds.iter().enumerate() {
                self.round(ui, log, i, r);
            }
            if !live.trim().is_empty() {
                self.chat_markdown(ui, &live, log);
            }
            let acting = rounds.last().and_then(|r| r.steps.last()).is_some_and(|s| s.state == StepState::Running);
            match status {
                Status::Running if live.trim().is_empty() && !acting => {
                    ui.horizontal(|ui| {
                        ui.add(egui::Spinner::new().size(13.0).color(status.color()));
                        ui.label(RichText::new(busy_with).italics().weak());
                    });
                }
                Status::Queued => {
                    ui.label(RichText::new("Waiting for the other task in this folder to finish.").italics().weak());
                }
                Status::Preparing => {
                    ui.label(RichText::new("Making its own copy of the project…").italics().weak());
                }
                _ => {}
            }
            let waiting = asks.iter().filter(|a| a.is_permission()).count();
            if waiting > 1 {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(format!("Claude asks for {waiting} things.")).color(AMBER));
                    if ui.button(RichText::new(format!("Allow all {waiting}")).strong()).clicked() {
                        self.actions.push(cmd(ClaudeCmd::AllowWaiting(Answer::Once)));
                    }
                    if mode != Mode::Auto && ui.button("Allow them and switch to Auto").on_hover_text(Mode::Auto.about()).clicked() {
                        self.actions.push(cmd(ClaudeCmd::AllowWaiting(Answer::Go(Mode::Auto))));
                    }
                });
            }
            for a in &asks {
                self.ask(ui, log, a, mode);
            }
            if let Some(e) = error {
                ui.label(RichText::new(e).color(BAD));
            }
            if has_copy && !status.is_busy() {
                egui::Frame::new().fill(ASK).corner_radius(6.0).inner_margin(10).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(RichText::new("These changes are in the task's own copy, not in the project yet.").color(AMBER));
                    ui.horizontal(|ui| {
                        let tip = "Adds them to the project as uncommitted changes, then removes the copy";
                        if ui.button(RichText::new("Apply to project").strong()).on_hover_text(tip).clicked() {
                            self.actions.push(cmd(ClaudeCmd::Apply));
                        }
                        if ui.button("Discard copy").clicked() {
                            self.actions.push(cmd(ClaudeCmd::Discard));
                        }
                    });
                });
            }
            ui.add_space(4.0);
        });
        if let Some(t) = self.claude.get_mut(log) {
            t.rounds = rounds;
        }
    }

    fn round(&mut self, ui: &mut egui::Ui, log: &str, i: usize, r: &Round) {
        let id = egui::Id::unique(("chat-round", log, i));
        lazy(ui, id.with("you"), |ui| {
            ui.add_space(if i == 0 { 0.0 } else { 8.0 });
            egui::Frame::new().fill(BUBBLE).corner_radius(8.0).inner_margin(egui::Margin::symmetric(12, 9)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                self.chat_markdown(ui, &r.prompt, log);
            });
        });
        for (n, s) in r.steps.iter().enumerate() {
            lazy(ui, id.with(n), |ui| {
                if s.is_say() {
                    self.chat_markdown(ui, &s.arg, log);
                } else {
                    self.step_row(ui, id.with((n, "open")), s);
                }
            });
        }
        if let Some(res) = r.result.as_deref().filter(|t| !t.is_empty()) {
            lazy(ui, id.with("result"), |ui| self.chat_markdown(ui, res, log));
        }
    }

    fn step_row(&mut self, ui: &mut egui::Ui, id: egui::Id, s: &Step) {
        let mut open = ui.data(|d| d.get_temp::<bool>(id).unwrap_or(false));
        let task = (s.verb == MAKE_TASK).then(|| self.task_cards().into_iter().find(|c| c.title == s.arg)).flatten();
        let can_open = task.is_some() || !s.detail.trim().is_empty();
        let row = ui
            .horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 7.0;
                if s.state == StepState::Running {
                    ui.add(egui::Spinner::new().size(10.0).color(Status::Running.color()));
                } else {
                    let (dot, _) = ui.allocate_exact_size(egui::vec2(10.0, 14.0), egui::Sense::hover());
                    ui.painter().circle_filled(dot.center(), 3.0, if s.state == StepState::Failed { BAD } else { GOOD });
                }
                ui.add(egui::Label::new(RichText::new(&s.verb).size(13.0).strong()).selectable(false));
                let arg = RichText::new(&s.arg).monospace().size(12.0);
                let arg = if task.is_some() { arg.color(crate::render::ACCENT) } else { arg.color(Color32::from_gray(160)) };
                ui.add(egui::Label::new(arg).truncate().selectable(false));
            })
            .response;
        let row = ui.interact(row.rect, id.with("row"), egui::Sense::click());
        if can_open && row.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
            if let Some(c) = &task {
                self.actions.push(Action::Open(c.path.clone()));
            } else {
                open = !open;
                ui.data_mut(|d| d.insert_temp(id, open));
            }
        }
        if task.is_none() && !s.detail.trim().is_empty() && (s.diff || open) {
            ui.indent(id.with("detail"), |ui| detail(ui, s.detail.trim_end(), s.diff, open));
        }
    }

    /// Something Claude waits for.
    fn ask(&mut self, ui: &mut egui::Ui, log: &str, a: &Ask, mode: Mode) {
        let reply = |answer: Answer| Action::Claude { path: log.to_owned(), cmd: ClaudeCmd::Answer(a.id.clone(), answer) };
        let frame = egui::Frame::new().fill(ASK).stroke(egui::Stroke::new(1.0, AMBER.gamma_multiply(0.7))).corner_radius(8.0).inner_margin(12);
        frame.show(ui, |ui| {
            ui.set_width(ui.available_width());
            let questions = a.questions();
            if !questions.is_empty() {
                let id = egui::Id::unique(("chat-answers", &a.id));
                let mut picked: Vec<Vec<bool>> = ui
                    .data(|d| d.get_temp(id))
                    .unwrap_or_else(|| questions.iter().map(|q| vec![false; q.options.len()]).collect());
                for (q, on) in questions.iter().zip(&mut picked) {
                    ui.label(RichText::new(&q.text).strong());
                    for (i, (label, about)) in q.options.iter().enumerate() {
                        let text = if about.is_empty() { RichText::new(label) } else { RichText::new(format!("{label}: {about}")) };
                        let clicked = if q.many { ui.checkbox(&mut on[i].clone(), text).clicked() } else { ui.radio(on[i], text).clicked() };
                        if clicked {
                            let now = !on[i];
                            if !q.many {
                                on.fill(false);
                            }
                            on[i] = now;
                        }
                    }
                    ui.add_space(6.0);
                }
                let all = picked.iter().all(|p| p.contains(&true));
                if ui.add_enabled(all, egui::Button::new(RichText::new("Answer").strong())).clicked() {
                    let of = |(q, on): (&crate::claude::Question, &Vec<bool>)| {
                        q.options.iter().zip(on).filter(|(_, on)| **on).map(|((l, _), _)| l.as_str()).collect::<Vec<_>>().join(", ")
                    };
                    self.actions.push(reply(Answer::Choices(questions.iter().zip(&picked).map(of).collect())));
                }
                ui.label(RichText::new("Or write your own answer below.").small().weak());
                ui.data_mut(|d| d.insert_temp(id, picked));
                return;
            }
            if let Some(plan) = a.plan() {
                ui.label(RichText::new("Its plan").strong());
                self.chat_markdown(ui, plan, log);
                ui.horizontal_wrapped(|ui| {
                    if ui.button(RichText::new("Go ahead").strong()).on_hover_text("In Auto: it gets on with it without asking").clicked() {
                        self.actions.push(reply(Answer::Go(Mode::Auto)));
                    }
                    if ui.button("Go ahead, but ask about commands").clicked() {
                        self.actions.push(reply(Answer::Go(Mode::Edits)));
                    }
                    if ui.button("Keep planning").on_hover_text("Or write below what should be different").clicked() {
                        self.actions.push(reply(Answer::No("Keep planning; don't start yet.".into())));
                    }
                });
                return;
            }
            let (text, diff) = a.detail();
            let what = match a.tool.as_str() {
                "Bash" | "PowerShell" => "Claude wants to run".to_owned(),
                "Edit" | "Write" | "MultiEdit" | "NotebookEdit" => "Claude wants to change".to_owned(),
                "WebFetch" => "Claude wants to open".to_owned(),
                other => format!("Claude wants to use {}", tool_name(other)),
            };
            ui.label(RichText::new(what).strong());
            detail(ui, &text, diff, true);
            ui.horizontal_wrapped(|ui| {
                if ui.button(RichText::new("Allow").strong()).clicked() {
                    self.actions.push(reply(Answer::Once));
                }
                let kit = kit_of(&a.tool);
                if let Some(k) = &kit {
                    let label = if k == COMMANDS { "Allow all commands".to_owned() } else { format!("Allow everything in {}", kit_label(k)) };
                    if ui.button(label).on_hover_text("For the rest of this conversation").clicked() {
                        self.actions.push(reply(Answer::Kit(k.clone())));
                    }
                } else if ui.button("Allow from now on").on_hover_text("This and the like of it, for the rest of this conversation").clicked() {
                    self.actions.push(reply(Answer::Always));
                }
                if mode != Mode::Auto && ui.button("Switch to Auto").on_hover_text(Mode::Auto.about()).clicked() {
                    self.actions.push(reply(Answer::Go(Mode::Auto)));
                }
                if ui.button("Don't allow").on_hover_text("Or write below what it should do instead").clicked() {
                    self.actions.push(reply(Answer::No("The user doesn't want this.".into())));
                }
            });
        });
    }

    fn composer(&mut self, ui: &mut egui::Ui, log: &str, started: bool) {
        if self.claude.get(log).is_some_and(|t| t.elsewhere) {
            ui.label(RichText::new("This is open in another window of the app. Close that one to go on here.").color(AMBER));
            return;
        }
        if started {
            self.slash_commands(ui, log);
        }
        let Some(t) = self.claude.get_mut(log) else { return };
        let send = Action::Claude { path: log.to_owned(), cmd: ClaudeCmd::Reply };
        if !started {
            // From before tasks had a tab of their own.
            let (title, body) = crate::editor::title_and_body(t.draft.trim());
            ui.label(RichText::new("This one was never started. Tasks have their own tab now.").weak());
            if ui.button("Make a task from it").clicked() {
                self.actions.push(Action::MakeTask(crate::app::TaskSeed { title, body }));
            }
            return;
        }
        if t.session.is_none() && !t.status.is_busy() {
            ui.label(RichText::new("It never got going. Start it again under Details.").small().weak());
            return;
        }
        let hint = hint(t);
        let id = prompt_id(log);
        // Enter sends; Shift+Enter is a new line. (Taken before the box sees it.)
        let enter = ui.memory(|m| m.has_focus(id))
            && !ui.input(|i| i.modifiers.shift)
            && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
        prompt_box(ui, log, &mut t.draft, hint, 3);
        let ready = !t.draft.trim().is_empty();
        let mut clicked = false;
        self.chat_bar(ui, log, |ui| {
            let b = ui.add_enabled(ready, egui::Button::new("Send"));
            clicked = b.on_hover_text("Enter sends, Shift+Enter starts a new line").clicked();
        });
        if ready && (enter || clicked) {
            self.actions.push(send);
        }
    }

    /// Something said, rendered. Links to files of the project show them in Explorer.
    fn chat_markdown(&mut self, ui: &mut egui::Ui, text: &str, log: &str) {
        let blocks = crate::markdown::parse(text);
        let (_, clicks) = self.with_md(log, |md| crate::markdown::show(ui, &blocks, md));
        let mut rest = Vec::new();
        for c in clicks {
            match &c {
                MdClick::Wiki { target } if self.vault.resolve(target.split('#').next().unwrap_or(""), log).is_none() => {
                    let file = target.split('#').next().unwrap_or("");
                    let file = file.rsplit_once(':').filter(|(_, n)| n.parse::<u32>().is_ok()).map_or(file, |(f, _)| f); // file.rs:12
                    let full = self.claude.get(log).map(|t| t.folder().join(file));
                    match full.filter(|p| !file.is_empty() && p.exists()) {
                        Some(p) => self.reveal_on_disk(p),
                        None => self.notify(format!("{file} isn't in the project or the vault")),
                    }
                }
                _ => rest.push(c),
            }
        }
        self.md_clicks(&ui.ctx().clone(), log, rest);
    }
}

/// A status with its coloured dot (painted: not every font has one).
pub fn status_label(ui: &mut egui::Ui, s: Status, size: f32) {
    ui.spacing_mut().item_spacing.x = 6.0;
    let (dot, _) = ui.allocate_exact_size(egui::vec2(7.0, size), egui::Sense::hover());
    ui.painter().circle_filled(dot.center(), 3.5, s.color());
    ui.add(egui::Label::new(RichText::new(s.label()).size(size).color(s.color())).selectable(false));
}

fn hint(t: &Task) -> &'static str {
    match t.status {
        Status::NeedsYou if t.asks.iter().any(|a| !a.questions().is_empty()) => "Your own answer",
        Status::NeedsYou => "Say what it should do instead",
        s if s.is_busy() => "Add something: Claude sees it at its next step",
        _ => "Reply to carry on",
    }
}
