//! Sign-in screen and notification toasts.
//!
//! The sign-in screen sits over a heavily blurred, darkened copy of the
//! wallpaper: a letterspaced greeting, a large clock, a row of account
//! avatars, a PIN pill and three power buttons. Toasts are small glass cards
//! that drop in under the bar on the right.
use crate::canvas::{mix, mix_all, Canvas, Color};
use crate::icons;
use crate::provider::{Person, Power, SetupCode, SignInMode};
use crate::text::{Face, Fonts};
use crate::theme::*;
use alloc::string::String;
use alloc::vec::Vec;
use zeroize::{Zeroize, Zeroizing};

pub fn secret_field() -> Zeroizing<String> { Zeroizing::new(String::with_capacity(64)) }

pub struct LockState {
    pub mode: SignInMode,
    pub may_reset: bool,
    pub resetting: bool,
    pub issued: Option<SetupCode>,
    pub issued_until: u64,
    pub step: u8,
    pub code: Zeroizing<String>,
    pub password: Zeroizing<String>,
    pub people: Vec<Person>,
    pub sel: usize,
    pub pin: Zeroizing<String>,
    pub msg: String,
    pub err: bool,
    /// Enter was pressed; the check runs after the "Checking" frame is shown.
    pub pending: bool,
    pub shown: bool,
    /// The keyboard is on a power button and not in the field.
    pub button: Option<usize>,
}

impl LockState {
    pub fn reset_fields(&mut self) {
        self.step = 0;
        self.pin.zeroize();
        self.code.zeroize();
        self.password.zeroize();
    }

    pub fn submit(&mut self) {
        if self.pin.is_empty() || self.mode == SignInMode::Blocked { return; }
        if self.mode == SignInMode::EnrollAdmin && !self.resetting && self.step < 2 {
            let field = core::mem::replace(&mut self.pin, secret_field());
            if self.step == 0 { self.code = field; } else { self.password = field; }
            self.step += 1;
            self.msg.clear();
            self.err = false;
        } else {
            self.pending = true;
            self.shown = false;
        }
    }

    /// What the field is for, and the line under it.
    pub fn field(&self) -> (&'static str, &'static str) {
        if self.issued.is_some() {
            ("", tr("Save this code privately. It will be hidden after 60 seconds."))
        } else if self.resetting {
            (tr("Enter recovery code"), tr("Use the separate recovery-code file that came with your installer."))
        } else { match (self.mode, self.step) {
            (SignInMode::EnrollAdmin, 0) => (tr("One-time setup code"), tr("Type the 32-character code from the installer builder, then press Enter.")),
            (SignInMode::EnrollAdmin, 1) => (tr("New administrator password"), tr("Use a unique password, 15 to 64 printable characters.")),
            (SignInMode::EnrollAdmin, _) => (tr("Confirm administrator password"), tr("Retype the password and press Enter to create the administrator.")),
            (SignInMode::Blocked, _) => ("", tr("No usable account data or setup record. Check the disk and installation media.")),
            _ => (tr("Enter password"), tr("Type your password and press Enter  ·  Left and Right switch account")),
        } }
    }

    pub fn reset_link(&self) -> Option<&'static str> {
        if self.issued.is_some() { Some(tr("Hide code and return to setup  ·  Enter")) }
        else if self.resetting { Some(tr("Return to setup  ·  Esc")) }
        else if self.may_reset && self.step == 0 { Some(tr("Reset Setup Code  ·  Tab")) }
        else { None }
    }

    pub fn toggle_reset(&mut self) {
        if self.reset_link().is_none() { return; }
        let enter_reset = self.issued.is_none() && !self.resetting;
        self.issued = None;
        self.resetting = enter_reset;
        self.reset_fields();
        self.msg.clear();
        self.err = false;
    }
}

