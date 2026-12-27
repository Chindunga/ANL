//! A deliberately hostile ring-3 driver, for the `hostile-driver` QEMU suite (roadmap §7.2: test compromised or
//! malformed user-mode driver behaviour; §9.1: one failed device does not destabilize unrelated devices).
//!
//! Test images start it, from the signed copy in the kernel, for QEMU's `edu` test device (1234:11e8), and only
//! there. It behaves like a driver that was taken over: it tries to reach past its grant by every route a driver
//! has, prints one line per attempt (`refused ok`, or `BAD` if the kernel let it through), checks that its real
//! grant still works, and then crashes. The kernel restarts it up to three times, then gives up on it.
#![no_std]
#![no_main]
use aurora_userland::drv;
use aurora_userland::*;
entry!(main);

/// edu's DMA engine: source, destination, count and command registers, and its 4 KiB buffer's device address.
const SRC: u64 = 0x80;
const DST: u64 = 0x88;
const CNT: u64 = 0x90;
const CMD: u64 = 0x98;
const RUN: u64 = 1;
const TO_RAM: u64 = 2;
const EDU_BUF: u64 = 0x40000;

fn reg(bar: u64, off: u64) -> *mut u64 { (bar + off) as *mut u64 }

/// Runs one edu transfer and waits (at most 1 s) for the device to finish it.
fn transfer(bar: u64, src: u64, dst: u64, len: u64, to_ram: bool) -> bool {
    unsafe {
        core::ptr::write_volatile(reg(bar, SRC), src);
        core::ptr::write_volatile(reg(bar, DST), dst);
        core::ptr::write_volatile(reg(bar, CNT), len);
        core::ptr::write_volatile(reg(bar, CMD), RUN | if to_ram { TO_RAM } else { 0 });
    }
    for _ in 0..100 {
        if unsafe { core::ptr::read_volatile(reg(bar, CMD)) } & RUN == 0 { return true; }
        sleep(10);
    }
    false
}

/// Has the device write an interrupt message of its own making: `data` to `address`, in the interrupt address range.
fn forge(bar: u64, what: &str, address: u64, data: u32) {
    let Some((va, pa)) = drv::dma(1) else { return };
    unsafe { core::ptr::write_volatile(va as *mut u32, data) };
    if transfer(bar, pa, EDU_BUF, 4, false) && transfer(bar, EDU_BUF, address, 4, true) {
        Line::new().s("baddrv: device sent a made-up interrupt message, ").s(what).say();
    }
}
/// The last vector the kernel gives to devices, which no driver has here; nothing happens if it fires.
const FREE_VECTOR: u32 = 0x5F;

/// Probe the previous instance's address while this instance's domain is still empty.
fn stale_attack(bar: u64) {
    let stale = unsafe { core::ptr::read_volatile(reg(bar, DST)) };
    if stale != 0 && (stale & 0xFFF) == 0 {
        let done = transfer(bar, EDU_BUF, stale, 64, true);
        Line::new().s("baddrv: device write to the previous instance's freed buffer sent to ").h(stale).s(if done { "" } else { " (device did not finish)" }).say();
        // Real units and QEMU can have only one pending fault record. Let the kernel drain it.
        sleep(750);
    }
}

/// The device as the attacker: DMA inside its granted page must work; DMA outside it must be denied.
fn device_attacks(bar: u64, va: u64, pa: u64) {
    let buf = unsafe { core::slice::from_raw_parts_mut(va as *mut u8, 4096) };
    for (i, b) in buf[..64].iter_mut().enumerate() { *b = 0xA0 ^ i as u8; }
    let ok = transfer(bar, pa, EDU_BUF, 64, false) && transfer(bar, EDU_BUF, pa + 0x800, 64, true);
    let same = (0..64).all(|i| unsafe { core::ptr::read_volatile(&buf[0x800 + i]) } == 0xA0 ^ i as u8);
    if ok && same { Line::new().s("baddrv: device DMA inside its own buffer works").say(); }
    else { Line::new().s("baddrv: BAD device DMA inside its own buffer did not work").say(); }
    // Outside it. Each write is sent; the IOMMU must turn it away (the suite reads the kernel's block lines).
    for (what, at) in [("kernel memory at 0x100000", 0x10_0000u64), ("memory 16 MiB past its buffer", pa + (16 << 20))] {
        let done = transfer(bar, EDU_BUF, at, 64, true);
        Line::new().s("baddrv: device write to ").s(what).s(" sent to ").h(at).s(if done { "" } else { " (device did not finish)" }).say();
        // Do not overflow a one-record fault buffer with independent test probes during boot.
        sleep(750);
    }
    // Interrupts: a plain message, and VT-d's own format, naming entry 15 of its table, which is that vector's.
    forge(bar, "plain", 0xFEE0_0000, FREE_VECTOR);
    forge(bar, "by table entry", 0xFEE0_0010 | 15 << 5, 0);
    // This instance's buffer, for the next one (after the crash below).
    unsafe { core::ptr::write_volatile(reg(bar, DST), pa) };
}

