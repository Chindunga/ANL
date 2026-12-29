//! Vulkan calls of the GPU workers (`gpud`) on their way to the host (`abi/gpubox.rs`, docs/AGX.md).
//!
//! Each worker has a context of its own on the device, which the host keeps in a process of its own (virtio-gpu calls the format of the
//! messages Venus). This driver passes the messages on and puts device memory into the workers' windows; it reads neither. What a
//! worker asks is checked before the device hears of it, and all names on the device (contexts, resources) are given here.
//!
//! The device takes a message at once and answers when the work is done, or never, if the context died of it. So nothing here waits
//! for that; the screen goes on meanwhile. A worker that has ended is cleared away a little at a time, between frames.
use super::*;
#[path = "../../../../abi/gpubox.rs"]
#[allow(dead_code)]
mod gpubox;
use core::mem::{offset_of, size_of};
use core::sync::atomic::{fence, Ordering};
use gpubox::{Control, Row, AT_ONCE, FINE, LOST, OPEN, REFUSED, SEND, SHARE, SHARED, SLOTS, SLOT_BYTES, STREAM_AT, STREAM_BYTES, TABLE_BYTES, UNSHARE, WINDOW_BYTES, WRONG};

const CTX_DESTROY: u32 = 0x0201;
const RESOURCE_UNREF: u32 = 0x0102;
const GET_CAPSET: u32 = 0x0109;
const RESOURCE_CREATE_BLOB: u32 = 0x010c;
const RESOURCE_MAP_BLOB: u32 = 0x0208;
const RESOURCE_UNMAP_BLOB: u32 = 0x0209;
const OK_CAPSET: u32 = 0x1103;
const OK_MAP_INFO: u32 = 0x1106;
const BLOB_MEM_HOST3D: u32 = 2;
const BLOB_MAPPABLE: u32 = 1;
/// Contexts and resources of slot `i`. (Below are the driver's own.)
fn context(i: usize) -> u32 { 2 + i as u32 }
fn resource(i: usize, piece: usize) -> u32 { 0x1000 * (i as u32 + 1) + piece as u32 }
const TIMELINES: u32 = 64;
/// Bytes of a message's request, and where its answer goes, in the page for them.
const MESSAGE: u32 = 32;
const JOB_BYTES: u64 = 64;
/// Pieces of a worker's memory that are taken back in one pass.
const A_FEW: usize = 8;

#[derive(Clone, Copy, PartialEq)]
enum State {
    Free,
    /// A worker has it, without a context yet; with one.
    Held, Open,
    /// The device was reset under it. Its worker hears nothing else until it ends.
    Lost,
    /// The worker has ended: what it had is taken back.
    Ending,
}
/// Where in the window a piece of device memory is, in pages (0 pages: none).
#[derive(Clone, Copy)]
struct Piece { at: u16, pages: u16 }
#[derive(Clone, Copy)]
struct Slot { state: State, held: u32, ask: u32, context: bool, busy: bool, pieces: [Piece; SHARED] }
const FREE: Slot = Slot { state: State::Free, held: 0, ask: 0, context: false, busy: false, pieces: [Piece { at: 0, pages: 0 }; SHARED] };
/// A message the device has: whose it is, which of their requests, and the fence it will be answered with.
#[derive(Clone, Copy)]
struct Job { slot: usize, held: u32, ask: u32, fence: Option<u64> }

/// The window as the device describes it: which BAR, from where, how long.
#[derive(Clone, Copy)]
pub struct Window { pub bar: u64, pub at: u64, pub bytes: u64 }

pub struct Vulkan {
    /// The memory shared with the kernel and the workers, and a page for requests and answers (address, physical; 0: none).
    boxes: (u64, u64), page: (u64, u64),
    window: Option<Window>,
    on: bool,
    slots: [Slot; SLOTS],
    jobs: [Option<Job>; queue::CHAINS],
}

