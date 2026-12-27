//! The kernel's side of the ring-3 HD Audio driver (`userland/src/bin/hda.rs`).
//!
//! The driver owns the controller: reset, verbs, the codec walk and the stream registers. The kernel keeps
//! what playback needs from it, through the driver's mailbox (`sysabi::snd`):
//! * it writes 48 kHz 16-bit stereo sound into the cyclic PCM ring the device plays from;
//! * it reads the play position the controller itself stores in the mailbox (its DMA position buffer),
//!   which is the master clock for media playback (`played()` counts frames the device has consumed);
//! * it posts start, pause, stop and codec-id commands one at a time and waits a short while for them.
//!
//! The driver is not trusted: offsets are fixed, the stream index and log are checked, and a driver that
//! ends or stops answering leaves the kernel with no sound rather than a stall. When the driver is
//! restarted, the next call notices the new process and starts from a silent ring.
use crate::proc::sysabi::snd::*;
use alloc::string::String;
use alloc::vec::Vec;
use crate::soundring::Place;
use core::sync::atomic::{fence, Ordering};

/// Bytes in the ring (128 pages = 512 KiB = 2.7 s at 48 kHz stereo 16-bit), so a slow frame never starves the card.
pub const BUF_BYTES: usize = RING_BYTES;
const PAGES: usize = RING_PAGES;
/// Pages of sound the card holds at most (one page of the ring stays free).
pub const CARD_PAGES: usize = PAGES - 1;
/// How long a command may take (stop resets the stream and clears 512 KiB).
const COMMAND_TICKS: u64 = 100;

use crate::drivers::mmio::{self, rd32, wr32};

/// The driver reported it is serving (set up, or found nothing to set up).
pub fn ready() -> bool { crate::udrv::snd_with(|b, _| rd32(b, O_MAGIC) == MAGIC && rd32(b, O_READY) == 1).unwrap_or(false) }

pub struct Hda {
    pid: u32,
    /// The output stream's slot in the position buffer.
    stream: usize,
    output: bool,
    pub codec: u32,
    pub pin_kind: &'static str,
    /// The driver's setup log (taken by whoever reports it).
    pub log: Vec<String>,
    running: bool,
    /// What was written into the ring and what the card has played of it.
    place: Place,
    /// The capture input (`CAP_*`) and its stream's slot in the position buffer.
    cap: u32,
    cap_stream: usize,
    capturing: bool,
    /// Where the next captured byte will be read in the capture ring.
    cap_pos: u32,
}

impl Hda {
    /// After the driver reported ready.
    pub fn discover() -> Option<Hda> {
        let pid = crate::udrv::snd_with(|_, pid| pid)?;
        let mut h = Hda { pid, stream: 0, output: false, codec: 0, pin_kind: "none", log: Vec::new(), running: false,
            place: Place::new(PAGES), cap: CAP_NONE, cap_stream: 0, capturing: false, cap_pos: 0 };
        h.refresh().then_some(h)
    }

    /// Reads what the driver published about its setup, and starts a new clock.
    fn refresh(&mut self) -> bool {
        let got = crate::udrv::snd_with(|b, pid| {
            if rd32(b, O_MAGIC) != MAGIC || rd32(b, O_READY) != 1 { return None; }
            fence(Ordering::SeqCst);
            let pin = rd32(b, O_PIN);
            let stream = rd32(b, O_STREAM) as usize;
            let len = (rd32(b, O_LOG_LEN) as usize).min(LOG_BYTES);
            let text: String = mmio::bytes(b, LOG_AT, len).into_iter()
                .map(|c| if c == b'\n' || (0x20..0x7F).contains(&c) { c as char } else { '?' }).collect();
            Some((pid, pin, stream, rd32(b, O_CODEC), text, rd32(b, O_CAP_PIN), rd32(b, O_CAP_STREAM) as usize))
        }).flatten();
        let Some((pid, pin, stream, codec, text, cap, cap_stream)) = got else { self.output = false; self.running = false; self.capturing = false; return false };
        let restarted = pid != self.pid;
        self.cap = if cap_stream < MAX_STREAMS && cap <= CAP_INPUT { cap } else { CAP_NONE };
        self.cap_stream = cap_stream;
        self.capturing = false;
        self.cap_pos = 0;
        self.pid = pid;
        self.codec = codec;
        self.stream = stream;
        self.output = matches!(pin, PIN_SPEAKER | PIN_HEADPHONES | PIN_LINE_OUT | PIN_OUTPUT) && stream < MAX_STREAMS;
        self.pin_kind = match pin { PIN_SPEAKER => "speaker", PIN_HEADPHONES => "headphones", PIN_LINE_OUT => "line out", PIN_OUTPUT => "output", _ => "none" };
        self.log = text.lines().filter(|l| !l.is_empty()).take(16).map(|l| String::from(&l[..l.len().min(160)])).collect();
        self.running = false;
        self.place.rewind();
        if restarted {
            for l in &self.log { crate::serial::write_line(&alloc::format!("[info] audio: restarted pid {}: {}", pid, l)); }
            crate::serial::write_line(&alloc::format!("[info] audio: restarted pid {}: output {}, capture {}", pid, self.pin_kind, self.capture_input().unwrap_or("none")));
        }
        true
    }

