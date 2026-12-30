//! Pipelines, passes and dispatches: what is refused when, and the pixels of simple triangles, one by one.
#[allow(dead_code)]
#[path = "shaders/jobs.rs"]
mod jobs;
#[path = "shaders/asm.rs"]
mod asm;
use aurora_gfx::agx::{
    buffers::{BufferDesc, BufferHandle, BufferPool, Usage}, colors::{Alpha, ColorInfo}, pipeline::*, render::{Area, ColorSpace, Filter}, resources::{ImageHandle, ImagePool}, shader::{Fault, Shader}, spirv::Stage,
    state::{ImageBarrier, ImageState}, Capabilities, Format, ImageDesc, SoftwareQueue,
};
use std::sync::Arc;

const W: u32 = 16;
const H: u32 = 8;
const RED: [f32; 4] = [1.0, 0.0, 0.0, 1.0];
const GREEN: [f32; 4] = [0.0, 1.0, 0.0, 1.0];
const BLUE: [f32; 4] = [0.0, 0.0, 1.0, 1.0];

/// A corner: place and colour.
type Corner = ([f32; 4], [f32; 4]);
struct World { queue: SoftwareQueue, images: ImagePool, buffers: BufferPool, target: ImageHandle, depth: DepthImage }

fn plain(change: impl FnOnce(&mut Drawing)) -> Drawing {
    let mut how = Drawing::new(Format::Rgba8);
    how.buffers = vec![VertexBuffer { stride: 32, per_copy: false, attributes: vec![Attribute { location: 0, offset: 0, format: VertexFormat::Float(4) }, Attribute { location: 1, offset: 16, format: VertexFormat::Float(4) }] }];
    change(&mut how);
    how
}
fn pipeline(how: Drawing) -> Arc<RenderPipeline> {
    let (vs, fs) = (jobs::shader("plain.vert", Stage::Vertex), jobs::shader("plain.frag", Stage::Fragment));
    Arc::new(RenderPipeline::new(Arc::new(Layout::of(&[&vs, &fs]).unwrap()), vs, fs, how).unwrap())
}
/// Two triangles over the whole of the image, at depth `z`.
fn sheet(z: f32, c: [f32; 4]) -> Vec<Corner> { [[-1.0, -1.0], [1.0, -1.0], [-1.0, 1.0], [-1.0, 1.0], [1.0, -1.0], [1.0, 1.0]].iter().map(|p| ([p[0], p[1], z, 1.0], c)).collect() }

impl World {
    fn new(desc: ImageDesc) -> Self {
        let mut images = ImagePool::new(Capabilities::software(1 << 16), 1 << 16);
        let target = images.create(desc).unwrap();
        images.barrier(target, ImageBarrier { before: ImageState::Undefined, after: ImageState::ColorAttachment }).unwrap();
        Self { queue: SoftwareQueue::default(), images, buffers: BufferPool::new(1 << 20), target, depth: DepthImage::new(desc.width, desc.height).unwrap() }
    }
    fn small() -> Self { Self::new(ImageDesc::new(W, H, Format::Rgba8)) }
    fn buffer(&mut self, usage: Usage, data: &[u8]) -> BufferHandle {
        let b = self.buffers.create(BufferDesc { bytes: data.len(), usage: usage.with(Usage::TRANSFER_DST).with(Usage::TRANSFER_SRC) }).unwrap();
        self.buffers.write(b, 0, data).unwrap();
        b
    }
    /// `way`: 0 smooth, 1 flat, 2 even over the screen.
    fn shapes(&mut self, p: &Arc<RenderPipeline>, corners: &[Corner], way: u32) -> Draw {
        let data: Vec<f32> = corners.iter().flat_map(|c| c.0.into_iter().chain(c.1)).collect();
        let b = self.buffer(Usage::VERTEX, &jobs::floats(&data));
        let mut d = Draw::new(p.clone(), Viewport::whole(W, H), 0..corners.len() as u32);
        (d.vertex_buffers, d.push) = (vec![(b, 0)], way.to_le_bytes().to_vec());
        d
    }
    fn pass(&mut self, color: Load<[f32; 4]>, depth: Load<f32>, draws: Vec<Draw>) -> Result<u64, RunError> {
        let pass = Pass { area: Area::new(0, 0, W as usize, H as usize).unwrap(), color, space: ColorSpace::Encoded, others: vec![], depth, stencil: Load::Keep, draws };
        self.queue.submit_shaded_pass(&pass, &mut self.images, &mut self.buffers, self.target, Some(&mut self.depth))
    }
    fn go(&mut self, draws: Vec<Draw>) { self.pass(Load::Clear([0.0; 4]), Load::Clear(1.0), draws).unwrap(); }
    fn bytes(&mut self) -> Vec<[u8; 4]> {
        let (a, b) = (ImageState::ColorAttachment, ImageState::TransferSrc);
        self.images.barrier(self.target, ImageBarrier { before: a, after: b }).unwrap();
        let v = self.images.bytes(self.target).unwrap().as_chunks().0.to_vec();
        self.images.barrier(self.target, ImageBarrier { before: b, after: a }).unwrap();
        v
    }
    fn pixel(&mut self, x: u32, y: u32) -> [u8; 4] { self.bytes()[(y * W + x) as usize] }
}

