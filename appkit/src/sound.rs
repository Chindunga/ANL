//! Short sounds that an app makes itself (1.15). The part that does not touch the system: what the sound is.
use alloc::vec::Vec;

/// Frames (left and right) in a second.
pub const RATE: u32 = 48_000;

/// A note that is struck `at_ms` after the beginning.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Note { pub at_ms: u32, pub hz: u32 }

/// How loud a note is at first. Four may sound at once.
const LOUD: f64 = 6000.0;
/// It gets quieter by a factor of e in this many frames, and is not heard any more after `LASTS`.
const FALLS: f64 = RATE as f64 * 0.16;
const LASTS: usize = (RATE as usize * 3) / 2;
/// Bits after the point, of the tone and of what it is multiplied with.
const FINE: u32 = 14;
const BY: u32 = 30;

/// A small bell: each note is struck and dies away. 16-bit frames, left and right in turn, as `Cx::sound` and
/// `sound::Stream` take them. Notes are between 20 Hz and 5 kHz.
///
/// Whole numbers do most of it: programs here have no floating-point unit to use.
pub fn bells(notes: &[Note]) -> Vec<i16> {
    let start = |n: &Note| (n.at_ms as usize * RATE as usize) / 1000;
    let len = notes.iter().map(|n| start(n) + LASTS).max().unwrap_or(0);
    let mut out = alloc::vec![0i16; len * 2];
    for n in notes {
        let hz = f64::from(n.hz.clamp(20, 5000));
        // The octave above gives it its colour; it is gone sooner.
        for (hz, loud, falls) in [(hz, LOUD, FALLS), (hz * 2.0, LOUD / 4.0, FALLS / 2.0)] {
            let (sin, cos) = sin_cos(hz * core::f64::consts::TAU / f64::from(RATE));
            let a = 1.0 / falls;
            let r = 1.0 - a + a * a / 2.0;
            // x(k + 1) = 2 r cos(w) x(k) - r² x(k - 1) is a tone that falls by r with each step.
            let (by, less) = ((2.0 * r * cos * (1u64 << BY) as f64) as i64, (r * r * (1u64 << BY) as f64) as i64);
            let (mut was, mut is) = (0i64, (loud * r * sin * (1u64 << FINE) as f64) as i64);
            for f in out[start(n) * 2..].chunks_exact_mut(2).take(LASTS) {
                let v = (was >> FINE) as i16;
                (f[0], f[1]) = (f[0].saturating_add(v), f[1].saturating_add(v));
                (was, is) = (is, (is * by - was * less) >> BY);
            }
        }
    }
    out
}

/// For angles from 0 to a quarter turn.
fn sin_cos(w: f64) -> (f64, f64) {
    let (mut s, mut c, mut t) = (0.0, 0.0, 1.0);
    for k in 0..18 {
        let v = if k & 2 == 0 { t } else { -t };
        if k & 1 == 0 { c += v } else { s += v }
        t *= w / f64::from(k + 1);
    }
    (s, c)
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;

    /// How strong a pitch is in a part of the sound, against all of it.
    fn share(part: &[i16], hz: f64) -> f64 {
        let (mut re, mut im, mut all) = (0.0, 0.0, 0.0);
        for (i, f) in part.chunks_exact(2).enumerate() {
            let (v, w) = (f64::from(f[0]), i as f64 * hz * core::f64::consts::TAU / f64::from(RATE));
            re += v * w.cos(); im += v * w.sin(); all += v * v;
        }
        2.0 * (re * re + im * im) / (all * (part.len() / 2) as f64)
    }

    #[test]
    fn a_note_has_its_pitch_and_dies_away() {
        for hz in [20u32, 131, 880, 1319, 5000] {
            let b = bells(&[Note { at_ms: 0, hz }]);
            assert_eq!(b.len(), LASTS * 2);
            assert!(share(&b[..9600], f64::from(hz)) > 0.85, "{hz} Hz: {}", share(&b[..9600], f64::from(hz)));
            let peak = |s: &[i16]| s.iter().map(|v| v.unsigned_abs()).max().unwrap();
            assert!((5000..7500).contains(&peak(&b)), "{hz} Hz is as loud as {}", peak(&b));
            assert!(peak(&b[b.len() / 2..]) < 100 && peak(&b[b.len() - 200..]) <= 2, "{hz} Hz goes on");
            // It begins from silence, without a click, and is the same on both sides.
            assert_eq!(b[..2], [0, 0]);
            assert!(b.chunks_exact(2).all(|f| f[0] == f[1]));
        }
    }

    #[test]
    fn notes_come_when_they_are_due_and_none_is_too_loud() {
        let b = bells(&[Note { at_ms: 0, hz: 880 }, Note { at_ms: 500, hz: 1319 }]);
        assert_eq!(b.len(), (24_000 + LASTS) * 2);
        assert!(share(&b[..9600], 1319.0) < 0.05 && share(&b[48_000..57_600], 1319.0) > 0.8);
        assert_eq!(bells(&[]), []);
        // Many at once are as loud as can be, and no sample turns over.
        let many = bells(&[Note { at_ms: 0, hz: 500 }; 40]);
        assert!(many.contains(&i16::MAX) && many.contains(&i16::MIN));
        assert!(many.chunks_exact(2).zip(many[2..].chunks_exact(2)).all(|(a, b)| (i32::from(a[0]) - i32::from(b[0])).abs() < 40_000));
    }

    #[test]
    fn the_angles_are_right() {
        for i in 0..=1000 {
            let w = f64::from(i) * core::f64::consts::FRAC_PI_2 / 1000.0;
            let (s, c) = sin_cos(w);
            assert!((s - w.sin()).abs() < 1e-12 && (c - w.cos()).abs() < 1e-12);
        }
    }
}
