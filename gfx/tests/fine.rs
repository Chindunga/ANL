//! Windows of programs that draw with the small pixels of a screen themselves (`SURF_SCALE`, ABI 1.45).
mod common;
use aurora_gfx::scale::Scale;
use aurora_gfx::sysabi::SURF_EV_SCALE;
use aurora_gfx::theme::TITLE_H;
use aurora_gfx::{App, Desktop};
use common::{fonts, System};

const W: usize = 200;
const H: usize = 100;

/// A screen of 2560x1600 pixels, which gets 150 percent, and a program's window in front.
fn desk() -> Desktop {
    let mut d = Desktop::on_screen_of(2560, 1600, None, fonts(), &mut System, Vec::new(), "08:30".into());
    d.surface_new(7, W, H, "Fine").expect("a window");
    d.render();
    assert_eq!(d.scale().percent(), 150);
    d
}
/// The program's picture, drawn by `f` from the pixel's column and row.
fn draw(d: &mut Desktop, addr: u64, (w, h): (usize, usize), f: impl Fn(usize, usize) -> u32) {
    // SAFETY: that is where the desktop said that the window's `w` x `h` pixels are.
    for y in 0..h { for x in 0..w { unsafe { (addr as *mut u32).add(y * w + x).write(f(x, y)) } } }
    d.surface_commit(7);
    d.render();
}
/// What the screen shows of the window's content, from pixel `x`, `y` of it on.
fn shown(d: &Desktop, x: usize, y: usize) -> u32 {
    let (r, s) = (d.wins.iter().find(|w| w.app == App::Client(0)).unwrap().r, d.scale());
    let at = (s.near(r.x as i32) as usize + x, s.near(r.y as i32) as usize + s.px(TITLE_H as usize) + y);
    d.back().px[at.1 * d.back().pw + at.0] & 0xFF_FFFF
}
fn told(d: &mut Desktop) -> Vec<(u32, i32)> {
    std::mem::take(&mut d.surface_events).into_iter().filter(|e| e.1 == SURF_EV_SCALE).map(|e| (e.0, e.2)).collect()
}

#[test]
fn a_programs_small_pixels_reach_the_screen_as_they_are() {
    let mut d = desk();
    let grid = |x: usize, y: usize| if (x + y) % 2 == 0 { 0xFF_FFFF } else { 0 };
    // One that knows nothing of small pixels is enlarged.
    let addr = d.surface_resize(7, W, H).unwrap();
    draw(&mut d, addr, (W, H), |x, _| if x < W / 2 { 0xFF_FFFF } else { 0 });
    assert_eq!((shown(&d, 30, 20), shown(&d, 149 + 20, 20)), (0xFF_FFFF, 0));
    let (addr, percent) = d.surface_scale(7, 0).expect("its window");
    assert_eq!(percent, 150);
    // Until it draws, what it showed is there.
    d.render();
    assert_eq!((shown(&d, 30, 20), shown(&d, 149 + 20, 20)), (0xFF_FFFF, 0));
    draw(&mut d, addr, (300, 150), grid);
    for y in 20..130 { for x in 20..280 { assert_eq!(shown(&d, x, y), grid(x, y), "{x},{y}"); } }
    // Another size keeps the scale.
    let addr = d.surface_resize(7, 120, 80).unwrap();
    draw(&mut d, addr, (180, 120), grid);
    for y in 20..100 { for x in 20..160 { assert_eq!(shown(&d, x, y), grid(x, y), "{x},{y}"); } }
}

#[test]
fn programs_that_asked_hear_of_another_scale() {
    let mut d = desk();
    d.surface_new(8, W, H, "Plain").expect("a window");
    d.surface_scale(7, 0).unwrap();
    told(&mut d);
    d.set_scale(Some(200));
    assert_eq!(told(&mut d), [(7, 200)], "not the one that never asked");
    d.render();
    assert_eq!(d.surface_scale(7, 0).unwrap().1, 200);
    d.set_scale(Some(200));
    assert_eq!(told(&mut d), [], "the same again");
    // Never more pixels than the screen has, never a size there is not, and not for a window that is gone.
    d.set_scale(Some(125));
    assert_eq!(told(&mut d), [(7, 125)]);
    assert_eq!((d.surface_scale(7, 300).unwrap().1, d.surface_scale(7, 100).unwrap().1), (125, 100));
    assert_eq!((d.surface_scale(7, 130), d.surface_scale(9, 0)), (None, None));
    assert_eq!(d.surface_scale(7, 0).unwrap().1, 125, "a refusal changes nothing");
}

#[test]
fn there_is_only_so_much_memory_for_pictures() {
    let mut d = desk();
    d.surface_new(8, W, H, "Other").expect("a window");
    let points = W * H;
    // Room for one of them at 125 percent beside the other.
    d.client_room = points + Scale::from_percent(125).unwrap().px(W) * Scale::from_percent(125).unwrap().px(H);
    assert_eq!(d.surface_scale(7, 0).unwrap().1, 125);
    assert_eq!(d.surface_scale(8, 0).unwrap().1, 100);
    assert_eq!(d.surface_new(9, W, H, "More"), None);
    assert_eq!(d.surface_resize(8, 2 * W, H), None);
    d.surface_gone(7);
    assert_eq!(d.surface_scale(8, 0).unwrap().1, 150, "now there is room");
    assert!(d.surface_new(9, 100, 80, "More").is_none() && d.surface_new(9, 20, 20, "Small").is_some());
}

#[test]
fn a_screen_that_says_how_large_it_is_gets_another_scale() {
    let mut d = desk();
    told(&mut d);
    let was = d.wins.iter().find(|w| w.app == App::Files).map(|w| w.r).unwrap();
    // 13 inches: smaller pixels than their number says. The program hears of it, and windows keep their size in points.
    d.set_screen_size(Some((286, 179)));
    assert_eq!((d.scale().percent(), d.w, d.h), (175, 1463, 915));
    d.render();
    assert_eq!(d.wins.iter().find(|w| w.app == App::Files).map(|w| (w.r.w, w.r.h)), Some((was.w, was.h)));
    // 30 inches, where the pixels are as large as ever.
    d.set_screen_size(Some((641, 401)));
    assert_eq!(d.scale().percent(), 100);
    // What a person chose stays, whatever is plugged in; and what suits the screen comes back with it.
    d.set_scale(Some(200));
    d.set_screen_size(Some((286, 179)));
    assert_eq!(d.scale().percent(), 200);
    d.set_scale(None);
    assert_eq!(d.scale().percent(), 175);
    // It says nothing any more: the number of its rows has to do.
    d.set_screen_size(None);
    assert_eq!(d.scale().percent(), 150);
}
