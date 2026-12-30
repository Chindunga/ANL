//! Settings > Printers and the print sheet, used by hand: printers are found, added, trusted, made the default and removed,
//! and a file goes to one with what was chosen for it.
mod common;
use aurora_gfx::a11y::{Node, Role, DISABLED};
use aurora_gfx::desktop::Rect;
use aurora_gfx::provider::{Found, Item, PrinterRow, PrinterSearch, Provider, Run};
use aurora_gfx::{printers, printsheet, sysui, App, Desktop, Event, Key};

/// A machine whose printers answer when they are asked.
#[derive(Default)]
struct Machine { admin: bool, rows: Vec<PrinterRow>, search: PrinterSearch, asked: Vec<String>, printed: Vec<(String, String, String)> }
const CAN: &str = "copies=99 sides=one-sided grey pages papers=iso_a4_210x297mm,na_letter_8.5x11in";
impl Provider for Machine {
    fn user_name(&self) -> String { "alice".into() }
    fn is_admin(&self) -> bool { self.admin }
    fn home(&self) -> String { "/home/alice".into() }
    fn prompt(&self) -> String { "$".into() }
    fn list(&mut self, _: &str) -> Result<Vec<Item>, String> { Ok(vec![Item { name: "page.txt".into(), folder: false, public: false, size: 9, encrypted: false, system: false, changed: 0 }]) }
    fn read_text(&mut self, _: &str) -> Result<String, String> { Ok("page".into()) }
    fn is_dir(&mut self, _: &str) -> Option<bool> { Some(true) }
    fn search(&mut self, _: &str, _: usize) -> Vec<Found> { Vec::new() }
    fn run(&mut self, _: &str) -> Run { Run::default() }
    fn free_text(&mut self) -> String { String::new() }
    fn sphere_note(&mut self, _: &str) -> String { String::new() }
    fn about(&mut self) -> Vec<(String, String)> { Vec::new() }
    fn complete(&self, _: &str) -> Vec<String> { Vec::new() }
    fn printers(&mut self) -> Vec<PrinterRow> { self.rows.clone() }
    fn printers_found(&mut self) -> PrinterSearch { self.search.clone() }
    fn printer_do(&mut self, what: &str) -> Result<String, String> {
        self.asked.push(what.into());
        let a: Vec<&str> = what.split(' ').collect();
        let at = a.get(1).and_then(|n| self.rows.iter().position(|r| r.name == *n));
        match (a[0], at) {
            ("find", _) => self.search = PrinterSearch { looking: true, ..Default::default() },
            ("add", _) if a[1] == "taken" => return Err("a printer of that name is already there".into()),
            ("add", _) => self.rows.push(PrinterRow { name: a[1].into(), uri: a[2].into(), encrypted: a[2].starts_with("ipps"), ..Default::default() }),
            ("default", Some(i)) => self.rows[..=i].rotate_right(1),
            ("trust", Some(i)) if self.rows[i].shown == a[2] => { self.rows[i].trusted = true; self.rows[i].shown.clear(); }
            ("remove", Some(i)) => { self.rows.remove(i); }
            ("check", Some(_)) => {}
            _ => return Err("no".into()),
        }
        Ok("done".into())
    }
    fn print_file(&mut self, path: &str, printer: &str, how: &str) -> Result<String, String> { self.printed.push((path.into(), printer.into(), how.into())); Ok("job 1".into()) }
}

fn printer(n: &str) -> PrinterRow { PrinterRow { name: n.into(), uri: format!("ipp://{n}.local/ipp/print"), ..Default::default() } }
fn desktop(p: &mut Machine) -> Desktop {
    let mut d = Desktop::new(1280, 800, common::fonts(), p, Vec::new(), "08:30".into());
    d.admin = p.admin;
    d.tick(1000, p);
    d
}
fn window(d: &Desktop) -> Rect { d.wins.iter().find(|w| w.app == App::Settings).unwrap().r }
fn press(d: &mut Desktop, p: &mut Machine, x: f32, y: f32) {
    d.handle(Event::Pointer { x: x as i32, y: y as i32 }, p);
    d.handle(Event::Button(true), p);
    d.handle(Event::Button(false), p);
}
/// The page, from which what is on it counts.
fn page(d: &Desktop) -> Rect { sysui::settings_page(window(d)) }
fn click(d: &mut Desktop, p: &mut Machine, b: Rect) { let r = page(d); press(d, p, r.x + b.x + b.w * 0.5, r.y + b.y + b.h * 0.5); }
fn open(d: &mut Desktop, p: &mut Machine, i: usize) { let r = window(d); let b = sysui::settings_tab(r.w, i); press(d, p, r.x + b.x + b.w * 0.5, r.y + b.y + b.h * 0.5); }
fn key(d: &mut Desktop, p: &mut Machine, k: Key) { d.handle(Event::Key(k), p); }
fn text(d: &mut Desktop, p: &mut Machine, t: &str) { for c in t.chars() { key(d, p, Key::Char(c)); } }
fn find<'a>(n: &'a Node, role: Role, name: &str) -> Option<&'a Node> { if n.role == role && n.name == name { Some(n) } else { n.children.iter().find_map(|c| find(c, role, name)) } }

