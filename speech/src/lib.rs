//! AuroraOS speech: English text to sound, for the screen reader.
//!
//! [`rules`] turns text into phonemes (numbers to words, a short list of irregular words, letter rules for the
//! rest). [`speak`] turns phonemes into 48 kHz mono samples with a cascade formant synthesizer: a glottal
//! pulse train through three resonators for voiced sounds, shaped noise for fricatives and bursts, formants
//! gliding between targets. It is small and intelligible rather than natural. All of it is written here; no
//! data or code comes from elsewhere.
#![no_std]

extern crate alloc;

use alloc::vec::Vec;
use core::f32::consts::PI;

pub mod rules;

/// The sample rate of the sound `speak` returns (the sound card's).
pub const RATE: u32 = 48_000;
/// The rate the synthesizer runs at; the result is interpolated up to `RATE`.
const SR: f32 = 16_000.0;
const UP: usize = (RATE / 16_000) as usize;

/// What a phoneme sounds like, for the synthesizer.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind { Vowel, Diphthong, Glide, Nasal, Fricative, VoicedFricative, Stop, VoicedStop, Affricate, VoicedAffricate, Aspirate }

/// One phoneme: its name, kind, formant targets (Hz; a diphthong glides from `f` to `f2`), length (ms),
/// loudness, and for noise its centre frequency (Hz).
pub struct Phone { pub name: &'static str, pub kind: Kind, pub f: [u16; 3], pub f2: [u16; 3], pub ms: u16, pub amp: f32, pub nf: u16 }

impl Phone {
    pub fn voiced(&self) -> bool { !matches!(self.kind, Kind::Fricative | Kind::Stop | Kind::Affricate | Kind::Aspirate) }
}

const fn ph(name: &'static str, kind: Kind, f: [u16; 3], f2: [u16; 3], ms: u16, amp: f32, nf: u16) -> Phone {
    Phone { name, kind, f, f2, ms, amp, nf }
}
const Z3: [u16; 3] = [0, 0, 0];
use Kind::*;

/// The phonemes (average adult formants).
pub const PHONES: &[Phone] = &[
    ph("IY", Vowel, [270, 2290, 3010], Z3, 130, 1.0, 0),
    ph("IH", Vowel, [390, 1990, 2550], Z3, 95, 1.0, 0),
    ph("EH", Vowel, [530, 1840, 2480], Z3, 110, 1.0, 0),
    ph("AE", Vowel, [660, 1720, 2410], Z3, 140, 1.0, 0),
    ph("AA", Vowel, [730, 1090, 2440], Z3, 140, 1.0, 0),
    ph("AO", Vowel, [570, 840, 2410], Z3, 140, 1.0, 0),
    ph("UH", Vowel, [440, 1020, 2240], Z3, 100, 1.0, 0),
    ph("UW", Vowel, [300, 870, 2240], Z3, 130, 1.0, 0),
    ph("AH", Vowel, [640, 1190, 2390], Z3, 100, 1.0, 0),
    ph("ER", Vowel, [490, 1350, 1690], Z3, 130, 1.0, 0),
    ph("AX", Vowel, [500, 1500, 2500], Z3, 60, 0.8, 0),
    ph("EY", Diphthong, [530, 1840, 2480], [300, 2200, 2900], 170, 1.0, 0),
    ph("AY", Diphthong, [730, 1090, 2440], [300, 2100, 2900], 190, 1.0, 0),
    ph("OW", Diphthong, [570, 840, 2410], [330, 870, 2240], 170, 1.0, 0),
    ph("AW", Diphthong, [730, 1090, 2440], [330, 900, 2240], 190, 1.0, 0),
    ph("OY", Diphthong, [570, 840, 2410], [300, 2100, 2900], 190, 1.0, 0),
    ph("L", Glide, [360, 1100, 2700], Z3, 65, 0.7, 0),
    ph("R", Glide, [420, 1300, 1600], Z3, 65, 0.7, 0),
    ph("W", Glide, [300, 610, 2200], Z3, 60, 0.7, 0),
    ph("Y", Glide, [260, 2070, 3020], Z3, 60, 0.7, 0),
    ph("M", Nasal, [250, 1100, 2200], Z3, 70, 0.5, 0),
    ph("N", Nasal, [250, 1600, 2500], Z3, 65, 0.5, 0),
    ph("NG", Nasal, [250, 2200, 2700], Z3, 75, 0.5, 0),
    ph("S", Fricative, [400, 1700, 2600], Z3, 110, 0.5, 5400),
    ph("SH", Fricative, [400, 1900, 2500], Z3, 110, 0.55, 2900),
    ph("F", Fricative, [400, 1100, 2300], Z3, 100, 0.2, 4800),
    ph("TH", Fricative, [400, 1400, 2500], Z3, 90, 0.18, 4600),
    ph("Z", VoicedFricative, [400, 1700, 2600], Z3, 90, 0.4, 5400),
    ph("ZH", VoicedFricative, [400, 1900, 2500], Z3, 90, 0.45, 2900),
    ph("V", VoicedFricative, [400, 1100, 2300], Z3, 70, 0.2, 4800),
    ph("DH", VoicedFricative, [400, 1400, 2500], Z3, 50, 0.18, 4600),
    ph("P", Stop, [300, 900, 2200], Z3, 50, 0.5, 1200),
    ph("T", Stop, [300, 1700, 2600], Z3, 50, 0.6, 4200),
    ph("K", Stop, [300, 2000, 2500], Z3, 55, 0.6, 2200),
    ph("B", VoicedStop, [300, 900, 2200], Z3, 40, 0.4, 1200),
    ph("D", VoicedStop, [300, 1700, 2600], Z3, 40, 0.45, 4200),
    ph("G", VoicedStop, [300, 2000, 2500], Z3, 45, 0.45, 2200),
    ph("CH", Affricate, [400, 1900, 2500], Z3, 75, 0.55, 2900),
    ph("JH", VoicedAffricate, [400, 1900, 2500], Z3, 65, 0.45, 2900),
    ph("HH", Aspirate, [500, 1500, 2500], Z3, 60, 0.45, 0),
];

pub(crate) fn idx(name: &str) -> u8 { PHONES.iter().position(|p| p.name == name).unwrap_or(10) as u8 }

/// A phoneme, or a pause of some milliseconds.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Ph { P(u8), Pause(u16) }

impl Ph {
    pub fn from_name(s: &str) -> Option<Ph> { PHONES.iter().position(|p| p.name == s).map(|i| Ph::P(i as u8)) }
    pub fn name(&self) -> &'static str { match self { Ph::P(i) => PHONES[*i as usize].name, Ph::Pause(_) => "_" } }
}

/// How the voice sounds.
#[derive(Clone, Copy, Debug)]
pub struct Voice {
    /// Pitch at the start of a sentence (Hz); it falls by a fifth over the sentence, and rises at a question.
    pub pitch: f32,
    /// Speed: 1.0 is about 170 words a minute.
    pub rate: f32,
}
impl Default for Voice { fn default() -> Self { Voice { pitch: 118.0, rate: 1.0 } } }

/// A stretch of sound with steady settings; formants glide from `f` to `f2` over it.
#[derive(Clone, Copy)]
struct Seg { f: [f32; 3], f2: [f32; 3], n: usize, voice: f32, asp: f32, fric: f32, nf: f32 }

fn hz(f: [u16; 3]) -> [f32; 3] { [f[0] as f32, f[1] as f32, f[2] as f32] }

fn segments(phs: &[Ph], v: &Voice) -> Vec<Seg> {
    let ms = |m: f32| ((m / v.rate.clamp(0.4, 3.0)) * SR / 1000.0) as usize;
    let mut out: Vec<Seg> = Vec::new();
    let mut last = [500.0, 1500.0, 2500.0];
    for (k, p) in phs.iter().enumerate() {
        let Ph::P(i) = *p else {
            let Ph::Pause(m) = *p else { unreachable!() };
            out.push(Seg { f: last, f2: last, n: ms(m as f32), voice: 0.0, asp: 0.0, fric: 0.0, nf: 0.0 });
            continue;
        };
        let q = &PHONES[i as usize];
        let f = hz(q.f);
        let quiet = Seg { f, f2: f, n: 0, voice: 0.0, asp: 0.0, fric: 0.0, nf: q.nf as f32 };
        match q.kind {
            Vowel | Glide | Nasal => out.push(Seg { n: ms(q.ms as f32), voice: q.amp, ..quiet }),
            Diphthong => out.push(Seg { f2: hz(q.f2), n: ms(q.ms as f32), voice: q.amp, ..quiet }),
            Fricative => out.push(Seg { n: ms(q.ms as f32), fric: q.amp, ..quiet }),
            VoicedFricative => out.push(Seg { n: ms(q.ms as f32), voice: 0.35, fric: q.amp * 0.6, ..quiet }),
            Stop | VoicedStop => {
                let voiced = q.kind == VoicedStop;
                out.push(Seg { n: ms(q.ms as f32), voice: if voiced { 0.1 } else { 0.0 }, ..quiet });
                out.push(Seg { n: ms(12.0), fric: q.amp, voice: if voiced { 0.25 } else { 0.0 }, ..quiet });
                if !voiced { out.push(Seg { n: ms(28.0), asp: 0.35, ..quiet }); }
            }
            Affricate | VoicedAffricate => {
                let voiced = q.kind == VoicedAffricate;
                out.push(Seg { n: ms(40.0), voice: if voiced { 0.1 } else { 0.0 }, ..quiet });
                out.push(Seg { n: ms(q.ms as f32), fric: q.amp, voice: if voiced { 0.3 } else { 0.0 }, ..quiet });
            }
            Aspirate => {
                // Breath shaped like the sound that follows.
                let next = phs[k + 1..].iter().find_map(|p| match p { Ph::P(j) if PHONES[*j as usize].voiced() => Some(hz(PHONES[*j as usize].f)), _ => None });
                let g = next.unwrap_or(f);
                out.push(Seg { f: g, f2: g, n: ms(q.ms as f32), asp: q.amp, ..quiet });
            }
        }
        last = out.last().map(|s| s.f2).unwrap_or(last);
    }
    out
}

/// A two-pole resonator (unity gain at 0 Hz).
#[derive(Default, Clone, Copy)]
struct Res { a: f32, b: f32, c: f32, y1: f32, y2: f32 }
impl Res {
    fn tune(&mut self, f: f32, bw: f32) {
        let r = libm::expf(-PI * bw / SR);
        self.c = -r * r;
        self.b = 2.0 * r * libm::cosf(2.0 * PI * f / SR);
        self.a = 1.0 - self.b - self.c;
    }
    fn run(&mut self, x: f32) -> f32 {
        let y = self.a * x + self.b * self.y1 + self.c * self.y2;
        self.y2 = self.y1; self.y1 = y;
        y
    }
}

/// A band-pass for noise: zeros at 0 Hz and at half the rate, so hiss has no rumble under it (a resonator with
/// gain at 0 Hz made every fricative cover the whole band). About unity gain at its centre.
#[derive(Default, Clone, Copy)]
struct Band { g: f32, b: f32, c: f32, x1: f32, x2: f32, y1: f32, y2: f32 }
impl Band {
    fn tune(&mut self, f: f32, bw: f32) {
        let r = libm::expf(-PI * bw / SR);
        self.c = -r * r;
        self.b = 2.0 * r * libm::cosf(2.0 * PI * f / SR);
        self.g = (1.0 - r * r) * 0.5;
    }
    fn run(&mut self, x: f32) -> f32 {
        let y = self.g * (x - self.x2) + self.b * self.y1 + self.c * self.y2;
        self.x2 = self.x1; self.x1 = x;
        self.y2 = self.y1; self.y1 = y;
        y
    }
}

/// Phonemes to 48 kHz mono samples.
pub fn synth(phs: &[Ph], v: &Voice) -> Vec<i16> { render(phs, v, false) }

/// Phonemes to samples; a question's pitch rises over its last quarter.
fn render(phs: &[Ph], v: &Voice, question: bool) -> Vec<i16> {
    let segs = segments(phs, v);
    let total: usize = segs.iter().map(|s| s.n).sum();
    if total == 0 { return Vec::new(); }
    let mut out: Vec<f32> = Vec::with_capacity(total);
    let (mut f, mut voice, mut asp, mut fric) = (segs[0].f, 0.0f32, 0.0f32, 0.0f32);
    let mut nf = segs[0].nf.max(1000.0);
    let (kf, ka) = (1.0 - libm::expf(-1.0 / (0.010 * SR)), 1.0 - libm::expf(-1.0 / (0.003 * SR)));
    let mut res = [Res::default(); 3];
    let mut noise_res = Band::default();
    let bws = [70.0, 100.0, 160.0];
    let (mut phase, mut g_prev, mut seed, mut x_prev) = (0.0f32, 0.0f32, 0x2545_f491u32, 0.0f32);
    let mut done = 0usize;
    for s in &segs {
        for i in 0..s.n {
            let t = i as f32 / s.n as f32;
            for j in 0..3 { let target = s.f[j] + (s.f2[j] - s.f[j]) * t; f[j] += (target - f[j]) * kf; }
            voice += (s.voice - voice) * ka;
            asp += (s.asp - asp) * ka;
            fric += (s.fric - fric) * ka;
            if s.nf > 0.0 { nf = s.nf; }
            if (done + i) % 8 == 0 {
                for j in 0..3 { res[j].tune(f[j], bws[j]); }
                noise_res.tune(nf.min(SR * 0.42), (nf * 0.3).min(1800.0));
            }
            // Pitch: falls over the sentence.
            let progress = (done + i) as f32 / total as f32;
            let f0 = v.pitch * (1.06 - 0.2 * progress) * if question && progress > 0.75 { 1.0 + (progress - 0.75) * 1.6 } else { 1.0 };
            phase += f0 / SR;
            if phase >= 1.0 { phase -= 1.0; }
            // Rosenberg's pulse: opens over 40% of the period, shuts over 16%, then rests. The sudden shut gives
            // the voice its upper harmonics (a smoothly closing pulse left only the first formant audible).
            let g = if phase < 0.4 { 0.5 * (1.0 - libm::cosf(PI * phase / 0.4)) }
                else if phase < 0.56 { libm::cosf(PI * (phase - 0.4) / 0.32) } else { 0.0 };
            let src = (g - g_prev) * (SR / f0) * 0.25;
            g_prev = g;
            seed ^= seed << 13; seed ^= seed >> 17; seed ^= seed << 5;
            let noise = (seed as f32 / u32::MAX as f32) * 2.0 - 1.0;
            let mut x = voice * src + asp * noise * 0.6;
            for r in res.iter_mut() { x = r.run(x); }
            let hiss = noise_res.run(noise) * fric * 4.0;
            // Radiation from the lips: a gentle lift of the upper formants.
            let lifted = x - 0.6 * x_prev;
            x_prev = x;
            out.push(lifted * 2.0 + hiss);
        }
        done += s.n;
    }
    // Level: the loudest sample at about -4 dB of full scale.
    let peak = out.iter().fold(0.0f32, |m, x| m.max(x.abs()));
    let k = if peak > 0.0 { 0.6 * 32767.0 / peak } else { 0.0 };
    let mut pcm = Vec::with_capacity(out.len() * UP);
    for i in 0..out.len() {
        let (a, b) = (out[i], *out.get(i + 1).unwrap_or(&out[i]));
        for u in 0..UP { pcm.push(((a + (b - a) * u as f32 / UP as f32) * k) as i16); }
    }
    pcm
}

/// Text to 48 kHz mono samples; empty when nothing in it can be said.
pub fn speak(text: &str, v: &Voice) -> Vec<i16> {
    render(&rules::to_phonemes(text), v, text.trim_end().ends_with('?'))
}

#[cfg(test)]
mod tests;
