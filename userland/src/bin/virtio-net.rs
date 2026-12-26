//! virtio-net network driver (virtio 1.0 over PCI), running in ring 3.
//!
//! The kernel starts it for PCI 1af4:1041 (modern) and 1af4:1000 (transitional, used through its virtio 1.0
//! capabilities), the network card of most virtual machines. It gets only that device: its configuration
//! registers, its memory BARs and DMA memory. It exchanges raw Ethernet frames with the kernel's network service
//! through the same mailbox as the Intel and Realtek drivers (`sysabi::nic`).
//!
//! Two virtqueues: receive (queue 0, every buffer posted to the device up front and posted again once read) and
//! transmit (queue 1). Only VERSION_1, MAC and STATUS are negotiated: no offloads, no merged receive buffers, no
//! control queue, so every frame is one 2 KiB buffer behind the 12-byte virtio-net header. Without the control
//! queue the device does not filter by address, so the per-boot address the kernel chose works as is. Interrupts
//! (MSI-X vector 0, or INTx acknowledged through the ISR register) only wake the driver.
//!
//! Everything the device writes is checked before use: a used-ring entry with an unknown descriptor or a length
//! out of range is skipped and its buffer posted again.
#![no_std]
#![no_main]
use aurora_userland::drv::{self, rd16, rd32, rd8, wr16, wr32, wr64, wr8};
use aurora_userland::*;
use sysabi::nic::*;
entry!(main);

// virtio PCI capability types and device status bits.
const CAP_COMMON: u32 = 1;
const CAP_NOTIFY: u32 = 2;
const CAP_ISR: u32 = 3;
const CAP_DEVICE: u32 = 4;
const ACK: u8 = 1;
const DRIVER: u8 = 2;
const DRIVER_OK: u8 = 4;
const FEATURES_OK: u8 = 8;
const FAILED: u8 = 0x80;
// Features: MAC (bit 5) and STATUS (bit 16) in the low word, VERSION_1 (bit 32) in the high word.
const F_MAC: u32 = 1 << 5;
const F_STATUS: u32 = 1 << 16;
// Common configuration registers.
const C_DFSELECT: u64 = 0x00;
const C_DF: u64 = 0x04;
const C_GFSELECT: u64 = 0x08;
const C_GF: u64 = 0x0C;
const C_MSIX_CONFIG: u64 = 0x10;
const C_STATUS: u64 = 0x14;
const C_Q_SELECT: u64 = 0x16;
const C_Q_SIZE: u64 = 0x18;
const C_Q_MSIX: u64 = 0x1A;
const C_Q_ENABLE: u64 = 0x1C;
const C_Q_NOTIFY_OFF: u64 = 0x1E;
const C_Q_DESC: u64 = 0x20;
const C_Q_AVAIL: u64 = 0x28;
const C_Q_USED: u64 = 0x30;

const QSIZE: u16 = 32;
const BUF: usize = 2048;
const HDR: usize = 12;
const DESC_WRITE: u16 = 2;

/// One virtqueue: three pages (descriptors, available ring, used ring) and `QSIZE` buffers of 2 KiB.
struct Queue { desc: u64, avail: u64, used: u64, phys: u64, bufs: u64, bufs_p: u64, size: u16, next: u16, seen: u16, notify: u64 }