#[test]
fn an_administrator_finds_adds_trusts_and_removes_printers() {
    let mut p = Machine { admin: true, ..Default::default() };
    let mut d = desktop(&mut p);
    d.ensure_open(App::Settings, &mut p);
    open(&mut d, &mut p, printers::PAGE);
    assert_eq!(d.settings.page, printers::PAGE);
    let (w, h) = (page(&d).w, page(&d).h);
    // A search: it goes on, and what it finds is shown without a hand.
    click(&mut d, &mut p, printers::find_rect(w));
    click(&mut d, &mut p, printers::find_rect(w));
    assert_eq!(p.asked, ["find"]);
    assert!(d.settings.printers.search.looking);
    p.search = PrinterSearch { looking: false, made: true, found: vec![("Attic (2. floor)".into(), "Laser".into(), "ipp://attic.local/ipp/print".into()), ("Safe".into(), String::new(), "ipps://safe.local/ipp/print".into())] };
    d.tick(2000, &mut p);
    assert_eq!(d.settings.printers.search.found.len(), 2);
    // One press adds the first, once; the second has a certificate to compare.
    for _ in 0..2 { click(&mut d, &mut p, printers::near_rect(w, 0)); }
    click(&mut d, &mut p, printers::near_rect(w, 1));
    assert_eq!(p.asked[1..], ["add Attic-2-floor ipp://attic.local/ipp/print", "add Safe ipps://safe.local/ipp/print"]);
    assert!(d.settings.printers.sel == 1 && d.settings.printers.msg.contains("Compare its certificate"));
    let pin = "ab12".repeat(16);
    p.rows[1].shown = pin.clone();
    d.tick(3000, &mut p);
    let tree = d.a11y_tree();
    let card = find(&tree, Role::Status, "ipps://safe.local/ipp/print").unwrap();
    assert!(card.value.contains("Compare its certificate") && card.value.ends_with(&"ab12 ".repeat(16).trim_end()), "{}", card.value);
    // What is trusted is the certificate that was on the screen, also when it shows another by now.
    p.rows[1].shown = "cd34".repeat(16);
    click(&mut d, &mut p, printers::buttons(w, h)[1]);
    assert_eq!(p.asked.last().unwrap(), &format!("trust Safe {pin}"));
    assert!(!p.rows[1].trusted && !d.settings.printers.ok);
    click(&mut d, &mut p, printers::buttons(w, h)[1]);
    assert!(p.rows[1].trusted && d.settings.printers.ok);
    assert!(d.trace.iter().all(|l| !l.contains("ab12ab12") && !l.contains("cd34cd34")));
    // The default is the first, and the chosen one stays chosen.
    click(&mut d, &mut p, printers::buttons(w, h)[0]);
    assert_eq!((p.rows[0].name.as_str(), d.settings.printers.sel), ("Safe", 0));
    // By its address, with the keys; one that is no address is said to be none.
    let field = printers::address_rect(w, h);
    click(&mut d, &mut p, field);
    text(&mut d, &mut p, "http://x/");
    key(&mut d, &mut p, Key::Enter);
    assert!(!d.settings.printers.ok && d.settings.printers.msg.contains("no address"));
    key(&mut d, &mut p, Key::Escape);
    // Copied from somewhere, with a line after it.
    d.ensure_open(App::Terminal, &mut p);
    let at = d.term.end().0;
    for l in ["10.0.0.9", "and more"] { d.term.push(l.into()); }
    d.term.sel = Some(((at, 0), (at + 1, 3)));
    key(&mut d, &mut p, Key::Copy);
    d.ensure_open(App::Settings, &mut p);
    click(&mut d, &mut p, field);
    key(&mut d, &mut p, Key::Ctrl('v'));
    key(&mut d, &mut p, Key::Enter);
    assert_eq!(p.asked.last().unwrap(), "add printer-10.0.0.9 ipp://10.0.0.9/ipp/print");
    assert!(d.settings.printers.address.is_empty() && d.settings.printers.sel == 2);
    // An address the machine has already: that printer is shown, and nothing is added.
    let (known, asked) = (p.rows[0].clone(), p.asked.len());
    click(&mut d, &mut p, field);
    text(&mut d, &mut p, &known.uri);
    key(&mut d, &mut p, Key::Enter);
    let s = &d.settings.printers;
    assert_eq!((p.asked.len(), s.sel, s.address.as_str(), s.msg.clone()), (asked, 0, "", format!("{} has this address already.", known.name)));
    d.settings.printers.sel = 2;
    // Gone again.
    click(&mut d, &mut p, printers::buttons(w, h)[2]);
    assert_eq!((p.asked.last().unwrap().as_str(), p.rows.len(), d.settings.printers.sel), ("remove printer-10.0.0.9", 2, 1));
}

