//! Host preview: runs the real desktop, shell and AuraFS against a RAM disk,
//! drives it with scripted input and writes frames to target/preview/.
use aurafs::{AuraFs, RamDisk};
use aurora_gfx::scale::Scale;
use aurora_gfx::{Canvas, Desktop, Event, Fonts, Key};
use aurora_gfx::compositor::Side;
use aush::{seed, Host, MemInfo, Session};
use std::io::Write;
use std::time::Instant;

struct Sim(Instant);
impl Host for Sim {
    fn uptime_ms(&self) -> u64 { self.0.elapsed().as_millis() as u64 }
    fn clock_text(&self) -> String { "Sunday 29 November 2026, 08:30 (UTC+2)".into() }
    fn mem(&self) -> MemInfo { MemInfo { heap_used: 31 << 20, heap_total: 64 << 20, phys: 953 << 20 } }
    fn sys(&self) -> Vec<(String, String)> {
        vec![("Kernel".into(), "AuroraOS 0.9.0 \"Lumen\" (host preview)".into()), ("Display".into(), "1280x800".into())]
    }
    fn boot_log(&self) -> Vec<String> { vec!["[ ok ] host preview".into()] }
    fn epoch(&self) -> u64 { 1_798_219_200 }
    fn settings(&self) -> Vec<(String, String)> { [("hostname", "aurora"), ("locale", "en-GB"), ("timezone", "Europe/Berlin")].map(|(k, v)| (k.into(), v.into())).into() }
    /// What a print service would know of some printers.
    fn print_queue(&mut self) -> Vec<String> {
        let office = "ipp://printer-1.local/ipp/print";
        vec![
            format!("  printer {office}: Office Laser, idle, accepting jobs, takes text/plain, application/pdf"),
            format!("  can {office} copies=99 sides=one-sided grey pages papers=iso_a4_210x297mm,na_letter_8.5x11in,iso_a5_148x210mm,om_small-photo_100x150mm"),
            "  printer ipps://safe.local/ipp/print: Strongroom, idle, accepting jobs, takes application/pdf".into(),
            "  can ipps://safe.local/ipp/print copies=9 papers=iso_a4_210x297mm".into(),
            format!("  certificate ipps://safe.local/ipp/print {}", "0123456789abcdef".repeat(4)),
            "  found 1: Attic (2. floor)  (Aurora Laser 400)  ipp://attic.local/ipp/print".into(),
            format!("  found 2: Office Laser  {office}"),
            "  found 3: A printer with a rather long name in the hall on the ground floor  ipps://hall.local/ipp/print".into(),
        ]
    }
    fn print_check(&mut self, _: &str, _: &str) -> Result<(), String> { Ok(()) }
}

fn save(cv: &Canvas, name: &str) {
    let mut out = Vec::with_capacity(cv.pw * cv.ph * 3 + 32);
    write!(out, "P6\n{} {}\n255\n", cv.pw, cv.ph).unwrap();
    for p in &cv.px { out.extend_from_slice(&[(p >> 16) as u8, (p >> 8) as u8, *p as u8]); }
    let path = format!("target/preview/{name}.ppm");
    std::fs::write(&path, out).unwrap();
    println!("wrote {path}");
}

fn fonts() -> Fonts {
    let mut f = Fonts::new(
        include_bytes!("../../../assets/fonts/Inter-Regular-sub.ttf"),
        include_bytes!("../../../assets/fonts/Inter-SemiBold-sub.ttf"),
        include_bytes!("../../../assets/fonts/JetBrainsMono-Regular-sub.ttf"),
    );
    f.add_more(aurora_gfx::text::Face::Regular, include_bytes!("../../../assets/fonts/Inter-Regular-more.ttf"));
    f.add_more(aurora_gfx::text::Face::Semibold, include_bytes!("../../../assets/fonts/Inter-SemiBold-more.ttf"));
    f.add_more(aurora_gfx::text::Face::Mono, include_bytes!("../../../assets/fonts/JetBrainsMono-Regular-more.ttf"));
    f.add_fallback(aurora_gfx::text::Script::Arabic, include_bytes!("../../../assets/fonts/NotoSansArabic-sub.ttf"));
    f.add_fallback(aurora_gfx::text::Script::Hebrew, include_bytes!("../../../assets/fonts/NotoSansHebrew-sub.ttf"));
    f
}

/// `aurora-preview paper <text file or picture> <out.pwg> [options] [raster]`: a text file as `printd` sends it to a printer that takes
/// no text, with options such as `sides=two-sided-long-edge pages=2-` and a printer such as `raster=300/rotated`.
fn paper(a: &[String]) {
    use printproto::options::{Can, Options};
    let mut f = fonts();
    f.add_more(aurora_gfx::text::Face::Mono, include_bytes!("../../../assets/fonts/JetBrainsMono-Regular-more.ttf"));
    let arg = |k: usize| a.get(k).map_or("", |t| t.as_str());
    let how = Can::parse(if arg(3).is_empty() { "raster=300/normal" } else { arg(3) }).and_then(|c| c.raster).expect("raster=<dpi>/<back>[/srgb]");
    let t = Instant::now();
    if pictures::is_picture(&a[0]) {
        let (file, opts) = (std::fs::read(&a[0]).expect("a picture"), Options::parse(arg(2)).expect("options"));
        let i = pictures::look(&file[..]).expect("a picture");
        let place = aurora_gfx::paper::Photo::place(&i, &opts, how, None).unwrap();
        let mut job = pictures::Job::new(&file[..], 0xFF_FFFF, |i| place.want(i)).unwrap();
        while !job.step().unwrap() {}
        let (read, want) = (t.elapsed(), job.want);
        let mut p = aurora_gfx::paper::Photo::new(pictures::page::Page::new(job, place), &opts, how, None).unwrap();
        let mut out = Vec::new();
        while p.more(&mut out) {}
        println!("{} x {} pixels read as {} x {} in {read:?}, on {} at {place:?}, all in {:?}, {} bytes", i.w, i.h, want.to_w, want.to_h, p.paper(), t.elapsed(), out.len());
        return std::fs::write(&a[1], out).unwrap();
    }
    let text = std::fs::read_to_string(&a[0]).expect("a text file");
    let mut s = aurora_gfx::paper::Sheets::new(&mut f, &text, a[0].rsplit('/').next().unwrap(), &Options::parse(arg(2)).expect("options"), how, None).unwrap();
    let laid = t.elapsed();
    let mut out = Vec::new();
    while s.more(&mut f, &text, &mut out) {}
    println!("{} of {} pages on {}: laid out in {laid:?}, all in {:?}, {} bytes", s.printed(), s.pages(), s.paper(), t.elapsed(), out.len());
    std::fs::write(&a[1], out).unwrap();
}

/// Windows on their way: every fourth step of opening, going down to the shelf and closing, and how long a step takes to draw.
fn motion(d: &mut Desktop, s: &mut Session<RamDisk, Sim>) {
    d.close(aurora_gfx::App::Files);
    d.set_effect("windows", true);
    d.tick(1000, s);
    d.render();
    d.take_damage();
    let mut now = 1000;
    for (name, what) in [("open", 0), ("down", 1), ("up", 0), ("close", 2)] {
        match what { 0 => d.ensure_open(aurora_gfx::App::Files, s), 1 => { d.handle(Event::Key(Key::Place(aurora_gfx::desktop::Way::Down)), s); } _ => d.close(aurora_gfx::App::Files) }
        let (mut step, mut took) = (0, Vec::new());
        loop {
            let t = Instant::now();
            d.render();
            took.push(t.elapsed());
            d.take_damage();
            if step % 4 == 2 { save(d.back(), &format!("motion-{name}-{step}")); }
            if d.next_wake() > now + 16 { break; }
            now += 16;
            d.tick(now, s);
            step += 1;
        }
        println!("{name}: {} steps, the first {:?}, the longest after it {:?}", took.len(), took[0], took[1..].iter().max().unwrap());
    }
}

/// Where an icon of the shelf is.
fn item(d: &Desktop, name: &str) -> (i32, i32) {
    let shelf = d.a11y_tree().children.into_iter().find(|n| n.role == aurora_gfx::a11y::Role::Toolbar).expect("the shelf");
    let r = shelf.children.iter().find(|n| n.name == name).unwrap_or_else(|| panic!("{name} is not on the shelf")).bounds;
    ((r.x + r.w * 0.5) as i32, (r.y + r.h * 0.5) as i32)
}

const PLAIN: [&str; 7] = ["paint", "mail", "chess", "radio", "weather", "maps", "ledger"];
/// The apps of this repository, as if they were installed.
struct Apps;
impl aurora_gfx::provider::Provider for Apps {
    fn app_face(&mut self, app: &str) -> Option<aurora_gfx::provider::AppFace> {
        let all = [include_str!("../../../userland/apps/edit.manifest"), include_str!("../../../userland/apps/pictures.manifest"), include_str!("../../../userland/apps/pdfview.manifest"),
            include_str!("../../../apps/calculator/app.manifest"), include_str!("../../../apps/archive/app.manifest"), include_str!("../../../apps/clocks/app.manifest"), include_str!("../../../apps/fractals/app.manifest"), include_str!("../../../apps/models/app.manifest")];
        let of = |m: &str, key: &str| m.lines().find_map(|l| l.strip_prefix(key)?.strip_prefix('=')).unwrap_or("").to_string();
        all.iter().map(|m| aurora_gfx::provider::AppFace { name: of(m, "name"), title: of(m, "title"), icon: of(m, "icon"), opens: Vec::new() }).find(|f| f.name == app || f.title == app)
            // Programs that bring no icon.
            .or_else(|| PLAIN.contains(&app).then(|| aurora_gfx::provider::AppFace { name: app.into(), title: app.into(), ..Default::default() }))
    }
    fn opener(&mut self, _: &str) -> Option<String> { Some("archive".into()) }
    fn start_app(&mut self, _: &str, _: &str) -> Result<(), String> { Ok(()) }
    fn user_name(&self) -> String { "alice".into() }
    fn is_admin(&self) -> bool { false }
    fn home(&self) -> String { "/home/alice".into() }
    fn prompt(&self) -> String { "$".into() }
    fn list(&mut self, _: &str) -> Result<Vec<aurora_gfx::provider::Item>, String> { Ok(Vec::new()) }
    fn read_text(&mut self, _: &str) -> Result<String, String> { Err("none".into()) }
    fn is_dir(&mut self, _: &str) -> Option<bool> { None }
    fn search(&mut self, _: &str, _: usize) -> Vec<aurora_gfx::provider::Found> { Vec::new() }
    fn run(&mut self, _: &str) -> aurora_gfx::provider::Run { Default::default() }
    fn free_text(&mut self) -> String { String::new() }
    fn sphere_note(&mut self, _: &str) -> String { String::new() }
    fn about(&mut self) -> Vec<(String, String)> { Vec::new() }
    fn complete(&self, _: &str) -> Vec<String> { Vec::new() }
}

