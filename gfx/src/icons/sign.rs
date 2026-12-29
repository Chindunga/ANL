//! What stands for an app: an icon of the desktop's own, or the drawing in the app's manifest (`apppkg::icon`).
use super::identity::{app, tile, AppIcon};
use crate::canvas::{mix, sd_rrect, Canvas, Color};
use crate::text::Fonts;
use alloc::sync::Arc;
use apppkg::icon::{self, At, Drawing, Ink, Shape};
use libm::{fabsf, sqrtf};

/// `Plain`: a program that brings no drawing. The colours of its tile follow its name, and on it is the letter it begins with.
#[derive(Clone, Debug, PartialEq)]
pub enum Sign { Own(AppIcon), Plain(u8, char), Drawn(Arc<Drawing>) }

/// The colours such a tile can have. The letter is white: it can be read on each.
const TILES: [(Color, Color); 8] = [(0x6B94CC, 0x36509A), (0xC57694, 0x9C2F60), (0x4E9C87, 0x156557), (0xAF7948, 0xA04A1C),
    (0xA18AD6, 0x5C38A8), (0x748E43, 0x466B20), (0x4B97AE, 0x185E7B), (0xD37A6B, 0x983430)];

impl Sign {
    /// `drawing` is what the app's manifest says; without one, or if it cannot be read here, it is `or`.
    pub fn of(drawing: &str, or: AppIcon) -> Self {
        if drawing.is_empty() { return Sign::Own(or); }
        icon::parse(drawing).map_or(Sign::Own(or), |d| Sign::Drawn(Arc::new(d)))
    }

    /// The same for the program whose package is called `name`: without a drawing it has the colours of its name and the first
    /// letter of its `title`.
    pub fn of_app(drawing: &str, name: &str, title: &str) -> Self {
        let mix = name.bytes().fold(0x811C_9DC5u32, |a, b| (a ^ u32::from(b)).wrapping_mul(0x0100_0193));
        let first = |t: &str| t.chars().find(|c| c.is_alphanumeric()).map(|c| c.to_uppercase().next().unwrap_or(c));
        icon::parse(drawing).map_or_else(|_| match first(title).or_else(|| first(name)) {
            Some(c) => Sign::Plain(((mix ^ mix >> 15) % TILES.len() as u32) as u8, c),
            None => Sign::Own(AppIcon::Program),
        }, |d| Sign::Drawn(Arc::new(d)))
    }

    /// Around a point, `d` points across. A picture of its own is never turned round, whichever way the window is read.
    pub fn draw(&self, cv: &mut Canvas, f: &mut Fonts, cx: f32, cy: f32, d: f32) {
        match self {
            Sign::Own(which) => app(cv, *which, cx, cy, d),
            Sign::Plain(tint, letter) => cv.upright(cx, 0.0, |cv, cx| {
                let (top, bottom) = TILES[*tint as usize % TILES.len()];
                let dark = if cv.strong { 0.4 } else { 0.0 };
                tile(cv, cx, cy, d, mix(top, 0, dark), mix(bottom, 0, dark));
                // (While it grows it has whole steps of size: each is drawn once and kept.)
                let size = (libm::ceilf(d * 1.16) * 0.5).max(6.0);
                f.draw_centered(cv, crate::text::Face::Semibold, size, cx, cy + size * 0.36, letter.encode_utf8(&mut [0; 4]), 0xFBFDFF, 1.0);
            }),
            Sign::Drawn(it) => cv.upright(cx, 0.0, |cv, cx| {
                tile(cv, cx, cy, d, it.top, it.bottom);
                for s in &it.shapes { shape(cv, s, cx - d * 0.5, cy - d * 0.5, d); }
            }),
        }
    }
}

