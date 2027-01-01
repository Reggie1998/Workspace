//! Telling the user that a task needs them, or has ended: at the bottom of the app, and
//! through Windows when they're in another program.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui::{self, RichText};

use crate::app::{Action, View, WorkspaceApp};
use crate::claude::{Ask, Status, tool_name};

/// Something that has ended is shown for this long; what needs the user stays.
const SHOWN: Duration = Duration::from_secs(12);

pub struct Alert {
    pub task: String,
    pub log: String,
    pub title: String,
    pub text: String,
    pub status: Status,
    at: Instant,
}

#[derive(Default)]
pub struct Alerts {
    pub list: Vec<Alert>,
    /// The task whose notification outside the app was clicked.
    clicked: Arc<Mutex<Option<String>>>,
    /// Takes the one outside the app away.
    outside: Option<Arc<AtomicBool>>,
}

/// What Claude wants, in a line.
pub fn wants(asks: &[Ask]) -> String {
    let Some(a) = asks.first() else { return String::new() };
    let text = if a.plan().is_some() {
        "It has a plan for you to approve".to_owned()
    } else if let Some(q) = a.questions().first() {
        q.text.clone()
    } else {
        let what = match a.tool.as_str() {
            "Bash" | "PowerShell" => "Run: ".to_owned(),
            "Edit" | "Write" | "MultiEdit" => "Change: ".to_owned(),
            t => format!("{}: ", tool_name(t)),
        };
        what + a.detail().0.trim_start_matches("@@ ").lines().next().unwrap_or("")
    };
    let short: String = text.chars().take(140).collect();
    let more = if asks.len() > 1 { format!(" (and {} more)", asks.len() - 1) } else { String::new() };
    format!("{short}{more}")
}

impl WorkspaceApp {
    /// Say that a task needs the user, or has ended.
    pub fn alert(&mut self, ctx: &egui::Context, task: &str, log: &str, name: &str, status: Status) {
        let (title, text) = match status {
            Status::NeedsYou => (format!("\"{name}\" needs you"), self.claude.get(log).map(|t| wants(&t.asks)).unwrap_or_default()),
            Status::Done => (format!("\"{name}\" is done"), "Have a look at what Claude did".to_owned()),
            _ => (format!("\"{name}\" didn't work out"), self.claude.get(log).and_then(|t| t.error.clone()).unwrap_or_default()),
        };
        self.alerts.list.retain(|a| a.log != log);
        let a = Alert { task: task.to_owned(), log: log.to_owned(), title, text, status, at: Instant::now() };
        if !in_front(ctx) {
            self.alert_outside(ctx, &a);
        }
        self.alerts.list.push(a);
    }

    fn alert_outside(&mut self, ctx: &egui::Context, a: &Alert) {
        let kind = if a.status == Status::NeedsYou { egui::UserAttentionType::Critical } else { egui::UserAttentionType::Informational };
        ctx.send_viewport_cmd(egui::ViewportCommand::RequestUserAttention(kind));
        if let Some(old) = self.alerts.outside.take() {
            old.store(true, Ordering::Relaxed);
        }
        let over = Arc::new(AtomicBool::new(false));
        self.alerts.outside = Some(over.clone());
        let (clicked, task, ctx) = (self.alerts.clicked.clone(), a.task.clone(), ctx.clone());
        show_outside(&a.title, &a.text, over, move || {
            *clicked.lock().unwrap_or_else(|e| e.into_inner()) = Some(task);
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            ctx.request_repaint();
        });
    }

    /// Show a task's conversation.
    fn answer_alert(&mut self, task: String) {
        self.task_details = false;
        self.actions.push(Action::Open(task));
    }

    /// The ones at the bottom of the app.
    pub fn show_alerts(&mut self, ctx: &egui::Context) {
        let clicked = self.alerts.clicked.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(task) = clicked {
            self.answer_alert(task);
        }
        if in_front(ctx)
            && let Some(o) = self.alerts.outside.take()
        {
            o.store(true, Ordering::Relaxed); // they're here
        }
        let here = if let View::Task(p) = &self.view { (!self.task_details).then(|| p.clone()) } else { None };
        let claude = &self.claude;
        self.alerts.list.retain(|a| {
            let now = claude.get(&a.log).map(|t| t.status);
            let over = if a.status == Status::NeedsYou { now != Some(a.status) } else { a.at.elapsed() > SHOWN };
            !over && here.as_ref() != Some(&a.task)
        });
        if self.alerts.list.is_empty() {
            return;
        }
        ctx.request_repaint_after(Duration::from_secs(1));
        let (mut open, mut close) = (None, None);
        egui::Area::new(egui::Id::unique("alerts")).order(egui::Order::Foreground).anchor(egui::Align2::CENTER_BOTTOM, [0.0, -36.0]).show(ctx, |ui| {
            for (i, a) in self.alerts.list.iter().enumerate().rev().take(4) {
                let edge = egui::Stroke::new(1.5, a.status.color());
                let f = egui::Frame::new().fill(egui::Color32::from_rgb(38, 41, 49)).stroke(edge).corner_radius(8.0).inner_margin(egui::Margin::symmetric(14, 10));
                f.show(ui, |ui| {
                    ui.set_width(440.0);
                    ui.horizontal(|ui| {
                        ui.add(egui::Label::new(RichText::new(&a.title).strong().size(14.5)).truncate());
                    });
                    if !a.text.is_empty() {
                        ui.add(egui::Label::new(RichText::new(&a.text).size(12.5).weak()).truncate());
                    }
                    ui.horizontal(|ui| {
                        let label = if a.status == Status::NeedsYou { "Answer" } else { "Show" };
                        if ui.button(RichText::new(label).strong()).clicked() {
                            open = Some(a.task.clone());
                        }
                        if ui.button("Later").clicked() {
                            close = Some(i);
                        }
                    });
                });
                ui.add_space(6.0);
            }
        });
        if let Some(i) = close {
            self.alerts.list.remove(i);
        }
        if let Some(t) = open {
            self.answer_alert(t);
        }
    }
}