/// Every icon there is, in the sizes it is shown in, on a light and a dark ground.
fn signs() {
    use aurora_gfx::apps::{place_icon, PlaceIcon as P};
    use aurora_gfx::icons::{self, AppIcon as A, FileIcon as F, Sign};
    let apps = [A::Files, A::Terminal, A::Find, A::Settings, A::Notes, A::Player, A::Public, A::Program, A::TaskManager, A::Software, A::System];
    let files = [F::Document, F::Text, F::Image, F::Audio, F::Video, F::Archive, F::Table, F::Code, F::Settings, F::Program, F::Disk, F::Model];
    let places = [P::Home, P::Folder, P::Documents, P::Downloads, P::Projects, P::Trash, P::Public, P::Team, P::Temporary, P::Disk, P::Removable];
    let folders = ["Documents", "Downloads", "Pictures", "Music", "Videos", "Projects", "Public", "Temporary", "Letters"];
    let mut fonts = fonts();
    for (name, ground, ink) in [("light", 0xF7F9FC, 0x223044), ("dark", 0x10151F, 0xE8EDF5)] {
        let mut cv = Canvas::new(1180, 900, ground);
        let mut y = 8.0;
        let row = |cv: &mut Canvas, y: &mut f32, size: f32, n: usize, draw: &mut dyn FnMut(&mut Canvas, usize, f32, f32)| {
            for i in 0..n { draw(cv, i, 60.0 + i as f32 * (size + 14.0).max(34.0), *y + size * 0.5 + 6.0); }
            *y += size + 14.0;
        };
        for d in [18.0, 30.0, 44.0, 88.0] { row(&mut cv, &mut y, d, apps.len(), &mut |cv, i, x, y| icons::app(cv, apps[i], x, y, d)); }
        for d in [18.0, 44.0] { row(&mut cv, &mut y, d, PLAIN.len(), &mut |cv, i, x, y| Sign::of_app("", PLAIN[i], PLAIN[i]).draw(cv, &mut fonts, x, y, d)); }
        for d in [20.0, 29.0, 58.0] { row(&mut cv, &mut y, d, files.len(), &mut |cv, i, x, y| icons::file(cv, files[i], x, y, d)); }
        for d in [15.0, 30.0, 40.0] { row(&mut cv, &mut y, d, places.len(), &mut |cv, i, x, y| place_icon(cv, places[i], x, y, d, ink)); }
        row(&mut cv, &mut y, 56.0, folders.len(), &mut |cv, i, x, y| icons::folder_rich(cv, x - 33.0, y - 26.0, 66.0, 52.0, folders[i], 0x4FD1C5, i % 3));
        for d in [14.0, 28.0] {
            row(&mut cv, &mut y, d, 13, &mut |cv, i, x, y| match i {
                0..=4 => icons::wifi_expressive(cv, x - d * 0.5, y - d * 0.5, d, [0.0, 0.5, 1.0, 2.0, 3.0][i], ink, 0.95),
                5..=9 => aurora_gfx::volume::speaker(cv, x, y, d * 1.14, [None, Some((60, true)), Some((20, false)), Some((60, false)), Some((90, false))][i - 5], ink, 0.95),
                _ => icons::battery(cv, x - d * 0.8, y - d * 0.43, d * 1.57, d * 0.86, [(15, false), (60, false), (90, true)][i - 10], ink, 0.95),
            });
        }
        let people = ["alice", "bob", "Émile", "dora", "eve", "admin"];
        for r in [10.5, 21.0] { row(&mut cv, &mut y, r * 2.0, people.len(), &mut |cv, i, x, y| icons::avatar(cv, &mut fonts, x, y, r, people[i], people[i] == "admin")); }
        save(&cv, &format!("signs-{name}"));
    }
}

/// The shelf with programs that are open and kept, its menu, and where else their icons show.
fn shelf(d: &mut Desktop) {
    let p = &mut Apps;
    let progs = [("edit", "letter.txt"), ("pictures", "sea.jpg"), ("pdfview", "report.pdf"), ("calculator", "Calculator"), ("archive", "Archive"), ("clocks", "Clock"), ("fractals", "Fractals"), ("models", "gear.stl"), ("", "Demo")];
    for (i, (prog, title)) in progs.iter().enumerate() {
        d.meet(prog, p);
        d.surface_from(prog, 20 + i as u32, 420, 260, title).expect("a window");
    }
    d.surface_from("edit", 40, 420, 260, "notes.txt").expect("a window");
    let (x, y) = item(d, aurora_gfx::theme::said("Text Editor"));
    d.handle(Event::Pointer { x, y }, p);
    d.render(); save(d.back(), "shelf");
    d.handle(Event::Menu, p);
    d.render(); save(d.back(), "shelf-menu");
    d.handle(Event::Key(Key::Escape), p);
    // An icon on its way to another place, over it, and one on its way off.
    d.tick(50_000, p);
    d.open_file("/home/alice/letters.zip", p);
    for t in [50_100, 50_300] { d.tick(t, p); }
    d.handle(Event::Pointer { x, y }, p); d.handle(Event::Button(true), p);
    for (to, name) in [((x - 190, y - 6), "shelf-carried"), ((x - 260, y - 190), "shelf-off")] {
        d.handle(Event::Pointer { x: to.0, y: to.1 }, p);
        d.render(); save(d.back(), name);
    }
    // Let go there, it goes from the shelf, which closes up step by step.
    d.handle(Event::Pointer { x: x - 190, y: y - 6 }, p);
    d.render();
    d.set_effect("windows", true);
    d.render();
    d.handle(Event::Pointer { x: x - 260, y: y - 6 }, p);
    d.render();
    for k in 0..4 { d.tick(50_316 + 48 * k, p); d.render(); save(d.back(), &format!("shelf-glide-{k}")); }
    d.surface_from("", 41, 200, 120, "Another").expect("a window");
    d.render();
    for k in 0..4 { d.tick(50_616 + 48 * k, p); d.render(); save(d.back(), &format!("shelf-comes-{k}")); }
    d.set_effect("windows", false);
    d.handle(Event::Key(Key::Escape), p); d.handle(Event::Button(false), p);
    d.handle(Event::Key(Key::FocusShelf), p);
    for _ in 0..2 { d.handle(Event::Key(Key::BackTab), p); }
    d.render(); save(d.back(), "shelf-keyboard");
    d.handle(Event::Key(Key::Escape), p);
    d.handle(Event::Key(Key::CycleWindow(false)), p);
    d.render(); save(d.back(), "shelf-switcher");
    d.tick(60_000, p);
    d.ensure_open(aurora_gfx::App::TaskManager, p);
    for (k, name) in PLAIN.iter().enumerate().take(5) { d.meet(name, p); d.surface_from(name, 50 + k as u32, 300, 200, name).expect("a window"); }
    d.ensure_open(aurora_gfx::App::TaskManager, p);
    d.render(); save(d.back(), "shelf-full");
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|a| a == "paper") && args.len() > 2 { return paper(&args[1..]); }
    if args.first().is_some_and(|a| a == "signs") { std::fs::create_dir_all("target/preview").unwrap(); return signs(); }
    let fonts = fonts();
    let mut fs = AuraFs::format(RamDisk::new(8192), "Aurora Disk", 1, 0xA0A0).unwrap();
    seed::populate_fixture(&mut fs).unwrap();
    let mut s = Session::new(fs, Sim(Instant::now()), "alice");
    let log = vec!["AuroraOS 0.9.0 \"Lumen\" (host preview)".to_string(), "[ ok ] AuraFS mounted".to_string()];
    // `SCALE=150`: a screen with so many percent of the pixels, which has the same place on it.
    let scale = std::env::var("SCALE").ok().map_or(Scale::ONE, |v| v.parse().ok().and_then(Scale::from_percent).expect("SCALE: 100, 125, 150, 175, 200, 250 or 300"));
    let mut d = Desktop::on_screen_of(scale.px(1280), scale.px(800), Some(scale), fonts, &mut s, log, "Sun 29 Nov  08:30".into());
    std::fs::create_dir_all("target/preview").unwrap();
    let only = std::env::args().nth(1).unwrap_or_default();
    // `words de`: any other scene can be had in another language too, with it in LOCALE.
    let tag = args.get(1).filter(|_| only == "words").cloned().or_else(|| std::env::var("LOCALE").ok());
    if let Some(t) = tag { d.access_command("locale", &t); }
    // `LOOK=contrast`, `LOOK=dark,150`: any scene as people see it who have chosen that (a number is the size of text).
    for l in std::env::var("LOOK").unwrap_or_default().split(',').filter(|l| !l.is_empty()) {
        match l { "dark" | "light" => { d.dark = l == "dark"; } "contrast" => { d.access_command("contrast", "on"); } size => { d.access_command("text", size); } }
    }
    if only == "player" { player(); return; }
    if only == "words" { words(&mut d, &mut s); return; }
    if only == "lumen" { lumen(&mut d, &mut s); return; }
    if only == "print" { print_sheet(&mut d, &mut s); return; }
    if only == "menus" { menus(&mut d, &mut s); return; }
    if only == "backups" { backups(&mut d, &mut s); return; }
    if only == "region" { region(&mut d, &mut s); return; }
    if only == "look" { look(&mut d, &mut s); return; }
    if only == "perms" { perms(&mut d, &mut s); return; }
    if only == "disks" { disks(&mut d, &mut s); return; }
    if only == "motion" { motion(&mut d, &mut s); return; }
    if only == "damage" { std::process::exit(damage(&mut d, &mut s)); }
    if only == "list" { return list(&mut d, &mut s); }
    if only == "glance" { return glance(&mut d, &mut s); }
    if only == "cards" { return cards(&mut d, &mut s); }
    if only == "front" { return front(&mut d, &mut s); }
    if only == "scroll" { std::process::exit(scroll(&mut d, &mut s)); }
    if only == "shelf" { return shelf(&mut d); }
    if only == "extend" { std::process::exit(extend(&mut d, &mut s)); }
    let t = Instant::now();
    d.render();
    println!("first frame {:?}", t.elapsed());
    save(d.back(), "desktop");

    let ev = |d: &mut Desktop, s: &mut Session<RamDisk, Sim>, e: Event| { d.handle(e, s); };
    let click = |d: &mut Desktop, s: &mut Session<RamDisk, Sim>, x: i32, y: i32| {
        d.handle(Event::Pointer { x, y }, s); d.handle(Event::Button(true), s); d.handle(Event::Button(false), s);
    };
    // Focus the terminal by clicking its body, then type commands.
    click(&mut d, &mut s, 200, 300);
    for cmd in ["calls", "look", "seek report", "put ~/hello.txt Hello from Aura Shell", "read hello.txt", "look /home", "read /home/bob/diary.txt"] {
        for c in cmd.chars() { ev(&mut d, &mut s, Event::Key(Key::Char(c))); }
        ev(&mut d, &mut s, Event::Key(Key::Enter));
    }
    let t = Instant::now();
    d.render();
    println!("terminal frame {:?}", t.elapsed());
    save(d.back(), "terminal");
    for l in d.trace.drain(..) { println!("  {l}"); }

    // Drag the Files window by its header.
    d.handle(Event::Pointer { x: 900, y: 172 }, &mut s);
    d.handle(Event::Button(true), &mut s);
    for k in 1..=10 { d.handle(Event::Pointer { x: 900 - k * 12, y: 172 + k * 6 }, &mut s); }
    d.handle(Event::Button(false), &mut s);
    // Open Public from the shelf and Notes from Files.
    let public = item(&d, "Public folder");
    click(&mut d, &mut s, public.0, public.1);
    let t = Instant::now();
    d.render();
    println!("wm frame {:?}", t.elapsed());
    save(d.back(), "windows");
    for l in d.trace.drain(..) { println!("  {l}"); }

    // Find as alice.
    d.handle(Event::Key(Key::ToggleFind), &mut s);
    for c in "report".chars() { d.handle(Event::Key(Key::Char(c)), &mut s); }
    d.render();
    save(d.back(), "find");
    d.handle(Event::Key(Key::Enter), &mut s);
    d.render();
    save(d.back(), "notes");
    for l in d.trace.drain(..) { println!("  {l}"); }
    // Close Notes, then resize Terminal by its bottom-right corner.
    d.handle(Event::Key(Key::Escape), &mut s);
    let _ = d.print(&["[pid 3] hello from user mode".to_string()]);
    let ti = d.wins.iter().position(|w| w.app == aurora_gfx::App::Terminal).unwrap();
    let r = d.wins[ti].r;
    let (cx, cy) = ((r.x + r.w - 4.0) as i32, (r.y + r.h - 4.0) as i32);
    // Raise terminal first by clicking its body.
    click(&mut d, &mut s, (r.x + 100.0) as i32, (r.y + 200.0) as i32);
    d.handle(Event::Pointer { x: cx, y: cy }, &mut s);
    d.handle(Event::Button(true), &mut s);
    for k in 1..=8 { d.handle(Event::Pointer { x: cx + k * 20, y: cy + k * 10 }, &mut s); }
    d.handle(Event::Button(false), &mut s);
    d.render();
    save(d.back(), "resized");
    for l in d.trace.drain(..) { println!("  {l}"); }
    let t = Instant::now();
    for i in 0..20 { d.handle(Event::Pointer { x: 300 + i * 3, y: 300 }, &mut s); d.update_cursor(); }
    println!("20 cursor moves {:?}", t.elapsed());
}