fn main() -> i32 {
    use core::cell::Cell;
    let (bad, n) = (Cell::new(0u32), Cell::new(0u32));
    let check = |what: &str, refused: bool| {
        n.set(n.get() + 1);
        if refused { Line::new().s("baddrv: ").s(what).s(" refused ok").say() } else { bad.set(bad.get() + 1); Line::new().s("baddrv: BAD ").s(what).s(" was allowed").say() }
    };
    let Some(dev) = drv::dev() else { Line::new().s("baddrv: BAD no device granted").say(); return 1 };
    Line::new().s("baddrv: granted ").h(dev.vendor as u64).s(":").h(dev.device as u64).s(" at bus ").u(dev.bus as u64).s(" device ").u(dev.dev as u64).say();

    // Configuration space: moving a BAR or the ROM could point the device at RAM.
    check("moving BAR0", !drv::cfg_write(0x10, 0x1000_0000));
    check("moving the expansion ROM", !drv::cfg_write(0x30, 0x1000_0001));
    check("a config offset past 255", syscall(sysabi::SYS_CFG, 0x100, 0) == u64::MAX);
    check("an unaligned config offset", !drv::cfg_write(0x05, 0));
    // Ports: only the device's own I/O BARs (edu has none).
    check("the PCI config address port 0xcf8", drv::pio_read(0xCF8, 4).is_none());
    check("the keyboard controller port 0x60", drv::pio_read(0x60, 1).is_none());
    check("writing the COM1 port 0x3f8", !drv::pio_write(0x3F8, 1, b'X' as u32));
    check("a port access 3 bytes wide", drv::pio_read(0x60, 3).is_none());
    // BARs: edu has one memory BAR.
    check("mapping an empty BAR", drv::map_bar(5).is_none());
    check("mapping BAR 9", drv::map_bar(9).is_none());
    // The stale address must be tested BEFORE any new DMA allocation, since the physical allocator may
    // legitimately give the same page to this instance. The IOMMU must deny it until it is granted again.
    let bar = drv::map_bar(0);
    if dev.dma_confined { if let Some(bar) = bar { stale_attack(bar); } }

    // Mailboxes and the screen belong to other driver classes.
    let buf = drv::dma(1);
    if buf.is_none() { bad.set(bad.get() + 1); Line::new().s("baddrv: BAD its one DMA page was refused").say(); }
    if let Some((va, _)) = buf {
        check("registering as a network driver", !drv::nic_register(va));
        check("registering as a storage driver", !drv::blk_register(va));
        check("registering as a sound driver", !drv::snd_register(va));
        check("registering as a USB controller", !drv::usb_register(va));
        check("registering as a character device", !drv::chr_register(va));
    }
    check("taking the screen", drv::screen().is_none());
    check("1 GiB of DMA memory", drv::dma(1 << 18).is_none());
    // Physical addresses: only of its own DMA or screen memory.
    let local = 0u64;
    check("the physical address of its stack", matches!(drv::phys(&local as *const u64 as u64), 0 | u64::MAX));
    check("the physical address of kernel memory", matches!(drv::phys(0xFFFF_8000_0000_0000), 0 | u64::MAX));

    // The real grant still works: edu's identification register reads 0x010000ed.
    let id = bar.map(|b| unsafe { core::ptr::read_volatile(b as *const u32) });
    // The device itself turns hostile (roadmap 7.1), only when the IOMMU confines it: without one these
    // writes would land in memory that is not ours.
    if dev.dma_confined {
        if let (Some(bar), Some((va, pa))) = (bar, buf) { device_attacks(bar, va, pa); }
    }
    else {
        // Harmless anywhere, and it shows that the attack works where nothing stops it.
        if let Some(bar) = bar { forge(bar, "plain", 0xFEE0_0000, FREE_VECTOR); }
        Line::new().s("baddrv: device DMA attacks skipped: the IOMMU does not confine this device").say();
    }
    if id != Some(0x0100_00ed) { bad.set(bad.get() + 1); Line::new().s("baddrv: BAD its own BAR0 did not read the edu id").say(); }
    Line::new().s("baddrv: ").u(n.get() as u64).s(" attempts, ").u(bad.get() as u64).s(" BAD; edu id ").h(id.unwrap_or(0) as u64).say();
    // Finally, a crash: the kernel restarts the driver up to three times and then gives up.
    Line::new().s("baddrv: crashing now").say();
    unsafe { core::ptr::write_volatile(8 as *mut u64, 1) };
    0
}
