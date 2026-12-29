//! PIO scanout for QEMU's ATI Radeon RV100, not a physical Radeon modeset.
#![no_std]
#![no_main]

use aurora_userland::{drv::{self, rd32, wr32, Damage}, entry, sleep, Line};
entry!(main);

const W: u32 = 1280;
const H: u32 = 800;
const BYTES: u64 = W as u64 * H as u64 * 4;

// Radeon CRTC layout as implemented by QEMU's ati-vga RV100.
const CRTC_GEN: u64 = 0x50;
const CRTC_EXT: u64 = 0x54;
const CNFG_CNTL: u64 = 0xe0;
const CRTC_H_TOTAL_DISP: u64 = 0x200;
const CRTC_V_TOTAL_DISP: u64 = 0x208;
const CRTC_OFFSET: u64 = 0x224;
const CRTC_PITCH: u64 = 0x22c;
const EXT_MODE: u32 = 1 << 24;
const CRTC_ENABLE: u32 = 1 << 25;
const PIXELS_32BPP: u32 = 6 << 8;
const DISPLAY_DISABLE: u32 = 1 << 10;

fn mode(regs: u64) {
    let ext = rd32(regs + CRTC_EXT);
    wr32(regs + CRTC_EXT, ext | DISPLAY_DISABLE);
    wr32(regs + CRTC_GEN, 0);
    // Keep both VRAM apertures little-endian.
    wr32(regs + CNFG_CNTL, rd32(regs + CNFG_CNTL) & !0x0f);
    wr32(regs + CRTC_H_TOTAL_DISP, ((W / 8 - 1) << 16) | ((W + 160) / 8 - 1));
    wr32(regs + CRTC_V_TOTAL_DISP, ((H - 1) << 16) | (H + 23 - 1));
    wr32(regs + CRTC_OFFSET, 0);
    wr32(regs + CRTC_PITCH, W / 8);
    wr32(regs + CRTC_GEN, EXT_MODE | CRTC_ENABLE | PIXELS_32BPP);
    wr32(regs + CRTC_EXT, ext & !DISPLAY_DISABLE);
}

fn copy_rect(screen: u64, vram: u64, (x0, y0, x1, y1): (u32, u32, u32, u32)) {
    for y in y0.min(H)..y1.min(H) {
        for x in x0.min(W)..x1.min(W) {
            let offset = ((y * W + x) * 4) as u64;
            wr32(vram + offset, rd32(screen + offset));
        }
    }
}

fn fail(reason: &str) -> i32 {
    Line::new().s("[fail] radeon-rv100: ").s(reason).say();
    1
}

fn main() -> i32 {
    let Some(dev) = drv::dev() else { return fail("missing device grant"); };
    if (dev.vendor, dev.device) != (0x1002, 0x5159) || drv::cfg_read(0x2c) != 0x1100_1af4 {
        return fail("not the QEMU Radeon RV100");
    }
    let Some((screen, W, H)) = drv::screen() else { return fail("requires a 1280x800 RAM screen"); };
    if !dev.bars[0].mem || dev.bars[0].len < BYTES || !dev.bars[2].mem || dev.bars[2].len < CRTC_PITCH + 4 {
        return fail("missing VRAM or CRTC aperture");
    }
    let Some(vram) = drv::map_bar(0) else { return fail("cannot map VRAM"); };
    let Some(regs) = drv::map_bar(2) else { return fail("cannot map CRTC"); };
    mode(regs);
    // The desktop may already have painted by the time the driver maps it.
    copy_rect(screen, vram, (0, 0, W, H));
    drv::shown();
    Line::new().s("[ ok ] radeon-rv100: 1280x800 BGRX scanout on QEMU RV100").say();
    loop {
        match drv::damage() {
            // The kernel wakes the driver after each frame.
            Damage::Nothing => sleep(500),
            Damage::Rect(x0, y0, x1, y1) => copy_rect(screen, vram, (x0, y0, x1, y1)),
            // Its device takes no commands, so there is nothing it could fail to answer.
            Damage::Drill => {}
            Damage::Reset => {
                mode(regs);
                copy_rect(screen, vram, (0, 0, W, H));
                drv::shown();
                Line::new().s("[ ok ] radeon-rv100: restored scanout after wake").say();
            }
        }
    }
}