    /// Notices a restarted driver: its ring is new and silent.
    fn sync(&mut self) -> bool {
        match crate::udrv::snd_with(|b, pid| (pid, rd32(b, O_MAGIC) == MAGIC && rd32(b, O_READY) == 1)) {
            Some((pid, true)) if pid == self.pid => true,
            Some((_, true)) => self.refresh(),
            _ => { self.running = false; self.capturing = false; false }
        }
    }

    pub fn ready(&self) -> bool {
        crate::udrv::snd_with(|b, _| rd32(b, O_MAGIC) == MAGIC && rd32(b, O_READY) == 1
            && matches!(rd32(b, O_PIN), PIN_SPEAKER | PIN_HEADPHONES | PIN_LINE_OUT | PIN_OUTPUT)
            && (rd32(b, O_STREAM) as usize) < MAX_STREAMS).unwrap_or(false)
    }

    /// One command; the driver's `RESULT` when it succeeded.
    fn command(&mut self, op: u32) -> Option<u32> {
        if !self.sync() || (!x86_64::instructions::interrupts::are_enabled() && crate::smp::online() < 2) { return None; }
        let posted = crate::udrv::snd_with(|b, pid| {
            if pid != self.pid || rd32(b, O_MAGIC) != MAGIC || rd32(b, O_READY) != 1 { return None; }
            let seq = rd32(b, O_SEQ);
            if rd32(b, O_DONE) != seq { return Some(Err(pid)); } // one kernel command at a time: this one is wedged
            wr32(b, O_OP, op);
            wr32(b, O_STATUS, u32::MAX);
            fence(Ordering::SeqCst);
            let next = seq.wrapping_add(1);
            wr32(b, O_SEQ, next);
            Some(Ok((pid, next)))
        }).flatten();
        let (pid, seq) = match posted? {
            Ok(posted) => posted,
            Err(pid) => {
                crate::serial::write_line(&alloc::format!("[warn] audio: driver pid {} left its command slot busy; ending it", pid));
                let _ = crate::proc::end(pid, 0, true);
                self.running = false; self.capturing = false;
                return None;
            }
        };
        crate::proc::nudge(pid);
        let mut limit = crate::udrv::WaitLimit::new(COMMAND_TICKS);
        let inject_hang = crate::faultinj::fail(crate::faultinj::Point::SndHang);
        loop {
            let r = crate::udrv::snd_with(|b, p| {
                if p != pid || rd32(b, O_MAGIC) != MAGIC || rd32(b, O_READY) != 1 { return Some(None); }
                if inject_hang || rd32(b, O_DONE) != seq { return None; }
                fence(Ordering::SeqCst);
                Some((rd32(b, O_STATUS) == ST_OK).then(|| rd32(b, O_RESULT)))
            });
            match r {
                None | Some(Some(None)) => return None,
                Some(Some(v)) => return v,
                Some(None) => {}
            }
            if limit.expired() {
                crate::serial::write_line(&alloc::format!("[warn] audio: driver pid {} did not answer command {} in {} ms; ending it", pid, op, COMMAND_TICKS * 10));
                let _ = crate::proc::end(pid, 0, true);
                self.running = false; self.capturing = false;
                return None;
            }
            for _ in 0..64 { core::hint::spin_loop(); }
        }
    }

