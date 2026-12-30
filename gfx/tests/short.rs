//! No memory left, at every place of a submission where some is asked for: AGX says so, everything is as it was, and the same
//! work gives the right result once there is memory again.
#[allow(dead_code)]
#[path = "shaders/jobs.rs"]
mod jobs;
use aurora_gfx::{agx::{
    buffers::{self, BufferDesc, BufferHandle, BufferPool, Layout, Usage}, commands, pipeline::RunError, render::{Area, ColorSpace, Filter, Load, Pass, PassEncoder, SamplingOptions, SolidPipeline, TextureBlend},
    resources::{self, ImageHandle, ImagePool}, scene::{self, Layer, Scene}, state::{ImageBarrier, ImageState}, surface::{self, Surface}, work::Recorder, Capabilities, Format, ImageDesc, SoftwareQueue, SubmitError,
}, damage::Region, Canvas};
use std::{alloc::{GlobalAlloc, Layout as Room, System}, cell::Cell, fmt::Debug};

/// The machine's memory, of which one piece can be refused: the one that is asked for after `LEFT` others, in this thread.
struct Short;
const NEVER: u64 = u64::MAX;
thread_local! {
    static LEFT: Cell<u64> = const { Cell::new(NEVER) };
}
fn refused() -> bool {
    LEFT.try_with(|l| match l.get() { NEVER => false, 0 => { l.set(NEVER); true } n => { l.set(n - 1); false } }).unwrap_or(false)
}
unsafe impl GlobalAlloc for Short {
    unsafe fn alloc(&self, l: Room) -> *mut u8 { if refused() { told(l.size()); core::ptr::null_mut() } else { unsafe { System.alloc(l) } } }
    unsafe fn dealloc(&self, p: *mut u8, l: Room) { unsafe { System.dealloc(p, l) } }
    unsafe fn alloc_zeroed(&self, l: Room) -> *mut u8 { if refused() { told(l.size()); core::ptr::null_mut() } else { unsafe { System.alloc_zeroed(l) } } }
    unsafe fn realloc(&self, p: *mut u8, l: Room, n: usize) -> *mut u8 { if refused() { told(n); core::ptr::null_mut() } else { unsafe { System.realloc(p, l, n) } } }
}
#[global_allocator]
static MEMORY: Short = Short;
/// Code that cannot go on without its memory ends the whole test. SHORT=1 says where that was.
fn told(bytes: usize) { if std::env::var_os("SHORT").is_some() { eprintln!("{bytes} bytes refused at\n{}", std::backtrace::Backtrace::force_capture()); } }

/// Does `act` with one piece of memory after the other refused, until none is. `see`: everything that must not change then. The number of pieces.
fn all<S, E: Debug, V: PartialEq + Debug>(name: &str, make: impl Fn() -> S, act: impl Fn(&mut S) -> Result<(), E>, see: impl Fn(&mut S) -> V, short: impl Fn(&E) -> bool) -> u64 {
    let mut good = make();
    act(&mut good).unwrap_or_else(|e| panic!("{name}: {e:?}"));
    let want = see(&mut good);
    for n in 0.. {
        let mut s = make();
        let before = see(&mut s);
        LEFT.set(n);
        let done = act(&mut s);
        let reached = LEFT.replace(NEVER) == NEVER;
        match done {
            Ok(()) => assert!(!reached, "{name}: done without piece {n}, which was refused"),
            Err(e) => {
                assert!(reached && short(&e), "{name}: {e:?} at piece {n}");
                assert!(see(&mut s) == before, "{name}: something is different after piece {n} was refused");
                act(&mut s).unwrap_or_else(|e| panic!("{name}: {e:?} after piece {n} had been refused"));
            }
        }
        assert!(see(&mut s) == want, "{name}: another result after piece {n}");
        if !reached { return n; }
    }
    unreachable!()
}

#[test]
fn shaders_leave_everything_as_it_was() {
    for job in jobs::all() {
        let n = all(job.name, || job.ready(true), |r| r.submit().map(|_| ()), |r| r.left(), |e| *e == RunError::Allocation);
        assert!(n >= 3, "{}: only {n} pieces", job.name);
    }
}

fn area(x: usize, y: usize, w: usize, h: usize) -> Area { Area::new(x, y, w, h).unwrap() }
const HOW: SamplingOptions = SamplingOptions { blend: TextureBlend::SourceOver(200), filter: Filter::Linear, color_space: ColorSpace::Srgb };