// --- Pixels.

#[test]
fn every_pixel_between_two_triangles_is_drawn_once() {
    // Added to what is there: a pixel drawn twice, or not at all, would show.
    let p = pipeline(plain(|h| h.blend = ColorBlend::Add));
    let tenth = [51.0 / 255.0; 4];
    for turn in 0..24 {
        let (s, c) = (turn as f32 * 0.262).sin_cos();
        // Eight slices around a point that is no pixel's, reaching past the edges.
        let at = |k: i32| { let a = k as f32 * std::f32::consts::FRAC_PI_4; let (x, y) = (a.cos() * 3.0, a.sin() * 3.0); ([x * c - y * s + 0.137, x * s + y * c - 0.091, 0.5, 1.0], tenth) };
        let mut w = World::small();
        let corners: Vec<Corner> = (0..8).flat_map(|k| [([0.137, -0.091, 0.5, 1.0], tenth), at(k), at(k + 1)]).collect();
        let d = w.shapes(&p, &corners, 0);
        w.go(vec![d]);
        assert!(w.bytes().iter().all(|p| *p == [51; 4]), "turn {turn}");
    }
}

#[test]
fn the_pixels_centre_decides_and_the_top_left_side_has_it() {
    // A square whose sides go through pixel centres: from (2.5, 1.5) to (5.5, 3.5).
    let (x, y) = (|v: f32| v / W as f32 * 2.0 - 1.0, |v: f32| v / H as f32 * 2.0 - 1.0);
    let c = |a: f32, b: f32| ([x(a), y(b), 0.0, 1.0], RED);
    let mut w = World::small();
    let d = w.shapes(&pipeline(plain(|_| {})), &[c(2.5, 1.5), c(5.5, 1.5), c(2.5, 3.5), c(2.5, 3.5), c(5.5, 1.5), c(5.5, 3.5)], 0);
    w.go(vec![d]);
    let drawn: Vec<(u32, u32)> = w.bytes().iter().enumerate().filter(|p| p.1[0] == 255).map(|(i, _)| (i as u32 % W, i as u32 / W)).collect();
    assert_eq!(drawn, [(2, 1), (3, 1), (4, 1), (2, 2), (3, 2), (4, 2)]);
}

#[test]
fn values_go_over_a_triangle_as_the_shader_asks() {
    // From white at the left to black at the right, where the right is three times as far away.
    let at = |x: f32, y: f32| { let w = if x > 0.0 { 3.0 } else { 1.0 }; ([x * w, y * w, 0.5 * w, w], if x > 0.0 { [0.0; 4] } else { [1.0; 4] }) };
    let corners = [at(-1.0, -1.0), at(1.0, -1.0), at(-1.0, 1.0), at(-1.0, 1.0), at(1.0, -1.0), at(1.0, 1.0)];
    let p = pipeline(plain(|_| {}));
    for way in 0..3 {
        let mut w = World::small();
        let d = w.shapes(&p, &corners, way);
        w.go(vec![d]);
        for x in 0..W {
            let t = (x as f32 + 0.5) / W as f32;
            let want = match way { 0 => 1.0 - t / 3.0 / ((1.0 - t) + t / 3.0), 2 => 1.0 - t, _ => 1.0 };
            let got = f32::from(w.pixel(x, 2)[0]) / 255.0;
            // (The first corners of both triangles are white.)
            assert!((got - want).abs() < 0.004, "way {way}, pixel {x}: {got}, not {want}");
        }
    }
}

#[test]
fn what_is_even_on_the_screen_stays_so_when_a_triangle_is_cut() {
    // The colour is the corner's place on the screen. The first corner is far outside the guard band, so that the triangle is
    // cut on the way: every pixel must still have its own place as its colour.
    let at = |x: f32, y: f32, w: f32| ([x * w, y * w, 0.5 * w, w], [x, y, 0.0, 1.0]);
    for corners in [[at(-1.0, -1.0, 1.0), at(40.0, -1.0, 0.5), at(-1.0, 30.0, 2.0)], [at(-30.0, -1.5, 4.0), at(3.0, -1.5, 0.25), at(3.0, 50.0, 1.0)]] {
        let mut w = World::small();
        let d = w.shapes(&pipeline(plain(|_| {})), &corners, 2);
        w.go(vec![d]);
        for (i, p) in w.bytes().iter().enumerate() {
            let (x, y) = ((i as u32 % W) as f32 + 0.5, (i as u32 / W) as f32 + 0.5);
            let want = [x / W as f32 * 2.0 - 1.0, y / H as f32 * 2.0 - 1.0].map(|v| v.max(0.0) * 255.0);
            for k in 0..2 { assert!((f32::from(p[k]) - want[k]).abs() < 1.5, "({x}, {y}): {p:?}, not {want:?}"); }
        }
    }
}