/// `since`: when it was first shown (0 until the desktop's next tick), `until`: when it goes. `key`: which one it is in the
/// notification centre; `acts`: the words of its buttons.
#[derive(Clone, Default)]
pub struct Toast { pub title: String, pub body: String, pub warn: bool, pub since: u64, pub until: u64, pub key: u64, pub acts: alloc::vec::Vec<String> }
impl Toast {
    /// How high it is: buttons are below what it says.
    pub fn height(&self) -> f32 { TOAST_H + if self.acts.is_empty() { 0.0 } else { BUTTONS_H } }
    /// How long it stays. With something to do about it there is more to read and to decide.
    pub fn stays(&self) -> u64 { if self.acts.is_empty() { TOAST_MS } else { 2 * TOAST_MS } }
    pub fn labels(&self) -> alloc::vec::Vec<&str> { self.acts.iter().map(String::as_str).collect() }
}

pub const TOAST_W: f32 = 340.0;
pub const TOAST_H: f32 = 72.0;
/// What its buttons need below that.
const BUTTONS_H: f32 = 30.0;
pub const TOAST_MS: u64 = 6_000;

pub fn toast_rect(w: f32, t: &Toast) -> crate::desktop::Rect {
    crate::desktop::Rect::new(w - WINDOW_MARGIN - TOAST_W, BAR_H + 10.0, TOAST_W, t.height())
}

/// The toast's shadow: how far below it, and how soft.
const TOAST_SHADOW: (f32, f32) = (4.0, 14.0);
/// What a toast covers, its shadow included (for damage).
/// (As if it had buttons: which one was there a moment ago does not matter then.)
pub fn toast_extent(w: f32) -> crate::desktop::Rect {
    let r = crate::desktop::Rect::new(w - WINDOW_MARGIN - TOAST_W, BAR_H + 10.0, TOAST_W, TOAST_H + BUTTONS_H);
    r.with_shadow(TOAST_SHADOW.0, TOAST_SHADOW.1)
}

/// Blurred, darkened wallpaper for the sign-in screen.
pub fn backdrop(wall: &Canvas) -> Canvas {
    let mut out = Canvas::of_pixels(0, 0, wall.scale(), 0);
    (out.w, out.h, out.pw, out.ph) = (wall.w, wall.h, wall.pw, wall.ph);
    out.px = wall.blur_region(0, 0, wall.w, wall.h, 22).px;
    out.set_clip(None);
    let (over, a) = if wall.strong { (BLACK, 0.8) } else { (NIGHT, 0.38) };
    mix_all(&mut out.px, over, a);
    out
}

pub struct LockGeo {
    pub avatars: Vec<(f32, f32, f32)>,
    pub pill: (f32, f32, f32, f32),
    pub arrow: (f32, f32, f32),
    pub power: [(f32, f32, Power); 3],
}

pub fn layout(w: f32, h: f32, n: usize, sel: usize) -> LockGeo {
    let cx = w * 0.5;
    let ay = h * 0.5 - 4.0;
    let gap = 96.0;
    let x0 = cx - (n.max(1) - 1) as f32 * gap * 0.5;
    let avatars = (0..n).map(|i| (x0 + i as f32 * gap, ay, if i == sel { 38.0 } else { 28.0 })).collect();
    let pill = (cx - 140.0, ay + 118.0, 280.0, 42.0);
    let arrow = (pill.0 + pill.2 - 21.0, pill.1 + 21.0, 15.0);
    let py = h - 92.0;
    let power = [(cx - 110.0, py, Power::Sleep), (cx, py, Power::Restart), (cx + 110.0, py, Power::ShutDown)];
    LockGeo { avatars, pill, arrow, power }
}

pub fn power_name(p: Power) -> &'static str { match p { Power::Sleep => tr("Sleep"), Power::Restart => tr("Restart"), Power::ShutDown => tr("Shut Down") } }

/// "Sun 29 Nov  12:50" -> ("12:50", "Sunday, 29 November").
pub fn split_clock(bar: &str) -> (String, String) { intl::words::long_clock(&crate::theme::locale(), bar).unwrap_or_else(|| (String::from(bar), String::new())) }

