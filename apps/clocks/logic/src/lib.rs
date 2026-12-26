//! The Clock app without its window: a stopwatch, a timer, how times are read and written, and large digits.
//! Times are milliseconds of a clock that only goes forward.
#![cfg_attr(not(test), no_std)]
extern crate alloc;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// The longest timer: 99:59:59.
pub const LONGEST: u64 = 359_999_000;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Stopwatch { since: Option<u64>, before: u64, laps: Vec<u64> }

impl Stopwatch {
    pub fn runs(&self) -> bool { self.since.is_some() }
    pub fn shows(&self, now: u64) -> u64 { self.before + self.since.map_or(0, |s| now.saturating_sub(s)) }
    /// Starts it, or stops it.
    pub fn press(&mut self, now: u64) { (self.before, self.since) = (self.shows(now), if self.runs() { None } else { Some(now) }); }
    /// Notes the time so far; the watch goes on.
    pub fn lap(&mut self, now: u64) { if self.runs() && self.laps.len() < 999 { self.laps.push(self.shows(now)); } }
    pub fn clear(&mut self) { *self = Stopwatch::default(); }
    /// The rounds, the newest first: which one, how long it took, and the time at its end.
    pub fn laps(&self) -> impl Iterator<Item = (usize, u64, u64)> + '_ {
        self.laps.iter().enumerate().rev().map(|(i, &t)| (i + 1, t - if i > 0 { self.laps[i - 1] } else { 0 }, t))
    }
}

/// A timer: set to a time, running or held, and over once.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Timer { ends: Option<u64>, left: u64, set: u64 }

impl Timer {
    pub fn runs(&self) -> bool { self.ends.is_some() }
    pub fn held(&self) -> bool { self.ends.is_none() && self.left > 0 }
    /// What it was set to.
    pub fn set_to(&self) -> u64 { self.set }
    pub fn start(&mut self, now: u64, ms: u64) { let ms = ms.clamp(1000, LONGEST); *self = Timer { ends: Some(now + ms), left: ms, set: ms }; }
    pub fn left(&self, now: u64) -> u64 { self.ends.map_or(self.left, |e| e.saturating_sub(now)) }
    pub fn hold(&mut self, now: u64) { self.left = self.left(now); self.ends = None; }
    pub fn go_on(&mut self, now: u64) { if self.held() { self.ends = Some(now + self.left); } }
    pub fn clear(&mut self) { *self = Timer::default(); }
    /// True the one time that it has run out.
    pub fn over(&mut self, now: u64) -> bool {
        let over = self.ends.is_some_and(|e| now >= e);
        if over { (self.ends, self.left) = (None, 0); }
        over
    }
}

/// `5` is five minutes, `1:30` a minute and a half, `1:00:00` an hour; `90 s`, `2 h`, `1h 20m` say it with letters.
pub fn read(text: &str) -> Option<u64> {
    let t = text.trim().to_ascii_lowercase();
    if t.is_empty() || t.len() > 24 { return None; }
    let seconds = if t.contains(':') {
        let p: Vec<u64> = t.split(':').map(|n| (!n.is_empty() && n.len() <= 3 && n.bytes().all(|b| b.is_ascii_digit())).then(|| n.parse().ok()).flatten()).collect::<Option<_>>()?;
        match p[..] { [m, s] if s < 60 => m * 60 + s, [h, m, s] if m < 60 && s < 60 => h * 3600 + m * 60 + s, _ => return None }
    } else {
        let (mut sum, mut n, mut last) = (0u64, None::<u64>, u64::MAX);
        for c in t.chars() {
            match c {
                '0'..='9' => n = Some(n.unwrap_or(0).checked_mul(10)? + (c as u64 - 48)),
                ' ' => {}
                // Each only once, and the longer ones first.
                'h' | 'm' | 's' => {
                    let unit = match c { 'h' => 3600, 'm' => 60, _ => 1 };
                    if unit >= last { return None; }
                    sum = sum.checked_add(n.take()?.checked_mul(unit)?)?;
                    last = unit;
                }
                _ => return None,
            }
        }
        // A bare number is minutes, but nothing after letters.
        match n { Some(n) if last == u64::MAX => n.checked_mul(60)?, Some(_) => return None, None => sum }
    };
    (seconds > 0 && seconds <= LONGEST / 1000).then_some(seconds * 1000)
}

/// `0:05`, `12:34`, `1:02:03`; with tenths for a stopwatch.
pub fn written(ms: u64, tenths: bool) -> String {
    let s = ms / 1000;
    let mut t = if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60) } else { format!("{}:{:02}", s / 60, s % 60) };
    if tenths { t.push_str(&format!(".{}", ms / 100 % 10)); }
    t
}
/// What a running timer shows: it says 0 only when it is over.
pub fn left_written(ms: u64) -> String { written(ms.div_ceil(1000) * 1000, false) }

/// `+1:30`, `-5:00`, or nothing for the same time: how far another place's clock is from here, in minutes.
pub fn apart(minutes: i64) -> String {
    match minutes { 0 => String::from("the same time"), m => format!("{}{}:{:02}", if m > 0 { "+" } else { "\u{2212}" }, m.abs() / 60, m.abs() % 60) }
}

