//! What the TLS connections of programs have in common: a network connection as bytes to read and write, for `aurora-tls`
//! (which does the rest) or in the clear, and the randomness and time it needs. A program with a heap takes this file in
//! as a module.
use aurora_userland::*;
use aurora_tls::{Lost, System, Wire};

/// A connection given up at a time, or once nothing has moved for a while.
pub struct Stream { conn: NetConn, until: u64, idle_ms: u64, moved: u64 }
impl Stream {
    /// Gives `conn` up at `until` (uptime, ms). The caller closes it.
    pub fn new(conn: NetConn, until: u64) -> Stream { Stream { conn, until, idle_ms: u64::MAX, moved: 0 } }
    /// Gives it up also once nothing has moved for `idle_ms`.
    pub fn idle(conn: NetConn, until: u64, idle_ms: u64) -> Stream { Stream { conn, until, idle_ms, moved: uptime_ms() } }
    /// Waits for the connection to have something (or room); false once the time is up.
    fn wait(&self, read: bool) -> bool {
        let now = uptime_ms();
        let left = self.until.saturating_sub(now).min(self.moved.saturating_add(self.idle_ms).saturating_sub(now));
        if left == 0 { return false; }
        let mut r = [NetReady { conn: self.conn, read: false, write: false, gone: false }; 1];
        if net_wait(&[self.conn], read, !read, left.min(100) as u32, &mut r).is_err() { sleep(5); }
        true
    }
}
impl Wire for Stream {
    fn read(&mut self, buf: &mut [u8]) -> Result<usize, Lost> {
        // (More than one call brings is not asked for.)
        let most = buf.len().min(sysabi::NET_CHUNK_MAX);
        loop {
            match net_recv(self.conn, &mut buf[..most]) {
                Ok((0, NetState::Open | NetState::Opening)) => if !self.wait(true) { return Err(Lost) },
                Ok((k, _)) => { self.moved = uptime_ms(); return Ok(k); }
                Err(_) => return Err(Lost),
            }
        }
    }
    fn write(&mut self, mut buf: &[u8]) -> Result<(), Lost> {
        while !buf.is_empty() {
            match net_send(self.conn, buf) {
                Ok(0) => if !self.wait(false) { return Err(Lost) },
                Ok(k) => { self.moved = uptime_ms(); buf = &buf[k..]; }
                Err(_) => return Err(Lost),
            }
        }
        Ok(())
    }
}

#[derive(Debug)]
struct Sys;
impl System for Sys {
    fn random(&self, b: &mut [u8]) -> bool { b.chunks_mut(256).all(|c| random(c).is_ok()) }
    fn now(&self) -> u64 { unix_time() }
}
/// The system, as `aurora-tls` asks for it.
pub static SYS: &dyn System = &Sys;
