use super::ToRgb;
use super::icc;
use hayro_syntax::object::Dict;
use hayro_syntax::object::dict::keys::RANGE;

/// AuroraOS: Lab as it is, with its white as the screen's.
#[derive(Debug, Clone)]
pub(crate) struct Lab {
    pub(super) range: [f32; 4],
}

impl Lab {
    pub(super) fn new(dict: &Dict<'_>) -> Option<Self> {
        Some(Self { range: dict.get::<[f32; 4]>(RANGE).unwrap_or([-100.0, 100.0, -100.0, 100.0]) })
    }
}

fn one(c: &[u8]) -> [u8; 3] {
    icc::from_lab(c[0] as f32 * (100.0 / 255.0), c[1] as f32 - 128.0, c[2] as f32 - 128.0)
}

impl ToRgb for Lab {
    fn convert(&self, input: &[u8], output: &mut [u8]) -> Option<()> {
        icc::convert(3, input, output, one);
        Some(())
    }

    fn convert_in_place(&self, input: &mut [u8]) -> Option<()> {
        for c in input.chunks_exact_mut(3) {
            let rgb = one(c);
            c.copy_from_slice(&rgb);
        }
        Some(())
    }
}
