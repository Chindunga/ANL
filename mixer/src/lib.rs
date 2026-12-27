//! Several streams of sound in the one ring a sound card plays from.
//!
//! Only the reckoning, with no memory of its own beyond a few numbers per stream, so that the host can test all of it: `soundd`
//! has the streams, the ring and the clock. Everything is counted in frames (48 kHz, two 16-bit samples).
//!
//! The ring is always full: what the streams have to play, and silence behind it. So a `soundd` that gets no time for a while
//! leaves no gap, and never the sound of a while ago. Whatever changes (one starts, is paused, has nothing more, goes somewhere
//! else, gets louder) is heard at once all the same: from a little ahead of the card on the ring is mixed anew.
//! That takes the streams' own sound a second time, so theirs is kept until it was heard ([`Mixer::played`]).
//!
//! While somebody speaks, other streams are quieter.
#![cfg_attr(not(test), no_std)]

/// Frames in a second.
pub const RATE: u64 = 48_000;
pub const SLOTS: usize = 8;
/// A gain of one.
pub const FULL: u32 = 1 << 16;
/// How loud the others are while somebody speaks: 12 dB less.
pub const UNDER_SPEECH: u32 = FULL / 4;
/// How long a gain takes to change, and how long the others stay quiet between two sentences.
const FADE: u64 = RATE / 25;
const BREATH: u64 = RATE / 2;

/// What a stream's owner says about it. Nothing in it is trusted.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Asked {
    /// It is to be heard.
    pub play: bool,
    /// How many frames it has written since its beginning.
    pub written: u64,
    /// Every new number drops what was not heard yet: it goes on with frame `from`.
    pub skips: u32,
    pub from: u64,
}

/// A gain that goes from one value to another at a place of the output.
#[derive(Clone, Copy, Debug)]
struct Gain { was: u32, to: u32, at: u64 }

impl Gain {
    fn on(&self, out: u64) -> u32 {
        let d = out.saturating_sub(self.at).min(FADE);
        (self.was as i64 + (self.to as i64 - self.was as i64) * d as i64 / FADE as i64) as u32
    }
    /// Steady from there on.
    fn steady(&self, out: u64) -> bool { self.was == self.to || out >= self.at + FADE }
}

#[derive(Clone, Copy, Debug)]
struct Stream {
    speech: bool,
    /// Frame `from` of the stream is at `at` of the output, and it goes on to frame `end`. Before, it stood at `from`.
    at: u64,
    from: u64,
    end: u64,
    skips: u32,
    play: bool,
    /// How often it went on after a gap, because its owner had been too slow.
    gaps: u32,
    gain: Gain,
}

impl Stream {
    fn out_end(&self) -> u64 { self.at + (self.end - self.from) }
    /// The frame that is heard when the card is at `out`.
    fn heard(&self, out: u64) -> u64 { self.from + out.saturating_sub(self.at).min(self.end - self.from) }
}

/// What is to be written into the ring: mixed from `mix.0` to `mix.1`, and silence from `still.0` to `still.1`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Work { pub mix: (u64, u64), pub still: (u64, u64) }

pub struct Mixer {
    /// Frames in the ring.
    ring: u64,
    /// What is so close to the card is left as it is: the card may have read it already.
    guard: u64,
    s: [Option<Stream>; SLOTS],
    /// Where the card is.
    out: u64,
    /// The ring is right up to here, and silent from `still` on.
    done: u64,
    still: u64,
    /// When somebody was last heard speaking.
    spoke: u64,
    /// A stream ended whose sound is still in the ring.
    gone: bool,
}

impl Mixer {
    /// The ring is silent, and the card at its beginning. The card may have read `guard` frames more than it says.
    pub fn new(ring: u64, guard: u64) -> Mixer { Mixer { ring, guard, s: [None; SLOTS], out: 0, done: ring, still: 0, spoke: 0, gone: false } }

    /// A stream begins, with nothing yet: `from` is its first frame that is to be heard. False: there is no such place, or it is
    /// taken.
    pub fn open(&mut self, slot: usize, speech: bool, skips: u32, from: u64) -> bool {
        let Some(s) = self.s.get_mut(slot).filter(|s| s.is_none()) else { return false };
        *s = Some(Stream { speech, at: self.out, from, end: from, skips, play: false, gaps: 0, gain: Gain { was: FULL, to: FULL, at: 0 } });
        true
    }
    /// It ends, wherever it is. (The next `turn` takes what was not heard yet out of the ring.)
    pub fn close(&mut self, slot: usize) {
        if let Some(s) = self.s.get_mut(slot).and_then(|s| s.take()) { self.gone |= s.out_end() > self.out; }
    }
    pub fn is_open(&self, slot: usize) -> bool { self.s.get(slot).is_some_and(|s| s.is_some()) }

    /// The card begins anew with a silent ring; every stream goes on with what was not heard yet.
    pub fn begin_again(&mut self) {
        for s in self.s.iter_mut().flatten() {
            let heard = s.heard(self.out);
            (s.at, s.from, s.end) = (0, heard, heard);
            s.gain = Gain { was: s.gain.to, to: s.gain.to, at: 0 };
        }
        (self.out, self.done, self.still, self.spoke, self.gone) = (0, self.ring, 0, 0, false);
    }

    /// Where the card is, from its place in the ring and from how many frames ago that was looked at last (by the clock), which
    /// tells how often it went round meanwhile.
    pub fn place(&self, in_ring: u64, since: u64) -> u64 {
        let ahead = (in_ring % self.ring + self.ring - self.out % self.ring) % self.ring;
        // A little behind where it was: read before the last time.
        if ahead > self.ring - self.guard && since < self.ring / 2 { return self.out; }
        let rounds = (since.saturating_sub(ahead) + self.ring / 2) / self.ring;
        self.out + ahead + rounds * self.ring
    }