#[test]
fn what_is_behind_the_viewer_or_beyond_the_far_side_is_cut_off() {
    // From in front of the viewer to behind: it covers the left half only, as far as depth 0.
    let mut w = World::small();
    let p = pipeline(plain(|_| {}));
    let (near, far) = (|y: f32| ([-1.0, y, 1.0, 1.0], RED), |y: f32| ([1.0, y, -1.0, 1.0], RED));
    let d = w.shapes(&p, &[near(-1.0), far(-1.0), near(1.0), near(1.0), far(-1.0), far(1.0)], 0);
    w.go(vec![d]);
    for (i, p) in w.bytes().iter().enumerate() { assert_eq!(p[0] == 255, (i as u32 % W) < W / 2, "pixel {i}"); }
    for hidden in [-0.1, 1.1] {
        let d = w.shapes(&p, &sheet(hidden, RED), 0);
        w.go(vec![d]);
        assert!(w.bytes().iter().all(|p| *p == [0; 4]));
    }
    // Numbers that are none draw nothing.
    let d = w.shapes(&p, &[([f32::NAN, 0.0, 0.0, 1.0], RED), ([1.0, f32::INFINITY, 0.0, 1.0], RED), ([0.0, 0.0, 0.0, 0.0], RED)], 0);
    w.go(vec![d]);
    assert!(w.bytes().iter().all(|p| *p == [0; 4]));
}

#[test]
fn the_first_corner_gives_what_is_flat_in_strips_too() {
    let corners: Vec<Corner> = (0..6).map(|k| ([-1.0 + (k / 2) as f32, if k % 2 == 0 { -1.0 } else { 1.0 }, 0.0, 1.0], [k as f32 / 5.0, 0.0, 0.0, 1.0])).collect();
    let mut w = World::small();
    let d = w.shapes(&pipeline(plain(|h| { h.topology = Topology::Strip; h.cull = Cull::Back; h.front = Front::CounterClockwise; })), &corners, 1);
    w.go(vec![d]);
    // Four triangles, all facing the same way; each is two halves of a square: the left one of the first corner of the pair.
    assert_eq!([w.pixel(0, 0), w.pixel(7, 7), w.pixel(8, 0), w.pixel(15, 7)].map(|p| p[0]), [0, 51, 102, 153]);
}

#[test]
fn sides_are_left_out_by_how_they_go_round() {
    // y goes down: this one is clockwise.
    let shape = [([-1.0, -1.0, 0.0, 1.0], RED), ([3.0, -1.0, 0.0, 1.0], RED), ([-1.0, 3.0, 0.0, 1.0], RED)];
    for (front, cull, seen) in [(Front::Clockwise, Cull::None, true), (Front::Clockwise, Cull::Back, true), (Front::Clockwise, Cull::Front, false), (Front::CounterClockwise, Cull::Back, false), (Front::CounterClockwise, Cull::Front, true)] {
        let mut w = World::small();
        let mut d = w.shapes(&pipeline(plain(|h| { h.front = front; h.cull = cull; })), &shape, 0);
        w.go(vec![d.clone()]);
        assert_eq!(w.pixel(3, 3)[0] == 255, seen, "{front:?} {cull:?}");
        // A viewport turned over turns the triangle round, too.
        d.viewport = Viewport { y: H as f32, height: -(H as f32), ..Viewport::whole(W, H) };
        w.go(vec![d]);
        assert_eq!(w.pixel(3, 3)[0] == 255, !seen || cull == Cull::None, "{front:?} {cull:?}, turned over");
    }
}

#[test]
fn depth_decides_what_is_seen() {
    use Compare::*;
    // At 0.5 there is something. What is drawn at 0.25, 0.5 and 0.75?
    for (compare, seen) in [(Never, [false; 3]), (Less, [true, false, false]), (Equal, [false, true, false]), (LessEqual, [true, true, false]), (Greater, [false, false, true]), (NotEqual, [true, false, true]), (GreaterEqual, [false, true, true]), (Always, [true; 3])] {
        for (z, seen) in [0.25, 0.5, 0.75].into_iter().zip(seen) {
            for write in [false, true] {
                let mut w = World::small();
                let d = w.shapes(&pipeline(plain(|h| h.depth = Some(Depth { compare, write }))), &sheet(z, GREEN), 0);
                w.pass(Load::Clear(RED), Load::Clear(0.5), vec![d]).unwrap();
                assert_eq!(w.pixel(5, 5), if seen { [0, 255, 0, 255] } else { [255, 0, 0, 255] }, "{compare:?} at {z}");
                assert_eq!(w.depth.values()[40], if seen && write { z } else { 0.5 }, "{compare:?} at {z}, write {write}");
            }
        }
    }
    // The nearer one stays in front, whichever comes first.
    let p = pipeline(plain(|h| h.depth = Some(Depth { compare: Less, write: true })));
    for order in [[0.2, 0.8], [0.8, 0.2]] {
        let mut w = World::small();
        let draws = order.map(|z| { let s = sheet(z, if z < 0.5 { GREEN } else { BLUE }); w.shapes(&p, &s, 0) });
        w.go(draws.to_vec());
        assert_eq!(w.pixel(9, 1), [0, 255, 0, 255]);
    }
}

