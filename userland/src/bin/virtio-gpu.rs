//! virtio-gpu display driver (virtio 1.0 over PCI, 2D), running in ring 3.
//!
//! The kernel starts it for PCI 1af4:1050 when the firmware gave no
//! framebuffer. It gets only that device: its configuration registers, its
//! memory BARs, some DMA memory and the desktop's RAM screen buffer. It
//! makes one 2D resource backed directly by the screen buffer, shows it on
//! scanout 0, and from then on copies each drawn area to the host
//! (TRANSFER_TO_HOST_2D) and flushes it (RESOURCE_FLUSH). Short waits for the
//! control queue poll it; longer ones sleep until the device's interrupt. After
//! wake from sleep it sets the device up again.
//!
//! GPU composition: on a device with 3D (VIRTIO_GPU_F_VIRGL) the screen is a resource only the GPU holds
//! (resource 2). The GPU composes it from the layers (now the screen buffer, resource 1) with virgl copy
//! commands in a context of its own, and the scanouts show it. A self-test at start composes two layers on
//! the GPU and reads the result back; if the device has no 3D or the test fails, the scanouts show resource 1
//! as before. What the desktop drew in one go is one frame: one command stream, waited for once. A device whose 3D side
//! stops answering is reset and goes on without it.
//!
//! Vulkan: where the device takes Vulkan calls (Venus), the driver passes on those of programs (`vulkan.rs`, docs/AGX.md).
#![no_std]
#![no_main]
use aurora_userland::drv::{self, rd16, rd32, rd64, rd8, wr16, wr32, wr64, wr8, Damage};
use aurora_userland::*;
use gpulayer::{room, Area, Layer, Part, PARTS};
entry!(main);
#[path = "../../../abi/gpulayer.rs"]
#[allow(dead_code)]
mod gpulayer;
#[path = "virtio-gpu/queue.rs"]
mod queue;
#[path = "virtio-gpu/vulkan.rs"]
mod vulkan;

// virtio PCI capability types and device status bits.
/// How often the displays are looked at (hot plug), in ms.
const LOOK_MS: u64 = 250;
const CAP_COMMON: u32 = 1;
const CAP_NOTIFY: u32 = 2;
const CAP_DEVICE: u32 = 4;
const CAP_SHARED: u32 = 8;
/// The number of the shared memory region that is the window to the host's memory.
const SHM_WINDOW: u32 = 1;
const ACK: u8 = 1;
const DRIVER: u8 = 2;
const DRIVER_OK: u8 = 4;
const FEATURES_OK: u8 = 8;
// virtio-gpu commands and responses.
const GET_DISPLAY_INFO: u32 = 0x0100;
const RESOURCE_CREATE_2D: u32 = 0x0101;
const SET_SCANOUT: u32 = 0x0103;
const RESOURCE_FLUSH: u32 = 0x0104;
const TRANSFER_TO_HOST_2D: u32 = 0x0105;
const RESOURCE_ATTACH_BACKING: u32 = 0x0106;
const GET_CAPSET_INFO: u32 = 0x0108;
const GET_EDID: u32 = 0x010A;
const OK_NODATA: u32 = 0x1100;
const OK_DISPLAY_INFO: u32 = 0x1101;
const OK_CAPSET_INFO: u32 = 0x1102;
const OK_EDID: u32 = 0x1104;
/// The device says what the monitors say about themselves.
const F_EDID: u32 = 2;
const B8G8R8X8_UNORM: u32 = 2;
const RESOURCE: u32 = 1;
// 3D (virgl): the context commands, the device feature and the resources the GPU composes.
const F_VIRGL: u32 = 1;
// For Vulkan: memory of the host's that this machine sees, and contexts of other kinds than virgl's.
const F_RESOURCE_BLOB: u32 = 1 << 3;
const F_CONTEXT_INIT: u32 = 1 << 4;
// Venus capset ID is from the virtio-gpu UAPI registry.
const CAPSET_VENUS: u32 = 4;
const VULKAN: u32 = F_RESOURCE_BLOB | F_CONTEXT_INIT;
const CTX_CREATE: u32 = 0x0200;
const CTX_ATTACH_RESOURCE: u32 = 0x0202;
const RESOURCE_CREATE_3D: u32 = 0x0204;
const TRANSFER_TO_HOST_3D: u32 = 0x0205;
const TRANSFER_FROM_HOST_3D: u32 = 0x0206;
const SUBMIT_3D: u32 = 0x0207;
const CTX: u32 = 1;
/// The composed screen: GPU memory only, what the scanouts show when the GPU composes.
const COMPOSED: u32 = 2;
/// Self-test layers: a 64x64 base, a 32x32 layer over it, and the 64x64 result read back.
const T_BASE: u32 = 10;
const T_TOP: u32 = 11;
const T_OUT: u32 = 12;
const T_AT: (u32, u32) = (20, 24);
const PIPE_TEXTURE_2D: u32 = 2;
const BIND_RENDER_TARGET: u32 = 1 << 1;
const BIND_SAMPLER_VIEW: u32 = 1 << 3;
const BIND_SCANOUT: u32 = 1 << 18;
const FLAG_Y_0_TOP: u32 = 1;
const VIRGL_CCMD_RESOURCE_COPY_REGION: u32 = 17;
// The draw path (blending): virgl commands, objects and their handles in our context.
const B8G8R8A8_UNORM: u32 = 1;
const R32G32B32A32_FLOAT: u32 = 31;
const R8_UNORM: u32 = 64;
const PIPE_BUFFER: u32 = 0;
const BIND_VERTEX_BUFFER: u32 = 1 << 4;
const CCMD_CREATE_OBJECT: u32 = 1;
const CCMD_BIND_OBJECT: u32 = 2;
const CCMD_SET_VIEWPORT_STATE: u32 = 4;
const CCMD_SET_FRAMEBUFFER_STATE: u32 = 5;
const CCMD_SET_VERTEX_BUFFERS: u32 = 6;
const CCMD_DRAW_VBO: u32 = 8;
const CCMD_RESOURCE_INLINE_WRITE: u32 = 9;
const CCMD_SET_SAMPLER_VIEWS: u32 = 10;
const CCMD_BIND_SAMPLER_STATES: u32 = 18;
const CCMD_BIND_SHADER: u32 = 31;
const OBJ_BLEND: u32 = 1;
const OBJ_RASTERIZER: u32 = 2;
const OBJ_DSA: u32 = 3;
const OBJ_SHADER: u32 = 4;
const OBJ_VERTEX_ELEMENTS: u32 = 5;
const OBJ_SAMPLER_VIEW: u32 = 6;
const OBJ_SAMPLER_STATE: u32 = 7;
const OBJ_SURFACE: u32 = 8;
const SHADER_VERTEX: u32 = 0;
const SHADER_FRAGMENT: u32 = 1;
const H_BLEND: u32 = 1;
const H_DSA: u32 = 2;
const H_RAST: u32 = 3;
const H_VS: u32 = 4;
const H_FS: u32 = 5;
const H_VE: u32 = 6;
const H_SAMPLER: u32 = 7;
/// The same for a layer shown smaller than it is: the four pixels around are mixed.
const H_SMOOTH: u32 = 8;
/// The vertex buffer: one quad (4 vertices of position and texture coordinate, 128 bytes).
const VBUF: u32 = 3;
/// Self-test: the translucent layer (B8G8R8A8, premultiplied) blended over a copy of the base.
const T_GLASS: u32 = 13;
const T_BLEND_OUT: u32 = 14;
/// The GPU layer (a window on its way, `video::layer` in the kernel): a texture with the layer's `room`, the render
/// target on the composed screen and the sampler view of the layer.
const T_LAYER: u32 = 15;
const S_COMPOSED: u32 = 21;
const V_LAYER: u32 = 41;
/// The self-test's translucent layer sits inside a larger texture, sampled from here (as a layer is).
const GLASS_AT: (u32, u32) = (16, 8);
/// Where it is blended at half its size.
const SMALL_AT: (u32, u32) = (3, 5);
/// Pass-through vertex shader and a fragment shader that samples the layer and takes the share of it that the third coordinate says
/// (TGSI text, as virgl takes it).
const VS_TEXT: &[u8] = b"VERT\nDCL IN[0]\nDCL IN[1]\nDCL OUT[0], POSITION\nDCL OUT[1], GENERIC[0]\n  0: MOV OUT[0], IN[0]\n  1: MOV OUT[1], IN[1]\n  2: END\n";
const FS_TEXT: &[u8] = b"FRAG\nPROPERTY FS_COLOR0_WRITES_ALL_CBUFS 1\nDCL IN[0], GENERIC[0], LINEAR\nDCL OUT[0], COLOR\nDCL SAMP[0]\nDCL SVIEW[0], 2D, FLOAT\nDCL TEMP[0]\n  0: TEX TEMP[0], IN[0], SAMP[0], 2D\n  1: MUL OUT[0], TEMP[0], IN[0].zzzz\n  2: END\n";
/// Row order of the draw path, found by the blend self-test (positions and texture rows both counted from the
/// bottom, like the copy path's coordinates, when true).
const DRAW_FLIP_POS: bool = true;
const DRAW_FLIP_TEX: bool = true;
const QSIZE: u16 = 64;
/// How long the device may take over one command.
const LIMIT_MS: u64 = 5000;
/// An answer that takes longer is asked for again. QEMU forgets the first command after a reset if the driver before
/// this one left memory of the GPU mapped: it puts the reset off, and does not look into the queue when it is done.
const KNOCK_MS: u64 = 50;
/// Looks at the used ring before a wait sleeps (about half a millisecond; most commands are done within it).
const LOOKS: u32 = 16 * 1024;
/// The most areas in one frame: their copies and blends fit one command stream.
const AREAS: usize = 12;
const COPY_WORDS: usize = 14;
const BLEND_STATE_WORDS: usize = 4 + 8 + 4;
const BLEND_WORDS: usize = 4 + 12 + 32 + 13;
/// The memory for one command.
const REQ_PAGES: usize = 2;
const REQ: u64 = REQ_PAGES as u64 * queue::PAGE as u64;
const _: () = assert!(32 + 4 * (BLEND_STATE_WORDS + AREAS * (COPY_WORDS + PARTS * BLEND_WORDS)) <= REQ as usize);
fn tsc() -> u64 { unsafe { core::arch::x86_64::_rdtsc() } }