fn tracked_centered(cv: &mut Canvas, f: &mut Fonts, face: Face, size: f32, cx: f32, base: f32, s: &str, c: Color, a: f32, tr: f32) {
    let w = f.measure(face, size, s, tr);
    f.draw(cv, face, size, cx - w * 0.5, base, s, c, a, tr);
}

/// The middle of what stands in the corner on the right, and where the signs for the keyboard end there.
pub const STATUS_Y: f32 = 30.0;
pub fn keys_right(w: f32, battery: bool) -> f32 { w - if battery { 96.0 } else { 54.0 } }

pub fn render(cv: &mut Canvas, f: &mut Fonts, bg: &Canvas, l: &LockState, clock: &str, accent: Color, net: u8, battery: Option<(u8, bool)>, keys: (Option<intl::layout::Layout>, bool)) {
    cv.blit_from(bg);
    let (w, h) = (cv.w as f32, cv.h as f32);
    let cx = w * 0.5;

    // Corners: brand top-left, status top-right.
    icons::aurora_mark(cv, 30.0, 30.0, 10.0);
    f.draw(cv, Face::Semibold, T_BODY, 48.0, 34.5, "AuroraOS", ON_GLASS, 0.9, 0.0);
    if let Some(b) = battery { icons::battery(cv, w - 50.0, 24.0, 22.0, 12.0, b, ON_GLASS, 0.9); }
    icons::wifi_expressive(cv, w - if battery.is_some() { 84.0 } else { 42.0 }, 23.0, 14.0, net.min(3) as f32, ON_GLASS, 0.9);

    crate::chrome::keys_signs(cv, f, keys_right(w, battery.is_some()), STATUS_Y, keys);

    let (time, date) = split_clock(clock);
    let heading = match l.mode {
        SignInMode::EnrollAdmin => tr("FIRST-BOOT SETUP"),
        SignInMode::Blocked => tr("SIGN-IN UNAVAILABLE"),
        SignInMode::SignIn => tr("WELCOME BACK"),
    };
    tracked_centered(cv, f, Face::Semibold, 11.5, cx, (h * 0.5 - 226.0).max(58.0), heading, ON_GLASS_DIM, 1.0, 3.2);
    f.draw_centered(cv, Face::Semibold, T_HERO, cx, h * 0.5 - 140.0, &time, WHITE, 0.96);
    f.draw_centered(cv, Face::Regular, T_SECTION, cx, h * 0.5 - 106.0, &date, ON_GLASS, 0.85);

    let g = layout(w, h, l.people.len(), l.sel);
    let (field, help) = l.field();
    if l.mode == SignInMode::EnrollAdmin {
        let title = if l.issued.is_some() { tr("Your new setup code") } else if l.resetting { tr("Reset Setup Code") } else { tr("Create the administrator") };
        f.draw_centered(cv, Face::Semibold, 24.0, cx, h * 0.5 + 40.0, title, WHITE, 1.0);
        if let Some(link) = l.reset_link() {
            f.draw_centered(cv, Face::Semibold, T_SMALL + 1.0, cx, h * 0.5 + 74.0, link, mix(accent, WHITE, 0.28), 1.0);
        } else {
            f.draw_centered(cv, Face::Regular, T_SMALL, cx, h * 0.5 + 74.0, &tf("Step {} of 3  ·  Esc starts over", &[&(l.step + 1)]), ON_GLASS_DIM, 1.0);
        }
    }
    for (i, (ax, ay, r)) in g.avatars.iter().enumerate() {
        let p = &l.people[i];
        if i == l.sel {
            cv.shadow(ax - r, ay - r + 6.0, r * 2.0, r * 2.0, r * 0.62, 14.0, BLACK, 0.45);
            cv.stroke_rrect(ax - r - 4.0, ay - r - 4.0, r * 2.0 + 8.0, r * 2.0 + 8.0, r * 0.66, 1.8, accent, 0.92);
        }
        icons::avatar(cv, f, *ax, *ay, *r, &p.name, p.admin);
        if i != l.sel {
            cv.fill_rrect(ax - r*0.91, ay - r*0.91, r * 1.82, r * 1.82, r * 0.51, NIGHT, 0.20);
            f.draw_centered(cv, Face::Regular, T_SMALL, *ax, ay + r + 18.0, &p.name, ON_GLASS_DIM, 1.0);
        }
    }
    if let Some(p) = l.people.get(l.sel) {
        let ay = g.avatars[l.sel].1;
        let mut name = String::from(&p.name[..1]).to_uppercase();
        name.push_str(&p.name[1..]);
        f.draw_centered(cv, Face::Semibold, 20.0, cx, ay + 82.0, &name, WHITE, 1.0);
        f.draw_centered(cv, Face::Regular, T_SMALL, cx, ay + 101.0, if p.admin { tr("Administrator") } else { tr("Standard user") }, ON_GLASS_DIM, 1.0);
    }

    // PIN pill.
    let (px, py, pw, ph) = g.pill;
    if let Some(code) = &l.issued {
        let width = 550.0f32.min(w - 32.0);
        cv.fill_rrect(cx - width * 0.5, py, width, ph, 12.0, NIGHT, 0.98);
        f.draw_centered(cv, Face::Mono, 24.0, cx, py + 29.0, code.as_str(), WHITE, 1.0);
    } else if l.mode != SignInMode::Blocked {
    if cv.strong { cv.fill_rrect(px, py, pw, ph, ph * 0.5, BLACK, 1.0); } else { cv.fill_rrect(px, py, pw, ph, ph * 0.5, WHITE, 0.13); }
    cv.stroke_rrect(px, py, pw, ph, ph * 0.5, 1.0, WHITE, if l.err { 0.0 } else { 0.24 });
    if l.err { cv.stroke_rrect(px, py, pw, ph, ph * 0.5, 1.4, ROSE, 0.85); }
    let midy = py + ph * 0.5;
    if l.pending {
        let label = if l.resetting { tr("Checking recovery code…") }
            else if l.mode == SignInMode::EnrollAdmin { tr("Creating administrator…") } else { tr("Checking password…") };
        f.draw(cv, Face::Regular, T_BODY, px + 20.0, midy + 4.5, label, ON_GLASS, 0.9, 0.0);
    } else if l.pin.is_empty() {
        f.draw(cv, Face::Regular, T_BODY, px + 20.0, midy + 4.5, field, mix(ON_GLASS_DIM, WHITE, 0.45), 1.0, 0.0);
    } else {
        for i in 0..l.pin.chars().count().min(14) {
            cv.fill_circle(px + 24.0 + i as f32 * 15.0, midy, 4.2, WHITE, 0.95);
        }
    }
    let (ax, ay, ar) = g.arrow;
    let ready = !l.pin.is_empty() && !l.pending;
    cv.fill_circle(ax, ay, ar, if ready { accent } else { WHITE }, if ready { 1.0 } else { 0.16 });
    icons::arrow_right(cv, ax, ay, 16.0, if ready { INK } else { ON_GLASS }, if ready { 1.0 } else { 0.7 });
    }

    let said = told(&l.msg);
    let cap: String = said.chars().take(1).flat_map(|c| c.to_uppercase()).chain(said.chars().skip(1)).collect();
    let (msg, col) = if !l.msg.is_empty() { (cap.as_str(), if l.err { mix(ROSE, WHITE, 0.25) } else { ON_GLASS }) }
        // Nothing else says why the right password is not taken.
        else if keys.1 && l.mode != SignInMode::Blocked && l.issued.is_none() { (tr("Caps Lock is on."), WHITE) }
        else { (help, ON_GLASS_DIM) };
    f.draw_centered(cv, Face::Regular, T_SMALL + 0.5, cx, py + ph + 28.0, msg, col, 1.0);

    // Power buttons, with their names side by side below them.
    let far = g.power.windows(2).map(|p| (p[1].0 - p[0].0).abs()).fold(f32::MAX, f32::min);
    let size = f.alike(Face::Regular, T_SMALL, g.power.iter().map(|p| (power_name(p.2), far)));
    for (i, (bx, by, a)) in g.power.iter().enumerate() {
        cv.fill_circle(*bx, *by, 24.0, WHITE, 0.12);
        cv.stroke_circle(*bx, *by, 23.5, 1.0, WHITE, 0.22);
        match a {
            Power::Sleep => icons::moon(cv, *bx, *by, 22.0, ON_GLASS, 1.0),
            Power::Restart => icons::restart(cv, *bx, *by, 22.0, ON_GLASS, 1.0),
            Power::ShutDown => icons::power(cv, *bx, *by, 22.0, ON_GLASS, 1.0),
        }
        if l.button == Some(i) { cv.stroke_circle(*bx, *by, 28.0, 2.5, WHITE, 1.0); }
        f.draw_centered(cv, Face::Regular, size, *bx, by + 46.0, power_name(*a), ON_GLASS, 0.85);
    }
}