    /// The codec's vendor and device id, asked through the driver (one verb through the CORB and RIRB).
    pub fn codec_id(&mut self) -> Option<u32> { self.command(OP_CODEC_ID) }

    /// After S3 or D3hot: the driver sets the controller and codec up again. Waits for it (5 s at most).
    pub fn resume(&mut self) -> bool {
        let Some((pid, e)) = crate::udrv::snd_with(|b, pid| {
            let e = rd32(b, O_EPOCH).wrapping_add(1);
            wr32(b, O_EPOCH, e);
            (pid, e)
        }) else { return false };
        crate::proc::nudge(pid);
        let mut limit = crate::udrv::WaitLimit::new(500);
        loop {
            let Some(back) = crate::udrv::snd_with(|b, p| (p == pid && rd32(b, O_MAGIC) == MAGIC).then(|| rd32(b, O_ACK) == e && rd32(b, O_READY) == 1)).flatten() else { return false };
            if back { break; }
            if limit.expired() {
                let _ = crate::proc::end(pid, 0, true);
                self.running = false; self.capturing = false;
                return false;
            }
            core::hint::spin_loop();
        }
        if !self.refresh() { return false; }
        self.log.clear();
        self.ready()
    }

    fn lpib(&self) -> Option<u32> {
        let at = POSITION_AT + 8 * self.stream;
        crate::udrv::snd_with(|b, pid| (pid == self.pid).then(|| rd32(b, at) % BUF_BYTES as u32)).flatten()
    }

    /// Notes where the card is. Poll at least once per half ring (~1.36 s at 48 kHz stereo).
    fn track(&mut self) { if let Some(l) = self.lpib() { self.place.stands(l); } }

    /// Sample frames (48 kHz) the device has consumed since `start`.
    pub fn played(&mut self) -> u64 { if self.running { self.track(); } self.place.played / 4 }
    pub fn underruns(&self) -> u32 { self.place.underruns }

    /// Fills `most` pages of the ring at most, as far as they are free, from `src` (interleaved stereo i16; returns how many
    /// samples it wrote, 0 = silence from here on). A source with sound for so many pages gets no silence behind it.
    pub fn feed_pages(&mut self, most: usize, src: &mut dyn FnMut(&mut [i16]) -> usize) {
        if !self.sync() { return; }
        if self.running { self.track(); }
        let mut tmp = [0i16; 2048];
        let mut raw = [0u8; 4096];
        while self.place.skip > 0 {
            let n = (self.place.skip as usize / 2).min(tmp.len());
            if src(&mut tmp[..n]) == 0 { self.place.skip = 0; break; }
            self.place.skip -= n as u64 * 2;
        }
        for _ in 0..self.place.room(most) {
            let page = self.place.next_page();
            let n = src(&mut tmp);
            for s in tmp[n..].iter_mut() { *s = 0; }
            // The ring is the driver's memory: copy only under the grant lock, so it cannot be freed meanwhile.
            let me = self.pid;
            let ok = crate::udrv::snd_with(|b, pid| {
                if pid != me { return false; }
                for (k, s) in tmp.iter().enumerate() { raw[k * 2..k * 2 + 2].copy_from_slice(&s.to_le_bytes()); }
                mmio::put(b, RING_AT + page * 4096, &raw);
                true
            }).unwrap_or(false);
            if !ok { return; }
            self.place.wrote_page();
        }
        fence(Ordering::SeqCst);
    }

    /// Where the sound fed so far ends, for [`Hda::past`].
    pub fn end(&self) -> u64 { self.place.written }
    /// Whether the card has played up to `end`. `queued_pages` cannot tell: a card that ran on makes the write
    /// position follow it, so there always seems to be a page left.
    pub fn past(&mut self, end: u64) -> bool {
        if self.running { self.track(); }
        self.place.played >= end
    }

    /// Pages queued and not yet played (a page partly played counts as queued).
    pub fn queued_pages(&mut self) -> usize {
        if self.running { self.track(); }
        self.place.queued()
    }