struct Gpu {
    common: u64, notify: u64,
    desc: u64, avail: u64, used: u64, qphys: u64, size: u16, next: u16, out: queue::Out,
    /// Bytes of the answer to the display's command, once it is there.
    back: Option<u32>,
    req: u64, req_phys: u64, resp: u64, resp_phys: u64,
    /// A fence ID is never reused until a complete virtio device reset.
    fence: u64,
    screen: u64, w: u32, h: u32,
    /// Pixels from one screen-buffer row to the next; resource 1 is this wide, and scanout 0 shows its left
    /// `w` columns.
    stride: u32,
    /// The device configuration (for `num_scanouts`), 0 if the device has none.
    device: u64,
    /// Scanouts beyond the first that mirror the desktop.
    mirrors: u32,
    /// Outputs whose host display is connected (hot-plug detect), as last read.
    on: u16,
    /// Outputs with a newly connected monitor, waiting for devd's answer; their sizes.
    pending: u16,
    modes: [(u32, u32); 16],
    /// Outputs that extend the desktop (they show the screen buffer right of the primary output), and the x of
    /// each one's column in it.
    ext: u16,
    ext_x: [u32; 16],
    /// Outputs devd left dark (they stay dark after a wake).
    dark: u16,
    /// The device offers 3D, and the GPU composes the screen (the self-test passed).
    virgl: bool,
    edid: bool,
    /// Blob resources and contexts with a kind were agreed on, and the Vulkan calls that go through here.
    blobs: bool,
    vk: vulkan::Vulkan,
    gpu: bool,
    /// DMA memory for the self-test layers (9 pages), and frames the GPU composed.
    test: (u64, u64),
    composed: u64,
    /// Where the next word of a virgl command stream goes in the request page.
    cs: u64,
    /// The draw path is set up and passed its self-test (GPU blending).
    blend: bool,
    /// Memory for the blend self-test's 64x64 layer (address, physical).
    glass: (u64, u64),
    /// The GPU layer buffer as mapped (address, room in pixels), whether its resources are set up, the pixel
    /// generation on the GPU, and blends done (logged once).
    layer: (u64, u64),
    layered: bool,
    layer_pix: u32,
    layer_blends: u64,
    /// The device's interrupt wakes this driver: a long wait sleeps instead of polling.
    irq: bool,
    /// The device did not answer, or not sensibly. It may still own the queue and the pages, so nothing more is sent
    /// until it has been reset.
    broken: bool,
    /// Its 3D side failed once: used without it from then on.
    flat: bool,
    /// Test images: the device is not told of the next command, so it does not answer.
    mute: bool,
    /// Processor cycles spent waiting for fences, how many, and the longest.
    waited: (u64, u64, u64),
}

fn fail(what: &str) -> i32 { Line::new().s("[fail] virtio-gpu: ").s(what).say(); 1 }

/// Walks the PCI capability list for the virtio structures: the common ones, the queue's bell, its step, the device's own, and
/// the window to the host's memory. (That is in a BAR of its own, which this driver has no need to map.)
fn find(bars: &mut [Option<u64>; 6]) -> Option<(u64, u64, u32, u64, Option<vulkan::Window>)> {
    if (drv::cfg_read(0x04) >> 16) & 0x10 == 0 { return None; }
    let (mut common, mut notify, mut mul, mut device) = (0, 0, 0, 0);
    let mut window = None;
    let mut p = (drv::cfg_read(0x34) & 0xFC) as u8;
    let mut guard = 0;
    while p != 0 && guard < 48 {
        guard += 1;
        let h = drv::cfg_read(p);
        if h & 0xFF == 0x09 {
            let ty = h >> 24;
            let bar = (drv::cfg_read(p + 4) & 0xFF) as usize;
            let off = drv::cfg_read(p + 8) as u64;
            if bar < 6 && ty == CAP_SHARED && drv::cfg_read(p + 4) >> 8 & 0xFF == SHM_WINDOW {
                let wide = |low: u8, high: u8| drv::cfg_read(p + low) as u64 | (drv::cfg_read(p + high) as u64) << 32;
                window = Some(vulkan::Window { bar: bar as u64, at: wide(8, 16), bytes: wide(12, 20) });
            }
            if bar < 6 && matches!(ty, CAP_COMMON | CAP_NOTIFY | CAP_DEVICE) {
                if bars[bar].is_none() { bars[bar] = drv::map_bar(bar); }
                if let Some(va) = bars[bar] {
                    match ty {
                        CAP_COMMON => common = va + off,
                        CAP_NOTIFY => { notify = va + off; mul = drv::cfg_read(p + 16); }
                        _ => device = va + off,
                    }
                }
            }
        }
        p = ((h >> 8) & 0xFC) as u8;
    }
    if common == 0 || notify == 0 { None } else { Some((common, notify, mul, device, window)) }
}

impl Gpu {
    fn status(&self) -> u8 { rd8(self.common + 0x14) }
    fn set_status(&self, v: u8) { wr8(self.common + 0x14, v) }

