//! What an app asks of the GPU worker, against the worker's own side of it (`gfx::agx::compute::serve`) on the processor.
use appkit::gpu::{from_half, Abilities, Pixels, to_half, Area, Attribute, Bound, ColorSpace, Compare, Depth, Draw, Drawing, Error, Filter, Format, Gone, IndexFormat, Kind, Load, Pass, Other, Queue, Said, Sampler, Samples, Stencil, StencilFace, StencilOp, VertexBuffer, VertexFormat, Viewport, What, Wire, Wrap, PART};
use gfx::agx::compute::{serve::{ipc, serve, Shared}, Limits, Nowhere, Worker};
use std::cell::RefCell;
use std::rc::Rc;

const UNTIL: &[u8] = include_bytes!("../../gfx/shaders/until.comp.spv");

/// The shared memory; that for whole pictures, by its number with the kernel (which these tests are); and which of it the worker has, as what.
struct Memory { small: Vec<u8>, made: Vec<Rc<RefCell<Vec<u8>>>>, lent: Vec<(u32, usize, Vec<u8>)>, takes: bool }
impl Shared for Memory {
    fn take(&self, n: usize) -> Vec<u8> { self.small[..n].to_vec() }
    fn give(&mut self, b: &[u8]) { self.small[..b.len()].copy_from_slice(b); }
    fn lend(&mut self, id: u32, nr: u32, bytes: usize) -> bool {
        assert!(self.lent.len() < ipc::LENT && bytes <= self.made[nr as usize].borrow().len());
        if self.takes { self.lent.push((id, nr as usize, vec![0xEE; bytes])); }
        self.takes
    }
    fn lent(&mut self, id: u32) -> Option<&mut [u8]> { self.lent.iter_mut().find(|l| l.0 == id).map(|l| &mut l.2[..]) }
    fn unlend(&mut self, id: u32) -> bool { let n = self.lent.len(); self.lent.retain(|l| l.0 != id); self.lent.len() < n }
}
struct Shown(Rc<RefCell<Vec<u8>>>);
impl Pixels for Shown {
    fn bytes(&self) -> usize { self.0.borrow().len() }
    fn copy(&self, at: usize, to: &mut [u8]) { to.copy_from_slice(&self.0.borrow()[at..at + to.len()]); }
}
struct There { w: Worker<Nowhere>, m: Memory, answer: Option<[u8; ipc::ANSWER]>, asked: Vec<u32>, slow: bool, gone: bool, /** How much more memory there may be. */ room: usize }
#[derive(Clone)]
struct Line(Rc<RefCell<There>>);
impl Line {
    fn new(limits: Limits) -> Line {
        let m = Memory { small: vec![0; PART], made: Vec::new(), lent: Vec::new(), takes: true };
        Line(Rc::new(RefCell::new(There { w: Worker::on_processor(limits), m, answer: None, asked: Vec::new(), slow: false, gone: false, room: usize::MAX })))
    }
}
impl Wire for Line {
    fn send(&mut self, b: &[u8]) -> Result<(), Gone> {
        let t = &mut *self.0.borrow_mut();
        if t.gone { return Err(Gone); }
        assert!(t.answer.is_none(), "one request at a time");
        let q = ipc::Ask::from(b).unwrap();
        t.asked.push(q.op);
        t.answer = Some(serve(&mut t.w, &q, &b[ipc::ASK..], &mut t.m).bytes());
        // (The worker writes there itself.)
        for l in t.m.lent.iter().filter(|l| q.op == ipc::SHOW && l.0 == q.d) { t.m.made[l.1].borrow_mut()[..l.2.len()].copy_from_slice(&l.2); }
        Ok(())
    }
    fn hear(&mut self) -> Result<Option<[u8; ipc::ANSWER]>, Gone> { let t = &mut *self.0.borrow_mut(); if t.gone { Err(Gone) } else if t.slow { Ok(None) } else { Ok(t.answer.take()) } }
    fn put(&mut self, b: &[u8]) { self.0.borrow_mut().m.small[..b.len()].copy_from_slice(b); }
    fn take(&mut self, to: &mut [u8]) { to.copy_from_slice(&self.0.borrow().m.small[..to.len()]); }
    fn more(&mut self, bytes: usize) -> Option<(u32, Rc<dyn Pixels>)> {
        let t = &mut *self.0.borrow_mut();
        t.room = t.room.checked_sub(bytes)?;
        let m = Rc::new(RefCell::new(vec![0; bytes]));
        t.m.made.push(m.clone());
        Some((t.m.made.len() as u32 - 1, Rc::new(Shown(m))))
    }
}
fn all(q: &mut Queue<Line>) -> Vec<Said> { std::iter::from_fn(|| q.step()).collect() }
fn count(n: u32) -> Vec<u8> { [n.to_le_bytes(), [0; 4]].concat() }

#[test]
fn what_was_asked_for_at_once_comes_in_its_order() {
    let mut q = Queue::new(Line::new(Limits::default()));
    let p = q.pipeline(UNTIL, "main");
    let b = q.buffer(8, Kind::Storage);
    let g = q.group(p, &[(0, 0, b)]);
    q.write(b, 0, count(1000));
    let w = q.run(g, &[], [1, 1, 1]);
    let r = q.read(b, 4, 4);
    assert!(q.busy() && q.images() == 0);
    assert_eq!(q.abilities(), None);
    assert_eq!(all(&mut q), [Said::Ready { on_gpu: false, bytes: 48 << 20 }, Said::Done(w), Said::Data(r, 1000u32.to_le_bytes().to_vec())]);
    assert_eq!(q.abilities(), Some(&Abilities::all(48 << 20)));
    assert_eq!(q.images(), 96 << 20);
    assert!(!q.busy() && q.images() == 96 << 20);
    // The group keeps what it needs.
    q.drop_buffer(b);
    q.drop_pipeline(p);
    let w = q.run(g, &[], [1, 1, 1]);
    let r = q.read(b, 0, 4);
    assert_eq!(all(&mut q), [Said::Done(w), Said::Refused(What::Read(r), Error::Wrong)]);
}