/// The pages of Settings, the views of Task Manager and Software, in the language that was chosen.
fn words(d: &mut Desktop, s: &mut Session<RamDisk, Sim>) {
    use aurora_gfx::{sysui, task_manager::{Layout, View}, App};
    let click = |d: &mut Desktop, s: &mut Session<RamDisk, Sim>, b: aurora_gfx::desktop::Rect, app: App| {
        let b = d.control_place(app, b).unwrap();
        let (x, y) = ((b.x + b.w * 0.5) as i32, (b.y + b.h * 0.5) as i32);
        for e in [Event::Pointer { x, y }, Event::Button(true), Event::Button(false)] { d.handle(e, s); }
        d.render();
    };
    d.ensure_open(App::Settings, s);
    let w = d.wins.iter().find(|w| w.app == App::Settings).unwrap().r.w;
    for k in 0..9 { click(d, s, sysui::settings_tab(w, k), App::Settings); save(d.back(), &format!("words-settings-{k}")); }
    // As narrow as it can be made: its right edge is drawn to the left.
    let r = d.wins.iter().find(|w| w.app == App::Settings).unwrap().r;
    let (x, y) = if d.locale.rtl { (r.x as i32 + 1, (r.y + r.h * 0.5) as i32) } else { ((r.x + r.w) as i32 - 1, (r.y + r.h * 0.5) as i32) };
    for e in [Event::Pointer { x, y }, Event::Button(true), Event::Pointer { x: if d.locale.rtl { x + 600 } else { x - 600 }, y }, Event::Button(false)] { d.handle(e, s); }
    d.render(); save(d.back(), "words-settings-narrow");
    d.ensure_open(App::Software, s);
    for k in 0..3 { click(d, s, sysui::soft_tab(k), App::Software); save(d.back(), &format!("words-software-{k}")); }
    d.ensure_open(App::TaskManager, s);
    let r = d.wins.iter().find(|w| w.app == App::TaskManager).unwrap().r;
    for v in View::ALL { let l = Layout::new(r.w, r.h, v != View::Performance); click(d, s, l.tabs(v), App::TaskManager); save(d.back(), &format!("words-tasks-{}", v as usize)); }
    at_work();
    for (b, name) in [(aurora_gfx::centre::clock_rect(d.w as f32), "words-notices"), (aurora_gfx::centre::dnd_rect(d.w as f32), "words-notices-quiet")] {
        for e in [Event::Pointer { x: (b.x + b.w * 0.5) as i32, y: (b.y + b.h * 0.5) as i32 }, Event::Button(true), Event::Button(false)] { d.handle(e, s); }
        d.render(); save(d.back(), name);
    }
    d.lock("boot", s);
    d.render(); save(d.back(), "words-lock");
}

/// Task Manager on a computer that does something, by itself, light and dark.
fn at_work() {
    use aurora_gfx::{provider::{HardwareSnapshot, ServiceRow, TaskRow, TaskSnapshot}, task_manager::{self, State, View}};
    let mut tasks = State::default();
    for i in 0..60u64 {
        let load = 30.0 + 22.0 * (i as f32 * 0.31).sin() + 9.0 * (i as f32 * 1.7).sin();
        let row = |pid: u32, name: &str, owner: &str, state: &'static str, cpu_ms, pages| TaskRow { pid, name: name.into(), owner: owner.into(), state, cpu_ms, pages, files: 40 << pid, net: if pid % 3 == 0 { 9 << pid } else { 0 }, can_end: owner == "alice" };
        let processes = vec![row(4, "initd", "system", "Waiting", 310, 210), row(7, "netd", "system", "Waiting", 1240, 900), row(12, "desktopd", "system", "Running", 18_300, 9200), row(18, "fractals", "alice", "Ready", 7420, 2300), row(21, "edit", "alice", "Waiting", 96, 640)];
        let hardware = Some(HardwareSnapshot { cpu_model: "Eight cores, 3.2 GHz".into(), pci_functions: 14, usb_devices: 3, audio_ready: true, ethernet: Some((Some(1000), 44 << 20, 3 << 20)) });
        tasks.sample(TaskSnapshot { system_cpu: Some(load), ram_used: 610 << 20, ram_total: 953 << 20, disk_busy: Some(load * 0.2), disk_rates: Some((i << 16, i << 14)), gpu_busy: None, hardware, worker_cpu: Some(1), workers: 1, heap_used: 31 << 20, heap_total: 64 << 20, processes }, 1000 * i);
    }
    let service = |name: &str, state: &str, note: &str, own| ServiceRow { name: name.into(), state: state.into(), note: note.into(), own };
    tasks.services = vec![service("netd", "running", "pid 7, for 2 h", false), service("printd", "idle", "started when asked for", false), service("sync", "failed", "exited with code 1, tried again in 30 s", true), service("timed", "running", "pid 9, for 2 h", false)];
    tasks.selected = Some(18);
    let mut f = fonts();
    for dark in [false, true] { for v in [View::Processes, View::Performance, View::Services] {
        tasks.view = v;
        let mut cv = Canvas::new(836, 580, 0);
        task_manager::render(&mut cv, &mut f, &tasks, &[], if dark { &aurora_gfx::theme::DARK } else { &aurora_gfx::theme::LIGHT }, 0x2FB6C4);
        save(&cv, &format!("tasks-{}{}", v as usize, if dark { "-dark" } else { "" }));
    } }
}

/// The Player with a film, with music, with a file it cannot play, and at the end of one, each by itself.
fn player() {
    use aurora_gfx::apps::{self, PlayerState};
    let film = |s: &mut PlayerState| {
        (s.fw, s.fh) = (640, 360);
        s.frame = (0..s.fw * s.fh).map(|n| { let (x, y) = (n % 640, n / 640); if y > 230 + x / 9 { 0x24_4A_3A } else { (0x50 + y as u32 / 3) << 16 | (0x90 + y as u32 / 4) << 8 | 0xD8 } }).collect();
        (s.title, s.video_info, s.audio_info) = ("By the lake.mp4".into(), "H.264 1280x720, 30 fps".into(), "AAC 48 kHz stereo".into());
    };
    let music = |s: &mut PlayerState| {
        s.levels = (0..64).map(|i| 0.35 + 0.3 * (i as f32 * 0.4).sin() + 0.2 * (i as f32 * 1.9).cos()).collect();
        (s.title, s.audio_info) = ("Morning walk.mp3".into(), "MP3 44.1 kHz stereo, played at 48 kHz".into());
    };
    let new = |playing| PlayerState { path: String::new(), title: String::new(), video_info: String::new(), audio_info: String::new(), audio_failed: false, output: "HD Audio, line out".into(), frame: Vec::new(), fw: 0, fh: 0, levels: Vec::new(),
        pos_ms: 83_000, dur_ms: 215_000, aim: None, playing, ended: false, presented: 0, dropped: 0, error: None };
    let mut f = fonts();
    for (i, name) in ["film", "music", "paused", "broken", "ended", "none"].into_iter().enumerate() {
        let mut s = new(i < 2);
        match i { 0 => film(&mut s), 1 | 2 => music(&mut s), 3 => { s.error = Some("this is not a sound or video file".into()); s.dur_ms = 0; s.pos_ms = 0; s.title = "notes.mp3".into(); s.path = "/home/alice/notes.mp3".into(); } 4 => { film(&mut s); s.pos_ms = s.dur_ms; s.ended = true; s.dropped = 12; } _ => { s.dur_ms = 0; s.pos_ms = 0; s.output.clear(); } }
        let mut cv = Canvas::new(680, 540, 0);
        apps::player(&mut cv, &mut f, &s, 0x2FB6C4);
        save(&cv, &format!("player-{name}"));
    }
}

/// Settings > Region, in English, while something is typed, and in Arabic.
fn region(d: &mut Desktop, s: &mut Session<RamDisk, Sim>) {
    use aurora_gfx::region as page;
    d.ensure_open(aurora_gfx::App::Settings, s);
    let r = d.wins.iter().find(|w| w.app == aurora_gfx::App::Settings).unwrap().r;
    let pw = aurora_gfx::sysui::settings_page(r).w;
    let at = |b: aurora_gfx::desktop::Rect| b;
    let on = |b: aurora_gfx::desktop::Rect| aurora_gfx::sysui::settings_part(r.w, b);
    let mut show = |d: &mut Desktop, click_at: Option<aurora_gfx::desktop::Rect>, keys: &str, name: &str| {
        let click_at = click_at.map(|b| d.control_place(aurora_gfx::App::Settings, b).unwrap()).map(|b| ((b.x + b.w * 0.5) as i32, (b.y + b.h * 0.5) as i32));
        if let Some((x, y)) = click_at { for e in [Event::Pointer { x, y }, Event::Button(true), Event::Button(false)] { d.handle(e, s); } }
        for c in keys.chars() { d.handle(Event::Key(Key::Char(c)), s); }
        d.render();
        save(d.back(), name);
    };
    show(d, Some(at(aurora_gfx::sysui::settings_tab(r.w, page::PAGE))), "", "region");
    show(d, None, "new y", "region-search");
    show(d, Some(on(page::name_rect(pw))), "-desk", "region-name");
    show(d, Some(on(page::part_rect(pw, 1))), "3", "region-clock");
    d.set_machine(aurora_gfx::provider::Machine { volume: Some((60, false)), keys: aurora_gfx::intl::layout::Chosen::parse("he,us,ch-fr").unwrap(), caps: true, ..Default::default() });
    show(d, Some(on(page::keyboard_rect(pw))), "", "region-keyboards");
    show(d, Some(on(page::keyboard_rect(pw))), "", "region-zones");
    for tag in ["ar", "de"] {
        let l = aurora_gfx::intl::find(tag).unwrap();
        d.locale = l;
        aurora_gfx::theme::set_locale(&l);
        show(d, Some(at(aurora_gfx::sysui::settings_tab(r.w, page::PAGE))), "", &format!("region-{tag}"));
        show(d, Some(on(page::keyboard_rect(pw))), "", &format!("region-keyboards-{tag}"));
    }
    d.handle(Event::Key(Key::NextKeyboard), s);
    d.render(); save(d.back(), "region-note");
    d.lock("boot", s);
    d.render(); save(d.back(), "region-lock");
}

/// The bar's menus, in English and in German, and the list of keys.
fn menus(d: &mut Desktop, s: &mut Session<RamDisk, Sim>) {
    d.ensure_open(aurora_gfx::App::Files, s);
    d.render();
    let mut show = |d: &mut Desktop, keys: &[Key], name: &str| {
        for &k in keys { d.handle(Event::Key(k), s); }
        d.render();
        save(d.back(), name);
    };
    show(d, &[Key::FocusMenus], "menu-file");
    show(d, &[Key::Right, Key::Right, Key::Right, Key::Down], "menu-go");
    show(d, &[Key::Right], "menu-window");
    d.set_own_keys("Super+Shift+Q lock;Super+E files;Super+T terminal");
    show(d, &[Key::Right, Key::Enter, Key::End, Key::PageUp, Key::Up, Key::Up], "menu-keys");
    let de = aurora_gfx::intl::LOCALES.iter().find(|l| l.tag.starts_with("de")).unwrap();
    aurora_gfx::theme::set_locale(de);
    d.set_theme(false); // (Everything is drawn again.)
    show(d, &[Key::Escape, Key::FocusMenus, Key::Right, Key::Right], "menu-german");
    show(d, &[Key::End, Key::Right, Key::Right, Key::Right, Key::Enter, Key::Down, Key::Enter], "menu-keys-german");
}

