#![no_main]
//! Shader modules: framing, and then all of it. What passes the checks is run, with small images and buffers for all it wants.
//! Input that is no module picks one of ours and what is changed in it, so that much of what is tried gets past the checks.
use aurora_gfx::agx::{shader::Shader, spirv::{Module, Stage, MAX_BYTES, MAX_ENTRY_POINTS}};
use libfuzzer_sys::fuzz_target;
use std::sync::{Arc, OnceLock};

#[path = "../../gfx/tests/shaders/any.rs"]
mod any;

macro_rules! ours { ($($n:literal)*) => { [$(include_bytes!(concat!("../../gfx/shaders/", $n, ".spv")), include_bytes!(concat!("../../gfx/shaders/", $n, ".o.spv")),)*] } }
static OURS: [&[u8]; 52] = ours!("floats.comp" "ints.comp" "flow.comp" "memory.comp" "group.comp" "picture.comp" "world.vert" "world.frag" "plain.vert" "plain.frag" "marks.frag" "slopes.frag" "edges.frag" "levels.frag" "fitting.frag" "split.frag" "bright.frag" "halves.comp" "counts.comp" "pair.frag" "rows.comp" "places.vert" "places.frag" "blur.comp" "lit.vert" "lit.frag");

fn run(bytes: &[u8]) {
    // The other half of a pipeline: of world, of plain and of lit, until one fits.
    static OTHERS: OnceLock<[[Arc<Shader>; 2]; 3]> = OnceLock::new();
    let others = OTHERS.get_or_init(|| [[12, 14], [16, 18], [48, 50]].map(|w| [(w[0], Stage::Vertex), (w[1], Stage::Fragment)].map(|(i, stage)| Arc::new(Shader::parse(OURS[i], stage, "main").unwrap()))));
    let _ = others.iter().find(|[vertex, fragment]| any::run(bytes, vertex, fragment) != any::Done::NoPipeline);
}

fuzz_target!(|data: &[u8]| {
    if let Ok(module) = Module::parse(data) {
        assert!(module.words().len() * 4 <= MAX_BYTES);
        assert_eq!(module.words().len() * 4, data.len());
        assert!(module.entry_points().len() <= MAX_ENTRY_POINTS);
        for entry in module.entry_points() {
            assert_eq!(module.entry(entry.stage, &entry.name), Some(entry));
        }
        // The normalized module must parse equivalently in the opposite order.
        let bytes: Vec<u8> = module.words().iter().flat_map(|w| w.to_be_bytes()).collect();
        let other = Module::parse(&bytes).expect("normalized framing");
        assert_eq!(module.words(), other.words());
        assert_eq!(module.entry_points(), other.entry_points());
        run(data);
    } else if let [which, rest @ ..] = data {
        let mut words: Vec<u32> = OURS[*which as usize % OURS.len()].chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect();
        // Three bytes for every choice; what is not given is 0.
        let mut from = rest.chunks(3);
        any::change(&mut words, &mut || from.next().map_or(0, |c| c.iter().fold(0, |n, b| n << 8 | u64::from(*b))));
        run(&words.iter().flat_map(|w| w.to_le_bytes()).collect::<Vec<_>>());
    }
});
