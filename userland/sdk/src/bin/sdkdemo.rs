//! The SDK sample app (docs/SDK.md): a text field, buttons for the clipboard, a notification and a file
//! dialog, a check box and a list. On start it checks the SDK's services once it has the keyboard focus
//! (clipboard round trip, notification and its rate limit, appearance, files, sound refusals) and reports;
//! after that it answers the person. Every step is logged as `sdkdemo: ...` for the QEMU display suite.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use aurora_sdk::appkit::dialog::Mode;
use aurora_sdk::appkit::event::{Event, Phase};
use aurora_sdk::appkit::lifecycle::State;
use aurora_sdk::appkit::ui::{Action, Column, Rect, Ui, ROW_H};
use aurora_sdk::{fs, App, Cx, Notice};
use aurora_userland::sysabi::Errno;
use aurora_userland::*;
aurora_sdk::app_heap!();
entry!(main);

const FIELD: u16 = 1;
const COPY: u16 = 2;
const PASTE: u16 = 3;
const NOTIFY: u16 = 4;
const SAVE: u16 = 5;
const OPEN: u16 = 6;
const SHOUT: u16 = 7;
const LIST: u16 = 8;
const STATUS: u16 = 9;
/// A file-dialog tag.
const SAVE_AS: u32 = 1;
const OPENED: u32 = 2;

struct Demo { checked: bool, data: String, focused: bool, checked_once: bool }

fn log(s: &str) { Line::new().s("sdkdemo: ").s(s).say(); }

impl Demo {
    /// The SDK's services, once the window has the keyboard focus.
    fn checks(&mut self, cx: &mut Cx) {
        let (mut ok, mut bad) = (0u32, 0u32);
        let mut check = |what: &str, good: bool| { if good { ok += 1 } else { bad += 1; log(&format!("check failed: {}", what)); } };
        check("the system offers every SDK 1.0 service", cx.features.services);
        check("copy", cx.copy("sdk clipboard ✓\nline 2").is_ok());
        check("paste gives the same text", cx.paste().as_deref() == Ok("sdk clipboard ✓\nline 2"));
        check("a notification", cx.notify("SDK demo", "checks running").is_ok());
        check("a second notification within a second is refused", cx.notify("SDK demo", "again") == Err(Errno::Again));
        check("taking back one that is not there is no error", cx.take_back(9).is_ok());
        check("a button of 17 characters is refused, whenever", matches!(cx.notify_with(&Notice { number: 9, title: "x", buttons: &["12345678901234567"], ..Notice::default() }), Err(Errno::Inval | Errno::Again)));
        let t = cx.refresh_theme();
        check("appearance", t.scale >= 100);
        // Without a manifest the app holds no file permissions: its own data folder is open to it, the rest is not.
        let dir = self.data.clone();
        let path = format!("{}/notes.txt", dir);
        check("write a file in its data folder", fs::write(&path, "written by the SDK\n".as_bytes()).is_ok());
        check("read it back", fs::read(&path, 4096).as_deref() == Ok(&b"written by the SDK\n"[..]));
        check("it is listed", fs::list(&dir).is_ok_and(|l| l.iter().any(|e| e.name == "notes.txt" && !e.dir)));
        // In parts, longer than this program's memory would take at once; each part tells where it belongs.
        let long = format!("{}/long.bin", dir);
        let part = |i: u32| -> Vec<u8> { (0..16384u32).flat_map(|k| (i << 16 | k).to_le_bytes()).collect() };
        let make = |n: u32| -> Result<fs::Writer, Errno> { let mut w = fs::Writer::create(&long)?; for i in 0..n { w.write(&part(i))?; } Ok(w) };
        match make(36) {
            Ok(w) => {
                check("a file written in parts is not there before it is finished", w.written() == 36 << 16 && !fs::exists(&long));
                check("it is finished", w.finish().is_ok());
            }
            Err(e) => check(&format!("write a file in parts ({:?})", e), false),
        }
        let is = |i: u32| fs::File::open(&long).is_ok_and(|mut f| { let mut b = alloc::vec![0u8; 1 << 16]; f.read_at((i as u64) << 16, &mut b) == Ok(1 << 16) && b == part(i) });
        check("every part is where it belongs", fs::File::open(&long).is_ok_and(|f| f.size() == 36 << 16) && (0..36).all(is));
        drop(make(3));
        check("one that is given up changes nothing", fs::File::open(&long).is_ok_and(|f| f.size() == 36 << 16) && is(1));
        let more = fs::Writer::append(&long).and_then(|mut w| { w.write(&part(36))?; w.finish() });
        check("a part added to the end", more.is_ok() && is(35) && is(36));
        check("it is removed", fs::remove(&long).is_ok() && !fs::exists(&long));
        check("a missing file", fs::read(&format!("{}/none", dir), 16) == Err(Errno::NoEnt));
        check("a file outside its permissions is refused", fs::read("/public/welcome.txt", 4096).is_err_and(aurora_sdk::denied));
        check("a file it may not read is not played", cx.play("/public/welcome.txt") == Err(Errno::Acces));
        check("nor printed", cx.print("/public/welcome.txt") == Err(Errno::Acces));
        check("a file to print is named from the root", cx.print("welcome.txt") == Err(Errno::Inval));
        check("a text file is not played", cx.play(&path) == Err(Errno::Inval));
        check("a line in its own log", aurora_sdk::log::line("SDK checks ran (showing in ~/Library/Logs)").is_ok());
        check("an empty line is refused", aurora_sdk::log::line("   ").is_err());
        log(&format!("{} ({}), appearance dark {} scale {}%", cx.features.describe(), aurora_sdk::abi_minor(), t.dark, t.scale));
        log(&format!("checks {} passed, {} failed", ok, bad));
        cx.ui.set_text(STATUS, if bad == 0 { "All SDK checks passed" } else { "Some SDK checks failed" });
    }
}