    /// Reset, feature negotiation (VERSION_1, and 3D and EDID where there are any) and the control queue.
    fn setup(&mut self, mul: u32) -> Result<(), &'static str> {
        let c = self.common;
        self.set_status(0);
        let mut n = 0;
        while self.status() != 0 { n += 1; if n > 1_000_000 { return Err("device did not reset"); } core::hint::spin_loop(); }
        self.set_status(ACK);
        self.set_status(ACK | DRIVER);
        wr32(c, 0);
        let has = rd32(c + 4);
        (self.virgl, self.edid) = (has & F_VIRGL != 0 && !self.flat, has & F_EDID != 0);
        self.blobs = self.virgl && has & VULKAN == VULKAN && self.vk.able();
        wr32(c, 1);
        if rd32(c + 4) & 1 == 0 { return Err("not a virtio 1.0 device (no VERSION_1)"); }
        wr32(c + 8, 0); wr32(c + 0xC, has & (F_EDID | if self.virgl { F_VIRGL } else { 0 } | if self.blobs { VULKAN } else { 0 }));
        wr32(c + 8, 1); wr32(c + 0xC, 1);
        self.set_status(ACK | DRIVER | FEATURES_OK);
        if self.status() & FEATURES_OK == 0 { return Err("device refused the features"); }
        wr16(c + 0x16, 0);
        let max = rd16(c + 0x18);
        if max < 2 { return Err("control queue has fewer than two descriptors"); }
        self.size = max.min(QSIZE);
        wr16(c + 0x18, self.size);
        // The kernel wired MSI-X vector 0 to this driver. A device that does not take it is polled.
        wr16(c + 0x1A, 0);
        self.irq = rd16(c + 0x1A) == 0;
        // One page each: descriptors, available ring, used ring.
        unsafe { core::ptr::write_bytes(self.desc as *mut u8, 0, 3 * 4096) };
        wr64(c + 0x20, self.qphys);
        wr64(c + 0x28, self.qphys + 4096);
        wr64(c + 0x30, self.qphys + 8192);
        let off = rd16(c + 0x1E) as u64;
        self.notify += off * mul as u64;
        wr16(c + 0x1C, 1);
        wr16(self.avail, 1); // no interrupts, except while `wait` sleeps
        self.next = 0; self.out = queue::Out::default(); self.back = None; self.fence = 0;
        self.vk.lost();
        // The reset above gave the queue and the pages back.
        self.broken = false;
        self.mute = false;
        self.set_status(ACK | DRIVER | FEATURES_OK | DRIVER_OK);
        Ok(())
    }

    /// The device did not answer, or not sensibly: nothing more is sent to it before the next `setup`.
    fn give_up(&mut self, what: &'static str) -> u32 {
        self.broken = true;
        Line::new().s("[warn] virtio-gpu: ").s(what).s(" (command ").h(rd32(self.req) as u64).s(")").say();
        0
    }

    /// Reads the answers the device has given: to the display's command (`back`), and to messages of workers.
    fn answered(&mut self) {
        let Some(n) = self.out.news(rd16(self.used + 2)) else { self.give_up("more completions than commands"); return };
        // Observe the DMA writes after the used index.
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
        for _ in 0..n {
            let at = self.used + 4 + 8 * (self.out.seen % self.size) as u64;
            let written = rd32(at + 4);
            match self.out.back(rd32(at), written) {
                None => { self.give_up("malformed used-ring completion"); return; }
                Some(queue::Whose::Display) => self.back = Some(written),
                Some(queue::Whose::Chain(c)) => {
                    let (at, expected) = self.vk.expected(c);
                    let ty = rd32(at);
                    if !queue::valid_response(ty, written, queue::HEADER, rd32(at + 4), rd64(at + 8), expected) { self.give_up("malformed response to a worker's message"); return; }
                    self.vk.back(c, ty);
                }
            }
        }
    }

    /// Sleeps, but no longer than until the next answer to a worker's message.
    fn rest(&mut self, ms: u64) {
        if self.out.count() == 0 { return sleep(ms); }
        if !self.irq { return sleep(1); }
        // (An interrupt that comes before the sleep ends it as soon as it begins.)
        wr16(self.avail, 0);
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
        if self.out.news(rd16(self.used + 2)) == Some(0) { sleep(ms); }
        wr16(self.avail, 1);
    }

    /// Waits until the device has returned the display's command, or something is wrong with the device. False if it did
    /// not within `LIMIT_MS`.
    fn wait(&mut self) -> bool {
        let t0 = uptime_ms();
        let mut looks = 0u32;
        loop {
            if rd16(self.used + 2) != self.out.seen { self.answered(); }
            if self.back.is_some() || self.broken { return true; }
            looks = looks.saturating_add(1);
            if looks % 256 == 0 {
                if uptime_ms().saturating_sub(t0) > LIMIT_MS { return false; }
                if looks < LOOKS || !self.irq { yield_now(); }
                else {
                    // The GPU works on it: sleep until the interrupt, or the next tick if it came just before the sleep.
                    wr16(self.avail, 0);
                    core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
                    let mut knock = uptime_ms() + KNOCK_MS;
                    while rd16(self.used + 2) == self.out.seen && uptime_ms().saturating_sub(t0) <= LIMIT_MS {
                        sleep(1);
                        if uptime_ms() >= knock { self.knock(); knock = uptime_ms() + KNOCK_MS; }
                    }
                    wr16(self.avail, 1);
                }
            }
            core::hint::spin_loop();
        }
    }

    /// A fence that was never used.
    fn next_fence(&mut self) -> u64 {
        self.fence = self.fence.checked_add(1).unwrap_or_else(|| exit(fail("GPU fence space exhausted")));
        self.fence
    }
    /// Descriptor `i`: memory for the device to read, or to write its answer to.
    fn describe(&self, i: u16, phys: u64, len: u32, next: Option<u16>, answer: bool) {
        let d = self.desc + 16 * i as u64;
        wr64(d, phys); wr32(d + 8, len); wr16(d + 12, next.is_some() as u16 | (answer as u16) << 1); wr16(d + 14, next.unwrap_or(0));
    }
    /// Gives the device what begins with descriptor `head`.
    fn post(&mut self, head: u16) {
        wr16(self.avail + 4 + 2 * (self.next % self.size) as u64, head);
        self.next = self.next.wrapping_add(1);
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
        wr16(self.avail + 2, self.next);
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
        self.knock();
    }
    /// Tells the device that something is in the queue. It may be told more than once.
    fn knock(&self) { if !self.mute { wr16(self.notify, 0); } }

    /// Sends the request in `req` and waits for the response in `resp`. 0 when the device is not to be used any more
    /// (`broken`).
    fn cmd(&mut self, len: u32, resp_len: u32) -> u32 {
        if self.broken { return 0; }
        if !queue::valid_lengths(len, resp_len) { exit(fail("GPU request exceeds its DMA page")); }
        // Device acceptance is not completion for 3D commands. Fence every
        // transfer/draw before touching backing memory, reusing resources or
        // presenting a result. A 2D transfer has read its memory when it is
        // answered, and the device takes commands in order, so the draw after it
        // sees the pixels without a fence of its own.
        let fenced = matches!(rd32(self.req), TRANSFER_TO_HOST_3D | TRANSFER_FROM_HOST_3D | SUBMIT_3D);
        let expected = if fenced {
            let id = self.next_fence();
            wr32(self.req + 4, queue::FENCE);
            wr64(self.req + 8, id);
            Some(id)
        } else { None };
        self.describe(0, self.req_phys, len, Some(1), false);
        self.describe(1, self.resp_phys, resp_len, None, true);
        // Clear the full response so an incomplete device reply cannot
        // inherit a successful header or fence from the previous command.
        unsafe { core::ptr::write_bytes(self.resp as *mut u8, 0, resp_len as usize); }
        self.back = None;
        self.out.display(resp_len);
        self.post(0);
        let t0 = tsc();
        if !self.wait() { return self.give_up("the device did not answer in time"); }
        // The chain, its length and the response are validated before any GPU payload is used.
        let Some(written) = self.back.take() else { return 0 };
        if fenced {
            let t = tsc().wrapping_sub(t0);
            self.waited = (self.waited.0 + t, self.waited.1 + 1, self.waited.2.max(t));
        }
        let ty = rd32(self.resp);
        if !queue::valid_response(ty, written, resp_len, rd32(self.resp + 4), rd64(self.resp + 8), expected) {
            return self.give_up("malformed response or incorrect completion fence");
        }
        ty
    }

    fn hdr(&self, ty: u32) {
        unsafe { core::ptr::write_bytes(self.req as *mut u8, 0, 128) };
        wr32(self.req, ty);
    }
    fn put(&self, at: u64, v: u32) { wr32(self.req + at, v) }

    fn rect(&self, at: u64, x: u32, y: u32, w: u32, h: u32) { self.put(at, x); self.put(at + 4, y); self.put(at + 8, w); self.put(at + 12, h); }

    /// What kinds of contexts the device has. The version and length of the one for Vulkan calls, if there is one. The host
    /// controls the number of capsets; cap the queries and never allocate from its size.
    fn probe_capsets(&mut self) -> Option<(u32, u32)> {
        if !self.virgl || self.device == 0 { return None; }
        let count = rd32(self.device + 12).min(64);
        let mut venus = None;
        for i in 0..count {
            self.hdr(GET_CAPSET_INFO);
            self.put(24, i);
            if self.cmd(32, 40) != OK_CAPSET_INFO { continue; }
            let (id, version, bytes) = (rd32(self.resp + 24), rd32(self.resp + 28), rd32(self.resp + 32));
            if id == 0 || bytes == 0 { continue; }
            let mut l = Line::new();
            l.s("[ ok ] virtio-gpu: capset ").u(id as u64).s(" max version ").u(version as u64).s(", bytes ").u(bytes as u64);
            if id == CAPSET_VENUS { venus = Some((version, bytes)); l.s(" (Venus)"); }
            l.say();
        }
        venus
    }

    /// Display 0's preferred size, if the host reports one.
    fn display_info(&mut self) -> Option<(u32, u32, bool)> {
        self.hdr(GET_DISPLAY_INFO);
        if self.cmd(24, 24 + 16 * 24) != OK_DISPLAY_INFO { return None; }
        Some((rd32(self.resp + 24 + 8), rd32(self.resp + 24 + 12), rd32(self.resp + 24 + 16) != 0))
    }

    /// Resource 1 = the screen buffer itself (no copy in this process).
    fn scanout(&mut self) -> Result<(), &'static str> {
        self.hdr(RESOURCE_CREATE_2D);
        self.put(24, RESOURCE); self.put(28, B8G8R8X8_UNORM); self.put(32, self.stride); self.put(36, self.h);
        if self.cmd(40, 24) != OK_NODATA { return Err("RESOURCE_CREATE_2D refused"); }
        let phys = drv::phys(self.screen);
        if phys == 0 { return Err("no physical address for the screen buffer"); }
        self.hdr(RESOURCE_ATTACH_BACKING);
        self.put(24, RESOURCE); self.put(28, 1);
        wr64(self.req + 32, phys); self.put(40, self.stride * self.h * 4); self.put(44, 0);
        if self.cmd(48, 24) != OK_NODATA { return Err("RESOURCE_ATTACH_BACKING refused"); }
        self.hdr(SET_SCANOUT);
        self.rect(24, 0, 0, self.w, self.h); self.put(40, 0); self.put(44, self.shown());
        if self.cmd(48, 24) != OK_NODATA { return Err("SET_SCANOUT refused"); }
        Ok(())
    }

    /// Scanout 0 shows the composed screen once the GPU composes it.
    fn scanout_again(&mut self) -> Result<(), &'static str> {
        self.hdr(SET_SCANOUT);
        self.rect(24, 0, 0, self.w, self.h); self.put(40, 0); self.put(44, self.shown());
        if self.cmd(48, 24) != OK_NODATA { return Err("SET_SCANOUT of the composed screen refused"); }
        Ok(())
    }

    /// Every other scanout the device has shows the same resource (mirrored displays). The area shown is the
    /// host display's size when it reports one, otherwise the whole desktop. Returns how many it set up.
    fn mirror(&mut self, info: &mut [(u32, u32, bool); 16]) -> u32 {
        let n = if self.device != 0 { rd32(self.device + 8).min(16) } else { 1 };
        let mut done = 0;
        for i in 1..n {
            let (hw, hh, _) = info[i as usize];
            let (w, h) = if hw > 0 && hh > 0 { (hw.min(self.w), hh.min(self.h)) } else { (self.w, self.h) };
            self.hdr(SET_SCANOUT);
            self.rect(24, 0, 0, w, h); self.put(40, i); self.put(44, self.shown());
            if self.cmd(48, 24) == OK_NODATA { done += 1; info[i as usize] = (w, h, info[i as usize].2); }
        }
        self.mirrors = done;
        done
    }

    /// Every display the host reports: (width, height, enabled) for scanouts 0 to 15.
    fn displays(&mut self) -> [(u32, u32, bool); 16] {
        let mut out = [(0, 0, false); 16];
        self.hdr(GET_DISPLAY_INFO);
        if self.cmd(24, 24 + 16 * 24) != OK_DISPLAY_INFO { return out; }
        for (i, d) in out.iter_mut().enumerate() {
            let at = self.resp + 24 + i as u64 * 24;
            *d = (rd32(at + 8), rd32(at + 12), rd32(at + 16) != 0);
        }
        out
    }

    /// What the monitor on output `i` says about itself goes to the kernel, which makes sense of it.
    fn identify(&mut self, i: u32) {
        if !self.edid { return; }
        self.hdr(GET_EDID);
        self.put(24, i);
        if self.cmd(32, 32 + 1024) != OK_EDID || rd32(self.resp + 24) < 128 { return; }
        drv::display_says(i, &core::array::from_fn(|k| rd32(self.resp + 32 + k as u64 * 8) as u64 | (rd32(self.resp + 36 + k as u64 * 8) as u64) << 32));
    }

    /// Shows the desktop on output `i` at the monitor's size (or the desktop's, whichever is smaller), or
    /// turns the output off (`show` false: no resource).
    fn set_output(&mut self, i: u32, show: bool, hw: u32, hh: u32) -> (u32, u32) {
        let (w, h) = if !show { (0, 0) } else if hw > 0 && hh > 0 { (hw.min(self.w), hh.min(self.h)) } else { (self.w, self.h) };
        self.hdr(SET_SCANOUT);
        self.rect(24, 0, 0, w, h); self.put(40, i); self.put(44, if show { self.shown() } else { 0 });
        let _ = self.cmd(48, 24);
        (w, h)
    }

    /// Display hot plug (HDMI/DisplayPort hot-plug detect, virtio-gpu's display event): reads which host
    /// displays are connected after the device signalled a change, and acts on the difference. A disconnected
    /// output is turned off at once; for a connected one the kernel asks devd what it shows. Output 0, the
    /// primary, keeps the desktop whatever happens to its monitor.
    fn hot_plug(&mut self) {
        if self.device == 0 || rd32(self.device) & 1 == 0 { return; }
        wr32(self.device + 4, 1);
        let n = rd32(self.device + 8).min(16);
        let info = self.displays();
        let mut now = 0u16;
        for (i, d) in info.iter().enumerate().take(n as usize) { if d.2 { now |= 1 << i; } }
        // (Also those that stay: a window on another computer says something else when it gets another size.)
        for i in 0..n { if now >> i & 1 != 0 { self.identify(i); } }
        for i in 1..n {
            let bit = 1u16 << i;
            let (w, h, _) = info[i as usize];
            if now & bit != 0 && self.on & bit == 0 {
                Line::new().s("[ ok ] virtio-gpu: a display was connected to scanout ").u(i as u64).s(" (").u(w as u64).s("x").u(h as u64).s("); asking what it shows").say();
                self.pending |= bit;
                self.modes[i as usize] = (w, h);
                drv::display_changed(i, true, w, h);
            } else if now & bit == 0 && self.on & bit != 0 {
                self.pending &= !bit;
                self.ext &= !bit;
                self.dark &= !bit;
                self.set_output(i, false, 0, 0);
                Line::new().s("[ ok ] virtio-gpu: the display on scanout ").u(i as u64).s(" was disconnected; scanout turned off").say();
                drv::display_changed(i, false, 0, 0);
            } else if now & bit != 0 && self.pending & bit == 0 && self.ext & bit == 0 && self.modes[i as usize] != (w, h) && w > 0 && h > 0 {
                // Same monitor, new mode: follow it.
                self.modes[i as usize] = (w, h);
                let (sw, sh) = self.set_output(i, true, w, h);
                let _ = self.update(0, 0, self.stride, self.h);
                Line::new().s("[ ok ] virtio-gpu: the display on scanout ").u(i as u64).s(" changed mode; showing ").u(sw as u64).s("x").u(sh as u64).say();
            }
        }
        self.on = now;
    }

    /// Carries out devd's answers: for monitors that were connected, and for outputs whose role the user
    /// switched (`display <n> extend|mirror|dark`).
    fn answers(&mut self) {
        for i in 1..16u32 {
            let bit = 1u16 << i;
            let ans = if self.pending & bit != 0 {
                let Some(a) = drv::display_answer(i) else { continue };
                self.pending &= !bit;
                a
            } else if self.on & bit != 0 {
                let Some(a) = drv::display_new_answer(i) else { continue };
                a
            } else { continue };
            self.show(i, ans);
        }
    }

    /// Output `i` extends the desktop, mirrors it or goes dark.
    fn show(&mut self, i: u32, ans: drv::Show) {
        let bit = 1u16 << i;
        let (hw, hh) = self.modes[i as usize];
        self.ext &= !bit;
        self.dark &= !bit;
        if let drv::Show::Extend(x) = ans {
            // An older kernel answers without a column: right of the primary output.
            let x = if x < self.w || x >= self.stride { self.w } else { x };
            let (w, h) = self.extend(i, x);
            self.ext |= bit;
            self.ext_x[i as usize] = x;
            let _ = self.update(0, 0, self.stride, self.h);
            Line::new().s("[ ok ] virtio-gpu: scanout ").u(i as u64).s(" extends the desktop (").u(w as u64).s("x").u(h as u64)
                .s(" at x=").u(x as u64).s(" in the screen buffer)").say();
            return;
        }
        let show = ans == drv::Show::Mirror;
        let (w, h) = self.set_output(i, show, hw, hh);
        if show {
            let _ = self.update(0, 0, self.stride, self.h);
            Line::new().s("[ ok ] virtio-gpu: scanout ").u(i as u64).s(" mirrors the desktop (").u(w as u64).s("x").u(h as u64).s(")").say();
        } else {
            self.dark |= bit;
            Line::new().s("[ ok ] virtio-gpu: scanout ").u(i as u64).s(" left dark, as devd chose").say();
        }
    }

    /// Output `i` shows the screen buffer from column `x` (right of the primary output): the monitor's size,
    /// within the room the buffer has (the kernel sized the extended desktop the same way). Returns the size
    /// shown.
    fn extend(&mut self, i: u32, x: u32) -> (u32, u32) {
        let (hw, hh) = self.modes[i as usize];
        let (w, h) = (hw.min(self.stride - x), hh.min(self.h));
        self.hdr(SET_SCANOUT);
        self.rect(24, x, 0, w, h); self.put(40, i); self.put(44, self.shown());
        let _ = self.cmd(48, 24);
        (w, h)
    }

    /// Copies one area of the screen buffer to the host and shows it.
    fn update(&mut self, x0: u32, y0: u32, x1: u32, y1: u32) -> bool { self.frame(&mut [(x0, y0, x1, y1)]) }

    /// Copies areas of the screen buffer to the host and shows them, as one frame (at most `AREAS`): the GPU composes
    /// all of them from one command stream, and is waited for once.
    fn frame(&mut self, areas: &mut [Area]) -> bool {
        // Up to the stride: an extended output shows the part right of the primary one.
        for a in areas.iter_mut() { *a = (a.0, a.1, a.2.min(self.stride), a.3.min(self.h)); }
        let shown = |a: &Area| a.0 < a.2 && a.1 < a.3;
        let mut all: Option<Area> = None;
        for &(x0, y0, x1, y1) in areas.iter().filter(|a| shown(a)) {
            self.hdr(TRANSFER_TO_HOST_2D);
            self.rect(24, x0, y0, x1 - x0, y1 - y0);
            wr64(self.req + 40, (y0 as u64 * self.stride as u64 + x0 as u64) * 4);
            self.put(48, RESOURCE);
            if self.cmd(56, 24) != OK_NODATA { return false; }
            all = Some(all.map_or((x0, y0, x1, y1), |b| (b.0.min(x0), b.1.min(y0), b.2.max(x1), b.3.max(y1))));
        }
        let Some(all) = all else { return true };
        // The GPU composes the changed areas of the screen from its layers.
        if self.gpu {
            let layer = if self.layered { match self.layer_there() { Ok(l) => l, Err(()) => return false } } else { None };
            self.cs_begin();
            for &(x0, y0, x1, y1) in areas.iter().filter(|a| shown(a)) {
                for v in copy_region(COMPOSED, self.h, x0, y0, RESOURCE, self.h, x0, y0, x1 - x0, y1 - y0) { self.w(v); }
                self.composed += 1;
            }
            let blended = layer.is_some_and(|l| self.compose_layer(&l, areas));
            if !self.cs_end() { return false; }
            if blended {
                self.layer_blends += 1;
                if let (1, Some((lx, ly, lw, lh))) = (self.layer_blends, layer.map(|l| l.parts[0].to)) {
                    Line::new().s("[ ok ] virtio-gpu: first GPU layer blended: ").u(lw as u64).s("x").u(lh as u64).s(" at ").i(lx as i64).s(",").i(ly as i64).s(" over the composed screen").say();
                }
            }
            // Its host shows the whole texture: once, whatever the number of areas.
            return self.flush(all);
        }
        for &a in areas.iter().filter(|a| shown(a)) { if !self.flush(a) { return false; } }
        true
    }

    fn flush(&mut self, (x0, y0, x1, y1): Area) -> bool {
        self.hdr(RESOURCE_FLUSH);
        self.rect(24, x0, y0, x1 - x0, y1 - y0); self.put(40, self.shown());
        self.cmd(48, 24) == OK_NODATA
    }

    /// The resource the scanouts show: the GPU's composed screen, or the screen buffer itself.
    fn shown(&self) -> u32 { if self.gpu { COMPOSED } else { RESOURCE } }

    fn hdr3d(&self, ty: u32) { self.hdr(ty); self.put(16, CTX); }

    /// A 2D texture in the GPU's memory, part of our context.
    fn create_3d(&mut self, id: u32, w: u32, h: u32, bind: u32) -> bool { self.create_res(id, PIPE_TEXTURE_2D, B8G8R8X8_UNORM, w, h, bind) }

    fn create_res(&mut self, id: u32, target: u32, format: u32, w: u32, h: u32, bind: u32) -> bool {
        self.hdr(RESOURCE_CREATE_3D);
        self.put(24, id); self.put(28, target); self.put(32, format); self.put(36, bind);
        self.put(40, w); self.put(44, h); self.put(48, 1); self.put(52, 1); self.put(56, 0); self.put(60, 0); self.put(64, if target == PIPE_BUFFER { 0 } else { FLAG_Y_0_TOP });
        if self.cmd(72, 24) != OK_NODATA { return false; }
        self.hdr3d(CTX_ATTACH_RESOURCE);
        self.put(24, id);
        self.cmd(32, 24) == OK_NODATA
    }

    fn backing(&mut self, id: u32, phys: u64, bytes: u32) -> bool {
        self.hdr(RESOURCE_ATTACH_BACKING);
        self.put(24, id); self.put(28, 1);
        wr64(self.req + 32, phys); self.put(40, bytes); self.put(44, 0);
        self.cmd(48, 24) == OK_NODATA
    }

    /// A whole-texture transfer between guest memory and the GPU (to the GPU, or back from it).
    fn transfer(&mut self, ty: u32, id: u32, w: u32, h: u32) -> bool {
        self.transfer_at(ty, id, w, h, 0)
    }
    /// The `w` x `h` corner of texture `id`, rows `w` pixels apart from `offset` in its memory.
    fn transfer_at(&mut self, ty: u32, id: u32, w: u32, h: u32, offset: u64) -> bool {
        self.hdr3d(ty);
        self.put(24, 0); self.put(28, 0); self.put(32, 0); self.put(36, w); self.put(40, h); self.put(44, 1);
        wr64(self.req + 48, offset);
        self.put(56, id); self.put(60, 0); self.put(64, w * 4); self.put(68, 0);
        self.cmd(72, 24) == OK_NODATA
    }

    /// Runs virgl commands in our context. The device reports no errors for them: the self-test is the check.
    fn submit(&mut self, cmds: &[[u32; 14]]) -> bool {
        if cmds.len() > (REQ as usize - 32) / (14 * 4) { return false; }
        self.hdr3d(SUBMIT_3D);
        let mut at = 32u64;
        for c in cmds { for v in c { wr32(self.req + at, *v); at += 4; } }
        self.put(24, (at - 32) as u32);
        self.cmd(at as u32, 24) == OK_NODATA
    }

    // A virgl command stream built in the request page, after the SUBMIT_3D header.
    fn cs_begin(&mut self) { self.hdr3d(SUBMIT_3D); self.cs = 32; }
    fn w(&mut self, v: u32) {
        if self.cs > REQ - 4 { exit(fail("GPU command stream exceeds its DMA memory")); }
        wr32(self.req + self.cs, v);
        self.cs += 4;
    }
    fn wf(&mut self, v: f32) { self.w(v.to_bits()) }
    fn cs_end(&mut self) -> bool {
        let n = self.cs;
        self.put(24, (n - 32) as u32);
        self.cmd(n as u32, 24) == OK_NODATA
    }
    fn op(&mut self, cmd: u32, obj: u32, len: u32) { self.w(cmd | obj << 8 | len << 16) }
    /// A TGSI shader object: its text, NUL-terminated, in whole words.
    fn shader(&mut self, handle: u32, ty: u32, text: &[u8]) {
        let bytes = text.len() as u32 + 1;
        let words = bytes.div_ceil(4);
        self.op(CCMD_CREATE_OBJECT, OBJ_SHADER, 5 + words);
        self.w(handle); self.w(ty); self.w(bytes); self.w(300); self.w(0);
        for i in 0..words {
            let mut v = 0u32;
            for j in 0..4 { let k = (i * 4 + j) as usize; if k < text.len() { v |= (text[k] as u32) << (8 * j); } }
            self.w(v);
        }
    }

    /// The draw path's fixed state: premultiplied "over" blending, no depth or stencil, no culling, the two
    /// shaders, the vertex layout, a nearest sampler and the vertex buffer.
    fn draw_setup(&mut self) -> bool {
        if !self.create_res(VBUF, PIPE_BUFFER, R8_UNORM, 128, 1, BIND_VERTEX_BUFFER) { return false; }
        self.cs_begin();
        // Blend: colour = src + dst * (1 - src alpha), for every channel.
        self.op(CCMD_CREATE_OBJECT, OBJ_BLEND, 11);
        self.w(H_BLEND); self.w(0); self.w(0);
        self.w(1 | 1 << 4 | 0x13 << 9 | 1 << 17 | 0x13 << 22 | 0xF << 27);
        for _ in 0..7 { self.w(0); }
        self.op(CCMD_CREATE_OBJECT, OBJ_DSA, 5);
        self.w(H_DSA); self.w(0); self.w(0); self.w(0); self.w(0);
        self.op(CCMD_CREATE_OBJECT, OBJ_RASTERIZER, 9);
        self.w(H_RAST); self.w(1 << 1 | 1 << 29); self.wf(1.0); self.w(0); self.w(0); self.wf(1.0); self.w(0); self.w(0); self.w(0);
        self.op(CCMD_CREATE_OBJECT, OBJ_VERTEX_ELEMENTS, 9);
        self.w(H_VE);
        self.w(0); self.w(0); self.w(0); self.w(R32G32B32A32_FLOAT);
        self.w(16); self.w(0); self.w(0); self.w(R32G32B32A32_FLOAT);
        self.op(CCMD_CREATE_OBJECT, OBJ_SAMPLER_STATE, 9);
        self.w(H_SAMPLER); self.w(2 | 2 << 3 | 2 << 6 | 2 << 11); for _ in 0..7 { self.w(0); }
        // (Linear when smaller and when larger.)
        self.op(CCMD_CREATE_OBJECT, OBJ_SAMPLER_STATE, 9);
        self.w(H_SMOOTH); self.w(2 | 2 << 3 | 2 << 6 | 1 << 9 | 2 << 11 | 1 << 13); for _ in 0..7 { self.w(0); }
        for (obj, h) in [(OBJ_BLEND, H_BLEND), (OBJ_DSA, H_DSA), (OBJ_RASTERIZER, H_RAST), (OBJ_VERTEX_ELEMENTS, H_VE)] {
            self.op(CCMD_BIND_OBJECT, obj, 1); self.w(h);
        }
        self.op(CCMD_SET_VERTEX_BUFFERS, 0, 3); self.w(32); self.w(0); self.w(VBUF);
        if !self.cs_end() { return false; }
        self.cs_begin();
        self.shader(H_VS, SHADER_VERTEX, VS_TEXT);
        self.shader(H_FS, SHADER_FRAGMENT, FS_TEXT);
        self.op(CCMD_BIND_SHADER, 0, 2); self.w(H_VS); self.w(SHADER_VERTEX);
        self.op(CCMD_BIND_SHADER, 0, 2); self.w(H_FS); self.w(SHADER_FRAGMENT);
        self.cs_end()
    }

    /// A render target (surface) for texture `res` and a sampler view for texture `res`, with our handles for them.
    fn surface(&mut self, handle: u32, res: u32, format: u32) {
        self.op(CCMD_CREATE_OBJECT, OBJ_SURFACE, 5); self.w(handle); self.w(res); self.w(format); self.w(0); self.w(0);
    }
    fn view(&mut self, handle: u32, res: u32, format: u32) {
        self.op(CCMD_CREATE_OBJECT, OBJ_SAMPLER_VIEW, 6); self.w(handle); self.w(res); self.w(format); self.w(0); self.w(0); self.w(1 << 3 | 2 << 6 | 3 << 9);
    }

    /// Blends a part of a layer (sampler view `view`, `size` pixels) over all of render target `surf` (`w`x`h`): premultiplied
    /// alpha, "over". Screen coordinates, row 0 at the top.
    fn blend_layer(&mut self, surf: u32, (w, h): (u32, u32), view: u32, size: (u32, u32), part: &Part) -> bool {
        self.cs_begin();
        self.blend_onto(surf, w, h, view);
        self.blend_part((w, h), size, part, (0, 0, w, h));
        self.cs_end()
    }
    /// The blends that follow in this command stream: over `surf` (`dw`x`dh`), from sampler view `view`.
    fn blend_onto(&mut self, surf: u32, dw: u32, dh: u32, view: u32) {
        let (fdw, fdh) = (dw as f32, dh as f32);
        self.op(CCMD_SET_FRAMEBUFFER_STATE, 0, 3); self.w(1); self.w(0); self.w(surf);
        self.op(CCMD_SET_VIEWPORT_STATE, 0, 7); self.w(0);
        self.wf(fdw / 2.0); self.wf(fdh / 2.0); self.wf(0.5); self.wf(fdw / 2.0); self.wf(fdh / 2.0); self.wf(0.5);
        self.op(CCMD_SET_SAMPLER_VIEWS, 0, 3); self.w(SHADER_FRAGMENT); self.w(0); self.w(view);
    }
    /// One blend: what of `part` of the layer (`size` pixels) is in an area of the target (`dw`x`dh`). False: nothing.
    fn blend_part(&mut self, (dw, dh): (u32, u32), size: (u32, u32), part: &Part, area: Area) -> bool {
        let Some(((x0, y0, x1, y1), [u0, v0, u1, v1])) = part.within(area) else { return false };
        let (fdw, fdh, fsw, fsh) = (dw as f32, dh as f32, size.0 as f32, size.1 as f32);
        let x = [2.0 * x0 as f32 / fdw - 1.0, 2.0 * x1 as f32 / fdw - 1.0];
        let mut y = [2.0 * y0 as f32 / fdh - 1.0, 2.0 * y1 as f32 / fdh - 1.0];
        let s = [u0 / fsw, u1 / fsw];
        let mut t = [v0 / fsh, v1 / fsh];
        if DRAW_FLIP_POS { y = [-y[0], -y[1]]; }
        if DRAW_FLIP_TEX { t = [1.0 - t[0], 1.0 - t[1]]; }
        let share = part.opacity as f32 / 255.0;
        self.op(CCMD_BIND_SAMPLER_STATES, 0, 3); self.w(SHADER_FRAGMENT); self.w(0); self.w(if part.plain() { H_SAMPLER } else { H_SMOOTH });
        // The quad, as a triangle strip: top left, bottom left, top right, bottom right.
        self.op(CCMD_RESOURCE_INLINE_WRITE, 0, 11 + 32);
        self.w(VBUF); self.w(0); self.w(0); self.w(0); self.w(0); self.w(0); self.w(0); self.w(0); self.w(128); self.w(1); self.w(1);
        for (xi, yi) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
            self.wf(x[xi]); self.wf(y[yi]); self.wf(0.0); self.wf(1.0);
            self.wf(s[xi]); self.wf(t[yi]); self.wf(share); self.wf(1.0);
        }
        self.op(CCMD_DRAW_VBO, 0, 12);
        self.w(0); self.w(4); self.w(5); self.w(0); self.w(1); self.w(0); self.w(0); self.w(0); self.w(0); self.w(0); self.w(3);
        self.w(0);
        true
    }

    /// Sets up GPU composition: our context, the composed screen (with the screen buffer attached as its
    /// layer) and the self-test. On any failure the scanouts show the screen buffer, as without 3D.
    fn compose_setup(&mut self) -> Result<u64, &'static str> {
        self.gpu = false;
        if !self.virgl { return Err("the device has no 3D (virgl)"); }
        let t0 = uptime_ms();
        self.hdr3d(CTX_CREATE);
        let name = b"aurora-compose";
        self.put(24, name.len() as u32);
        for (i, b) in name.iter().enumerate() { wr8(self.req + 32 + i as u64, *b); }
        if self.cmd(96, 24) != OK_NODATA { return Err("CTX_CREATE refused"); }
        self.hdr3d(CTX_ATTACH_RESOURCE);
        self.put(24, RESOURCE);
        if self.cmd(32, 24) != OK_NODATA { return Err("the screen buffer could not join the context"); }
        if !self.create_3d(COMPOSED, self.stride, self.h, BIND_RENDER_TARGET | BIND_SAMPLER_VIEW | BIND_SCANOUT) { return Err("the composed screen could not be made"); }
        self.self_test()?;
        // Blending (the draw path): its own self-test; without it the GPU still composes opaque layers.
        self.blend = false;
        match self.blend_test() {
            Ok(()) => self.blend = true,
            Err(e) => Line::new().s("[warn] virtio-gpu: no GPU blending (").s(e).s("); opaque layers only").say(),
        }
        // GPU layers ride on blending: a window on its way, blended over the screen where it is by now.
        self.layered = false;
        if self.blend {
            match self.layer_setup() {
                Ok(()) => self.layered = true,
                Err(e) => Line::new().s("[warn] virtio-gpu: no GPU layers (").s(e).s(")").say(),
            }
        }
        // The whole screen once; from then on only what changes.
        if !self.submit(&[copy_region(COMPOSED, self.h, 0, 0, RESOURCE, self.h, 0, 0, self.stride, self.h)]) { return Err("the first composition was refused"); }
        self.gpu = true;
        Ok(uptime_ms() - t0)
    }

    /// Two layers composed on the GPU (the top one over part of the base), read back and checked pixel by pixel.
    fn self_test(&mut self) -> Result<(), &'static str> {
        let (va, pa) = self.test;
        if va == 0 { return Err("no memory for the self-test"); }
        let (base, top, out) = (va, va + 4 * 4096, va + 5 * 4096);
        for y in 0..64u32 { for x in 0..64u32 { wr32(base + ((y * 64 + x) * 4) as u64, 0xFF00_0000 | (x * 4) << 16 | (y * 4) << 8 | 0x40); } }
        for y in 0..32u32 { for x in 0..32u32 { wr32(top + ((y * 32 + x) * 4) as u64, 0xFF00_0000 | 0xC0 << 16 | (x * 8) << 8 | (y * 8)); } }
        unsafe { core::ptr::write_bytes(out as *mut u8, 0, 4 * 4096) };
        let rt = BIND_RENDER_TARGET | BIND_SAMPLER_VIEW;
        if !(self.create_3d(T_BASE, 64, 64, rt) && self.create_3d(T_TOP, 32, 32, rt) && self.create_3d(T_OUT, 64, 64, rt)) { return Err("the self-test layers could not be made"); }
        if !(self.backing(T_BASE, pa, 64 * 64 * 4) && self.backing(T_TOP, pa + 4 * 4096, 32 * 32 * 4) && self.backing(T_OUT, pa + 5 * 4096, 64 * 64 * 4)) { return Err("the self-test layers got no memory"); }
        if !(self.transfer(TRANSFER_TO_HOST_3D, T_BASE, 64, 64) && self.transfer(TRANSFER_TO_HOST_3D, T_TOP, 32, 32)) { return Err("the self-test layers did not reach the GPU"); }
        if !self.submit(&[copy_region(T_OUT, 64, 0, 0, T_BASE, 64, 0, 0, 64, 64), copy_region(T_OUT, 64, T_AT.0, T_AT.1, T_TOP, 32, 0, 0, 32, 32)]) { return Err("the self-test composition was refused"); }
        if !self.transfer(TRANSFER_FROM_HOST_3D, T_OUT, 64, 64) { return Err("the self-test result could not be read back"); }
        let mut wrong = 0;
        for y in 0..64u32 {
            for x in 0..64u32 {
                let inside = x >= T_AT.0 && x < T_AT.0 + 32 && y >= T_AT.1 && y < T_AT.1 + 32;
                let want = if inside { rd32(top + (((y - T_AT.1) * 32 + x - T_AT.0) * 4) as u64) } else { rd32(base + ((y * 64 + x) * 4) as u64) };
                if (rd32(out + ((y * 64 + x) * 4) as u64) ^ want) & 0x00FF_FFFF != 0 { wrong += 1; }
            }
        }
        if wrong > 0 {
            Line::new().s("[warn] virtio-gpu: GPU composition self-test: ").u(wrong).s(" of 4096 pixels wrong").say();
            return Err("the GPU composed the self-test wrongly");
        }
        Ok(())
    }
}