#[test]
fn long_data_goes_in_parts() {
    let line = Line::new(Limits::default());
    let mut q = Queue::new(line.clone());
    let n = 2 * PART + 12;
    let data: Vec<u8> = (0..n as u32).map(|i| (i * 31 >> 3) as u8).collect();
    let b = q.buffer(n as u32 + 8, Kind::Storage);
    q.write(b, 4, data.clone());
    let r = q.read(b, 0, n + 8);
    let none = q.read(b, 0, 0);
    q.write(b, 0, Vec::new());
    let s = all(&mut q);
    let Said::Data(got, back) = &s[1] else { panic!("{:?}", s.len()) };
    assert!(*got == r && back[..4] == [0; 4] && back[4..n + 4] == data[..] && back[n + 4..] == [0; 4]);
    assert_eq!(s[2..], [Said::Data(none, Vec::new())]);
    assert_eq!(line.0.borrow().asked[4..], [ipc::WRITE, ipc::WRITE, ipc::WRITE, ipc::READ, ipc::READ, ipc::READ]);
}

#[test]
fn what_is_refused_is_said_and_the_rest_goes_on() {
    let mut q = Queue::new(Line::new(Limits { bytes: 4096, steps: 10_000, ..Limits::default() }));
    let much = q.buffer(8192, Kind::Storage);
    q.write(much, 0, vec![0; 4]);
    let broken = q.pipeline(&UNTIL[..UNTIL.len() - 4], "main");
    let p = q.pipeline(UNTIL, "main");
    let nameless = q.pipeline(UNTIL, "man");
    let long = q.pipeline(UNTIL, &"m".repeat(300));
    let b = q.buffer(8, Kind::Storage);
    let u = q.buffer(8, Kind::Uniform);
    let g1 = q.group(p, &[(0, 0, much)]);
    let g2 = q.group(p, &[(0, 0, u)]);
    let g3 = q.group(broken, &[(0, 0, b)]);
    let g = q.group(p, &[(0, 0, b)]);
    let w1 = q.run(g3, &[], [1, 1, 1]);
    let endless = q.run(g, &[], [1, 1, 1]);
    q.write(b, 0, count(5));
    let w = q.run(g, &[], [1, 1, 1]);
    let r1 = q.read(b, 8, 4);
    let r = q.read(b, 4, 4);
    let s = all(&mut q);
    let no = |w, e| Said::Refused(w, e);
    assert!(matches!(s[3], Said::Refused(What::Pipeline(p), Error::Shader(_)) if p == broken), "{:?}", s[3]);
    assert!(matches!(s[4], Said::Refused(What::Pipeline(p), Error::Shader(_)) if p == nameless), "{:?}", s[4]);
    assert_eq!(s[1..3], [no(What::Buffer(much), Error::Limit), no(What::Write(much), Error::Wrong)]);
    assert_eq!(s[5..], [no(What::Pipeline(long), Error::Limit), no(What::Group(g1), Error::Binding { set: 0, binding: 0 }), no(What::Group(g2), Error::Binding { set: 0, binding: 0 }), no(What::Group(g3), Error::Wrong),
        no(What::Run(w1), Error::Wrong), no(What::Run(endless), Error::Endless), Said::Done(w), no(What::Read(r1), Error::Wrong), Said::Data(r, 5u32.to_le_bytes().to_vec())]);
}

#[test]
fn it_never_waits_and_says_once_that_the_worker_is_gone() {
    let line = Line::new(Limits::default());
    let mut q = Queue::new(line.clone());
    line.0.borrow_mut().slow = true;
    let b = q.buffer(8, Kind::Storage);
    assert_eq!(q.step(), None);
    assert!(q.busy());
    line.0.borrow_mut().slow = false;
    assert_eq!(all(&mut q).len(), 1);
    line.0.borrow_mut().gone = true;
    q.read(b, 0, 4);
    q.read(b, 0, 4);
    assert_eq!(all(&mut q), [Said::Lost]);
    // Nothing is done any more, and nothing is waited for.
    q.buffer(8, Kind::Storage);
    q.read(b, 0, 4);
    assert!(!q.busy() && q.step().is_none() && q.wire().is_none());
}

/// The shader of the Fractals app passes the checks, and draws the set where it is.
#[test]
fn the_shader_of_the_fractals_app() {
    let mut q = Queue::new(Line::new(Limits::default()));
    let p = q.pipeline(include_bytes!("../../apps/fractals/src/fractals.spv"), "main");
    let (wide, rows) = (40u32, 30u32);
    let b = q.buffer(wide * rows * 4, Kind::Storage);
    let g = q.group(p, &[(0, 0, b)]);
    // From (-2, -1.5) on, a tenth from one pixel to the next: the axis is between rows 14 and 15.
    let f = f32::to_bits;
    let push: Vec<u8> = [f(-2.5), f(-1.5), f(0.1), wide, 0, 0, 0, 0, rows, 200, 1].iter().flat_map(|w| w.to_le_bytes()).collect();
    let w = q.run(g, &push, [wide.div_ceil(8), rows.div_ceil(8), 1]);
    let r = q.read(b, 0, (wide * rows * 4) as usize);
    let s = all(&mut q);
    assert_eq!(s[1], Said::Done(w), "{:?}", s[1]);
    let Said::Data(got, d) = &s[2] else { panic!("{:?}", s[2]) };
    assert_eq!(*got, r);
    let at = |x: u32, y: u32| u32::from_le_bytes(d[4 * (y * wide + x) as usize..][..4].try_into().unwrap());
    let inside = at(25, 15);
    assert_eq!(inside, 0x05050D);
    assert!(at(15, 14) == inside && at(0, 0) != inside && at(39, 15) != inside && at(0, 0) != at(39, 15));
    // The set is the same above and below its axis. (The colours next to it are not quite: there the last bit counts.)
    for y in 0..15 { for x in 0..wide { assert_eq!(at(x, y) == inside, at(x, 29 - y) == inside, "at {x}, {y}"); } }
}