impl Vulkan {
    pub fn new(window: Option<Window>) -> Vulkan {
        let window = window.filter(|w| w.bytes >= SLOTS as u64 * WINDOW_BYTES);
        let mem = |pages| if window.is_some() { drv::dma(pages).unwrap_or((0, 0)) } else { (0, 0) };
        Vulkan { boxes: mem(gpubox::BYTES / 4096), page: mem(1), window, on: false, slots: [FREE; SLOTS], jobs: [None; queue::CHAINS] }
    }
    /// Whether everything is there that this side needs.
    pub fn able(&self) -> bool { self.window.is_some() && self.boxes.0 != 0 && self.page.0 != 0 }
    fn control(&self, i: usize) -> u64 { self.boxes.0 + (TABLE_BYTES + i * SLOT_BYTES) as u64 }
    fn row(&self, i: usize) -> u64 { self.boxes.0 + (i * size_of::<Row>()) as u64 }
    fn answer(&self, i: usize, ask: u32, how: u32, r: u32) {
        let c = self.control(i);
        wr32(c + offset_of!(Control, how) as u64, how);
        wr32(c + offset_of!(Control, r) as u64, r);
        fence(Ordering::SeqCst);
        wr32(c + offset_of!(Control, done) as u64, ask);
        drv::gpu_done(i);
    }

    /// The device was reset: no context, no memory and no message of before is there any more.
    pub fn lost(&mut self) {
        self.jobs = [None; queue::CHAINS];
        self.on = false;
        for i in 0..SLOTS {
            let s = &mut self.slots[i];
            if s.state == State::Free { continue; }
            if s.state != State::Ending { s.state = State::Lost; }
            (s.context, s.busy, s.pieces) = (false, false, FREE.pieces);
            wr32(self.control(i) + offset_of!(Control, lost) as u64, 1);
            drv::gpu_done(i);
        }
    }

    /// The device is done with message `c`, and says so with `ty`.
    pub fn back(&mut self, c: usize, ty: u32) {
        let Some(j) = self.jobs[c].take() else { return };
        // (The worker may have ended meanwhile, and another have the slot.)
        if self.slots[j.slot].held != j.held || !self.slots[j.slot].busy { return; }
        self.slots[j.slot].busy = false;
        self.answer(j.slot, j.ask, if ty == OK_NODATA { FINE } else { REFUSED }, if ty == OK_NODATA { 0 } else { ty });
    }
    /// The answer to message `c`: its address, and the fence that belongs into it.
    pub fn expected(&self, c: usize) -> (u64, Option<u64>) { (self.page.0 + c as u64 * JOB_BYTES + MESSAGE as u64, self.jobs[c].and_then(|j| j.fence)) }
}

impl Gpu {
    /// After each set-up: lets the kernel give out slots, if the device takes Vulkan calls in the way that is written here.
    pub fn offer_vulkan(&mut self, venus: Option<(u32, u32)>) {
        let fits = self.vk.able() && self.size >= queue::DESCRIPTORS && self.blobs;
        let good = fits && venus.is_some_and(|(version, bytes)| {
            // The wire format's version, and that memory for answers can be had from the device.
            self.hdr(GET_CAPSET);
            self.put(24, CAPSET_VENUS); self.put(28, version);
            (20..=1024).contains(&bytes) && self.cmd(32, 24 + bytes) == OK_CAPSET && rd32(self.resp + 24) == 1 && rd32(self.resp + 24 + 16) != 0
        });
        self.vk.on = match self.vk.window { Some(w) if good && !self.broken => drv::gpu_offer(self.vk.boxes.0, w.bar, w.at), _ => false };
        if !self.vk.on && self.vk.able() { drv::gpu_withdraw(); }
        if venus.is_some() {
            let mut l = Line::new();
            l.s(if self.vk.on { "[ ok ] virtio-gpu: Venus: the GPU takes Vulkan calls of programs" } else { "[info] virtio-gpu: Venus: programs cannot use the GPU" });
            if !self.vk.on {
                l.s(if !self.blobs { " (without blob resources and contexts of its kind)" } else if !self.vk.able() { " (no window for 4 x 64 MiB of its memory)" } else { " (a format this driver does not write)" });
            }
            l.say();
        }
    }

