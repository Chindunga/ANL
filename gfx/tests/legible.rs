//! Every word on the desktop can be read, in each look: what is written stands out from what it is written on.
use aurora_gfx::surface::contrast;
mod common;
#[path = "common/full.rs"]
mod full;
#[path = "common/scenes.rs"]
mod scenes;
use scenes::*;

fn faint(look: &str, least: f32) -> Vec<String> {
    let mut found: Vec<(u32, String)> = Vec::new();
    for (right, scale) in [(false, None), (true, None), (false, Some(200))] {
        for (what, scene) in SCENES.into_iter().chain(WINDOWS) {
            let all = One::looking(right, look, scale, scene).words.concat();
            assert!(all.len() > 20, "{what}: only {} words", all.len());
            for w in all {
                let c = contrast(w.ink, w.ground);
                // (Large letters need less.)
                if c < if w.size >= 18.0 { least / 1.5 } else { least } { found.push(((c * 100.0) as u32, format!("{:.2} {what}: {:?} {:#08x} on {:#08x}", c, w.text, w.ink, w.ground))); }
            }
        }
    }
    found.sort();
    found.dedup();
    found.into_iter().map(|f| f.1).collect()
}

#[test]
fn with_high_contrast() { let v = faint("contrast", 7.0); assert!(v.is_empty(), "{}", v.join("\n")); }
#[test]
fn in_the_dark() { let v = faint("dark", 4.5); assert!(v.is_empty(), "{}", v.join("\n")); }
#[test]
fn in_the_light() { let v = faint("light", 4.5); assert!(v.is_empty(), "{}", v.join("\n")); }
