//! Automatic confirmation of trial updates (A/B boot selector).
//!
//! The selector starts a new, signed slot once as a trial and hands it a fresh 32-byte secret in the image's
//! load options ("aurora-trial-v1 " and 64 hex digits). Only this kernel sees it: it is read and wiped before
//! boot services end, and user programs never get firmware memory. When the trial has run healthily (the
//! desktop up, the root volume mounted, initd's core daemons running, for `HEALTHY_MS` after the first frame),
//! the kernel writes SHA-256("aurora-trial-health-v1" || secret) to the boot partition. At the next start the
//! selector, which kept the secret in a variable only boot services can read, confirms the slot when the proof
//! matches; otherwise it falls back to asking for the C key. The TPM floor moves only to the generation of a
//! signed image that the selector itself tried, so rollback protection is unchanged.

use core::sync::atomic::{AtomicU8, Ordering};
use crate::klock::Mutex;
use aurora_crypto::update::{BootInfo, Slot};

const PREFIX: &[u8] = b"aurora-trial-v1 ";
/// Healthy running time after the first frame before the proof is written (also in `take_nonce`'s line).
pub const HEALTHY_MS: u64 = 30_000;
/// Daemons initd must have running for the trial to count as healthy.
const CORE: &[&str] = &["logd", "powerd", "devd"];

static NONCE: Mutex<Option<[u8; 32]>> = Mutex::new(None);
/// 0: not a trial or done, 1: waiting to prove health, 2: proof written.
static STATE: AtomicU8 = AtomicU8::new(0);

/// Reads (and wipes) the selector's secret from this image's load options. Boot services must still run.
pub fn take_nonce(loaded: &uefi::proto::loaded_image::LoadedImage) {
    let Some(opt) = loaded.load_options_as_bytes() else { return };
    if !opt.starts_with(PREFIX) { return; }
    if opt.len() != PREFIX.len() + 64 {
        crate::serial::write_line("[warn] update: trial boot, but the selector's secret is malformed; confirm with C at the next start");
        return;
    }
    let hex = |b: u8| match b { b'0'..=b'9' => Some(b - b'0'), b'a'..=b'f' => Some(b - b'a' + 10), _ => None };
    let mut n = [0u8; 32];
    let ok = (0..32).all(|i| match (hex(opt[PREFIX.len() + 2 * i]), hex(opt[PREFIX.len() + 2 * i + 1])) {
        (Some(h), Some(l)) => { n[i] = h << 4 | l; true }
        _ => false,
    });
    // The buffer is the selector's; wipe the secret in place so no later copy of firmware memory holds it.
    // SAFETY: the load options are writable boot-services memory of `opt.len()` bytes that nothing else reads, and
    // `opt` is not used for its contents after this.
    unsafe { core::ptr::write_bytes(opt.as_ptr() as *mut u8, 0, opt.len()); }
    if !ok { return; }
    *NONCE.lock() = Some(n);
    n.fill(0);
    STATE.store(1, Ordering::Relaxed);
    // No heap yet: a fixed line.
    crate::serial::write_line("[info] update: trial boot of a new system version; it proves its health after 30 s of healthy running");
}

/// True while this boot is a trial that has not yet proved its health.
pub fn pending() -> bool { STATE.load(Ordering::Relaxed) == 1 }

/// What the selector said of its slots ([`BootInfo`]), if it started this system.
static INFO: Mutex<Option<BootInfo>> = Mutex::new(None);

/// Reads what the selector left for the system it starts: a variable that boot services alone can write, and that is gone
/// when the machine is switched off. Boot services must still run.
pub fn read_info() {
    use uefi::runtime::{get_variable, VariableAttributes, VariableVendor};
    let vendor = VariableVendor(uefi::guid!("b8792d84-9621-4419-8034-d3655b067e9c"));
    let mut b = [0u8; BootInfo::LEN];
    let Ok((v, how)) = get_variable(uefi::cstr16!("AuroraBootInfo1"), &vendor, &mut b) else { return };
    if how != VariableAttributes::BOOTSERVICE_ACCESS { return; }
    let info = BootInfo::read(v);
    // No heap yet: fixed lines.
    crate::serial::write_line(match &info {
        Some(i) if i.slot == Slot::A => "[ ok ] update: started by the boot selector from slot A",
        Some(_) => "[ ok ] update: started by the boot selector from slot B",
        None => "[warn] update: what the boot selector said cannot be read; this system cannot be renewed from here",
    });
    *INFO.lock() = info;
}

pub fn info() -> Option<BootInfo> { *INFO.lock() }

/// From the kernel loop: writes the health proof once the trial has run healthily. Returns a log line when it
/// acts (never the secret or the proof).
pub fn check(fs: &mut vfs::Vfs<crate::Disk>, now_ms: u64, first_frame_ms: u64) -> Option<alloc::string::String> {
    if !pending() || first_frame_ms == 0 || now_ms < first_frame_ms + HEALTHY_MS { return None; }
    // Reaching the first frame means the root volume is mounted (the desktop reads its settings from it).
    if CORE.iter().any(|d| crate::proc::init_child(d).is_none()) { return None; }
    let proof = {
        let mut g = NONCE.lock();
        let n = g.take()?;
        aurora_crypto::sha256(&[b"aurora-trial-health-v1", &n])
    };
    Some(match fs.write_boot_health(&proof) {
        Ok(m) => {
            STATE.store(2, Ordering::Relaxed);
            alloc::format!("[ ok ] update: trial boot healthy for {} s after the first frame (root mounted, {} running); health proof written to /media/{}: the boot selector confirms this update at the next start", HEALTHY_MS / 1000, CORE.join(", "), m)
        }
        Err(e) => {
            STATE.store(0, Ordering::Relaxed);
            alloc::format!("[warn] update: trial boot healthy, but the health proof could not be written to the boot partition ({:?}); confirm with C at the next start", e)
        }
    })
}

/// Set once the boot selector's update history has been read this boot.
static HISTORY_READ: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// From the kernel loop, once the first frame is up (the boot partition is mounted by then): logs where the
/// selector's update history is and its newest line, the last decision about this system's version.
pub fn history(fs: &mut vfs::Vfs<crate::Disk>, first_frame_ms: u64) -> Option<alloc::string::String> {
    if first_frame_ms == 0 || HISTORY_READ.swap(true, Ordering::Relaxed) { return None; }
    let (m, text) = fs.boot_history().ok()?;
    let text = core::str::from_utf8(&text).ok()?;
    let lines: alloc::vec::Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    let last = lines.last()?;
    // Status text the selector wrote; keep the log line printable and short.
    let last: alloc::string::String = last.chars().filter(|c| !c.is_control()).take(160).collect();
    Some(alloc::format!("[info] update: {} system update events in /media/{}/aurora/slots/history; latest: {}", lines.len(), m, last))
}