impl Gpu {
    /// A translucent layer (premultiplied, its alpha rising left to right) blended over a copy of the base on the GPU, as it is and
    /// at half its size and strength, read back and compared with the same blends in software (within 2 per channel).
    fn blend_test(&mut self) -> Result<(), &'static str> {
        let (va, pa) = self.test;
        let (gva, gpa) = self.glass;
        if gva == 0 { return Err("no memory for the blend self-test"); }
        let (base, out) = (va, va + 5 * 4096);
        // The glass layer: 32x32 inside a 64x64 texture (sampled from GLASS_AT, as a window is from the layer
        // texture), alpha = 8x, colours premultiplied.
        unsafe { core::ptr::write_bytes(gva as *mut u8, 0, 4 * 4096) };
        let glass = |x: u32, y: u32| gva + (((y + GLASS_AT.1) * 64 + x + GLASS_AT.0) * 4) as u64;
        for y in 0..32u32 {
            for x in 0..32u32 {
                let a = x * 8;
                let (r, g, b) = (0xE0 * a / 255, (y * 8) * a / 255, 0x30 * a / 255);
                wr32(glass(x, y), a << 24 | r << 16 | g << 8 | b);
            }
        }
        unsafe { core::ptr::write_bytes(out as *mut u8, 0, 4 * 4096) };
        if !self.draw_setup() { return Err("the draw state was refused"); }
        if !(self.create_res(T_GLASS, PIPE_TEXTURE_2D, B8G8R8A8_UNORM, 64, 64, BIND_RENDER_TARGET | BIND_SAMPLER_VIEW)
            && self.create_3d(T_BLEND_OUT, 64, 64, BIND_RENDER_TARGET | BIND_SAMPLER_VIEW)) { return Err("the blend test layers could not be made"); }
        if !(self.backing(T_GLASS, gpa, 64 * 64 * 4) && self.backing(T_BLEND_OUT, pa + 5 * 4096, 64 * 64 * 4)) { return Err("the blend test layers got no memory"); }
        if !self.transfer(TRANSFER_TO_HOST_3D, T_GLASS, 64, 64) { return Err("the glass layer did not reach the GPU"); }
        if !self.submit(&[copy_region(T_BLEND_OUT, 64, 0, 0, T_BASE, 64, 0, 0, 64, 64)]) { return Err("the base copy was refused"); }
        self.cs_begin();
        self.surface(20, T_BLEND_OUT, B8G8R8X8_UNORM);
        self.view(40, T_GLASS, B8G8R8A8_UNORM);
        if !self.cs_end() { return Err("the blend test surfaces were refused"); }
        let from = (GLASS_AT.0, GLASS_AT.1, 32, 32);
        let whole = Part { from, to: (T_AT.0 as i32, T_AT.1 as i32, 32, 32), opacity: 255 };
        let small = Part { from, to: (SMALL_AT.0 as i32, SMALL_AT.1 as i32, 16, 16), opacity: 128 };
        for part in [&whole, &small] { if !self.blend_layer(20, (64, 64), 40, (64, 64), part) { return Err("the blend draw was refused"); } }
        if !self.transfer(TRANSFER_FROM_HOST_3D, T_BLEND_OUT, 64, 64) { return Err("the blend result could not be read back"); }
        // The base as the copy self-test left it in guest memory.
        let mut wrong = 0u64;
        let mut first = (0u32, 0u32, 0u32, 0u32);
        for y in 0..64u32 {
            for x in 0..64u32 {
                let b = rd32(base + ((y * 64 + x) * 4) as u64);
                let inside = x >= T_AT.0 && x < T_AT.0 + 32 && y >= T_AT.1 && y < T_AT.1 + 32;
                let small = x >= SMALL_AT.0 && x < SMALL_AT.0 + 16 && y >= SMALL_AT.1 && y < SMALL_AT.1 + 16;
                // What the layer has there: its pixel, or the mean of four of them at half strength.
                let g = |sh: u32| {
                    let c = |x: u32, y: u32| (rd32(glass(x, y)) >> sh) & 0xFF;
                    if inside { return c(x - T_AT.0, y - T_AT.1); }
                    let (x, y) = (2 * (x - SMALL_AT.0), 2 * (y - SMALL_AT.1));
                    ((c(x, y) + c(x + 1, y) + c(x, y + 1) + c(x + 1, y + 1)) * 128 + 510) / 1020
                };
                let want = if inside || small {
                    let a = g(24);
                    let mut v = 0;
                    for sh in [0, 8, 16] {
                        let c = g(sh) + ((b >> sh) & 0xFF) * (255 - a) / 255;
                        v |= c.min(255) << sh;
                    }
                    v
                } else { b & 0x00FF_FFFF };
                let got = rd32(out + ((y * 64 + x) * 4) as u64);
                let near = [0, 8, 16].iter().all(|sh| (((got >> sh) & 0xFF) as i32 - ((want >> sh) & 0xFF) as i32).abs() <= 2);
                if !near { if wrong == 0 { first = (x, y, got & 0x00FF_FFFF, want); } wrong += 1; }
            }
        }
        if wrong > 0 {
            Line::new().s("[warn] virtio-gpu: GPU blend self-test: ").u(wrong).s(" of 4096 pixels off by more than 2; first at ").u(first.0 as u64).s(",").u(first.1 as u64)
                .s(": got 0x").h(first.2 as u64).s(", want 0x").h(first.3 as u64).say();
            return Err("the GPU blended the self-test wrongly");
        }
        Ok(())
    }
}

