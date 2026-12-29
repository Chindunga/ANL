//! When the kernel has to stop: whatever went wrong may have left its data half changed, so nothing goes on to write
//! files from it. It says so on the screen, in the system's language, leaves a report in memory for the next start
//! (`stoprec.rs`), and starts the computer again; after the third time in a row it stays stopped.
//!
//! All of it runs with interrupts off on one processor while the others are halted, and must not allocate, nor wait
//! for a lock: the words are drawn beforehand, and each step may itself fail (the damage may be in what it reads), after which
//! the next step is taken.
use super::*;
use crate::stoprec::{self, SIZE};
use aurora_gfx::Canvas;
use core::cell::UnsafeCell;
use core::fmt::Write;
use core::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32};

// --------------------------------------------------------------------------------------------- kept over a restart

/// Where the copies of the record are looked for and written: fixed places, free on nearly every machine, in memory that
/// neither firmware (which takes from the top and the first few megabytes) nor the start of this kernel uses.
const PLACES: [u64; 3] = [48 << 20, 192 << 20, 768 << 20];
static KEPT: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
/// The number in the row of the stop that ended the run before this one (0: it did not end that way).
static BEFORE: AtomicU32 = AtomicU32::new(0);
/// The report found at the start, until it is written to a file.
static FOUND: crate::klock::Mutex<Option<String>> = crate::klock::Mutex::new(None);
/// For the person who signs in next: the path of the report.
static TELL: crate::klock::Mutex<Option<String>> = crate::klock::Mutex::new(None);

/// Takes the places for the record from the firmware, before anything else is allocated. What they hold stays.
pub(crate) fn reserve() {
    for (k, &at) in KEPT.iter().zip(&PLACES) {
        if boot::allocate_pages(AllocateType::Address(at), MemoryType::LOADER_DATA, SIZE / 4096).is_ok() { k.store(at, Ordering::Relaxed); }
    }
}

fn kept(i: usize) -> Option<*mut [u8; SIZE]> {
    match KEPT[i].load(Ordering::Relaxed) { 0 => None, at => Some(at as *mut [u8; SIZE]) }
}

/// Once the heap is there: the record of the run before, which is then wiped. Two log lines, or none.
pub(crate) fn look_back() -> Vec<String> {
    let mut found = None;
    for i in 0..KEPT.len() {
        let Some(p) = kept(i) else { continue };
        // SAFETY: pages `reserve` took from the firmware for this alone; only this processor runs.
        let b = unsafe { &mut *p };
        if found.is_none() { found = stoprec::read(b).map(|r| (String::from(r.text), r.run, r.up)); }
        b.fill(0);
    }
    let Some((text, run, up)) = found else { return Vec::new() };
    BEFORE.store(run, Ordering::Relaxed);
    let why: Vec<&str> = text.lines().skip_while(|l| !l.starts_with("reason")).take(2).map(|l| l.strip_prefix("reason").unwrap_or(l).trim()).collect();
    let lines = alloc::vec![
        format!("[warn] stop: the system stopped because of a problem {} s after its start and was started again ({} in a row)", up, run),
        format!("[warn] stop: {}", why.join(" ")),
    ];
    *FOUND.lock() = Some(text);
    lines
}

/// Once files can be written: the report goes beside those of programs. True when one was written.
pub(crate) fn write_report(s: &mut Sess) {
    let Some(text) = FOUND.lock().take() else { return };
    if let Some(path) = write_kernel_report(s, &text) { *TELL.lock() = Some(path); }
}
/// Title and text of the notice about it, and where the report is, once, for whoever is signed in.
pub(crate) fn notice() -> Option<(String, String, String)> {
    let path = TELL.lock().take()?;
    let w = aurora_gfx::intl::stopped::words(&rtc::locale());
    Some((String::from(w.notice), w.notice_text.replace("{}", &path), path))
}
pub(crate) fn notice_waits() -> bool { TELL.lock().is_some() }

// ------------------------------------------------------------------------------------------------------ the screen

