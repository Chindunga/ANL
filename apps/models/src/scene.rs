//! What the worker holds for the window: pipelines, images as large as the picture, and the model's corners. Everything here is
//! only asked for; the pixels come later (`Gpu::step`).
use crate::Gpu;
use alloc::vec::Vec;
use aurora_sdk::gpu::*;
use models_logic::grid::Grid;
use models_logic::pace::{coarse, Detail};
use models_logic::view::{light, View};

/// `glslangValidator` and `spirv-opt` made them from the files beside them; `model.vert` says how.
static MODEL: [&[u8]; 2] = [include_bytes!("model.vert.spv"), include_bytes!("model.frag.spv")];
static WHOLE: &[u8] = include_bytes!("whole.vert.spv");
static BEHIND: &[u8] = include_bytes!("behind.frag.spv");
static GRID: [&[u8]; 2] = [include_bytes!("grid.vert.spv"), include_bytes!("grid.frag.spv")];
/// Its floor has as many triangles as `grid.vert` says.
const GRID_CORNERS: u32 = 24 * 3;

/// Of the model, and of what is behind it at the top and below; how much lighter that is in the middle. Of the grid, and how much of it is seen.
#[derive(Clone, Copy, PartialEq)]
pub struct Colors { pub model: u32, pub above: u32, pub below: u32, pub middle: f32, pub grid: u32, pub seen: f32 }
pub const DARK: Colors = Colors { model: 0xA9BCD0, above: 0x2C323B, below: 0x14161A, middle: 0.35, grid: 0xC8D4E2, seen: 0.42 };
pub const LIGHT: Colors = Colors { model: 0x9DB4CC, above: 0xE9EDF2, below: 0xB9C2CD, middle: 0.12, grid: 0x3A4654, seen: 0.6 };

pub struct Scene {
    /// The model, what is behind it and the grid, with a sample for each pixel and with four.
    draws: [[Pipeline; 3]; 2],
    /// The picture that is drawn in, and how near things are in it.
    images: Option<(Image, Image)>,
    /// The finest picture there is memory for.
    pub finest: (u32, u32),
    /// How many of its pixels a point is wide.
    pub point: f32,
    corners: Option<(Buffer, u32)>,
}

impl Scene {
    pub fn new(gpu: &mut Gpu) -> Scene {
        let corner = VertexBuffer { stride: 16, per_copy: false, attributes: Vec::from([Attribute { location: 0, offset: 0, format: VertexFormat::Float(3) }, Attribute { location: 1, offset: 12, format: VertexFormat::Snorm8x4 }]) };
        let draws = [Samples::One, Samples::Four].map(|samples| {
            let flat = Drawing { space: ColorSpace::Srgb, samples, ..Drawing::new(Format::Bgra8) };
            let solid = Drawing { buffers: Vec::from([corner.clone()]), depth: Some(Depth { compare: Compare::Less, write: true }), ..flat.clone() };
            // (In front of the model where it is seen from below.)
            let lines = Drawing { depth: Some(Depth { compare: Compare::Less, write: false }), blend: ColorBlend::Over, ..flat.clone() };
            [(MODEL[0], MODEL[1], solid), (WHOLE, BEHIND, flat), (GRID[0], GRID[1], lines)].map(|(v, f, how)| gpu.render((v, "main"), (f, "main"), how))
        });
        Scene { draws, images: None, finest: (0, 0), point: 1.0, corners: None }
    }

    /// Room for pictures of this size.
    pub fn fit(&mut self, gpu: &mut Gpu, finest: (u32, u32)) {
        if let Some((color, depth)) = self.images.take() { gpu.drop_image(color); gpu.drop_image(depth); }
        (self.images, self.finest) = (Some((gpu.image(finest.0, finest.1, Format::Bgra8), gpu.depth_image(finest.0, finest.1))), finest);
    }

    /// Room for the corners of another model, in place of the one before.
    pub fn model(&mut self, gpu: &mut Gpu, bytes: usize) -> Buffer {
        if let Some((b, _)) = self.corners.take() { gpu.drop_buffer(b); }
        let b = gpu.buffer(bytes as u32, Kind::Vertex);
        self.corners = Some((b, (bytes / models_logic::read::CORNER) as u32));
        b
    }

    /// Asks for a picture, and says how large it will be.
    pub fn draw(&self, gpu: &mut Gpu, v: &View, d: Detail, c: &Colors, grid: Option<&Grid>) -> Option<(Reading, (u32, u32))> {
        let ((color, depth), (corners, count)) = (self.images?, self.corners?);
        let (size, n) = if let Detail::Coarse(n) = d { (coarse(self.finest, n), n) } else { (self.finest, 1) };
        let area = Area::new(0, 0, size.0 as usize, size.1 as usize).ok()?;
        // (Four samples for a pixel are the pass's own, and so are their depths.)
        let smooth = d == Detail::Smooth;
        let [solid, flat, lines] = self.draws[smooth as usize];
        let floats = |all: &[f32]| all.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>();
        let ([r, g, b], [x, y, z]) = (light(c.above), light(c.below));
        let place = Viewport::whole(size.0, size.1);
        let behind = Draw { push: floats(&[r, g, b, c.middle, x, y, z, 1.0]), ..Draw::new(flat, place, 0..3) };
        let [r, g, b] = light(c.model);
        let model = Draw { push: v.constants(size, [r, g, b, 1.0]).into(), vertices: Vec::from([(corners, 0)]), ..Draw::new(solid, place, 0..count) };
        let [r, g, b] = light(c.grid);
        // A line is as wide as a pixel at least; where that is more than it should be, it is fainter.
        let wide = self.point / n as f32;
        let floor = grid.map(|of| Draw { push: v.floor(size, of, [r, g, b, c.seen * wide.clamp(0.35, 1.0)], wide.max(1.0)).into(), ..Draw::new(lines, place, 0..GRID_CORNERS) });
        gpu.pass(Pass { depth_image: (!smooth).then_some(depth), color: Load::Clear([0.0; 4]), space: ColorSpace::Srgb, depth: Load::Clear(1.0), draws: [behind, model].into_iter().chain(floor).collect(), ..Pass::new(color, area) });
        Some((gpu.download(color, area), size))
    }
}
