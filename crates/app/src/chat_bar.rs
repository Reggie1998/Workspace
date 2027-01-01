//! What's around the box you write to Claude in: the model, what it may do by itself, how
//! full its context is, the account's limits, its helpers, and its `/commands`.

use std::time::Duration;

use eframe::egui::{self, Color32, RichText};

use crate::app::{Action, WorkspaceApp};
use crate::claude::{Attached, StepState, Status};
use crate::claude_info::{COMMANDS, Catalog, Command, Info, Mode, Setup, UNITY, WEB, capital, kit_label, short};
use crate::claude_ui::{ClaudeCmd, prompt_id};
use crate::markdown::{BAD, GOOD};
use crate::previews::{image_name, split_images};
use crate::render::ACCENT;

const AMBER: Color32 = Color32::from_rgb(240, 190, 90);
/// This many commands are listed at a time.
const LISTED: usize = 8;

/// Commands the app answers itself, and the menu each opens.
const OWN: [(&str, &str, &str); 6] = [
    ("usage", "usage", "How much of your limits is used"),
    ("context", "usage", "What's in Claude's context, and how much still fits"),
    ("model", "model", "Change the model"),
    ("effort", "model", "Change how hard it thinks"),
    ("permissions", "mode", "Change what it does without asking"),
    ("agents", "agents", "Helpers at work, and what kinds there are"),
];

fn menu_id(log: &str, name: &str) -> egui::Id {
    egui::Id::unique(("chat-menu", log, name))
}

fn level(f: f32) -> Color32 {
    if f >= 0.9 {
        BAD
    } else if f >= 0.7 {
        AMBER
    } else {
        ACCENT
    }
}

fn small(t: impl Into<String>) -> RichText {
    RichText::new(t).size(12.5)
}

/// A menu that opens upwards from a button, and stays until something else is clicked.
fn menu(button: &egui::Response, id: egui::Id, width: f32, add: impl FnOnce(&mut egui::Ui)) {
    egui::Popup::menu(button)
        .id(id)
        .align(egui::RectAlign::TOP_START)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .width(width)
        .show(|ui| {
            ui.set_width(width);
            ui.set_max_height(460.0);
            add(ui);
        });
}

/// One choice of a list: its name, and what it means below.
fn choice(ui: &mut egui::Ui, on: bool, name: &str, about: &str) -> bool {
    let r = ui.radio(on, RichText::new(name).strong());
    if !about.is_empty() {
        ui.indent(("about", name), |ui| ui.add(egui::Label::new(RichText::new(about).size(12.0).weak()).wrap()));
    }
    r.clicked()
}

fn bar(ui: &mut egui::Ui, f: f32) {
    let (r, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 5.0), egui::Sense::hover());
    ui.painter().rect_filled(r, 2.5, Color32::from_gray(80));
    let full = egui::Rect::from_min_size(r.min, egui::vec2(r.width() * f.clamp(0.0, 1.0), r.height()));
    ui.painter().rect_filled(full, 2.5, level(f));
}

pub fn model_choices(ui: &mut egui::Ui, cat: &Catalog, info: Option<&Info>, s: &mut Setup) {
    if cat.models.is_empty() {
        ui.label(RichText::new("Asking Claude Code which models there are…").weak());
        return;
    }
    let now = cat.model_for(s, info).cloned();
    if now.as_ref().is_some_and(|m| !m.efforts.is_empty()) {
        ui.label(RichText::new("Effort").weak());
        let set = if s.effort.is_empty() { cat.effort.clone() } else { s.effort.clone() };
        ui.horizontal_wrapped(|ui| {
            for e in now.iter().flat_map(|m| &m.efforts) {
                if ui.selectable_label(*e == set, capital(e)).clicked() {
                    s.effort = e.clone();
                }
            }
        });
        ui.add_space(4.0);
    }
    ui.label(RichText::new("Model").weak());
    egui::ScrollArea::vertical().id_salt("models").max_height(300.0).show(ui, |ui| {
        for m in &cat.models {
            let on = if s.model.is_empty() { m.value == "default" } else { m.value == s.model };
            if choice(ui, on, &m.name, &m.about) {
                s.model = m.value.clone();
            }
        }
    });
}

