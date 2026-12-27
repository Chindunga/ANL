//! Playing sound (`abi/soundipc.rs`): a program's side of a stream. No sound goes through the kernel: the frames are written
//! into memory that this program and the sound daemon (`soundd`) share.
use crate::soundipc::{self as ipc, Head};
use crate::sysabi::{self, Errno};
use crate::{checked, mmap_shm, munmap, syscall4};
use core::ptr::{addr_of, addr_of_mut, read_volatile as rv, write_volatile as wv};
use core::sync::atomic::{fence, Ordering};

fn call(op: u64, a: u64, b: u64, c: u64) -> Result<u64, Errno> { checked(syscall4(sysabi::SYS_SOUND, op, a, b, c)) }

/// For `soundd`: what there is, and a request about the card (its number is returned).
pub fn state() -> Result<ipc::State, Errno> {
    let mut w = [0u32; ipc::STATE_WORDS];
    call(sysabi::SOUND_STATE, w.as_mut_ptr() as u64, core::mem::size_of_val(&w) as u64, 0)?;
    Ok(ipc::State::from_words(&w))
}
pub fn card(run: bool, begun: u32, played: u64) -> Result<u32, Errno> { call(sysabi::SOUND_CARD, run as u64, begun as u64, played).map(|n| n as u32) }

/// How long `soundd` may take to look at a new stream, before there is taken to be no sound.
const LOOK_MS: u64 = 1000;
const CLOCK_TRIES: u32 = 100_000;

/// A stream of 48 kHz stereo. It ends when it is dropped.
pub struct Stream { id: u32, head: *mut Head, ring: *mut [i16; 2], written: u64, from: u64, skips: u32, play: bool, since: u64 }

macro_rules! get { ($s:ident.$f:ident) => { unsafe { rv(addr_of!((*$s.head).$f)) } }; }
macro_rules! put { ($s:ident.$f:ident, $v:expr) => { unsafe { wv(addr_of_mut!((*$s.head).$f), $v) } }; }

impl Stream {
    /// `kind`: `PLAIN`, or `SPEECH` for the speech daemon.
    pub fn open(kind: u32) -> Result<Stream, Errno> {
        let id = call(sysabi::SOUND_OPEN, kind as u64, 0, 0)? as u32;
        match mmap_shm(id, ipc::PAGES as usize, true, false) {
            Ok(at) => Ok(Stream { id, head: at as *mut Head, ring: unsafe { at.add(ipc::RING_AT) } as *mut [i16; 2], written: 0, from: 0, skips: 0, play: false, since: crate::uptime_ms() }),
            Err(e) => { let _ = call(sysabi::SOUND_CLOSE, id as u64, 0, 0); Err(e) }
        }
    }
    /// Whether there is a card that plays it. None: that is not known yet (for a moment after it was made).
    pub fn here(&self) -> Option<bool> {
        match get!(self.here) {
            ipc::HERE_YES => Some(true),
            ipc::HERE_NONE => Some(false),
            _ => (crate::uptime_ms().saturating_sub(self.since) > LOOK_MS).then_some(false),
        }
    }
    /// `soundd` is to look at it now, not only the next time it looks at everything.
    fn kick(&self) { let _ = call(sysabi::SOUND_KICK, self.id as u64, 0, 0); }

    /// Lets it be heard, or stops it where it is.
    pub fn play(&mut self, on: bool) {
        if on == self.play { return; }
        self.play = on;
        fence(Ordering::SeqCst);
        put!(self.play, on as u32);
        self.kick();
    }
    pub fn playing(&self) -> bool { self.play }

    /// Frames written so far, and of the last place it went to on.
    pub fn written(&self) -> u64 { self.written }
    /// How many of them were heard, and when that was so (the clock page's ms; 0 while nothing of it is heard).
    pub fn clock(&self) -> (u64, u64) {
        // What was dropped a moment ago may still be counted.
        if get!(self.seen) != self.skips { return (self.from, 0); }
        fence(Ordering::SeqCst);
        for _ in 0..CLOCK_TRIES {
            let [heard, at, both] = get!(self.clock);
            if heard ^ at == both { return (heard.clamp(self.from, self.written), at); }
            core::hint::spin_loop();
        }
        // `soundd` ended in the middle of it. The next one writes it anew.
        (self.from, 0)
    }
    /// How often it went on after a gap, because the next sound came too late.
    pub fn gaps(&self) -> u32 { get!(self.gaps) }
    /// How many frames can be written now.
    pub fn room(&self) -> u64 { ipc::FRAMES - (self.written - self.clock().0).min(ipc::FRAMES) }

    /// Writes frames (left and right in turn), as many as there is room for. Returns how many that were.
    pub fn write(&mut self, frames: &[i16]) -> usize {
        let n = (frames.len() / 2).min(self.room() as usize);
        for (i, f) in frames.chunks_exact(2).take(n).enumerate() {
            unsafe { wv(self.ring.add(((self.written + i as u64) % ipc::FRAMES) as usize), [f[0], f[1]]) };
        }
        self.written += n as u64;
        fence(Ordering::SeqCst);
        put!(self.written, self.written);
        n
    }
    /// What was written and not heard yet is not to be heard. It goes on with what is written next.
    pub fn drop_rest(&mut self) {
        let t = get!(self.turn);
        put!(self.turn, t | 1);
        fence(Ordering::SeqCst);
        self.from = self.written;
        self.skips = self.skips.wrapping_add(1);
        put!(self.from, self.from);
        put!(self.skips, self.skips);
        fence(Ordering::SeqCst);
        put!(self.turn, (t | 1).wrapping_add(1));
        self.kick();
    }
}
impl Drop for Stream {
    fn drop(&mut self) {
        let _ = call(sysabi::SOUND_CLOSE, self.id as u64, 0, 0);
        let _ = munmap(self.head as *mut u8, ipc::PAGES as usize * 4096);
    }
}