/// Whether the user is looking at the app.
fn in_front(ctx: &egui::Context) -> bool {
    ctx.input(|i| i.viewport().focused.unwrap_or(true) && !i.viewport().minimized.unwrap_or(false))
}

/// A notification from the system, until `over`; `on_click` if it's clicked.
#[cfg(any(test, not(windows)))]
fn show_outside(_title: &str, _text: &str, _over: Arc<AtomicBool>, _on_click: impl FnOnce() + Send + 'static) {}

#[cfg(all(windows, not(test)))]
fn show_outside(title: &str, text: &str, over: Arc<AtomicBool>, on_click: impl FnOnce() + Send + 'static) {
    let (title, text) = (title.to_owned(), text.to_owned());
    std::thread::spawn(move || {
        if tray::notify(&title, &text, &over) == Some(true) {
            on_click();
        }
    });
}

/// Windows shows what an icon in the notification area has to say as a notification.
#[cfg(windows)]
mod tray {
    use std::cell::Cell;
    use std::ptr::{null, null_mut};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};

    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::Shell::{
        NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_NONE, NIM_ADD, NIM_DELETE, NIN_BALLOONUSERCLICK, NOTIFYICONDATAW, Shell_NotifyIconW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, HWND_MESSAGE, IDI_APPLICATION, LoadIconW, MSG, PM_REMOVE, PeekMessageW,
        RegisterClassW, WM_APP, WM_LBUTTONUP, WNDCLASSW,
    };

    const SAID: u32 = WM_APP + 1;
    /// The icon stays this long for who comes back later.
    const LONGEST: Duration = Duration::from_secs(600);

    thread_local!(static CLICKED: Cell<bool> = const { Cell::new(false) });

    unsafe extern "system" fn heard(w: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        if msg == SAID && matches!(lp as u32, NIN_BALLOONUSERCLICK | WM_LBUTTONUP) {
            CLICKED.set(true);
        }
        // SAFETY: passes on what it was given.
        unsafe { DefWindowProcW(w, msg, wp, lp) }
    }

    fn put(to: &mut [u16], s: &str) {
        let room = to.len() - 1;
        for (d, c) in to[..room].iter_mut().zip(s.encode_utf16()) {
            *d = c;
        }
    }

    /// Returns whether it was clicked, or `None` if it couldn't be shown.
    pub fn notify(title: &str, text: &str, over: &AtomicBool) -> Option<bool> {
        let class: Vec<u16> = "WorkspaceAlert\0".encode_utf16().collect();
        // SAFETY: plain Win32 calls; the strings and structs outlive them, and the window
        // belongs to this thread, which also takes its messages and destroys it.
        unsafe {
            let app = GetModuleHandleW(null());
            let wc = WNDCLASSW { lpfnWndProc: Some(heard), hInstance: app, lpszClassName: class.as_ptr(), ..Default::default() };
            RegisterClassW(&wc); // (fails when it's there already, which is fine)
            let w = CreateWindowExW(0, class.as_ptr(), class.as_ptr(), 0, 0, 0, 0, 0, HWND_MESSAGE, null_mut(), app, null());
            if w.is_null() {
                return None;
            }
            let mut n = NOTIFYICONDATAW {
                cbSize: size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: w,
                uID: 1,
                uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP | NIF_INFO,
                uCallbackMessage: SAID,
                hIcon: LoadIconW(null_mut(), IDI_APPLICATION),
                dwInfoFlags: NIIF_NONE,
                ..Default::default()
            };
            put(&mut n.szTip, title);
            put(&mut n.szInfoTitle, title);
            put(&mut n.szInfo, if text.is_empty() { " " } else { text });
            let shown = Shell_NotifyIconW(NIM_ADD, &n) != 0;
            let since = Instant::now();
            while shown && !CLICKED.get() && !over.load(Ordering::Relaxed) && since.elapsed() < LONGEST {
                let mut m = MSG::default();
                while PeekMessageW(&mut m, w, 0, 0, PM_REMOVE) != 0 {
                    DispatchMessageW(&m);
                }
                std::thread::sleep(Duration::from_millis(60));
            }
            Shell_NotifyIconW(NIM_DELETE, &n);
            DestroyWindow(w);
            shown.then(|| CLICKED.get())
        }
    }

    #[cfg(test)]
    #[test]
    #[ignore = "shows a notification"]
    fn windows_takes_a_notification() {
        let over = std::sync::Arc::new(AtomicBool::new(false));
        let end = over.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(6));
            end.store(true, Ordering::Relaxed);
        });
        assert!(notify("Workspace: a test", "This is how a task tells you it needs you.", &over).is_some());
    }
}
