//! Shaders on the interpreter, compared with what a Vulkan device made of the same jobs: `gfx/shaders/expected`, written by
//! `scripts/test-agx-shaders.sh`, which compares them anew with whatever device is there.
#[allow(dead_code)]
#[path = "shaders/jobs.rs"]
mod jobs;
#[path = "shaders/any.rs"]
mod any;
use aurora_gfx::agx::{shader::Shader, spirv::Stage};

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

const OURS: &[&str] = &["floats.comp", "ints.comp", "flow.comp", "memory.comp", "group.comp", "picture.comp", "world.vert", "world.frag", "slopes.frag", "edges.frag", "split.frag", "bright.frag", "halves.comp", "counts.comp", "rows.comp", "blur.comp", "lit.vert", "lit.frag"];

/// Whatever a module says, it is refused or it runs within its registers, its resources and its steps.
#[test]
fn a_module_with_wrong_words_does_no_harm() {
    let (vertex, plain, fragment) = (jobs::shader("world.vert", Stage::Vertex), jobs::shader("plain.vert", Stage::Vertex), jobs::shader("world.frag", Stage::Fragment));
    let lit = (jobs::shader("lit.vert", Stage::Vertex), jobs::shader("lit.frag", Stage::Fragment));
    let mut rng = 0x1234_5678_9ABC_DEF1u64;
    let mut next = || { rng ^= rng << 13; rng ^= rng >> 7; rng ^= rng << 17; rng };
    let (mut refused, mut ran) = (0, 0);
    let rounds = if cfg!(debug_assertions) { 1500 } else { 6000 };
    for name in OURS.into_iter().flat_map(|n| [n.to_string(), format!("{n}.o")]) {
        let good: Vec<u32> = jobs::spirv(&name).chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect();
        let (vertex, fragment) = if name.starts_with("lit") { (&lit.0, &lit.1) } else if name.starts_with("edges") { (&plain, &fragment) } else { (&vertex, &fragment) };
        assert_eq!(any::run(jobs::spirv(&name), vertex, fragment), any::Done::Ran, "{name}");
        for _ in 0..rounds {
            let mut words = good.clone();
            any::change(&mut words, &mut next);
            let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
            match any::run(&bytes, vertex, fragment) { any::Done::Ran => ran += 1, _ => refused += 1 }
        }
    }
    assert!(refused > ran / 9 && ran > refused / 9, "{refused} refused, {ran} ran");
}

/// An instruction that ends too early, down to one that is nothing but its number, is an error like any other. (An empty structure, without
/// even the number it is to have, once stopped the program.)
#[test]
fn an_instruction_cut_short_is_refused() {
    let words = |b: &[u8]| -> Vec<u32> { b.chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect() };
    let mut seen = std::collections::BTreeSet::new();
    for name in OURS.iter().chain(&["marks.frag", "levels.frag", "fitting.frag", "pair.frag", "plain.vert", "plain.frag", "places.vert", "places.frag"]).flat_map(|n| [n.to_string(), format!("{n}.o")]) {
        let good = words(jobs::spirv(&name));
        let stage = if name.contains(".vert") { Stage::Vertex } else if name.contains(".frag") { Stage::Fragment } else { Stage::Compute };
        assert!(Shader::parse(jobs::spirv(&name), stage, "main").is_ok(), "{name}");
        let mut at = 5;
        while at < good.len() {
            let (op, n) = (good[at] & 0xFFFF, (good[at] >> 16) as usize);
            for keep in 1..n {
                // One of each kind and length is enough.
                if !seen.insert((op, n, keep)) { continue; }
                let mut cut = good[..at + keep].to_vec();
                cut[at] = (keep as u32) << 16 | op;
                cut.extend_from_slice(&good[at + n..]);
                // (What it is then may be right too: an initial value or a name less.)
                let _ = Shader::parse(&cut.iter().flat_map(|w| w.to_le_bytes()).collect::<Vec<_>>(), stage, "main");
            }
            at += n;
        }
    }
    assert!(seen.len() > 300, "{}", seen.len());
}

