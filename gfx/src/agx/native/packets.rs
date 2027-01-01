//! Offline hardware copy lowering. None of these is a complete executable
//! command stream: context/VM initialization, ring framing, cache coherency,
//! engine-specific completion fences and reset are still mandatory.
//!
//! Wire formats independently expressed from the MIT-licensed references
//! listed in docs/NATIVE-GPU-VENDORS.md. Copyright notices for the references
//! and the permission text are in gfx/licenses/native-copy-MIT.txt.
//! No proprietary firmware, userspace driver or Linux driver code is included.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Profile {
    /// RDNA2 SDMA 5.2, ordinary unencrypted linear copy.
    AmdSdma52,
    /// Broadwell (Gen8) linear XY_SRC_COPY_BLT. Not Haswell (Gen7.5).
    IntelGen8Blt,
    /// Turing DMA copy class C5B5. Method list, not a GPFIFO entry.
    NvidiaTuringCopy,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Method { pub offset: u16, pub value: u32 }

#[derive(Debug, PartialEq, Eq)]
pub enum Packet {
    AmdSdma52([u32; 7]),
    IntelGen8Blt([u32; 10]),
    NvidiaTuringCopy([Method; 9]),
}

// Private lowerer: only the queue's checked ranges reach here.
// All addresses and lengths are page-aligned, nonzero, distinct and < 2^47;
// bytes <= 4 MiB. No physical address, tiling, compression or TMZ modes.
pub(super) fn lower(profile: Profile, src: u64, dst: u64, bytes: u64) -> Packet {
    let (sl, sh) = (src as u32, (src >> 32) as u32);
    let (dl, dh) = (dst as u32, (dst >> 32) as u32);
    let rows = (bytes / 4096) as u32;
    match profile {
        Profile::AmdSdma52 => {
            // SDMA COPY opcode 1, linear subopcode 0, no TMZ or endian swap.
            Packet::AmdSdma52([1, bytes as u32 - 1, 0, sl, sh, dl, dh])
        }
        Profile::IntelGen8Blt => {
            // 10 dwords, RGBA writes, 32bpp SRCCOPY, linear 4096-byte pitches.
            // Rectangle is 1024 pixels wide, one row per page.
            let header = (2 << 29) | (0x53 << 22) | (3 << 20) | 8;
            let format = (3 << 24) | (0xcc << 16) | 4096;
            Packet::IntelGen8Blt([header, format, 0, (rows << 16) | 1024,
                dl, dh, 0, 4096, sl, sh])
        }
        Profile::NvidiaTuringCopy => {
            // C5B5 methods: virtual input/output, pitch-linear pages, system
            // flush, non-pipelined transfer, no remap/interrupt/semaphore.
            // The privileged channel must bind C5B5 and append a real fence.
            let m = |offset, value| Method { offset, value };
            Packet::NvidiaTuringCopy([
                m(0x400, sh), m(0x404, sl), m(0x408, dh), m(0x40c, dl),
                m(0x410, 4096), m(0x414, 4096), m(0x418, 4096), m(0x41c, rows),
                m(0x300, 2 | (1 << 2) | (1 << 7) | (1 << 8) | (1 << 9)),
            ])
        }
    }
}