impl Queue {
    fn new() -> Option<Queue> {
        let (va, phys) = drv::dma(3)?;
        let (bufs, bufs_p) = drv::dma(QSIZE as usize * BUF / 4096)?;
        Some(Queue { desc: va, avail: va + 4096, used: va + 8192, phys, bufs, bufs_p, size: QSIZE, next: 0, seen: 0, notify: 0 })
    }
    fn buf(&self, i: u16) -> u64 { self.bufs + i as u64 * BUF as u64 }
    /// Descriptor `i` points at buffer `i`, `len` bytes, device-writable or not.
    fn set_desc(&self, i: u16, len: u32, write: bool) {
        let d = self.desc + i as u64 * 16;
        wr64(d, self.bufs_p + i as u64 * BUF as u64);
        wr32(d + 8, len);
        wr16(d + 12, if write { DESC_WRITE } else { 0 });
        wr16(d + 14, 0);
    }
    /// Offers descriptor `i` to the device (not yet notified).
    fn offer(&mut self, i: u16) {
        wr16(self.avail + 4 + 2 * (self.next % self.size) as u64, i);
        self.next = self.next.wrapping_add(1);
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
        wr16(self.avail + 2, self.next);
    }
    fn kick(&self, index: u16) {
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
        wr16(self.notify, index);
    }
    /// The next used entry the device returned: (descriptor, length written).
    fn take(&mut self) -> Option<(u32, u32)> {
        let idx = rd16(self.used + 2);
        if idx == self.seen { return None; }
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
        let e = self.used + 4 + 8 * (self.seen % self.size) as u64;
        self.seen = self.seen.wrapping_add(1);
        Some((rd32(e), rd32(e + 4)))
    }
}

struct Net { common: u64, notify: u64, mul: u32, isr: u64, device: u64, rx: Queue, tx: Queue, tx_free: u16, features: u32, msix: bool }

fn fail(what: &str) -> i32 { Line::new().s("[fail] virtio-net: ").s(what).say(); 1 }

/// Walks the PCI capability list for the virtio structures: (common, notify, multiplier, isr, device).
fn find(bars: &mut [Option<u64>; 6]) -> Option<(u64, u64, u32, u64, u64)> {
    if (drv::cfg_read(0x04) >> 16) & 0x10 == 0 { return None; }
    let (mut common, mut notify, mut mul, mut isr, mut device) = (0, 0, 0, 0, 0);
    let mut p = (drv::cfg_read(0x34) & 0xFC) as u8;
    let mut guard = 0;
    while p != 0 && guard < 48 {
        guard += 1;
        let h = drv::cfg_read(p);
        if h & 0xFF == 0x09 {
            let ty = (h >> 24) & 0xFF;
            let bar = (drv::cfg_read(p + 4) & 0xFF) as usize;
            let off = drv::cfg_read(p + 8) as u64;
            if bar < 6 && matches!(ty, CAP_COMMON | CAP_NOTIFY | CAP_ISR | CAP_DEVICE) {
                if bars[bar].is_none() { bars[bar] = drv::map_bar(bar); }
                if let Some(va) = bars[bar] {
                    match ty {
                        CAP_COMMON if common == 0 => common = va + off,
                        CAP_NOTIFY if notify == 0 => { notify = va + off; mul = drv::cfg_read(p + 16); }
                        CAP_ISR if isr == 0 => isr = va + off,
                        CAP_DEVICE if device == 0 => device = va + off,
                        _ => {}
                    }
                }
            }
        }
        p = ((h >> 8) & 0xFC) as u8;
    }
    if common == 0 || notify == 0 { None } else { Some((common, notify, mul, isr, device)) }
}

impl Net {
    fn status(&self) -> u8 { rd8(self.common + C_STATUS) }
    fn set_status(&self, v: u8) { wr8(self.common + C_STATUS, v) }