/// 0.9 scenes: sign-in screen, Files (light and dark), toast.
fn lumen(d: &mut Desktop, s: &mut Session<RamDisk, Sim>) {
    let key = |d: &mut Desktop, s: &mut Session<RamDisk, Sim>, k: Key| { d.handle(Event::Key(k), s); };
    let typ = |d: &mut Desktop, s: &mut Session<RamDisk, Sim>, t: &str| { for c in t.chars() { d.handle(Event::Key(Key::Char(c)), s); } };
    let flush = |d: &mut Desktop| { for l in d.trace.drain(..) { println!("  {l}"); } };
    let start = Instant::now();
    let now = |st: &Instant| st.elapsed().as_millis() as u64;
    d.lock("boot", s);
    let t = Instant::now(); d.render(); println!("lock frame {:?}", t.elapsed());
    save(d.back(), "lock");
    typ(d, s, "99");
    d.render(); save(d.back(), "lock-typing");
    key(d, s, Key::Enter); d.render(); d.tick(now(&start), s); d.render(); save(d.back(), "lock-wrong");
    flush(d);
    typ(d, s, "1111"); key(d, s, Key::Enter); d.render(); save(d.back(), "lock-checking");
    d.tick(now(&start), s); d.render(); save(d.back(), "signed-in");
    flush(d);
    // Files home, light.
    let r = d.wins.iter().find(|w| w.app == aurora_gfx::App::Files).unwrap().r;
    d.handle(Event::Pointer { x: (r.x + 300.0) as i32, y: (r.y + 150.0) as i32 }, s);
    d.handle(Event::Button(true), s); d.handle(Event::Button(false), s);
    d.render(); save(d.back(), "files-light");
    flush(d);
    d.set_theme(true); d.render(); save(d.back(), "files-dark");
    d.set_theme(false);
    d.navigate("/public", s); d.render(); save(d.back(), "files-public");
    d.navigate("/home", s); d.render(); save(d.back(), "files-home");
    d.navigate("/bin", s); d.render(); save(d.back(), "files-bin");
    d.notify("Untrusted program blocked", "evil is not signed by the AuroraOS build key", true);
    d.render(); save(d.back(), "toast");
    d.set_theme(true); d.navigate("/home/alice/Documents", s); d.render(); save(d.back(), "files-dark-docs");
    flush(d);
}

/// 1.0 layer: two FAT disks under /media in the Files sidebar (host check only).
fn disks(d: &mut Desktop, s: &mut Session<RamDisk, Sim>) {
    use vfs::{fat::Fat, Access, MemDisk, Volume};
    let mut a = Fat::mount(MemDisk(vfs::fat::floppy_image("AURORA-DATA", 0xD15C_0001)), false).unwrap();
    a.make_dir("/Photos").unwrap();
    a.write("/Holiday plan for Victoria Falls.md", b"# Plan\n", false).unwrap();
    a.write("/budget 2027.csv", b"a,b\n", false).unwrap();
    s.fs.mount(Box::new(a), "nvme0n1p1", false, Access::Everyone);
    let b = Fat::mount(MemDisk(vfs::fat::floppy_image("BACKUP", 0xD15C_0002)), true).unwrap();
    s.fs.mount(Box::new(b), "usb0", true, Access::Everyone);
    s.mounts_changed();
    d.navigate("/media/aurora-data", s);
    d.render();
    save(d.back(), "disks");
    for l in d.trace.drain(..) { println!("  {l}"); }
}

/// Settings > Backups as each state of them looks (layout check only: this preview has no backup service).
fn backups(d: &mut Desktop, s: &mut Session<RamDisk, Sim>) {
    use aurora_gfx::{backups::Snap, provider::{BackupDisk, Backups}, sysui, App};
    d.ensure_open(App::Settings, s);
    let press = |d: &mut Desktop, s: &mut Session<RamDisk, Sim>, r: aurora_gfx::desktop::Rect| {
        let b = d.control_place(App::Settings, r).unwrap();
        d.handle(Event::Pointer { x: (b.x + b.w * 0.5) as i32, y: (b.y + b.h * 0.5) as i32 }, s); d.handle(Event::Button(true), s); d.handle(Event::Button(false), s);
    };
    press(d, s, sysui::settings_tab(860.0, aurora_gfx::backups::PAGE));
    d.render(); save(d.back(), "backups-none");
    d.admin = true;
    let disk = |name: &str, fs: &str, free: &str, has| BackupDisk { at: name.to_lowercase(), name: name.into(), fs: fs.into(), free: free.into(), has };
    d.settings.backups.now.disks = vec![disk("Vault", "exFAT", "812 GiB", true), disk("Holiday pictures 2026", "ext4", "3.1 GiB", false)];
    d.settings.backups.disk = 1;
    for c in "correct horse".chars() { d.settings.backups.letter(false, c); }
    for c in "correct".chars() { d.settings.backups.letter(true, c); }
    d.handle(Event::Key(Key::Tab), s);
    d.handle(Event::Key(Key::Tab), s);
    d.render(); save(d.back(), "backups-new");
    d.settings.backups.forget();
    d.settings.backups.disk = 0;
    d.handle(Event::Key(Key::BackTab), s);
    d.render(); save(d.back(), "backups-has");
    (d.settings.backups.msg, d.settings.backups.msg_ok) = ("that disk already holds this machine's backups under another passphrase".into(), false);
    d.settings.backups.now.disks.extend(["One", "Two", "Three"].map(|n| disk(n, "FAT32", "7.9 MiB", false)));
    d.handle(Event::Key(Key::BackTab), s); d.handle(Event::Key(Key::Tab), s);
    d.render(); save(d.back(), "backups-wrong");
    d.settings.backups.now = Backups { on: true, disk: "Vault".into(), open: true, every: 60, last: "2026-12-30 05:10".into(), ..Backups::default() };
    d.settings.backups.snaps = (1..15).rev().map(|n| Snap { n, when: format!("2026-12-{:02} 05:10", n + 16), files: format!("{}", 1200 + n), size: format!("{} MiB", 300 + n) }).collect();
    (d.settings.backups.msg, d.settings.backups.msg_ok) = ("backup 2026-12-30 05:10: 1214 files (2 new, 1212 unchanged), 14 KiB written; 3 unreadable".into(), true);
    d.handle(Event::Key(Key::BackTab), s);
    d.render(); save(d.back(), "backups-on");
    d.settings.backups.now.trouble = "backup failed: the disk is full: there may be up to 3 GiB to store, and older backups do not take up as much".into();
    d.settings.backups.msg.clear();
    d.settings.backups.off = true;
    d.handle(Event::Key(Key::Down), s);
    d.render(); save(d.back(), "backups-trouble");
    press(d, s, sysui::settings_tab(860.0, 3));
    d.render(); save(d.back(), "backups-status");
}

/// Permissions page, Software and the prompt with made-up rows (layout check only).
fn perms(d: &mut Desktop, s: &mut Session<RamDisk, Sim>) {
    use aurora_gfx::provider::{PermGroup, PermRow, PkgRow, PromptReq, UpdateNote};
    d.ensure_open(aurora_gfx::App::Settings, s);
    let click = |d: &mut Desktop, s: &mut Session<RamDisk, Sim>, x: i32, y: i32| {
        d.handle(Event::Pointer { x, y }, s); d.handle(Event::Button(true), s); d.handle(Event::Button(false), s);
    };
    let b = d.control_place(aurora_gfx::App::Settings, aurora_gfx::sysui::settings_tab(860.0, 1)).unwrap();
    click(d, s, (b.x + b.w * 0.5) as i32, (b.y + b.h * 0.5) as i32);
    d.settings.perms.rows.push(PermRow { icon: String::new(), name: "appdemo".into(), title: "App Demo".into(), group: PermGroup::Installed, note: "Only you".into(), version: "1.0".into(), declared: 0b1011, user: 1, allow: 8, deny: 2, running: 1, locked: false });
    d.settings.perms.sel = d.settings.perms.rows.len() - 1;
    d.render(); save(d.back(), "perms-installed");
    d.settings.perms.sel = 0;
    d.render(); save(d.back(), "perms-builtin");
    d.ensure_open(aurora_gfx::App::Software, s);
    d.soft.rows.push(PkgRow { name: "appdemo".into(), title: "App Demo".into(), summary: "A small sample app that reads and writes its own notes.".into(), version: "1.0".into(), tool: false, perms: 0b1011, requires: vec![], installed: None, update: false, source: "/System/Library/Packages".into(), signer: "AuroraOS".into(), previous: String::new(), ..Default::default() });
    d.soft.rows.push(PkgRow { name: "hello-tool".into(), title: "Hello Tool".into(), summary: "Command-line greeter.".into(), version: "1.0".into(), tool: true, perms: 0, requires: vec!["appdemo".into()], installed: Some(("1.0".into(), true)), update: false, source: "/System/Library/Packages".into(), signer: "AuroraOS".into(), previous: String::new(), ..Default::default() });
    d.soft.rows.push(PkgRow { name: "viewer".into(), title: "Viewer".into(), summary: "Shows pictures and scans.".into(), version: "1.2".into(), tool: false, perms: 0b1, requires: vec![], installed: Some(("1.1".into(), false)), update: true, source: "/System/Library/Packages".into(), signer: "AuroraOS".into(), previous: "1.0".into(), ..Default::default() });
    d.render(); save(d.back(), "software-list");
    // Installed, updates waiting: the count on the tab, the versions and Update all.
    let at = d.wins.iter().find(|w| w.app == aurora_gfx::App::Software).map(|w| w.r).unwrap();
    click(d, s, (at.x + 16.0 + 106.0 + 49.0) as i32, (at.y + 46.0 + 18.0) as i32);
    click(d, s, (at.x + at.w - 16.0 - 52.0) as i32, (at.y + 46.0 + 18.0) as i32);
    d.render(); save(d.back(), "software-updates");
    for c in "pict".chars() { d.handle(Event::Key(Key::Char(c)), s); }
    d.render(); save(d.back(), "software-search");
    d.handle(Event::Key(Key::Escape), s);
    // An update server: what it says of itself under the list, a program that is only there, and one on its way.
    d.soft.server = Some(UpdateNote { server: "updates.example.org".into(), state: "asked 12 min ago".into(), trouble: false, auto: "programs".into() });
    d.soft.query.clear(); d.soft.look = u64::MAX; d.set_theme(false);
    d.render(); save(d.back(), "software-server");
    // An administrator also chooses what is installed by itself.
    d.admin = true; d.set_theme(false); d.render(); save(d.back(), "software-server-admin");
    d.admin = false;
    d.soft.server = Some(UpdateNote { state: "the server did not answer in time; it is asked again in a while".into(), trouble: true, ..d.soft.server.clone().unwrap() });
    d.soft.rows.push(PkgRow { name: "paint".into(), title: "Paint".into(), summary: "Draws and colours pictures.".into(), version: "2.0".into(), source: "updates.example.org".into(), away: 1_700_000, ..Default::default() });
    d.soft.rows.push(PkgRow { name: "tunes".into(), title: "Tunes".into(), summary: "Plays music.".into(), version: "1.4".into(), source: "updates.example.org".into(), away: 900_000, coming: true, ..Default::default() });
    d.set_theme(false); d.render(); save(d.back(), "software-server-trouble");
    d.soft.tab = 0; d.set_theme(false); d.render(); save(d.back(), "software-server-browse");
    d.soft.sel = Some("paint".into()); d.set_theme(false); d.render(); save(d.back(), "software-server-sheet");
    // The system itself: a newer version, and after "Update".
    let system = PkgRow { name: "system".into(), title: "AuroraOS".into(), summary: "Version 0.9.1 is ready. An administrator can install it.".into(), version: "0.9.1".into(), base: true, installed: Some(("0.9.0".into(), true)), update: true, source: "updates.example.org".into(), signer: "AuroraOS".into(), ..Default::default() };
    d.soft.rows.insert(0, system.clone());
    d.soft.sel = None; d.soft.tab = 1; d.set_theme(false); d.render(); save(d.back(), "software-system");
    d.soft.sel = Some("system".into()); d.set_theme(true); d.render(); save(d.back(), "software-system-sheet");
    d.soft.rows[0] = PkgRow { summary: "Version 0.9.1 starts at the next restart.".into(), update: false, waits: true, previous: "0.9.0".into(), ..system };
    d.set_theme(false); d.render(); save(d.back(), "software-system-restart");
    d.soft.sel = None; d.set_theme(false); d.render(); save(d.back(), "software-system-waits");
    d.soft.rows.remove(0);
    d.soft.sel = None; d.soft.server = None; d.soft.rows.truncate(3); d.soft.tab = 1;
    d.handle(Event::Key(Key::Escape), s);
    d.soft.sel = Some("appdemo".into()); d.set_theme(false);
    d.render(); save(d.back(), "software-sheet");
    // An installed app that keeps the version an update replaced offers to go back to it.
    d.soft.sel = Some("viewer".into()); d.set_theme(false);
    d.render(); save(d.back(), "software-rollback");
    d.soft.sel = None;
    d.prompt = Some((PromptReq { app: "appdemo".into(), perm: 2, what: "change your files".into() }, 0));
    d.render(); save(d.back(), "prompt");
}

