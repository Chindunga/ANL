//! How many pixels a point is wide and high. All of the desktop counts in points: where windows are, how large a letter is,
//! what is damaged. A [`crate::canvas::Canvas`] knows its scale and draws in pixels, so that on a screen with small pixels
//! everything has the size it should have and is as sharp as the screen allows.
//!
//! Scales go in quarters. With one that is no whole number the edge of a point can lie inside a pixel: what is drawn with
//! smooth edges stays where it is, other edges go to the nearest pixel, and areas that are drawn or presented again are taken a
//! pixel larger (`reach`), so that nobody has to know which way each was rounded.

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Scale(u8);

impl Default for Scale { fn default() -> Scale { Scale::ONE } }

impl Scale {
    pub const ONE: Scale = Scale(4);
    pub const TWO: Scale = Scale(8);
    /// What can be chosen, in percent.
    pub const PERCENT: [u32; 7] = [100, 125, 150, 175, 200, 250, 300];

    pub fn from_percent(p: u32) -> Option<Scale> { Self::PERCENT.contains(&p).then(|| Scale((p / 25) as u8)) }
    pub fn percent(self) -> u32 { self.0 as u32 * 25 }
    pub fn times(self) -> f32 { self.0 as f32 * 0.25 }
    pub fn is_whole(self) -> bool { self.0 % 4 == 0 }

    /// How many points it takes to cover so many pixels.
    pub fn points(self, px: usize) -> usize { (px * 4).div_ceil(self.0 as usize) }
    /// Whether an edge at this pixel is one between two points, too.
    pub fn meets(self, px: usize) -> bool { px * 4 % self.0 as usize == 0 }
    /// How many pixels something of so many points has.
    pub fn px(self, points: usize) -> usize { (points * self.0 as usize).div_ceil(4) }
    /// The pixel a point begins in, the one after the last it ends in, and the one its edge is nearest to.
    pub fn first(self, v: i32) -> i32 { (v * self.0 as i32).div_euclid(4) }
    pub fn after(self, v: i32) -> i32 { -(-v * self.0 as i32).div_euclid(4) }
    pub fn near(self, v: i32) -> i32 { (v * self.0 as i32 + 2).div_euclid(4) }
    /// The point a pixel is in, and the one after the last that the pixels before this one touch.
    pub fn point(self, px: i32) -> i32 { (px * 4).div_euclid(self.0 as i32) }
    pub fn point_after(self, px: i32) -> i32 { -(-px * 4).div_euclid(self.0 as i32) }
    /// The pixels that something between two points can touch.
    pub fn reach(self, a: i32, b: i32) -> (i32, i32) { let by = i32::from(!self.is_whole()); (self.first(a) - by, self.after(b) + by) }