macro_rules! shader { ($n:literal) => { include_bytes!(concat!("../../gfx/shaders/", $n, ".o.spv")) } }
fn drawing(depth: Option<Depth>) -> Drawing {
    let corner = VertexBuffer { stride: 32, per_copy: false, attributes: [0, 1].map(|n| Attribute { location: n, offset: 16 * n, format: VertexFormat::Float(4) }).to_vec() };
    Drawing { buffers: vec![corner], depth, ..Drawing::new(Format::Rgba8) }
}
fn area(x: usize, y: usize, w: usize, h: usize) -> Area { Area::new(x, y, w, h).unwrap() }

#[test]
fn a_picture_is_drawn_and_shown_in_another() {
    let mut q = Queue::new(Line::new(Limits::default()));
    let p = q.render((shader!("plain.vert"), "main"), (shader!("plain.frag"), "main"), drawing(Some(Depth { compare: Compare::Less, write: true })));
    let (a, z) = (q.image(8, 8, Format::Rgba8), q.depth_image(8, 8));
    // A square from corner to corner, by its four corners and six indices.
    let corners = q.buffer(128, Kind::Vertex);
    q.write(corners, 0, [[-1.0f32, -1.0], [1.0, -1.0], [-1.0, 1.0], [1.0, 1.0]].iter().flat_map(|c| [c[0], c[1], 0.25, 1.0, 0.2, 0.4, 0.6, 1.0]).flat_map(f32::to_le_bytes).collect());
    let order = q.buffer(12, Kind::Index);
    q.write(order, 0, [0u16, 1, 2, 2, 1, 3].iter().flat_map(|i| i.to_le_bytes()).collect());
    let whole = Viewport::whole(8, 8);
    let d = Draw { push: vec![0; 4], vertices: vec![(corners, 0)], indices: Some((order, 0, IndexFormat::U16)), scissor: Some(area(2, 0, 6, 8)), ..Draw::new(p, whole, 0..6) };
    let pass = Pass { depth_image: Some(z), color: Load::Clear([0.0, 0.0, 0.0, 1.0]), depth: Load::Clear(1.0), draws: vec![d], ..Pass::new(a, area(0, 0, 8, 8)) };
    let drawn = q.pass(pass.clone());
    let show = q.render((shader!("plain.vert"), "main"), (shader!("show.frag"), "main"), drawing(None));
    let g = q.group(show, &[(0, 0, Bound::TextureAndSampler(a, ColorSpace::Encoded, Sampler::new(Filter::Nearest, Wrap::Repeat)))]);
    let b = q.image(8, 8, Format::Rgba8);
    let by = [0.125f32, 0.125, -4.0, 0.0].iter().flat_map(|f| f.to_le_bytes()).collect();
    let shown = q.pass(Pass { target: b, depth_image: None, depth: Load::Keep, draws: vec![Draw { pipeline: show, group: Some(g), push: by, scissor: None, ..pass.draws[0].clone() }], ..pass.clone() });
    let on_itself = q.pass(Pass { target: a, depth_image: None, depth: Load::Keep, draws: vec![Draw { pipeline: show, group: Some(g), push: vec![0; 16], ..pass.draws[0].clone() }], ..pass.clone() });
    let (one, two, deep) = (q.download(a, area(1, 7, 2, 1)), q.download(b, area(5, 0, 2, 1)), q.download(z, area(1, 3, 2, 1)));
    let s = all(&mut q);
    let (black, blue) = ([0, 0, 0, 255], [51, 102, 153, 255]);
    let floats = |f: [f32; 2]| f.iter().flat_map(|f| f.to_le_bytes()).collect::<Vec<u8>>();
    assert_eq!(s[1..3], [Said::Done(drawn), Said::Done(shown)]);
    assert_eq!(s[3..], [Said::Refused(What::Run(on_itself), Error::Wrong), Said::Data(one, [black, blue].concat()), Said::Data(two, [black, blue].concat()), Said::Data(deep, floats([1.0, 0.25]))]);
}

