//! An app window (ABI 1.15 `CALL_SURFACE`): checks what the kernel refuses, then opens a 320x200 window,
//! fills it, and answers input. A key draws a square and commits only that square; a click draws a dot there;
//! `f` fills it with the smallest pixels the screen has; `q` destroys the window and exits; the person closing the window ends it too. Gives up after a minute
//! without input.
#![no_std]
#![no_main]
use aurora_userland::*;
use aurora_userland::sysabi::Errno;
entry!(main);

const W: usize = 320;
const H: usize = 200;
const BLUE: u32 = 0x0020_60C0;
static mut PX: [u32; W * H] = [0; W * H];
/// The same picture with 16 pixels of padding a row (ABI 1.21: a buffer with its own stride).
const PAD_W: usize = W + 16;
static mut PADDED: [u32; PAD_W * H] = [0; PAD_W * H];

fn px() -> &'static mut [u32; W * H] { unsafe { &mut *core::ptr::addr_of_mut!(PX) } }

fn fill(x0: usize, y0: usize, x1: usize, y1: usize, c: u32) {
    let p = px();
    for y in y0..y1.min(H) { for x in x0..x1.min(W) { p[y * W + x] = c; } }
}

fn main() -> i32 {
    let (mut ok, mut bad) = (0u64, 0u64);
    let mut check = |what: &str, good: bool| { if good { ok += 1 } else { bad += 1; Line::new().s("surfdemo: check failed: ").s(what).say(); } };
    check("a surface wider than 1024 is refused", surface_create(2000, 10, "too wide") == Err(Errno::Inval));
    check("a title with a control character is refused", surface_create(8, 8, "bad\ntitle") == Err(Errno::Inval));
    let id = match surface_create(W as u32, H as u32, "Surface demo") {
        Ok(id) => id,
        Err(e) => { Line::new().s("surfdemo: no window: errno ").i(e as i64).say(); return 1; }
    };
    check("a commit to a surface that is not ours fails", surface_commit(id + 1000, px(), &[]) == Err(Errno::NoEnt));
    check("a commit from an unmapped buffer fails", surface_commit_raw(id, 0x1000, &[]) == Err(Errno::Fault));
    check("a wrapped buffer range fails", surface_commit_raw(id, u64::MAX - 1, &[]) == Err(Errno::Fault));
    let extra: [Result<u32, Errno>; 3] = [surface_create(8, 8, "a"), surface_create(8, 8, "b"), surface_create(8, 8, "c")];
    check("four surfaces per program", extra.iter().all(|r| r.is_ok()));
    check("a fifth is refused", surface_create(8, 8, "d") == Err(Errno::NoMem));
    for r in extra.iter().flatten() { check("destroy", surface_destroy(*r).is_ok()); }
    check("a destroyed surface is gone", extra[0].map_or(false, |e| surface_destroy(e) == Err(Errno::NoEnt)));
    Line::new().s("surfdemo: checks ").u(ok).s(" passed, ").u(bad).s(" failed").say();

    fill(0, 0, W, H, BLUE);
    if let Err(e) = surface_commit(id, px(), &[]) { Line::new().s("surfdemo: first commit failed: errno ").i(e as i64).say(); return 1; }
    contract(id);
    Line::new().s("surfdemo: shown as surface ").u(id as u64).s(" (").u(W as u64).s("x").u(H as u64).s(", blue)").say();
    let (mut keys, mut commits) = (0usize, 1u64);
    let mut idle = 0u64;
    let mut msg = [0u8; 64];
    // Test images also keep the window through the multi-session and pressure scenarios.
    let idle_limit = if cfg!(feature = "test-units") { 180_000 } else { 60_000 };
    while idle < idle_limit {
        let Ok((from, n)) = msg_recv_wait(&mut msg, 250) else { idle += 250; continue };
        let Some((sid, kind, a, b)) = surface_event(&msg[4..4 + n]).filter(|_| from == 0) else { continue };
        if sid != id { continue; }
        idle = 0;
        match kind {
            sysabi::SURF_EV_KEY => {
                if a == 'q' as i32 {
                    let _ = surface_destroy(id);
                    Line::new().s("surfdemo: quit after ").u(commits).s(" commit(s)").say();
                    return 0;
                }
                if a == 'f' as i32 { fine(id); continue; }
                let (x, y) = (8 + (keys % 8) * 38, 8 + (keys / 8 % 5) * 38);
                keys += 1;
                fill(x, y, x + 32, y + 32, 0x00FF_FFFF);
                let r = (x as u16, y as u16, (x + 32) as u16, (y + 32) as u16);
                if surface_commit(id, px(), &[r]).is_ok() { commits += 1; }
                let c = char::from_u32(a as u32).unwrap_or('?');
                let mut b = [0u8; 4];
                Line::new().s("surfdemo: key ").s(c.encode_utf8(&mut b)).s(", commit ").u(commits).s(" (32x32 at ").u(x as u64).s(",").u(y as u64).s(")").say();
            }
            sysabi::SURF_EV_SPECIAL => { Line::new().s("surfdemo: special key ").i(a as i64).say(); }
            sysabi::SURF_EV_CLICK => {
                let (x, y) = (a.max(0) as usize, b.max(0) as usize);
                fill(x.saturating_sub(3), y.saturating_sub(3), x + 3, y + 3, 0x00E0_3030);
                let r = (x.saturating_sub(3) as u16, y.saturating_sub(3) as u16, (x + 3).min(W) as u16, (y + 3).min(H) as u16);
                if surface_commit(id, px(), &[r]).is_ok() { commits += 1; }
                Line::new().s("surfdemo: click ").i(a as i64).s(",").i(b as i64).say();
            }
            sysabi::SURF_EV_CLOSED => {
                Line::new().s("surfdemo: closed by the person at the screen after ").u(commits).s(" commit(s)").say();
                return 0;
            }
            sysabi::SURF_EV_SCALE => { Line::new().s("surfdemo: the screen has ").i(a as i64).s("% now").say(); fine(id); }
            _ => {}
        }
    }
    let _ = surface_destroy(id);
    say("surfdemo: idle timeout; closing\n");
    0
}