    /// The scale that gives a screen of so many pixels about the size of things that they have on common ones. `mm`: how large its
    /// picture is, if it says so ([`crate::edid::Monitor::size`]).
    pub fn for_screen(w: usize, h: usize, mm: Option<(u16, u16)>) -> Scale {
        // Points to an inch: a laptop is nearer to the eyes than a monitor. What is larger than 40 inches is seen from farther
        // away than any rule knows, so that its pixels say more than its size.
        let across = mm.map_or(0, |(a, b)| a as u32 * a as u32 + b as u32 * b as u32);
        let points = match across { 1..=209_000 => 135, 209_001..=1_032_000 => 110, _ => {
            // Those with this many rows are laptops with small pixels, or 4K monitors.
            return Scale(match w.min(h) { 0..=1599 => 4, 1600..=1999 => 6, 2000..=2879 => 8, _ => 12 });
        } };
        let long = mm.map_or(1, |(a, b)| a.max(b).max(1) as u32);
        let percent = w.max(h).min(100_000) as u32 * 2540 / (long * points);
        Self::PERCENT.iter().filter_map(|&p| Self::from_percent(p)).min_by_key(|s| s.percent().abs_diff(percent)).unwrap_or(Scale::ONE)
    }
    /// The largest scale up to this one that leaves a desktop to work on (`LEAST` points) and with which every one of `edges`, in
    /// pixels, is an edge of points, too: where one output ends and the next begins in the picture.
    pub fn fitting(self, w: usize, h: usize, edges: &[usize]) -> Scale {
        Self::PERCENT.iter().rev().filter_map(|&p| Scale::from_percent(p)).filter(|s| *s <= self)
            .find(|s| s.points(w) >= Self::LEAST.0 && s.points(h) >= Self::LEAST.1 && edges.iter().all(|&e| s.meets(e))).unwrap_or(Scale::ONE)
    }
    /// The smallest desktop the windows and panels are made for.
    pub const LEAST: (usize, usize) = (1024, 640);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn points_and_pixels() {
        for p in Scale::PERCENT {
            let s = Scale::from_percent(p).unwrap();
            assert_eq!(s.percent(), p);
            for v in -300..300i32 {
                let at = v as f64 * s.times() as f64;
                assert_eq!((s.first(v), s.after(v)), (at.floor() as i32, at.ceil() as i32));
                assert!((s.near(v) as f64 - at).abs() <= 0.5);
                let at = v as f64 / s.times() as f64;
                assert_eq!((s.point(v), s.point_after(v)), (at.floor() as i32, at.ceil() as i32));
            }
            for n in 0..400usize {
                // So many points cover the pixels, and one less does not.
                let k = s.points(n);
                assert!(s.px(k) >= n && (k == 0 || (k - 1) as f32 * s.times() < n as f32), "{p}% {n}");
                assert!((n..=n + usize::from(!s.is_whole())).contains(&s.points(s.px(n))));
                // Whatever is between two points lies in what they reach.
                let (a, b) = s.reach(n as i32, n as i32 + 3);
                assert!(a <= s.near(n as i32) && s.near(n as i32 + 3) <= b);
            }
        }
        assert_eq!(Scale::from_percent(110), None);
        assert_eq!(Scale::ONE.reach(3, 9), (3, 9));
        assert_eq!(Scale::TWO.reach(3, 9), (6, 18));
    }

    #[test]
    fn a_screen_gets_the_scale_it_needs() {
        for ((w, h), p) in [((800, 600), 100), ((1366, 768), 100), ((1920, 1080), 100), ((1920, 1200), 100), ((2560, 1440), 100), ((2560, 1600), 150), ((2880, 1800), 150), ((3840, 2160), 200), ((5120, 2880), 300)] {
            let s = Scale::for_screen(w, h, None);
            assert_eq!(s.percent(), p, "{w}x{h}");
            assert_eq!(s.fitting(w, h, &[]), s, "{w}x{h}");
        }
        // One that says how large it is: laptops from 13 to 17 inches, monitors from 22 to 34, and a television.
        for ((w, h), mm, p) in [((2560, 1600), (286, 179), 175), ((1920, 1080), (309, 174), 125), ((1920, 1080), (344, 194), 100), ((3840, 2160), (294, 165), 250), ((3456, 2234), (345, 223), 200),
            ((3840, 2400), (366, 229), 200), ((1920, 1080), (477, 268), 100), ((1920, 1080), (598, 336), 100), ((2560, 1440), (597, 336), 100), ((3840, 2160), (597, 336), 150), ((3840, 2160), (697, 392), 125),
            ((5120, 2880), (597, 336), 200), ((3440, 1440), (800, 335), 100), ((2560, 1600), (641, 401), 100), ((3840, 2160), (1210, 680), 200), ((1920, 1080), (1600, 900), 100), ((1440, 2560), (336, 597), 100)] {
            assert_eq!(Scale::for_screen(w, h, Some(mm)).percent(), p, "{w}x{h} on {mm:?}");
        }
        for (w, h, mm) in [(0, 0, (0, 0)), (usize::MAX >> 40, 1, (60, 40)), (100_000, 100_000, (3500, 3500)), (320, 200, (60, 3500))] { Scale::for_screen(w, h, Some(mm)); }
        let at = |p, w, h, edges: &[usize]| Scale::from_percent(p).unwrap().fitting(w, h, edges).percent();
        // Never so large that windows do not fit.
        assert_eq!((at(300, 1280, 800, &[]), at(300, 1920, 1080, &[]), at(200, 640, 480, &[])), (125, 150, 100));
        // Another output begins after 2560 pixels: not at 150 %, which has no point there.
        assert_eq!((at(150, 2560, 1600, &[2560]), at(150, 2880, 1800, &[2880]), at(200, 2560, 1601, &[2560, 3583])), (125, 150, 100));
    }
}
