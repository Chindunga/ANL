//! The file-system service: reads and writes one volume of a disk the system did not make, outside the kernel.
//!
//! The kernel starts one `fsd` per mounted FAT, exFAT, ext2/3/4, NTFS, ISO 9660, APFS or unencrypted AuraFS data volume, under the
//! file-system account, with a system-call filter that leaves it the console, memory and messages. It has no
//! device of its own: each sector goes through the kernel, which keeps it inside the volume's partition. A
//! volume made to break a parser can only end this process. The parsers are the `vfs` crate's; the protocol
//! is in `abi/fsipc.rs`.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use aurafs::FsError;
#[path = "../../../abi/fsipc.rs"]
mod ipc;
use ipc::Ctl;
use aurora_userland::sysabi::{self as s};
use aurora_userland::*;
use core::ptr::{addr_of, addr_of_mut, read_volatile as rv, write_volatile as wv};
use core::sync::atomic::{fence, Ordering};
use vfs::{Sectors, Volume, SECTOR};
entry!(main);

#[global_allocator]
static ALLOC: GrowHeap = GrowHeap::new(HEAP_STEP, HEAP_LIMIT);
/// The heap grows 2 MiB at a time, as the files read and written need it. The kernel gives it 64 MiB, and more to check a
/// large volume (`vfs::check_memory`).
const HEAP_STEP: usize = 2 << 20;
const HEAP_LIMIT: usize = 336 << 20;
const STACK_BYTES: usize = 512 << 10;
/// How long a sector transfer may wait for the kernel.
const IO_WAIT_MS: u64 = 30_000;