/// Fills the window with the smallest pixels the screen has, white and black in turn.
fn fine(id: u32) {
    let Ok(s) = surface_scale(id, 0) else { return say("surfdemo: no scale\n") };
    let n = (s.w * s.h) as usize;
    let Ok(p) = mmap_anon(n * 4, true, false) else { return say("surfdemo: no memory\n") };
    // SAFETY: mapped just now, for as many pixels, and nobody else knows of it.
    let p = unsafe { core::slice::from_raw_parts_mut(p as *mut u32, n) };
    for (i, c) in p.iter_mut().enumerate() { let i = i as u32; *c = if (i % s.w + i / s.w) % 2 == 0 { 0xFF_FFFF } else { 0 }; }
    match surface_submit(id, s.generation, p, s.w, &[]) {
        Ok(_) => Line::new().s("surfdemo: fine at ").u(s.percent as u64).s("%, ").u(s.w as u64).s("x").u(s.h as u64).s(" pixels").say(),
        Err(e) => Line::new().s("surfdemo: not taken: errno ").i(e as i64).say(),
    }
}

/// The surface contract (ABI 1.21): description, generations, strides, sequence numbers, presentation
/// notices and resize. Leaves the window as it was: 320x200, blue.
fn contract(id: u32) {
    let (mut ok, mut bad) = (0u64, 0u64);
    let mut check = |what: &str, good: bool| { if good { ok += 1 } else { bad += 1; Line::new().s("surfdemo: contract check failed: ").s(what).say(); } };
    let d = surface_describe(id).unwrap_or_default();
    check("described: generation 1, 320x200, XRGB8888, stride 1280", (d.generation, d.w, d.h, d.format, d.min_stride) == (1, W as u32, H as u32, 1, 1280));
    let padded = unsafe { &mut *core::ptr::addr_of_mut!(PADDED) };
    for y in 0..H { for x in 0..PAD_W { padded[y * PAD_W + x] = if x < W { BLUE } else { 0x00FF_00FF }; } }
    check("another generation is refused", surface_submit(id, 2, padded, PAD_W as u32, &[]) == Err(Errno::Again));
    check("a stride under w * 4 is refused", surface_submit_raw(id, 1, padded.as_ptr() as u64, 1276, &[]) == Err(Errno::Inval));
    check("a stride that is not a multiple of 4 is refused", surface_submit_raw(id, 1, padded.as_ptr() as u64, 1282, &[]) == Err(Errno::Inval));
    let seq = surface_submit(id, 1, padded, PAD_W as u32, &[]).unwrap_or(0);
    check("a padded buffer is taken (seq 2)", seq == 2);
    // Paced by the display: the frame with that submission is reported.
    let mut msg = [0u8; 64];
    let mut seen = None;
    for _ in 0..40 {
        let Ok((0, n)) = msg_recv_wait(&mut msg, 100) else { continue };
        if let Some((sid, sysabi::SURF_EV_PRESENTED, a, b)) = surface_event(&msg[4..4 + n]) {
            if sid == id && a as u32 >= seq { seen = Some((a as u32, b as u32)); break; }
        }
    }
    check("the submission was presented", seen.is_some());
    if let Some((a, t)) = seen { Line::new().s("surfdemo: seq ").u(a as u64).s(" presented at ").u(t as u64).s(" ms").say(); }
    let g = surface_resize(id, 240, 150).unwrap_or(0);
    check("resized: generation 2", g == 2);
    let d = surface_describe(id).unwrap_or_default();
    check("described after the resize", (d.generation, d.w, d.h, d.min_stride) == (2, 240, 150, 960));
    check("the old generation is refused after a resize", surface_submit(id, 1, px(), W as u32, &[]) == Err(Errno::Again));
    check("a 2000 pixel resize is refused", surface_resize(id, 2000, 10) == Err(Errno::Inval));
    // The 320-pixel rows serve as a 240-pixel picture with a wider stride.
    check("the new generation is taken", surface_submit(id, 2, px(), W as u32, &[]).is_ok());
    check("resized back: generation 3", surface_resize(id, W as u32, H as u32) == Ok(3));
    check("blue again", surface_submit(id, 3, px(), W as u32, &[]).is_ok());
    // More pixels than points (ABI 1.45), as many as the screen has.
    check("a scale there is not is refused", surface_scale(id, 130) == Err(Errno::Inval));
    let s = surface_scale(id, 0).unwrap_or_default();
    check("what suits the screen: generation 4", s.generation == 4 && (s.w, s.h) == (W as u32 * s.percent / 100, H as u32 * s.percent / 100));
    check("never more than the screen has: generation 5", surface_scale(id, 300) == Ok(SurfaceScale { generation: 5, ..s }));
    let d = surface_describe(id).unwrap_or_default();
    check("as large as before, in more pixels", (d.generation, d.w, d.h, d.min_stride) == (5, W as u32, H as u32, s.w * 4));
    if s.percent > 100 { check("rows of points are too short then", surface_submit(id, 5, px(), W as u32, &[]) == Err(Errno::Inval)); }
    check("a pixel for a point again: generation 6", surface_scale(id, 100) == Ok(SurfaceScale { generation: 6, percent: 100, w: W as u32, h: H as u32 }));
    check("blue once more", surface_submit(id, 6, px(), W as u32, &[]).is_ok());
    Line::new().s("surfdemo: contract checks ").u(ok).s(" passed, ").u(bad).s(" failed").say();
}