const W: usize = 640;
const H: usize = 160;
/// A character of the details: JetBrains Mono at this size is 8 pixels wide.
const CELL: (usize, usize) = (8, 18);
const BACK: u32 = 0x10141C;
const TITLE: u32 = 0xFFFFFF;
const BODY: u32 = 0xD0D8E4;
const DETAILS: u32 = 0x9AA6B8;
const TRACK: u32 = 0x2A3342;
const BAR: u32 = 0x5A9BFF;
/// Rows of the title at the top of the words.
const TITLE_H: usize = 44;

/// The words as coverage, drawn while all is well: `[it starts again, it stays]`, and the characters from space to `~`.
struct Panel { words: [Vec<u8>; 2], cells: Vec<u8> }
static PANEL: AtomicPtr<Panel> = AtomicPtr::new(core::ptr::null_mut());
/// The one before it: a processor may stop the machine while the words are being changed on another.
static OLD: AtomicPtr<Panel> = AtomicPtr::new(core::ptr::null_mut());
/// The locale the words are in (its index + 1).
static WORDS_IN: AtomicU32 = AtomicU32::new(0);

/// The firmware's screen: address, width, height, pixels from a row to the next, and whether red comes first. Address 0: none
/// that can be drawn on from here (a virtio GPU shows only what its driver, a program, sends it).
static FB: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];
/// The kernel's code (its first and last address) and the start of its image, for addresses found on the stack.
static CODE: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

/// Once the kernel's own page tables are in place.
pub(crate) fn init(fb: &video::Framebuffer, image: &arch::pe::Image) {
    let mut run = (image.base..image.end).step_by(4096).filter(|&p| image.page(p) == arch::pe::Page::Executable);
    if let Some(first) = run.next() {
        CODE[0].store(first, Ordering::Relaxed);
        CODE[2].store(image.base, Ordering::Relaxed);
        CODE[1].store(run.last().unwrap_or(first) + 4096, Ordering::Relaxed);
    }
    follow_locale();
    if fb.shadow { return; }
    for (s, v) in FB.iter().zip([fb.ptr as u64, fb.w as u64, fb.h as u64, fb.stride as u64, fb.rgb as u64]) { s.store(v, Ordering::Relaxed); }
}

/// Draws the words again when the system's language is another one.
pub(crate) fn follow_locale() {
    let l = rtc::locale();
    let id = l.index() as u32 + 1;
    if WORDS_IN.swap(id, Ordering::Relaxed) == id { return; }
    let new = alloc::boxed::Box::into_raw(alloc::boxed::Box::new(draw_words(&l)));
    let before = PANEL.swap(new, Ordering::SeqCst);
    let older = OLD.swap(before, Ordering::SeqCst);
    // SAFETY: from `Box::into_raw` above, two changes ago; `show` read it at the latest while it was the newest or the one before.
    if !older.is_null() { drop(unsafe { alloc::boxed::Box::from_raw(older) }); }
}

fn draw_words(l: &aurora_gfx::intl::Locale) -> Panel {
    use aurora_gfx::text::Face;
    let mut f = fonts();
    if l.rtl { f.add_fallback(aurora_gfx::text::Script::Arabic, FONT_ARABIC); f.add_fallback(aurora_gfx::text::Script::Hebrew, FONT_HEBREW); }
    let w = aurora_gfx::intl::stopped::words(l);
    let light = |cv: &Canvas| cv.px.iter().map(|p| *p as u8).collect::<Vec<u8>>();
    let words = [w.again, w.stays].map(|body| {
        let mut cv = Canvas::new(W, H, 0);
        let mut line = |face, size: f32, y: f32, s: &str| {
            let x = if l.rtl { W as f32 - f.measure(face, size, s, 0.0) } else { 0.0 };
            f.draw(&mut cv, face, size, x, y, s, 0xFFFFFF, 1.0, 0.0);
        };
        line(Face::Semibold, 24.0, 28.0, w.title);
        let mut wf = fonts();
        if l.rtl { wf.add_fallback(aurora_gfx::text::Script::Arabic, FONT_ARABIC); wf.add_fallback(aurora_gfx::text::Script::Hebrew, FONT_HEBREW); }
        for (i, s) in wf.wrap(Face::Regular, 15.0, body, W as f32).iter().enumerate() { line(Face::Regular, 15.0, 66.0 + 22.0 * i as f32, s); }
        light(&cv)
    });
    let mut cv = Canvas::new(CELL.0 * 95, CELL.1, 0);
    for (i, c) in (' '..='~').enumerate() {
        let mut b = [0u8; 4];
        f.draw(&mut cv, Face::Mono, CELL.0 as f32 / 0.6, (i * CELL.0) as f32, 13.0, c.encode_utf8(&mut b), 0xFFFFFF, 1.0, 0.0);
    }
    Panel { words, cells: light(&cv) }
}

