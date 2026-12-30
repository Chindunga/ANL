//! Pictures of the screen: what is in them, choosing an area with the pointer and with the keys, and where they go.
use aurora_gfx::compositor::Side;
use aurora_gfx::desktop::{Out, Shot, Way};
use aurora_gfx::provider::{Found, Item, PromptReq, Provider, Run};
use aurora_gfx::{App, Desktop, Event, Key};
mod common;

#[derive(Default)]
struct Sys { user: String, now: Vec<u8>, saved: Vec<Vec<u8>>, given_up: usize, full: bool, question: Option<PromptReq>, lists: usize }
impl Provider for Sys {
    fn user_name(&self) -> String { self.user.clone() }
    fn is_admin(&self) -> bool { false }
    fn home(&self) -> String { format!("/home/{}", self.user) }
    fn prompt(&self) -> String { "$".into() }
    fn list(&mut self, _: &str) -> Result<Vec<Item>, String> { self.lists += 1; Ok(Vec::new()) }
    fn read_text(&mut self, _: &str) -> Result<String, String> { Ok(String::new()) }
    fn is_dir(&mut self, _: &str) -> Option<bool> { None }
    fn search(&mut self, _: &str, _: usize) -> Vec<Found> { Vec::new() }
    fn run(&mut self, _: &str) -> Run { Run::default() }
    fn free_text(&mut self) -> String { String::new() }
    fn sphere_note(&mut self, _: &str) -> String { String::new() }
    fn about(&mut self) -> Vec<(String, String)> { Vec::new() }
    fn complete(&self, _: &str) -> Vec<String> { Vec::new() }
    fn pending_prompt(&mut self) -> Option<PromptReq> { self.question.clone() }
    fn picture_part(&mut self, at: u32, data: &[u8], last: bool) -> Result<String, String> {
        if at == 0 { if !self.now.is_empty() { self.given_up += 1; } self.now.clear(); }
        if self.full { return Err("the disk is full".into()); }
        assert_eq!(at as usize, self.now.len());
        self.now.extend_from_slice(data);
        if !last { return Ok(String::new()); }
        self.saved.push(std::mem::take(&mut self.now));
        Ok(format!("{}/Pictures/Screenshot {}.png", self.home(), self.saved.len()))
    }
}

/// Width, height, and the pixels as 0xAARRGGBB (opaque ones without the top byte).
fn png(b: &[u8]) -> (usize, usize, Vec<u32>) {
    let word = |at: usize| u32::from_be_bytes(b[at..at + 4].try_into().unwrap()) as usize;
    let (mut at, mut z, w, h, bpp) = (8, Vec::new(), word(16), word(20), if b[25] == 6 { 4 } else { 3 });
    while at < b.len() {
        if &b[at + 4..at + 8] == b"IDAT" { z.extend_from_slice(&b[at + 8..at + 8 + word(at)]); }
        at += 12 + word(at);
    }
    let raw = miniz_oxide::inflate::decompress_to_vec_zlib(&z).unwrap();
    let (mut above, mut px) = (vec![0u8; w * bpp], Vec::new());
    for r in raw.chunks(1 + w * bpp) {
        let mut now = r[1..].to_vec();
        for i in 0..now.len() { now[i] = now[i].wrapping_add(match r[0] { 1 if i >= bpp => now[i - bpp], 2 => above[i], _ => 0 }); }
        px.extend(now.chunks(bpp).map(|p| p.get(3).map_or(0, |a| (*a as u32) << 24) | (p[0] as u32) << 16 | (p[1] as u32) << 8 | p[2] as u32));
        above = now;
    }
    (w, h, px)
}

struct T { d: Desktop, p: Sys, now: u64 }
impl T {
    fn new() -> T {
        let mut t = T { d: common::desktop(), p: Sys { user: "alice".into(), ..Sys::default() }, now: 1_000 };
        while let Some(a) = t.d.focused() { t.d.close(a); }
        // The things of the one who is signed in here.
        t.d.resume(&mut t.p, 1_000, true);
        t.wait(20_000);
        t.d.set_verify(true);
        t
    }
    fn drawn(&mut self) {
        self.d.render();
        self.d.take_damage();
        let bad: Vec<&String> = self.d.trace.iter().filter(|t| t.contains("changed outside")).collect();
        assert!(bad.is_empty(), "{bad:?}");
    }
    fn ev(&mut self, e: Event) { self.d.handle(e, &mut self.p); self.drawn(); }
    fn key(&mut self, k: Key) { self.ev(Event::Key(k)); }
    fn at(&mut self, x: i32, y: i32) { self.ev(Event::Pointer { x, y }); }
    fn wait(&mut self, ms: u64) { for _ in 0..4 { self.now += ms / 4; self.d.tick(self.now, &mut self.p); self.drawn(); } }
    /// Until nothing is being written; how long it took in ticks.
    fn written(&mut self) -> usize {
        for n in 0..10_000 {
            if self.d.next_wake() > self.now { return n; }
            self.now += 1;
            self.d.tick(self.now, &mut self.p);
            self.drawn();
        }
        panic!("it is never done");
    }
    /// What is on the screen, without the pointer (which is put into a corner that is not looked at).
    fn screen(&mut self) -> Vec<u32> {
        self.at(1279, 799);
        self.d.render();
        assert_eq!(self.d.comp.misses, 0, "{:?}", self.d.trace);
        self.d.back().px.iter().map(|p| p & 0xFF_FFFF).collect()
    }
    fn part(px: &[u32], (x0, y0, x1, y1): (usize, usize, usize, usize)) -> Vec<u32> { (y0..y1).flat_map(|y| px[y * 1280 + x0..y * 1280 + x1].to_vec()).collect() }
    fn told(&self) -> (String, String) { self.d.a11y_tree().children.iter().rev().find(|n| n.name.starts_with("Screenshot")).map(|n| (n.name.clone(), n.value.clone())).unwrap_or_default() }
}

