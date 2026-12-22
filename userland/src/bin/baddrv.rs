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
    let id = drv::map_bar(0).map(|b| unsafe { core::ptr::read_volatile(b as *const u32) });
    if id != Some(0x0100_00ed) { bad.set(bad.get() + 1); Line::new().s("baddrv: BAD its own BAR0 did not read the edu id").say(); }
    Line::new().s("baddrv: ").u(n.get() as u64).s(" attempts, ").u(bad.get() as u64).s(" BAD; edu id ").h(id.unwrap_or(0) as u64).say();
    // Finally, a crash: the kernel restarts the driver up to three times and then gives up.
    Line::new().s("baddrv: crashing now").say();
    unsafe { core::ptr::write_volatile(8 as *mut u64, 1) };
    0
}