/// Two images and a buffer.
struct Set { images: ImagePool, buffers: BufferPool, queue: SoftwareQueue, to: ImageHandle, from: ImageHandle, buffer: BufferHandle }
impl Set {
    fn new() -> Set {
        let (mut images, mut buffers) = (ImagePool::new(Capabilities::software(1 << 16), 1 << 16), BufferPool::new(1 << 12));
        let mut image = |w: u32, h: u32, last| {
            let i = images.create(ImageDesc::new(w, h, Format::Rgba8)).unwrap();
            images.barrier(i, ImageBarrier { before: ImageState::Undefined, after: ImageState::TransferDst }).unwrap();
            images.upload(i, 0, &(0..w * h * 4).map(|k| (k * 37 + w) as u8).collect::<Vec<u8>>()).unwrap();
            images.barrier(i, ImageBarrier { before: ImageState::TransferDst, after: last }).unwrap();
            i
        };
        let (to, from) = (image(20, 16, ImageState::ColorAttachment), image(9, 7, ImageState::ShaderRead));
        let buffer = buffers.create(BufferDesc { bytes: 512, usage: Usage::TRANSFER_SRC.with(Usage::TRANSFER_DST) }).unwrap();
        Set { images, buffers, queue: SoftwareQueue::default(), to, from, buffer }
    }
    /// States, pixels and bytes, and how much memory the pools say is in use.
    fn see(&mut self) -> (Vec<(ImageState, Vec<u8>)>, Vec<u8>, usize, usize, u64) {
        let of = [self.to, self.from].map(|i| {
            let before = self.images.state(i).unwrap();
            let after = ImageState::TransferSrc;
            if before != after { self.images.barrier(i, ImageBarrier { before, after }).unwrap(); }
            let v = self.images.bytes(i).unwrap().to_vec();
            if before != after { self.images.barrier(i, ImageBarrier { before: after, after: before }).unwrap(); }
            (before, v)
        });
        let mut b = vec![0; 512];
        self.buffers.read(self.buffer, 0, &mut b).unwrap();
        (of.to_vec(), b, self.images.used_bytes(), self.buffers.used_bytes(), self.queue.completed())
    }
    fn pass(&self) -> Result<Pass, commands::Error> {
        let mut p = PassEncoder::begin(area(1, 1, 16, 14), Load::Clear(0x204060))?;
        p.draw_rect(SolidPipeline::source_over(100), (2, 2, 9, 9), 0xC08040)?;
        p.draw_texture(self.from, area(0, 0, 9, 7), (3, 3, 13, 11), HOW)?;
        Ok(p.finish())
    }
}
/// Any of AGX's errors.
#[derive(Debug)]
enum Any { Record(commands::Error), Submit(SubmitError), Buffer(buffers::Error), Image(resources::Error), Scene(scene::Error), Surface(surface::Error) }
macro_rules! any { ($($n:ident $t:ty)*) => { $(impl From<$t> for Any { fn from(e: $t) -> Any { Any::$n(e) } })* } }
any!(Record commands::Error Submit SubmitError Buffer buffers::Error Image resources::Error Scene scene::Error Surface surface::Error);
fn short(e: &Any) -> bool {
    use resources::Error::Allocation as Images;
    matches!(e, Any::Record(commands::Error::Allocation) | Any::Submit(SubmitError::Allocation | SubmitError::ImageTarget(Images) | SubmitError::Buffer(buffers::Error::Allocation)) | Any::Buffer(buffers::Error::Allocation) | Any::Image(Images)
        | Any::Scene(scene::Error::Allocation) | Any::Surface(surface::Error::Image(Images) | surface::Error::Submit(SubmitError::ImageTarget(Images))))
}

#[test]
fn work_leaves_everything_as_it_was() {
    let n = all("a pass", Set::new, |s| { let p = s.pass()?; s.queue.submit_image_pass(&p, &mut s.images, s.to)?; Ok(()) }, Set::see, short);
    assert!(n > 0);
    let n = all("work of several steps", Set::new, |s| {
        let mut r = Recorder::new();
        let turn = |a, b| ImageBarrier { before: a, after: b };
        r.pass(s.pass()?, s.to)?;
        r.barrier(s.to, turn(ImageState::ColorAttachment, ImageState::TransferSrc))?;
        r.copy_image_to_buffer(s.to, area(0, 0, 4, 4), s.buffer, Layout { offset: 0, bytes_per_row: 16 })?;
        r.barrier(s.to, turn(ImageState::TransferSrc, ImageState::ColorAttachment))?;
        r.sample_image(s.from, s.to, area(0, 0, 9, 7), area(2, 3, 12, 11), HOW)?;
        s.queue.submit_work(&r.finish(), &mut s.images, &mut s.buffers).map_err(|e| e.error)?;
        Ok(())
    }, Set::see, short);
    assert!(n > 2, "{n}");
}

