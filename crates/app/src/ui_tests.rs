//! The app used without a window: real clicks and keys on a vault in a temp folder.

use board_core::{Storage, WidgetKind};
use eframe::egui::{self, Event, Key, Modifiers, PointerButton, Pos2, pos2, vec2};
use egui_kittest::{Harness, kittest::Queryable};

use crate::app::{Action, AppConfig, CanvasItem, Stage, TaskSeed, View, WorkspaceApp};
use crate::results::Part;
use crate::storage::NativeStorage;
use crate::tasks;

struct Bench {
    h: Harness<'static, WorkspaceApp>,
    dir: std::path::PathBuf,
}

impl Drop for Bench {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn png(w: u32, h: u32, rgb: [u8; 3]) -> Vec<u8> {
    let img = image::RgbImage::from_fn(w, h, |x, y| {
        let k = 0.6 + 0.4 * ((x / 24 + y / 24) % 2) as f32;
        image::Rgb(rgb.map(|c| (f32::from(c) * k) as u8))
    });
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png).unwrap();
    out.into_inner()
}

impl Bench {
    fn new(files: &[(&str, &str)]) -> Self {
        Self::build(files, false)
    }

    fn build(files: &[(&str, &str)], draw: bool) -> Self {
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("workspace-ui-{}-{n}", std::process::id()));
        let mut st = NativeStorage::new(dir.clone());
        for (p, t) in files {
            st.write(p, t.as_bytes()).unwrap();
        }
        st.write("_attachments/before.png", &png(480, 300, [200, 90, 80])).unwrap();
        st.write("_attachments/after.png", &png(480, 300, [80, 170, 120])).unwrap();
        st.write("Board.canvas", br#"{"nodes":[{"id":"n1","type":"text","text":"Slow in the forest\nmostly trees","x":0,"y":0,"width":260,"height":120}],"edges":[]}"#)
            .unwrap();
        let builder = Harness::builder().with_size(vec2(1440.0, 900.0)).with_accessibility_check(false);
        let builder = if draw { builder.wgpu() } else { builder };
        let h = builder.build_eframe(move |cc| {
            if draw {
                cc.egui_ctx.set_fonts(crate::fonts::load("Lato", "Cascadia Code"));
            }
            WorkspaceApp::new(cc, Box::new(st), "Test".into(), AppConfig::default())
        });
        let mut b = Self { h, dir };
        b.steps(3);
        b
    }

    fn steps(&mut self, n: usize) {
        self.h.run_steps(n);
    }

    fn act(&mut self, a: Action) {
        self.h.state_mut().actions.push(a);
        self.steps(3);
    }

    fn open(&mut self, p: &str) {
        self.act(Action::Open(p.into()));
    }

    fn text(&mut self, p: &str) -> String {
        self.h.state_mut().flush();
        std::fs::read_to_string(self.dir.join(p)).unwrap_or_else(|e| panic!("{p}: {e}"))
    }

    fn button(&mut self, pos: Pos2, button: PointerButton) {
        self.h.event(Event::PointerMoved(pos));
        self.steps(1);
        for pressed in [true, false] {
            self.h.event(Event::PointerButton { pos, button, pressed, modifiers: Modifiers::NONE });
            self.steps(1);
        }
        self.steps(2);
    }

    fn click(&mut self, label: &str) {
        let at = self.h.get_by_label(label).rect().center();
        self.button(at, PointerButton::Primary);
    }

    fn at(&self, label: &str) -> Pos2 {
        self.h.get_by_label(label).rect().center()
    }

    fn write(&mut self, t: &str) {
        self.h.event(Event::Text(t.into()));
        self.steps(2);
    }

    fn key(&mut self, k: Key) {
        self.h.key_press(k);
        self.steps(3);
    }

    fn ctrl(&mut self, k: Key) {
        self.h.key_press_modifiers(Modifiers::COMMAND, k);
        self.steps(3);
    }

    fn drag(&mut self, from: Pos2, to: Pos2) {
        self.h.event(Event::PointerMoved(from));
        self.steps(1);
        self.h.event(Event::PointerButton { pos: from, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE });
        self.steps(1);
        for i in 1..=6 {
            self.h.event(Event::PointerMoved(from + (to - from) * (i as f32 / 6.0)));
            self.steps(1);
        }
        self.h.event(Event::PointerButton { pos: to, button: PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE });
        self.steps(3);
    }