#[test]
fn colours_go_over_each_other() {
    let half = 128.0 / 255.0;
    for (blend, space, want) in [
        (ColorBlend::Replace, ColorSpace::Encoded, [255, 0, 0, 128]), (ColorBlend::Over, ColorSpace::Encoded, [128, 0, 127, 255]), (ColorBlend::Premultiplied, ColorSpace::Encoded, [255, 0, 127, 255]), (ColorBlend::Add, ColorSpace::Encoded, [255, 0, 255, 255]),
        // Mixed as light, one half looks brighter.
        (ColorBlend::Over, ColorSpace::Srgb, [188, 0, 187, 255]),
    ] {
        let mut w = World::small();
        let d = w.shapes(&pipeline(plain(|h| { h.blend = blend; h.space = space; })), &sheet(0.0, [1.0, 0.0, 0.0, half]), 0);
        w.pass(Load::Clear(BLUE), Load::Keep, vec![d]).unwrap();
        let got = w.pixel(1, 1);
        assert!(got.iter().zip(want).all(|(a, b)| a.abs_diff(b) <= 1), "{blend:?} {space:?}: {got:?}, not {want:?}");
    }
}

#[test]
fn an_image_keeps_its_own_order_and_its_alpha() {
    let blue_first = ImageDesc::new(W, H, Format::Bgra8);
    let mut w = World::new(blue_first);
    let d = w.shapes(&pipeline(plain(|h| h.format = Format::Bgra8)), &sheet(0.0, [1.0, 0.0, 0.0, 0.0]), 0);
    w.go(vec![d]);
    assert_eq!(w.pixel(0, 0), [0, 0, 255, 0]);
    let opaque = blue_first.with(ColorInfo { alpha: Alpha::Opaque, ..blue_first.color });
    let mut w = World::new(opaque);
    let d = w.shapes(&pipeline(plain(|h| h.format = Format::Bgra8)), &sheet(0.0, [1.0, 0.0, 0.0, 0.0]), 0);
    w.go(vec![d]);
    assert_eq!(w.pixel(0, 0), [0, 0, 255, 255]);
}

#[test]
fn nothing_is_drawn_outside_the_scissor_and_the_area() {
    let mut w = World::small();
    let mut d = w.shapes(&pipeline(plain(|_| {})), &sheet(0.0, RED), 0);
    d.scissor = Area::new(3, 2, 5, 9).ok();
    w.pass(Load::Clear(BLUE), Load::Keep, vec![d.clone()]).unwrap();
    for (i, p) in w.bytes().iter().enumerate() {
        let (x, y) = (i as u32 % W, i as u32 / W);
        assert_eq!(p[0] == 255, (3..8).contains(&x) && y >= 2, "({x}, {y})");
    }
    let pass = Pass { area: Area::new(4, 0, 2, 4).unwrap(), color: Load::Clear(GREEN), space: ColorSpace::Encoded, others: vec![], depth: Load::Keep, stencil: Load::Keep, draws: vec![] };
    w.queue.submit_shaded_pass(&pass, &mut w.images, &mut w.buffers, w.target, None).unwrap();
    assert_eq!(w.bytes().iter().filter(|p| p[1] == 255).count(), 8);
}

#[test]
fn indices_name_vertices() {
    let p = pipeline(plain(|_| {}));
    let mut w = World::small();
    let mut d = w.shapes(&p, &[([9.0; 4], BLUE), ([-1.0, -1.0, 0.0, 1.0], RED), ([1.0, -1.0, 0.0, 1.0], RED), ([-1.0, 1.0, 0.0, 1.0], RED), ([1.0, 1.0, 0.0, 1.0], RED)], 0);
    let indices: Vec<u8> = [7u16, 0, 1, 2, 2, 1, 3].iter().flat_map(|i| i.to_le_bytes()).collect();
    let b = w.buffer(Usage::INDEX, &indices.iter().copied().chain([0, 0]).collect::<Vec<_>>());
    (d.indices, d.range, d.base_vertex) = (Some((b, 2, IndexFormat::U16)), 0..6, 1);
    w.go(vec![d.clone()]);
    assert!(w.bytes().iter().all(|p| *p == [255, 0, 0, 255]));
    // One index too many, a vertex that is not there, one before the first.
    for (range, base) in [(1..8, 1), (0..6, 2), (0..6, -1)] {
        let e = Draw { range, base_vertex: base, ..d.clone() };
        assert_eq!(w.pass(Load::Clear(BLUE), Load::Keep, vec![e]), Err(RunError::Range { draw: 0 }));
    }
    let e = Draw { indices: Some((b, 1, IndexFormat::U16)), ..d.clone() };
    assert_eq!(w.pass(Load::Keep, Load::Keep, vec![d, e]), Err(RunError::Range { draw: 1 }));
    assert!(w.bytes().iter().all(|p| *p == [255, 0, 0, 255]));
}

