//! The SDK's second sample (docs/SDK.md, 1.3): a notepad with menus and their shortcuts, a text area that scrolls, a
//! choice and a picture. It keeps its text in its own data folder, so it needs no permission. The steps are logged as
//! `sdkpad: ...` for the QEMU display suite, with the size of the text and never the text.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use aurora_sdk::appkit::dialog::Mode;
use aurora_sdk::appkit::menu::Menu;
use aurora_sdk::appkit::ui::{Action, Rect, Ui};
use aurora_sdk::{fs, App, Cx};
use aurora_userland::*;
aurora_sdk::app_heap!();
entry!(main);

const MENUS: u16 = 1;
const TEXT: u16 = 2;
const COVER: u16 = 3;
const PICTURE: u16 = 4;
const STATUS: u16 = 5;
const OPENED: u32 = 1;
/// The largest text it opens.
const MOST: usize = 256 * 1024;
const FILE: usize = 0;
const EDIT: usize = 1;
const SAVE: usize = 2;

/// Covers: a name, and the colours at the picture's top and bottom.
const COVERS: [(&str, u32, u32); 3] = [("Dawn", 0xFDBA74, 0x7C3AED), ("Forest", 0xA7F3D0, 0x065F46), ("Night", 0x1E3A8A, 0x020617)];

struct Pad { path: String, changed: bool }

fn log(s: &str) { Line::new().s("sdkpad: ").s(s).say(); }

/// 240 x 120 pixels from one colour to the other; the control makes them fit.
fn cover(n: usize) -> Vec<u32> {
    let (_, a, b) = COVERS[n % COVERS.len()];
    let mix = |y: u32, shift: u32| ((a >> shift & 255) * (119 - y) + (b >> shift & 255) * y) / 119 << shift;
    (0..240 * 120u32).map(|i| { let y = i / 240; mix(y, 16) | mix(y, 8) | mix(y, 0) }).collect()
}

impl Pad {
    fn note(&mut self, cx: &mut Cx, what: &str) {
        let n = cx.ui.text(TEXT).len();
        log(&format!("{} ({} bytes)", what, n));
        cx.ui.set_text(STATUS, &format!("{}, {} bytes", what, n));
    }
    fn select_all(&self, ui: &mut Ui) { ui.select_text(TEXT, 0, usize::MAX); }
    fn set_changed(&mut self, ui: &mut Ui, on: bool) { self.changed = on; ui.set_item_enabled(MENUS, FILE, SAVE, on); }

    fn open(&mut self, cx: &mut Cx, path: &str) {
        match fs::read(path, MOST) {
            Ok(b) => {
                cx.ui.set_text(TEXT, &String::from_utf8_lossy(&b));
                self.path = String::from(path);
                self.set_changed(cx.ui, false);
                self.note(cx, "opened");
            }
            Err(e) => { log(&format!("open: {}", e.text())); cx.ui.set_text(STATUS, e.text()); }
        }
    }
    fn save(&mut self, cx: &mut Cx) {
        match fs::write(&self.path, cx.ui.text(TEXT).as_bytes()) {
            Ok(()) => { self.set_changed(cx.ui, false); self.note(cx, "saved"); }
            Err(e) => { log(&format!("save: {}", e.text())); cx.ui.set_text(STATUS, e.text()); }
        }
    }
}

impl App for Pad {
    fn title(&self) -> &str { "Pad" }
    fn size(&self) -> (u32, u32) { (420, 320) }
    fn build(&mut self, ui: &mut Ui) {
        ui.menu_bar(MENUS, Rect::new(4, 2, 412, 28), alloc::vec![
            Menu::new("File", &["New\tCtrl+N", "Open...\tCtrl+O", "Save\tCtrl+S", "-", "Quit\tCtrl+Q"]),
            Menu::new("Edit", &["Cut\tCtrl+X", "Copy\tCtrl+C", "Paste\tCtrl+V", "-", "Select all\tCtrl+A", "To the start", "To the end"])]);
        ui.text_area(TEXT, Rect::new(12, 38, 396, 200), "Write something");
        ui.image(PICTURE, Rect::new(12, 248, 120, 60), 240, 120, cover(0), "The cover");
        ui.choice(COVER, Rect::new(146, 248, 130, 28), COVERS.iter().map(|c| String::from(c.0)).collect(), Some(0), "Cover");
        ui.label(STATUS, Rect::new(146, 284, 262, 20), "");
        self.set_changed(ui, false);
        ui.focus(Some(TEXT));
        log("ready");
    }

    fn action(&mut self, cx: &mut Cx, a: Action) {
        match a {
            Action::Edited(TEXT) => if !self.changed { self.set_changed(cx.ui, true); },
            Action::Selected(COVER, n) => {
                cx.ui.set_image(PICTURE, 240, 120, cover(n));
                log(&format!("cover {}", COVERS[n % COVERS.len()].0));
            }
            Action::Menu(MENUS, FILE, 0) => { cx.ui.set_text(TEXT, ""); self.set_changed(cx.ui, true); self.note(cx, "new"); }
            Action::Menu(MENUS, FILE, 1) => { let d = aurora_sdk::data_dir("sdkpad"); cx.open_dialog(OPENED, Mode::Open, &d); log("open dialog"); }
            Action::Menu(MENUS, FILE, SAVE) => self.save(cx),
            Action::Menu(MENUS, FILE, 4) => { log("quit"); cx.quit(); }
            // As the keys do: what is selected, or else everything.
            Action::Menu(MENUS, EDIT, n @ 0..=1) => {
                if cx.ui.selection(TEXT).is_none() { self.select_all(cx.ui); }
                let t = String::from(cx.ui.selected_text(TEXT));
                let done = cx.copy(&t).is_ok();
                if done && n == 0 && cx.ui.insert(TEXT, "") { self.set_changed(cx.ui, true); }
                log(&format!("{}: {} bytes {}", if n == 0 { "cut" } else { "copy" }, t.len(), if done { "done" } else { "refused" }));
            }
            Action::Menu(MENUS, EDIT, 2) => if let Ok(t) = cx.paste() { if cx.ui.insert(TEXT, &t) { self.set_changed(cx.ui, true); self.note(cx, "pasted"); } },
            Action::Menu(MENUS, EDIT, 4) => self.select_all(cx.ui),
            Action::Menu(MENUS, EDIT, n) => { cx.ui.scroll(TEXT, if n == 5 { isize::MIN } else { isize::MAX }); }
            _ => {}
        }
    }

    fn file_chosen(&mut self, cx: &mut Cx, _tag: u32, path: Option<String>) { if let Some(p) = path { self.open(cx, &p); } }
}

fn main() -> i32 { aurora_sdk::run(&mut Pad { path: format!("{}/pad.txt", aurora_sdk::data_dir("sdkpad")), changed: false }) }