impl Gpu {
    /// GPU layers: maps the kernel's layer buffer (once), makes the layer texture with that buffer as its memory, a
    /// render target on the composed screen and a sampler view of the layer, then tells the kernel.
    fn layer_setup(&mut self) -> Result<(), &'static str> {
        if self.layer.0 == 0 { self.layer = drv::layer_buffer().ok_or("no layer buffer from the kernel")?; }
        let (va, cap) = self.layer;
        let (w, h) = room(self.w, self.h);
        if cap < w as u64 * h as u64 { return Err("the layer buffer is smaller than the screen"); }
        if !self.create_res(T_LAYER, PIPE_TEXTURE_2D, B8G8R8A8_UNORM, w, h, BIND_SAMPLER_VIEW) { return Err("the layer texture could not be made"); }
        if !self.backing(T_LAYER, drv::phys(va + 4096), (cap * 4) as u32) { return Err("the layer texture got no memory"); }
        self.cs_begin();
        self.surface(S_COMPOSED, COMPOSED, B8G8R8X8_UNORM);
        self.view(V_LAYER, T_LAYER, B8G8R8A8_UNORM);
        if !self.cs_end() { return Err("the layer's surfaces were refused"); }
        self.layer_pix = 0;
        if !drv::layers_on(true) { return Err("the kernel did not take GPU layers"); }
        Ok(())
    }

    /// The layer as the kernel last wrote it, with the generation, or None when there is none (or the kernel is writing it now).
    fn layer_hdr(&self) -> Option<(u32, Layer)> {
        let va = self.layer.0;
        let rd = |i: u64| rd32(va + 4 * i);
        for _ in 0..1000 {
            let g = rd(0);
            if g & 1 == 1 { core::hint::spin_loop(); continue; }
            let words = core::array::from_fn(|i| rd(1 + i as u64));
            if rd(0) != g { continue; }
            return Layer::of(&words).filter(|l| l.pixels(room(self.w, self.h)).is_some()).map(|l| (g, l));
        }
        None
    }

    /// The layer that is up now, its pixels on the GPU. `Err` if the device did not take them.
    fn layer_there(&mut self) -> Result<Option<Layer>, ()> {
        for _ in 0..4 {
            let Some((g, l)) = self.layer_hdr() else { return Ok(None) };
            if l.seq != self.layer_pix {
                // New pixels: onto the GPU, then check the kernel did not write meanwhile.
                if !self.transfer_at(TRANSFER_TO_HOST_3D, T_LAYER, l.w, l.h, 0) { return Err(()); }
                if self.layer_hdr().map(|h| h.0) != Some(g) { continue; }
                self.layer_pix = l.seq;
            }
            return Ok(Some(l));
        }
        // The kernel keeps writing: what it wrote last comes with its damage.
        Ok(None)
    }

    /// Blends the layer over the areas of the composed screen copied before in this command stream. False if it touches
    /// none of them.
    fn compose_layer(&mut self, l: &Layer, areas: &[Area]) -> bool {
        let mut any = false;
        for &(x0, y0, x1, y1) in areas {
            let area = (x0, y0, x1.min(self.w), y1.min(self.h));
            for part in l.parts.iter().filter(|p| p.within(area).is_some()) {
                if !any { self.blend_onto(S_COMPOSED, self.stride, self.h, V_LAYER); }
                any |= self.blend_part((self.stride, self.h), room(self.w, self.h), part, area);
            }
        }
        any
    }
}