/// Large digits, as a clock has them: `text` of `0-9 : .`, `h` pixels high, `ink` on `paper` with what is not lit in `dim`.
/// The pixels, the width and the height.
pub fn digits(text: &str, h: usize, ink: u32, dim: u32, paper: u32) -> (Vec<u32>, usize, usize) {
    // Top, upper right, lower right, bottom, lower left, upper left, middle.
    const LIT: [u8; 10] = [0b0111111, 0b0000110, 0b1011011, 0b1001111, 0b1100110, 0b1101101, 0b1111101, 0b0000111, 0b1111111, 0b1101111];
    let h = h.clamp(14, 400);
    let (w, t, gap) = (h * 5 / 9, h / 9, h / 7);
    let wide = |c: char| if c.is_ascii_digit() { w } else { t };
    let width = text.chars().map(|c| wide(c) + gap).sum::<usize>().saturating_sub(gap).max(1);
    let mut px = alloc::vec![paper; width * h];
    let mut fill = |x: usize, y: usize, fw: usize, fh: usize, c: u32| for row in y..(y + fh).min(h) { let at = row * width; px[(at + x).min(at + width)..(at + x + fw).min(at + width)].fill(c); };
    let mut x = 0;
    for c in text.chars() {
        if let Some(d) = c.to_digit(10) {
            let (half, g) = ((h - 3 * t) / 2, (t / 5).max(1));
            let (low, side) = (t + half, w - t);
            let bars = [(t, 0, w - 2 * t, t), (side, t, t, half), (side, low + t, t, h - low - 2 * t), (t, h - t, w - 2 * t, t), (0, low + t, t, h - low - 2 * t), (0, t, t, half), (t, low, w - 2 * t, t)];
            // Those that are not lit first: the lit ones lie over their ends.
            for on in [false, true] {
                for (i, (bx, by, bw, bh)) in bars.into_iter().enumerate() {
                    if (LIT[d as usize] >> i & 1 == 1) != on { continue; }
                    let across = bw > bh;
                    if across { fill(x + bx + g, by, bw - 2 * g, bh, if on { ink } else { dim }); } else { fill(x + bx, by + g, bw, bh.saturating_sub(2 * g), if on { ink } else { dim }); }
                }
            }
        } else if c == ':' {
            for y in [h / 3 - t / 2, h * 2 / 3 - t / 2] { fill(x, y, t, t, ink); }
        } else if c == '.' { fill(x, h - t, t, t, ink); }
        x += wide(c) + gap;
    }
    (px, width, h)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stopwatch() {
        let mut s = Stopwatch::default();
        assert_eq!((s.shows(5), s.runs()), (0, false));
        s.lap(5);
        s.press(1000);
        s.lap(3500);
        s.lap(4000);
        assert_eq!((s.shows(4200), s.laps().collect::<Vec<_>>()), (3200, vec![(2, 500, 3000), (1, 2500, 2500)]));
        s.press(4200);
        assert_eq!((s.shows(99_000), s.runs()), (3200, false));
        s.press(100_000);
        assert_eq!(s.shows(100_300), 3500);
        // A clock that would go backwards does not take anything away.
        assert_eq!(s.shows(50), 3200);
        s.clear();
        assert_eq!(s, Stopwatch::default());
    }

    #[test]
    fn a_timer() {
        let mut t = Timer::default();
        assert!(!t.over(5) && !t.runs() && !t.held());
        t.start(1000, 60_000);
        assert_eq!((t.left(31_000), t.runs(), t.over(60_999)), (30_000, true, false));
        t.hold(31_000);
        assert_eq!((t.left(90_000), t.held(), t.over(90_000)), (30_000, true, false));
        t.go_on(100_000);
        assert!(!t.over(129_999) && t.over(130_000) && !t.over(130_001) && !t.held() && t.set_to() == 60_000);
        t.go_on(140_000);
        assert!(!t.runs());
        t.start(0, u64::MAX);
        assert_eq!(t.left(0), LONGEST);
    }

    #[test]
    fn times_typed() {
        for (t, s) in [("5", 300), (" 90 s ", 90), ("1:30", 90), ("0:05", 5), ("1:00:00", 3600), ("90:00", 5400), ("2h", 7200), ("1h 20m", 4800), ("1H20M5S", 4805), ("99:59:59", 359_999), ("10 m", 600)] {
            assert_eq!(read(t), Some(s * 1000), "{t}");
        }
        for t in ["", " ", "0", "0:00", "1:60", "1:2:3:4", "1:", ":30", "-5", "5x", "5m 1h", "5m 5m", "5m 5", "m", "100:00:00", "99999999999999999999", "1:-1", "1.5", "+5", "1: 5"] { assert_eq!(read(t), None, "{t}"); }
    }

    #[test]
    fn times_written() {
        assert_eq!((written(5000, false), written(754_321, true), written(3_723_000, false)), ("0:05".into(), "12:34.3".into(), "1:02:03".into()));
        assert_eq!((left_written(1), left_written(1000), left_written(1001), left_written(0)), ("0:01".into(), "0:01".into(), "0:02".into(), "0:00".into()));
        assert_eq!((apart(0), apart(90), apart(-300), apart(-30)), ("the same time".into(), "+1:30".into(), "\u{2212}5:00".into(), "\u{2212}0:30".into()));
        for s in [1, 59, 60, 61, 3599, 3600, 359_999] { assert_eq!(read(&written(s * 1000, false)), Some(s * 1000)); }
    }

    #[test]
    fn large_digits() {
        for h in [0, 14, 15, 33, 60, 97, 1000] {
            let mut seen = Vec::new();
            for d in 0..10 {
                let (px, w, hh) = digits(&d.to_string(), h, 1, 2, 3);
                assert_eq!(px.len(), w * hh);
                assert!(px.iter().all(|p| (1..=3).contains(p)) && !seen.contains(&px), "{d} at {h}");
                seen.push(px);
            }
            let (px, w, hh) = digits("12:34:56.7", h, 1, 2, 3);
            assert!(px.len() == w * hh && px.contains(&1));
        }
        assert_eq!(digits("", 20, 1, 2, 3).1, 1);
        // An 8 has all of it lit.
        assert!(!digits("8", 45, 1, 2, 3).0.contains(&2));
    }
}