// --- What is refused.

#[test]
fn a_pipeline_whose_parts_do_not_fit_is_not_made() {
    let (vs, fs, cs) = (jobs::shader("plain.vert", Stage::Vertex), jobs::shader("plain.frag", Stage::Fragment), jobs::shader("memory.comp", Stage::Compute));
    let (wv, wf) = (jobs::shader("world.vert", Stage::Vertex), jobs::shader("world.frag", Stage::Fragment));
    let of = |s: &[&Shader]| Arc::new(Layout::of(s).unwrap());
    let make = |l: &Arc<Layout>, v: &Arc<Shader>, f: &Arc<Shader>, h: Drawing| RenderPipeline::new(l.clone(), v.clone(), f.clone(), h).err();
    let l = of(&[&vs, &fs]);
    assert_eq!(make(&l, &vs, &fs, plain(|_| {})), None);
    assert_eq!(make(&l, &fs, &vs, plain(|_| {})), Some(Error::Stage));
    assert_eq!(ComputePipeline::new(l.clone(), vs.clone()).err(), Some(Error::Stage));
    assert_eq!(make(&Arc::new(Layout::new(&[], 0).unwrap()), &vs, &fs, plain(|_| {})), Some(Error::PushConstants));
    assert_eq!(ComputePipeline::new(l.clone(), cs.clone()).err().map(|e| matches!(e, Error::Layout { .. } | Error::PushConstants)), Some(true));
    // An input nobody gives, one of another kind, two for one place, one outside its vertex.
    assert_eq!(make(&l, &vs, &fs, plain(|h| { h.buffers[0].attributes.pop(); })), Some(Error::Input { location: 1 }));
    assert_eq!(make(&l, &vs, &fs, plain(|h| h.buffers[0].attributes[0].format = VertexFormat::Uint(4))), Some(Error::Input { location: 0 }));
    assert_eq!(make(&l, &vs, &fs, plain(|h| h.buffers[0].attributes[1].location = 0)), Some(Error::Input { location: 0 }));
    assert_eq!(make(&l, &vs, &fs, plain(|h| h.buffers[0].attributes[1].offset = 20)), Some(Error::Range));
    assert_eq!(make(&l, &vs, &fs, plain(|h| h.buffers[0].stride = 30)), Some(Error::Range));
    assert_eq!(make(&l, &vs, &fs, plain(|h| h.buffers[0].attributes[0].format = VertexFormat::Float(5))), Some(Error::Range));
    // A fragment shader that wants what the vertex shader does not give (a uint where there is a vec4).
    assert_eq!(make(&of(&[&vs, &wf]), &vs, &wf, plain(|_| {})), Some(Error::Input { location: 2 }));
    // Layouts: a buffer that is too small, a place named twice, a set too many, a resource of another kind.
    let l = of(&[&wv, &wf]);
    let mut slots = l.slots().to_vec();
    slots[0].bytes -= 1;
    assert_eq!(make(&Arc::new(Layout::new(&slots, 16).unwrap()), &wv, &wf, plain(|_| {})), Some(Error::Layout { set: 0, binding: 0 }));
    slots[0].kind = Kind::Texture;
    assert_eq!(make(&Arc::new(Layout::new(&slots, 16).unwrap()), &wv, &wf, plain(|_| {})), Some(Error::Layout { set: 0, binding: 0 }));
    assert_eq!(Layout::new(&[slots[0], slots[0]], 0), Err(Error::Layout { set: 0, binding: 0 }));
    assert_eq!(Layout::new(&[Slot { set: MAX_SETS, ..slots[0] }], 0), Err(Error::Layout { set: MAX_SETS, binding: 0 }));
    assert_eq!((Layout::new(&[], 3), Layout::new(&[], 260)), (Err(Error::PushConstants), Err(Error::PushConstants)));
}

const NO_PLACE: &str = "Capability 1\nMemoryModel 0 1\nEntryPoint 0 %main \"main\"\nTypeVoid %void\nTypeFunction %fn %void\nFunction %void %main 0 %fn\nLabel %in\nReturn\nFunctionEnd";
const WRITES: &str = r#"
    Capability 1
    MemoryModel 0 1
    EntryPoint 0 %main "main" %place
    Decorate %place 11 0
    Decorate %block 3
    MemberDecorate %block 0 35 0
    Decorate %data 34 1
    Decorate %data 33 5
    TypeVoid %void
    TypeFunction %fn %void
    TypeInt %uint 32 0
    TypeFloat %float 32
    TypeVector %vec4 %float 4
    TypePointer %to_vec4 3 %vec4
    Variable %to_vec4 %place 3
    TypeStruct %block %uint
    TypePointer %to_block 12 %block
    TypePointer %to_uint 12 %uint
    Constant %uint %0 0
    Variable %to_block %data 12
    Function %void %main 0 %fn
    Label %in
    AccessChain %to_uint %p %data %0
    Store %p %0
    Return
    FunctionEnd"#;