fn look(d: &mut Desktop, s: &mut Session<RamDisk, Sim>) {
    let click = |d: &mut Desktop, s: &mut Session<RamDisk, Sim>, x: i32, y: i32| {
        d.handle(Event::Pointer { x, y }, s); d.handle(Event::Button(true), s); d.handle(Event::Button(false), s);
    };
    d.ensure_open(aurora_gfx::App::Settings, s);
    let r = d.wins.iter().find(|w| w.app == aurora_gfx::App::Settings).unwrap().r;
    let tab = aurora_gfx::sysui::settings_tab(r.w, 2);
    click(d, s, (r.x + tab.x + 20.0) as i32, (r.y + tab.y + 10.0) as i32);
    d.render(); save(d.back(), "look-borealis");
    for (i, name) in ["bloom", "dusk"].iter().enumerate() {
        d.set_look(i + 1, Some(i * 4));
        d.render(); save(d.back(), &format!("look-{name}"));
    }
    d.set_look(1, None); d.set_theme(true);
    d.render(); save(d.back(), "look-bloom-dark");
}

/// Presents only the damage the desktop reports into a simulated screen, as the kernel does, and checks after
/// every step that the screen shows exactly the desktop's picture. Exit code 1 on any difference.
/// Extended display (docs/GRAPHICS.md): a 1024x768 output right of the primary one. The pointer and a dragged
/// window cross the edge, the sign-in screen leaves the extended output dark, and taking the output away brings
/// the window back. Each frame is checked against a full composition. Exit status 1 on a failed check.
fn extend(d: &mut Desktop, s: &mut Session<RamDisk, Sim>) -> i32 {
    let mut bad = 0;
    let mut check = |ok: bool, what: &str| { println!("{} {what}", if ok { "ok  " } else { "FAIL" }); if !ok { bad += 1; } };
    // A frame that differs from a full composition, or changes pixels outside its damage.
    let misses = |d: &mut Desktop| d.trace.iter().filter(|l| l.contains("differ from a full composition") || l.contains("changed outside")).count();
    d.set_verify(true);
    d.render();
    d.set_extended(1024, 768, Side::Right);
    d.render();
    check(d.back().w == 2304 && d.back().h == 800 && d.total_w() == 2304, "the picture spans both outputs (2304x800)");
    check(d.back().px[400 * 2304 + 1800] != 0, "the extended output shows the wallpaper");
    d.handle(Event::Pointer { x: 5000, y: 300 }, s);
    check(d.cursor.0 == 2303, "the pointer stops at the right edge of the extended output");
    let ti = d.wins.iter().position(|w| w.app == aurora_gfx::App::Terminal).unwrap();
    let r = d.wins[ti].r;
    let (gx, gy) = ((r.x + 200.0) as i32, (r.y + 14.0) as i32);
    d.handle(Event::Pointer { x: gx, y: gy }, s);
    d.handle(Event::Button(true), s);
    for k in 1..=10 { d.handle(Event::Pointer { x: gx + k * 110, y: gy }, s); }
    d.handle(Event::Button(false), s);
    d.render();
    let ti = d.wins.iter().position(|w| w.app == aurora_gfx::App::Terminal).unwrap();
    check(d.wins[ti].r.x >= 1100.0, &format!("the Terminal moved across the edge (x={})", d.wins[ti].r.x));
    save(d.back(), "extended");
    d.set_extended(0, 0, Side::Right);
    d.render();
    let ti = d.wins.iter().position(|w| w.app == aurora_gfx::App::Terminal).unwrap();
    check(d.back().w == 1280 && d.wins[ti].r.x + 80.0 <= 1280.0, "without the output the picture is 1280 wide and the Terminal is back");
    check(d.cursor.0 < 1280, "the pointer is back on the primary output");

    // The same output left of the primary one: desktop x from -1024 to 1280, the canvas unchanged in layout.
    d.set_extended(1024, 768, Side::Left);
    d.render();
    check(d.x_range() == (-1024, 1280) && d.back().w == 2304, "left of the primary: the pointer and windows reach x=-1024");
    d.handle(Event::Pointer { x: -5000, y: 300 }, s);
    check(d.cursor.0 == -1024, "the pointer stops at the left edge of the extended output");
    let before: Vec<u32> = d.back().px.clone();
    let ti = d.wins.iter().position(|w| w.app == aurora_gfx::App::Terminal).unwrap();
    let r = d.wins[ti].r;
    let (gx, gy) = ((r.x + 200.0) as i32, (r.y + 14.0) as i32);
    d.handle(Event::Pointer { x: gx, y: gy }, s);
    d.handle(Event::Button(true), s);
    // To x = -140: across the primary output's left edge.
    let dx = -140 - r.x as i32;
    for k in 1..=10 { d.handle(Event::Pointer { x: gx + dx * k / 10, y: gy }, s); }
    d.handle(Event::Button(false), s);
    d.render();
    let ti = d.wins.iter().position(|w| w.app == aurora_gfx::App::Terminal).unwrap();
    let r = d.wins[ti].r;
    check(r.x < 0.0 && r.x + r.w > 0.0, &format!("the Terminal straddles the edge (x={}..{})", r.x, r.x + r.w));
    // Its left part is drawn at the right end of the canvas (the extended output's right edge), its right
    // part on the primary output; the rest of the extended output still shows the wallpaper.
    let y = (r.y + r.h / 2.0) as usize;
    let body = d.wins[ti].body().unwrap();
    // Desktop x -20 is canvas x 2284 (the extended output's right edge); desktop x 20 is canvas x 20.
    let at = |cx: usize, dx: i32| d.back().px[y * 2304 + cx] == body.px[(y - r.y as usize) * body.w + (dx - r.x as i32) as usize];
    check(at(2284, -20) && at(20, 20), "both parts of the window are drawn, each on its output");
    check(d.back().px[y * 2304 + 1290] == before[y * 2304 + 1290], "the extended output's far side keeps its wallpaper");
    save(d.back(), "extended-left");
    // Switching sides keeps a window on the extended output there.
    d.handle(Event::Pointer { x: (r.x + 200.0) as i32, y: gy }, s);
    d.handle(Event::Button(true), s);
    for k in 1..=10 { d.handle(Event::Pointer { x: (r.x + 200.0) as i32 - k * 60, y: gy }, s); }
    d.handle(Event::Button(false), s);
    let ti = d.wins.iter().position(|w| w.app == aurora_gfx::App::Terminal).unwrap();
    let left_x = d.wins[ti].r.x;
    d.set_extended(1024, 768, Side::Right);
    d.render();
    let ti = d.wins.iter().position(|w| w.app == aurora_gfx::App::Terminal).unwrap();
    check(left_x + d.wins[ti].r.w / 2.0 < 0.0 && d.wins[ti].r.x == left_x + 2304.0, &format!("moved to the right side, the window stays on the extended output (x {} -> {})", left_x, d.wins[ti].r.x));
    d.set_extended(0, 0, Side::Right);
    d.render();
    let ti = d.wins.iter().position(|w| w.app == aurora_gfx::App::Terminal).unwrap();
    check(d.wins[ti].r.x >= 0.0 && d.wins[ti].r.x + 80.0 <= 1280.0, "taking the output away brings it back");

    // Above the primary output: desktop y from -768; the canvas keeps the output right of the primary one.
    d.set_extended(1024, 768, Side::Above);
    d.render();
    check(d.bounds() == (0, -768, 1280, 800), &format!("above the primary: the desktop reaches y=-768 ({:?})", d.bounds()));
    d.handle(Event::Pointer { x: 500, y: -5000 }, s);
    check(d.cursor == (500, -768), &format!("the pointer stops at the top edge of the output above ({:?})", d.cursor));
    d.handle(Event::Pointer { x: 1200, y: -300 }, s);
    check(d.cursor == (1023, -300), &format!("beside the output above, the pointer stays on it ({:?})", d.cursor));
    let ti = d.wins.iter().position(|w| w.app == aurora_gfx::App::Terminal).unwrap();
    let r = d.wins[ti].r;
    let (gx, gy) = ((r.x + 200.0) as i32, (r.y + 14.0) as i32);
    d.handle(Event::Pointer { x: gx, y: gy }, s);
    d.handle(Event::Button(true), s);
    // To 100,-200: across the primary output's top edge.
    let (dx, dy) = (100 - r.x as i32, -200 - r.y as i32);
    for k in 1..=10 { d.handle(Event::Pointer { x: gx + dx * k / 10, y: gy + dy * k / 10 }, s); }
    d.handle(Event::Button(false), s);
    d.render();
    let ti = d.wins.iter().position(|w| w.app == aurora_gfx::App::Terminal).unwrap();
    let r = d.wins[ti].r;
    check(r.y < 0.0 && r.y + r.h > 0.0, &format!("the Terminal lies across the top edge (y={}..{})", r.y, r.y + r.h));
    {
        let body = d.wins[ti].body().unwrap();
        let x = (r.x + 300.0) as usize;
        // Desktop y -20 is canvas y 748 on the extended output (canvas x + 1280); desktop y 60 is itself.
        let at = |cx: usize, cy: usize, ty: i32| d.back().px[cy * 2304 + cx] == body.px[(ty - r.y as i32) as usize * body.w + 300];
        check(at(x + 1280, 748, -20) && at(x, 60, 60), "both parts of the window are drawn, each on its output");
    }
    save(d.back(), "extended-above");
    // Below: the window on the extended output moves with it.
    let above_y = r.y;
    d.handle(Event::Pointer { x: (r.x + 200.0) as i32, y: (r.y + 14.0) as i32 }, s);
    d.handle(Event::Button(true), s);
    for k in 1..=10 { d.handle(Event::Pointer { x: (r.x + 200.0) as i32, y: (r.y + 14.0) as i32 - k * 40 }, s); }
    d.handle(Event::Button(false), s);
    let ti = d.wins.iter().position(|w| w.app == aurora_gfx::App::Terminal).unwrap();
    let up_y = d.wins[ti].r.y;
    d.set_extended(1024, 768, Side::Below);
    d.render();
    let ti = d.wins.iter().position(|w| w.app == aurora_gfx::App::Terminal).unwrap();
    let r = d.wins[ti].r;
    check(up_y < above_y && r.y == up_y + 1568.0, &format!("moved below, the window stays on the extended output (y {} -> {})", up_y, r.y));
    {
        let body = d.wins[ti].body().unwrap();
        let (x, y) = ((r.x + 300.0) as usize, (r.y + 100.0) as usize);
        check(d.back().px[(y - 800) * 2304 + x + 1280] == body.px[100 * body.w + 300], "below the primary, the window is drawn on the extended output");
    }
    d.handle(Event::Pointer { x: 500, y: 5000 }, s);
    check(d.cursor == (500, 1567), &format!("the pointer stops at the bottom edge of the output below ({:?})", d.cursor));
    save(d.back(), "extended-below");
    d.set_extended(0, 0, Side::Right);
    d.render();
    let ti = d.wins.iter().position(|w| w.app == aurora_gfx::App::Terminal).unwrap();
    let r = d.wins[ti].r;
    check(r.y >= 0.0 && r.y + 60.0 <= 800.0, &format!("taking it away brings the window back (y={})", r.y));
    // Three extended outputs: one left of the primary, one above it, one right of the one above.
    {
        use aurora_gfx::desktop::Out;
        let outs = [Out { w: 1024, h: 768, side: Side::Left, of: 0, id: 0, along: 0 }, Out { w: 800, h: 600, side: Side::Above, of: 0, id: 0, along: 0 }, Out { w: 640, h: 480, side: Side::Right, of: 2, id: 0, along: 0 }];
        check(d.set_outputs(&outs).is_ok(), "three extended outputs are accepted");
        d.render();
        check(d.back().w == 1280 + 1024 + 800 + 640, &format!("the canvas holds all four outputs side by side ({})", d.back().w));
        check(d.bounds() == (-1024, -600, 1440, 800), &format!("the desktop spans them all ({:?})", d.bounds()));
        d.handle(Event::Pointer { x: 1400, y: -300 }, s);
        check(d.cursor == (1400, -300), &format!("the pointer reaches the third output ({:?})", d.cursor));
        d.handle(Event::Pointer { x: -500, y: -300 }, s);
        check(d.cursor.0 >= -1024 && (d.cursor.1 >= 0 || d.cursor.0 >= 0), &format!("the pointer stays off the gap above the left output ({:?})", d.cursor));
        save(d.back(), "extended-three");
        let bad_outs = [Out { w: 1024, h: 768, side: Side::Left, of: 0, id: 0, along: 0 }, Out { w: 800, h: 600, side: Side::Left, of: 0, id: 0, along: 0 }];
        check(d.set_outputs(&bad_outs).is_err() && d.outputs().len() == 3, "an output that would overlap another is refused, and nothing changes");
        check(d.set_outputs(&[Out { w: 800, h: 600, side: Side::Right, of: 2, id: 0, along: 0 }]).is_err(), "an output beside a later one is refused");
        // Moved along the edge it touches.
        let slid = |side, along| Out { w: 800, h: 600, side, of: 0, id: 0, along };
        d.set_outputs(&[slid(Side::Right, 300), slid(Side::Above, -200)]).unwrap();
        d.render();
        check(d.bounds() == (-200, -600, 2080, 900), &format!("outputs stand part-way along an edge ({:?})", d.bounds()));
        d.handle(Event::Pointer { x: 1270, y: 100 }, s);
        d.handle(Event::Pointer { x: 1500, y: 100 }, s);
        check(d.cursor.0 < 1280 || d.cursor.1 >= 300, &format!("the pointer stays off the gap above it ({:?})", d.cursor));
        d.handle(Event::Pointer { x: 1500, y: 850 }, s);
        check(d.cursor == (1500, 850), &format!("the pointer reaches its lower end, below the primary's ({:?})", d.cursor));
        let ti = d.wins.iter().position(|w| w.app == aurora_gfx::App::Terminal).unwrap();
        d.wins[ti].r.x = 1000.0; d.wins[ti].r.y = 350.0;
        d.comp.recompose_all();
        d.render();
        save(d.back(), "extended-along");
        d.set_outputs(&[slid(Side::Right, 5000)]).unwrap();
        check(d.bounds().3 == 800 - 64 + 600, &format!("an output moved too far still touches ({:?})", d.bounds()));
        // Named outputs: a window on output B (right of A, which is above the primary) goes with B when A goes.
        let a = Out { w: 1024, h: 768, side: Side::Above, of: 0, id: 1, along: 0 };
        let b = Out { w: 800, h: 600, side: Side::Right, of: 1, id: 2, along: 0 };
        d.set_outputs(&[a, b]).unwrap();
        let ti = d.wins.iter().position(|w| w.app == aurora_gfx::App::Terminal).unwrap();
        d.wins[ti].r.x = 1150.0; d.wins[ti].r.y = -600.0;
        d.set_outputs(&[Out { side: Side::Right, of: 0, ..b }]).unwrap();
        let r = d.wins[ti].r;
        check((r.x, r.y) == (1406.0, 168.0), &format!("a window on an output that moves goes with it, by name ({},{})", r.x, r.y));
        d.set_outputs(&[]).unwrap();
        d.render();
        check(d.back().w == 1280 && d.wins.iter().all(|w| w.r.x + 80.0 <= 1280.0 && w.r.x + w.r.w >= 80.0), "taking them away brings every window back");
    }
    // Locked, with the output on either side: the sign-in screen is on the primary output, the other is dark.
    for side in [Side::Right, Side::Left, Side::Above, Side::Below] {
        let left = side == Side::Left;
        d.set_extended(1024, 768, side);
        d.handle(Event::Pointer { x: 640, y: 400 }, s);
        d.lock("preview", s);
        d.render();
        // Every pixel but the pointer's.
        let (cx, cy) = (d.cursor.0 as usize, d.cursor.1 as usize);
        let dark = (0..800usize).step_by(7).all(|y| (1280..2304usize).step_by(13)
            .all(|x| (x + 4 >= cx && x < cx + 40 && y + 4 >= cy && y < cy + 40) || d.back().px[y * 2304 + x] == 0x0010_1018));
        check(dark, &format!("while locked, the extended output is dark ({side:?})"));
        if side == Side::Right || left { save(d.back(), if left { "extended-locked-left" } else { "extended-locked" }); }
    }
    let m = misses(d);
    check(m == 0, &format!("every frame matches a full composition and its damage ({m} misses)"));
    for l in d.trace.drain(..) { if l.contains("extended") || l.contains("differ") || l.contains("outside") { println!("  {l}"); } }
    if bad == 0 { println!("extend: all checks passed"); 0 } else { 1 }
}