/// A square is marked, and the next is drawn beside the marks only: with a depth image that has them, and with none else.
#[test]
fn marks_say_where_is_drawn() {
    let mut q = Queue::new(Line::new(Limits::default()));
    let by = |stencil| Drawing { stencil: Some(stencil), ..drawing(None) };
    let mut shaders = |how| q.render((shader!("plain.vert"), "main"), (shader!("plain.frag"), "main"), how);
    let mark = shaders(by(Stencil::both(StencilFace { pass: StencilOp::Replace, ..StencilFace::NONE })));
    let beside = shaders(by(Stencil::both(StencilFace { compare: Compare::NotEqual, ..StencilFace::NONE })));
    let (a, z, plain) = (q.image(8, 8, Format::Rgba8), q.depth_stencil_image(8, 8), q.depth_image(8, 8));
    let corners = q.buffer(128, Kind::Vertex);
    q.write(corners, 0, [[-1.0f32, -1.0], [1.0, -1.0], [-1.0, 1.0], [1.0, 1.0]].iter().flat_map(|c| [c[0], c[1], 0.25, 1.0, 0.2, 0.4, 0.6, 1.0]).flat_map(f32::to_le_bytes).collect());
    let order = q.buffer(12, Kind::Index);
    q.write(order, 0, [0u16, 1, 2, 2, 1, 3].iter().flat_map(|i| i.to_le_bytes()).collect());
    let square = |p, x, y| Draw { push: vec![0; 4], vertices: vec![(corners, 0)], indices: Some((order, 0, IndexFormat::U16)), mark: 7, ..Draw::new(p, Viewport { x, y, width: 4.0, height: 4.0, near: 0.0, far: 1.0 }, 0..6) };
    let pass = Pass { depth_image: Some(z), color: Load::Clear([0.0; 4]), stencil: Load::Clear(1), draws: vec![square(mark, 0.0, 0.0)], ..Pass::new(a, area(0, 0, 8, 8)) };
    let (one, two) = (q.pass(pass.clone()), q.pass(Pass { color: Load::Clear([0.0; 4]), stencil: Load::Keep, draws: vec![square(beside, 2.0, 2.0)], ..pass.clone() }));
    let (without, nowhere) = (q.pass(Pass { depth_image: Some(plain), stencil: Load::Keep, ..pass.clone() }), q.pass(Pass { depth_image: Some(plain), draws: vec![], ..pass.clone() }));
    let got = q.download(a, area(0, 0, 8, 8));
    let s = all(&mut q);
    assert_eq!(s[1..5], [Said::Done(one), Said::Done(two), Said::Refused(What::Run(without), Error::Wrong), Said::Refused(What::Run(nowhere), Error::Wrong)]);
    let Said::Data(r, d) = &s[5] else { panic!("{:?}", s[5]) };
    assert_eq!(*r, got);
    for (i, p) in d.chunks(4).enumerate() {
        let (x, y) = (i % 8, i / 8);
        let here = (2..6).contains(&x) && (2..6).contains(&y) && !(x < 4 && y < 4);
        assert_eq!(p, if here { [51, 102, 153, 255] } else { [0; 4] }, "at {x}, {y}");
    }
}

/// One square, and what is missing from its colour to white, in two pictures at once.
#[test]
fn a_shader_draws_on_several_images() {
    let mut q = Queue::new(Line::new(Limits::default()));
    let how = Drawing { others: vec![(Format::Bgra8, ColorSpace::Encoded)], ..drawing(None) };
    let p = q.render((shader!("plain.vert"), "main"), (shader!("pair.frag"), "main"), how.clone());
    let alone = q.render((shader!("plain.vert"), "main"), (shader!("pair.frag"), "main"), drawing(None));
    let many = q.render((shader!("plain.vert"), "main"), (shader!("pair.frag"), "main"), Drawing { others: [how.others[0]; 4].to_vec(), ..how });
    let (a, b, small) = (q.image(8, 8, Format::Rgba8), q.image(8, 8, Format::Bgra8), q.image(7, 8, Format::Bgra8));
    let corners = q.buffer(96, Kind::Vertex);
    q.write(corners, 0, [[-1.0f32, -1.0], [3.0, -1.0], [-1.0, 3.0]].iter().flat_map(|c| [c[0], c[1], 0.25, 1.0, 0.2, 0.4, 0.6, 1.0]).flat_map(f32::to_le_bytes).collect());
    let other = Other { image: b, color: Load::Clear([0.0, 0.0, 1.0, 1.0]), space: ColorSpace::Encoded };
    let d = Draw { vertices: vec![(corners, 0)], ..Draw::new(p, Viewport { x: 0.0, y: 0.0, width: 4.0, height: 8.0, near: 0.0, far: 1.0 }, 0..3) };
    let pass = Pass { color: Load::Clear([0.0; 4]), others: vec![other], draws: vec![Draw { scissor: Some(area(0, 0, 4, 8)), ..d }], ..Pass::new(a, area(0, 0, 8, 8)) };
    let good = q.pass(pass.clone());
    let bad = [vec![], vec![Other { image: a, ..other }], vec![Other { image: small, ..other }], vec![other, other]].map(|others| q.pass(Pass { others, ..pass.clone() }));
    let (one, two) = (q.download(a, area(3, 5, 2, 1)), q.download(b, area(3, 5, 2, 1)));
    let s = all(&mut q);
    assert_eq!(s[1..3], [Said::Refused(What::Pipeline(alone), Error::Parts(Some(1))), Said::Refused(What::Pipeline(many), Error::Limit)]);
    assert_eq!(s[3], Said::Done(good));
    assert_eq!(s[4..8], bad.map(|b| Said::Refused(What::Run(b), Error::Wrong)));
    assert_eq!(s[8..], [Said::Data(one, vec![51, 102, 153, 255, 0, 0, 0, 0]), Said::Data(two, vec![102, 153, 204, 255, 255, 0, 0, 255])]);
}