pub fn mode_choices(ui: &mut egui::Ui, cat: &Catalog, unity: bool, s: &mut Setup) {
    for m in Mode::ALL {
        if choice(ui, s.mode == m, m.label(), m.about()) {
            s.mode = m;
        }
    }
    ui.add_space(6.0);
    ui.label(RichText::new("Never ask about").weak());
    let mut kits: Vec<(String, Option<bool>)> = vec![(COMMANDS.into(), None)];
    if unity {
        kits.push((UNITY.into(), None));
    }
    kits.extend(cat.servers.iter().map(|(n, up)| (format!("mcp:{n}"), Some(*up))));
    kits.push((WEB.into(), None));
    ui.horizontal_wrapped(|ui| {
        for (k, up) in kits {
            let mut on = s.allow.contains(&k);
            let tip = match k.as_str() {
                COMMANDS => "Any command in a terminal: builds, git, scripts. They can change anything on this computer, so only for work you trust it with.",
                UNITY => "The `unity` command: reading and changing the open Editor, running code in it, play mode and tests",
                WEB => "Searching, and reading pages",
                _ if up == Some(false) => "Claude can't reach it right now. Open the program (with its Claude add-on on) before you start.",
                _ => "Everything it can do in there",
            };
            let label = RichText::new(capital(&kit_label(&k)));
            let label = if up == Some(false) { label.weak() } else { label };
            if ui.checkbox(&mut on, label).on_hover_text(tip).changed() {
                s.allow.retain(|a| *a != k);
                if on {
                    s.allow.push(k);
                }
            }
        }
    });
}

fn usage(ui: &mut egui::Ui, cat: &Catalog, info: &Info) {
    ui.horizontal(|ui| {
        ui.label(RichText::new("Context").strong());
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let of = if info.window > 0 { format!("{} of {}", short(info.context), short(info.window)) } else { short(info.context) };
            ui.label(RichText::new(of).weak());
        });
    });
    bar(ui, info.fill().unwrap_or(0.0));
    for (name, n) in &info.parts {
        ui.horizontal(|ui| {
            ui.label(RichText::new(name).size(12.0).weak());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| ui.label(RichText::new(short(*n)).size(12.0).weak()));
        });
    }
    ui.add_space(8.0);
    ui.label(RichText::new("Your limits").strong());
    if cat.limits.is_empty() {
        ui.label(RichText::new("Not known yet.").size(12.0).weak());
    }
    for l in &cat.limits {
        ui.horizontal(|ui| {
            ui.label(small(format!("{} · {:.0}%", l.name, l.percent)));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if !l.resets.is_empty() {
                    ui.label(RichText::new(format!("resets {}", l.resets)).size(12.0).weak());
                }
            });
        });
        bar(ui, l.percent / 100.0);
    }
    if info.cost > 0.0 {
        ui.add_space(6.0);
        ui.label(RichText::new(format!("This conversation would be ${:.2} at API prices", info.cost)).size(12.0).weak());
    }
}

fn agents(ui: &mut egui::Ui, cat: &Catalog, info: &Info) {
    ui.label(RichText::new("Helpers in this conversation").strong());
    if info.helpers.is_empty() {
        ui.label(RichText::new("None so far. Claude starts them for parts it can hand off.").size(12.0).weak());
    }
    for h in info.helpers.iter().rev().take(12) {
        ui.horizontal(|ui| {
            if h.state == StepState::Running {
                ui.add(egui::Spinner::new().size(10.0).color(Status::Running.color()));
            } else {
                let (dot, _) = ui.allocate_exact_size(egui::vec2(10.0, 12.0), egui::Sense::hover());
                ui.painter().circle_filled(dot.center(), 3.0, if h.state == StepState::Failed { BAD } else { GOOD });
            }
            ui.add(egui::Label::new(small(format!("{}: {}", h.kind, h.about))).truncate());
        });
        let facts = [h.doing.clone(), if h.tokens > 0 { format!("{} tokens", short(h.tokens)) } else { String::new() }];
        let facts: Vec<String> = facts.into_iter().filter(|f| !f.is_empty()).collect();
        if !facts.is_empty() {
            ui.indent(&h.id, |ui| ui.add(egui::Label::new(RichText::new(facts.join(" · ")).size(12.0).weak()).truncate()));
        }
    }
    ui.add_space(8.0);
    egui::CollapsingHeader::new(format!("Kinds it can use ({})", cat.agents.len())).id_salt("kinds").show(ui, |ui| {
        egui::ScrollArea::vertical().max_height(220.0).show(ui, |ui| {
            for (name, about) in &cat.agents {
                ui.label(small(name.clone())).on_hover_text(about);
            }
        });
    });
}