impl App for Demo {
    fn title(&self) -> &str { "SDK demo" }
    fn size(&self) -> (u32, u32) { (360, 300) }
    fn build(&mut self, ui: &mut Ui) {
        let mut c = Column::new(12, 12, 336, 8);
        ui.text_field(FIELD, c.next(30), "Type here");
        let r = c.row(30, 2);
        ui.button(COPY, r[0], "Copy");
        ui.button(PASTE, r[1], "Paste");
        let r = c.row(30, 3);
        ui.button(NOTIFY, r[0], "Notify");
        ui.button(SAVE, r[1], "Save...");
        ui.button(OPEN, r[2], "Open...");
        ui.check_box(SHOUT, c.next(26), "Shout (upper case)", false);
        ui.list(LIST, c.next(3 * ROW_H), ["Apples", "Pears", "Plums", "Cherries"].iter().map(|s| String::from(*s)).collect());
        ui.label(STATUS, Rect::new(12, 270, 336, 20), "Starting");
        ui.focus(Some(FIELD));
    }

    fn lifecycle(&mut self, cx: &mut Cx, s: State) {
        log(&format!("lifecycle {:?}", s));
        // In the background the clipboard is not this window's: the system refuses it.
        if s == State::Background { log(&format!("background clipboard: {:?}", cx.paste().map(|_| ()))); }
    }