/// A square that ends in the middle of pixels: they have half of its colour. The pass has depths of its own, and takes no others.
#[test]
fn four_samples_make_edges_smooth() {
    let mut q = Queue::new(Line::new(Limits::default()));
    let how = |samples| Drawing { samples, depth: Some(Depth { compare: Compare::Less, write: true }), ..drawing(None) };
    let mut shaders = |how| q.render((shader!("plain.vert"), "main"), (shader!("plain.frag"), "main"), how);
    let (four, one) = (shaders(how(Samples::Four)), shaders(how(Samples::One)));
    let (a, z) = (q.image(8, 8, Format::Rgba8), q.depth_image(8, 8));
    let corners = q.buffer(128, Kind::Vertex);
    q.write(corners, 0, [[-1.0f32, -1.0], [1.0, -1.0], [-1.0, 1.0], [1.0, 1.0]].iter().flat_map(|c| [c[0], c[1], 0.25, 1.0, 1.0, 1.0, 1.0, 1.0]).flat_map(f32::to_le_bytes).collect());
    let order = q.buffer(12, Kind::Index);
    q.write(order, 0, [0u16, 1, 2, 2, 1, 3].iter().flat_map(|i| i.to_le_bytes()).collect());
    let square = |p| Draw { push: vec![0; 4], vertices: vec![(corners, 0)], indices: Some((order, 0, IndexFormat::U16)), ..Draw::new(p, Viewport { x: 2.5, y: 1.0, width: 4.0, height: 4.0, near: 0.0, far: 1.0 }, 0..6) };
    let pass = Pass { color: Load::Clear([0.0; 4]), depth: Load::Clear(1.0), draws: vec![square(four), square(four)], ..Pass::new(a, area(0, 0, 8, 8)) };
    let good = q.pass(pass.clone());
    let bad = [Pass { depth_image: Some(z), ..pass.clone() }, Pass { color: Load::Keep, ..pass.clone() }, Pass { depth: Load::Keep, ..pass.clone() }, Pass { draws: vec![square(four), square(one)], ..pass }].map(|p| q.pass(p));
    let got = q.download(a, area(0, 0, 8, 8));
    let s = all(&mut q);
    assert_eq!(s[1], Said::Done(good));
    for (s, b) in s[2..6].iter().zip(bad) { assert_eq!(*s, Said::Refused(What::Run(b), Error::Wrong)); }
    let Said::Data(r, d) = &s[6] else { panic!("{:?}", s[6]) };
    assert_eq!(*r, got);
    for (i, p) in d.chunks(4).enumerate() {
        let v = if !(1..5).contains(&(i / 8)) { 0 } else { match i % 8 { 2 | 6 => 128, 3..=5 => 255, _ => 0 } };
        assert_eq!(p, [v; 4], "at {}, {}", i % 8, i / 8);
    }
}

#[test]
fn large_images_go_in_parts_and_only_whole() {
    let line = Line::new(Limits { images: 8 << 20, ..Limits::default() });
    let mut q = Queue::new(line.clone());
    let i = q.image(700, 900, Format::Bgra8);
    let data: Vec<u8> = (0..500 * 800u32).flat_map(|n| n.wrapping_mul(2_654_435_761).to_le_bytes()).collect();
    q.upload(i, area(200, 50, 500, 800), data.clone());
    let r = q.download(i, area(199, 50, 501, 800));
    let s = all(&mut q);
    let Said::Data(got, back) = &s[1] else { panic!("{:?}", s.len()) };
    assert_eq!((*got, s.len()), (r, 2));
    for (row, want) in back.chunks(501 * 4).zip(data.chunks(500 * 4)) { assert!(row[..4] == [0; 4] && row[4..] == *want); }
    assert_eq!(line.0.borrow().asked[4..], [ipc::UPLOAD, ipc::UPLOAD, ipc::DOWNLOAD, ipc::DOWNLOAD]);
    // Not as much as the part has pixels, beyond the image, on something that was never made.
    q.upload(i, area(0, 0, 2, 2), vec![0; 12]);
    q.upload(i, area(0, 0, 70_000, 1), vec![0; 280_000]);
    let beyond = q.download(i, area(699, 0, 2, 1));
    let far = q.download(i, area(1 << 20, 0, 2, 1));
    let huge = q.image(1400, 1400, Format::Rgba8);
    let none = q.download(huge, area(0, 0, 1, 1));
    let on = q.pass(Pass::new(huge, area(0, 0, 1, 1)));
    q.drop_image(i);
    let gone = q.download(i, area(0, 0, 1, 1));
    let no = |w, e| Said::Refused(w, e);
    assert_eq!(all(&mut q), [no(What::Upload(i), Error::Wrong), no(What::Upload(i), Error::Wrong), no(What::Read(beyond), Error::Wrong), no(What::Read(far), Error::Wrong), no(What::Image(huge), Error::Limit),
        no(What::Read(none), Error::Wrong), no(What::Run(on), Error::Wrong), no(What::Read(gone), Error::Wrong)]);
}

#[test]
fn shaders_that_do_not_go_together() {
    let mut q = Queue::new(Line::new(Limits::default()));
    let mut how = drawing(None);
    let nobody = q.render((shader!("plain.vert"), "main"), (shader!("world.frag"), "main"), how.clone());
    let turned = q.render((shader!("plain.frag"), "main"), (shader!("plain.vert"), "main"), how.clone());
    let nameless = q.render((shader!("plain.vert"), "main"), (shader!("plain.frag"), "man"), how.clone());
    how.buffers[0].attributes[1].location = 3;
    let missing = q.render((shader!("plain.vert"), "main"), (shader!("plain.frag"), "main"), how);
    let s = all(&mut q);
    let of = |n: usize| match &s[n] { Said::Refused(What::Pipeline(p), e) => (*p, *e), s => panic!("{s:?}") };
    assert!(of(1).0 == nobody && matches!(of(1).1, Error::Parts(Some(_))), "{:?}", s[1]);
    assert!(of(2).0 == turned && matches!(of(2).1, Error::Shader(_)), "{:?}", s[2]);
    assert!(of(3).0 == nameless && matches!(of(3).1, Error::Shader(_)), "{:?}", s[3]);
    assert_eq!(of(4), (missing, Error::Parts(Some(1))));
}

