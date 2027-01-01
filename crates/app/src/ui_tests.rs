//! The app used without a window: real clicks and keys on a vault in a temp folder.

use board_core::{Storage, WidgetKind};
use eframe::egui::{self, Event, Key, Modifiers, PointerButton, Pos2, pos2, vec2};
use egui_kittest::{Harness, kittest::Queryable};

use crate::claude_info::Mode;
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
        let builder = if draw { builder.with_pixels_per_point(1.5).wgpu() } else { builder };
        let h = builder.build_eframe(move |cc| {
            let app = WorkspaceApp::new(cc, Box::new(st), "Test".into(), AppConfig::default());
            if draw {
                cc.egui_ctx.set_fonts(crate::fonts::load("Lato", "Cascadia Code"));
            }
            app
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

    /// Something in the sidebar, where its name may be elsewhere too.
    fn side(&self, label: &str) -> Pos2 {
        let all = self.h.query_all_by_label(label).map(|n| n.rect().center());
        all.min_by(|a, b| a.x.total_cmp(&b.x)).unwrap_or_else(|| panic!("no {label}"))
    }

    fn click_side(&mut self, label: &str) {
        let at = self.side(label);
        self.button(at, PointerButton::Primary);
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
    b.drag(two, one + vec2(0.0, 120.0));
    assert!(b.card("Two").order > b.card("One").order);
    let doing = b.at("Doing");
    let one = b.at("One");
    b.drag(one, doing + vec2(60.0, 200.0));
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

fn wait_for(b: &mut Bench, done: impl Fn(&WorkspaceApp) -> bool) {
    let start = std::time::Instant::now();
    while !done(b.app()) {
        assert!(start.elapsed().as_secs() < 60, "timed out");
        std::thread::sleep(std::time::Duration::from_millis(30));
        b.steps(1);
    }
    b.steps(2);
}

#[test]
fn priorities_and_parts_on_the_board_of_tasks() {
    let mut b = Bench::new(&[("_tasks/Armor.md", "---\ntask: true\norder: 1\n---\n# Armor\n"), ("_tasks/Boots.md", "---\ntask: true\norder: 2\n---\n# Boots\n\nThey **squeak**.\n"), ("_tasks/Cape.md", "---\ntask: true\norder: 3\n---\n# Cape\n")]);
    b.act(Action::ShowTasks);
    b.h.get_by_label("They squeak.");

    // Onto another: under it.
    let (cape, armor) = (b.at("Cape"), b.at("Armor"));
    let middle = armor + vec2(0.0, 16.0);
    b.drag(cape, middle);
    assert_eq!(b.card("Cape").parent.as_deref(), Some("_tasks/Armor.md"));
    b.h.get_by_label("0/1 parts done");
    assert!(b.at("Cape").y > b.at("Armor").y && b.at("Cape").y < b.at("Boots").y && b.at("Cape").x > b.at("Armor").x);
    // Not the other way around as well.
    b.act(Action::Nest { path: "_tasks/Armor.md".into(), parent: Some("_tasks/Cape.md".into()), stage: Stage::Todo, order: None });
    assert_eq!(b.card("Armor").parent, None);
    // Below the last one: on its own again.
    let (cape, boots) = (b.at("Cape"), b.at("Boots"));
    b.drag(cape, boots + vec2(0.0, 120.0));
    assert_eq!(b.card("Cape").parent, None);
    assert!(b.at("Cape").y > b.at("Boots").y);

    // The important one goes on top.
    b.click("Priority of Cape");
    b.click("1 · most important");
    assert_eq!(b.card("Cape").priority, Some(1));
    assert!(b.at("Cape").y < b.at("Armor").y);
    assert!(b.text("_tasks/Cape.md").contains("priority: 1"));

    // And a new one below it, with what's known from the start.
    b.h.ctx.memory_mut(|m| m.request_focus(egui::Id::unique("new-task")));
    b.steps(1);
    b.write("Gloves");
    b.click("2");
    b.h.ctx.memory_mut(|m| m.request_focus(egui::Id::unique("new-task")));
    b.steps(1);
    b.key(Key::Enter);
    let g = b.card("Gloves");
    assert_eq!((g.priority, g.created.is_some()), (Some(2), true));
    assert!(b.at("Cape").y < b.at("Gloves").y && b.at("Gloves").y < b.at("Armor").y);

    // Parts can be added on the task's own page.
    b.open("_tasks/Armor.md");
    b.h.ctx.memory_mut(|m| m.request_focus(egui::Id::unique("new-part")));
    b.steps(1);
    b.write("Left sleeve");
    b.key(Key::Enter);
    assert_eq!(b.card("Left sleeve").parent.as_deref(), Some("_tasks/Armor.md"));
}

/// The sidebar: a box for every top folder, the app's own folders below, and a search.
#[test]
fn text_is_adjusted_while_looking_at_it() {
    use crate::reading::{Look, look};
    let mut b = Bench::new(&[("Forest.md", "# Forest\n\nDense but readable.\n\nAnother paragraph.")]);
    b.open("Forest.md");
    let apart = |b: &Bench| b.at("Another paragraph.").y - b.at("Dense but readable.").y;
    let before = apart(&b);
    b.click("Aa");
    b.click("Sharp");
    assert!(!look().soft && !b.app().config.look.soft);
    // The menu stays open, and the whole app's size is remembered too.
    b.click("Larger");
    b.steps(3);
    assert!((b.h.ctx.zoom_factor() - 1.1).abs() < 0.01 && (b.app().config.look.zoom - 1.1).abs() < 0.01);
    b.click("Back to normal");
    b.steps(3);
    assert_eq!((look(), b.app().config.look, b.h.ctx.zoom_factor()), (Look::default(), Look::default(), 1.0));
    b.key(Key::Escape);
    // Bigger text, further apart.
    let ctx = b.h.ctx.clone();
    b.app().set_look(&ctx, Look { size: 22.0, lines: 1.8, ..Look::default() });
    b.steps(3);
    assert!(apart(&b) > before * 1.3, "{} then {}", before, apart(&b));
}

#[test]
fn the_sidebar() {
    let mut b = Bench::new(&[
        ("World/Cave/Cave - Build.md", "x"),
        ("World/Cave/Map.canvas", "{}"),
        ("Home.md", "opens first"),
        ("Plans.md", "x"),
        ("_tasks/One.md", "---\ntask: true\n---\n# One\n"),
    ]);
    assert!(b.side("World").y < b.at("Plans").y && b.at("Kept by the app").y < b.at("Task files").y && b.at("Plans").y < b.at("Attachments").y);
    b.click_side("World");
    b.click_side("Cave");
    b.click("Build"); // "Cave - " goes without saying in there
    assert_eq!(b.app().view, View::Note("World/Cave/Cave - Build.md".into()));

    // Into another folder by dragging, from its box to a file's place beside it.
    let (from, to) = (b.at("Plans"), b.side("World"));
    b.drag(from, to);
    assert!(b.dir.join("World/Plans.md").exists());

    // Pinning, and folding that part away.
    let at = b.at("Map");
    b.button(at, PointerButton::Secondary);
    b.click("Pin");
    assert!(b.at("Pinned").y < b.at("Files").y);
    assert_eq!(b.h.query_all_by_label("Map").count(), 2);
    b.click("Pinned");
    assert_eq!(b.h.query_all_by_label("Map").count(), 1);

    b.click_side("World"); // folded; found all the same
    assert!(b.h.query_by_label("Map").is_none());
    b.h.ctx.memory_mut(|m| m.request_focus(egui::Id::unique("find-file").with("box")));
    b.steps(1);
    b.write("mAp");
    b.h.get_by_label("Map");
    assert!(b.h.query_by_label("Files").is_none());
    b.key(Key::Enter);
    assert_eq!(b.app().view, View::Board("World/Cave/Map.canvas".into()));
}

/// Looking at an image, or at another page and back, leaves a page as far down as it was.
#[test]
fn a_page_stays_where_it_was() {
    const TASK: &str = "_tasks/Trees.md";
    let lines = |what: &str| (0..60).map(|n| format!("{what} {n}\n\n")).collect::<String>();
    let text = format!("---\ntask: true\nstage: doing\n---\n# Trees\n\n{}![[after.png]]\n\n{}", lines("above"), lines("below"));
    let mut b = Bench::new(&[(TASK, &text), ("Other.md", "x")]);
    b.open(TASK);
    b.h.event(Event::PointerMoved(pos2(700.0, 500.0)));
    b.h.event(Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta: vec2(0.0, -2600.0), phase: egui::TouchPhase::Move, source: egui::MouseWheelSource::Unknown, modifiers: Modifiers::NONE });
    b.steps(40);
    let was = b.at("below 0");
    assert!(was.y > 300.0 && was.y < 850.0, "{was:?}");

    let image = was - vec2(-60.0, 150.0);
    b.h.ctx.options_mut(|o| o.input_options.max_double_click_delay = 2.0); // steps are long
    b.h.event(Event::PointerMoved(image));
    b.steps(1);
    for _ in 0..2 {
        for pressed in [true, false] {
            b.h.event(Event::PointerButton { pos: image, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
        }
        b.steps(1); // (a whole click at once, or they'd be too far apart for a double one)
    }
    b.steps(2);
    assert!(b.app().preview.is_some());
    b.key(Key::Escape);
    b.steps(3);
    assert!(b.app().preview.is_none());
    assert_eq!((b.app().view.clone(), b.at("below 0")), (View::Task(TASK.into()), was));

    b.open("Other.md");
    b.act(Action::Back);
    b.steps(3);
    assert_eq!((b.app().view.clone(), b.at("below 0")), (View::Task(TASK.into()), was));
}

/// What typing in a long conversation costs per frame, without the graphics card:
/// `cargo test --release -p workspace typing_in_a_long_chat -- --ignored --nocapture`
#[test]
#[ignore = "a measurement"]
fn typing_in_a_long_chat() {
    use eframe::App;
    use serde_json::json;
    let body = "Each tree has its own material. Share one, and check it at night.\n\n".repeat(12);
    let task = format!("---\ntask: true\nstage: doing\nclaude: \"[[_claude/Trees]]\"\n---\n# Trees\n\n{body}");
    let mut files = vec![("_tasks/Trees.md".to_owned(), task), ("_claude/Trees.md".to_owned(), LOG.to_owned())];
    files.extend((0..400).map(|i| (format!("Area {}/Note {i}.md", i % 8), format!("# Note {i}\n\nSee [[Note {}]].\n", i / 2))));
    files.extend((0..60).map(|i| (format!("_tasks/Other {i}.md"), format!("---\ntask: true\nstage: todo\n---\n# Other {i}\n"))));
    let files: Vec<(&str, &str)> = files.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
    let mut b = Bench::new(&files);
    let ctx = b.h.ctx.clone();
    ctx.set_fonts(crate::fonts::load("Lato", "Cascadia Code"));
    for i in 0..8 {
        b.app().vault.set_folder_open(&format!("Area {i}"), true);
    }
    let log = "_claude/Trees.md";
    b.app().load_log(log);
    let t = b.app().claude.get_mut(log).unwrap();
    for i in 0..40 {
        let answer = format!("## Part {i}\n\nThe **material** is shared now, see `Tree.cs`. {}\n\n- one\n- two\n\n| a | b |\n|---|---|\n| 1 | 2 |\n", "It is a lot faster than it was before. ".repeat(12));
        t.rounds.push(crate::claude::Round { prompt: "Go on, and look at the other ones".into(), result: Some(answer.clone()), ..Default::default() });
        for s in 0..25 {
            let id = format!("{i}-{s}");
            t.handle(&json!({"type": "assistant", "message": {"content": [{"type": "tool_use", "id": id, "name": "Bash", "input": {"command": "cat tests", "description": "Look"}}]}}));
            t.handle(&json!({"type": "user", "message": {"content": [{"type": "tool_result", "tool_use_id": id, "content": "a line of output\n".repeat(40)}]}}));
            if s % 6 == 0 {
                t.handle(&json!({"type": "assistant", "message": {"content": [{"type": "text", "text": answer}]}}));
            }
        }
    }
    b.open("_tasks/Trees.md");
    b.steps(5);
    ctx.disable_accesskit(); // as in the app, unless a screen reader is on
    let id = crate::claude_ui::prompt_id(log);
    ctx.memory_mut(|m| m.request_focus(id));
    let mut frame = eframe::Frame::_new_kittest();
    for running in [false, true] {
        let t = b.app().claude.get_mut(log).unwrap();
        t.status = if running { crate::claude::Status::Running } else { crate::claude::Status::Done };
        for typing in [false, true] {
            let (mut logic, mut ui_time, mut mesh, mut soon) = (vec![], vec![], vec![], 0);
            for f in 0..120 {
                let events = if typing && f % 2 == 0 { vec![Event::Text("a".into())] } else { vec![] };
                let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(1920.0, 1030.0))), events, focused: true, time: Some(100.0 + f64::from(f) / 60.0), ..Default::default() };
                let app = b.h.state_mut();
                let (mut a, mut u) = (0.0, 0.0);
                let mut out = ctx.run_ui(input, |ui| {
                    let t = std::time::Instant::now();
                    app.logic(&ui.ctx().clone(), &mut frame);
                    a += t.elapsed().as_secs_f64() * 1e3;
                    let t = std::time::Instant::now();
                    app.ui(ui, &mut frame);
                    u += t.elapsed().as_secs_f64() * 1e3;
                });
                out.textures_delta.clear();
                let t = std::time::Instant::now();
                let delay = out.viewport_output.values().map(|v| v.repaint_delay).min().unwrap();
                soon += u32::from(delay < std::time::Duration::from_millis(20));
                std::hint::black_box(ctx.tessellate(out.shapes, out.pixels_per_point));
                if f >= 20 {
                    logic.push(a);
                    ui_time.push(u);
                    mesh.push(t.elapsed().as_secs_f64() * 1e3);
                }
            }
            let line = |mut v: Vec<f64>| {
                v.sort_by(f64::total_cmp);
                format!("{:5.2} (worst {:5.2})", v[v.len() / 2], v[v.len() - 1])
            };
            println!("running {running:5} typing {typing:5}: logic {} ui {} mesh {} ms, {soon}/120 redraw at once", line(logic), line(ui_time), line(mesh));
        }
    }
    // Typing for real: what's typed is saved meanwhile, and the running task saves its log.
    for i in 0..2400 {
        std::fs::create_dir_all(b.dir.join(format!("Old/Part {}", i % 60))).unwrap();
        std::fs::write(b.dir.join(format!("Old/Part {}/Page {i}.md", i % 60)), format!("# Page {i}\n\nSee [[Note {}]].\n", i % 300)).unwrap();
    }
    std::thread::sleep(std::time::Duration::from_millis(500));
    let mut times = vec![];
    for f in 0..600 {
        let events = if f % 8 == 0 { vec![Event::Text("a".into())] } else { vec![] };
        let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(1920.0, 1030.0))), events, focused: true, time: Some(200.0 + f64::from(f) / 60.0), ..Default::default() };
        let app = b.h.state_mut();
        if f % 50 == 0 {
            app.vault.write_text(log, &format!("{LOG}{f}"), &mut *app.storage).unwrap();
        }
        let t = std::time::Instant::now();
        let mut out = ctx.run_ui(input, |ui| {
            app.logic(&ui.ctx().clone(), &mut frame);
            app.ui(ui, &mut frame);
        });
        out.textures_delta.clear();
        if f > 60 {
            times.push(t.elapsed().as_secs_f64() * 1e3);
        }
        std::thread::sleep(std::time::Duration::from_millis(14));
    }
    let slow = times.iter().filter(|t| **t > 10.0).count();
    times.sort_by(f64::total_cmp);
    println!("while saving: median {:.2} ms, worst {:.2} ms, {slow} of {} frames over 10 ms", times[times.len() / 2], times[times.len() - 1], times.len());
    println!("vault files: {}", b.app().vault.file_count());
    let app = b.app();
    app.vault.rescan(&*app.storage);
    let t = std::time::Instant::now();
    app.vault.backlinks("Area 1/Note 1.md", &*app.storage);
    println!("finding what links to a note: {:.0} ms the first time", t.elapsed().as_secs_f64() * 1e3);
}