/// The screen, for the last time: plain stores into the firmware's framebuffer.
#[derive(Clone, Copy)]
struct Fb { ptr: *mut u32, w: usize, h: usize, stride: usize, rgb: bool }
impl Fb {
    fn get() -> Option<Fb> {
        let v = |i: usize| FB[i].load(Ordering::Relaxed);
        (v(0) != 0).then(|| Fb { ptr: v(0) as *mut u32, w: v(1) as usize, h: v(2) as usize, stride: v(3) as usize, rgb: v(4) != 0 })
    }
    /// A `k` x `k` block of colour `c`, `a` of 255 over the background.
    fn dot(&self, x: usize, y: usize, k: usize, c: u32, a: u32) {
        let ch = |s: u32| ((c >> s & 0xFF) * a + (BACK >> s & 0xFF) * (255 - a)) / 255;
        let (r, g, b) = (ch(16), ch(8), ch(0));
        self.fill(x, y, k, k, r << 16 | g << 8 | b);
    }
    fn fill(&self, x: usize, y: usize, w: usize, h: usize, c: u32) {
        let c = if self.rgb { (c & 0xFF) << 16 | c & 0xFF00 | c >> 16 & 0xFF } else { c };
        for y in y..(y + h).min(self.h) {
            // SAFETY: inside the framebuffer, which stays mapped; the processors that also drew on it are halted.
            for x in x..(x + w).min(self.w) { unsafe { self.ptr.add(y * self.stride + x).write_volatile(c) } }
        }
    }
}

/// Where the bar is, once the words are on the screen: left, top, and pixels to a pixel.
static BAR_AT: [AtomicU32; 3] = [const { AtomicU32::new(0) }; 3];

/// The words, and what went wrong under them for whoever takes a picture of it. False: there is no screen for it.
fn show(stays: bool, details: &str) -> bool {
    let (Some(fb), p) = (Fb::get(), PANEL.load(Ordering::SeqCst)) else { return false };
    if p.is_null() || fb.w < W || fb.h < H + 80 { return false; }
    // SAFETY: from `Box::into_raw` in `follow_locale`, kept until two changes later, and nothing changes it now.
    let p = unsafe { &*p };
    // Larger on a screen with small pixels.
    let k = (fb.w / (2 * W)).min(fb.h / 600).clamp(1, 3);
    let (x0, y0) = ((fb.w - W * k) / 2, (fb.h - (H + 80) * k) / 3);
    fb.fill(0, 0, fb.w, fb.h, BACK);
    for (i, &a) in p.words[stays as usize].iter().enumerate() {
        let (x, y) = (i % W, i / W);
        if a != 0 { fb.dot(x0 + x * k, y0 + y * k, k, if y < TITLE_H { TITLE } else { BODY }, a as u32); }
    }
    if !stays {
        for (s, v) in BAR_AT.iter().zip([x0, y0 + H * k, k]) { s.store(v as u32, Ordering::Relaxed); }
        fb.fill(x0, y0 + H * k, W * k, 4 * k, TRACK);
    }
    let (mut col, mut row) = (0, 0);
    for c in details.chars() {
        if c == '\n' || col == W / CELL.0 { col = 0; row += 1; }
        if c == '\n' { continue; }
        let g = if (' '..='~').contains(&c) { c as usize - 32 } else { '?' as usize - 32 };
        for y in 0..CELL.1 {
            for x in 0..CELL.0 {
                let a = p.cells[y * CELL.0 * 95 + g * CELL.0 + x];
                if a != 0 { fb.dot(x0 + (col * CELL.0 + x) * k, y0 + (H + 28 + row * CELL.1 + y) * k, k, DETAILS, a as u32); }
            }
        }
        col += 1;
    }
    true
}