    pub fn start(&mut self) {
        if !self.sync() || self.running || !self.output { return; }
        // The card goes on from where its position stands: zero after `stop`, the paused place after `pause`.
        // `Place` already knows that place (`stop` zeroes it); zeroing it here counted a paused stream's
        // whole position again as played when it resumed.
        if crate::TEST_SERIAL {
            crate::serial::write_line(&alloc::format!("sound: start: {} bytes written, {} played, card at {}", self.place.written, self.place.played, self.lpib().unwrap_or(u32::MAX)));
        }
        if self.command(OP_START).is_some() { self.running = true; }
    }
    pub fn pause(&mut self) {
        if !self.running { return; }
        self.track();
        let _ = self.command(OP_PAUSE);
        self.running = false;
    }
    /// Stops and rewinds the stream (the next `feed` starts a new clock).
    pub fn stop(&mut self) {
        if crate::TEST_SERIAL {
            crate::serial::write_line(&alloc::format!("sound: stop: {} bytes written, {} played, {}", self.place.written, self.place.played, if self.running { "running" } else { "paused" }));
        }
        self.pause();
        let _ = self.command(OP_STOP);
        self.place.rewind();
    }
    pub fn running(&self) -> bool { self.running }

    /// The capture input, if the codec has one: "microphone", "line in" or "input".
    pub fn capture_input(&self) -> Option<&'static str> {
        crate::udrv::snd_with(|b, _| {
            if rd32(b, O_MAGIC) != MAGIC || rd32(b, O_READY) != 1 || rd32(b, O_CAP_STREAM) as usize >= MAX_STREAMS { return None; }
            match rd32(b, O_CAP_PIN) { CAP_MIC => Some("microphone"), CAP_LINE_IN => Some("line in"), CAP_INPUT => Some("input"), _ => None }
        }).flatten()
    }
    pub fn capturing(&self) -> bool { self.capturing }

    /// Starts capturing from the start of a cleared capture ring.
    pub fn capture_start(&mut self) -> bool {
        if !self.sync() || self.cap == CAP_NONE { return false; }
        if self.capturing { return true; }
        self.cap_pos = 0;
        self.capturing = self.command(OP_CAP_START).is_some();
        self.capturing
    }

    /// Appends what the device captured since the last call (48 kHz 16-bit stereo, whole frames). Call at least
    /// once per half ring (about 0.34 s); a longer gap loses sound, which is then counted as an overrun.
    pub fn capture_take(&mut self, out: &mut Vec<u8>) -> bool {
        if !self.capturing { return false; }
        let at = POSITION_AT + 8 * self.cap_stream;
        let me = self.pid;
        let cap_pos = self.cap_pos;
        let got = crate::udrv::snd_with(|b, pid| {
            if pid != me || rd32(b, O_MAGIC) != MAGIC || rd32(b, O_READY) != 1 { return None; }
            let pos = rd32(b, at) % CAP_RING_BYTES as u32 & !3;
            let n = (pos + CAP_RING_BYTES as u32 - cap_pos) % CAP_RING_BYTES as u32;
            fence(Ordering::SeqCst);
            for i in 0..n {
                let o = CAP_RING_AT + ((cap_pos + i) % CAP_RING_BYTES as u32) as usize;
                out.push(mmio::rd8(b, o));
            }
            Some(pos)
        }).flatten();
        match got { Some(pos) => { self.cap_pos = pos; true } None => { self.capturing = false; false } }
    }

    pub fn capture_stop(&mut self) {
        if !self.capturing { return; }
        let _ = self.command(OP_CAP_STOP);
        self.capturing = false;
    }
}

/// A 44-byte WAV (RIFF) header for 48 kHz 16-bit stereo PCM of `data` bytes.
pub fn wav_header(data: u32) -> [u8; 44] {
    let mut h = [0u8; 44];
    let put = |h: &mut [u8; 44], at: usize, b: &[u8]| h[at..at + b.len()].copy_from_slice(b);
    put(&mut h, 0, b"RIFF");
    put(&mut h, 4, &(36 + data).to_le_bytes());
    put(&mut h, 8, b"WAVEfmt ");
    put(&mut h, 16, &16u32.to_le_bytes());
    put(&mut h, 20, &1u16.to_le_bytes());
    put(&mut h, 22, &2u16.to_le_bytes());
    put(&mut h, 24, &48_000u32.to_le_bytes());
    put(&mut h, 28, &(48_000u32 * 4).to_le_bytes());
    put(&mut h, 32, &4u16.to_le_bytes());
    put(&mut h, 34, &16u16.to_le_bytes());
    put(&mut h, 36, b"data");
    put(&mut h, 40, &data.to_le_bytes());
    h
}