#[test]
fn a_vertex_shader_gives_a_place_and_writes_to_no_memory() {
    let fs = jobs::shader("plain.frag", Stage::Fragment);
    for (text, error) in [(NO_PLACE, Error::Position), (WRITES, Error::VertexWrites)] {
        let vs = Arc::new(Shader::parse(&asm::module(text), Stage::Vertex, "main").unwrap());
        assert_eq!(RenderPipeline::new(Arc::new(Layout::of(&[&vs, &fs]).unwrap()), vs, fs.clone(), Drawing::new(Format::Rgba8)).err(), Some(error));
    }
}

#[test]
fn a_group_has_every_resource_of_its_set_once() {
    let shaders = (jobs::shader("world.vert", Stage::Vertex), jobs::shader("world.frag", Stage::Fragment));
    let l = Layout::of(&[&shaders.0, &shaders.1]).unwrap();
    let mut w = World::small();
    let (uniform, storage) = (w.buffer(Usage::UNIFORM, &[0; 96]), w.buffer(Usage::STORAGE, &[0; 96]));
    let part = |buffer, offset, bytes| Bound::Buffer { buffer, offset, bytes };
    let make = |r: &[(u32, Bound)]| Group::new(&l, 0, r, &w.buffers).map(|_| ());
    let no = Err(Error::Group { set: 0, binding: 0 });
    assert_eq!(make(&[(0, part(uniform, 0, None))]), Ok(()));
    assert_eq!(make(&[(0, part(uniform, 16, Some(80)))]), Ok(()));
    for wrong in [part(storage, 0, None), part(uniform, 32, None), part(uniform, 8, Some(80)), part(uniform, 16, Some(84)), part(uniform, 0, Some(76)), part(uniform, usize::MAX - 15, Some(80)), Bound::Sampler(Sampler::new(Filter::Nearest, Wrap::Edge))] {
        assert_eq!(make(&[(0, wrong)]), no, "{wrong:?}");
    }
    assert_eq!(make(&[]), no);
    assert_eq!(make(&[(0, part(uniform, 0, None)), (0, part(uniform, 0, None))]), no);
    assert_eq!(make(&[(0, part(uniform, 0, None)), (1, part(uniform, 0, None))]), Err(Error::Group { set: 0, binding: 1 }));
}

#[test]
fn a_draw_is_checked_with_the_resources_of_the_moment() {
    let p = pipeline(plain(|h| h.depth = Some(Depth { compare: Compare::Always, write: true })));
    let mut w = World::small();
    let good = w.shapes(&p, &sheet(0.0, RED), 0);
    let before = w.bytes();
    let no = |w: &mut World, change: &dyn Fn(&mut Draw), error| {
        let mut d = good.clone();
        change(&mut d);
        assert_eq!(w.pass(Load::Clear(BLUE), Load::Clear(0.0), vec![good.clone(), d]), Err(error));
        assert!(w.bytes() == before && w.depth.values().iter().all(|z| *z == 1.0), "{error:?}: something was drawn");
    };
    let range = RunError::Range { draw: 1 };
    no(&mut w, &|d| d.push.clear(), range);
    no(&mut w, &|d| d.vertex_buffers.clear(), range);
    no(&mut w, &|d| d.range = 0..7, range);
    no(&mut w, &|d| d.vertex_buffers[0].1 = 4, range);
    no(&mut w, &|d| d.vertex_buffers[0].1 = 2, range);
    no(&mut w, &|d| d.copies = 0..MAX_VERTICES, range);
    #[allow(clippy::reversed_empty_ranges)]
    no(&mut w, &|d| d.range = 5..2, range);
    for v in [Viewport { width: 0.0, ..Viewport::whole(W, H) }, Viewport { x: f32::NAN, ..Viewport::whole(W, H) }, Viewport { far: 1.5, ..Viewport::whole(W, H) }, Viewport { y: 40000.0, ..Viewport::whole(W, H) }] {
        no(&mut w, &move |d| d.viewport = v, range);
    }
    let other = pipeline(plain(|h| h.format = Format::Bgra8));
    no(&mut w, &|d| d.pipeline = other.clone(), RunError::Target { draw: 1 });
    // Not without a depth image, nor with one of another size.
    let pass = Pass { area: Area::new(0, 0, 1, 1).unwrap(), color: Load::Keep, space: ColorSpace::Encoded, others: vec![], depth: Load::Keep, stencil: Load::Keep, draws: vec![good.clone()] };
    assert_eq!(w.queue.submit_shaded_pass(&pass, &mut w.images, &mut w.buffers, w.target, None), Err(RunError::Target { draw: 0 }));
    let mut small = DepthImage::new(W, H - 1).unwrap();
    assert_eq!(w.queue.submit_shaded_pass(&pass, &mut w.images, &mut w.buffers, w.target, Some(&mut small)), Err(RunError::Target { draw: 0 }));
    // A buffer that is gone.
    w.buffers.destroy(good.vertex_buffers[0].0).unwrap();
    assert!(matches!(w.pass(Load::Keep, Load::Keep, vec![good]), Err(RunError::Submit { draw: 0, .. })));
}