/// Links to videos are videos on boards and in notes, unless there's more on the card.
#[test]
fn videos_on_boards_and_in_notes() {
    use crate::videos::{Video, key};
    const LINK: &str = "https://youtu.be/aqz-KE-bpKQ";
    let board = format!(r#"{{"nodes":[{{"id":"v","type":"text","text":"{LINK}","x":0,"y":0,"width":300,"height":80}},{{"id":"t","type":"text","text":"see {LINK}","x":0,"y":400,"width":300,"height":80}}],"edges":[]}}"#);
    let mut b = Bench::new(&[("V.canvas", &board), ("N.md", &format!("Watch this:\n\n{LINK}\n\nEnd, and {LINK} is only a link\n"))]);
    b.app().videos.set_about("aqz-KE-bpKQ", "Big Buck Bunny", png(320, 180, [90, 140, 220]));
    b.open("V.canvas");
    b.click("Play the video"); // (there's one)
    let size = |b: &mut Bench, n: usize| {
        let cur = b.app().current_board().unwrap();
        let mut all: Vec<_> = b.app().vault.loaded_board(cur).unwrap().all_widgets().into_iter().map(|w| (w.node_id.clone(), w.rect.width(), w.rect.height())).collect();
        all.sort_by(|a, b| a.0.cmp(&b.0));
        (all[n].1, all[n].2)
    };
    assert_eq!(size(&mut b, 1), (480.0, 270.0), "it got room to play in");
    if cfg!(windows) {
        assert!(b.h.query_by_label("Play the video").is_none());
        b.click("Stop the video");
    }
    b.h.get_by_label("Play the video");

    // Pasted on the board, it has room right away.
    b.h.event(Event::PointerMoved(pos2(900.0, 700.0)));
    b.h.event(Event::Paste("https://www.youtube.com/watch?v=aqz-KE-bpKQ&t=30".into()));
    b.steps(3);
    let cur = b.app().current_board().unwrap();
    assert!(b.app().vault.loaded_board(cur).unwrap().all_widgets().into_iter().any(|w| Video::of_widget(&w.kind).is_some_and(|v| v.start == 30) && w.rect.width() == 480.0));

    b.open("N.md");
    b.click("Play the video");
    assert!(b.app().note.as_ref().unwrap().edit.is_none(), "pressing it doesn't start writing");
    if cfg!(windows) {
        let k = key(("page", "aqz-KE-bpKQ"));
        assert!(b.app().videos.is_playing(k));
        b.open("V.canvas");
        assert!(!b.app().videos.is_playing(k), "going elsewhere stops it");
    }
}

/// Other programs' changes arrive: what's new shows up and what's gone goes, but a file
/// that is only saved again doesn't have the whole vault read.
#[test]
fn changes_on_disk_are_noticed() {
    let mut b = Bench::new(&[("A.md", "see [[B]]\n"), ("B.md", "b\n"), ("C.md", "c\n")]);
    let has = |b: &mut Bench, want: &dyn Fn(&mut WorkspaceApp) -> bool| {
        let start = std::time::Instant::now();
        while !want(b.app()) {
            assert!(start.elapsed().as_secs() < 10, "it wasn't noticed");
            std::thread::sleep(std::time::Duration::from_millis(20));
            b.steps(1);
        }
    };
    let links = |a: &mut WorkspaceApp| a.vault.backlinks("B.md", &*a.storage);
    assert_eq!(links(b.app()).len(), 1);
    // As editors save: a temporary file that takes the old one's place.
    std::fs::write(b.dir.join(".C.md.tmp"), "now [[B]] too\n").unwrap();
    std::fs::rename(b.dir.join(".C.md.tmp"), b.dir.join("C.md")).unwrap();
    has(&mut b, &|a| links(a).len() == 2);
    std::fs::create_dir_all(b.dir.join("New")).unwrap();
    std::fs::write(b.dir.join("New/D.md"), "d\n").unwrap();
    has(&mut b, &|a| a.vault.contains("New/D.md"));
    std::fs::rename(b.dir.join("New"), b.dir.join("Newer")).unwrap();
    has(&mut b, &|a| a.vault.contains("Newer/D.md") && !a.vault.contains("New/D.md"));
    std::fs::remove_file(b.dir.join("A.md")).unwrap();
    has(&mut b, &|a| !a.vault.contains("A.md") && links(a).len() == 1);
}

/// Steps are folded into a line; opening it shows them, and opening one what came of it.
#[test]
fn steps_fold() {
    use serde_json::json;
    let mut b = Bench::new(&[("_tasks/Trees.md", "---\ntask: true\nstage: doing\nclaude: \"[[_claude/Trees]]\"\n---\n# Trees\n"), ("_claude/Trees.md", LOG)]);
    b.app().load_log("_claude/Trees.md");
    let t = b.app().claude.get_mut("_claude/Trees.md").unwrap();
    t.rounds.push(crate::claude::Round { prompt: "Go on".into(), ..Default::default() });
    for (id, about, command) in [("1", "Look at the tests", "cat tests"), ("2", "Build the game", "dotnet build")] {
        t.handle(&json!({"type": "assistant", "message": {"content": [{"type": "tool_use", "id": id, "name": "Bash", "input": {"command": command, "description": about}}]}}));
    }
    t.handle(&json!({"type": "user", "message": {"content": [{"type": "tool_result", "tool_use_id": "1", "content": "no such file", "is_error": true}]}}));
    assert_eq!(t.acting().unwrap().0.title(), "Build the game");
    b.open("_tasks/Trees.md");
    assert!(b.h.query_by_label("cat tests").is_none());
    b.click("Look at the tests"); // the last one that's over names them
    b.h.get_by_label("Build the game");
    b.click("cat tests");
    b.h.get_by_label_contains("no such file");
}

/// Images for Claude sit above the text with a small picture, open large, and go along.
#[test]
fn images_in_the_chat_box() {
    let mut b = Bench::new(&[("_tasks/Trees.md", "---\ntask: true\nstage: doing\nclaude: \"[[_claude/Trees]]\"\n---\n# Trees\n"), ("_claude/Trees.md", LOG)]);
    const TREES: &str = "_claude/Trees.md";
    b.open("_tasks/Trees.md");
    let id = crate::claude_ui::prompt_id(TREES);
    b.h.ctx.memory_mut(|m| m.request_focus(id));
    b.steps(2);
    b.write("Like this");
    let paste = |b: &mut Bench, c| {
        b.h.event(Event::PasteImage(std::sync::Arc::new(egui::ColorImage::filled([8, 8], c))));
        b.steps(3);
    };
    paste(&mut b, egui::Color32::RED);
    let t = b.app().claude.get(TREES).unwrap();
    assert_eq!((t.draft.as_str(), t.images.len()), ("Like this [Pasted image 1] ", 1));
    assert!(t.images[0].path.contains("Pasted image 20"));
    b.write("- too dark");

    // Large, and closed again in each way; then writing goes on.
    for way in ["key", "cross", "beside"] {
        b.click("Pasted image 1");
        assert!(b.app().preview.is_some());
        b.click("As large as it fits");
        assert!(b.app().preview.as_ref().unwrap().big);
        b.click("Smaller");
        match way {
            "key" => b.key(Key::Escape),
            "cross" => b.click("Close"),
            _ => b.button(pos2(700.0, 890.0), PointerButton::Primary),
        }
        assert!(b.app().preview.is_none(), "{way}");
        assert_eq!(b.app().view, View::Task("_tasks/Trees.md".into()));
        assert!(b.h.ctx.memory(|m| m.has_focus(id)), "{way}");
    }

    // The next goes in where the cursor is, and removing one takes its name along.
    for _ in 0..10 {
        b.key(Key::ArrowLeft);
    }
    let ctx = b.h.ctx.clone();
    b.app().attach_image(&ctx, TREES, "_attachments/after.png".into());
    b.steps(2);
    b.write("is better, ");
    assert_eq!(b.app().claude.get(TREES).unwrap().draft, "Like this [Pasted image 1] [after] is better, - too dark");
    b.h.get_by_label("after");
    b.click("Remove Pasted image 1");
    let after = crate::claude::Attached { path: "_attachments/after.png".into(), name: "after".into() };
    assert_eq!(b.app().claude.get(TREES).unwrap().images, std::slice::from_ref(&after));

    // What isn't sent is there again the next time.
    b.app().flush();
    let mut again = crate::claude::Tasks::new(b.h.ctx.clone(), b.dir.clone());
    assert!(again.load(TREES, LOG));
    let t = again.get(TREES).unwrap();
    assert_eq!((t.draft.as_str(), t.images.as_slice()), ("Like this [after] is better, - too dark", &[after][..]));

    // Sent, it's a chip too, and nothing is left behind.
    b.app().claude.get_mut(TREES).unwrap().rounds.push(crate::claude::Round { prompt: "Like this\n\n![[after.png|after]]".into(), ..Default::default() });
    b.app().claude.get_mut(TREES).unwrap().images.clear();
    b.app().claude.get_mut(TREES).unwrap().draft.clear();
    b.steps(3);
    b.click("after");
    assert_eq!(b.app().preview.as_ref().unwrap().source, crate::previews::Source::Vault("_attachments/after.png".into()));
    b.key(Key::Escape);
    b.app().flush();
    assert_eq!(std::fs::read_to_string(b.dir.join(".workspace/drafts.json")).unwrap(), "{}");
}

/// The whole way through the app, with the stand-in Claude: run a task, watch it, answer
/// it, and let it split off another one.
#[test]
#[ignore = "starts processes: needs Python"]
fn claude_chats_and_splits_off_a_task() {
    use crate::claude::Status;
    let fake = if cfg!(windows) { "fake_claude.cmd" } else { "fake_claude.sh" };
    // SAFETY: every test that sets this sets it to the same thing.
    unsafe { std::env::set_var("WORKSPACE_CLAUDE", std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("test-data").join(fake)) };
    let mut b = Bench::new(&[("Home.md", "home")]);
    b.app().config.claude.mode = Mode::Edits; // it asks before running things
    b.act(Action::MakeTask(TaskSeed { title: "Big job".into(), body: "SPLIT it".into() }));
    b.click("Run with Claude");
    let log = b.card("Big job").claude.unwrap();
    let wait = |b: &mut Bench, log: &str, want: Status| {
        let start = std::time::Instant::now();
        while b.app().claude.get(log).map(|t| t.status) != Some(want) {
            assert!(start.elapsed().as_secs() < 30, "{want:?}: {:?}", b.app().claude.get(log).map(|t| (t.status, t.error.clone())));
            std::thread::sleep(std::time::Duration::from_millis(30));
            b.steps(1);
        }
        b.steps(2);
    };
    wait(&mut b, &log, Status::NeedsYou);
    b.h.get_by_label("Claude wants to run");
    wait_for(&mut b, |a| a.claude.get(&log).unwrap().info.window > 0); // not only once it's done
    b.h.get_by_label("25%");
    let part = b.card("A separate part");
    assert_eq!(part.parent.as_deref(), Some("_tasks/Big job.md"));
    let part_log = part.claude.expect("it was started");
    assert_eq!(b.app().claude.get(&part_log).unwrap().status, Status::Queued, "same folder: after this one");
    b.open(&part.path);
    b.h.get_by_label("Starts when \"Big job\" is done.");
    b.h.get_by_label("Start now");
    b.open("_tasks/Big job.md");
    b.h.get_by_label("Parts");

    // Write to it instead of pressing a button.
    let id = crate::claude_ui::prompt_id(&log);
    b.h.ctx.memory_mut(|m| m.request_focus(id));
    b.steps(1);
    b.write("no building today");
    let ctx = b.h.ctx.clone();
    b.app().attach_image(&ctx, &log, "_attachments/after.png".into());
    b.steps(2);
    b.key(Key::Enter);
    assert!(b.app().claude.get(&log).unwrap().images.is_empty(), "sent along");
    wait(&mut b, &log, Status::Done);
    assert_eq!(b.card("Big job").stage, Stage::Review);
    b.h.get_by_label_contains("I didn't build it.");

    // It says so at the bottom, wherever you are.
    b.open("Home.md");
    wait(&mut b, &part_log, Status::NeedsYou);
    b.h.get_by_label("\"A separate part\" needs you");
    b.h.get_by_label("Run: echo build");
    b.click("Answer");
    assert_eq!(b.app().view, View::Task("_tasks/A separate part.md".into()));
    assert!(b.h.query_by_label("Answer").is_none());
    b.click("Switch to Auto");
    wait(&mut b, &part_log, Status::Done);
    b.h.get_by_label_contains("Everything passes.");
    assert_eq!(b.app().claude.get(&part_log).unwrap().setup.mode, Mode::Auto);

    // What the editors show is under the box.
    wait_for(&mut b, |a| !a.claude.catalog.limits.is_empty() && a.claude.get(&part_log).unwrap().info.window > 0);
    b.h.get_by_label("25%");
    b.h.get_by_label("Opus 5.6 · High");
    b.h.get_by_label("week 74%");
    let id = crate::claude_ui::prompt_id(&part_log);
    let to_box = |b: &mut Bench| {
        b.h.ctx.memory_mut(|m| m.request_focus(id));
        b.steps(1);
    };
    to_box(&mut b);
    b.write("/mod");
    b.key(Key::Enter);
    b.click("Haiku 5.5");
    wait_for(&mut b, |a| a.claude.get(&part_log).unwrap().info.model == "claude-haiku-5-5");
    b.key(Key::Escape);
    b.h.get_by_label("Haiku 5.5");
    to_box(&mut b);
    b.write("/comp");
    b.key(Key::Tab);
    assert_eq!(b.app().claude.get(&part_log).unwrap().draft, "/compact ", "it can be told what to keep");
    b.app().claude.get_mut(&part_log).unwrap().draft.clear();
    b.write("/usage");
    b.key(Key::Enter);
    b.h.get_by_label("50k of 200k");
    b.key(Key::Escape);

    // All of it is in the log, and comes back from there.
    let text = b.text(&log);
    let back = crate::claude::Task::from_note(&log, &text, b.dir.clone()).unwrap();
    assert_eq!(back.rounds.len(), 2);
    assert!(text.contains("- Make a task `A separate part`") && text.contains("## Reply\nno building today [after]\n\n![[after.png|after]]"), "{text}");
}

/// The same with the real Claude, on its cheapest model, to notice if what it sends changes.
#[test]
#[ignore = "uses your Claude account"]
fn the_real_claude_works() {
    use crate::claude::Status;
    // SAFETY: run on its own, by name.
    unsafe { std::env::set_var("ANTHROPIC_MODEL", "haiku") };
    let mut b = Bench::new(&[("Home.md", "home")]);
    b.app().config.claude = crate::claude_info::Setup { mode: Mode::Edits, ..Default::default() };
    let body = "A test of the app; be brief, and don't look around.\n\n1. Add a task titled 'Second half' with the create_task tool (don't start it).\n2. Write hello.txt with the word hello.\n3. Run exactly this with Bash, and once that is done, run it once more: python -c \"open('made.txt','a').write('x')\"";
    b.act(Action::MakeTask(TaskSeed { title: "Smoke test".into(), body: body.into() }));
    b.click("Run with Claude");
    let log = b.card("Smoke test").claude.unwrap();
    let start = std::time::Instant::now();
    let (mut streamed, mut asked, mut fill_known) = (false, 0, false);
    loop {
        std::thread::sleep(std::time::Duration::from_millis(30));
        b.steps(1);
        let t = b.app().claude.get(&log).unwrap();
        streamed |= !t.live.is_empty();
        fill_known |= t.status.is_busy() && t.info.window > 0;
        match t.status {
            Status::NeedsYou => {
                asked += 1;
                b.steps(2);
                b.click("Allow all commands");
            }
            Status::Running => {}
            s => {
                assert_eq!(s, Status::Done, "{:?}", t.error);
                break;
            }
        }
        assert!(start.elapsed().as_secs() < 80, "{:#?}", b.app().claude.get(&log).unwrap().rounds);
    }
    let text = b.text(&log);
    println!("asked {asked} times, streamed: {streamed}\n{text}");
    assert_eq!(b.card("Second half").parent.as_deref(), Some("_tasks/Smoke test.md"));
    assert!(b.dir.join("hello.txt").exists());
    assert!(streamed && fill_known);
    assert_eq!(asked, 1, "the second time it may");
    assert_eq!(std::fs::read_to_string(b.dir.join("made.txt")).unwrap(), "xx");
}

/// What's ticked off while Claude is at work counts right away.
#[test]
#[ignore = "runs the real Claude Code"]
fn the_real_claude_hears_about_permissions() {
    use crate::claude::Status;
    // SAFETY: run on its own, by name.
    unsafe { std::env::set_var("ANTHROPIC_MODEL", "haiku") };
    let mut b = Bench::new(&[("Home.md", "home")]);
    b.app().config.claude = crate::claude_info::Setup { mode: Mode::Edits, allow: vec![], ..Default::default() };
    let body = "A test of the app; be brief, don't look around and record no results. Run exactly this with Bash: python -c \"open('made.txt','a').write('x')\"";
    b.act(Action::MakeTask(TaskSeed { title: "Smoke test".into(), body: body.into() }));
    b.click("Run with Claude");
    let log = b.card("Smoke test").claude.unwrap();
    let mut s = b.app().claude.get(&log).unwrap().setup.clone();
    s.allow.push(crate::claude_info::COMMANDS.into());
    b.app().claude.set_setup(&log, s);
    wait_for(&mut b, |a| a.claude.get(&log).unwrap().status != Status::Running);
    let t = b.app().claude.get(&log).unwrap();
    assert_eq!((t.status, &t.asks), (Status::Done, &vec![]), "{:?}", t.error);
    assert!(b.dir.join("made.txt").exists());
}

/// With the model you use, as not every one can do this.
#[test]
#[ignore = "runs the real Claude Code"]
fn the_real_claude_goes_on_by_itself() {
    use crate::claude::Status;
    let mut b = Bench::new(&[("Home.md", "home")]);
    let body = "A test of the app; be brief, don't look around and record no results. Run exactly this with Bash: python -c \"open('made.txt','a').write('x')\"";
    b.act(Action::MakeTask(TaskSeed { title: "Smoke test".into(), body: body.into() }));
    b.click("Run with Claude");
    let log = b.card("Smoke test").claude.unwrap();
    wait_for(&mut b, |a| a.claude.get(&log).unwrap().status != Status::Running);
    let t = b.app().claude.get(&log).unwrap();
    println!("{} · {:?} · {} of {}", t.info.model, t.setup.mode, t.info.context, t.info.window);
    assert_eq!((t.status, t.setup.mode, &t.asks), (Status::Done, Mode::Auto, &vec![]), "{:?}", t.error);
    assert!(b.dir.join("made.txt").exists());
}

#[test]
fn split_off_tasks_dont_multiply() {
    let mut b = Bench::new(&[]);
    let task = |title: &str, parent: &str| {
        format!("---\ntask: true\nstage: doing\nparent: \"[[_tasks/{parent}]]\"\nclaude: \"[[_claude/{title}]]\"\n---\n# {title}\n")
    };
    for (t, p) in [("B", "A"), ("C", "B")] {
        b.app().storage.write(&format!("_tasks/{t}.md"), task(t, p).as_bytes()).unwrap();
    }
    b.app().storage.write("_tasks/A.md", b"---\ntask: true\nclaude: \"[[_claude/A]]\"\n---\n# A\n").unwrap();
    let st = NativeStorage::new(b.dir.clone());
    b.app().vault.rescan(&st);
    for (title, allowed) in [("A", true), ("B", true), ("C", false)] {
        let c = b.card(title);
        assert_eq!(b.app().why_not_start(&c).is_none(), allowed, "{title}");
    }
}

const LOG: &str = "---\nclaude-task: true\nstatus: done\nsession: abc\nproject: E:/Game\nseconds: 95\ncreated: 2026-12-30 10:00 UTC\n---\n# Trees\n\n## Prompt\nTrees\n\n## Steps\n- Say:\n  Let me see how the trees are drawn.\n\n  Each prefab has **its own** material, so nothing batches.\n- Read `Assets/Tree.cs`\n- Edit `Assets/Tree.cs`\n\n## Result\nThe trees are now drawn with **one** material.\n\n- Draw calls went from 2,140 to 310\n- Nothing else changed\n\n## Changed files\n- `Assets/Tree.cs`\n";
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
    let t2 = task("Roll gets two charges", "todo", 1, "priority: 1\ncreated: 2026-12-20\n", "Archers should roll twice before the cooldown, so they can get out of a corner.");
    let t3 = task("The bear trap should root for two seconds and show a ring first", "todo", 2, "priority: 2\nissue: 14\nparent: \"[[_tasks/Roll gets two charges]]\"\ncreated: 2026-12-29\n", "See [[Ideas|the ideas]]. ![[after.png]]\n\n- [ ] ring\n- [ ] root");
    let t4 = task("Dash trail", "doing", 1, "", "x");
    let t5 = task("Title screen", "done", 1, "issue: 3\n", "");
    let board = "{}";
    let files = [
        ("Content/Misty Valley/Enemies/Goblin Scout.canvas", board),
        ("Content/Misty Valley/Enemies/Goblin Riverside Archer with a long name.canvas", board),
        ("Content/Misty Valley/Enemies/Enemy directory.md", "x"),
        ("Content/Misty Valley/Misty Valley - Build.md", "x"),
        ("Content/Misty Valley/Valley map.html", "x"),
        ("Content/Pinewood/Spiders.md", "x"),
        ("API/Combat/Skills.md", "x"),
        ("Design/Crossbow Plan.md", "x"),
        ("Untitled.base", "x"),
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
    b.app().vault.bookmarks.add("Forest.md", false, 1);
    b.app().vault.bookmarks.add("Content/Misty Valley", true, 2);
    b.act(Action::ShowFolder("Content/Misty Valley/Enemies".into()));
    b.open("Content/Misty Valley/Enemies/Goblin Scout.canvas");
    shoot(&mut b, "sidebar");
    b.act(Action::Open("Forest.md".into()));
    for d in ["Content/Misty Valley", "Content"] {
        b.app().vault.set_folder_open(d, false);
    }
    shoot(&mut b, "note");
    b.click("Aa");
    shoot(&mut b, "text-menu");
    for (font, name) in [("Segoe UI", "note-segoe"), ("Lato", "note-lato")] {
        if b.h.query_by_label(font).is_some() {
            b.click(font);
            std::thread::sleep(std::time::Duration::from_millis(700)); // it's read in the background
            b.steps(2);
            assert!(b.app().new_fonts.lock().unwrap().is_none() && b.app().config.text_font == font);
            shoot(&mut b, name);
        }
    }
    b.key(Key::Escape);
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
    // A conversation in full swing.
    {
        use crate::claude::Task;
        let log = "_claude/Trees.md";
        let shots = b.dir.clone();
        let line = |t: &mut Task, v: serde_json::Value| {
            t.handle(&v);
        };
        b.app().load_log(log);
        let t = b.app().claude.get_mut(log).unwrap();
        t.rounds.push(crate::claude::Round { prompt: "Can you check it at night too, and **build** it?".into(), ..Default::default() });
        for (id, name, input) in [
            ("1", "Edit", serde_json::json!({"file_path": "E:/Game/Assets/Tree.cs"})),
            ("2", "mcp__workspace__create_task", serde_json::json!({"title": "Roll gets two charges"})),
            ("3", "Grep", serde_json::json!({"pattern": "sharedMaterial"})),
        ] {
            line(t, serde_json::json!({"type": "assistant", "message": {"content": [{"type": "tool_use", "id": id, "name": name, "input": input}]}}));
        }
        line(t, serde_json::json!({"type": "user", "message": {"content": [{"type": "tool_result", "tool_use_id": "1", "content": "ok"}]}, "tool_use_result": {"structuredPatch": [
            {"newStart": 41, "lines": [" void OnEnable()", " {", "-    rend.material = new Material(source);", "+    rend.sharedMaterial = forest;", " }"]}]}}));
        for id in ["2", "3"] {
            line(t, serde_json::json!({"type": "user", "message": {"content": [{"type": "tool_result", "tool_use_id": id, "content": "ok"}]}}));
        }
        line(t, serde_json::json!({"type": "assistant", "message": {"content": [{"type": "text", "text": "It builds. Now how it **looks**."}]}}));
        for (id, f) in [("4", "before.png"), ("5", "after.png")] {
            line(t, serde_json::json!({"type": "assistant", "message": {"content": [{"type": "tool_use", "id": id, "name": "Read", "input": {"file_path": shots.join("_attachments").join(f)}}]}}));
            line(t, serde_json::json!({"type": "user", "message": {"content": [{"type": "tool_result", "tool_use_id": id, "content": "ok"}]}}));
        }
        for (id, about, command, bad) in [("6", "Look at the night lights", "grep -rn Night Assets/Scripts | head -40", false), ("7", "Play the forest at night", "unity command script eval --timeout 200", true), ("8", "Play it again with more lights", "python - <<'EOF'", false)] {
            line(t, serde_json::json!({"type": "assistant", "message": {"content": [{"type": "tool_use", "id": id, "name": "Bash", "input": {"command": command, "description": about}}]}}));
            line(t, serde_json::json!({"type": "user", "message": {"content": [{"type": "tool_result", "tool_use_id": id, "content": "3 lights", "is_error": bad}]}}));
        }
        line(t, serde_json::json!({"type": "assistant", "message": {"content": [{"type": "text", "text": "Night uses the same material, so that's fine. Now the build:"}]}}));
        line(t, serde_json::json!({"type": "assistant", "message": {"content": [{"type": "tool_use", "id": "9", "name": "Bash", "input": {"command": "dotnet build Game.sln", "description": "Build the whole game"}}]}}));
        t.info = crate::claude_info::Info { model: "claude-opus-5-6".into(), context: 145_000, window: 200_000, ..Default::default() };
        t.status = crate::claude::Status::Running;
        b.open("_tasks/Trees are slow to draw.md");
        shoot(&mut b, "chat-running");
        b.click("Play it again with more lights");
        shoot(&mut b, "chat-steps");
        let t = b.app().claude.get_mut(log).unwrap();
        line(t, serde_json::json!({"type": "control_request", "request_id": "9", "request": {"subtype": "can_use_tool", "tool_name": "Bash", "input": {"command": "dotnet build Game.sln"}}}));
        line(t, serde_json::json!({"type": "control_request", "request_id": "10", "request": {"subtype": "can_use_tool", "tool_name": "mcp__blender__execute_blender_code", "input": {"code": "bpy.ops.mesh.primitive_cube_add()"}}}));
        for (id, kind, about) in [("h1", "Explore", "Find every tree prefab"), ("h2", "general-purpose", "Measure the frame time")] {
            line(t, serde_json::json!({"type": "system", "subtype": "task_started", "task_id": id, "task_type": "local_agent", "subagent_type": kind, "description": about}));
        }
        line(t, serde_json::json!({"type": "system", "subtype": "task_progress", "task_id": "h1", "description": "Reading Tree.cs", "usage": {"total_tokens": 23500}}));
        line(t, serde_json::json!({"type": "system", "subtype": "task_notification", "task_id": "h2", "status": "completed"}));
        t.setup.mode = Mode::Edits;
        t.info = crate::claude_info::Info { model: "claude-opus-5-6".into(), context: 145_000, window: 200_000, cost: 1.83, parts: vec![("System tools".into(), 32_400), ("Messages".into(), 112_600)], ..std::mem::take(&mut t.info) };
        let c = &mut b.app().claude.catalog;
        let model = |value: &str, name: &str, about: &str| crate::claude_info::Model { value: value.into(), id: format!("claude-{}", name.to_lowercase().replace([' ', '.'], "-")), name: name.into(), about: about.into(), efforts: ["low", "medium", "high", "max"].map(String::from).to_vec() };
        c.models = vec![model("default", "Default (recommended)", "Opus 5.6, for complex work"), model("opus", "Opus 5.6", "For complex work"), model("sonnet", "Sonnet 5.6", "For everyday work"), model("haiku", "Haiku 5.5", "Fastest")];
        (c.model, c.effort) = ("claude-opus-5-6".into(), "high".into());
        c.servers = vec![("blender".into(), true), ("cascadeur".into(), false)];
        c.agents = vec![("Explore".into(), String::new()), ("Plan".into(), String::new())];
        c.limits = [("5 hours", 16.0, "18:50"), ("Week", 74.0, "Tue 03:00")].map(|(n, p, r)| crate::claude_info::Limit { name: n.into(), percent: p, resets: r.into() }).to_vec();
        c.commands = ["compact", "code-review", "context", "security-review"].map(|n| crate::claude_info::Command { name: n.into(), about: "What it does, in a line".into(), hint: String::new() }).to_vec();
        std::fs::create_dir_all(b.dir.join("ProjectSettings")).unwrap();
    }
    b.act(Action::ShowTasks);
    let ctx = b.h.ctx.clone();
    b.app().alert(&ctx, "_tasks/Trees are slow to draw.md", "_claude/Trees.md", "Trees are slow to draw", crate::claude::Status::NeedsYou);
    shoot(&mut b, "alert");
    b.open("_tasks/Trees are slow to draw.md");
    shoot(&mut b, "chat-asks");
    for m in ["usage", "agents", "model", "mode"] {
        egui::Popup::open_id(&b.h.ctx, egui::Id::unique(("chat-menu", "_claude/Trees.md", m)));
        shoot(&mut b, &format!("menu-{m}"));
        b.key(Key::Escape);
    }
    let t = b.app().claude.get_mut("_claude/Trees.md").unwrap();
    t.draft = "[Pasted image 2] - the torches should be a lot more visible\n[after] is how bright I'd like it".into();
    let image = |path: &str, name: &str| crate::claude::Attached { path: format!("_attachments/{path}.png"), name: name.into() };
    t.images = vec![image("Pasted image 20270101175637", "Pasted image 2"), image("after", "after")];
    t.rounds.push(crate::claude::Round { prompt: "[Pasted image 1] - the trees look like this at night\n\n![[before.png|Pasted image 1]]".into(), ..Default::default() });
    std::fs::copy(b.dir.join("_attachments/before.png"), b.dir.join("_attachments/Pasted image 20270101175637.png")).unwrap();
    b.h.ctx.memory_mut(|m| m.request_focus(crate::claude_ui::prompt_id("_claude/Trees.md")));
    shoot(&mut b, "chat-images");
    b.click("Pasted image 2");
    shoot(&mut b, "chat-image-large");
    b.click("As large as it fits");
    shoot(&mut b, "chat-image-larger");
    b.key(Key::Escape);
    let t = b.app().claude.get_mut("_claude/Trees.md").unwrap();
    t.images.clear();
    t.rounds.pop();
    b.app().claude.get_mut("_claude/Trees.md").unwrap().draft = "/co".into();
    shoot(&mut b, "chat-commands");
    b.app().claude.get_mut("_claude/Trees.md").unwrap().draft.clear();
    b.app().update_ready.store(true, std::sync::atomic::Ordering::Relaxed);
    b.act(Action::ShowTasks);
    shoot(&mut b, "tasks-running");
    b.act(Action::MakeTask(TaskSeed::default()));
    shoot(&mut b, "task-new");
    b.open("Board.canvas");
    shoot(&mut b, "board");
}