    fn app(&mut self) -> &mut WorkspaceApp {
        self.h.state_mut()
    }

    fn card(&mut self, title: &str) -> tasks::Card {
        self.app().task_cards().into_iter().find(|c| c.title == title).unwrap_or_else(|| panic!("no task {title}"))
    }
}

#[test]
fn clicking_a_paragraph_writes_in_it() {
    let mut b = Bench::new(&[("N.md", "# Head\r\n\r\nFirst one\r\n\r\nSecond one\r\n")]);
    b.open("N.md");
    b.click("Second one");
    assert!(b.app().note.as_ref().unwrap().edit.is_some(), "a click opens the block");
    b.key(Key::End);
    b.write(", longer");
    assert_eq!(b.text("N.md"), "# Head\r\n\r\nFirst one\r\n\r\nSecond one, longer\r\n");
    // Up goes to the block above; Esc stops writing but stays on the page.
    b.key(Key::ArrowUp);
    b.write("!");
    b.key(Key::Escape);
    assert!(b.app().note.as_ref().unwrap().edit.is_none());
    assert_eq!(b.app().view, View::Note("N.md".into()));
    assert_eq!(b.text("N.md"), "# Head\r\n\r\nFirst one!\r\n\r\nSecond one, longer\r\n");
    b.ctrl(Key::Z);
    b.ctrl(Key::Z);
    assert_eq!(b.text("N.md"), "# Head\r\n\r\nFirst one\r\n\r\nSecond one\r\n");
}

#[test]
fn the_empty_page_below_adds_to_the_end() {
    let mut b = Bench::new(&[("N.md", "Only line\n")]);
    b.open("N.md");
    let p = b.at("Only line");
    b.button(p + vec2(0.0, 90.0), PointerButton::Primary);
    b.write("- milk");
    b.key(Key::Enter);
    b.write("eggs");
    assert_eq!(b.text("N.md"), "Only line\n\n- milk\n- eggs\n");
    // Clicking there and writing nothing leaves no trace.
    b.key(Key::Escape);
    b.button(p + vec2(0.0, 160.0), PointerButton::Primary);
    b.key(Key::Escape);
    assert_eq!(b.text("N.md"), "Only line\n\n- milk\n- eggs\n");
}

#[test]
fn checkboxes_still_tick_while_writing_elsewhere() {
    let mut b = Bench::new(&[("N.md", "Top\n\n- [ ] one\n- [ ] two\n")]);
    b.open("N.md");
    b.click("Top");
    b.write("X");
    let p = b.at("two");
    b.button(pos2(p.x - b.h.get_by_label("two").rect().width() / 2.0 - 14.0, p.y), PointerButton::Primary);
    let t = b.text("N.md");
    assert!(t.contains("- [ ] one\n- [x] two"), "{t}");
}

#[test]
fn pasted_images_and_text_go_under_the_pointer() {
    let mut b = Bench::new(&[("N.md", "One\n\nTwo\n")]);
    b.open("N.md");
    let p = b.at("One");
    b.h.event(Event::PointerMoved(p));
    b.steps(2);
    let img = egui::ColorImage::filled([8, 8], egui::Color32::RED);
    b.h.event(Event::PasteImage(std::sync::Arc::new(img)));
    b.steps(3);
    let t = b.text("N.md");
    assert!(t.starts_with("One\n\n![[Pasted image ") && t.ends_with(".png]]\n\nTwo\n"), "{t}");
    b.h.event(Event::Paste("from elsewhere".into()));
    b.steps(2);
    assert!(b.text("N.md").starts_with("One\n\nfrom elsewhere\n\n![["));
}

