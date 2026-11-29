//! Host preview: runs the real desktop, shell and AuraFS against a RAM disk,
//! drives it with scripted input and writes frames to target/preview/.
use aurafs::{AuraFs, RamDisk};
use aurora_gfx::{Desktop, Event, Fonts, Key};
use aush::{seed, Host, MemInfo, Session};
use std::io::Write;
use std::time::Instant;

struct Sim(Instant);
impl Host for Sim {
    fn uptime_ms(&self) -> u64 { self.0.elapsed().as_millis() as u64 }
    fn clock_text(&self) -> String { "Sunday 29 November 2026, 08:30 (UTC+2)".into() }
    fn mem(&self) -> MemInfo { MemInfo { heap_used: 31 << 20, heap_total: 64 << 20, phys: 953 << 20 } }
    fn sys(&self) -> Vec<(String, String)> {
        vec![("Kernel".into(), "AuroraOS 0.3.0 \"Corona\" (host preview)".into()), ("Display".into(), "1280x800".into())]
    }
    fn boot_log(&self) -> Vec<String> { vec!["[ ok ] host preview".into()] }
}

fn save(cv: &aurora_gfx::Canvas, name: &str) {
    let mut out = Vec::with_capacity(cv.w * cv.h * 3 + 32);
    write!(out, "P6\n{} {}\n255\n", cv.w, cv.h).unwrap();
    for p in &cv.px { out.extend_from_slice(&[(p >> 16) as u8, (p >> 8) as u8, *p as u8]); }
    let path = format!("target/preview/{name}.ppm");
    std::fs::write(&path, out).unwrap();
    println!("wrote {path}");
}

fn main() {
    let fonts = Fonts::new(
        include_bytes!("../../../assets/fonts/Inter-Regular-sub.ttf"),
        include_bytes!("../../../assets/fonts/Inter-SemiBold-sub.ttf"),
        include_bytes!("../../../assets/fonts/JetBrainsMono-Regular-sub.ttf"),
    );
    let mut fs = AuraFs::format(RamDisk::new(8192), "Aurora Disk", 1, 0xA0A0).unwrap();
    seed::populate(&mut fs).unwrap();
    let mut s = Session::new(fs, Sim(Instant::now()), "alice");
    let log = vec!["AuroraOS 0.3.0 \"Corona\" (host preview)".to_string(), "[ ok ] AuraFS mounted".to_string()];
    let mut d = Desktop::new(1280, 800, fonts, &mut s, log, "Sun 29 Nov  08:30".into());
    std::fs::create_dir_all("target/preview").unwrap();
    let t = Instant::now();
    d.render();
    println!("first frame {:?}", t.elapsed());
    save(&d.back, "desktop");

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
    save(&d.back, "terminal");
    for l in d.trace.drain(..) { println!("  {l}"); }

    // Drag the Files window by its header.
    d.handle(Event::Pointer { x: 900, y: 172 }, &mut s);
    d.handle(Event::Button(true), &mut s);
    for k in 1..=10 { d.handle(Event::Pointer { x: 900 - k * 12, y: 172 + k * 6 }, &mut s); }
    d.handle(Event::Button(false), &mut s);
    // Open Public from the shelf and Notes from Files.
    let (_, sy, _, items) = aurora_gfx::chrome::shelf_layout(1280.0, 800.0);
    let pub_x = items[5].1 as i32;
    click(&mut d, &mut s, pub_x, (sy + 30.0) as i32);
    let t = Instant::now();
    d.render();
    println!("wm frame {:?}", t.elapsed());
    save(&d.back, "windows");
    for l in d.trace.drain(..) { println!("  {l}"); }

    // Find as alice.
    d.handle(Event::Key(Key::ToggleFind), &mut s);
    for c in "report".chars() { d.handle(Event::Key(Key::Char(c)), &mut s); }
    d.render();
    save(&d.back, "find");
    d.handle(Event::Key(Key::Enter), &mut s);
    d.render();
    save(&d.back, "notes");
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
    save(&d.back, "resized");
    for l in d.trace.drain(..) { println!("  {l}"); }
    let t = Instant::now();
    for i in 0..20 { d.handle(Event::Pointer { x: 300 + i * 3, y: 300 }, &mut s); d.update_cursor(); }
    println!("20 cursor moves {:?}", t.elapsed());
}