    /// The card is at `out`, and the owners ask for this. What is to be written now; `mix` says what with.
    /// `running`: the card plays; one that stands still can be given sound from its very place on.
    pub fn turn(&mut self, out: u64, running: bool, asked: &[Asked; SLOTS]) -> Work {
        self.out = out.max(self.out);
        let cut = if running { self.out + self.guard } else { self.out };
        let full = self.out + self.ring;
        // It was away for longer than the ring lasts: nothing in there is right.
        let late = cut > self.done;
        let mut from = if late { cut } else { self.done.min(full) };
        // (What is silent already and stays so need not be written again.)
        let mut changed = |at: u64| from = from.min(at.max(cut));
        if core::mem::take(&mut self.gone) { changed(cut); }
        for (s, a) in self.s.iter_mut().zip(asked) {
            let Some(s) = s else { continue };
            let end = s.out_end();
            if a.skips != s.skips {
                // From here on another place. What it wrote before counts no more.
                if end > cut { changed(cut); }
                (s.skips, s.at, s.from, s.end) = (a.skips, end.min(cut), a.from, a.from);
            } else if !a.play && s.play && end > cut {
                let heard = s.heard(cut);
                (s.at, s.from, s.end) = (cut, heard, heard);
                changed(cut);
            }
            s.play = a.play;
            if !s.play { continue; }
            // How much more it has. An owner that goes back, or says more than its ring can hold, has nothing.
            let more = a.written.checked_sub(s.end).filter(|_| a.written - s.heard(self.out) <= self.ring).unwrap_or(0);
            if more == 0 { continue; }
            if s.out_end() < cut {
                if s.end > s.from { s.gaps = s.gaps.wrapping_add(1); }
                (s.at, s.from) = (cut, s.end);
            }
            let at = s.out_end();
            let n = more.min(full.saturating_sub(at));
            if n > 0 { s.end += n; changed(at); }
        }
        // Others are quieter from when somebody speaks to a moment after the last word.
        let words = self.s.iter().flatten().filter(|s| s.speech && s.end > s.from).map(|s| s.out_end()).max().unwrap_or(0);
        self.spoke = self.spoke.max(words.min(cut));
        let quiet = words > cut || self.spoke != 0 && cut < self.spoke + BREATH;
        for s in self.s.iter_mut().flatten().filter(|s| !s.speech) {
            let to = if quiet { UNDER_SPEECH } else { FULL };
            if s.gain.to == to { continue; }
            // One that is not heard now has it from its first frame.
            let heard = s.out_end() > cut && s.at < cut;
            s.gain = Gain { was: if heard { s.gain.on(cut) } else { to }, to, at: cut };
            if s.out_end() > cut { changed(cut); }
        }
        let loud = self.s.iter().flatten().map(|s| s.out_end()).max().unwrap_or(0).max(self.out);
        // What was mixed before and is silent now is written over as well.
        let was = self.still;
        let to = loud.max(if late { full } else { was }).min(full);
        let mix = if from < to { (from, to) } else { (0, 0) };
        let still = (self.done.max(to).max(cut), full);
        (self.done, self.still) = (full, loud.max(cut.min(full)));
        Work { mix, still: if still.0 < still.1 { still } else { (0, 0) } }
    }

    /// Mixes the output from `at` on into `into` (left and right in turn). `read` copies a stream's frames from one on.
    pub fn mix(&self, at: u64, into: &mut [i16], read: &mut impl FnMut(usize, u64, &mut [i16])) {
        const PART: usize = 256;
        let mut at = at;
        for part in into.chunks_mut(PART * 2) {
            let n = (part.len() / 2) as u64;
            let mut sum = [0i32; PART * 2];
            let mut one = [0i16; PART * 2];
            for (k, s) in self.s.iter().enumerate() {
                let Some(s) = s else { continue };
                let (a, b) = (at.max(s.at), (at + n).min(s.out_end()));
                if a >= b { continue; }
                let (skip, len) = ((a - at) as usize * 2, (b - a) as usize * 2);
                read(k, s.from + (a - s.at), &mut one[..len]);
                let flat = s.gain.steady(a).then(|| s.gain.on(a));
                for (i, (t, v)) in sum[skip..skip + len].iter_mut().zip(&one[..len]).enumerate() {
                    let g = flat.unwrap_or_else(|| s.gain.on(a + i as u64 / 2));
                    *t += if g == FULL { *v as i32 } else { (*v as i64 * g as i64 >> 16) as i32 };
                }
            }
            for (o, v) in part.iter_mut().zip(&sum) { *o = (*v).clamp(i16::MIN as i32, i16::MAX as i32) as i16; }
            at += n;
        }
    }

    /// How many frames of a stream were heard. What comes before can be written over.
    pub fn played(&self, slot: usize) -> u64 { self.s.get(slot).copied().flatten().map_or(0, |s| s.heard(self.out)) }
    /// How often a stream was late with its sound, so that there was a gap in it.
    pub fn gaps(&self, slot: usize) -> u32 { self.s.get(slot).copied().flatten().map_or(0, |s| s.gaps) }
    /// Whether something of it is heard now, or will be.
    pub fn sounds(&self, slot: usize) -> bool { self.s.get(slot).copied().flatten().is_some_and(|s| s.play && s.out_end() > self.out) }
    /// Up to where there is something to hear.
    pub fn sound_until(&self) -> u64 { self.s.iter().flatten().map(|s| s.out_end()).max().unwrap_or(0) }
    /// Where the card is.
    pub fn at(&self) -> u64 { self.out }
    /// From where on there is only silence in the ring.
    pub fn silent_from(&self) -> u64 { self.still }
}