/// How far a point is from what lies between the corners (inside: less than 0).
fn sd_poly(px: f32, py: f32, v: &[(f32, f32)]) -> f32 {
    let (mut near, mut out) = (f32::MAX, true);
    for i in 0..v.len() {
        let (a, b) = (v[i], v[(i + v.len() - 1) % v.len()]);
        let (ex, ey, wx, wy) = (b.0 - a.0, b.1 - a.1, px - a.0, py - a.1);
        let t = ((wx * ex + wy * ey) / (ex * ex + ey * ey).max(1e-9)).clamp(0.0, 1.0);
        let (bx, by) = (wx - ex * t, wy - ey * t);
        near = near.min(bx * bx + by * by);
        let sides = [py >= a.1, py < b.1, ex * wy > ey * wx];
        if sides == [true; 3] || sides == [false; 3] { out = !out; }
    }
    if out { sqrtf(near) } else { -sqrtf(near) }
}

/// One shape on the tile whose upper left corner is at `x`, `y`.
fn shape(cv: &mut Canvas, s: &Shape, x: f32, y: f32, d: f32) {
    let u = d * 0.01;
    let at = |p: At| (x + p.0 as f32 * u, y + p.1 as f32 * u);
    let of = |v: u8| v as f32 * u;
    // A line no thinner than what can still be seen of it.
    let thick = |v: u8| (v as f32 * u).max(0.75);
    let tile = |px: f32, py: f32| sd_rrect(px, py, x, y, d, d, d * 0.28);
    // Within the tile altogether: nothing of it is cut off.
    let whole = |b: (f32, f32, f32, f32)| [(b.0, b.1), (b.2, b.1), (b.0, b.3), (b.2, b.3)].iter().all(|p| tile(p.0, p.1) <= -0.5);
    let mut cut = |b: (f32, f32, f32, f32), ink: Ink, sdf: &dyn Fn(f32, f32) -> f32| {
        let b = (b.0.max(x), b.1.max(y), b.2.min(x + d), b.3.min(y + d));
        cv.shape(b, |px, py| sdf(px, py).max(tile(px, py)), |_, _| ink.rgb, ink.a as f32 / 255.0);
    };
    match *s {
        Shape::Box { at: p, size, r, ink } => {
            let ((bx, by), (w, h), r) = (at(p), (of(size.0), of(size.1)), of(r));
            if whole((bx, by, bx + w, by + h)) { return cv.fill_rrect(bx, by, w, h, r, ink.rgb, ink.a as f32 / 255.0); }
            cut((bx, by, bx + w, by + h), ink, &|px, py| sd_rrect(px, py, bx, by, w, h, r));
        }
        Shape::Frame { at: p, size, r, t, ink } => {
            let ((bx, by), (w, h), r, t) = (at(p), (of(size.0), of(size.1)), of(r), thick(t));
            if whole((bx, by, bx + w, by + h)) { return cv.stroke_rrect(bx, by, w, h, r, t, ink.rgb, ink.a as f32 / 255.0); }
            cut((bx, by, bx + w, by + h), ink, &|px, py| fabsf(sd_rrect(px, py, bx, by, w, h, r) + t * 0.5) - t * 0.5);
        }
        Shape::Disc { at: p, r, ink } => {
            let ((mx, my), r) = (at(p), of(r));
            cut((mx - r, my - r, mx + r, my + r), ink, &|px, py| sqrtf((px - mx) * (px - mx) + (py - my) * (py - my)) - r);
        }
        Shape::Ring { at: p, r, t, ink } => {
            let ((mx, my), r, t) = (at(p), of(r), thick(t));
            cut((mx - r, my - r, mx + r, my + r), ink, &|px, py| fabsf(sqrtf((px - mx) * (px - mx) + (py - my) * (py - my)) - r + t * 0.5) - t * 0.5);
        }
        Shape::Line { from, to, t, ink } => {
            let ((ax, ay), (bx, by), t) = (at(from), at(to), thick(t));
            let (dx, dy, r) = (bx - ax, by - ay, t * 0.5);
            let long = (dx * dx + dy * dy).max(1e-9);
            cut((ax.min(bx) - r, ay.min(by) - r, ax.max(bx) + r, ay.max(by) + r), ink, &|px, py| {
                let k = (((px - ax) * dx + (py - ay) * dy) / long).clamp(0.0, 1.0);
                let (qx, qy) = (px - ax - dx * k, py - ay - dy * k);
                sqrtf(qx * qx + qy * qy) - r
            });
        }
        Shape::Poly { at: ref corners, ink } => {
            let v: alloc::vec::Vec<(f32, f32)> = corners.iter().map(|&p| at(p)).collect();
            let far = |f: fn(f32, f32) -> f32, k: usize| v.iter().map(|p| if k == 0 { p.0 } else { p.1 }).reduce(f).unwrap_or(0.0);
            cut((far(f32::min, 0), far(f32::min, 1), far(f32::max, 0), far(f32::max, 1)), ink, &|px, py| sd_poly(px, py, &v));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scale::Scale;
    use alloc::vec::Vec;

    impl Sign { fn with(self, c: char) -> Self { match self { Sign::Plain(tint, _) => Sign::Plain(tint, c), s => s } } }

    fn fonts() -> Fonts {
        let (r, s) = (include_bytes!("../../../assets/fonts/Inter-Regular-sub.ttf"), include_bytes!("../../../assets/fonts/Inter-SemiBold-sub.ttf"));
        Fonts::new(r, s, r)
    }

    fn at(d: &str, side: usize, x: usize, y: usize) -> u32 {
        let mut cv = Canvas::new(side, side, 0x000000);
        Sign::of(d, AppIcon::Program).draw(&mut cv, &mut fonts(), side as f32 * 0.5, side as f32 * 0.5, side as f32);
        cv.px[y * side + x] & 0xFF_FFFF
    }

    #[test]
    fn shapes_are_where_the_manifest_says_and_never_beside_the_tile() {
        const RED: &str = "#0000FF #0000FF; ";
        for (what, inside, outside) in [
            ("box 20 30 40 20 0 #FF0000", (21, 31), (61, 40)), ("disc 50 50 20 #FF0000", (50, 31), (32, 32)),
            ("ring 50 50 30 10 #FF0000", (50, 25), (50, 50)), ("frame 20 20 60 60 5 8 #FF0000", (23, 50), (50, 50)),
            ("line 20 50 80 50 10 #FF0000", (50, 47), (50, 60)), ("poly 20 80 80 80 50 20 #FF0000", (50, 60), (25, 30)),
            // (Its corners run the other way round, and it is not convex.)
            ("poly 20 20 50 45 80 20 80 80 20 80 #FF0000", (25, 40), (50, 30)),
        ] {
            let d = alloc::format!("{RED}{what}");
            assert_eq!(at(&d, 100, inside.0, inside.1), 0xFF0000, "{what}");
            assert_eq!(at(&d, 100, outside.0, outside.1), 0x0000FF, "{what}");
        }
        // The tile's round corners stay round, whatever is drawn over them.
        for what in ["box 0 0 100 100 0 #FF0000", "poly 0 0 100 0 100 100 0 100 #FF0000", "disc 50 50 100 #FF0000"] {
            let d = alloc::format!("{RED}{what}");
            assert_eq!(at(&d, 100, 50, 50), 0xFF0000, "{what}");
            // (There is only the tile's shadow.)
            for (x, y) in [(0, 0), (99, 0), (0, 99), (99, 99), (5, 5)] { assert_eq!(at(&d, 100, x, y), at("#0000FF #0000FF", 100, x, y), "{what} at {x},{y}"); }
        }
        // Half of what is under it shows through.
        let half = at(&alloc::format!("{RED}box 20 20 60 60 0 #FF000080"), 100, 50, 50);
        assert!((half >> 16).abs_diff(128) < 3 && (half & 0xFF).abs_diff(127) < 3, "{half:06X}");
    }

    #[test]
    fn without_a_drawing_it_is_the_common_icon_and_it_is_never_turned() {
        assert_eq!(Sign::of("", AppIcon::Program), Sign::Own(AppIcon::Program));
        assert_eq!(Sign::of("a star", AppIcon::Terminal), Sign::Own(AppIcon::Terminal));
        let s = Sign::of("#0000FF #0000FF; box 20 20 20 60 0 #FF0000", AppIcon::Program);
        let mut cv = Canvas::new(200, 100, 0);
        cv.turned(200, |cv| s.draw(cv, &mut fonts(), 50.0, 50.0, 100.0));
        // (On the other side, but its box is still on its left.)
        assert_eq!((cv.px[50 * 200 + 130] & 0xFF_FFFF, cv.px[50 * 200 + 170] & 0xFF_FFFF), (0xFF0000, 0x0000FF));
    }

    #[test]
    fn programs_without_a_drawing_are_told_apart_by_their_names() {
        let names = ["appdemo", "sdkdemo", "clipdemo", "menudemo", "notedemo", "paint", "mail", "chess", "radio", "weather", "todo", "maps"];
        let looks: Vec<Sign> = names.iter().map(|n| Sign::of_app("", n, n)).collect();
        assert_eq!(looks[0], Sign::of_app("", "appdemo", "Demo of an app").with('A'), "the colours are those of the name");
        assert!(matches!(looks[0], Sign::Plain(_, 'A')));
        let mut f = fonts();
        for d in [18, 44, 88] {
            let mut of = |s: &Sign| { let mut cv = Canvas::new(d, d, 0); s.draw(&mut cv, &mut f, d as f32 * 0.5, d as f32 * 0.5, d as f32); cv.px };
            let mut seen: Vec<Vec<u32>> = looks.iter().map(&mut of).collect();
            seen.sort(); seen.dedup();
            assert!(seen.len() >= 11, "{} looks of {} names at {d}", seen.len(), names.len());
            let mut tints: Vec<Vec<u32>> = (0..8).map(|k| of(&Sign::Plain(k, 'M'))).collect();
            tints.sort(); tints.dedup();
            assert_eq!(tints.len(), 8);
            // The letter is in the middle: as much of it left and right, above and below.
            let px = of(&Sign::Plain(4, 'H'));
            let white: Vec<(usize, usize)> = (0..d * d).filter(|i| px[*i] & 0xFF_FFFF == 0xFB_FDFF).map(|i| (i % d, i / d)).collect();
            let far = |k: fn(&(usize, usize)) -> usize| (white.iter().map(k).min().unwrap(), white.iter().map(k).max().unwrap());
            for (lo, hi) in [far(|p| p.0), far(|p| p.1)] { assert!((lo + hi + 1).abs_diff(d) <= 2 + d / 40, "{lo}..{hi} of {d}"); }
        }
        // Whatever it is called: other alphabets, signs before the first letter, no letter at all.
        for (title, letter) in [("élan", 'É'), ("  (web) mail", 'W'), ("3D", '3'), ("مذكرات", 'م'), ("ß", 'S'), ("***", 'X')] { assert!(matches!(Sign::of_app("", "x-1", title), Sign::Plain(_, c) if c == letter), "{title}"); }
        assert_eq!(Sign::of_app("", "", "…"), Sign::Own(AppIcon::Program));
        // One that brings a drawing has that.
        assert!(matches!(Sign::of_app("#0000FF #0000FF; box 20 20 20 60 0 #FF0000", "paint", "Paint"), Sign::Drawn(_)));
    }

    #[test]
    fn twice_the_pixels_show_twice_as_much_of_it() {
        let d = Sign::of("#0000FF #0000FF; line 20 20 80 80 3 #FF0000", AppIcon::Program);
        let mut cv = Canvas::of_points(48, 48, Scale::from_percent(200).unwrap(), 0);
        d.draw(&mut cv, &mut fonts(), 24.0, 24.0, 48.0);
        let mut big = Canvas::new(96, 96, 0);
        d.draw(&mut big, &mut fonts(), 48.0, 48.0, 96.0);
        assert!(cv.px.iter().zip(&big.px).filter(|(a, b)| a != b).count() < 700, "the edges of the tile alone may differ");
        assert_eq!(cv.px[48 * 96 + 48], big.px[48 * 96 + 48]);
    }
}