#[test]
fn hidden_triangles_take_steps_too() {
    // Every pixel fails, so no fragment shader ever runs; the pass must end all the same when its steps are used up.
    let p = pipeline(plain(|h| h.depth = Some(Depth { compare: Compare::Never, write: false })));
    let mut w = World::small();
    let mut d = w.shapes(&p, &sheet(0.5, RED), 0);
    let b = w.buffer(Usage::INDEX, &[0, 0, 1, 0, 2, 0].repeat(10_000));
    (d.indices, d.range) = (Some((b, 0, IndexFormat::U16)), 0..30_000);
    w.queue.limit_steps(100_000);
    assert_eq!(w.pass(Load::Clear(RED), Load::Keep, vec![d]), Err(RunError::Shader { draw: 0, fault: Fault::Fuel }));
    assert!(w.bytes().iter().all(|p| *p == [0; 4]));
}

#[test]
fn a_buffer_bound_twice_is_one_and_is_not_drawn_from_while_it_is_written() {
    let cs = jobs::shader("memory.comp", Stage::Compute);
    let layout = Arc::new(Layout::of(&[&cs]).unwrap());
    let mut w = World::small();
    let one = w.buffer(Usage::STORAGE.with(Usage::UNIFORM), &[0; 8192]);
    let groups = layout.slots().iter().map(|s| Arc::new(Group::new(&layout, s.set, &[(s.binding, Bound::Buffer { buffer: one, offset: 0, bytes: None })], &w.buffers).unwrap())).collect();
    let push = vec![0; layout.push_bytes() as usize];
    let d = Dispatch { pipeline: Arc::new(ComputePipeline::new(layout, cs).unwrap()), groups, push, count: [1; 3] };
    assert_eq!(w.queue.submit_dispatch(&d, &mut w.images, &mut w.buffers), Ok(1));
    // Its first word, which the shader writes at once, was read as part of the matrix after that.
    let mut first = [0; 4];
    w.buffers.read(one, 0, &mut first).unwrap();
    assert_ne!(first, [0; 4]);
    assert_eq!(w.queue.submit_dispatch(&Dispatch { groups: vec![], ..d.clone() }, &mut w.images, &mut w.buffers), Err(RunError::NoGroup { draw: 0, set: 0 }));
    assert_eq!(w.queue.submit_dispatch(&Dispatch { count: [1, MAX_GROUPS + 1, 1], ..d }, &mut w.images, &mut w.buffers), Err(RunError::Range { draw: 0 }));

    // A fragment shader that writes to the buffer the vertices are in.
    let text = WRITES.replace("EntryPoint 0 %main \"main\" %place", "EntryPoint 4 %main \"main\" %place\nExecutionMode %main 7").replace("Decorate %place 11 0", "Decorate %place 30 0");
    let (vs, fs) = (jobs::shader("plain.vert", Stage::Vertex), Arc::new(Shader::parse(&asm::module(&text), Stage::Fragment, "main").unwrap()));
    let layout = Arc::new(Layout::of(&[&vs, &fs]).unwrap());
    let data: Vec<f32> = sheet(0.0, RED).iter().flat_map(|c| c.0.into_iter().chain(c.1)).collect();
    let (same, other) = (w.buffer(Usage::STORAGE.with(Usage::VERTEX), &jobs::floats(&data)), w.buffer(Usage::STORAGE, &[1; 64]));
    let mut d = Draw::new(Arc::new(RenderPipeline::new(layout.clone(), vs, fs, plain(|_| {})).unwrap()), Viewport::whole(W, H), 0..6);
    d.vertex_buffers = vec![(same, 0)];
    for (buffer, error) in [(same, Some(RunError::Aliased { draw: 0 })), (other, None)] {
        d.groups = vec![Arc::new(Group::new(&layout, 1, &[(5, Bound::Buffer { buffer, offset: 0, bytes: None })], &w.buffers).unwrap())];
        assert_eq!(w.pass(Load::Keep, Load::Keep, vec![d.clone()]).err(), error);
    }
    w.buffers.read(other, 0, &mut first).unwrap();
    assert_eq!(first, [0; 4]);
}