    fn queue_setup(&mut self, n: u16) -> Result<(), &'static str> {
        let c = self.common;
        wr16(c + C_Q_SELECT, n);
        let max = rd16(c + C_Q_SIZE);
        if max == 0 { return Err("a queue is missing"); }
        let q = if n == 0 { &mut self.rx } else { &mut self.tx };
        q.size = max.min(QSIZE);
        wr16(c + C_Q_SIZE, q.size);
        // MSI-X: every queue on vector 0 (the kernel set up the table); without MSI-X the write is ignored.
        wr16(c + C_Q_MSIX, 0);
        if rd16(c + C_Q_MSIX) == 0 { self.msix = true; }
        let q = if n == 0 { &mut self.rx } else { &mut self.tx };
        unsafe { core::ptr::write_bytes(q.desc as *mut u8, 0, 3 * 4096) };
        q.next = 0;
        q.seen = 0;
        wr64(c + C_Q_DESC, q.phys);
        wr64(c + C_Q_AVAIL, q.phys + 4096);
        wr64(c + C_Q_USED, q.phys + 8192);
        q.notify = self.notify + rd16(c + C_Q_NOTIFY_OFF) as u64 * self.mul as u64;
        wr16(c + C_Q_ENABLE, 1);
        Ok(())
    }

    /// Reset, feature negotiation, both queues, every receive buffer posted.
    fn setup(&mut self) -> Result<(), &'static str> {
        let c = self.common;
        self.set_status(0);
        let mut n = 0;
        while self.status() != 0 { n += 1; if n > 1_000_000 { return Err("device did not reset"); } core::hint::spin_loop(); }
        self.set_status(ACK);
        self.set_status(ACK | DRIVER);
        wr32(c + C_DFSELECT, 1);
        if rd32(c + C_DF) & 1 == 0 { return Err("not a virtio 1.0 device (no VERSION_1)"); }
        wr32(c + C_DFSELECT, 0);
        let offered = rd32(c + C_DF);
        self.features = offered & (F_MAC | F_STATUS);
        wr32(c + C_GFSELECT, 0); wr32(c + C_GF, self.features);
        wr32(c + C_GFSELECT, 1); wr32(c + C_GF, 1);
        self.set_status(ACK | DRIVER | FEATURES_OK);
        if self.status() & FEATURES_OK == 0 { self.set_status(FAILED); return Err("device refused the features"); }
        wr16(c + C_MSIX_CONFIG, 0);
        self.msix = false;
        self.queue_setup(0)?;
        self.queue_setup(1)?;
        for i in 0..self.rx.size {
            self.rx.set_desc(i, BUF as u32, true);
            self.rx.offer(i);
        }
        self.tx_free = self.tx.size;
        self.set_status(ACK | DRIVER | FEATURES_OK | DRIVER_OK);
        self.rx.kick(0);
        Ok(())
    }

    /// Takes back transmit buffers the device has finished with.
    fn reclaim(&mut self) {
        while let Some((id, _)) = self.tx.take() {
            if id < self.tx.size as u32 && self.tx_free < self.tx.size { self.tx_free += 1; }
        }
    }

    /// Queues one frame for sending; false if every transmit buffer is in use.
    fn send(&mut self, frame: &[u8]) -> bool {
        self.reclaim();
        if self.tx_free == 0 { return false; }
        let i = self.tx.next % self.tx.size;
        let b = self.tx.buf(i);
        let len = frame.len().min(1514);
        unsafe {
            core::ptr::write_bytes(b as *mut u8, 0, HDR);
            core::ptr::copy_nonoverlapping(frame.as_ptr(), (b + HDR as u64) as *mut u8, len);
        }
        self.tx.set_desc(i, (HDR + len) as u32, false);
        self.tx.offer(i);
        self.tx.kick(1);
        self.tx_free -= 1;
        true
    }

    /// Link state from the device configuration (up when STATUS was not offered).
    fn link(&self) -> bool { self.features & F_STATUS == 0 || self.device == 0 || rd16(self.device + 6) & 1 != 0 }
}