#[test]
fn a_texture_has_all_its_smaller_sizes() {
    let line = Line::new(Limits::default());
    let mut q = Queue::new(line.clone());
    // Black and white in turn: from far away as light as half of its pixels are.
    let checks: Vec<u8> = (0..64 * 64).flat_map(|i| if (i % 64 + i / 64) % 2 == 0 { [255; 4] } else { [0, 0, 0, 255] }).collect();
    let t = q.texture_of(64, 64, Format::Rgba8, checks, ColorSpace::Srgb);
    let shader = include_bytes!("../../gfx/shaders/fitting.frag.o.spv");
    let p = q.render((include_bytes!("../../gfx/shaders/plain.vert.o.spv"), "main"), (shader, "main"), drawing(None));
    let g = q.group(p, &[(0, 0, Bound::TextureAndSampler(t, ColorSpace::Encoded, Sampler::new(Filter::Linear, appkit::gpu::Wrap::Repeat)))]);
    let v = q.buffer(6 * 32, Kind::Vertex);
    let corners: Vec<f32> = [[-1.0, -1.0], [3.0, -1.0], [-1.0, 3.0f32]].iter().flat_map(|c| [c[0], c[1], 0.5, 1.0, 0.0, 0.0, 0.0, 0.0]).collect();
    q.write(v, 0, corners.iter().flat_map(|f| f.to_le_bytes()).collect());
    let i = q.image(4, 4, Format::Rgba8);
    let mut seen = Vec::new();
    for scale in [1.0f32, 4.0] {
        let push = [scale / 64.0, scale / 64.0, 0.0, 0.0].iter().flat_map(|f: &f32| f.to_le_bytes()).collect();
        let d = Draw { group: Some(g), push, vertices: vec![(v, 0)], ..Draw::new(p, appkit::gpu::Viewport::whole(4, 4), 0..3) };
        q.pass(Pass { color: Load::Clear([0.0; 4]), draws: vec![d], ..Pass::new(i, area(0, 0, 4, 4)) });
        q.download(i, area(0, 0, 4, 4));
    }
    // One of no such size, and one with too few pixels; the next one is as it should be.
    let none = q.texture(4, 4, Format::Bgra8, 4);
    let short = q.texture_of(4, 4, Format::Bgra8, vec![0; 60], ColorSpace::Encoded);
    let one = q.texture_of(1, 1, Format::Bgra8, vec![5; 4], ColorSpace::Encoded);
    let r = q.download(one, area(0, 0, 1, 1));
    for s in all(&mut q) { match s { Said::Data(_, d) => seen.push(d), Said::Ready { .. } | Said::Done(_) => {} Said::Refused(w, e) => assert!([(What::Image(none), Error::Limit), (What::Upload(short), Error::Wrong)].contains(&(w, e)), "{w:?} {e:?}"), _ => panic!() } }
    let _ = r;
    assert_eq!(seen.len(), 3);
    assert_eq!((&seen[0][..8], &seen[1][..], &seen[2][..]), (&[255, 255, 255, 255, 0, 0, 0, 255][..], &[188, 188, 188, 255].repeat(16)[..], &[5; 4][..]));
    assert_eq!(line.0.borrow().asked.iter().filter(|a| **a == ipc::UPLOAD).count(), 7 + 1);
}

/// What is brighter than white stays so on its way: made here, added up there, and brought back; long ones in parts of whole pixels.
#[test]
fn light_brighter_than_white_comes_back() {
    let line = Line::new(Limits::default());
    let mut q = Queue::new(line.clone());
    let halves = |c: [f32; 4]| c.iter().flat_map(|v| to_half(*v).to_le_bytes()).collect::<Vec<u8>>();
    let of = |b: &[u8]| -> Vec<f32> { b.as_chunks().0.iter().map(|b| from_half(u16::from_le_bytes(*b))).collect() };
    let mut how = drawing(None);
    (how.format, how.blend) = (Format::Rgba16F, appkit::gpu::ColorBlend::Add);
    let p = q.render((include_bytes!("../../gfx/shaders/plain.vert.spv"), "main"), (include_bytes!("../../gfx/shaders/plain.frag.spv"), "main"), how);
    let v = q.buffer(3 * 32, Kind::Vertex);
    let corners: Vec<f32> = [[-1.0, -1.0], [3.0, -1.0], [-1.0, 3.0f32]].iter().flat_map(|c| [c[0], c[1], 0.5, 1.0, 30.0, -4.0, 1.0e-4, 0.5]).collect();
    q.write(v, 0, corners.iter().flat_map(|f| f.to_le_bytes()).collect());
    let i = q.image(4, 4, Format::Rgba16F);
    let d = Draw { push: vec![0; 4], vertices: vec![(v, 0)], ..Draw::new(p, appkit::gpu::Viewport::whole(4, 4), 0..3) };
    q.pass(Pass { color: Load::Clear([5.0, 0.0, 0.0, 0.5]), draws: vec![d.clone(), d], ..Pass::new(i, area(0, 0, 4, 4)) });
    q.download(i, area(3, 3, 1, 1));
    // A picture of its own, with its smaller sizes: they are the mean of the light.
    let t = q.texture_of(2, 1, Format::Rgba16F, [halves([100.0, 0.0, 0.0, 1.0]), halves([2.0, 0.0, 0.0, 1.0])].concat(), ColorSpace::Srgb);
    q.download(t, area(1, 0, 1, 1));
    // One of 300 x 300 has 720 000 bytes: more than go at once.
    let (long, bytes) = (q.image(300, 300, Format::Rgba16F), (0..720_000u32).map(|i| (i * 7 % 120) as u8).collect::<Vec<_>>());
    q.upload(long, area(0, 0, 300, 300), bytes.clone());
    q.download(long, area(0, 0, 300, 300));
    let short = q.upload(long, area(0, 0, 2, 1), vec![0; 8]);
    let _ = short;
    let mut seen = Vec::new();
    for s in all(&mut q) { match s { Said::Data(_, d) => seen.push(d), Said::Refused(w, e) => assert_eq!((w, e), (What::Upload(long), Error::Wrong)), _ => {} } }
    assert_eq!((of(&seen[0]), of(&seen[1])), (vec![65.0, -8.0, from_half(to_half(2.0e-4)), 1.5], vec![2.0, 0.0, 0.0, 1.0]));
    assert!(seen[2] == bytes);
    assert_eq!((seen.len(), line.0.borrow().w.used_images()), (3, 8 * (16 + 3 + 90_000)));
}