    /// One pass over the slots. True: there is more to do at once.
    pub fn workers(&mut self) -> bool {
        if self.vk.boxes.0 == 0 { return false; }
        let mut more = false;
        for i in 0..SLOTS { if !self.broken { more |= self.worker(i); } }
        more
    }

    fn worker(&mut self, i: usize) -> bool {
        let wanted = rd32(self.vk.row(i) + offset_of!(Row, wanted) as u64);
        let held_at = self.vk.row(i) + offset_of!(Row, held) as u64;
        let s = &mut self.vk.slots[i];
        match s.state {
            State::Free if wanted == 0 => return false,
            State::Free => {
                *s = Slot { state: if self.vk.on { State::Held } else { State::Lost }, held: wanted, ..FREE };
                wr32(held_at, wanted);
            }
            State::Ending => {
                for _ in 0..A_FEW {
                    let Some(p) = self.vk.slots[i].pieces.iter().position(|p| p.pages != 0) else { break };
                    self.unshare(i, p);
                    if self.broken { return false; }
                }
                let s = &self.vk.slots[i];
                if s.pieces.iter().any(|p| p.pages != 0) { return true; }
                if s.context {
                    self.context_hdr(CTX_DESTROY, i);
                    self.cmd(24, 24);
                    // (If that failed, the device is reset, and `lost` sees to the slot.)
                    if self.broken { return false; }
                }
                self.vk.slots[i] = FREE;
                fence(Ordering::SeqCst);
                wr32(held_at, 0);
                return true;
            }
            _ if wanted != s.held => { s.state = State::Ending; return true; }
            _ => {}
        }
        let s = self.vk.slots[i];
        let c = self.vk.control(i);
        let ask = rd32(c + offset_of!(Control, ask) as u64);
        if ask == s.ask || s.busy { return false; }
        // Read once: the worker may change it at any time.
        fence(Ordering::SeqCst);
        let op = rd32(c + offset_of!(Control, op) as u64);
        let a: [u32; 6] = core::array::from_fn(|k| rd32(c + (offset_of!(Control, a) + 4 * k) as u64));
        self.vk.slots[i].ask = ask;
        let (how, r) = match (op, s.state) {
            (_, State::Lost) => (LOST, 0),
            (OPEN, State::Held) => {
                self.context_hdr(CTX_CREATE, i);
                self.put(28, CAPSET_VENUS);
                match self.cmd(24 + 72, 24) {
                    OK_NODATA => { (self.vk.slots[i].state, self.vk.slots[i].context) = (State::Open, true); (FINE, 0) }
                    e => (REFUSED, e),
                }
            }
            (SEND, State::Open) => match self.send(i, ask, a[0], a[1]) { None => return false, Some(how) => (how, 0) },
            (SHARE, State::Open) => self.share(i, a),
            (UNSHARE, State::Open) => match (a[0].checked_sub(resource(i, 0))).map(|p| p as usize).filter(|p| *p < SHARED && s.pieces[*p].pages != 0) {
                Some(p) => { self.unshare(i, p); (FINE, 0) }
                None => (WRONG, 0),
            },
            _ => (WRONG, 0),
        };
        // (Otherwise all of them hear that the device is lost.)
        if !self.broken { self.vk.answer(i, ask, how, r); }
        false
    }

    fn context_hdr(&self, ty: u32, i: usize) { self.hdr(ty); self.put(16, context(i)); }