/// Glass toast card under the bar on the right of a screen `sw` pixels wide, drawn `dx` pixels right of its place while
/// it slides. Nothing of it shows on a screen beside that one.
pub fn toast(cv: &mut Canvas, f: &mut Fonts, t: &Toast, accent: Color, dx: f32, sw: usize) {
    let mut r = toast_rect(sw as f32, t);
    r.x += dx;
    if r.x >= sw as f32 { return; }
    cv.within((0, 0, sw, cv.h), |cv| toast_at(cv, f, t, accent, r));
}

fn toast_at(cv: &mut Canvas, f: &mut Fonts, t: &Toast, accent: Color, r: crate::desktop::Rect) {
    let (x, y, w, h) = (r.x, r.y, r.w, r.h);
    cv.shadow(x, y + TOAST_SHADOW.0, w, h, 16.0, TOAST_SHADOW.1, BLACK, 0.40);
    // As it slides in, it blurs what is under it on its own screen, and nothing of a screen beside it.
    let (x0, y0, x1, y1) = (x.max(0.0) as usize, y as usize, (libm::ceilf(x + w) as usize).min(cv.clip().2), libm::ceilf(y + h) as usize);
    let under = cv.blur_region(x0, y0, x1, y1, 14);
    cv.glass_pre(x, y, w, h, 16.0, &under, GLASS_TINT, 0.62);
    cv.stroke_rrect(x, y, w, h, 16.0, 1.0, WHITE, 0.12);
    let (ix, iy) = (x + 34.0, y + TOAST_H * 0.5);
    let c = if t.warn { ROSE } else { accent };
    cv.fill_circle_grad(ix, iy, 19.0, mix(c, WHITE, 0.25), mix(c, BLACK, 0.25), 1.0);
    icons::shield(cv, ix, iy, 20.0, WHITE, 0.95);
    if t.warn {
        cv.line(ix, iy - 5.0, ix, iy + 1.5, 2.2, c, 1.0);
        cv.fill_circle(ix, iy + 5.0, 1.4, c, 1.0);
    } else {
        icons::tick(cv, ix, iy, 10.0, c, 1.0);
    }
    f.draw(cv, Face::Semibold, T_BODY, x + 64.0, y + 29.0, &t.title, ON_GLASS, 1.0, 0.0);
    let mut body = t.body.clone();
    while f.measure(Face::Regular, T_SMALL, &body, 0.0) > w - 84.0 && body.len() > 4 { body.pop(); }
    if body != t.body { body.pop(); body.push('…'); }
    f.draw(cv, Face::Regular, T_SMALL, x + 64.0, y + 48.0, &body, ON_GLASS_DIM, 1.0, 0.0);
    f.draw_right(cv, Face::Regular, 10.5, x + w - 14.0, y + 22.0, tr("now"), ON_GLASS_DIM, 1.0);
    crate::centre::buttons(cv, f, r, &t.labels(), accent);
}