/// What was drawn becomes the smaller size of a texture, and is seen from as far away as that one is for.
#[test]
fn a_drawn_picture_goes_into_a_texture() {
    let mut q = Queue::new(Line::new(Limits::default()));
    let drawn = q.image(6, 5, Format::Rgba8);
    q.pass(Pass { color: Load::Clear([1.0, 0.0, 0.0, 1.0]), ..Pass::new(drawn, area(0, 0, 6, 5)) });
    let t = q.texture(8, 8, Format::Rgba8, 3);
    q.copy(drawn, area(1, 1, 4, 4), t, 1, (0, 0));
    let p = q.render((include_bytes!("../../gfx/shaders/plain.vert.o.spv"), "main"), (include_bytes!("../../gfx/shaders/fitting.frag.o.spv"), "main"), drawing(None));
    let g = q.group(p, &[(0, 0, Bound::TextureAndSampler(t, ColorSpace::Encoded, Sampler::new(Filter::Nearest, appkit::gpu::Wrap::Repeat)))]);
    let v = q.buffer(3 * 32, Kind::Vertex);
    let corners: Vec<f32> = [[-1.0, -1.0], [3.0, -1.0], [-1.0, 3.0f32]].iter().flat_map(|c| [c[0], c[1], 0.5, 1.0, 0.0, 0.0, 0.0, 0.0]).collect();
    q.write(v, 0, corners.iter().flat_map(|f| f.to_le_bytes()).collect());
    let i = q.image(2, 2, Format::Rgba8);
    for scale in [1.0f32, 2.0, 4.0] {
        let push = [scale / 8.0, scale / 8.0, 0.0, 0.0].iter().flat_map(|f: &f32| f.to_le_bytes()).collect();
        let d = Draw { group: Some(g), push, vertices: vec![(v, 0)], ..Draw::new(p, appkit::gpu::Viewport::whole(2, 2), 0..3) };
        q.pass(Pass { color: Load::Clear([0.0, 1.0, 0.0, 1.0]), draws: vec![d], ..Pass::new(i, area(0, 0, 2, 2)) });
        q.download(i, area(0, 0, 1, 1));
    }
    // Not as large as that, another format, and an image that was let go of.
    let halves = q.image(8, 8, Format::Rgba16F);
    q.copy(drawn, area(0, 0, 5, 4), t, 1, (0, 0));
    q.copy(drawn, area(0, 0, 4, 4), halves, 0, (0, 0));
    q.drop_image(halves);
    q.copy(halves, area(0, 0, 4, 4), t, 1, (0, 0));
    let said = all(&mut q);
    let seen: Vec<_> = said.iter().filter_map(|s| if let Said::Data(_, d) = s { Some(&d[..]) } else { None }).collect();
    assert_eq!(seen, [[0; 4], [255, 0, 0, 255], [0; 4]]);
    let refused: Vec<_> = said.iter().filter_map(|s| if let Said::Refused(w, e) = s { Some((*w, *e)) } else { None }).collect();
    assert_eq!(refused, [(What::Upload(t), Error::Wrong), (What::Upload(halves), Error::Wrong), (What::Upload(t), Error::Wrong)]);
}

/// The pictures among what was said.
fn frames(said: Vec<Said>) -> Vec<appkit::gpu::Frame> { said.into_iter().map(|s| if let Said::Frame(_, f) = s { f } else { panic!("{s:?}") }).collect() }
/// An image with other colours everywhere, and the same as 0x00RRGGBB.
fn colourful(q: &mut Queue<Line>, w: usize, h: usize, format: Format, seed: u32) -> (appkit::gpu::Image, Vec<u32>) {
    let px: Vec<u32> = (0..(w * h) as u32).map(|n| n.wrapping_mul(0x01_0305).wrapping_add(seed * 0x31_1077) & 0xFF_FFFF).collect();
    let i = q.image(w as u32, h as u32, format);
    q.upload(i, area(0, 0, w, h), px.iter().flat_map(|p| { let [b, g, r, _] = p.to_le_bytes(); if format == Format::Bgra8 { [b, g, r, 200] } else { [r, g, b, 200] } }).collect());
    (i, px)
}