#[test]
fn the_whole_screen_and_nothing_but_it() {
    let mut t = T::new();
    t.d.ensure_open(App::Settings, &mut t.p);
    t.d.navigate("/System", &mut t.p);
    t.wait(2_000);
    let want = t.screen();
    // The pointer is in the middle of it, and not in the picture.
    t.at(640, 400);
    let lists = t.p.lists;
    t.key(Key::Shot(Shot::Screen));
    assert!(t.p.saved.is_empty(), "it is not all written at once");
    assert!(t.written() > 5);
    let (w, h, px) = png(&t.p.saved[0]);
    assert_eq!((w, h), (1280, 800));
    let wrong = px.iter().zip(&want).enumerate().filter(|(i, (a, b))| a != b && !(i % 1280 > 1240 && i / 1280 > 760)).count();
    assert_eq!(wrong, 0);
    assert_eq!(t.told(), ("Screenshot".into(), "Pictures  \u{b7}  Screenshot 1.png".into()));
    assert_eq!(t.p.lists, lists, "Files shows another folder");
    // What it says is not in the next one. Two after another are both there.
    t.key(Key::Shot(Shot::Screen));
    t.key(Key::Shot(Shot::Screen));
    t.written();
    assert_eq!(t.p.saved.len(), 3);
    for s in &t.p.saved[1..] { assert!(png(s).2[..1280 * 700] == want[..1280 * 700]); }
    // Files shows it when it is there.
    t.d.navigate("/home/alice/Pictures", &mut t.p);
    let lists = t.p.lists;
    t.key(Key::Shot(Shot::Screen));
    t.written();
    assert!(t.p.lists > lists);
}

#[test]
fn the_window_in_front() {
    let mut t = T::new();
    t.d.ensure_open(App::Notes, &mut t.p);
    t.d.ensure_open(App::Settings, &mut t.p);
    t.wait(2_000);
    let r = t.d.wins.last().unwrap().r;
    let (x, y, w, h) = (r.x as usize, r.y as usize, r.w as usize, r.h as usize);
    let want = T::part(&t.screen(), (x, y, x + w, y + h));
    // The menu it is chosen from is not over it.
    t.key(Key::FocusMenus);
    t.key(Key::Shot(Shot::Window));
    t.written();
    let (pw, ph, px) = png(&t.p.saved[0]);
    assert_eq!((pw, ph), (w, h));
    assert_eq!((px[0] >> 24, px[w * 100 + 50] >> 24), (0, 255), "its corners are round");
    let wrong = px.iter().zip(&want).filter(|(a, b)| *a >> 24 == 255 && *a & 0xFF_FFFF != **b).count();
    assert_eq!(wrong, 0);
    // From the menu itself, which is gone when it is taken.
    t.key(Key::Escape);
    t.key(Key::FocusMenus);
    while t.d.menu.as_ref().is_some_and(|m| m.name != "View") { t.key(Key::Right); }
    t.key(Key::Char('t'));
    t.key(Key::Enter);
    t.written();
    let whole = png(&t.p.saved.pop().unwrap()).2;
    assert!(T::part(&whole, (x + 20, y + 20, x + w - 20, y + h - 20)) == T::part(&t.screen(), (x + 20, y + 20, x + w - 20, y + h - 20)));
    assert!(t.d.menu.is_none());
    // With no window it is all of the screen.
    while let Some(a) = t.d.focused() { t.d.close(a); }
    t.key(Key::Shot(Shot::Window));
    t.written();
    assert_eq!(png(&t.p.saved[1]).0, 1280);
}