fn main() -> i32 {
    let Some(dev) = drv::dev() else { return fail("started without a device grant") };
    if dev.vendor != 0x1AF4 || !matches!(dev.device, 0x1000 | 0x1041) { return fail("granted device is not a virtio network card"); }
    // Memory decoding and bus mastering on, I/O decoding off.
    drv::cfg_write(0x04, (drv::cfg_read(0x04) & 0xFFFF & !1) | 0x2 | 0x4);
    let mut bars = [None; 6];
    let Some((common, notify, mul, isr, device)) = find(&mut bars) else { return fail("no virtio 1.0 PCI capabilities (a legacy-only device)") };
    let Some((mb, _)) = drv::dma(PAGES) else { return fail("no DMA memory for the mailbox") };
    let (Some(rx), Some(tx)) = (Queue::new(), Queue::new()) else { return fail("no DMA memory for the queues") };
    if !drv::nic_register(mb) || rd32(mb + O_MAGIC as u64) != MAGIC { return fail("the kernel refused the mailbox"); }
    let mut net = Net { common, notify, mul, isr, device, rx, tx, tx_free: 0, features: 0, msix: false };
    let m = |o: usize| mb + o as u64;
    let mut epoch = rd32(m(O_EPOCH));
    if let Err(e) = net.setup() { return fail(e); }
    // The link before READY: the kernel looks at both together.
    let tell_link = |net: &Net| { wr32(m(O_LINK), net.link() as u32); wr32(m(O_SPEED), 1000); };
    tell_link(&net);
    wr32(m(O_ACK), epoch);
    wr32(m(O_READY), 1);
    Line::new().s("virtio-net: ready, ").u(net.rx.size as u64).s(" receive and ").u(net.tx.size as u64).s(" transmit buffers, ")
        .s(if net.msix { "MSI-X" } else if dev.interrupts() { "INTx" } else { "polled" }).say();
    let mut rest = drv::Rest::new(&dev, 1, 250);
    let (mut idle, mut loops, mut news) = (0u32, 0u32, false);
    let mut f = [0u8; 1514];
    drv::pm_take();
    loop {
        // Reading the ISR register acknowledges an INTx interrupt.
        if !net.msix && net.isr != 0 { let _ = rd8(net.isr); }
        let pm = drv::pm_check(|| wr32(m(O_READY), 0));
        let e = rd32(m(O_EPOCH));
        if e != epoch || pm.is_some() {
            epoch = e;
            wr32(m(O_READY), 0);
            if let Err(e) = net.setup() { return fail(e); }
            rest.reset();
            tell_link(&net);
            wr32(m(O_ACK), epoch);
            wr32(m(O_READY), 1);
            if let Some(s) = pm { drv::pm_answer(s, true); }
        }
        let mut work = false;
        // Frames from the kernel to the wire.
        loop {
            let (prod, cons) = (rd32(m(O_TX_PROD)), rd32(m(O_TX_CONS)));
            if prod == cons { break; }
            if prod.wrapping_sub(cons) > SLOTS { wr32(m(O_TX_CONS), prod); break; } // never trust an index
            let slot = mb + (TX_AT + (cons % SLOTS) as usize * SLOT_BYTES) as u64;
            let len = (rd32(slot) as usize).min(1514);
            for (i, b) in f.iter_mut().enumerate().take(len) { *b = rd8(slot + 8 + i as u64); }
            if !net.send(&f[..len]) { break; }
            wr32(m(O_TX_CONS), cons.wrapping_add(1));
            work = true;
        }
        // Frames from the wire to the kernel.
        let mut reposted = false;
        loop {
            let (prod, cons) = (rd32(m(O_RX_PROD)), rd32(m(O_RX_CONS)));
            if prod.wrapping_sub(cons) >= SLOTS { break; } // the kernel is behind: the device keeps the frames
            let Some((id, len)) = net.rx.take() else { break };
            if id >= net.rx.size as u32 { continue; }
            let id = id as u16;
            let len = len as usize;
            if (HDR + 14..=HDR + MAX_FRAME).contains(&len) {
                let n = len - HDR;
                let b = net.rx.buf(id) + HDR as u64;
                let slot = mb + (RX_AT + (prod % SLOTS) as usize * SLOT_BYTES) as u64;
                for i in 0..n as u64 { wr8(slot + 8 + i, rd8(b + i)); }
                wr32(slot, n as u32);
                wr32(m(O_RX_PROD), prod.wrapping_add(1));
                news = true;
            }
            net.rx.set_desc(id, BUF as u32, true);
            net.rx.offer(id);
            reposted = true;
            work = true;
        }
        if reposted { net.rx.kick(0); }
        loops = loops.wrapping_add(1);
        // The device raises no interrupt for its link here, so every pass without work looks.
        if !work { tell_link(&net); }
        if loops % 256 == 0 {
            tell_link(&net);
            wr32(m(O_HEARTBEAT), rd32(m(O_HEARTBEAT)).wrapping_add(1));
            net.reclaim();
        }
        rest.after(work, &mut idle, &mut news);
    }
}
