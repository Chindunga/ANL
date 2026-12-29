//! A person's picture on its way to the wallpaper: the kernel brings the file to a `mediad` of its own, which has the
//! console, memory and messages only, and takes back the pixels, never anything read from the file itself. The desktop goes
//! on meanwhile.
use crate::player::{self, ipc};
use crate::proc;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// The longest `mediad` may read a picture.
const READ_WAIT_MS: u64 = 60_000;

pub struct Still {
    dec: player::Decoder,
    size_px: (u32, u32),
    /// When `mediad` got something of the file last.
    since: u64,
}

impl Still {
    /// Starts `mediad` for a picture of `size` bytes that is to cover `w` x `h` pixels. The file follows with `supply`.
    pub fn open(size: u64, image: &[u8], w: u32, h: u32) -> Result<Still, String> {
        if ipc::frame_pixels(w, h, ipc::STILL_MAX_SIDE).is_none() { return Err(String::from("the screen is too large for a wallpaper picture")); }
        if size > ipc::STILL_FILE_MAX { return Err(format!("the file is larger than a picture may be ({} MiB)", ipc::STILL_FILE_MAX >> 20)); }
        let mut msg = Vec::with_capacity(17);
        msg.push(ipc::MSG_STILL);
        msg.extend_from_slice(&size.to_le_bytes());
        msg.extend_from_slice(&w.to_le_bytes());
        msg.extend_from_slice(&h.to_le_bytes());
        let dec = player::Decoder::start(size, image, &msg, None)?;
        Ok(Still { dec, size_px: (w, h), since: player::now_ms() })
    }
    /// Brings the parts of the file that `mediad` wants now. Err: they cannot be read.
    pub fn supply(&mut self, read: impl FnMut(u64, usize) -> Result<Vec<u8>, String>) -> Result<(), String> {
        let (n, wrong) = self.dec.serve(read);
        if n > 0 { self.since = player::now_ms(); }
        wrong.map_or(Ok(()), Err)
    }
    pub fn pid(&self) -> u32 { self.dec.pid }

    /// None while it is being read; then where the pixels are in `mediad`, or why there are none. They are gone with this.
    pub fn ready(&self) -> Option<Result<(u64, usize, usize), String>> {
        if proc::alive(self.dec.pid) { proc::serve_memory_only(self.dec.pid); }
        Some(match self.dec.look() {
            None => Err(String::from("it cannot be read")),
            Some(c) if c.state == ipc::STATE_OPENED && (c.frame_w, c.frame_h) == self.size_px
                && ipc::frame_pixels(c.frame_w, c.frame_h, ipc::STILL_MAX_SIDE)
                    .is_some_and(|n| proc::user_span(c.slot_addr[0], 0, n as u64 * 4).is_some()) => Ok((c.slot_addr[0], c.frame_w as usize, c.frame_h as usize)),
            Some(c) if c.state == ipc::STATE_OPENED => Err(String::from("it cannot be read")),
            Some(c) if c.state == ipc::STATE_FAILED => Err(String::from(ipc::text(&c.error))),
            Some(_) if player::now_ms().saturating_sub(self.since) > READ_WAIT_MS => Err(format!("it took longer than {} s to read", READ_WAIT_MS / 1000)),
            Some(_) => return None,
        })
    }
}
