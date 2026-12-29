//! Where a model is looked at from. It turns around its middle; the eye stays where it is.

/// How far the eye is from the middle of the model, which reaches 1 in every direction.
const EYE: f32 = 4.2;
/// Depths are between these distances from the eye.
const NEAR: f32 = EYE - 1.02;
const FAR: f32 = EYE + 1.02;
/// Largest and smallest, 1 being all of the model in the window.
const MOST: f32 = 60.0;
const LEAST: f32 = 0.4;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct View {
    /// Around the axis that is up, and then towards the eye; radians.
    pub turn: f32, pub tilt: f32,
    pub large: f32,
    /// Where the middle of the model is in the picture: from -1 to 1 across its shorter side, x to the right and y upwards.
    pub at: (f32, f32),
    pub z_up: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side { Corner, Front, Right, Top }

const QUARTER: f32 = core::f32::consts::FRAC_PI_2;

impl View {
    pub fn whole(z_up: bool) -> View { View { turn: 0.0, tilt: 0.0, large: 1.0, at: (0.0, 0.0), z_up }.from(Side::Corner) }
    /// All of it, from one side.
    #[must_use]
    pub fn from(self, s: Side) -> View {
        let (turn, tilt) = match s { Side::Corner => (-0.6, 0.45), Side::Front => (0.0, 0.0), Side::Right => (-QUARTER, 0.0), Side::Top => (0.0, QUARTER) };
        View { turn, tilt, large: 1.0, at: (0.0, 0.0), ..self }
    }
    /// The hand went so many points across and down, and the model with it.
    #[must_use]
    pub fn turned(self, dx: f32, dy: f32) -> View {
        const POINT: f32 = 0.009;
        View { turn: (self.turn + dx * POINT) % (4.0 * QUARTER), tilt: (self.tilt + dy * POINT).clamp(-QUARTER, QUARTER), ..self }
    }
    /// So many pixels along, in a picture of this size.
    #[must_use]
    pub fn moved(self, dx: f32, dy: f32, size: (u32, u32)) -> View {
        let half = size.0.min(size.1).max(1) as f32 / 2.0;
        View { at: (self.at.0 + dx / half, self.at.1 - dy / half), ..self }.near()
    }
    /// So many times as large, with what is at the pixel `on` staying there.
    #[must_use]
    pub fn zoomed(self, by: f32, on: (f32, f32), size: (u32, u32)) -> View {
        let half = size.0.min(size.1).max(1) as f32 / 2.0;
        let on = ((on.0 - size.0 as f32 / 2.0) / half, (size.1 as f32 / 2.0 - on.1) / half);
        let large = (self.large * by).clamp(LEAST, MOST);
        let by = large / self.large;
        View { large, at: (on.0 - (on.0 - self.at.0) * by, on.1 - (on.1 - self.at.1) * by), ..self }.near()
    }
    /// Some of it stays in the picture.
    fn near(self) -> View { let far = self.large + 0.5; View { at: (self.at.0.clamp(-far, far), self.at.1.clamp(-far, far)), ..self } }

    /// The model's axes as the eye has them: to the right, up, and towards it.
    fn axes(&self) -> [[f32; 3]; 3] {
        let ((s, c), (t, u)) = (libm::sincosf(self.turn), libm::sincosf(self.tilt));
        // With y up; for z up, what is behind is y and what is up is z.
        let rows = [[c, 0.0, s], [s * t, u, -c * t], [-s * u, t, c * u]];
        if self.z_up { rows.map(|[x, y, z]| [x, -z, y]) } else { rows }
    }

    /// What the shaders take: the matrix that puts a corner into a picture of this size, then the three axes, with the distance of the eye
    /// beside the last, then a colour.
    pub fn constants(&self, size: (u32, u32), color: [f32; 4]) -> [u8; 128] {
        let [right, up, front] = self.axes();
        let shorter = size.0.min(size.1).max(1) as f32;
        let (w, h) = (shorter / size.0.max(1) as f32, shorter / size.1.max(1) as f32);
        // So that a ball of 1 just fits.
        let fits = libm::sqrtf(EYE * EYE - 1.0) * 0.97 * self.large;
        let deep = FAR / (FAR - NEAR);
        // Rows of the matrix. The last is how far something is from the eye.
        let away = [-front[0], -front[1], -front[2], EYE];
        let one = |axis: [f32; 3], k: f32, at: f32| -> [f32; 4] { core::array::from_fn(|i| if i < 3 { axis[i] * k + away[i] * at } else { EYE * at }) };
        let rows = [one(right, fits * w, self.at.0 * w), one(up, -fits * h, -self.at.1 * h), core::array::from_fn(|i| deep * (away[i] - if i == 3 { NEAR } else { 0.0 })), away];
        let mut all = [0.0f32; 32];
        // A matrix goes column by column.
        for (r, row) in rows.iter().enumerate() { for (c, v) in row.iter().enumerate() { all[c * 4 + r] = *v; } }
        for (n, axis) in [right, up, front].iter().enumerate() { all[16 + n * 4..19 + n * 4].copy_from_slice(axis); }
        all[27] = EYE;
        all[28..].copy_from_slice(&color);
        let mut b = [0; 128];
        for (to, v) in b.chunks_exact_mut(4).zip(all) { to.copy_from_slice(&v.to_le_bytes()); }
        b
    }
}

/// A colour of the screen, 0xRRGGBB, as light: what the shaders count with.
pub fn light(rgb: u32) -> [f32; 3] {
    [16, 8, 0].map(|at| { let v = (rgb >> at & 0xFF) as f32 / 255.0; if v <= 0.04045 { v / 12.92 } else { libm::powf((v + 0.055) / 1.055, 2.4) } })
}