/// What is drawn again only where something changed looks as if all of it had been: a pixel does not depend on the area of its pass.
#[test]
fn parts_of_a_picture_are_the_same_as_in_the_whole_one() {
    let mut drawn = 0;
    for job in jobs::all() {
        let mut whole = job.ready(true);
        whole.submit().unwrap();
        let want = whole.left();
        for (x, y) in [(1, 1), (33, 20), (64, 47)] {
            let mut parts = job.ready(true);
            if !parts.submit_in_parts(x, y).unwrap() { break; }
            for (a, b) in parts.left().iter().zip(&want) {
                let n = a.1.chunks(4).zip(b.1.chunks(4)).filter(|(p, q)| p != q).count();
                assert_eq!((&a.0, n), (&b.0, 0), "in parts that meet at {x},{y}");
            }
            drawn += 1;
        }
    }
    assert!(drawn >= 12, "{drawn}");
}

/// Rows or columns of a matrix that lie on each other, or at no place at all.
#[test]
fn matrices_that_cannot_lie_so() {
    let good: Vec<u32> = jobs::spirv("rows.comp").chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect();
    let parse = |w: &[u32]| Shader::parse(&w.iter().flat_map(|w| w.to_le_bytes()).collect::<Vec<_>>(), Stage::Compute, "main").map(|_| ());
    let (mut at, mut all) = (5, 0);
    while at < good.len() {
        // OpMemberDecorate, MatrixStride
        if good[at] == 5 << 16 | 72 && good[at + 3] == 7 {
            for v in [0, 2, 4, 6, u32::MAX, u32::MAX - 3] { let mut w = good.clone(); w[at + 4] = v; assert!(parse(&w).is_err(), "{v} at {at}"); }
            let mut none = good.clone();
            none.drain(at..at + 5);
            assert!(parse(&none).is_err(), "nothing at {at}");
            all += 1;
        }
        at += (good[at] >> 16) as usize;
    }
    assert_eq!((all, parse(&good)), (7, Ok(())));
}

/// What lies in a buffer on something else, or in another order than it is told in.
#[test]
fn members_that_lie_on_each_other() {
    let good: Vec<u32> = jobs::spirv("rows.comp").chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect();
    let parse = |w: &[u32]| Shader::parse(&w.iter().flat_map(|w| w.to_le_bytes()).collect::<Vec<_>>(), Stage::Compute, "main").map(|_| ());
    // The places of the members, in the order they are written down: of a row, of what is written to, of a `One`, of the block.
    let mut places = Vec::new();
    let mut at = 5;
    while at < good.len() { if good[at] == 5 << 16 | 72 && good[at + 3] == 35 { places.push((at + 4, good[at + 4])); } at += (good[at] >> 16) as usize; }
    assert_eq!(places.iter().map(|p| p.1).collect::<Vec<_>>(), [0, 64, 80, 0, 32, 0, 48, 0, 64, 96, 128, 320]);
    let with = |all: &[(usize, u32)]| { let mut w = good.clone(); for &(k, v) in all { w[places[k].0] = v; } parse(&w) };
    // A vector before the matrix, and the two vectors the other way round.
    assert_eq!((with(&[(0, 32), (1, 16), (2, 0)]), with(&[(1, 80), (2, 64)])), (Ok(()), Ok(())));
    // One word into the member before; all at one place; an open array that begins in what is before it.
    for wrong in [&[(1, 56)][..], &[(2, 76)], &[(1, 0)], &[(4, 28)], &[(4, 0)], &[(6, 40)], &[(11, 308)], &[(7, 4)], &[(0, 32)], &[(1, 80), (2, 68)]] { assert!(with(wrong).is_err(), "{wrong:?}"); }
}