// ---------------------------------------------------------------------------------------------------- the last steps

/// Which processor stops the machine (its number + 1), and the steps it has begun.
static BY: AtomicU32 = AtomicU32::new(0);
static STEP: AtomicU32 = AtomicU32::new(0);
static SHOWN: AtomicBool = AtomicBool::new(false);
/// Test images: the report itself goes wrong half way (`kselftest stop-broken`).
pub(crate) static BROKEN: AtomicBool = AtomicBool::new(false);

/// What went wrong and where, as it goes to the screen and into the record.
struct Words(UnsafeCell<[u8; 1024]>, AtomicU32);
// SAFETY: only the processor in `BY` touches it.
unsafe impl Sync for Words {}
static WORDS: Words = Words(UnsafeCell::new([0; 1024]), AtomicU32::new(0));

/// True for the first processor that gets here. A step of the report that went wrong itself goes on with the next step; another
/// processor in the same trouble waits for the end.
pub(crate) fn enter() {
    let me = smp::cpu() as u32 + 1;
    match BY.compare_exchange(0, me, Ordering::SeqCst, Ordering::SeqCst) {
        Ok(_) => {}
        Err(by) if by == me => {
            serial::write_line("panic: another one while it was reported; the next step");
            steps();
        }
        Err(_) => loop { x86_64::instructions::hlt(); },
    }
}

/// The end of the run: `reason` is the panic's own text, `context` what was running.
pub(crate) fn stop(reason: &str, context: &str) -> ! {
    // SAFETY: this processor is the one in `BY`.
    let b = unsafe { &mut *WORDS.0.get() };
    let mut t = stoprec::Text { b, n: 0 };
    let _ = write!(t, "{}\n{}\n{}", reason, context.strip_prefix("panic context: ").unwrap_or(context), VERSION);
    WORDS.1.store(t.n as u32, Ordering::Relaxed);
    steps()
}
fn words() -> &'static str {
    // SAFETY: written once, by `stop`, before any step.
    let b = unsafe { &*WORDS.0.get() };
    core::str::from_utf8(&b[..WORDS.1.load(Ordering::Relaxed) as usize]).unwrap_or("?")
}
fn up() -> u32 { (arch::idt::TICKS.load(Ordering::Relaxed) / 100) as u32 }
fn run() -> u32 {
    let b = BEFORE.load(Ordering::Relaxed);
    stoprec::in_a_row((b != 0).then_some(b), up())
}

fn steps() -> ! {
    loop {
        match STEP.fetch_add(1, Ordering::SeqCst) {
            0 => record(|t| { let _ = write!(t, "AuroraOS kernel report\nreason    {}\n", words()); }),
            1 => record(stack),
            2 => record(last_lines),
            3 => SHOWN.store(show(run() >= stoprec::STAY, words()), Ordering::Relaxed),
            4 => wait(),
            _ => arch::cpu::restart(),
        }
    }
}

/// Bytes of the record's text so far.
static LEN: AtomicU32 = AtomicU32::new(0);
/// Adds to the record and completes it, in every copy: it is whole after each step.
fn record(add: impl FnOnce(&mut stoprec::Text)) {
    let Some(first) = (0..KEPT.len()).find_map(kept) else { return };
    // SAFETY: the pages of `reserve`; every other processor is halted.
    let b = unsafe { &mut *first };
    let mut t = stoprec::Text { b: stoprec::text(b), n: LEN.load(Ordering::Relaxed) as usize };
    add(&mut t);
    let n = t.n;
    LEN.store(n as u32, Ordering::Relaxed);
    stoprec::seal(b, n, run(), up());
    for p in (0..KEPT.len()).filter_map(kept).filter(|p| *p != first) {
        // SAFETY: as above, and another of the places.
        unsafe { core::ptr::copy_nonoverlapping(first as *const u8, p as *mut u8, SIZE) };
    }
}