/// A pixel is drawn with its neighbours for as long as it compares itself with them. What has ended has nothing to compare with.
#[test]
fn towards_a_pixel_that_has_ended_there_is_no_slope() {
    let (vs, fs) = (jobs::shader("plain.vert", Stage::Vertex), jobs::shader("edges.frag", Stage::Fragment));
    let layout = Arc::new(Layout::of(&[&vs, &fs]).unwrap());
    let p = Arc::new(RenderPipeline::new(layout.clone(), vs, fs, plain(|_| {})).unwrap());
    let mut w = World::small();
    let marks = w.buffer(Usage::STORAGE, &[0; 4 * (1 + W * H) as usize]);
    let mut d = w.shapes(&p, &sheet(0.0, BLUE), 0);
    d.groups = vec![Arc::new(Group::new(&layout, 0, &[(0, Bound::Buffer { buffer: marks, offset: 0, bytes: None })], &w.buffers).unwrap())];
    d.push = jobs::words(&[W, 1]);
    // (Not from an even place on, and not to one.)
    d.scissor = Area::new(1, 0, 14, 7).ok();
    w.go(vec![d]);
    let mut got = vec![0; 4 * (1 + W * H) as usize];
    w.buffers.read(marks, 0, &mut got).unwrap();
    let got: Vec<u32> = got.as_chunks().0.iter().map(|b| u32::from_le_bytes(*b)).collect();
    let mut all = 0;
    for (i, n) in got[1..].iter().enumerate() {
        let (x, y) = (i as u32 % W, i as u32 / W);
        // Holes are at 1, 0 of every four by four.
        let want = match (x % 4, y % 4) { _ if !(1..15).contains(&x) || y > 6 => 0, (1, 0) => 0, (0, 0) => 5, (1, 1) => 3, _ => 8 };
        assert_eq!(*n, want, "({x}, {y})");
        all += u32::from(want != 0);
    }
    assert_eq!(got[0], all);
}

#[test]
fn a_shader_that_compares_pixels_for_ever_is_stopped() {
    let text = r#"
        Capability 1
        MemoryModel 0 1
        EntryPoint 4 %main "main"
        ExecutionMode %main 7
        TypeVoid %void
        TypeFunction %fn %void
        TypeFloat %float 32
        Constant %float %half 0.5f
        Function %void %main 0 %fn
        Label %start
        Branch %head
        Label %head
        LoopMerge %out %next 0
        Branch %next
        Label %next
        DPdx %float %d %half
        Branch %head
        Label %out
        Return
        FunctionEnd"#;
    let (vs, fs) = (jobs::shader("plain.vert", Stage::Vertex), Arc::new(Shader::parse(&asm::module(text), Stage::Fragment, "main").unwrap()));
    let p = Arc::new(RenderPipeline::new(Arc::new(Layout::of(&[&vs, &fs]).unwrap()), vs, fs, plain(|_| {})).unwrap());
    let mut w = World::small();
    let mut d = w.shapes(&p, &sheet(0.5, RED), 0);
    d.push = vec![];
    w.queue.limit_steps(100_000);
    assert_eq!(w.pass(Load::Clear(RED), Load::Keep, vec![d]), Err(RunError::Shader { draw: 0, fault: Fault::Fuel }));
    assert!(w.bytes().iter().all(|p| *p == [0; 4]));
}

/// Which size of a texture a pixel sees, exactly: how far between two, what is added to that, and what is asked for outright.
#[test]
fn a_texture_is_seen_in_the_size_that_fits() {
    let mut world = World::small();
    let t = world.images.create_with_levels(ImageDesc::new(8, 8, Format::Rgba8), 4).unwrap();
    world.images.barrier(t, ImageBarrier { before: ImageState::Undefined, after: ImageState::TransferDst }).unwrap();
    for n in 0..4u32 { let side = 8usize >> n; world.images.upload_level(t, n, &[n as u8 * 80, 0, 0, 255].repeat(side * side)).unwrap(); }
    assert!(world.images.upload_level(t, 4, &[0; 4]).is_err() && world.images.upload_level(t, 1, &[0; 60]).is_err());
    world.images.barrier(t, ImageBarrier { before: ImageState::TransferDst, after: ImageState::ShaderRead }).unwrap();
    let (vs, fs) = (jobs::shader("plain.vert", Stage::Vertex), jobs::shader("fitting.frag", Stage::Fragment));
    let layout = Arc::new(Layout::of(&[&vs, &fs]).unwrap());
    let p = Arc::new(RenderPipeline::new(layout.clone(), vs, fs, plain(|_| {})).unwrap());
    let mut red = |between, x: f32| {
        let s = Sampler { between, ..Sampler::new(Filter::Linear, Wrap::Repeat) };
        let mut d = world.shapes(&p, &sheet(0.5, RED), 0);
        d.groups = vec![Arc::new(Group::new(&layout, 0, &[(0, Bound::TextureAndSampler(t, ColorSpace::Encoded, s))], &world.buffers).unwrap())];
        d.push = jobs::floats(&[x / 8.0, 0.0, 0.0, 0.0]);
        world.pass(Load::Clear(BLUE), Load::Clear(1.0), vec![d]).unwrap();
        let all = world.bytes();
        assert!(all.iter().all(|p| *p == all[0]), "{x}");
        all[0][0]
    };
    // The logarithm of 3 is 1.585, that of 5 is 2.322; half way is 1.414 and 2.828.
    for (x, between, nearest) in [(1.0, 0, 0), (3.0, 127, 160), (5.0, 186, 160), (1.4, 39, 0), (1.42, 40, 80), (2.8, 119, 80), (2.84, 120, 160), (8.0, 240, 240), (100.0, 240, 240), (1e30, 240, 240), (f32::INFINITY, 0, 0), (f32::NAN, 0, 0)] {
        assert_eq!((red(Filter::Linear, x), red(Filter::Nearest, x)), (between, nearest), "{x}");
    }
}