/// Files with folders in a list, in several orders and widths, and a path with no room for all of it.
fn list(d: &mut Desktop, s: &mut Session<RamDisk, Sim>) {
    use aurora_gfx::{filelist, App};
    let press = |d: &mut Desktop, s: &mut Session<RamDisk, Sim>, x: f32, y: f32| { for down in [true, false] { d.handle(Event::Pointer { x: x as i32, y: y as i32 }, s); d.handle(Event::Button(down), s); } };
    let show = |d: &mut Desktop, name: &str| { d.render(); save(d.back(), name); };
    for l in ["put notes.txt a longer text than the others have", "nest Work", "nest Work/A project with a long name", "nest Work/A project with a long name/Second quarter", "nest Work/A project with a long name/Second quarter/Reports"] { s.exec(l); }
    d.navigate("/home/alice", s);
    let r = |d: &Desktop| d.wins.iter().find(|w| w.app == App::Files).unwrap().r;
    show(d, "list-cards");
    let (w, b) = (r(d), filelist::view_buttons(r(d).w).unwrap()[1]);
    press(d, s, w.x + b.x + 12.0, w.y + b.y + 12.0);
    show(d, "list");
    d.handle(Event::Key(Key::Down), s);
    d.handle(Event::Key(Key::Down), s);
    press(d, s, w.x + w.w - 50.0, w.y + 62.0);
    show(d, "list-size");
    d.navigate("/home/alice/Work/A project with a long name/Second quarter/Reports", s);
    show(d, "list-deep");
    d.navigate("/", s);
    show(d, "list-root");
    d.handle(Event::Key(Key::MaximizeWindow), s);
    for _ in 0..60 { d.tick(20_000, s); d.render(); }
    show(d, "list-wide");
}

/// Everything in a folder as cards, with small pictures.
/// Every window of the system, behind another; then the same screen with another one in front.
fn front(d: &mut Desktop, s: &mut Session<RamDisk, Sim>) {
    use aurora_gfx::App;
    for (app, x, y) in [(App::Settings, 20.0, 44.0), (App::Software, 330.0, 100.0), (App::TaskManager, 420.0, 240.0), (App::Player, 40.0, 420.0), (App::Files, 480.0, 330.0)] {
        d.ensure_open(app, s);
        if let Some(w) = d.wins.iter_mut().find(|w| w.app == app) { (w.r.x, w.r.y) = (x, y); }
        d.render();
    }
    d.ensure_open(App::Terminal, s);
    d.render();
    save(d.back(), "front");
    d.ensure_open(App::Software, s);
    d.render();
    save(d.back(), "front-software");
}

fn cards(d: &mut Desktop, s: &mut Session<RamDisk, Sim>) {
    use aurora_gfx::{desktop::previews, App};
    for l in ["become alice 1111", "nest Trip", "nest Photos", "put Trip/plan.txt we leave on friday"] { s.exec(l); }
    let names = ["Harbour in the evening.png", "beach.jpg", "Clouds.jpg", "tall tower.png", "icon.png", "budget.csv", "a letter.md", "song.mp3", "film.mp4", "broken.jpg", "hello.rs", "report.pdf"];
    for (i, name) in names.into_iter().enumerate() { s.fs.write_file(&s.cred(), &format!("{}/{name}", s.me.home), &vec![b'x'; 900 * (i * i + 1)], false).unwrap(); }
    d.navigate("/home/alice", s);
    d.ensure_open(App::Files, s);
    d.shell_effects(vec![aurora_gfx::provider::Effect::Look("files".into(), "name cards".into())], s);
    let (w, h) = (d.back().scale().px(previews::SIZE.0), d.back().scale().px(previews::SIZE.1));
    d.tick(10_000, s);
    // (The pictures come as they do from the kernel, in the order of their names.)
    let sizes = [(w, w * 2 / 3), (0, 0), (w, h), (w, w / 2), (16, 16), (h / 2, h)];
    for (k, (w, h)) in sizes.into_iter().enumerate() {
        let sky = [0xF2_A6_5E, 0, 0x6C_B4_EE, 0x3A_5A_9C, 0xE0_4F_6A, 0xD8_E4_F0][k];
        let px: Vec<u32> = (0..w * h).map(|i| { let (x, y) = (i % w, i / w); if y * 3 > h * 2 { 0x20_40_60 + (y * 60 / h) as u32 * 0x01_01_01 } else if x.abs_diff(w * 2 / 3).pow(2) + y.abs_diff(h / 3).pow(2) < (h / 9).pow(2) { 0xFF_F4_D0 } else { sky } }).collect();
        d.previewed(if w == 0 { Err("it is damaged".into()) } else { Ok((&px, w, h)) }, s);
    }
    d.files.sel = d.files.items.iter().position(|i| i.name == "Clouds.jpg");
    let show = |d: &mut Desktop, name: &str| { d.render(); save(d.back(), name); };
    show(d, "cards");
    d.handle(Event::Key(Key::MaximizeWindow), s);
    for _ in 0..60 { d.tick(20_000, s); d.render(); }
    show(d, "cards-wide");
}

/// A quick look at one of everything.
fn glance(d: &mut Desktop, s: &mut Session<RamDisk, Sim>) {
    let letter = "# Trip to the coast\nDear Ada,\n\nall is well here, and the weather has been kind to us so far. We leave on Friday, and until then there is some packing to do:\n- tent and sleeping bags\n- the good lamp\n- something to read, for the evenings are long\n\nשלום לכולם, אנחנו בדרך.\n\nWrite when you can.\n".repeat(4);
    let code = "// Says hello.\nfn main() {\n\tlet names = [\"Ada\", \"Grace\"];\n\tfor n in names {\n\t\tprintln!(\"Hello, {n}!\");\n\t}\n}\n".repeat(6);
    for l in ["become alice 1111", "nest Trip", "nest Trip/Photos", "put Trip/plan.txt we leave on friday"] { s.exec(l); }
    for (name, data) in [("a letter.md", letter.as_bytes()), ("hello.rs", code.as_bytes()), ("data.bin", &[0u8, 1, 2, 3]), ("Harbour in the evening.png", b"\0"), ("broken.jpg", b"\0"), ("song.mp3", b"\0")] {
        s.fs.write_file(&s.cred(), &format!("{}/{name}", s.me.home), data, false).unwrap();
    }
    d.navigate("/home/alice", s);
    d.ensure_open(aurora_gfx::App::Files, s);
    let show = |d: &mut Desktop, name: &str| { d.render(); save(d.back(), name); };
    d.files.sel = None;
    let find = |d: &mut Desktop, n: &str| d.files.sel = Some(d.files.items.iter().position(|i| i.name == n).unwrap());
    let (w, h) = (d.back().scale().px(728), d.back().scale().px(450));
    for (n, name) in [("a letter.md", "glance-text"), ("hello.rs", "glance-code"), ("data.bin", "glance-file"), ("Trip", "glance-folder"), ("song.mp3", "glance-sound"), ("broken.jpg", "glance-broken"), ("Harbour in the evening.png", "glance-picture")] {
        find(d, n);
        d.handle(Event::Key(Key::Char(' ')), s);
        if n == "broken.jpg" { d.glanced(Err("the file is damaged".into()), (0, 0)); }
        if n.ends_with(".png") {
            let (pw, ph) = (w * 9 / 10, h);
            let px: Vec<u32> = (0..pw * ph).map(|i| { let (x, y) = (i % pw, i / pw); let sea = y * 5 > ph * 3; let t = (y * 255 / ph) as u32; if sea { 0x10_2040 + (t / 4) * 0x01_0101 + if (x * 7 + y * 13) % 97 < 3 { 0x40_3010 } else { 0 } } else { (t << 16 | (t / 2 + 40) << 8 | 90) & 0xFF_FFFF } }).collect();
            d.glanced(Ok((&px, pw, ph)), (4032, 2268));
        }
        show(d, name);
        d.handle(Event::Key(Key::Escape), s);
    }
}