/// Addresses in the kernel's code that stand on the stack right after a call: how it came here, the newest first, as offsets
/// into the image (`scripts/symbolize.py --kernel` names them). Old values may be among them.
#[inline(never)]
fn stack(t: &mut stoprec::Text) {
    if BROKEN.load(Ordering::Relaxed) { panic!("asked to fail while reporting"); }
    let (lo, hi) = (CODE[0].load(Ordering::Relaxed), CODE[1].load(Ordering::Relaxed));
    let base = CODE[2].load(Ordering::Relaxed);
    let sp = arch::cpu::rsp() & !7;
    let _ = write!(t, "stack    ");
    let mut n = 0;
    for i in 0..2048u64 {
        // SAFETY: from the stack pointer up; past the stack's end is other memory of the kernel, or a fault, which the next step follows.
        let v = unsafe { ((sp + i * 8) as *const u64).read_volatile() };
        if v < lo + 8 || v >= hi { continue; }
        // SAFETY: inside the kernel's code.
        let at = |back: u64| unsafe { ((v - back) as *const u8).read_volatile() };
        // `call rel32`, or `call` through a register or memory (FF /2, 2 to 7 bytes).
        if at(5) != 0xE8 && !(2..=7).any(|k| at(k) == 0xFF && at(k - 1) >> 3 & 7 == 2) { continue; }
        let _ = write!(t, " +{:#x}", v.wrapping_sub(base));
        n += 1;
        if n == 40 { break; }
    }
    let _ = t.write_str("\n");
}

/// The end of the kernel log, as much as there is room for.
fn last_lines(t: &mut stoprec::Text) {
    let (Some(l), Some(at)) = (LOG.try_lock(), LOG_AT.try_lock()) else { let _ = t.write_str("(the log was in use)\n"); return };
    let _ = t.write_str("the end of the log\n");
    let n = stoprec::newest(l.iter().rev().map(|s| s.len()), 16, t.room());
    for (line, ms) in l.iter().zip(at.iter()).skip(l.len() - n) { let _ = writeln!(t, "[{:>8}.{:02}] {}", ms / 1000, ms % 1000 / 10, line); }
}

/// Time to read the screen, with a bar that fills up; then the computer starts again. After too many times in a row it stays.
fn wait() {
    let (run, shown) = (run(), SHOWN.load(Ordering::Relaxed));
    let mut s = log::heapless_fmt::Buf::new();
    if run >= stoprec::STAY {
        let _ = write!(s, "panic: stopped {} times in a row; it stays stopped", run);
        serial::write_line(s.as_str());
        loop { x86_64::instructions::hlt(); }
    }
    // Nothing to read where nothing can be shown.
    let secs: u64 = if shown { 30 } else { 5 };
    let _ = write!(s, "panic: the computer starts again in {} s ({} in a row{}{})", secs, run,
        if shown { "" } else { "; no screen to say so on" }, if (0..KEPT.len()).any(|i| kept(i).is_some()) { "; report kept" } else { "; no memory for a report" });
    serial::write_line(s.as_str());
    // The rate is not known before the timer has run for a while.
    let per_us = match proc::tsc_per_us() { 0 => 2_500, r => r };
    let start = arch::cpu::rdtsc();
    let at = |i: usize| BAR_AT[i].load(Ordering::Relaxed) as usize;
    let mut done = 0;
    loop {
        let us = arch::cpu::rdtsc().wrapping_sub(start) / per_us;
        if us >= secs * 1_000_000 { return; }
        let to = (us as usize * W * at(2)) / (secs as usize * 1_000_000);
        if let (true, true, Some(fb)) = (shown, to > done, Fb::get()) { fb.fill(at(0) + done, at(1), to - done, 4 * at(2), BAR); done = to; }
        core::hint::spin_loop();
    }
}