#[test]
fn an_area_by_the_pointer() {
    let mut t = T::new();
    t.d.ensure_open(App::Settings, &mut t.p);
    t.wait(2_000);
    let want = t.screen();
    t.at(700, 500);
    t.key(Key::Shot(Shot::Area));
    let dark = t.d.render().px[300 * 1280 + 300];
    assert!(dark & 0xFF < want[300 * 1280 + 300] & 0xFF, "what is not chosen is darker");
    // From the lower right to the upper left; both pixels are in it.
    t.ev(Event::Button(true));
    t.at(650, 450);
    t.at(401, 300);
    assert_eq!(t.d.render().px[320 * 1280 + 450] & 0xFF_FFFF, want[320 * 1280 + 450]);
    t.ev(Event::Button(false));
    t.written();
    let (w, h, px) = png(&t.p.saved[0]);
    assert_eq!((w, h), (300, 201));
    assert!(px == T::part(&want, (401, 300, 701, 501)));
    // A click is no area; Escape and the other button give up, and the click went to no window.
    t.key(Key::Shot(Shot::Area));
    let front = t.d.focused();
    t.at(20, 700);
    t.ev(Event::Button(true));
    t.ev(Event::Button(false));
    t.key(Key::Escape);
    t.key(Key::Shot(Shot::Area));
    t.ev(Event::Menu);
    t.wait(10_000);
    assert!(t.screen()[..1280 * 700] == want[..1280 * 700]);
    assert_eq!((t.p.saved.len(), t.d.focused(), t.d.menu.is_none()), (1, front, true));
}

#[test]
fn an_area_by_the_keys() {
    let mut t = T::new();
    let want = t.screen();
    t.key(Key::Shot(Shot::Area));
    t.key(Key::Enter);
    assert!(t.p.saved.is_empty(), "nothing is chosen yet");
    t.key(Key::Right);
    let said = |t: &T| t.d.a11y_tree().children.last().map(|n| n.name.clone()).unwrap();
    assert_eq!(said(&t), "320, 200, 640 \u{d7} 400");
    for k in [Key::Right, Key::Down, Key::Down, Key::Shift(Way::Left), Key::Shift(Way::Up)] { t.key(k); }
    assert_eq!(said(&t), "328, 216, 632 \u{d7} 392");
    t.ev(Event::Held(Key::Left));
    assert_eq!(said(&t), "320, 216, 632 \u{d7} 392");
    t.key(Key::Home);
    t.key(Key::PageDown);
    t.key(Key::Left);
    assert_eq!(said(&t), "0, 408, 632 \u{d7} 392");
    t.key(Key::Shift(Way::End));
    t.key(Key::PageUp);
    assert_eq!(said(&t), "0, 0, 1280 \u{d7} 392");
    t.key(Key::Enter);
    t.written();
    let (w, h, px) = png(&t.p.saved[0]);
    assert_eq!((w, h), (1280, 392));
    assert!(px == want[..1280 * 392]);
}

#[test]
fn not_over_a_question_nor_for_somebody_else() {
    let mut t = T::new();
    t.key(Key::Shot(Shot::Area));
    // A question comes: it is answered, not photographed.
    t.p.question = Some(PromptReq { app: "paint".into(), perm: 1, what: "/x".into() });
    t.wait(4_000);
    t.key(Key::Right);
    t.p.question = None;
    t.key(Key::Escape);
    // Asked for, and the screen locked before it is drawn again.
    t.d.handle(Event::Key(Key::Shot(Shot::Screen)), &mut t.p);
    t.d.lock("test", &mut t.p);
    t.drawn();
    t.wait(100);
    assert!(t.p.saved.is_empty() && t.p.now.is_empty(), "the sign-in screen is nobody's");
    t.key(Key::Shot(Shot::Screen));
    t.wait(100);
    assert!(t.p.saved.is_empty() && t.p.now.is_empty());
    t.d.resume(&mut t.p, 40_000, false);
    // Half written when somebody else signs in: given up, and nothing of it goes to them.
    t.key(Key::Shot(Shot::Screen));
    t.d.tick(t.now + 1, &mut t.p);
    t.d.tick(t.now + 2, &mut t.p);
    assert!(!t.p.now.is_empty());
    t.p.user = "bob".into();
    t.d.tick(t.now + 3, &mut t.p);
    t.d.resume(&mut t.p, 40_100, true);
    t.wait(1_000);
    assert_eq!((t.p.saved.len(), t.p.now.len(), t.p.given_up), (0, 0, 1));
    // One that cannot be written says why.
    t.p.full = true;
    t.key(Key::Shot(Shot::Screen));
    t.wait(100);
    assert_eq!(t.told(), ("Screenshot not saved".into(), "the disk is full".into()));
}

#[test]
fn the_display_the_pointer_is_on() {
    let mut t = T::new();
    t.d.set_outputs(&[Out { w: 1024, h: 768, side: Side::Right, of: 0, id: 2, along: 0 }]).unwrap();
    t.drawn();
    t.at(1280 + 500, 300);
    t.key(Key::Shot(Shot::Screen));
    t.written();
    t.at(500, 300);
    t.key(Key::Shot(Shot::Screen));
    t.written();
    let sizes: Vec<(usize, usize)> = t.p.saved.iter().map(|s| { let p = png(s); (p.0, p.1) }).collect();
    assert_eq!(sizes, [(1024, 768), (1280, 800)]);
}