/// The wheel, scroll bars and keys in every window that holds more than it shows. Nonzero if something fails.
fn scroll(d: &mut Desktop, s: &mut Session<RamDisk, Sim>) -> i32 {
    use aurora_gfx::App;
    let mut bad = 0;
    let mut check = |ok: bool, what: &str| { println!("{} {what}", if ok { "ok  " } else { "FAIL" }); if !ok { bad += 1; } };
    let rect = |d: &Desktop, a: App| d.wins.iter().find(|w| w.app == a).unwrap().r;
    let to = |d: &mut Desktop, s: &mut Session<RamDisk, Sim>, x: f32, y: f32| { d.handle(Event::Pointer { x: x as i32, y: y as i32 }, s); };
    let press = |d: &mut Desktop, s: &mut Session<RamDisk, Sim>, down: bool| { d.handle(Event::Button(down), s); };
    let key = |d: &mut Desktop, s: &mut Session<RamDisk, Sim>, k: Key| { d.handle(Event::Key(k), s); };
    let line = |d: &mut Desktop, s: &mut Session<RamDisk, Sim>, l: &str| { for c in l.chars() { d.handle(Event::Key(Key::Char(c)), s); } d.handle(Event::Key(Key::Enter), s); };
    d.set_verify(true);
    // Forty files and nine folders more in one folder.
    let r = rect(d, App::Terminal);
    to(d, s, r.x + 200.0, r.y + 200.0); press(d, s, true); press(d, s, false);
    for n in 0..40 { line(d, s, &format!("put /public/file{n:02}.txt text")); }
    for n in 0..9 { line(d, s, &format!("nest /public/folder{n}")); }
    d.navigate("/public", s);
    d.render();
    let f = rect(d, App::Files);
    let (all, geo) = (d.files.items.len(), |d: &Desktop| aurora_gfx::apps::files_layout(&d.files, f.w, f.h, d.files.scroll));
    let g = geo(d);
    check(all > 49 && g.slots.len() == all && g.height > 2.0 * g.view, &format!("every one of the {all} items has a place, over {:.0} px of which {:.0} show", g.height, g.view));
    save(d.back(), "scroll-files-top");
    // The wheel, also while another window is in front; and no further than the ends.
    to(d, s, f.x + 400.0, f.y + 200.0);
    let redraw = d.handle(Event::Wheel(1), s);
    check(d.files.scroll == 64.0 && redraw == aurora_gfx::Redraw::Full, "one step of the wheel scrolls Files by two rows");
    d.render();
    d.handle(Event::Wheel(1000), s);
    let end = d.files.scroll;
    d.render();
    save(d.back(), "scroll-files-end");
    check(end == 64.0 + 100.0 * 64.0 || end == g.height - g.view, &format!("it stops at the end ({end:.0})"));
    check(d.handle(Event::Wheel(1), s) == aurora_gfx::Redraw::None, "at the end the wheel changes nothing");
    let g = geo(d);
    let last = g.slots[all - 1];
    check(last.y + last.h <= 46.0 + g.view, "the last file shows whole");
    // A click on what is seen there selects it; the header above the content does not hit what is scrolled under it.
    to(d, s, f.x + last.x + 40.0, f.y + last.y + 10.0); press(d, s, true); press(d, s, false);
    check(d.files.sel == Some(last.item), "a click selects the file under the pointer");
    check(g.slots.iter().any(|sl| sl.y < 0.0) && g.at(400.0, 20.0).is_none() && g.at(400.0, f.h - 10.0).is_none(), "nothing is hit outside the content");
    // The keys keep the choice in view.
    for _ in 0..6 { key(d, s, Key::Up); }
    check(d.files.sel == Some(g.slots[all - 7].item) && d.files.scroll == end, "moving up within what shows does not scroll");
    key(d, s, Key::Home); d.render();
    check(d.files.scroll == 0.0, "Home shows the first folder and its heading");
    for _ in 0..30 { key(d, s, Key::Down); let g = geo(d); let i = g.slots.iter().position(|sl| Some(sl.item) == d.files.sel).unwrap(); let sl = g.slots[i]; if sl.y < 46.0 || sl.y + sl.h > 46.0 + g.view { check(false, &format!("the choice {i} is out of view")); } }
    d.render();
    key(d, s, Key::PageDown); check(d.files.scroll > geo(d).view, "Page Down turns a page");
    // The handle: taken, moved to the bottom beside the bar, let go.
    key(d, s, Key::Home);
    let h = aurora_gfx::apps::bar_handle(g.track(f.w), g.height, g.view, 0.0).unwrap();
    to(d, s, f.x + h.x + 2.0, f.y + h.y + 5.0); press(d, s, true);
    to(d, s, f.x + h.x - 60.0, f.y + 2000.0); d.render();
    check(d.files.scroll == g.height - g.view, "the handle scrolls to the end");
    press(d, s, false);
    to(d, s, f.x + h.x - 60.0, f.y + 60.0);
    check(d.files.scroll == g.height - g.view, "let go, it stays");
    to(d, s, f.x + h.x + 2.0, f.y + 60.0); press(d, s, true); press(d, s, false);
    check(d.files.scroll < g.height - g.view && d.files.scroll > 0.0, "a press beside the handle turns a page");
    d.render();
    // Another folder starts at its top.
    d.navigate("/", s);
    check(d.files.scroll == 0.0, "another folder starts at its top");

    // The Terminal: up to its very first row, however the lines are broken.
    let r = rect(d, App::Terminal);
    to(d, s, r.x + 60.0, r.y + 100.0); press(d, s, true); press(d, s, false);
    line(d, s, &format!("say {}", "x".repeat(900)));
    d.handle(Event::Wheel(-100), s); d.handle(Event::Wheel(-100), s);
    let (total, rows) = { let mut fonts = fonts(); aurora_gfx::apps::term_extent(&mut fonts, &d.term, r.w, r.h) };
    check(d.term.scroll == total - rows && total > d.term.lines.len(), &format!("the Terminal scrolls back over all {total} rows"));
    d.render();
    save(d.back(), "scroll-terminal");
    key(d, s, Key::Char('a')); check(d.term.scroll == 0, "typing goes back to the prompt");
    key(d, s, Key::Backspace);

    // A document: it ends with its last line at the bottom, not above an empty window.
    let long: String = (0..80).map(|n| format!("Line {n} of a longer document. ")).collect::<Vec<_>>().join("\n");
    s.fs.write_file(&aurafs::Cred::KERNEL, "/public/long.txt", long.as_bytes(), false).unwrap();
    d.open_file("/public/long.txt", s);
    d.render();
    let n = rect(d, App::Notes);
    key(d, s, Key::End);
    let end = d.notes.scroll;
    check(end > 40 && end < 79, &format!("End shows the last screenful (from line {end})"));
    to(d, s, n.x + 100.0, n.y + 200.0);
    check(d.handle(Event::Wheel(1), s) == aurora_gfx::Redraw::None && { d.handle(Event::Wheel(-1), s); d.notes.scroll == end - 3 }, "the wheel turns three lines, and none past the end");
    d.render();
    save(d.back(), "scroll-notes");
    // A program's window is told where and how far, in front or not; steps it has not taken yet are one event.
    d.surface_new(7, 200, 120, "Pad").expect("a surface");
    d.surface_commit(7);
    d.render();
    let c = rect(d, App::Client(0));
    to(d, s, c.x + 30.0, c.y + 46.0 + 20.0);
    d.surface_events.clear();
    d.handle(Event::Wheel(2), s); d.handle(Event::Wheel(-3), s);
    check(d.surface_events == [(7, aurora_gfx::sysabi::SURF_EV_SCROLL, 30 | 20 << 16, -1)], "a program's window gets the wheel");
    to(d, s, c.x + 30.0, c.y + 10.0); d.surface_events.clear(); d.handle(Event::Wheel(1), s);
    check(d.surface_events.is_empty(), "but not over its title");
    let wrong = d.trace.iter().filter(|l| l.contains("differ from a full composition") || l.contains("changed outside")).count();
    check(wrong == 0, "every frame shows what a full composition would");
    println!("{}", if bad == 0 { "scroll: all checks passed" } else { "scroll: FAILED" });
    bad
}

