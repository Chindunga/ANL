//! Shaders on the interpreter, compared with what a Vulkan device made of the same jobs: `gfx/shaders/expected`, written by
//! `scripts/test-agx-shaders.sh`, which compares them anew with whatever device is there.
#[allow(dead_code)]
#[path = "shaders/jobs.rs"]
mod jobs;
#[path = "shaders/any.rs"]
mod any;
use aurora_gfx::agx::spirv::Stage;

#[test]
fn shaders_do_what_they_do_on_a_vulkan_device() {
    let mut wrong = Vec::new();
    for job in jobs::all() {
        for optimized in [false, true] {
            for (name, got) in job.run(optimized).unwrap() {
                let want = std::fs::read(format!("{}/shaders/expected/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap_or_else(|e| panic!("{name}: {e}"));
                if let Err(e) = job.near.check(&name, &got, &want) { wrong.push(format!("{e}{}", if optimized { " (optimized)" } else { "" })); }
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// Whatever a module says, it is refused or it runs within its registers, its resources and its steps.
#[test]
fn a_module_with_wrong_words_does_no_harm() {
    let (vertex, fragment) = (jobs::shader("world.vert", Stage::Vertex), jobs::shader("world.frag", Stage::Fragment));
    let mut rng = 0x1234_5678_9ABC_DEF1u64;
    let mut next = || { rng ^= rng << 13; rng ^= rng >> 7; rng ^= rng << 17; rng };
    let (mut refused, mut ran) = (0, 0);
    let rounds = if cfg!(debug_assertions) { 1500 } else { 6000 };
    for name in ["floats.comp", "ints.comp", "flow.comp", "memory.comp", "group.comp", "picture.comp", "world.vert", "world.frag"].into_iter().flat_map(|n| [n.to_string(), format!("{n}.o")]) {
        let good: Vec<u32> = jobs::spirv(&name).chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect();
        assert_eq!(any::run(jobs::spirv(&name), &vertex, &fragment), any::Done::Ran, "{name}");
        for _ in 0..rounds {
            let mut words = good.clone();
            any::change(&mut words, &mut next);
            let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
            match any::run(&bytes, &vertex, &fragment) { any::Done::Ran => ran += 1, _ => refused += 1 }
        }
    }
    assert!(refused > ran / 9 && ran > refused / 9, "{refused} refused, {ran} ran");
}
