//! Compute work as `gpud` does it for a program (`agx::compute`), here on the processor: the jobs of shaders/jobs.rs, numbers
//! that name nothing, limits, and what happens to things that are let go of while others need them. The same on a Vulkan
//! device is a matter for examples/agx_venus.rs.
#[allow(dead_code)]
#[path = "shaders/jobs.rs"]
mod jobs;
#[path = "compute/run.rs"]
mod run;
#[path = "compute/rules.rs"]
mod rules;
use aurora_gfx::agx::{compute::{Error, Limits, Nowhere, With, Worker}, shader, venus::device::Use};

fn worker(limits: Limits) -> Worker<Nowhere> { Worker::on_processor(limits) }

#[test]
fn the_jobs_come_out_as_they_should() {
    let mut w = worker(Limits::default());
    let mut n = 0;
    for job in jobs::all() {
        for optimized in [false, true] {
            let want = job.run(optimized).unwrap();
            for (name, g) in run::run(&mut w, &job, optimized).unwrap() { assert_eq!(g, want.iter().find(|x| x.0 == name).unwrap().1, "{name}"); n += 1; }
        }
    }
    assert!(n >= 20, "{n}");
    assert_eq!((w.used(), w.used_images()), (0, 0));
}

#[test]
fn pictures_come_out_as_they_should() {
    assert_eq!(rules::broken(&mut worker(Limits::default())), Vec::<String>::new());
    rules::beyond(worker(Limits { images: 1 << 20, ..Limits::default() }));
}

/// `gputest` draws with the interpreter on the 64 KiB of stack that every program starts with, and ran over its end once: what is kept of
/// corners was on the stack, 57 KiB of it.
#[test]
fn a_programs_first_stack_is_enough() {
    // (Without optimizing, functions take several times as much, and more in the test's own frames.)
    let size = if cfg!(debug_assertions) { 512 } else { 48 } << 10;
    std::thread::Builder::new().stack_size(size).spawn(pictures_come_out_as_they_should).unwrap().join().unwrap();
}

#[test]
fn a_program_names_only_what_it_made_and_has() {
    let mut w = worker(Limits::default());
    let p = w.pipeline(jobs::spirv("flow.comp.o"), "main").unwrap();
    let (a, b, u) = (w.buffer(384, Use::Storage).unwrap(), w.buffer(3072, Use::Storage).unwrap(), w.buffer(384, Use::Uniform).unwrap());
    let mut word = [9; 4];
    w.read(a, 380, &mut word).unwrap();
    assert_eq!(word, [0; 4], "new buffers are all zero");
    for (at, n) in [(384, 4), (380, 8), (2, 4), (0, 3), (u64::MAX - 3, 4)] {
        assert_eq!(w.write(a, at, &vec![1; n]), Err(Error::Range));
        assert_eq!(w.read(a, at, &mut vec![1; n]), Err(Error::Range));
    }
    assert_eq!(w.write(p, 0, &word), Err(Error::Unknown));
    assert_eq!(w.write(99, 0, &word), Err(Error::Unknown));
    assert_eq!(w.group(a, &[]), Err(Error::Unknown));
    assert_eq!(w.group(p, &[(0, 0, With::Buffer(a)), (0, 1, With::Buffer(p))]), Err(Error::Unknown));
    assert_eq!(w.group(p, &[(0, 0, With::Buffer(a))]), Err(Error::Binding { set: 0, binding: 1 }));
    assert_eq!(w.group(p, &[(0, 0, With::Buffer(u)), (0, 1, With::Buffer(b))]), Err(Error::Binding { set: 0, binding: 0 }));
    assert_eq!(w.group(p, &[(0, 0, With::Buffer(a)), (0, 1, With::Buffer(b)), (0, 2, With::Buffer(b))]), Err(Error::Binding { set: 0, binding: 2 }));
    assert_eq!(w.group(p, &[(0, 0, With::Buffer(a)), (0, 1, With::Buffer(b)), (7, 0, With::Buffer(b))]), Err(Error::Binding { set: 7, binding: 0 }));
    let g = w.group(p, &[(0, 0, With::Buffer(a)), (0, 1, With::Buffer(b))]).unwrap();
    assert_eq!(w.run(b, &[0; 8], [1, 1, 1]), Err(Error::Unknown));
    assert_eq!(w.run(g, &[0; 4], [1, 1, 1]), Err(Error::Limit), "push constants of another length");
    w.run(g, &[0; 8], [4, 3, 1]).unwrap();
    // What a group needs stays until the group goes.
    let used = w.used();
    for id in [a, b, p] { w.drop(id).unwrap(); }
    assert_eq!(w.drop(a), Err(Error::Unknown));
    assert_eq!(w.read(b, 0, &mut word), Err(Error::Unknown));
    assert_eq!(w.used(), used);
    w.run(g, &[0; 8], [4, 3, 1]).unwrap();
    w.drop(g).unwrap();
    assert_eq!(w.used(), 384);
}

#[test]
fn nobody_gets_more_than_the_limits() {
    let mut w = worker(Limits { bytes: 4096, images: 4096, objects: 3, steps: 1 << 20 });
    assert_eq!(w.buffer(8192, Use::Storage), Err(Error::Limit));
    assert_eq!(w.buffer(0, Use::Storage), Err(Error::Limit));
    assert_eq!(w.buffer(6, Use::Storage), Err(Error::Limit));
    let a = w.buffer(4000, Use::Storage).unwrap();
    assert_eq!(w.buffer(100, Use::Storage), Err(Error::Limit));
    w.drop(a).unwrap();
    for _ in 0..3 { w.buffer(1024, Use::Storage).unwrap(); }
    assert_eq!(w.buffer(4, Use::Storage), Err(Error::Limit), "a fourth thing");
    assert_eq!(w.pipeline(jobs::spirv("flow.comp.o"), "main"), Err(Error::Limit));
}

#[test]
fn a_shader_that_is_refused_or_never_ends_changes_nothing() {
    let mut w = worker(Limits { steps: 5000, ..Limits::default() });
    assert!(matches!(w.pipeline(&[1, 2, 3, 4], "main"), Err(Error::Shader(shader::Error::Module(_)))));
    assert!(matches!(w.pipeline(jobs::spirv("flow.comp.o"), "other"), Err(Error::Shader(_))));
    assert!(matches!(w.pipeline(jobs::spirv("plain.vert.o"), "main"), Err(Error::Shader(_))), "not a compute shader");
    let p = w.pipeline(jobs::spirv("flow.comp.o"), "main").unwrap();
    let (a, b) = (w.buffer(384, Use::Storage).unwrap(), w.buffer(3072, Use::Storage).unwrap());
    let g = w.group(p, &[(0, 0, With::Buffer(a)), (0, 1, With::Buffer(b))]).unwrap();
    w.write(b, 0, &[7; 3072]).unwrap();
    assert_eq!(w.run(g, &[0; 8], [4, 3, 1]), Err(Error::Endless));
    let mut got = [0; 3072];
    w.read(b, 0, &mut got).unwrap();
    assert_eq!(got, [7; 3072]);
}