#[test]
fn a_picture_is_shown_from_where_it_was_drawn() {
    let l = Line::new(Limits::default());
    let mut q = Queue::new(l.clone());
    let asked = || std::mem::take(&mut l.0.borrow_mut().asked);
    // Larger than what goes through the small memory at once.
    let (i, px) = colourful(&mut q, 700, 500, Format::Bgra8, 1);
    let (other, other_px) = colourful(&mut q, 700, 500, Format::Rgba8, 2);
    all(&mut q);
    asked();
    q.frame(i, area(0, 0, 700, 500));
    let first = frames(all(&mut q));
    assert_eq!(asked(), [ipc::LEND, ipc::SHOW]);
    assert!(first[0].size() == (700, 500) && first[0].pixels() == px);
    let mut some = [0; 5];
    first[0].row(690, 499, &mut some);
    assert_eq!(some, px[499 * 700 + 690..][..5]);
    // The first is still looked at, so the next one goes elsewhere; then the first one's place is free.
    q.frame(other, area(0, 0, 700, 500));
    let second = frames(all(&mut q));
    assert_eq!(asked(), [ipc::LEND, ipc::SHOW]);
    assert!(first[0].pixels() == px && second[0].pixels() == other_px, "red first is red, too");
    drop(first);
    q.frame(other, area(3, 2, 101, 50));
    let part = frames(all(&mut q));
    assert_eq!(asked(), [ipc::SHOW]);
    assert!((0..50).all(|y| part[0].pixels()[y * 101..][..101] == other_px[(y + 2) * 700 + 3..][..101]) && second[0].pixels() == other_px);
    // At most three: a fourth comes in pieces, and looks the same.
    q.frame(i, area(0, 0, 700, 500));
    q.frame(i, area(0, 0, 700, 500));
    let more = frames(all(&mut q));
    assert_eq!(asked(), [ipc::LEND, ipc::SHOW, ipc::LEND, ipc::SHOW][..2].iter().copied().chain([ipc::DOWNLOAD, ipc::DOWNLOAD]).collect::<Vec<_>>());
    assert!(more.len() == 2 && more.iter().all(|f| f.pixels() == px));
    // What is too small for a larger one is given back.
    drop((second, part, more));
    let (large, large_px) = colourful(&mut q, 1000, 700, Format::Bgra8, 3);
    all(&mut q);
    asked();
    q.frame(large, area(0, 0, 1000, 700));
    let f = frames(all(&mut q));
    assert_eq!(asked(), [ipc::DROP, ipc::DROP, ipc::DROP, ipc::LEND, ipc::SHOW]);
    assert!(f[0].pixels() == large_px && l.0.borrow().m.lent.len() == 1);
    // Only colours are pictures, and only what is there.
    let depth = q.depth_image(4, 4);
    let halves = q.image(4, 4, Format::Rgba16F);
    let r: Vec<_> = [q.frame(depth, area(0, 0, 4, 4)), q.frame(halves, area(0, 0, 4, 4)), q.frame(i, area(0, 0, 701, 500))].into_iter().map(|r| Said::Refused(What::Read(r), Error::Wrong)).collect();
    q.drop_image(i);
    let gone = q.frame(i, area(0, 0, 4, 4));
    let said = all(&mut q);
    assert_eq!(said, [&r[..], &[Said::Refused(What::Read(gone), Error::Wrong)]].concat());
    // The memory outlives the worker, for whoever still looks at it.
    l.0.borrow_mut().gone = true;
    q.frame(large, area(0, 0, 9, 9));
    assert_eq!(all(&mut q), [Said::Lost]);
    assert_eq!(f[0].pixels(), large_px);
}

#[test]
fn without_memory_for_it_a_picture_comes_in_pieces() {
    for (room, takes) in [(0, true), (usize::MAX, false)] {
        let l = Line::new(Limits::default());
        (l.0.borrow_mut().room, l.0.borrow_mut().m.takes) = (room, takes);
        let mut q = Queue::new(l.clone());
        let (i, px) = colourful(&mut q, 700, 500, Format::Rgba8, 5);
        all(&mut q);
        l.0.borrow_mut().asked.clear();
        for _ in 0..2 { q.frame(i, area(0, 0, 700, 500)); }
        let f = frames(all(&mut q));
        assert!(f.len() == 2 && f.iter().all(|f| f.pixels() == px));
        // (It is not asked again for as much.)
        let lend = if takes { 0 } else { 1 };
        assert_eq!(l.0.borrow().asked, [&[ipc::LEND][..lend], &[ipc::DOWNLOAD; 4]].concat());
        // For a smaller one there may be some.
        (l.0.borrow_mut().room, l.0.borrow_mut().m.takes) = (usize::MAX, true);
        l.0.borrow_mut().asked.clear();
        q.frame(i, area(0, 0, 70, 50));
        assert_eq!(frames(all(&mut q))[0].size(), (70, 50));
        assert_eq!(l.0.borrow().asked, [ipc::LEND, ipc::SHOW]);
    }
}

#[test]
fn a_window_shows_a_drawn_picture_like_any_other() {
    use appkit::{theme::Theme, ui::{Rect, Ui}};
    let mut fonts = gfx::text::Fonts::new(include_bytes!("../../assets/fonts/Inter-Regular-sub.ttf"), include_bytes!("../../assets/fonts/Inter-SemiBold-sub.ttf"), include_bytes!("../../assets/fonts/JetBrainsMono-Regular-sub.ttf"));
    let mut q = Queue::new(Line::new(Limits::default()));
    // As large as its place, smaller, and larger than it.
    for (w, h) in [(120, 90), (31, 40), (200, 90), (121, 91)] {
        let (i, px) = colourful(&mut q, w, h, Format::Bgra8, 7);
        q.frame(i, area(0, 0, w, h));
        let f = all(&mut q).into_iter().find_map(|s| if let Said::Frame(_, f) = s { Some(f) } else { None }).unwrap();
        for percent in [100, 150] {
            let scale = gfx::scale::Scale::from_percent(percent).unwrap();
            let mut picture = |how: &dyn Fn(&mut Ui)| {
                let mut ui = Ui::new(160, 120, Theme::default());
                ui.set_scale(percent);
                ui.image(5, Rect::new(20, 15, 120, 90), 0, 0, Vec::new(), "a picture");
                how(&mut ui);
                let mut cv = gfx::canvas::Canvas::of_points(160, 120, scale, 0);
                ui.draw(&mut cv, &mut fonts, 16);
                cv.px
            };
            let (a, b) = (picture(&|ui| ui.set_frame(5, f.clone())), picture(&|ui| ui.fine_image(5, w, h, px.clone())));
            assert!(a == b, "{w}x{h} at {percent} %");
            assert!(w > 120 || h > 90 || a.iter().filter(|p| px.contains(p)).count() >= w * h);
        }
    }
}
