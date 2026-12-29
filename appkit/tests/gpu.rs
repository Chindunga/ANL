//! What an app asks of the GPU worker, against the worker's own side of it (`gfx::agx::compute::serve`) on the processor.
use appkit::gpu::{Error, Gone, Kind, Queue, Said, What, Wire, PART};
use gfx::agx::compute::{serve::{ipc, serve, Shared}, Limits, Nowhere, Worker};
use std::cell::RefCell;
use std::rc::Rc;

const UNTIL: &[u8] = include_bytes!("../../gfx/shaders/until.comp.spv");

struct Memory(Vec<u8>);
impl Shared for Memory {
    fn take(&self, n: usize) -> Vec<u8> { self.0[..n].to_vec() }
    fn give(&mut self, b: &[u8]) { self.0[..b.len()].copy_from_slice(b); }
}
struct There { w: Worker<Nowhere>, m: Memory, answer: Option<[u8; ipc::ANSWER]>, asked: Vec<u32>, slow: bool, gone: bool }
#[derive(Clone)]
struct Line(Rc<RefCell<There>>);
impl Line {
    fn new(limits: Limits) -> Line { Line(Rc::new(RefCell::new(There { w: Worker::on_processor(limits), m: Memory(vec![0; PART]), answer: None, asked: Vec::new(), slow: false, gone: false }))) }
}
impl Wire for Line {
    fn send(&mut self, b: &[u8]) -> Result<(), Gone> {
        let t = &mut *self.0.borrow_mut();
        if t.gone { return Err(Gone); }
        assert!(t.answer.is_none(), "one request at a time");
        let q = ipc::Ask::from(b).unwrap();
        t.asked.push(q.op);
        t.answer = Some(serve(&mut t.w, &q, &b[ipc::ASK..], &mut t.m).bytes());
        Ok(())
    }
    fn hear(&mut self) -> Result<Option<[u8; ipc::ANSWER]>, Gone> { let t = &mut *self.0.borrow_mut(); if t.gone { Err(Gone) } else if t.slow { Ok(None) } else { Ok(t.answer.take()) } }
    fn put(&mut self, b: &[u8]) { self.0.borrow_mut().m.0[..b.len()].copy_from_slice(b); }
    fn take(&mut self, to: &mut [u8]) { to.copy_from_slice(&self.0.borrow().m.0[..to.len()]); }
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
    assert!(q.busy());
    assert_eq!(all(&mut q), [Said::Ready { on_gpu: false, bytes: 48 << 20 }, Said::Done(w), Said::Data(r, 1000u32.to_le_bytes().to_vec())]);
    assert!(!q.busy());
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
    assert_eq!(line.0.borrow().asked[2..], [ipc::WRITE, ipc::WRITE, ipc::WRITE, ipc::READ, ipc::READ, ipc::READ]);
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