#[test]
fn others_see_the_printers_and_change_none() {
    let mut p = Machine { rows: (0..9).map(|i| printer(&format!("p{i}"))).collect(), search: PrinterSearch { looking: false, made: true, found: vec![("New".into(), String::new(), "ipp://new.local/x".into())] }, ..Default::default() };
    let mut d = desktop(&mut p);
    d.ensure_open(App::Settings, &mut p);
    open(&mut d, &mut p, printers::PAGE);
    let r = page(&d);
    // Every printer is asked what it is, one at a time and once.
    for t in 0..40 { d.tick(2000 + t * 500, &mut p); }
    assert_eq!(p.asked, (0..9).map(|i| format!("check p{i}")).collect::<Vec<_>>());
    p.asked.clear();
    key(&mut d, &mut p, Key::End);
    assert_eq!(d.settings.printers.sel, 8);
    for b in [printers::near_rect(r.w, 0), printers::buttons(r.w, r.h)[0], printers::buttons(r.w, r.h)[2], printers::address_rect(r.w, r.h), printers::add_rect(r.w, r.h)] { click(&mut d, &mut p, b); }
    key(&mut d, &mut p, Key::Delete);
    text(&mut d, &mut p, "10.0.0.9");
    key(&mut d, &mut p, Key::Enter);
    assert!(p.asked.is_empty() && p.rows.len() == 9, "{:?}", p.asked);
    let tree = d.a11y_tree();
    assert!(find(&tree, Role::Button, "Remove").unwrap().states & DISABLED != 0 && find(&tree, Role::TextField, "Address of a printer").is_none());
    // Asking is for everyone. Behind another page nobody looks.
    click(&mut d, &mut p, printers::buttons(r.w, r.h)[1]);
    assert_eq!(p.asked, ["check p8"]);
    open(&mut d, &mut p, 0);
    p.rows.truncate(1);
    d.tick(90_000, &mut p);
    assert_eq!(d.settings.printers.rows.len(), 9);
}