#[test]
fn pools_count_only_what_is_there() {
    let n = all("an image and a buffer", Set::new, |s| {
        let i = s.images.create(ImageDesc::new(30, 20, Format::Bgra8))?;
        let b = s.buffers.create(BufferDesc { bytes: 700, usage: Usage::STORAGE });
        // What came before the refusal is given back by who asked for it.
        if b.is_err() { s.images.destroy(i)?; }
        b?;
        Ok(())
    }, Set::see, short);
    assert!(n >= 2, "{n}");
}

#[test]
fn a_scene_changes_whole_or_not_at_all() {
    struct Shown { set: Set, scene: Scene, ids: Vec<scene::LayerId> }
    let make = || {
        let mut set = Set::new();
        set.images.barrier(set.to, ImageBarrier { before: ImageState::ColorAttachment, after: ImageState::ShaderRead }).unwrap();
        let mut scene = Scene::new(40, 30);
        let mut c = scene.change().unwrap();
        let ids = [(set.to, 2, 3), (set.from, 10, 9)].map(|(i, x, y)| { let mut l = Layer::new(&set.images, i, x, y).unwrap(); l.color_space = ColorSpace::Srgb; c.add(l).unwrap() }).to_vec();
        c.commit(&set.images).unwrap();
        scene.take_damage();
        Shown { set, scene, ids }
    };
    let act = |s: &mut Shown| {
        let mut l = Layer::new(&s.set.images, s.set.from, 20, 11)?;
        l.color_space = ColorSpace::Srgb;
        let mut c = s.scene.change()?;
        c.add(l)?;
        c.layer(s.ids[0])?.opacity = 90;
        c.redrawn(s.ids[1])?;
        c.commit(&s.set.images)?;
        Ok(())
    };
    let see = |s: &mut Shown| {
        let mut screen = Canvas::new(40, 30, 0x101010);
        s.scene.draw(&mut SoftwareQueue::default(), &s.set.images, &mut screen).unwrap();
        (s.scene.len(), screen.px)
    };
    assert!(all("a scene", make, act, see, short) >= 2);
    // All layers can be taken away with no memory at all, and what they covered is drawn again.
    let mut s = make();
    let (from, to) = (s.set.images.used_bytes(), s.set.from);
    LEFT.set(0);
    s.scene.clear();
    let gone = s.set.images.destroy(to);
    assert_eq!((LEFT.replace(NEVER), gone, s.scene.len()), (0, Ok(()), 0));
    assert!(s.set.images.used_bytes() < from);
    let again = s.scene.take_damage();
    for (x, y) in [(2, 3), (18, 15), (21, 18)] { assert!(again.iter().any(|r| r.contains(&Region::new(x, y, x + 1, y + 1))), "{x},{y}: {again:?}"); }
    s.scene.change().unwrap().commit(&s.set.images).unwrap();
    // Drawing it: the screen stays as it was.
    let n = all("a scene on a screen", || (make(), Canvas::new(40, 30, 0x334455), SoftwareQueue::default()), |(s, screen, q)| Ok(s.scene.draw(q, &s.set.images, screen)?), |(_, screen, _)| screen.px.clone(), short);
    assert!(n > 0);
}

#[test]
fn a_surface_keeps_its_picture() {
    let one = |c: u32, w: usize| PassEncoder::begin(area(0, 0, w, 4), Load::Clear(c)).map(|p| p.finish());
    let make = || { let mut s = Surface::new(ImageDesc::new(8, 4, Format::Rgba8), 3, 1 << 12).unwrap(); s.acquire().present(&one(0x224466, 8).unwrap()).unwrap(); s };
    let see = |s: &mut Surface| s.front().map(|p| (p.serial, p.pixels.to_vec()));
    assert!(all("the next picture", make, |s| { let p = one(0x99AABB, 5)?; s.acquire().present(&p)?; Ok(()) }, see, short) > 0);
    let n = all("another size", make, |s| { s.resize(ImageDesc::new(6, 5, Format::Bgra8))?; Ok(()) }, |s| (see(s), s.descriptor()), short);
    assert!(n > 3, "{n}");
}
