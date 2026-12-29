//! What the worker holds for the window: pipelines, images as large as the picture, and the model's corners. Everything here is
//! only asked for; the pixels come later (`Gpu::step`).
use crate::Gpu;
use alloc::vec::Vec;
use aurora_sdk::gpu::*;
use models_logic::pace::{coarse, Detail};
use models_logic::view::{light, View};

/// `glslangValidator` and `spirv-opt` made them from the files beside them; `model.vert` says how.
static MODEL: [&[u8]; 2] = [include_bytes!("model.vert.spv"), include_bytes!("model.frag.spv")];
static WHOLE: &[u8] = include_bytes!("whole.vert.spv");
static BEHIND: &[u8] = include_bytes!("behind.frag.spv");
static SMOOTH: &[u8] = include_bytes!("smooth.frag.spv");

/// Of the model, and of what is behind it at the top and below; how much lighter that is in the middle.
#[derive(Clone, Copy, PartialEq)]
pub struct Colors { pub model: u32, pub above: u32, pub below: u32, pub middle: f32 }
pub const DARK: Colors = Colors { model: 0xA9BCD0, above: 0x2C323B, below: 0x14161A, middle: 0.35 };
pub const LIGHT: Colors = Colors { model: 0x9DB4CC, above: 0xE9EDF2, below: 0xB9C2CD, middle: 0.12 };

pub struct Scene {
    model: Pipeline, behind: Pipeline, smooth: Pipeline,
    /// The picture that is drawn in, how near things are in it, and one of a quarter of its pixels for the smooth one.
    images: Option<(Image, Image, Option<(Image, Group)>)>,
    /// The finest picture there is memory for.
    pub finest: (u32, u32),
    corners: Option<(Buffer, u32)>,
}

impl Scene {
    pub fn new(gpu: &mut Gpu) -> Scene {
        let corner = VertexBuffer { stride: 16, per_copy: false, attributes: Vec::from([Attribute { location: 0, offset: 0, format: VertexFormat::Float(3) }, Attribute { location: 1, offset: 12, format: VertexFormat::Snorm8x4 }]) };
        let flat = Drawing { buffers: Vec::new(), topology: Topology::Triangles, cull: Cull::None, front: Front::CounterClockwise, depth: None, blend: ColorBlend::Replace, space: ColorSpace::Srgb, format: Format::Bgra8 };
        let solid = Drawing { buffers: Vec::from([corner]), depth: Some(Depth { compare: Compare::Less, write: true }), ..flat.clone() };
        Scene {
            model: gpu.render((MODEL[0], "main"), (MODEL[1], "main"), solid),
            behind: gpu.render((WHOLE, "main"), (BEHIND, "main"), flat.clone()),
            smooth: gpu.render((WHOLE, "main"), (SMOOTH, "main"), flat),
            images: None, finest: (0, 0), corners: None,
        }
    }

    /// Room for pictures of this size, and for smooth ones if `twice`.
    pub fn fit(&mut self, gpu: &mut Gpu, finest: (u32, u32), twice: bool) {
        if let Some((color, depth, small)) = self.images.take() {
            gpu.drop_image(color);
            gpu.drop_image(depth);
            if let Some((i, g)) = small { gpu.drop_group(g); gpu.drop_image(i); }
        }
        let (w, h) = if twice { (finest.0 * 2, finest.1 * 2) } else { finest };
        let (color, depth) = (gpu.image(w, h, Format::Bgra8), gpu.depth_image(w, h));
        let small = twice.then(|| {
            let i = gpu.image(finest.0, finest.1, Format::Bgra8);
            (i, gpu.group(self.smooth, &[(0, 0, Bound::TextureAndSampler(color, ColorSpace::Srgb, Sampler::new(Filter::Linear, Wrap::Edge)))]))
        });
        (self.images, self.finest) = (Some((color, depth, small)), finest);
    }

    /// Room for the corners of another model, in place of the one before.
    pub fn model(&mut self, gpu: &mut Gpu, bytes: usize) -> Buffer {
        if let Some((b, _)) = self.corners.take() { gpu.drop_buffer(b); }
        let b = gpu.buffer(bytes as u32, Kind::Vertex);
        self.corners = Some((b, (bytes / models_logic::read::CORNER) as u32));
        b
    }

    /// Asks for a picture, and says how large it will be.
    pub fn draw(&self, gpu: &mut Gpu, v: &View, d: Detail, c: &Colors) -> Option<(Reading, (u32, u32))> {
        let ((color, depth, small), (corners, count)) = (self.images?, self.corners?);
        let size = match d { Detail::Coarse(n) => coarse(self.finest, n), Detail::Full => self.finest, Detail::Smooth => (self.finest.0 * 2, self.finest.1 * 2) };
        let area = |(w, h): (u32, u32)| Area::new(0, 0, w as usize, h as usize).ok();
        let floats = |all: &[f32]| all.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>();
        let ([r, g, b], [x, y, z]) = (light(c.above), light(c.below));
        let place = Viewport::whole(size.0, size.1);
        let behind = Draw { push: floats(&[r, g, b, c.middle, x, y, z, 1.0]), ..Draw::new(self.behind, place, 0..3) };
        let [r, g, b] = light(c.model);
        let model = Draw { push: v.constants(size, [r, g, b, 1.0]).into(), vertices: Vec::from([(corners, 0)]), ..Draw::new(self.model, place, 0..count) };
        gpu.pass(Pass { target: color, depth_image: Some(depth), area: area(size)?, color: Load::Clear([0.0; 4]), space: ColorSpace::Srgb, depth: Load::Clear(1.0), draws: Vec::from([behind, model]) });
        let (from, size) = match (d, small) {
            (Detail::Smooth, Some((small, group))) => {
                let mix = Draw { group: Some(group), ..Draw::new(self.smooth, Viewport::whole(self.finest.0, self.finest.1), 0..3) };
                gpu.pass(Pass { target: small, depth_image: None, area: area(self.finest)?, color: Load::Keep, space: ColorSpace::Srgb, depth: Load::Keep, draws: Vec::from([mix]) });
                (small, self.finest)
            }
            _ => (color, size),
        };
        Some((gpu.download(from, area(size)?), size))
    }
}