#[test]
fn a_line_becomes_a_task_from_its_menu() {
    let mut b = Bench::new(&[("Ideas.md", "Plans:\n\n- Roll gets two charges\n- Bigger map\n")]);
    b.open("Ideas.md");
    let p = b.at("Bigger map");
    b.button(p, PointerButton::Secondary);
    b.click("Make a task of this item");
    b.steps(3);
    assert_eq!(b.app().view, View::Task("_tasks/Bigger map.md".into()));
    let t = b.text("_tasks/Bigger map.md");
    assert!(t.contains("# Bigger map\n\nFrom [[Ideas]]\n"), "{t}");
    assert_eq!(b.card("Bigger map").stage, Stage::Todo);
}

#[test]
fn blocks_and_notes_go_to_canvases() {
    let mut b = Bench::new(&[("N.md", "Put me up\n")]);
    b.open("N.md");
    b.act(Action::ToCanvas { item: CanvasItem::Card("Put me up".into()), board: Some("Board.canvas".into()) });
    b.act(Action::ToCanvas { item: CanvasItem::File("N.md".into()), board: Some("Board.canvas".into()) });
    b.act(Action::ToCanvas { item: CanvasItem::Image("_attachments/after.png".into()), board: Some("Board.canvas".into()) });
    assert_eq!(b.app().view, View::Note("N.md".into()), "stays on the page");
    let json = b.text("Board.canvas");
    assert!(json.contains("Put me up") && json.contains("\"N.md\"") && json.contains("after.png"), "{json}");
    b.open("Board.canvas");
    let id = b.app().current_board().unwrap();
    let rects: Vec<_> = b.app().vault.loaded_board(id).unwrap().all_widgets().iter().map(|w| w.rect).collect();
    assert_eq!(rects.len(), 4);
    for (i, r) in rects.iter().enumerate() {
        assert!(rects[i + 1..].iter().all(|o| !o.intersects(r)), "nothing is covered");
    }
}

#[test]
fn board_items_become_tasks_that_link_back() {
    let mut b = Bench::new(&[]);
    b.open("Board.canvas");
    let id = b.app().current_board().unwrap();
    let w = b.app().vault.loaded_board(id).unwrap().all_widgets()[0].id;
    b.act(Action::TaskFrom(w));
    let t = b.text("_tasks/Slow in the forest.md");
    assert!(t.contains("mostly trees\n\nFrom [Slow in the forest](<Board.canvas#n1>)"), "{t}");
    // And the link opens the board at the item.
    b.act(Action::FollowLink { target: "Board.canvas#n1".into(), from: "_tasks/Slow in the forest.md".into() });
    assert_eq!(b.app().view, View::Board("Board.canvas".into()));
    let (sel, board) = (b.app().selected, b.app().current_board().unwrap());
    let kind = b.app().vault.loaded_board(board).unwrap().widget(sel.unwrap()).unwrap().kind.clone();
    assert!(matches!(kind, WidgetKind::Card { .. }));
}

#[test]
fn tasks_are_added_dragged_and_opened() {
    let mut b = Bench::new(&[("N.md", "x")]);
    b.open("N.md");
    b.ctrl(Key::T);
    assert_eq!(b.app().view, View::Tasks);
    let p = b.h.get_by_label_contains("To do").rect().left_bottom() + vec2(60.0, 22.0);
    b.button(p, PointerButton::Primary);
    for t in ["One", "Two"] {
        b.write(t);
        b.key(Key::Enter);
    }
    assert_eq!((b.card("One").stage, b.card("Two").stage), (Stage::Todo, Stage::Todo));
    assert!(b.card("Two").order < b.card("One").order, "new ones go on top");
    // Below the other one in the same column, then to another.
    let (one, two) = (b.at("One"), b.at("Two"));
    assert!(two.y < one.y);
    b.drag(two, one + vec2(0.0, 30.0));
    assert!(b.card("Two").order > b.card("One").order);
    let doing = b.at("Doing");
    b.drag(one + vec2(0.0, -40.0), doing + vec2(60.0, 200.0));
    assert_eq!(b.card("One").stage, Stage::Doing, "{:?}", b.app().task_cards());
    b.click("One");
    assert_eq!(b.app().view, View::Task("_tasks/One.md".into()));
    b.ctrl(Key::T);
    assert_eq!(b.app().view, View::Note("N.md".into()), "back to where you were");
}