fn damage(d: &mut Desktop, s: &mut Session<RamDisk, Sim>) -> i32 {
    use aurora_gfx::Redraw;
    d.set_verify(true);
    d.render();
    let _ = d.take_damage();
    let (w, h) = (d.back().w, d.back().h);
    let mut screen = d.back().px.clone();
    let (mut frames, mut partial, mut copied, mut bad) = (0u64, 0u64, 0u64, 0u64);
    let mut step = |d: &mut Desktop, what: &str, r: Redraw| {
        let rects: Vec<(usize, usize, usize, usize)> = match r {
            Redraw::None => Vec::new(),
            Redraw::Cursor => vec![d.update_cursor()],
            Redraw::Full => {
                d.render();
                frames += 1;
                let v = d.take_damage();
                if !(v.len() == 1 && v[0].x0 == 0 && v[0].y0 == 0 && v[0].x1 as usize == w && v[0].y1 as usize == h) { partial += 1; }
                v.iter().map(|r| (r.x0 as usize, r.y0 as usize, r.x1 as usize, r.y1 as usize)).collect()
            }
        };
        for (x0, y0, x1, y1) in rects {
            for y in y0..y1.min(h) {
                screen[y * w + x0..y * w + x1.min(w)].copy_from_slice(&d.back().px[y * w + x0..y * w + x1.min(w)]);
                copied += (x1.min(w) - x0) as u64;
            }
        }
        let diff = screen.iter().zip(d.back().px.iter()).filter(|(a, b)| a != b).count();
        if diff > 0 { bad += 1; println!("FAIL after {what}: {diff} pixels on the screen differ from the picture"); screen.copy_from_slice(&d.back().px); }
        for l in d.trace.drain(..) { if l.starts_with("damage:") || l.starts_with("compose:") { println!("  {what}: {l}"); if l.contains("differ from a full") { bad += 1; } } }
    };
    let ev = |d: &mut Desktop, s: &mut Session<RamDisk, Sim>, e: Event| d.handle(e, s);
    for k in 0..5 { let r = d.print(&[format!("process output line {k}")]); step(d, "print", r); }
    for m in 31..34 { d.set_clock(format!("Sun 29 Nov  08:{m}")); step(d, "clock", Redraw::Full); }
    for (x, y) in [(200, 300), (210, 310), (700, 400), (701, 402)] { let r = ev(d, s, Event::Pointer { x, y }); step(d, "pointer", r); }
    let r = ev(d, s, Event::Pointer { x: 200, y: 300 }); step(d, "pointer", r);
    let r = ev(d, s, Event::Button(true)); step(d, "press", r);
    let r = ev(d, s, Event::Button(false)); step(d, "release", r);
    for c in "look".chars() { let r = ev(d, s, Event::Key(Key::Char(c))); step(d, "type", r); }
    let r = ev(d, s, Event::Key(Key::Enter)); step(d, "enter", r);
    d.set_clock("Sun 29 Nov  08:40".into());
    let r = d.print(&["output and a clock change in one frame".into()]); step(d, "print+clock", r);
    let r = ev(d, s, Event::Key(Key::ToggleFind)); step(d, "find", r);
    for c in "notes".chars() { let r = ev(d, s, Event::Key(Key::Char(c))); step(d, "find type", r); }
    d.set_clock("Sun 29 Nov  08:41".into()); step(d, "clock under find", Redraw::Full);
    let r = ev(d, s, Event::Key(Key::Escape)); step(d, "find close", r);
    // Drag the Files window by its header, then print while it overlaps Terminal.
    let r = ev(d, s, Event::Pointer { x: 900, y: 172 }); step(d, "pointer", r);
    let r = ev(d, s, Event::Button(true)); step(d, "press", r);
    for k in 1..=6 { let r = ev(d, s, Event::Pointer { x: 900 - k * 40, y: 172 + k * 10 }); step(d, "drag", r); }
    let r = ev(d, s, Event::Button(false)); step(d, "release", r);
    let r = d.print(&["output under an overlapping window".into()]); step(d, "print under", r);
    // GPU layers (GPU composition, stage 3): a dragged window is lifted onto a layer that the display driver blends
    // over the desktop. Moves then damage nothing, and the desktop plus the layer must look like the window
    // composed in (within 3 per channel: the layer's coverage comes from drawing over black and over white).
    let mut layer_bad = 0u64;
    d.layers_ok = true;
    let r = ev(d, s, Event::Pointer { x: 660, y: 232 }); step(d, "layer pointer", r);
    let r = ev(d, s, Event::Button(true)); step(d, "layer press", r);
    let r = ev(d, s, Event::Pointer { x: 650, y: 130 }); step(d, "layer lift", r);
    if d.layer().is_none() { layer_bad += 1; println!("FAIL: the dragged window was not lifted onto a GPU layer"); }
    let mut moves = 0;
    for k in 1..=5i32 {
        let r = ev(d, s, Event::Pointer { x: 650 - k * 30, y: 130 + k * 4 });
        if r != Redraw::Full { layer_bad += 1; println!("FAIL: a lifted move asked for {r:?}"); }
        d.render();
        let px: u32 = d.take_damage().iter().map(|r| (r.x1 - r.x0) * (r.y1 - r.y0)).sum();
        if px > 0 { layer_bad += 1; println!("FAIL: a lifted move damaged {px} pixels of the desktop"); }
        for l in d.trace.drain(..) { if l.contains("differ from a full") { layer_bad += 1; println!("FAIL: {l}"); } }
        moves += 1;
    }
    let shown = match d.layer() {
        Some(((_, lx, ly, lw, lh), lpx)) => {
            let mut v = d.back().px.clone();
            for j in 0..lh as i32 {
                for i in 0..lw as i32 {
                    let (x, y) = (lx + i, ly + j);
                    if x < 0 || y < 0 || x as usize >= w || y as usize >= h { continue; }
                    let p = lpx[(j * lw as i32 + i) as usize];
                    let a = p >> 24;
                    let b = v[y as usize * w + x as usize];
                    let mut o = 0;
                    for sh in [0, 8, 16] { o |= (((p >> sh) & 0xFF) + ((b >> sh) & 0xFF) * (255 - a) / 255).min(255) << sh; }
                    v[y as usize * w + x as usize] = o;
                }
            }
            v
        }
        None => { layer_bad += 1; println!("FAIL: the layer went away while the window was dragged"); d.back().px.clone() }
    };
    // The same moment without layers: the window composed into the desktop, the pointer drawn over it.
    // Let go, it is back in the desktop with the next frame, which letting go asks for.
    if ev(d, s, Event::Button(false)) != Redraw::Full { layer_bad += 1; println!("FAIL: letting a lifted window go asks for no frame"); }
    ev(d, s, Event::Button(true));
    d.layers_ok = false;
    step(d, "layer drop", Redraw::Full);
    if d.layer().is_some() { layer_bad += 1; println!("FAIL: the layer stayed after layers were turned off"); }
    let off: Vec<usize> = (0..w * h).filter(|&k| [0, 8, 16].iter().any(|sh| (((shown[k] >> sh) & 0xFF) as i32 - ((d.back().px[k] >> sh) & 0xFF) as i32).abs() > 3)).collect();
    if !off.is_empty() {
        layer_bad += 1;
        println!("FAIL: the desktop plus the GPU layer differs from the composed window in {} pixels, first at {},{}", off.len(), off[0] % w, off[0] / w);
    }
    println!("layers: a dragged window on a GPU layer: {moves} moves, no desktop damage; desktop plus layer matches the composed window ({} pixels off)", off.len());
    let r = ev(d, s, Event::Button(false)); step(d, "layer release", r);
    let mut surf_bad = 0u64;
    // A program's window (app surface): open, commit all, type into it, commit a small part, close.
    let (sw, sh) = (200usize, 120usize);
    let addr = d.surface_new(7, sw, sh, "Surface demo").expect("a surface");
    let px = unsafe { core::slice::from_raw_parts_mut(addr as *mut u32, sw * sh) };
    step(d, "surface open", Redraw::Full);
    for p in px.iter_mut() { *p = 0x2060C0; }
    let r = d.surface_commit(7); step(d, "surface commit", r);
    let r = ev(d, s, Event::Key(Key::Char('x'))); step(d, "surface key", r);
    let evs = core::mem::take(&mut d.surface_events);
    if evs != vec![(7, aurora_gfx::sysabi::SURF_EV_KEY, 'x' as i32, 0)] { surf_bad += 1; println!("FAIL: surface key gave {evs:?}"); }
    for y in 10..30 { for x in 10..30 { px[y * sw + x] = 0xFFFFFF; } }
    let r = d.surface_commit(7); step(d, "surface part", r);
    // A resize (ABI 1.21: a new generation): a new, cleared buffer; the window follows.
    let addr2 = d.surface_resize(7, 260, 90).expect("a resized surface");
    if addr2 == 0 { surf_bad += 1; println!("FAIL: resize gave no buffer"); }
    step(d, "surface resize", Redraw::Full);
    let px2 = unsafe { core::slice::from_raw_parts_mut(addr2 as *mut u32, 260 * 90) };
    for p in px2.iter_mut() { *p = 0x20C060; }
    let r = d.surface_commit(7); step(d, "surface commit resized", r);
    if d.surface_resize(7, 5000, 10).is_some() { surf_bad += 1; println!("FAIL: a 5000-pixel resize was taken"); }
    if d.surface_resize(99, 10, 10).is_some() { surf_bad += 1; println!("FAIL: a resize of no surface was taken"); }
    let r = ev(d, s, Event::Key(Key::CloseWindow)); step(d, "surface close", r);
    let evs = core::mem::take(&mut d.surface_events);
    if evs != vec![(7, aurora_gfx::sysabi::SURF_EV_CLOSED, 0, 0)] { surf_bad += 1; println!("FAIL: surface close gave {evs:?}"); }
    // Animation scheduling: a toast slides in, and the desktop asks for a frame every FRAME_MS while it moves,
    // then for nothing until it starts to slide out; with animations off it appears and goes at once.
    use aurora_gfx::desktop::{TOAST_SPRING_MS, FRAME_MS, NEVER};
    use aurora_gfx::lock::TOAST_MS;
    let mut sched_bad = 0u64;
    let mut check = |ok: bool, what: String| if !ok { sched_bad += 1; println!("FAIL: {what}"); };
    d.notify("Saved", "animation check", false);
    check(d.next_wake() == 0, format!("a new toast asks for a tick at once (asked {})", d.next_wake()));
    let mut t = 100_000u64;
    let r = d.tick(t, s); step(d, "toast in", r);
    let mut slide = 0;
    while d.next_wake() <= t + FRAME_MS && slide < 60 { t += FRAME_MS; let r = d.tick(t, s); step(d, "toast slide", r); slide += 1; }
    check((TOAST_SPRING_MS / FRAME_MS..=TOAST_SPRING_MS / FRAME_MS + 1).contains(&slide), format!("the toast slid in over {slide} frames"));
    let wake = d.next_wake();
    check(wake == 100_000 + TOAST_MS - TOAST_SPRING_MS, format!("after sliding in, the next tick is when it starts to go (asked {wake})"));
    t = wake;
    let mut out = 0;
    while d.toast.is_some() && out < 60 { let r = d.tick(t, s); step(d, "toast out", r); t += FRAME_MS; out += 1; }
    check(d.toast.is_none() && (TOAST_SPRING_MS / FRAME_MS..=TOAST_SPRING_MS / FRAME_MS + 2).contains(&out), format!("the toast slid out over {out} frames"));
    println!("animation: toast in over {slide} frames, out over {out}; next tick {}", if d.next_wake() == NEVER { String::from("none") } else { format!("at {}", d.next_wake()) });
    // Effects off, one by one: each frame is still checked against a full composition.
    d.set_effect("animations", false); step(d, "animations off", Redraw::Full);
    d.notify("Saved", "no animation", false);
    let r = d.tick(t, s); step(d, "toast shown", r);
    check(d.next_wake() == t + TOAST_MS, format!("without animations the next tick is when the toast goes (asked {})", d.next_wake()));
    let r = d.tick(t + TOAST_MS, s); step(d, "toast gone", r);
    check(d.toast.is_none(), String::from("the toast went at once"));
    let shadowed = d.back().px.clone();
    d.set_effect("shadows", false); step(d, "shadows off", Redraw::Full);
    let changed = shadowed.iter().zip(d.back().px.iter()).filter(|(a, b)| a != b).count();
    check(changed > 1000, format!("turning shadows off changed {changed} pixels"));
    d.set_effect("blur", false); step(d, "blur off", Redraw::Full);
    let r = ev(d, s, Event::Key(Key::ToggleFind)); step(d, "find flat", r);
    for c in "no".chars() { let r = ev(d, s, Event::Key(Key::Char(c))); step(d, "find flat type", r); }
    let r = ev(d, s, Event::Key(Key::Escape)); step(d, "find flat close", r);
    let r = d.print(&["output with effects off".into()]); step(d, "print flat", r);
    check(d.status().contains("fx=shadows:off,blur:off,animations:off"), format!("status shows the effects: {}", d.status()));
    d.set_effect("all", true); step(d, "effects on", Redraw::Full);
    let back = shadowed.iter().zip(d.back().px.iter()).filter(|(a, b)| a != b).count();
    println!("effects: shadows off changed {changed} pixels; all back on: {back} pixels differ from before");
    d.set_theme(true); step(d, "theme", Redraw::Full);
    let r = ev(d, s, Event::Key(Key::Lock)); step(d, "lock", r);
    d.set_clock("Sun 29 Nov  08:42".into()); step(d, "clock locked", Redraw::Full);
    let r = d.print(&["output while locked".into()]); step(d, "print locked", r);
    println!("damage: {frames} frames, {partial} with partial damage, {} kpixels copied (whole screen each time: {} kpixels), {} check misses, {bad} bad frames",
        copied / 1000, frames * (w * h) as u64 / 1000, d.comp.misses);
    println!("compose: {} kpixels composed in all", d.comp.composed_px / 1000);
    if bad > 0 || surf_bad > 0 || sched_bad > 0 || layer_bad > 0 || d.comp.misses > 0 { 1 } else { 0 }
}

/// The print sheet over Files: opened with Ctrl+P, moved, and a refusal (this host has no print service).
fn print_sheet(d: &mut Desktop, s: &mut Session<RamDisk, Sim>) {
    let file: String = (0..9).map(|i| format!("printer-{i}\tipp://printer-{i}.local/ipp/print\n")).collect();
    let key = |d: &mut Desktop, s: &mut Session<RamDisk, Sim>, k: Key| { d.handle(Event::Key(k), s); };
    d.ensure_open(aurora_gfx::App::Files, s);
    for k in [Key::End, Key::Ctrl('p')] { key(d, s, k); }
    d.render(); save(d.back(), "print-none");
    key(d, s, Key::Escape);
    s.fs.write_file(&aurafs::Cred::KERNEL, "/etc/aura/printers", file.as_bytes(), false).unwrap();
    for k in [Key::Ctrl('p'), Key::Down] { key(d, s, k); }
    d.render(); save(d.back(), "print-sheet");
    for k in [Key::Tab, Key::Up, Key::Tab, Key::Right, Key::Tab, Key::Right, Key::Tab, Key::Right, Key::Tab, Key::Char('2'), Key::Char('-'), Key::Char('4')] { key(d, s, k); }
    d.render(); save(d.back(), "print-options");
    key(d, s, Key::Enter);
    d.render(); save(d.back(), "print-refused");
    key(d, s, Key::Escape);
    d.render(); save(d.back(), "print-closed");
    // The page in Settings: with some printers, one that is encrypted chosen, dark, and with none.
    let file = "office\tipp://printer-1.local/ipp/print\nhall\tipp://hall.local/ipp/print\nsafe\tipps://safe.local/ipp/print\n";
    s.fs.write_file(&aurafs::Cred::KERNEL, "/etc/aura/printers", file.as_bytes(), false).unwrap();
    d.admin = true;
    d.ensure_open(aurora_gfx::App::Settings, s);
    for _ in 0..aurora_gfx::printers::PAGE { key(d, s, Key::SwitchTab(false)); }
    d.render(); save(d.back(), "printers");
    key(d, s, Key::End);
    d.set_theme(true);
    d.render(); save(d.back(), "printers-dark");
    d.admin = false;
    s.fs.write_file(&aurafs::Cred::KERNEL, "/etc/aura/printers", b"", false).unwrap();
    d.tick(60_000, s);
    d.render(); save(d.back(), "printers-none");
    for l in d.trace.drain(..) { println!("  {l}"); }
}