    /// Hands the message in slot `i` to the device. None: it has it, and the answer comes later (`Vulkan::back`).
    fn send(&mut self, i: usize, ask: u32, bytes: u32, timeline: u32) -> Option<u32> {
        if bytes == 0 || bytes % 4 != 0 || bytes as usize > STREAM_BYTES || timeline != AT_ONCE && timeline >= TIMELINES { return Some(WRONG); }
        // (None is free only when that many contexts have died with a message each.)
        let Some(c) = self.out.chain() else { return Some(REFUSED) };
        let fence_id = (timeline != AT_ONCE).then(|| self.next_fence());
        let at = c as u64 * JOB_BYTES;
        let (req, phys) = (self.vk.page.0 + at, self.vk.page.1 + at);
        for w in 0..JOB_BYTES / 4 { wr32(req + w * 4, 0); }
        wr32(req, SUBMIT_3D);
        if let Some(f) = fence_id {
            wr32(req + 4, queue::FENCE | queue::RING);
            wr64(req + 8, f);
            wr8(req + 20, timeline as u8);
        }
        wr32(req + 16, context(i));
        wr32(req + 24, bytes);
        let stream = self.vk.boxes.1 + (TABLE_BYTES + i * SLOT_BYTES + STREAM_AT) as u64;
        let head = queue::head(c);
        self.describe(head, phys, MESSAGE, Some(head + 1), false);
        self.describe(head + 1, stream, bytes, Some(head + 2), false);
        self.describe(head + 2, phys + MESSAGE as u64, queue::HEADER, None, true);
        self.vk.jobs[c] = Some(Job { slot: i, held: self.vk.slots[i].held, ask, fence: fence_id });
        self.vk.slots[i].busy = true;
        self.post(head);
        None
    }

    /// Makes a resource of device memory and puts it into the worker's window.
    fn share(&mut self, i: usize, a: [u32; 6]) -> (u32, u32) {
        let (id, at, pages) = (a[0] as u64 | (a[1] as u64) << 32, a[2] as u64 | (a[3] as u64) << 32, a[4] as u64);
        let bytes = pages * 4096;
        if pages == 0 || at % 4096 != 0 || at.checked_add(bytes).is_none_or(|end| end > WINDOW_BYTES) { return (WRONG, 0); }
        let first = at / 4096;
        let pieces = &self.vk.slots[i].pieces;
        // Nothing of the worker's is there already.
        if pieces.iter().any(|p| p.pages != 0 && first < p.at as u64 + p.pages as u64 && (p.at as u64) < first + pages) { return (WRONG, 0); }
        let Some(p) = pieces.iter().position(|p| p.pages == 0) else { return (WRONG, 0) };
        let r = resource(i, p);
        self.context_hdr(RESOURCE_CREATE_BLOB, i);
        self.put(24, r); self.put(28, BLOB_MEM_HOST3D); self.put(32, BLOB_MAPPABLE); self.put(36, 0);
        wr64(self.req + 40, id); wr64(self.req + 48, bytes);
        let e = self.cmd(56, 24);
        if e != OK_NODATA { return (REFUSED, e); }
        self.context_hdr(CTX_ATTACH_RESOURCE, i);
        self.put(24, r);
        let mut e = self.cmd(32, 24);
        let mut fine = e == OK_NODATA;
        if fine {
            self.hdr(RESOURCE_MAP_BLOB);
            self.put(24, r);
            wr64(self.req + 32, i as u64 * WINDOW_BYTES + at);
            e = self.cmd(40, 32);
            fine = e == OK_MAP_INFO;
        }
        if !fine { self.resource_hdr(RESOURCE_UNREF, r); self.cmd(32, 24); return (REFUSED, e); }
        self.vk.slots[i].pieces[p] = Piece { at: first as u16, pages: pages as u16 };
        (FINE, r)
    }
    fn unshare(&mut self, i: usize, p: usize) {
        for ty in [RESOURCE_UNMAP_BLOB, RESOURCE_UNREF] { self.resource_hdr(ty, resource(i, p)); self.cmd(32, 24); }
        self.vk.slots[i].pieces[p] = Piece { at: 0, pages: 0 };
    }
    fn resource_hdr(&self, ty: u32, r: u32) { self.hdr(ty); self.put(24, r); }
}
const _: () = assert!(SLOTS as u32 * 0x1000 + 0x1000 > resource_end() && WINDOW_BYTES / 4096 < 1 << 16 && MESSAGE as u64 + queue::HEADER as u64 <= JOB_BYTES && queue::CHAINS as u64 * JOB_BYTES <= 4096);
const fn resource_end() -> u32 { 0x1000 * SLOTS as u32 + SHARED as u32 }