#[test]
fn a_new_task_is_named_then_described() {
    let mut b = Bench::new(&[]);
    b.act(Action::MakeTask(TaskSeed::default()));
    b.write("Fix the");
    b.write(" dash: now");
    b.key(Key::Enter);
    b.write("It's too fast.");
    b.key(Key::Escape);
    assert_eq!(b.app().view, View::Task("_tasks/Fix the dash now.md".into()));
    let t = b.text("_tasks/Fix the dash now.md");
    assert!(t.ends_with("# Fix the dash: now\n\nIt's too fast.\n"), "{t:?}");
    // Renaming it keeps links to it.
    b.app().storage.write("L.md", b"see [[Fix the dash now]]").unwrap();
    let st = NativeStorage::new(b.dir.clone());
    b.app().vault.rescan(&st);
    b.app().rename("_tasks/Fix the dash now.md", "Slower dash");
    b.steps(2);
    assert_eq!(b.text("L.md"), "see [[Slower dash]]");
    assert_eq!(b.card("Slower dash").path, "_tasks/Slower dash.md");
}

#[test]
fn before_and_after_is_recorded_with_the_task() {
    let mut b = Bench::new(&[]);
    b.act(Action::MakeTask(TaskSeed { title: "Trees".into(), body: "Slow".into() }));
    b.click("+ Comparison");
    let zone = b.app().result_zones.iter().find(|z| z.2 == Part::After).unwrap().0;
    b.h.event(Event::PointerMoved(zone.center()));
    b.steps(2);
    b.h.event(Event::PasteImage(std::sync::Arc::new(egui::ColorImage::filled([8, 8], egui::Color32::GREEN))));
    b.steps(3);
    let t = b.text("_tasks/results/Trees/results.md");
    assert!(t.contains("### Before\n\n\n### After\n![[Pasted image "), "{t}");
    assert!(!b.text("_tasks/Trees.md").contains("![["), "not in the description");
    let before = b.app().result_zones.iter().find(|z| z.2 == Part::Before).unwrap().0;
    b.button(before.center(), PointerButton::Primary);
    b.write("stutters");
    b.key(Key::Escape);
    assert!(b.text("_tasks/results/Trees/results.md").contains("### Before\nstutters\n"));
    assert_eq!(b.card("Trees").results.as_deref(), Some("_tasks/results/Trees"));
}

#[test]
fn issues_become_tasks_and_follow_edits() {
    use crate::github::{Content, Issue, Outcome};
    let mut b = Bench::new(&[]);
    b.app().vault.state.github_issues = true;
    b.app().take_outcomes(vec![Outcome::New(Issue { number: 7, content: Content::new("Crash on load", "steps", false) })]);
    b.steps(2);
    let c = b.card("Crash on load");
    assert_eq!((c.issue, c.stage), (Some(7), Stage::Todo));
    let was = Content::new("Crash on load", "steps", false).print();
    let new = Content::new("Crash on start", "more steps", true);
    b.app().take_outcomes(vec![Outcome::Pulled { path: c.path.clone(), was: 1, content: new.clone() }]);
    assert_eq!(b.card("Crash on load").stage, Stage::Todo, "edited meanwhile: left alone");
    b.app().take_outcomes(vec![Outcome::Pulled { path: c.path.clone(), was, content: new }]);
    let c = b.card("Crash on start");
    assert_eq!((c.path.as_str(), c.stage), ("_tasks/Crash on start.md", Stage::Done));
    assert!(b.text(&c.path).ends_with("# Crash on start\n\nmore steps\n"));
    // Deleted here: it doesn't come back.
    b.app().trash(&c.path);
    b.app().take_outcomes(vec![Outcome::New(Issue { number: 7, content: Content::new("Crash on start", "", false) })]);
    assert!(b.app().task_cards().is_empty());
}

