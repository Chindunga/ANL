//! 8259 PIC (remapped to 32..47) and 8254 PIT timer.
use pic8259::ChainedPics;
use crate::klock::Mutex;
use x86_64::instructions::port::Port;

pub const OFFSET: u8 = 32;
static PICS: Mutex<ChainedPics> = Mutex::new(unsafe { ChainedPics::new(OFFSET, OFFSET + 8) });

pub fn init(hz: u32) {
    unsafe {
        let mut p = PICS.lock();
        p.initialize();
        p.write_masks(0b1111_1000, 0b1110_1111); // IRQ0 timer, IRQ1 keyboard, IRQ2 cascade, IRQ12 mouse
        let div = (1_193_182 / hz) as u16;
        Port::<u8>::new(0x43).write(0x36);
        Port::<u8>::new(0x40).write((div & 0xFF) as u8);
        Port::<u8>::new(0x40).write((div >> 8) as u8);
    }
}

/// Masks or unmasks one line (call with interrupts off; the PIC lock also orders it against `eoi`).
pub fn set_mask(irq: u8, masked: bool) {
    if irq >= 16 { return; }
    let _p = PICS.lock();
    let port = if irq < 8 { 0x21 } else { 0xA1 };
    let bit = 1u8 << (irq % 8);
    unsafe {
        let mut p = Port::<u8>::new(port);
        let m = p.read();
        p.write(if masked { m | bit } else { m & !bit });
    }
}

pub fn eoi(irq: u8) {
    unsafe { PICS.lock().notify_end_of_interrupt(OFFSET + irq) };
}
