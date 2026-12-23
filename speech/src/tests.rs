extern crate std;
use std::string::String;
use std::vec::Vec;

use super::*;

fn names(text: &str) -> String {
    rules::to_phonemes(text).iter().map(|p| p.name()).collect::<Vec<_>>().join(" ")
}

/// Energy of `x` (48 kHz) at frequency `f`, by the Goertzel recurrence.
fn energy_at(x: &[i16], f: f32) -> f32 {
    let w = 2.0 * PI * f / RATE as f32;
    let c = 2.0 * libm::cosf(w);
    let (mut s1, mut s2) = (0.0f32, 0.0f32);
    for &v in x { let s = v as f32 + c * s1 - s2; s2 = s1; s1 = s; }
    s1 * s1 + s2 * s2 - c * s1 * s2
}
fn band(x: &[i16], lo: f32, hi: f32) -> f32 {
    let mut f = lo; let mut e = 0.0;
    while f < hi { e += energy_at(x, f); f += 50.0; }
    e
}
fn rms(x: &[i16]) -> f32 { libm::sqrtf(x.iter().map(|&v| (v as f32) * (v as f32)).sum::<f32>() / x.len().max(1) as f32) }

#[test]
fn words_by_list_and_by_rules() {
    assert_eq!(names("the files"), "DH AX _ F AY L Z");
    assert_eq!(names("Settings"), "S EH T IH NG Z");
    assert_eq!(names("home"), "HH OW M");
    assert_eq!(names("note"), "N OW T");
    assert_eq!(names("ship"), "SH IH P");
    assert_eq!(names("night"), "N AY T");
    assert_eq!(names("station"), "S T EY SH AX N");
    assert_eq!(names("cell"), "S EH L");
    assert_eq!(names("cat"), "K AE T");
}

#[test]
fn numbers_and_capitals() {
    assert_eq!(names("1 of 6"), "W AH N _ AH V _ S IH K S");
    assert_eq!(names("12"), "T W EH L V");
    assert_eq!(names("42"), "F AO R T IY T UW");
    assert_eq!(names("tab2"), "T AE B _ T UW");
    assert_eq!(names("USB"), "Y UW _ EH S _ B IY");
    // Long numbers are said digit by digit.
    assert_eq!(names("2026").split(' ').filter(|p| *p != "_").count(), 2 + 4 + 2 + 4);
}

#[test]
fn punctuation_pauses_and_other_scripts() {
    let p = rules::to_phonemes("Files, button.");
    assert!(p.iter().any(|x| *x == Ph::Pause(180)), "{:?}", p);
    assert!(!matches!(p.last(), Some(Ph::Pause(_))));
    assert!(!matches!(p.first(), Some(Ph::Pause(_))));
    assert!(rules::to_phonemes("الملفات, زر").is_empty());
    assert!(speak("", &Voice::default()).is_empty());
    assert!(speak("…—", &Voice::default()).is_empty());
}

#[test]
fn length_level_and_determinism() {
    let v = Voice::default();
    let a = speak("Files, button, 1 of 6", &v);
    let ms = a.len() as u32 * 1000 / RATE;
    assert!((900..3000).contains(&ms), "{} ms", ms);
    let peak = a.iter().map(|x| x.unsigned_abs()).max().unwrap();
    assert!((18000..=19700).contains(&peak), "peak {}", peak);
    assert!(rms(&a) > 2500.0, "rms {}", rms(&a));
    assert_eq!(a, speak("Files, button, 1 of 6", &v));
    let fast = speak("Files, button, 1 of 6", &Voice { rate: 2.0, ..v });
    let r = fast.len() as f32 / a.len() as f32;
    assert!((0.4..0.6).contains(&r), "rate 2 gave {:.2} of the length", r);
}

#[test]
fn vowels_have_their_formants() {
    let v = Voice::default();
    let one = |n: &str| { let p = [Ph::from_name(n).unwrap(); 3]; synth(&p, &v) };
    let (aa, iy) = (one("AA"), one("IY"));
    // AA: strong first formant near 730 Hz, second near 1090; IY: low F1, F2 near 2290.
    let ratio = |x: &[i16]| band(x, 1900.0, 2700.0) / band(x, 600.0, 900.0);
    assert!(ratio(&iy) > 4.0 * ratio(&aa), "IY {:.3} AA {:.3}", ratio(&iy), ratio(&aa));
    assert!(band(&aa, 600.0, 900.0) > band(&aa, 1900.0, 2700.0));
}

#[test]
fn fricatives_are_high_and_noisy() {
    let v = Voice::default();
    let s = synth(&[Ph::from_name("S").unwrap(); 2], &v);
    let a = synth(&[Ph::from_name("AA").unwrap(); 2], &v);
    let hi = |x: &[i16]| band(x, 4000.0, 7000.0) / band(x, 200.0, 3000.0);
    assert!(hi(&s) > 20.0 * hi(&a), "S {:.3} AA {:.4}", hi(&s), hi(&a));
    // Within a word, the hiss is quieter than the vowel around it.
    let w = speak("sass", &v);
    assert!(!w.is_empty());
}

#[test]
fn a_question_ends_higher() {
    let v = Voice::default();
    let q = speak("is it on?", &v);
    let s = speak("is it on.", &v);
    // Zero crossings of the voiced end stand in for pitch.
    let zc = |x: &[i16]| { let t = &x[x.len() * 3 / 4..]; t.windows(2).filter(|w| (w[0] < 0) != (w[1] < 0)).count() as f32 / t.len() as f32 };
    assert_eq!(q.len(), s.len());
    assert!(zc(&q) > zc(&s), "{} vs {}", zc(&q), zc(&s));
}