#[test]
fn the_sheet_asks_the_printer_and_sends_what_was_chosen() {
    let mut p = Machine { rows: vec![printer("office"), PrinterRow { can: "copies=1".into(), ..printer("old") }], ..Default::default() };
    let mut d = desktop(&mut p);
    d.open_file("/home/alice/page.txt", &mut p);
    key(&mut d, &mut p, Key::Ctrl('p'));
    let (w, h) = (1280.0, 800.0);
    d.tick(2000, &mut p);
    assert_eq!(p.asked, ["check office"]);
    let cell = |d: &Desktop, name: &str| { let t = d.a11y_tree(); let n = find(&t, if name == "Pages" { Role::TextField } else { Role::Slider }, name).unwrap(); (n.value.clone(), n.states & DISABLED == 0) };
    assert_eq!(cell(&d, "Copies"), ("1".into(), false));
    // Nothing can be chosen before it answered; a press there does nothing.
    let at = printsheet::cell_rect(w, h, 0);
    press(&mut d, &mut p, at.x + at.w - 8.0, at.y + 10.0);
    assert_eq!(d.sheet.as_ref().unwrap().how.copies, 1);
    p.rows[0].can = CAN.into();
    d.tick(2400, &mut p);
    assert_eq!(cell(&d, "Paper"), ("As loaded".into(), true));
    for _ in 0..3 { press(&mut d, &mut p, at.x + at.w - 8.0, at.y + 10.0); }
    press(&mut d, &mut p, at.x + 60.0, at.y + 10.0);
    // On with the keys: paper, sides, colour, pages.
    key(&mut d, &mut p, Key::Tab);
    key(&mut d, &mut p, Key::Right);
    key(&mut d, &mut p, Key::Tab);
    key(&mut d, &mut p, Key::Char(' '));
    key(&mut d, &mut p, Key::Tab);
    key(&mut d, &mut p, Key::Left);
    key(&mut d, &mut p, Key::Tab);
    text(&mut d, &mut p, "3-1");
    key(&mut d, &mut p, Key::Enter);
    assert!(p.printed.is_empty() && d.sheet.as_ref().unwrap().msg.contains("go up"));
    for _ in 0..3 { key(&mut d, &mut p, Key::Backspace); }
    text(&mut d, &mut p, "2-4,7");
    assert_eq!((cell(&d, "Copies").0, cell(&d, "Paper").0, cell(&d, "Sides").0, cell(&d, "Colour").0, cell(&d, "Pages").0), ("3".into(), "A4".into(), "Both sides".into(), "Greyscale".into(), "2-4,7".into()));
    key(&mut d, &mut p, Key::Enter);
    assert_eq!(p.printed, [("/home/alice/page.txt".into(), "office".into(), "copies=3 sides=two-sided-long-edge grey paper=iso_a4_210x297mm pages=2-4,7".into())]);
    assert!(d.sheet.is_none());
    // The other one can do nothing of it; Cancel by the keys.
    key(&mut d, &mut p, Key::Ctrl('p'));
    key(&mut d, &mut p, Key::Down);
    key(&mut d, &mut p, Key::Tab);
    key(&mut d, &mut p, Key::Enter);
    assert!(d.sheet.is_none() && p.printed.len() == 1);
    key(&mut d, &mut p, Key::Ctrl('p'));
    key(&mut d, &mut p, Key::Down);
    key(&mut d, &mut p, Key::Enter);
    assert_eq!(p.printed[1], ("/home/alice/page.txt".into(), "old".into(), String::new()));
}

/// A program asks for the sheet (ABI 1.36): the one in front only, and not over something else that asks.
#[test]
fn a_program_asks_for_the_sheet() {
    let mut p = Machine { rows: vec![printer("office")], ..Default::default() };
    let mut d = desktop(&mut p);
    d.surface_new(7, 200, 120, "One").expect("a window");
    d.surface_new(8, 200, 120, "Two").expect("a window");
    let file = "/home/alice/letter.txt";
    let ask = |d: &mut Desktop, p: &mut Machine, id: u32| { let a = d.surface_print(id, file, p).0; a.split(' ').take(2).collect::<Vec<_>>().join(" ") };
    let (acces, again) = (format!("err {}", aurora_gfx::sysabi::Errno::Acces as i32), format!("err {}", aurora_gfx::sysabi::Errno::Again as i32));
    assert_eq!((ask(&mut d, &mut p, 7), ask(&mut d, &mut p, 9)), (acces.clone(), acces.clone()));
    assert!(d.sheet.is_none());
    assert_eq!(ask(&mut d, &mut p, 8), "ok");
    assert_eq!(d.sheet.as_ref().unwrap().path, file);
    assert_eq!(ask(&mut d, &mut p, 8), again);
    // The keys are the sheet's, and the program's again when it is gone.
    d.surface_events.clear();
    key(&mut d, &mut p, Key::Char('x'));
    assert!(d.surface_events.iter().all(|e| e.1 != aurora_gfx::sysabi::SURF_EV_KEY));
    key(&mut d, &mut p, Key::Enter);
    assert_eq!(p.printed, [(file.to_string(), "office".to_string(), String::new())]);
    assert!(d.sheet.is_none());
    d.surface_events.clear();
    key(&mut d, &mut p, Key::Char('x'));
    assert!(d.surface_events.iter().any(|e| (e.0, e.1) == (8, aurora_gfx::sysabi::SURF_EV_KEY)));
    // Behind the lock there is no window in front.
    d.lock("test", &mut p);
    assert_eq!(ask(&mut d, &mut p, 8), acces);
}
