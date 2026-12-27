//! Sound: the programs that play it, the sound daemon (`soundd`) and the kernel.
//!
//! `soundd` is the sole authority for what the sound card plays. initd starts it (its `soundd` unit); the kernel creates it
//! under its own account (sound, uid 912) with the console, memory and messages only, and refuses to start it for anyone but
//! initd. It mixes the streams of sound there are into the ring the card plays from (the `mixer` crate).
//!
//! No sound goes through the kernel. A stream is a shared-memory object: a page with [`Head`], then a ring of [`FRAMES`]
//! frames (48 kHz, two 16-bit samples: left, right). A program makes one with `sound(SOUND_OPEN)` and maps it by its id
//! (`mmap` with `MAP_SHM`), and so does `soundd`. Frames are counted from the stream's beginning: frame `n` is at `n % FRAMES`.
//! The program writes frames and then says how many there are (`written`); it can write over what was heard. A stream ends
//! with `sound(SOUND_CLOSE)`, or with the program.
//!
//! The card's ring is the sound driver's memory, lent to `soundd` in the same way: a page with the card's position, then the
//! ring of [`CARD_FRAMES`] frames. `soundd` asks the kernel to start and to stop the card (`sound(SOUND_CARD)`), as the kernel
//! decides on the power of devices. What there is, it reads with `sound(SOUND_STATE)`, whenever the kernel wakes it.

pub const FRAMES: u64 = 128 * 1024;
pub const CARD_FRAMES: u64 = 128 * 1024;
/// Pages of a stream, and of what is lent of the card.
pub const PAGES: u64 = 1 + FRAMES / 1024;
pub const CARD_PAGES: u64 = 1 + CARD_FRAMES / 1024;
/// Where the frames begin.
pub const RING_AT: usize = 4096;
/// Streams at once.
pub const STREAMS: usize = 8;

/// Kinds of streams. Others are quieter while the screen reader speaks, and only the speech daemon may say it does.
pub const PLAIN: u32 = 0;
pub const SPEECH: u32 = 1;
/// Said by the kernel, in [`State`]: whoever plays it is not at the screen (somebody else signed in meanwhile). It stands still.
pub const HELD: u32 = 1 << 8;

/// The first page of a stream. Whoever plays it writes `turn` to `skips`, `soundd` the rest.
#[repr(C)]
pub struct Head {
    /// Odd while `written`, `from` and `skips` are changed together.
    pub turn: u32,
    /// Not 0: it is to be heard.
    pub play: u32,
    /// How many frames were written.
    pub written: u64,
    /// Every new number in `skips` drops what was not heard yet: the stream goes on with frame `from`.
    pub from: u64,
    pub skips: u32,
    pub _pad: [u32; 9],
    /// How many frames were heard, when that was so (the clock page's ms; 0 while nothing of it is heard), and both combined
    /// with XOR, which tells a half-written pair.
    pub clock: [u64; 3],
    /// The last `skips` that is in `clock`.
    pub seen: u32,
    pub here: u32,
    /// How often it went on after a gap, because its owner was too slow.
    pub gaps: u32,
}

/// `here`: `soundd` has not looked at the stream yet; there is no sound card; it is played.
pub const HERE_UNKNOWN: u32 = 0;
pub const HERE_NONE: u32 = 1;
pub const HERE_YES: u32 = 2;

/// What `sound(SOUND_STATE)` writes, all of it u32.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C)]
pub struct State {
    /// The object with the card's position and ring (0: there is no card that can play).
    pub card: u32,
    /// Counts how often the card began anew, with a silent ring and at its first frame.
    pub begun: u32,
    /// Not 0: it plays.
    pub running: u32,
    /// Where in the first page the position is: a u32, in bytes of the ring.
    pub at: u32,
    /// The last request (`SOUND_CARD`) that was carried out, or could not be.
    pub done: u32,
    pub streams: [Stream; STREAMS],
}
/// A stream: its object (0: none) and its kind.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C)]
pub struct Stream { pub id: u32, pub kind: u32 }

pub const STATE_WORDS: usize = 5 + 2 * STREAMS;
impl State {
    pub fn words(&self) -> [u32; STATE_WORDS] {
        let mut w = [0; STATE_WORDS];
        w[..5].copy_from_slice(&[self.card, self.begun, self.running, self.at, self.done]);
        for (to, s) in w[5..].chunks_exact_mut(2).zip(&self.streams) { to.copy_from_slice(&[s.id, s.kind]); }
        w
    }
    pub fn from_words(w: &[u32; STATE_WORDS]) -> State {
        let mut s = State { card: w[0], begun: w[1], running: w[2], at: w[3], done: w[4], streams: Default::default() };
        for (to, w) in s.streams.iter_mut().zip(w[5..].chunks_exact(2)) { *to = Stream { id: w[0], kind: w[1] }; }
        s
    }
}