    fn event(&mut self, cx: &mut Cx, e: &Event) {
        match e {
            Event::Pointer(p) if p.phase != Phase::Move => log(&format!("pointer {:?} {},{}", p.phase, p.x, p.y)),
            // Ctrl+K stops the demo on purpose, to show crash notices and reopening.
            Event::Key(aurora_sdk::appkit::event::Key::Ctrl('k')) => panic!("stopped on purpose (Ctrl+K)"),
            Event::Key(k) => log(&format!("key {:?}", k)),
            Event::Focus(on) => { self.focused = *on; log(&format!("focus {}", on)); }
            // Drag and drop (ABI 1.23): the dropped file may be read once, the token taken once.
            Event::Drop { token, x, y } => {
                match cx.take_drop(*token) {
                    Ok(path) => {
                        let first = fs::read(&path, 64 * 1024).map(|d| d.len());
                        let again = fs::read(&path, 64 * 1024).map(|d| d.len());
                        log(&format!("dropped at {},{}: {} (read {:?}, read again {:?}, token again {:?})", x, y, path, first, again, cx.take_drop(*token).map(|_| ())));
                        if let Ok(n) = first { let _ = cx.notify("Dropped", &format!("{} byte(s) from {}", n, path.rsplit('/').next().unwrap_or(""))); }
                    }
                    Err(e) => log(&format!("drop {}: {:?}", token, e)),
                }
            }
            _ => {}
        }
    }

    fn notice(&mut self, _cx: &mut Cx, number: u32, button: Option<usize>) { log(&format!("notice {}: {:?}", number, button)); }

    fn tick(&mut self, cx: &mut Cx, _now: u64) {
        // The checks need the keyboard focus (the clipboard is only the focused window's).
        if self.focused && !self.checked_once { self.checked_once = true; self.checks(cx); }
    }

    fn action(&mut self, cx: &mut Cx, a: Action) {
        log(&format!("action {:?}", a));
        match a {
            Action::Pressed(COPY) => { let t = String::from(cx.ui.text(FIELD)); log(&format!("copy: {:?}", cx.copy(&t).map(|_| t.chars().count()))); }
            Action::Pressed(PASTE) => match cx.paste() { Ok(t) => { cx.ui.insert(FIELD, &t); log(&format!("pasted {} character(s)", t.chars().count())); } Err(e) => log(&format!("paste: {}", e.text())) },
            Action::Pressed(NOTIFY) => {
                let body = String::from(cx.ui.text(FIELD));
                let body = if self.checked { body.to_uppercase() } else { body };
                let n = Notice { number: 5, title: "From the SDK demo", body: &body, buttons: &["Yes", "No"], quiet: false };
                log(&format!("notify: {}", match cx.notify_with(&n) { Ok(()) => "shown", Err(e) => e.text() }));
            }
            Action::Pressed(SAVE) => { let h = self.data.clone(); cx.open_dialog(SAVE_AS, Mode::Save, &h); log("save dialog"); }
            Action::Pressed(OPEN) => { let h = self.data.clone(); cx.open_dialog(OPENED, Mode::Open, &h); log("open dialog"); }
            Action::Toggled(SHOUT, on) => self.checked = on,
            Action::Selected(LIST, i) | Action::Activated(LIST, i) => cx.ui.set_text(STATUS, &format!("Row {} chosen", i + 1)),
            _ => {}
        }
    }

    fn file_chosen(&mut self, cx: &mut Cx, tag: u32, path: Option<String>) {
        let Some(path) = path else { log("dialog cancelled"); return };
        if tag == SAVE_AS {
            let text = String::from(cx.ui.text(FIELD));
            match fs::write(&path, text.as_bytes()) {
                Ok(()) => {
                    let back = fs::read(&path, 1 << 16).map(|b| b.len());
                    log(&format!("saved {} byte(s) to {} (read back {:?})", text.len(), path, back));
                    cx.ui.set_text(STATUS, "Saved");
                }
                Err(e) => log(&format!("save to {} failed: {}", path, e.text())),
            }
        } else {
            match fs::read(&path, 1 << 16) {
                Ok(b) => { log(&format!("opened {} ({} bytes)", path, b.len())); cx.ui.set_text(FIELD, &String::from_utf8_lossy(&b).replace('\n', " ")); }
                Err(e) => log(&format!("open {} failed: {}", path, e.text())),
            }
        }
    }
}

fn main() -> i32 {
    let mut demo = Demo { checked: false, data: aurora_sdk::data_dir("sdkdemo"), focused: false, checked_once: false };
    aurora_sdk::run(&mut demo)
}