/// virgl RESOURCE_COPY_REGION: `w`x`h` pixels from (`sx`, `sy`) of `src` (`src_h` rows) to (`dx`, `dy`) of `dst` (`dst_h`
/// rows), in screen coordinates (row 0 at the top). Our textures are kept row 0 at the top (FLAG_Y_0_TOP), so the
/// GPU stores them upside down and its copy coordinates count rows from the bottom. Plus a no-op word, so every
/// command here is 14 words.
#[allow(clippy::too_many_arguments)]
fn copy_region(dst: u32, dst_h: u32, dx: u32, dy: u32, src: u32, src_h: u32, sx: u32, sy: u32, w: u32, h: u32) -> [u32; 14] {
    let (dy, sy) = (dst_h - dy - h, src_h - sy - h);
    [VIRGL_CCMD_RESOURCE_COPY_REGION | 13 << 16, dst, 0, dx, dy, 0, src, 0, sx, sy, 0, w, h, 1]
}

/// Why the device is set up.
#[derive(Clone, Copy, PartialEq)]
enum Why { First, Wake, Failed }

fn bring_up(g: &mut Gpu, notify0: u64, mul: u32, why: Why) -> Result<(), &'static str> {
    g.notify = notify0;
    let t0 = uptime_ms();
    g.gpu = false;
    g.blend = false;
    g.layered = false;
    g.setup(mul)?;
    let venus = g.probe_capsets();
    let shown = g.display_info();
    g.scanout()?;
    // GPU composition where the device has 3D; the scanouts then show the composed screen.
    let composed = match g.compose_setup() {
        Ok(ms) => { g.scanout_again()?; Some(ms) }
        // (A device that stopped answering is set up again without its 3D side.)
        Err(_) if g.broken => return Err("the device stopped answering"),
        Err(e) => { if g.virgl { Line::new().s("[warn] virtio-gpu: no GPU composition (").s(e).s("); the screen buffer is shown directly").say(); } None }
    };
    let mut info = g.displays();
    g.on = 0;
    for (i, d) in info.iter().enumerate() { if d.2 { g.on |= 1 << i; } g.modes[i] = (d.0, d.1); }
    for i in 0..16 { if g.on >> i & 1 != 0 { g.identify(i); } }
    g.pending = 0;
    if g.device != 0 { wr32(g.device + 4, rd32(g.device)); }
    let mirrors = g.mirror(&mut info);
    // After a wake: outputs that extended the desktop do so again, and dark ones stay dark.
    for i in 1..16u32 {
        if g.ext & (1 << i) != 0 { g.extend(i, g.ext_x[i as usize]); }
        if g.dark & (1 << i) != 0 { g.set_output(i, false, 0, 0); }
    }
    if !g.update(0, 0, g.stride, g.h) { return Err("first frame not accepted"); }
    // Which windows may float over the screen depends on what the device can do now.
    if !g.layered && why != Why::First { drv::layers_on(false); }
    drv::shown();
    g.offer_vulkan(venus);
    if g.broken { return Err("the device stopped answering"); }
    if mirrors > 0 {
        let mut l = Line::new();
        l.s("[ ok ] virtio-gpu: ").u(mirrors as u64 + 1).s(" scanouts; the desktop is mirrored on");
        for (i, d) in info.iter().enumerate().skip(1).take(mirrors as usize) {
            l.s(" scanout ").u(i as u64).s(" (").u(d.0 as u64).s("x").u(d.1 as u64).s(if d.2 { ", host display on)" } else { ", no host display)" });
        }
        l.say();
    }
    let mut l = Line::new();
    l.s("[ ok ] virtio-gpu: ");
    l.s(match why { Why::First => "", Why::Wake => "set up again after wake: ", Why::Failed => "set up again: " });
    if g.gpu { l.s("scanout 0 shows resource 2 (").u(g.w as u64).s("x").u(g.h as u64).s(" B8G8R8X8), composed by the GPU from resource 1, the kernel screen buffer"); }
    else { l.s("scanout 0 shows resource 1 (").u(g.w as u64).s("x").u(g.h as u64).s(" B8G8R8X8) backed by the kernel screen buffer"); }
    if let Some((w, h, on)) = shown { l.s("; host display 0 ").u(w as u64).s("x").u(h as u64).s(if on { " enabled" } else { " off" }); }
    l.s("; first frame in ").u(uptime_ms() - t0).s(" ms").say();
    if let Some(ms) = composed {
        let mut l = Line::new();
        l.s("[ ok ] virtio-gpu: GPU composition (virgl context 1): self-test of two layers passed, read back pixel for pixel");
        if g.blend { l.s("; GPU blending (shaders, premultiplied alpha) passed its self-test against the software blend"); }
        if g.layered { l.s("; GPU layers: a dragged window is blended over the screen"); }
        l.s("; set up in ").u(ms).s(" ms").say();
        Line::new().s("[ ok ] virtio-gpu: validated ").u(g.fence).s(" GPU completion fences").say();
    }
    if why == Why::First {
        // Monitors connected at start-up: devd decides them as it does monitors plugged in later (they are
        // mirrored until it answers).
        for (i, d) in info.iter().enumerate().skip(1) {
            let (w, h) = g.modes[i];
            if !d.2 || w == 0 || h == 0 { continue; }
            Line::new().s("[ ok ] virtio-gpu: a display was connected at start to scanout ").u(i as u64).s(" (").u(w as u64).s("x").u(h as u64).s("); asking what it shows").say();
            g.pending |= 1 << i;
            drv::display_changed(i as u32, true, w, h);
        }
    }
    Ok(())
}

