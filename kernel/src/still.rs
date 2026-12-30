//! A person's picture on its way to the desktop, for the wallpaper, a quick look or a small one in Files: the kernel brings the file to a `mediad` of
//! its own, which has the console, memory and messages only, and takes back the pixels, never anything read from the file
//! itself. The desktop goes on meanwhile.
use crate::player::{self, ipc};
use crate::proc;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// The longest `mediad` may read a picture.
const READ_WAIT_MS: u64 = 60_000;

/// What the picture is for.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum For { /** It covers so many pixels. */ Wallpaper, /** All of it, in at most so many. */ Look, /** The same, small: beside others in a folder. */ Preview }

/// Where the pixels are in `mediad`, how many there are (across, down), and how large the picture in the file is.
pub type Got = (u64, (usize, usize), (u32, u32));

pub struct Still {
    dec: player::Decoder,
    size_px: (u32, u32),
    pub what: For,
    /// When `mediad` got something of the file last.
    since: u64,
}

impl Still {
    /// Starts `mediad` for a picture of `size` bytes and `w` x `h` pixels. The file follows with `supply`.
    pub fn open(size: u64, image: &[u8], w: u32, h: u32, what: For) -> Result<Still, String> {
        if ipc::frame_pixels(w, h, ipc::STILL_MAX_SIDE).is_none() { return Err(String::from("the screen is too large for such a picture")); }
        if size > ipc::STILL_FILE_MAX { return Err(format!("the file is larger than a picture may be ({} MiB)", ipc::STILL_FILE_MAX >> 20)); }
        let mut msg = Vec::with_capacity(18);
        msg.push(ipc::MSG_STILL);
        msg.extend_from_slice(&size.to_le_bytes());
        msg.extend_from_slice(&w.to_le_bytes());
        msg.extend_from_slice(&h.to_le_bytes());
        msg.push(if what == For::Wallpaper { ipc::STILL_COVER } else { ipc::STILL_WHOLE });
        // (Nobody waits for a small one.)
        let dec = player::Decoder::start(size, image, &msg, (what == For::Preview).then_some(crate::sysabi::PRIO_LOW))?;
        Ok(Still { dec, size_px: (w, h), what, since: player::now_ms() })
    }
    /// Brings the parts of the file that `mediad` wants now. Err: they cannot be read.
    pub fn supply(&mut self, read: impl FnMut(u64, usize) -> Result<Vec<u8>, String>) -> Result<(), String> {
        let (n, wrong) = self.dec.serve(read);
        if n > 0 { self.since = player::now_ms(); }
        wrong.map_or(Ok(()), Err)
    }
    pub fn pid(&self) -> u32 { self.dec.pid }
    fn fits(&self, w: u32, h: u32) -> bool { match self.what { For::Wallpaper => (w, h) == self.size_px, For::Look | For::Preview => w <= self.size_px.0 && h <= self.size_px.1 } }

    /// None while it is being read; then where the pixels are in `mediad`, or why there are none. They are gone with this.
    pub fn ready(&self) -> Option<Result<Got, String>> {
        if proc::alive(self.dec.pid) { proc::serve_memory_only(self.dec.pid); }
        Some(match self.dec.look() {
            None => Err(String::from("it cannot be read")),
            Some(c) if c.state == ipc::STATE_OPENED && self.fits(c.frame_w, c.frame_h)
                && ipc::frame_pixels(c.frame_w, c.frame_h, ipc::STILL_MAX_SIDE)
                    .is_some_and(|n| proc::user_span(c.slot_addr[0], 0, n as u64 * 4).is_some()) => Ok((c.slot_addr[0], (c.frame_w as usize, c.frame_h as usize), (c.of_w, c.of_h))),
            Some(c) if c.state == ipc::STATE_OPENED => Err(String::from("it cannot be read")),
            Some(c) if c.state == ipc::STATE_FAILED => Err(String::from(ipc::text(&c.error))),
            Some(_) if player::now_ms().saturating_sub(self.since) > READ_WAIT_MS => Err(format!("it took longer than {} s to read", READ_WAIT_MS / 1000)),
            Some(_) => return None,
        })
    }
}
