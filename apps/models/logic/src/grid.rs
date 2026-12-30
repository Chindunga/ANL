//! The grid on the floor below a model: squares as wide as 1, 2 or 5 of the file's own measure, or ten times that, or a tenth, and so on.
//! Its lines go through the file's 0, so that they say where a model is and how large.
use crate::read::Model;

/// How far the floor reaches, where the model reaches 1.
pub const REACH: f32 = 1.9;
/// The floor is a little below the model, so that what stands on it is in front of the lines.
const BELOW: f32 = 0.004;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Grid {
    /// How high the floor is.
    pub height: f32,
    /// Squares from the middle to 1.
    pub squares: f32,
    /// Where the middle of the model is, in squares after a bright line, by the two axes that are not up.
    pub from: [f32; 2],
    /// One line in so many is brighter: those at tens of the measure.
    pub bright: f32,
    /// How wide a square is: 25 with 1 place after the point is 2.5. None if that is no number for people.
    pub side: Option<(i64, u32)>,
}

impl Grid {
    /// Below a model whose third axis is up, or its second.
    pub fn below(m: &Model, z_up: bool) -> Grid {
        // Two to six squares from the middle to the end of the model.
        let least = m.far / 6.0;
        let mut tens = libm::floor(libm::log10(least)) as i32;
        let of = least / ten(tens);
        let mut times = if of <= 1.0 { 1 } else if of <= 2.0 { 2 } else if of <= 5.0 { 5 } else { 10 };
        if times == 10 { (times, tens) = (1, tens + 1); }
        let side = times as f64 * ten(tens);
        let bright = 10.0 / times as f64;
        let up = if z_up { 2 } else { 1 };
        let from = [0, if z_up { 1 } else { 2 }].map(|i| { let at = m.middle[i] / side; (at - libm::floor(at / bright) * bright) as f32 });
        let side = match tens { 0..=9 => Some((times * 10i64.pow(tens as u32), 0)), -4..=-1 => Some((times, tens.unsigned_abs())), _ => None };
        Grid { height: -(m.size[up] as f64 / 2.0 / m.far) as f32 - BELOW, squares: (m.far / (times as f64 * ten(tens))) as f32, from, bright: bright as f32, side }
    }
}
fn ten(n: i32) -> f64 { libm::pow(10.0, n as f64) }