/// The commands that fit what's typed (`/con`), the best first.
fn matching(cat: &Catalog, draft: &str) -> Vec<Command> {
    let Some(q) = draft.strip_prefix('/').filter(|q| !q.contains(char::is_whitespace)) else { return Vec::new() };
    let q = q.to_lowercase();
    let own = OWN.iter().map(|(n, _, about)| Command { name: (*n).into(), about: (*about).into(), hint: String::new() });
    let theirs = cat.commands.iter().filter(|c| !OWN.iter().any(|(n, ..)| *n == c.name)).cloned();
    let mut v: Vec<Command> = own.chain(theirs).filter(|c| c.name.to_lowercase().contains(&q)).collect();
    v.sort_by_key(|c| !c.name.to_lowercase().starts_with(&q));
    v
}

impl WorkspaceApp {
    /// Whether the project is a Unity one (the `unity` command is of use).
    pub fn is_unity_project(&self) -> bool {
        self.claude.project().join("ProjectSettings").is_dir()
    }

    /// Everything chosen before Claude starts on a task.
    pub fn setup_choices(&mut self, ui: &mut egui::Ui) {
        self.claude.refresh_catalog(Duration::from_secs(300));
        let mut s = self.config.claude.clone();
        let cat = &self.claude.catalog;
        ui.horizontal(|ui| {
            ui.label("Model");
            let b = ui.button(cat.model_label(&s, None));
            egui::Popup::menu(&b).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).width(300.0).show(|ui| {
                ui.set_width(300.0);
                model_choices(ui, cat, None, &mut s);
            });
        });
        ui.add_space(4.0);
        mode_choices(ui, cat, self.is_unity_project(), &mut s);
        if s != self.config.claude {
            self.config.claude = s;
            crate::save_config(&self.config);
        }
    }

    /// The limits and the cache, at the top of a conversation.
    pub fn chat_facts(&mut self, ui: &mut egui::Ui, log: &str) {
        let Some(t) = self.claude.get(log) else { return };
        ui.spacing_mut().item_spacing.x = 10.0;
        if let Some(m) = t.info.warm_minutes() {
            ui.add(egui::Label::new(RichText::new(format!("cache {m}m")).size(12.0).weak()))
                .on_hover_text("How long Claude still has this conversation at hand. You can reply later too; that reply just uses more of your limits.");
        }
        if let Some(l) = self.claude.catalog.limits.iter().take(2).max_by(|a, b| a.percent.total_cmp(&b.percent)) {
            let text = RichText::new(format!("{} {:.0}%", l.name.to_lowercase(), l.percent)).size(12.0);
            let text = if l.percent >= 70.0 { text.color(level(l.percent / 100.0)) } else { text.weak() };
            let r = ui.add(egui::Label::new(text).sense(egui::Sense::click())).on_hover_text("How much of your limits is used (/usage)");
            if r.clicked() {
                egui::Popup::open_id(ui.ctx(), menu_id(log, "usage"));
            }
        }
    }

    /// The row under the box.
    pub fn chat_bar(&mut self, ui: &mut egui::Ui, log: &str, send: impl FnOnce(&mut egui::Ui)) {
        let Some(t) = self.claude.get(log) else { return };
        let (mut setup, info) = (t.setup.clone(), t.info.clone());
        let unity = self.is_unity_project();
        if egui::Popup::is_id_open(ui.ctx(), menu_id(log, "usage")) {
            self.claude.refresh_catalog(Duration::from_secs(60));
        }
        let cat = std::mem::take(&mut self.claude.catalog);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let b = ui.add(egui::Button::new("+").frame_when_inactive(false)).on_hover_text("Show Claude a note or an image");
            menu(&b, menu_id(log, "add"), 300.0, |ui| self.add_to_draft(ui, log));
            if ui.add(egui::Button::new("/").frame_when_inactive(false)).on_hover_text("Commands").clicked() {
                if let Some(t) = self.claude.get_mut(log).filter(|t| t.draft.trim().is_empty()) {
                    t.draft = "/".into();
                }
                self.to_end_of_draft(ui.ctx(), log);
            }

            // How full the context is, as a ring.
            let fill = info.fill();
            let text = fill.map_or(String::new(), |f| format!("{:.0}%", f * 100.0));
            let b = ui.add(egui::Button::new((egui::Atom::custom(egui::IdSalt::new("ring"), egui::vec2(14.0, 14.0)), small(text))).frame_when_inactive(false));
            let ring = egui::pos2(b.rect.left() + ui.spacing().button_padding.x + 7.0, b.rect.center().y);
            ui.painter().circle_stroke(ring, 5.5, egui::Stroke::new(2.0, Color32::from_gray(105)));
            if let Some(f) = fill {
                let n = (f * 40.0).ceil().max(1.0) as usize;
                let at = |i: usize| ring + 5.5 * egui::Vec2::angled(-std::f32::consts::FRAC_PI_2 + std::f32::consts::TAU * f * i as f32 / n as f32);
                ui.painter().add(egui::Shape::line((0..=n).map(at).collect(), egui::Stroke::new(2.0, level(f))));
            }
            let b = b.on_hover_text("Context and limits (/context, /usage)");
            menu(&b, menu_id(log, "usage"), 280.0, |ui| usage(ui, &cat, &info));

            let n = info.helping();
            let label = if n > 0 { small(format!("Agents {n}")).color(Status::Running.color()) } else { small("Agents") };
            let b = ui.add(egui::Button::new(label).frame_when_inactive(false)).on_hover_text("Claude's helpers (/agents)");
            menu(&b, menu_id(log, "agents"), 320.0, |ui| agents(ui, &cat, &info));

            let label = small(cat.model_label(&setup, Some(&info)));
            let b = ui.add(egui::Button::new(label).frame_when_inactive(false)).on_hover_text("Model and effort (/model)");
            menu(&b, menu_id(log, "model"), 320.0, |ui| model_choices(ui, &cat, Some(&info), &mut setup));

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                send(ui);
                let b = ui.add(egui::Button::new(small(setup.mode.label())).frame_when_inactive(false)).on_hover_text("What it does without asking (/permissions)");
                menu(&b, menu_id(log, "mode"), 340.0, |ui| mode_choices(ui, &cat, unity, &mut setup));
            });
        });
        self.claude.catalog = cat;
        if self.claude.get(log).is_some_and(|t| t.setup != setup) {
            self.actions.push(Action::Claude { path: log.to_owned(), cmd: ClaudeCmd::Setup(setup) });
        }
    }

    /// Notes and images to mention in the message.
    fn add_to_draft(&mut self, ui: &mut egui::Ui, log: &str) {
        let id = egui::Id::unique(("chat-add", log));
        let mut q = ui.data(|d| d.get_temp::<String>(id)).unwrap_or_default();
        let r = ui.add(egui::TextEdit::singleline(&mut q).hint_text("Find a note or an image…").desired_width(f32::INFINITY));
        if ui.memory(|m| m.focused().is_none()) {
            r.request_focus();
        }
        let want = q.to_lowercase();
        let found: Vec<String> = self
            .vault
            .files()
            .map(|(p, _)| p.to_owned())
            .filter(|p| !p.starts_with("_claude/") && p.to_lowercase().contains(&want))
            .take(12)
            .collect();
        for p in found {
            let name = p.strip_suffix(".md").unwrap_or(&p).to_owned();
            if ui.add(egui::Button::selectable(false, small(&name)).truncate()).clicked() {
                if board_core::canvas_file::is_image_path(&p) {
                    self.attach_image(ui.ctx(), log, p);
                    q.clear();
                    ui.close();
                    continue;
                } else if let Some(t) = self.claude.get_mut(log) {
                    let space = if t.draft.is_empty() || t.draft.ends_with(char::is_whitespace) { "" } else { " " };
                    t.draft += &format!("{space}[[{name}]] ");
                }
                q.clear();
                ui.close();
                self.to_end_of_draft(ui.ctx(), log);
            }
        }
        ui.label(RichText::new("You can also paste an image, or copy a reference from a board.").size(12.0).weak());
        ui.data_mut(|d| d.insert_temp(id, q));
    }

    /// Send an image of the vault along with the next message.
    /// Its name goes into the text where the cursor is, to write about it there.
    pub fn attach_image(&mut self, ctx: &egui::Context, log: &str, path: String) {
        let Some(t) = self.claude.get_mut(log) else { return };
        let i = t.images.iter().position(|i| i.path == path).unwrap_or_else(|| {
            let sent = t.rounds.iter().flat_map(|r| split_images(&r.prompt).1).filter_map(|i| i.name);
            let taken: Vec<String> = sent.chain(t.images.iter().map(|i| i.name.clone())).collect();
            t.images.push(Attached { name: image_name(&path, &taken), path });
            t.images.len() - 1
        });
        let id = prompt_id(log);
        let mut s = egui::TextEdit::load_state(ctx, id).unwrap_or_default();
        let n = t.draft.chars().count();
        let sel = s.cursor.char_range().map_or(n..n, |r| r.as_sorted_char_range().start.0..r.as_sorted_char_range().end.0);
        let byte = |c: usize| t.draft.char_indices().nth(c).map_or(t.draft.len(), |(b, _)| b);
        let (from, to) = (byte(sel.start.min(n)), byte(sel.end.min(n)));
        let space = |c: Option<char>| if c.is_some_and(|c| !c.is_whitespace()) { " " } else { "" };
        let mark = format!("{}{} ", space(t.draft[..from].chars().next_back()), t.images[i].mark());
        t.draft.replace_range(from..to, &mark);
        let after = sel.start.min(n) + mark.chars().count();
        s.cursor.set_char_range(Some(egui::text::CCursorRange::one(egui::text::CCursor::new(after))));
        s.store(ctx, id);
        crate::previews::focus(ctx, id);
    }

    /// Take an image off the next message, and its name out of the text.
    pub fn detach_image(&mut self, log: &str, i: usize) {
        if let Some(t) = self.claude.get_mut(log)
            && i < t.images.len()
        {
            let mark = t.images.remove(i).mark();
            t.draft = t.draft.replace(&format!("{mark} "), "").replace(&mark, "");
        }
    }

    /// Write on at the end of the draft.
    fn to_end_of_draft(&self, ctx: &egui::Context, log: &str) {
        let id = prompt_id(log);
        ctx.memory_mut(|m| m.request_focus(id));
        let n = self.claude.get(log).map_or(0, |t| t.draft.chars().count());
        let mut s = egui::TextEdit::load_state(ctx, id).unwrap_or_default();
        s.cursor.set_char_range(Some(egui::text::CCursorRange::one(egui::text::CCursor::new(n))));
        s.store(ctx, id);
    }

    /// The commands that fit what's being typed, above the box. Takes the keys that pick one.
    pub fn slash_commands(&mut self, ui: &mut egui::Ui, log: &str) {
        let Some(t) = self.claude.get(log).filter(|t| t.draft.starts_with('/')) else { return };
        let list = matching(&self.claude.catalog, &t.draft);
        if list.is_empty() {
            return;
        }
        let id = egui::Id::unique(("chat-commands", log));
        let (typed, mut at) = ui.data(|d| d.get_temp::<(String, usize)>(id)).unwrap_or_default();
        if typed != t.draft {
            at = 0;
        }
        let typed = t.draft.clone();
        let mut picked = None;
        if ui.memory(|m| m.has_focus(prompt_id(log))) {
            let key = |k| ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, k));
            if key(egui::Key::ArrowDown) {
                at = (at + 1) % list.len();
            }
            if key(egui::Key::ArrowUp) {
                at = (at + list.len() - 1) % list.len();
            }
            if key(egui::Key::Tab) || key(egui::Key::Enter) {
                picked = Some(at);
            }
        }
        let first = at.saturating_sub(LISTED - 1);
        egui::Frame::new().fill(crate::theme::PANEL).stroke(egui::Stroke::new(1.0, crate::theme::EDGE)).corner_radius(6.0).inner_margin(6).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 1.0;
            for (i, c) in list.iter().enumerate().skip(first).take(LISTED) {
                let about = c.about.lines().next().unwrap_or("");
                let text = (small(format!("/{}", c.name)).strong(), RichText::new(about).size(12.0).weak());
                if ui.add(egui::Button::selectable(i == at, text).truncate().min_size(egui::vec2(ui.available_width(), 0.0))).clicked() {
                    picked = Some(i);
                }
            }
            if list.len() > LISTED {
                ui.label(RichText::new(format!("{} in all; type to narrow it down", list.len())).size(12.0).weak());
            }
        });
        ui.data_mut(|d| d.insert_temp(id, (typed, at)));
        let Some(c) = picked.map(|i| list[i].clone()) else { return };
        let Some(t) = self.claude.get_mut(log) else { return };
        if let Some((_, menu, _)) = OWN.iter().find(|(n, ..)| *n == c.name) {
            t.draft.clear();
            egui::Popup::open_id(ui.ctx(), menu_id(log, menu));
        } else if c.hint.is_empty() {
            t.draft = format!("/{}", c.name);
            self.actions.push(Action::Claude { path: log.to_owned(), cmd: ClaudeCmd::Reply });
        } else {
            t.draft = format!("/{} ", c.name);
            self.to_end_of_draft(ui.ctx(), log);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_by_what_is_typed() {
        let c = |n: &str| Command { name: n.into(), about: String::new(), hint: String::new() };
        let cat = Catalog { commands: vec![c("compact"), c("context"), c("unity:build-gtk"), c("security-review")], ..Default::default() };
        let names = |q: &str| matching(&cat, q).into_iter().map(|c| c.name).collect::<Vec<_>>();
        assert_eq!(names("/co"), ["context", "compact"]);
        assert_eq!(names("/u"), ["usage", "unity:build-gtk", "security-review"]);
        assert!(names("/compact keep the plan").is_empty(), "it's being written already");
        assert!(names("and/or").is_empty());
    }
}