const LOG: &str = "---\nclaude-task: true\nstatus: done\nsession: abc\nproject: E:/Game\nseconds: 95\ncreated: 2026-12-30 10:00 UTC\n---\n# Trees\n\n## Prompt\nTrees\n\n## Steps\n- Read `Assets/Tree.cs`\n- Edit `Assets/Tree.cs`\n\n## Result\nThe trees are now drawn with **one** material.\n\n- Draw calls went from 2,140 to 310\n- Nothing else changed\n\n## Changed files\n- `Assets/Tree.cs`\n";
const RESULTS: &str = "## Frame time\nForest scene, 60 s average.\n\n| Metric | Before | After |\n|---|---|---|\n| Frame time | 16.4 ms | 9.2 ms |\n| FPS | 61 | 109 |\n| Memory | 812 MB | 840 MB |\n\n## Forest at noon\n### Before\n![[before.png]]\n\n### After\n![[after.png]]\n";

/// Draws the main screens to images, to look at without a window.
/// If it reports a lost device, set `$env:WGPU_BACKEND = "vulkan"` first.
/// `$env:WORKSPACE_SHOTS = "<folder>"; cargo test -p workspace draw_the_screens -- --ignored`
#[test]
#[ignore = "needs a GPU"]
fn draw_the_screens() {
    let out = std::path::PathBuf::from(std::env::var("WORKSPACE_SHOTS").unwrap_or_else(|_| "target/shots".into()));
    std::fs::create_dir_all(&out).unwrap();
    let note = "# Forest level\n\nThe forest is the first area. It should feel **dense** but stay readable, see [[Ideas]].\n\n> [!note] Remember\n> The camera is at 55 degrees.\n\n![[after.png]]\n\n- [x] Block out the paths\n- [ ] Place the first camp\n- [ ] Roll gets two charges\n\n| Enemy | HP |\n|---|---|\n| Wolf | 40 |\n| Bear | 220 |\n";
    let task = |title: &str, stage: &str, order: i32, more: &str, body: &str| {
        format!("---\ntask: true\nstage: {stage}\norder: {order}\n{more}---\n# {title}\n\n{body}\n")
    };
    let trees = task("Trees are slow to draw", "review", 1, "issue: 12\nclaude: \"[[_claude/Trees]]\"\nresults: _tasks/results/Trees\n", "Each tree has its own material. Share one.\n\n- [x] Measure\n- [ ] Check at night\n\nFrom [[Forest]]");
    let t2 = task("Roll gets two charges", "todo", 1, "", "");
    let t3 = task("The bear trap should root for two seconds and show a ring first", "todo", 2, "issue: 14\n", "- [ ] ring\n- [ ] root");
    let t4 = task("Dash trail", "doing", 1, "", "x");
    let t5 = task("Title screen", "done", 1, "issue: 3\n", "");
    let files = [
        ("Forest.md", note),
        ("Ideas.md", "- a\n- b\n"),
        ("_tasks/Trees are slow to draw.md", &trees),
        ("_tasks/Roll gets two charges.md", &t2),
        ("_tasks/The bear trap.md", &t3),
        ("_tasks/Dash trail.md", &t4),
        ("_tasks/Title screen.md", &t5),
        ("_tasks/results/Trees/results.md", RESULTS),
        ("_claude/Trees.md", LOG),
    ];
    let mut b = Bench::build(&files, true);
    let shoot = |b: &mut Bench, name: &str| {
        b.steps(4);
        b.h.render().unwrap().save(out.join(format!("{name}.png"))).unwrap();
    };
    b.open("Forest.md");
    shoot(&mut b, "note");
    let p = b.at("Block out the paths");
    b.button(p, PointerButton::Primary);
    shoot(&mut b, "note-writing");
    b.key(Key::Escape);
    b.button(p, PointerButton::Secondary);
    shoot(&mut b, "note-menu");
    b.key(Key::Escape);
    b.act(Action::ShowTasks);
    shoot(&mut b, "tasks");
    b.open("_tasks/Trees are slow to draw.md");
    shoot(&mut b, "task");
    b.h.event(Event::PointerMoved(pos2(700.0, 500.0)));
    b.h.event(Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta: vec2(0.0, -620.0), phase: egui::TouchPhase::Move, source: egui::MouseWheelSource::Unknown, modifiers: Modifiers::NONE });
    b.steps(30);
    shoot(&mut b, "task-results");
    b.act(Action::MakeTask(TaskSeed::default()));
    shoot(&mut b, "task-new");
    b.open("Board.canvas");
    shoot(&mut b, "board");
}