/// `bring_up`; when the device's 3D side fails, once more without it. The reset takes back the memory the device was
/// given, so nothing of the failed attempt is used by both.
fn start(g: &mut Gpu, notify0: u64, mul: u32, why: Why) -> Result<(), &'static str> {
    match bring_up(g, notify0, mul, why) {
        Err(e) if g.virgl && !g.flat => {
            g.flat = true;
            Line::new().s("[warn] virtio-gpu: ").s(e).s("; the device is reset and goes on without its 3D side").say();
            bring_up(g, notify0, mul, why)
        }
        r => r,
    }
}

fn main() -> i32 {
    let Some(dev) = drv::dev() else { return fail("started without a device grant") };
    if (dev.vendor, dev.device) != (0x1AF4, 0x1050) { return fail("granted device is not a virtio GPU"); }
    // Memory decoding and bus mastering; INTx off (polled).
    drv::cfg_write(0x04, (drv::cfg_read(0x04) & 0xFFFF) | 0x2 | 0x4 | 0x400);
    let mut bars = [None; 6];
    let Some((common, notify, mul, device, window)) = find(&mut bars) else { return fail("no virtio 1.0 PCI capabilities") };
    let Some((qva, qphys)) = drv::dma(3) else { return fail("no DMA memory for the queue") };
    let Some((rva, rphys)) = drv::dma(REQ_PAGES + 1) else { return fail("no DMA memory for commands") };
    let Some((screen, w, h, stride)) = drv::screen_strided() else { return fail("no screen buffer (the firmware framebuffer is in use)") };
    let mut nbars = 0;
    for b in bars.iter() { if b.is_some() { nbars += 1; } }
    Line::new().s("[ ok ] virtio-gpu: pid ").u(pid()).s(", device bus ").u(dev.bus as u64).s(" slot ").u(dev.dev as u64).s(" fn ").u(dev.func as u64)
        .s(", virtio 1.0 capabilities in ").u(nbars).s(" BAR(s), control queue polled, cpu").u(cpu()).say();
    let mut g = Gpu { common, notify, desc: qva, avail: qva + 4096, used: qva + 8192, qphys, size: QSIZE, next: 0, out: queue::Out::default(), back: None,
        req: rva, req_phys: rphys, resp: rva + REQ, resp_phys: rphys + REQ, fence: 0, screen, w, h, stride, device, mirrors: 0,
        on: 0, pending: 0, modes: [(0, 0); 16], ext: 0, ext_x: [0; 16], dark: 0,
        virgl: false, edid: false, blobs: false, vk: vulkan::Vulkan::new(window), gpu: false, test: drv::dma(9).unwrap_or((0, 0)), composed: 0, cs: 0, blend: false,
        glass: drv::dma(4).unwrap_or((0, 0)), layer: (0, 0), layered: false, layer_pix: 0, layer_blends: 0,
        irq: false, broken: false, flat: false, mute: false, waited: (0, 0, 0) };
    let clock = (uptime_ms(), tsc());
    if let Err(e) = start(&mut g, notify, mul, Why::First) { return fail(e); }
    g.waited = (0, 0, 0);
    let (mut updates, mut pixels) = (0u64, 0u64);
    let (mut frames, mut busy, mut longest) = (0u64, 0u64, 0u64);
    let mut reported = false;
    let mut next_look = 0u64;
    loop {
        // Display hot plug, four times a second (the control queue is polled; so is the event register).
        if uptime_ms() >= next_look {
            next_look = uptime_ms() + LOOK_MS;
            g.hot_plug();
            g.answers();
        }
        // Rectangle by rectangle: a frame that changed a corner and the clock sends two small updates.
        let mut areas = [(0, 0, 0, 0); AREAS];
        let mut n = 0;
        let mut again = false;
        while n < AREAS && !again {
            match drv::damage_next() {
                Damage::Nothing => break,
                Damage::Reset => again = true,
                Damage::Drill => { g.mute = true; Line::new().s("[ ok ] virtio-gpu: drill: the device will not hear of the next command").say(); }
                Damage::Rect(x0, y0, x1, y1) => { areas[n] = (x0, y0, x1, y1); n += 1; }
            }
        }
        if !again && !g.broken {
            // What workers ask, and what the device has answered them.
            g.answered();
            let more = g.workers();
            // The kernel wakes the driver after each frame, and so do workers; otherwise it sleeps until the next look at the displays.
            if n == 0 && !g.broken { if !more { g.rest(next_look.saturating_sub(uptime_ms()).max(1)); } continue; }
            let t0 = tsc();
            if !g.broken && g.frame(&mut areas[..n]) {
                let t = tsc().wrapping_sub(t0);
                frames += 1; busy += t; longest = longest.max(t);
                updates += n as u64;
                for a in &areas[..n] { pixels += (a.2.saturating_sub(a.0) as u64) * (a.3.saturating_sub(a.1) as u64); }
                if updates >= 200 && !reported {
                    reported = true;
                    // Cycles in a microsecond, from the two clocks since the start.
                    let us = |cycles: u64| cycles / (tsc().wrapping_sub(clock.1) / ((uptime_ms() - clock.0).max(1) * 1000)).max(1);
                    let mut l = Line::new();
                    l.s("[ ok ] virtio-gpu: ").u(updates).s(" screen updates sent (").u(pixels / 1000).s(" kpixels)");
                    if g.gpu { l.s("; ").u(g.composed).s(" composed by the GPU"); }
                    l.s("; ").u(frames).s(" frame(s), ").u(us(busy / frames)).s(" us each, longest ").u(us(longest)).s(" us");
                    if g.waited.1 > 0 { l.s("; ").u(g.waited.1).s(" wait(s) for the GPU, ").u(us(g.waited.0 / g.waited.1)).s(" us each, longest ").u(us(g.waited.2)).s(" us"); }
                    l.say();
                }
                continue;
            }
            // Without the 3D side there is nothing left to try: the kernel starts the driver anew.
            if !g.gpu { return fail("update not accepted (device stopped answering)"); }
        }
        // After wake from sleep, or because the device stopped answering: set up again. In the second case without 3D.
        if !again && g.virgl { g.flat = true; Line::new().s("[warn] virtio-gpu: the device is reset and goes on without its 3D side").say(); }
        else if !again { return fail("the device stopped answering"); }
        if let Err(e) = start(&mut g, notify, mul, if again { Why::Wake } else { Why::Failed }) { return fail(e); }
    }
}
