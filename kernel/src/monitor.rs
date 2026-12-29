//! What the screens say about themselves (EDID): their name, their real size, and how often they show a picture. The block comes from the
//! firmware, which read it before it handed the screen over; from the display driver, for each of its outputs; or, with the
//! simple display adapter of a virtual machine, from that adapter's registers. `aurora_gfx::edid` reads it and believes only what can be.
use crate::drivers::pci;
use alloc::format;
use alloc::string::String;
use aurora_gfx::edid::{Monitor, BLOCK};
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

const OUTPUTS: usize = 16;
const WORDS: usize = BLOCK / 8;
/// The blocks as they came, all zero where there is none. No lock: half of one block and half of another has a wrong sum.
static RAW: [[AtomicU64; WORDS]; OUTPUTS] = [const { [const { AtomicU64::new(0) }; WORDS] }; OUTPUTS];
/// The primary output's is another one than when the desktop was last told; it is coming in, and is another one.
static NEWS: AtomicBool = AtomicBool::new(false);
static OTHER: AtomicBool = AtomicBool::new(false);

/// Eight bytes of an output's block, from the display driver (`screen` op 11). The last ones complete it.
pub fn word(output: usize, at: usize, v: u64) -> bool {
    let Some(w) = RAW.get(output).and_then(|o| o.get(at)) else { return false };
    let other = w.swap(v, Relaxed) != v;
    if output == 0 {
        if other { OTHER.store(true, Relaxed); }
        if at == WORDS - 1 && OTHER.swap(false, Relaxed) { NEWS.store(true, Relaxed); }
    }
    true
}
fn whole(output: usize, b: &[u8]) {
    for (i, w) in b.chunks_exact(8).take(WORDS).enumerate() { word(output, i, w.iter().rev().fold(0, |n, v| n << 8 | *v as u64)); }
}
/// No monitor is on this output any more.
pub fn gone(output: usize) { for i in 0..WORDS { word(output, i, 0); } }

pub fn of(output: usize) -> Option<Monitor> {
    let mut b = [0u8; BLOCK];
    for (w, to) in RAW.get(output)?.iter().zip(b.chunks_exact_mut(8)) { to.copy_from_slice(&w.load(Relaxed).to_le_bytes()); }
    Monitor::read(&b)
}
/// The primary output's picture in millimetres, for the desktop.
pub fn size() -> Option<(u16, u16)> { of(0).and_then(|m| m.size()) }
/// Another monitor on the primary output, or the first one: true once.
pub fn news() -> bool { NEWS.swap(false, Relaxed) }

/// For a person who asks: ", <name>, 27.0 inches, 3840x2160 at 60 Hz"; empty if the monitor says nothing.
pub fn said(output: usize) -> String {
    let Some(m) = of(output) else { return String::new() };
    let name = if m.name().is_empty() { m.maker() } else { m.name() };
    format!(", {}{}", name, facts(&m))
}
/// The same without its name, for the log.
fn facts(m: &Monitor) -> String {
    let inches = m.inches().map_or(String::from(if m.is_window() { ", a window on another computer" } else { ", size not said" }), |i| format!(", {}.{} inches", i / 10, i % 10));
    let rate = if m.mhz == 0 { String::new() } else { format!(" at {} Hz", (m.mhz + 500) / 1000) };
    if m.px.0 == 0 { inches } else { format!("{}, made for {}x{}{}", inches, m.px.0, m.px.1, rate) }
}
/// A line for the log about the primary output's monitor, and the pace of the desktop after it.
pub fn adopt(w: usize, h: usize) -> String {
    let m = of(0);
    crate::video::pace::follow(m.filter(|m| !m.is_window() && (m.px.0 as usize, m.px.1 as usize) == (w, h)).map_or(0, |m| m.mhz));
    match m {
        Some(m) => format!("[ ok ] display: the screen says what it is (EDID){}; a frame every {} us at most", facts(&m), crate::video::pace::PERIOD_US.load(Relaxed)),
        None => String::from("[info] display: the screen does not say what it is (no EDID)"),
    }
}

/// EFI_EDID_ACTIVE_PROTOCOL and EFI_EDID_DISCOVERED_PROTOCOL: a length, and where the block is.
macro_rules! edid_protocol { ($name:ident, $guid:tt) => {
    #[repr(C)]
    #[uefi::proto::unsafe_protocol($guid)]
    struct $name { size: u32, block: *const u8 }
} }
edid_protocol!(Active, "bd8c1056-9f36-44ec-92a8-a6337f817986");
edid_protocol!(Discovered, "1c0c34f6-d380-41fa-a049-8ad06c1a66aa");

/// Before the firmware is left: the EDID of the screen that this framebuffer is on.
pub fn from_firmware(screen: uefi::Handle) {
    use uefi::boot::{self, OpenProtocolAttributes, OpenProtocolParams};
    use uefi::proto::ProtocolPointer;
    /// The block at a handle, or at the only one that has any: a firmware that shows one picture on every screen has a handle of
    /// its own for that, which has no EDID.
    fn read<P: ProtocolPointer>(screen: uefi::Handle, block: fn(&P) -> (u32, *const u8)) -> bool {
        let get = |handle| {
            let how = OpenProtocolParams { handle, agent: boot::image_handle(), controller: None };
            // SAFETY: only looked at, and closed again before anything else runs.
            let p = unsafe { boot::open_protocol::<P>(how, OpenProtocolAttributes::GetProtocol) }.ok()?;
            let (size, at) = p.get().map(block)?;
            if (size as usize) < BLOCK || at.is_null() { return None; }
            let mut b = [0u8; BLOCK];
            // SAFETY: the firmware says that so many bytes are there.
            unsafe { core::ptr::copy_nonoverlapping(at, b.as_mut_ptr(), BLOCK) };
            Monitor::read(&b).map(|_| b)
        };
        let got = get(screen).or_else(|| boot::locate_handle_buffer(boot::SearchType::from_proto::<P>()).ok().filter(|h| h.len() == 1).and_then(|h| get(h[0])));
        if let Some(b) = got { whole(0, &b); }
        got.is_some()
    }
    let _ = read::<Active>(screen, |p| (p.size, p.block)) || read::<Discovered>(screen, |p| (p.size, p.block));
}

/// The simple display adapter of QEMU and Bochs keeps the block at the start of its register window. Only read.
pub fn from_adapter(devs: &[pci::Dev]) {
    if of(0).is_some() { return; }
    for d in devs.iter().filter(|d| (d.vendor, d.device) == (0x1234, 0x1111)) {
        let at = d.bar(2);
        if at == 0 || d.read(0x18) & 1 != 0 || d.read(0x04) & 2 == 0 { continue; }
        crate::paging::map_mmio(at, 4096);
        let mut b = [0u8; BLOCK];
        // SAFETY: the adapter's register window, mapped just now; reading it changes nothing.
        for (i, v) in b.iter_mut().enumerate() { *v = unsafe { core::ptr::read_volatile((at + i as u64) as *const u8) }; }
        if Monitor::read(&b).is_some() { whole(0, &b); return; }
    }
}