static mut CTL: *mut Ctl = core::ptr::null_mut();
static mut IO_BUF: *mut u8 = core::ptr::null_mut();
static mut SECTORS: u64 = 0;
fn ctl() -> *mut Ctl { unsafe { CTL } }
macro_rules! get { ($f:ident) => { { #[allow(unused_unsafe)] let v = unsafe { rv(addr_of!((*ctl()).$f)) }; v } }; }
macro_rules! put { ($f:ident, $v:expr) => { unsafe { wv(addr_of_mut!((*ctl()).$f), $v) } }; }

fn bail(why: &str) -> ! {
    Line::new().s("fsd: ").s(why).say();
    exit(1)
}

fn map(bytes: usize, populate: bool) -> *mut u8 {
    match mmap_anon(bytes, true, populate) { Ok(p) => p, Err(_) => bail("out of memory") }
}

type Msg = [u8; s::MSG_MAX + 4];

fn wait_kernel(ms: u64, buf: &mut Msg) -> (u8, usize) {
    match msg_recv_wait(buf, ms) {
        Ok((0, n)) if n > 0 => (buf[4], n),
        _ => (0, 0),
    }
}

/// The volume's partition, reached through the kernel one transfer at a time.
#[derive(Clone)]
struct Remote;

impl Remote {
    /// Asks the kernel for one transfer and waits for its answer.
    fn io(op: u32, lba: u64, count: u64) -> vfs::Result<()> {
        put!(io_op, op);
        put!(io_lba, lba);
        put!(io_count, count);
        let seq = get!(io_seq).wrapping_add(1);
        fence(Ordering::SeqCst);
        put!(io_seq, seq);
        ring_kernel();
        let t0 = uptime_ms();
        let mut b: Msg = [0; s::MSG_MAX + 4];
        while get!(io_ack) != seq {
            if uptime_ms() - t0 > IO_WAIT_MS { return Err(FsError::Io); }
            wait_kernel(20, &mut b);
        }
        fence(Ordering::SeqCst);
        match get!(io_status) { 0 => Ok(()), c => Err(ipc::code_err(c)) }
    }
}

impl Sectors for Remote {
    fn sector_count(&self) -> u64 { unsafe { SECTORS } }
    fn read_sectors(&mut self, lba: u64, buf: &mut [u8]) -> vfs::Result<()> {
        for (i, chunk) in buf.chunks_mut(ipc::IO_MAX).enumerate() {
            let at = lba + (i * ipc::IO_MAX / SECTOR) as u64;
            Self::io(ipc::IO_READ, at, (chunk.len() / SECTOR) as u64)?;
            unsafe { core::ptr::copy_nonoverlapping(IO_BUF, chunk.as_mut_ptr(), chunk.len()) };
        }
        Ok(())
    }
    fn write_sectors(&mut self, lba: u64, buf: &[u8]) -> vfs::Result<()> {
        for (i, chunk) in buf.chunks(ipc::IO_MAX).enumerate() {
            let at = lba + (i * ipc::IO_MAX / SECTOR) as u64;
            unsafe { core::ptr::copy_nonoverlapping(chunk.as_ptr(), IO_BUF, chunk.len()) };
            Self::io(ipc::IO_WRITE, at, (chunk.len() / SECTOR) as u64)?;
        }
        Ok(())
    }
    fn flush(&mut self) -> vfs::Result<()> { Self::io(ipc::IO_FLUSH, 0, 0) }
    fn discard_sectors(&mut self, lba: u64, count: u64) -> vfs::Result<()> { Self::io(ipc::IO_DISCARD, lba, count) }
}

fn lines(v: Vec<String>) -> Vec<u8> {
    let mut out = Vec::new();
    for l in v { out.extend_from_slice(l.as_bytes()); out.push(b'\n'); }
    out
}

struct Server { vol: Box<dyn Volume>, staged: Vec<u8>, long: Vec<u8> }

impl Server {
    fn path(p: &[u8]) -> vfs::Result<&str> { core::str::from_utf8(p).map_err(|_| FsError::InvalidName) }

    fn run(&mut self, op: u32, a: u64, payload: &[u8]) -> vfs::Result<Vec<u8>> {
        match op {
            ipc::OP_LIST => {
                let mut out = Vec::new();
                for e in self.vol.list(Self::path(payload)?)? { ipc::put_entry(&mut out, &e.name, e.dir, e.size, e.mtime)?; }
                Ok(out)
            }
            ipc::OP_STAT => {
                let e = self.vol.stat(Self::path(payload)?)?;
                let mut out = Vec::new();
                ipc::put_entry(&mut out, &e.name, e.dir, e.size, e.mtime)?;
                Ok(out)
            }
            ipc::OP_READ => {
                let p = Self::path(payload)?;
                let e = self.vol.stat(p)?;
                if e.dir { return Err(FsError::IsDir); }
                if e.size > ipc::FILE_MAX as u64 { return Err(FsError::TooLarge); }
                self.vol.read(p)
            }
            ipc::OP_PUT => {
                if a == 0 { self.staged = Vec::new(); }
                if a != self.staged.len() as u64 { return Err(FsError::Io); }
                if self.staged.len() + payload.len() > ipc::FILE_MAX { self.staged = Vec::new(); return Err(FsError::TooLarge); }
                self.staged.extend_from_slice(payload);
                Ok(Vec::new())
            }
            ipc::OP_WRITE => {
                let data = core::mem::take(&mut self.staged);
                self.vol.write(Self::path(payload)?, &data, a == 1).map(|_| Vec::new())
            }
            ipc::OP_MKDIR => self.vol.make_dir(Self::path(payload)?).map(|_| Vec::new()),
            ipc::OP_REMOVE => self.vol.remove(Self::path(payload)?).map(|_| Vec::new()),
            ipc::OP_RENAME => {
                let z = payload.iter().position(|&b| b == 0).ok_or(FsError::InvalidName)?;
                self.vol.rename(Self::path(&payload[..z])?, Self::path(&payload[z + 1..])?).map(|_| Vec::new())
            }
            ipc::OP_SYNC => if a == 1 { self.vol.keep() } else { self.vol.sync() }.map(|_| Vec::new()),
            ipc::OP_CHECK => self.vol.check().map(lines),
            ipc::OP_REPAIR => self.vol.repair().map(lines),
            ipc::OP_CLOCK => { self.vol.set_clock(a, payload.first_chunk().map_or(0, |z| i32::from_le_bytes(*z))); Ok(Vec::new()) }
            ipc::OP_TRIM => self.vol.trim().map(|(t, f)| { let mut b = t.to_le_bytes().to_vec(); b.extend_from_slice(&f.to_le_bytes()); b }),
            ipc::OP_HOLD => {
                let (id, size) = self.vol.hold(Self::path(payload)?)?;
                if id >= ipc::ID_MAX { self.vol.release(id); return Err(FsError::Unsupported); }
                let mut b = id.to_le_bytes().to_vec();
                b.extend_from_slice(&size.to_le_bytes());
                Ok(b)
            }
            ipc::OP_PART => {
                let n = |i: usize| payload.get(i..i + 4).and_then(|b| b.try_into().ok()).map(u32::from_le_bytes).ok_or(FsError::Io);
                self.vol.held_read(n(0)?, a, (n(4)? as usize).min(ipc::RESP_MAX))
            }
            ipc::OP_RELEASE => { self.vol.release(a as u32); Ok(Vec::new()) }
            ipc::OP_BEGIN => {
                let id = self.vol.begin(Self::path(payload)?, a)?;
                if id >= ipc::ID_MAX { self.vol.abandon(id); return Err(FsError::Unsupported); }
                Ok(id.to_le_bytes().to_vec())
            }
            ipc::OP_FILL => self.vol.put(a as u32, payload).map(|_| Vec::new()),
            ipc::OP_FINISH => self.vol.finish(a as u32, Self::path(payload)?).map(|_| Vec::new()),
            ipc::OP_ABANDON => { self.vol.abandon(a as u32); Ok(Vec::new()) }
            _ => Err(FsError::Unsupported),
        }
    }

    /// Carries out the kernel's request, if there is a new one.
    fn request(&mut self, done: &mut u32, req: *const u8, resp: *mut u8) {
        let seq = get!(req_seq);
        if seq == *done { return; }
        fence(Ordering::SeqCst);
        let (op, a) = (get!(req_op), get!(req_a));
        let len = (get!(req_len) as usize).min(ipc::REQ_MAX);
        let payload = unsafe { core::slice::from_raw_parts(req, len) }.to_vec();
        let (status, piece, total) = if op == ipc::OP_MORE {
            let off = (a as usize).min(self.long.len());
            let n = (self.long.len() - off).min(ipc::RESP_MAX);
            unsafe { core::ptr::copy_nonoverlapping(self.long.as_ptr().add(off), resp, n) };
            (0, n, self.long.len())
        } else {
            match self.run(op, a, &payload) {
                Ok(data) => {
                    let n = data.len().min(ipc::RESP_MAX);
                    unsafe { core::ptr::copy_nonoverlapping(data.as_ptr(), resp, n) };
                    let total = data.len();
                    // A long answer stays here for OP_MORE; a short one frees the last.
                    self.long = if total > n { data } else { Vec::new() };
                    (0, n, total)
                }
                Err(e) => (ipc::err_code(e), 0, 0),
            }
        };
        let (t, f) = self.vol.capacity();
        put!(total, t);
        put!(free, f);
        put!(read_only, self.vol.read_only() as u32);
        put!(resp_status, status);
        put!(resp_len, piece as u32);
        put!(resp_total, total as u64);
        fence(Ordering::SeqCst);
        put!(resp_seq, seq);
        *done = seq;
        ring_kernel();
    }
}

fn main() -> i32 {
    // Nothing but the console, memory and messages from here on; anything else ends the process.
    let _ = restrict(s::ALLOW_CONSOLE | s::ALLOW_MEMORY | s::ALLOW_IPC, true);
    let stack = map(STACK_BYTES, false) as u64;
    let top = (stack + STACK_BYTES as u64) & !15;
    unsafe { core::arch::asm!("mov rsp, {0}", "call {1}", "ud2", in(reg) top, in(reg) run as extern "C" fn() -> !, options(noreturn)) }
}

extern "C" fn run() -> ! {
    let mut b: Msg = [0; s::MSG_MAX + 4];
    // The start message: sectors (u64), flags, volume index, then the file-system name.
    let (sectors, flags, index, kind) = loop {
        let (k, n) = wait_kernel(1000, &mut b);
        if k == ipc::MSG_START && n >= 12 {
            let m = &b[4..4 + n];
            let mut kind = [0u8; 16];
            let kl = (n - 11).min(16);
            kind[..kl].copy_from_slice(&m[11..11 + kl]);
            break (u64::from_le_bytes(m[1..9].try_into().unwrap()), m[9], m[10] as usize, (kind, kl));
        }
    };
    unsafe { SECTORS = sectors };
    let ctl_bytes = (core::mem::size_of::<Ctl>() + 4095) & !4095;
    unsafe { CTL = map(ctl_bytes, true) as *mut Ctl };
    let io = map(ipc::IO_MAX, true);
    unsafe { IO_BUF = io };
    let req = map(ipc::REQ_MAX, true);
    let resp = map(ipc::RESP_MAX, true);
    put!(io_addr, io as u64);
    put!(req_addr, req as u64);
    put!(resp_addr, resp as u64);
    put!(version, ipc::VERSION);
    put!(state, ipc::STATE_STARTING);
    // Taken before the kernel learns where the block is, so no request it posts is skipped.
    let mut done = get!(req_seq);
    fence(Ordering::SeqCst);
    put!(magic, ipc::MAGIC);
    Line::new().s("fsd: ctl ").h(ctl() as u64).say();

    let kind = core::str::from_utf8(&kind.0[..kind.1]).unwrap_or("");
    let mut notes = Vec::new();
    let mut vols = match vfs::open_volumes(Remote, kind, flags & ipc::START_RO != 0, &mut notes) {
        Ok(v) => v,
        Err(e) => {
            let mut t = [0u8; ipc::TEXT];
            ipc::set_text(&mut t, &alloc::format!("{:?}", e));
            put!(error, t);
            fence(Ordering::SeqCst);
            put!(state, ipc::STATE_FAILED);
            ring_kernel();
            exit(0)
        }
    };
    for n in notes { Line::new().s("fsd: note ").s(&n).say(); }
    put!(vol_count, vols.len() as u32);
    if index >= vols.len() {
        put!(state, ipc::STATE_FAILED);
        exit(0);
    }
    let vol = vols.swap_remove(index);
    drop(vols);
    let mut name = [0u8; 16];
    ipc::set_text(&mut name, vol.fs_name());
    let mut label = [0u8; ipc::TEXT];
    ipc::set_text(&mut label, &vol.label());
    let (t, f) = vol.capacity();
    put!(fs_name, name);
    put!(label, label);
    put!(serial, vol.serial());
    put!(read_only, vol.read_only() as u32);
    put!(total, t);
    put!(free, f);
    fence(Ordering::SeqCst);
    put!(state, ipc::STATE_MOUNTED);
    ring_kernel();
    let mut srv = Server { vol, staged: Vec::new(), long: Vec::new() };
    loop {
        srv.request(&mut done, req, resp);
        if get!(req_seq) == done { wait_kernel(1000, &mut b); }
    }
}
