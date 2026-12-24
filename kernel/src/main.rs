//! AuroraOS kernel entry. Boots via UEFI, takes ownership of the machine
//! (exits boot services), installs its own GDT/IDT, drives the PIC, PIT,
//! PS/2 input decoding (the i8042 is served from ring 3), CMOS clock, ATA disk (AuraFS) and COM1, and runs
//! the Aurora desktop with its window manager and Aura Shell.
#![deny(clippy::undocumented_unsafe_blocks)] // every unsafe block says why it is sound (KERNEL-INVARIANTS section 2)
#![no_std]
#![no_main]
#![feature(abi_x86_interrupt)]

extern crate alloc;

mod arch;
mod trial;
mod ubay;
mod usensor;
mod ata;
mod drivers;
mod heap;
mod klock;
mod watchdog;
mod faultinj;
mod devlife;
mod udesk;
mod surface;
mod hw;
mod paging;
mod proc;
mod shm;
mod chan;
mod entropy;
mod iosched;
mod fslock;
mod swap;
mod keyboard;
mod mouse;
mod rtc;
mod serial;
mod smp;
mod power;
mod video;
mod player;
mod udrv;
mod ublk;
mod usnd;
mod uusb;
mod ups2;
mod uchr;
mod uirq;
mod ufs;
mod pwrport;
mod pwrprov;
mod acpisvc;
mod speechport;
mod printport;
mod intel_media;
mod telemetry;
mod hotplug;
mod measure;
mod acpi_events;
mod iommu;
mod runtime_pm;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use aurafs::{AuraFs, BlockDevice, Cred};
use aurora_gfx::{Event, Fonts, Redraw};
use aurora_gfx::compositor::Side;
use aush::{Host, MemInfo, Session};
use proc::sysabi;
use aurora_gfx::provider::{Effect, Found, Item, Provider, Run};
use alloc::collections::VecDeque;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use uefi::boot::{self, AllocateType, MemoryType};
use uefi::mem::memory_map::MemoryMap;
use uefi::prelude::*;
use uefi::proto::console::gop::{GraphicsOutput, PixelFormat};

const HEAP_MIB: usize = 128;
/// Local time offset from the RTC's UTC in minutes: UTC+2 until configd, the authority for the system's
/// settings, applies its `timezone` (see `apply_setting`).
static TZ_MIN: core::sync::atomic::AtomicI64 = core::sync::atomic::AtomicI64::new(120);
pub fn tz_offset_min() -> i64 { TZ_MIN.load(Ordering::Relaxed) }
fn tz_text(m: i64) -> String {
    match m { 0 => String::from("UTC"), m if m % 60 == 0 => format!("UTC{:+}", m / 60), m => format!("UTC{}{}:{:02}", if m < 0 { '-' } else { '+' }, m.abs() / 60, m.abs() % 60) }
}
/// The host name, as configd last applied it.
static HOSTNAME: crate::klock::Mutex<String> = crate::klock::Mutex::new(String::new());
fn hostname() -> String { let h = HOSTNAME.lock().clone(); if h.is_empty() { String::from("aurora") } else { h } }
/// The settings configd keeps for the system (`hostname`, `locale`, `timezone`).
const SETTINGS: [&str; 3] = ["hostname", "locale", "timezone"];

const VERSION: &str = "AuroraOS 0.9.0 \"Lumen\"";

/// The desktop's typefaces (for a desktop drawn in the kernel).
pub(crate) fn fonts() -> Fonts { Fonts::new(FONT_REGULAR, FONT_SEMIBOLD, FONT_MONO) }
static FONT_REGULAR: &[u8] = include_bytes!("../../assets/fonts/Inter-Regular-sub.ttf");
static FONT_SEMIBOLD: &[u8] = include_bytes!("../../assets/fonts/Inter-SemiBold-sub.ttf");
static FONT_MONO: &[u8] = include_bytes!("../../assets/fonts/JetBrainsMono-Regular-sub.ttf");

/// Ed25519 public key of the build key that signed the programs below
/// (made by `tools/sign`, see scripts/run.sh).
static SIGNING_PUB: &[u8; 32] = include_bytes!("../../target/keys/signing.pub");

/// Starts a signed program image or a signed app package for a user (the shell's `run` and `spawn` by path).
fn start_image(name: &str, image: &[u8], uid: u32, user: &str) -> Result<u32, String> { start_image_as(name, image, uid, user, false) }

/// `start_image`; with `held` the process waits for `proc::release` before its first instruction.
/// The installed revocation list (`/etc/aura/revocation`): read at boot, replaced by `trust revoke`.
static REVOKED: crate::klock::Mutex<Option<apppkg::Revocation>> = crate::klock::Mutex::new(None);

/// Checks a signed list and makes it the one in force; measured into PCR 9 so a verifier sees which list ran.
fn set_revocation(signed: &[u8]) -> Result<u64, String> {
    use aurora_crypto::sign::{verify_program, Check};
    let (Check::Valid, body) = verify_program(SIGNING_PUB, apppkg::REVOCATION_NAME, signed) else { return Err(String::from("revocation list signature invalid")); };
    let r = apppkg::Revocation::parse(body).map_err(String::from)?;
    let g = r.generation;
    if let Some(old) = REVOKED.lock().as_ref() { if old.generation >= g { return Err(format!("generation {} is not newer than {}", g, old.generation)); } }
    measure::measure(measure::PCR_BOOT, signed, &format!("revocation list generation {}", g));
    *REVOKED.lock() = Some(r);
    Ok(g)
}

/// Why an image may not run, if it is on the revocation list.
fn revoked(name: &str, image: &[u8]) -> Result<(), String> {
    let guard = REVOKED.lock();
    let Some(r) = guard.as_ref() else { return Ok(()) };
    if let Some(note) = r.image(&aurora_crypto::sha256(&[image])) {
        serial::write_line(&format!("[deny] exec {}: revoked ({})", name, note));
        return Err(format!("{}: this program is revoked ({}); refused", name, if note.is_empty() { "no reason given" } else { note }));
    }
    Ok(())
}

fn start_image_as(name: &str, image: &[u8], uid: u32, user: &str, held: bool) -> Result<u32, String> {
    measure::program(name, image);
    revoked(name, image)?;
    let start = |n: &str, elf: &[u8]| if held { proc::spawn_held(n, elf, uid, user) } else { proc::spawn(n, elf, uid, user) };
    if apppkg::is_package(image) {
        let pkg = apppkg::open(SIGNING_PUB, image).map_err(|e| {
            serial::write_line(&format!("[deny] exec {}: {}", name, e));
            format!("{}: {}; refused", name, e)
        })?;
        if let Some(why) = REVOKED.lock().as_ref().and_then(|r| r.refuses(&pkg)) {
            serial::write_line(&format!("[deny] exec {}: {}", name, why));
            return Err(format!("{}: {}; refused", name, why));
        }
        let sb = pkg.manifest.sandbox;
        // A sandboxed app is held until its limits are in place, so its first instruction already runs inside them.
        let pid = if sb != apppkg::Sandbox::None && !held { proc::spawn_held(&pkg.manifest.name, pkg.elf, uid, user)? } else { start(&pkg.manifest.name, pkg.elf)? };
        proc::set_declared(pid, pkg.manifest.perms.0);
        if sb != apppkg::Sandbox::None {
            use proc::sysabi as a;
            let allow = match sb {
                apppkg::Sandbox::Compute => a::PROFILE_COMPUTE,
                apppkg::Sandbox::Filter => a::PROFILE_FILTER,
                apppkg::Sandbox::Server => a::PROFILE_SERVER,
                _ => a::ALLOW_ALL & !(a::ALLOW_DRIVER | a::ALLOW_SERVICE | a::ALLOW_SIGNAL),
            };
            let home = if uid == 0 { String::from("/root") } else { format!("/home/{}", user) };
            proc::sandbox(pid, allow, sb.veil(&home, &pkg.manifest.name, pkg.manifest.perms));
            if !held { proc::release(pid); }
        }
        serial::write_line(&format!("proc: spawned app {} {} pid {} uid {} declares {} sandbox {} signed by {}", pkg.manifest.name, pkg.manifest.version_text(), pid, uid, pkg.manifest.perms.list(), sb.name(), pkg.signer()));
        return Ok(pid);
    }
    if name == "initd" {
        let pid = proc::init_pid();
        return Err(if pid != 0 { format!("initd is started by the kernel at boot and is running as pid {}", pid) }
            else { String::from("initd is started by the kernel at boot; it is not running (see `services`)") });
    }
    // A port daemon is the sole authority for its domain: one copy, started by initd, never by hand.
    if proc::INIT_PORTS.contains(&name) {
        serial::write_line(&format!("[deny] run {}: only initd starts it", name));
        return Err(format!("{} is the sole authority for its domain: only initd starts it (its {} unit; see `services`)", name, name));
    }
    let pid = start(name, verified(name, image)?)?;
    serial::write_line(&format!("proc: spawned {} pid {} uid {}", name, pid, uid));
    Ok(pid)
}

/// Checks a program's signature and returns the ELF inside it. Unsigned or
/// altered programs never reach the loader.
fn verified<'a>(name: &str, image: &'a [u8]) -> Result<&'a [u8], String> {
    use aurora_crypto::sign::{verify_program, Check};
    match verify_program(SIGNING_PUB, name, image) {
        (Check::Valid, body) => { revoked(name, image)?; Ok(body) }
        (Check::Invalid, _) => { serial::write_line(&format!("[deny] exec {}: signature invalid (altered or renamed)", name)); Err(format!("{}: signature invalid (program altered or renamed); refused", name)) }
        (Check::Unsigned, _) => { serial::write_line(&format!("[deny] exec {}: unsigned", name)); Err(format!("{}: not signed by the AuroraOS build key; refused", name)) }
    }
}

/// Sample packages (signed with the build key) in the system catalog,
/// `/System/Library/Packages`. They are offered, not installed: `pkg install appdemo`
/// or the Software app installs them as bundles.
static SAMPLE_APP: &[u8] = include_bytes!("../../target/signed/appdemo.aap");
static SAMPLE_TOOL: &[u8] = include_bytes!("../../target/signed/hello-tool.aap");
static SAMPLE_SANDBOX: &[u8] = include_bytes!("../../target/signed/sandboxapp.aap");
static SAMPLE_HWCHECK: &[u8] = include_bytes!("../../target/signed/hwcheck.aap");
static SAMPLE_NETTEST: &[u8] = include_bytes!("../../target/signed/nettest.aap");
static SAMPLE_TLSGET: &[u8] = include_bytes!("../../target/signed/tlsget.aap");
/// Test builds: a package that declares files.write (the perfbase binary), for the hot-swap suite's writer.
#[cfg(feature = "test-serial")]
static SAMPLE_IOWRITER: &[u8] = include_bytes!("../../target/signed/iowriter.aap");
/// appdemo 1.1.0, outside the catalogs: the app-permissions suite installs it from the file to have an update
/// that Software can roll back.
#[cfg(feature = "test-serial")]
static SAMPLE_APPDEMO_NEXT: &[u8] = include_bytes!("../../target/signed/appdemo-next.aap");
/// Test builds trust the test certificate authority (scripts/testdata/tls), whose key is gone, for the TLS checks.
#[cfg(feature = "test-serial")]
static TEST_CA: &[u8] = include_bytes!("../../scripts/testdata/tls/test-ca.der");

static SHELL_PID: AtomicU32 = AtomicU32::new(0);
/// Sessions kept running in the background (fast user switching): (uid, user, shell pid), for `sessions`.
static PARKED: crate::klock::Mutex<Vec<(u32, String, u32)>> = crate::klock::Mutex::new(Vec::new());

/// Hands the scheduler the accounts whose sessions are now parked (their programs get a smaller CPU share).
fn sync_parked() {
    let uids: Vec<u32> = PARKED.lock().iter().map(|p| p.0).collect();
    proc::set_parked(&uids);
    if !uids.is_empty() { serial::write_line(&format!("session: {} session(s) in the background run at 1/{} of their CPU share", uids.len(), proc::PARKED_SHARE_DIV)); }
}
/// Background sessions the admin asked to end; the desktop loop drops their desktops.
static END_SESSIONS: crate::klock::Mutex<Vec<u32>> = crate::klock::Mutex::new(Vec::new());
/// Most sessions signed in at once, the one at the screen included.
const MAX_SESSIONS: usize = 4;
/// Heap that must be free to keep a session in the background (a new desktop takes up to 15 MiB of it).
const SESSION_HEAP_RESERVE: usize = 40 << 20;
static SHELL_RESTARTS: AtomicU32 = AtomicU32::new(0);
static SHELL_GAVE_UP: AtomicBool = AtomicBool::new(false);
static APP_DENIALS: AtomicU32 = AtomicU32::new(0);
/// A crash-looping shell is restarted at most this often, then left stopped.
const SHELL_RESTART_LIMIT: usize = 5;
const SHELL_RESTART_WINDOW_MS: u64 = 60_000;
static INIT_RESTARTS: AtomicU32 = AtomicU32::new(0);
static INIT_GAVE_UP: AtomicBool = AtomicBool::new(false);
/// The service manager is restarted (with its services) at most this often, then left stopped.
const INIT_RESTART_LIMIT: usize = 3;
const INIT_RESTART_WINDOW_MS: u64 = 60_000;
/// Set by `services reload`: the next end of initd is expected, not a failure.
static INIT_RELOAD: AtomicBool = AtomicBool::new(false);
/// Power off (1) or restart (2) waiting for initd to stop its units, and since when (ticks).
static SHUTDOWN: core::sync::atomic::AtomicU8 = core::sync::atomic::AtomicU8::new(0);
static SHUTDOWN_AT: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
/// How long power off waits for the services to stop.
const SHUTDOWN_GRACE_MS: u64 = 5_000;
/// Lines for /var/log/services.log, each with the local time it was logged. logd owns the file where initd
/// runs: the main loop hands it these lines (`relay_service_log`), and writes the file itself only in images
/// without initd and, at power off, for the lines logd was no longer there to take.
static SVC_LOG: crate::klock::Mutex<Vec<String>> = crate::klock::Mutex::new(Vec::new());
/// How much of the first queued line logd already has (a line goes to it in several messages).
static SVC_RELAYED: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);
const SVC_LOG_PATH: &str = "/var/log/services.log";
const SVC_LOG_OLD: &str = "/var/log/services.log.1";
/// initd's logd. The service account has no person behind it; logd may use the services log (and nothing
/// else) with an administrator's rights, as initd may read its unit folder.
fn logd_caller(req: &proc::CallReq) -> bool { req.uid == proc::SERVICE_UID && proc::init_service("logd") == Some(req.pid) }
/// devd's display choices (`display <n> extend|left|mirror|dark`), kept across restarts.
const DEVD_DISPLAYS: &str = "/etc/aura/displays";
/// The files an initd service may use as its own, with an administrator's rights: logd the services log,
/// devd its display choices. Empty for any other caller.
fn own_files(req: &proc::CallReq) -> &'static [&'static str] {
    if logd_caller(req) { &[SVC_LOG_PATH, SVC_LOG_OLD] }
    else if req.uid == proc::SERVICE_UID && proc::init_service("devd") == Some(req.pid) { &[DEVD_DISPLAYS] }
    else { &[] }
}
/// The log is moved to services.log.1 beyond this size.
const SVC_LOG_MAX: u64 = 64 * 1024;

/// A service manager line: kernel log, and the services log file.
macro_rules! svclog {
    ($($t:tt)*) => {{
        let line = alloc::format!($($t)*);
        klog!("{}", line);
        let stamped = alloc::format!("{} {}", rtc::read().with_offset(tz_offset_min()).iso(), line);
        let mut l = SVC_LOG.lock();
        // Bounded while nothing takes the lines (COM1 keeps everything).
        if l.len() >= 1024 { l.drain(..256); SVC_RELAYED.store(0, Ordering::Relaxed); }
        l.push(stamped);
    }};
}


/// Signed ring-3 drivers built into the kernel image: they serve the disk the driver store and /bin live on, so
/// they cannot come from there. Never installed into /bin; only the kernel starts them, for their device.
static BOOT_DRIVERS: [(&str, &[u8], (u8, u8), &str); 12] = [
    ("ahci", include_bytes!("../../target/signed/ahci"), (0x01, 0x06), "AHCI SATA controller"),
    ("nvme", include_bytes!("../../target/signed/nvme"), (0x01, 0x08), "NVMe controller"),
    ("megasas", include_bytes!("../../target/signed/megasas"), (0x01, 0x04), "LSI MegaRAID SAS controller"),
    ("hda", include_bytes!("../../target/signed/hda"), (0x04, 0x03), "HD Audio controller"),
    ("ipmi", include_bytes!("../../target/signed/ipmi"), (0x0C, 0x07), "IPMI KCS system interface (BMC)"),
    ("xhci", include_bytes!("../../target/signed/xhci"), (0x0C, 0x03), "xHCI USB controller"),
    ("ehci", include_bytes!("../../target/signed/ehci"), (0x0C, 0x03), "EHCI USB 2.0 controller"),
    ("uhci", include_bytes!("../../target/signed/uhci"), (0x0C, 0x03), "UHCI USB 1.1 controller"),
    ("ps2", include_bytes!("../../target/signed/ps2"), (0x09, 0x00), "i8042 PS/2 keyboard and mouse controller"),
    ("lpt", include_bytes!("../../target/signed/lpt"), (0x07, 0x01), "parallel printer port (LPT1)"),
    ("uart", include_bytes!("../../target/signed/uart"), (0x07, 0x00), "16550 serial port (COM2)"),
    // Test images only, for QEMU's edu device: a hostile driver that tries to reach past its grant, then crashes.
    ("baddrv", include_bytes!("../../target/signed/baddrv"), (0xFF, 0xFF), "QEMU edu device (hostile-driver test)"),
];

/// The driver mark of a device left for the hostile test driver.
const HOSTILE_PENDING: &str = "test: hostile driver";

/// Test images only: starts `baddrv` for QEMU's edu test device (1234:11e8) if there is one (roadmap §7.2 and
/// §9.1; the `hostile-driver` suite). Production images never start it.
fn start_hostile(drivers: &mut udrv::Drivers, pci: &mut [drivers::pci::Dev], log: &mut dyn FnMut(String)) {
    if !TEST_SERIAL { return; }
    let mut class = None;
    for d in pci.iter_mut().filter(|d| (d.vendor, d.device) == (0x1234, 0x11e8)) { d.driver = HOSTILE_PENDING; class = Some((d.class, d.subclass)); }
    let Some(class) = class else { return };
    let Some((name, img, _, desc)) = BOOT_DRIVERS.iter().find(|d| d.0 == "baddrv") else { return };
    let elf = match verified(name, img) {
        Ok(elf) => elf,
        Err(e) => { log(format!("[FAIL] drivers: built-in {} refused: {}", name, e)); return; }
    };
    drivers.start_builtin(name, elf, class, desc, HOSTILE_PENDING, pci, log, |_| true);
}

/// Moves captured sound into the recording under way, and when its time is up writes the WAV file as the
/// person who asked for it.
fn recording_pump(con: &mut Console) {
    let Some(rec) = con.s.host.rec.as_mut() else { return };
    let max = rec.secs as usize * 192_000;
    let live = con.s.host.hw.hda.as_mut().is_some_and(|h| h.capture_take(&mut rec.data));
    let done = !live || rec.data.len() >= max || arch::idt::TICKS.load(Ordering::Relaxed) >= rec.until;
    if !done { return; }
    if let Some(h) = con.s.host.hw.hda.as_mut() { h.capture_stop(); }
    let Some(mut rec) = con.s.host.rec.take() else { return };
    rec.data.truncate(max);
    let n = rec.data.len() & !3;
    rec.data.truncate(n);
    let peak = rec.data.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]]).unsigned_abs()).max().unwrap_or(0);
    let mut wav = Vec::with_capacity(44 + n);
    wav.extend_from_slice(&usnd::wav_header(n as u32));
    wav.extend_from_slice(&rec.data);
    match con.s.fs.write_file(&rec.cred, &rec.path, &wav, false) {
        Ok(()) => serial::write_line(&format!("[ ok ] audio: recorded {} ms ({} bytes, peak {}) into {}{}", n as u64 * 1000 / 192_000, wav.len(), peak, rec.path,
            if live { "" } else { "; the capture stream stopped early" })),
        Err(e) => serial::write_line(&format!("[fail] audio: the recording could not be written to {}: {}", rec.path, e.as_str())),
    }
}

/// Starts the built-in ring-3 drivers for the legacy character devices that answer: the printer port and the
/// second serial port (the first is the kernel's log).
fn start_legacy(drivers: &mut udrv::Drivers, log: &mut dyn FnMut(String)) {
    for (name, bdf, present, label) in [("lpt", udrv::LPT_BDF, uchr::lpt_present as fn() -> bool, "printer port LPT1 at 0x378"),
                                        ("uart", udrv::COM2_BDF, uchr::com2_present as fn() -> bool, "serial port COM2 at 0x2f8")] {
        if !present() { log(format!("[ ok ] legacy: no {}", label)); continue; }
        let Some((_, img, _, desc)) = BOOT_DRIVERS.iter().find(|d| d.0 == name) else { continue };
        let elf = match verified(name, img) {
            Ok(elf) => elf,
            Err(e) => { log(format!("[FAIL] drivers: built-in {} refused: {}", name, e)); continue; }
        };
        let Some((_, ms)) = drivers.start_chr(bdf, name, elf, desc, log, uchr::ready) else { continue };
        if !uchr::ready(bdf) { log(format!("[fail] legacy: the {} driver did not report ready", name)); continue; }
        log(format!("[ ok ] legacy: {}, served by the ring-3 {} driver ({} ms)", label, name, ms));
    }
}

/// Starts the built-in ring-3 PS/2 driver for the i8042 (ports 0x60 and 0x64; IRQ1 and IRQ12 only wake it).
fn start_ps2(drivers: &mut udrv::Drivers, log: &mut dyn FnMut(String)) {
    let Some((name, img, _, _)) = BOOT_DRIVERS.iter().find(|d| d.0 == "ps2") else { return };
    let elf = match verified(name, img) {
        Ok(elf) => elf,
        Err(e) => { log(format!("[FAIL] drivers: built-in {} refused: {}", name, e)); return; }
    };
    let Some((_, ms)) = drivers.start_ps2(elf, log, ups2::ready) else { return };
    if !ups2::ready() { log(String::from("[fail] ps2: the driver did not report ready")); return; }
    let n = ups2::devices();
    log(format!("[ ok ] ps2: i8042 keyboard{} on IRQ1/IRQ12, served by the ring-3 ps2 driver ({} ms)", if n > 1 { " and mouse" } else { "" }, ms));
}

/// Starts the built-in ring-3 USB host drivers (xHCI, EHCI, then UHCI) for the controllers the hardware scan left for
/// them. Each enumerates its bus before it reports ready; its own log lines (one per device) follow in the log.
fn start_usb(drivers: &mut udrv::Drivers, hw: &mut hw::Hw, log: &mut dyn FnMut(String)) {
    for (name, pending, label, running) in [("xhci", udrv::USB_PENDING, "xHCI", "xhci (ring-3 driver)"), ("ehci", udrv::EHCI_PENDING, "EHCI", "ehci (ring-3 driver)"),
                                             ("uhci", udrv::UHCI_PENDING, "UHCI", "uhci (ring-3 driver)")] {
        let Some((_, img, class, desc)) = BOOT_DRIVERS.iter().find(|d| d.0 == name) else { continue };
        if !hw.pci.iter().any(|d| d.driver == pending) { continue; }
        let elf = match verified(name, img) {
            Ok(elf) => elf,
            Err(e) => { log(format!("[FAIL] drivers: built-in {} refused: {}", name, e)); continue; }
        };
        for (bdf, ms) in drivers.start_builtin(name, elf, *class, desc, pending, &mut hw.pci, log, uusb::ready) {
            if let Some(d) = hw.pci.iter_mut().find(|d| (d.bus, d.dev, d.func) == bdf) { d.driver = running; }
            if !uusb::ready(bdf) { log(format!("[fail] usb: the {} driver for {:02x}:{:02x}.{} did not report ready", name, bdf.0, bdf.1, bdf.2)); continue; }
            let n = hw.usb.iter().filter(|h| h.kind == name).count();
            let prefix = if name == "xhci" { String::from("usb") } else { format!("usb-{}{}-", &name[..1], n) };
            let h = uusb::Host::new(bdf, name, prefix);
            log(format!("[ ok ] usb: {} {:02x}:{:02x}.{}: {} device(s), served by the ring-3 {} driver ({} ms)", label, bdf.0, bdf.1, bdf.2, h.devices(), name, ms));
            hw.usb.push(h);
        }
    }
}

/// Starts the built-in ring-3 platform-management driver for the IPMI system interface the scan left for it,
/// and watches the BMC's power supplies and fans from then on.
fn start_bmc(drivers: &mut udrv::Drivers, hw: &mut hw::Hw, log: &mut dyn FnMut(String)) {
    let Some((name, img, class, desc)) = BOOT_DRIVERS.iter().find(|d| d.0 == "ipmi") else { return };
    if !hw.pci.iter().any(|d| d.driver == udrv::SENSOR_PENDING) { return; }
    let elf = match verified(name, img) {
        Ok(elf) => elf,
        Err(e) => { log(format!("[FAIL] drivers: built-in {} refused: {}", name, e)); return; }
    };
    for (bdf, ms) in drivers.start_builtin(name, elf, *class, desc, udrv::SENSOR_PENDING, &mut hw.pci, log, udrv::sensor_ready) {
        if !udrv::sensor_ready(bdf) { log(format!("[fail] bmc: the ipmi driver for {:02x}:{:02x}.{} did not report ready", bdf.0, bdf.1, bdf.2)); continue; }
        let b = usensor::Bmc::new(bdf);
        let psus = b.parts.iter().filter(|p| p.kind == sysabi::sensor::KIND_PSU).count();
        log(format!("[ ok ] bmc: {:02x}:{:02x}.{}: {} power supply bay(s), {} fan(s), served by the ring-3 ipmi driver ({} ms)", bdf.0, bdf.1, bdf.2, psus, b.parts.len() - psus, ms));
        if psus > 0 { log(b.redundancy(sysabi::sensor::KIND_PSU)); }
        if b.parts.len() > psus { log(b.redundancy(sysabi::sensor::KIND_FAN)); }
        hw.bmc = Some(b);
        break;
    }
}

/// Starts the built-in ring-3 HD Audio driver for the controller the hardware scan left for it.
fn start_sound(drivers: &mut udrv::Drivers, hw: &mut hw::Hw, log: &mut dyn FnMut(String)) {
    let Some((name, img, class, desc)) = BOOT_DRIVERS.iter().find(|d| d.0 == "hda") else { return };
    if !hw.pci.iter().any(|d| d.driver == udrv::SND_PENDING) { return; }
    let elf = match verified(name, img) {
        Ok(elf) => elf,
        Err(e) => { log(format!("[FAIL] drivers: built-in {} refused: {}", name, e)); return; }
    };
    for (bdf, ms) in drivers.start_builtin(name, elf, *class, desc, udrv::SND_PENDING, &mut hw.pci, log, |_| usnd::ready()) {
        let Some(mut h) = usnd::Hda::discover() else { log(format!("[fail] audio: the hda driver did not report ready")); continue };
        for l in h.log.drain(..) { log(format!("[ ok ] audio: {}", l)); }
        if h.ready() {
            log(format!("[ ok ] audio: 48 kHz 16-bit stereo output stream ready on {} (DMA ring {} KiB, position-buffer clock, ring-3 hda driver, {} ms)", h.pin_kind, hw::drivers_hda_kib(), ms));
        } else {
            log(String::from("[warn] audio: no usable output on the HD Audio controller"));
        }
        hw.hda = Some(h);
        if let Some(d) = hw.pci.iter().find(|d| (d.bus, d.dev, d.func) == bdf) { log(runtime_pm::track_hda(d)); }
    }
}

/// Starts the built-in storage driver for every controller of its class that the hardware scan left for ring 3
/// (at boot, or one hot-plugged drive), and names the disks it reports.
fn start_storage(drivers: &mut udrv::Drivers, pci: &mut [drivers::pci::Dev], log: &mut dyn FnMut(String)) -> Vec<ublk::UserBlock> {
    let mut out = Vec::new();
    for (name, img, class, desc) in BOOT_DRIVERS {
        if !pci.iter().any(|d| d.driver == udrv::BLK_PENDING && (d.class, d.subclass) == class) { continue; }
        let elf = match verified(name, img) {
            Ok(elf) => elf,
            Err(e) => { log(format!("[FAIL] drivers: built-in {} refused: {}", name, e)); continue; }
        };
        for mut d in drivers.start_block(name, elf, class, desc, pci, log) {
            if name == "megasas" {
                d.name = format!("sas{}", d.port());
                log(format!("[ ok ]   {}: {} {} MiB ({} B sectors, SAS target {}), served by the ring-3 megasas driver", d.name, d.model, d.mib(), d.sector, d.port()));
            } else if name == "nvme" {
                d.name = format!("nvme{}n1", NEXT_NVME.fetch_add(1, Ordering::Relaxed));
                log(format!("[ ok ] NVMe {}: {} fw {}, {} MiB ({} B LBAs), served by the ring-3 nvme driver", d.name, d.model, d.firmware, d.mib(), d.sector));
            } else {
                log(format!("[ ok ]   {}: {} {} MiB (served by the ring-3 {} driver)", d.name, d.model, d.mib(), name));
            }
            out.push(d);
        }
    }
    out
}

/// User-mode programs built from `userland/` (static PIE ELF64, signed), installed into /bin at boot.
static PROGRAMS: [(&str, &[u8]); 102] = [
    ("aush", include_bytes!("../../target/signed/aush")),
    ("hello", include_bytes!("../../target/signed/hello")),
    ("primes", include_bytes!("../../target/signed/primes")),
    ("ticker", include_bytes!("../../target/signed/ticker")),
    ("trace", include_bytes!("../../target/signed/trace")),
    ("spin", include_bytes!("../../target/signed/spin")),
    ("crash", include_bytes!("../../target/signed/crash")),
    ("sysprobe", include_bytes!("../../target/signed/sysprobe")),
    ("msgwait", include_bytes!("../../target/signed/msgwait")),
    ("msgsend", include_bytes!("../../target/signed/msgsend")),
    ("threads", include_bytes!("../../target/signed/threads")),
    ("memtest", include_bytes!("../../target/signed/memtest")),
    ("shmtest", include_bytes!("../../target/signed/shmtest")),
    ("shmkid", include_bytes!("../../target/signed/shmkid")),
    ("guard", include_bytes!("../../target/signed/guard")),
    ("hog", include_bytes!("../../target/signed/hog")),
    ("filemap", include_bytes!("../../target/signed/filemap")),
    ("stackbomb", include_bytes!("../../target/signed/stackbomb")),
    ("oomtest", include_bytes!("../../target/signed/oomtest")),
    ("hugetest", include_bytes!("../../target/signed/hugetest")),
    ("swaptest", include_bytes!("../../target/signed/swaptest")),
    ("hogrand", include_bytes!("../../target/signed/hogrand")),
    ("swapdisk", include_bytes!("../../target/signed/swapdisk")),
    ("spinhog", include_bytes!("../../target/signed/spinhog")),
    ("spintest", include_bytes!("../../target/signed/spintest")),
    ("synchog", include_bytes!("../../target/signed/synchog")),
    ("synctest", include_bytes!("../../target/signed/synctest")),
    ("chantest", include_bytes!("../../target/signed/chantest")),
    ("chankid", include_bytes!("../../target/signed/chankid")),
    ("socktest", include_bytes!("../../target/signed/socktest")),
    ("sockkid", include_bytes!("../../target/signed/sockkid")),
    ("ipctest", include_bytes!("../../target/signed/ipctest")),
    ("ipckid", include_bytes!("../../target/signed/ipckid")),
    ("svctest", include_bytes!("../../target/signed/svctest")),
    ("agentd", include_bytes!("../../target/signed/agentd")),
    ("agents", include_bytes!("../../target/signed/agents")),
    ("filtertest", include_bytes!("../../target/signed/filtertest")),
    ("filterkid", include_bytes!("../../target/signed/filterkid")),
    ("veiltest", include_bytes!("../../target/signed/veiltest")),
    ("veilkid", include_bytes!("../../target/signed/veilkid")),
    ("sysfuzz", include_bytes!("../../target/signed/sysfuzz")),
    ("sysfuzzkid", include_bytes!("../../target/signed/sysfuzzkid")),
    ("hardentest", include_bytes!("../../target/signed/hardentest")),
    ("smashkid", include_bytes!("../../target/signed/smashkid")),
    ("cfikid", include_bytes!("../../target/signed/cfikid")),
    ("relrokid", include_bytes!("../../target/signed/relrokid")),
    ("aslrkid", include_bytes!("../../target/signed/aslrkid")),
    ("elevtest", include_bytes!("../../target/signed/elevtest")),
    ("elevkid", include_bytes!("../../target/signed/elevkid")),
    ("elevfiltkid", include_bytes!("../../target/signed/elevfiltkid")),
    ("mediad", include_bytes!("../../target/signed/mediad")),
    ("desktopd", include_bytes!("../../target/signed/desktopd")),
    ("netd", include_bytes!("../../target/signed/netd")),
    ("fsd", include_bytes!("../../target/signed/fsd")),
    ("powerd", include_bytes!("../../target/signed/powerd")),
    ("acpid", include_bytes!("../../target/signed/acpid")),
    ("speechd", include_bytes!("../../target/signed/speechd")),
    ("printd", include_bytes!("../../target/signed/printd")),
    ("pwrtest", include_bytes!("../../target/signed/pwrtest")),
    ("pwrlate", include_bytes!("../../target/signed/pwrlate")),
    ("abiconf", include_bytes!("../../target/signed/abiconf")),
    ("abiold", include_bytes!("../../target/signed/abiold")),
    ("surfdemo", include_bytes!("../../target/signed/surfdemo")),
    ("sdkdemo", include_bytes!("../../target/signed/sdkdemo")),
    ("schedbench", include_bytes!("../../target/signed/schedbench")),
    ("perfbase", include_bytes!("../../target/signed/perfbase")),
    ("exitstorm", include_bytes!("../../target/signed/exitstorm")),
    ("escapekid", include_bytes!("../../target/signed/escapekid")),
    ("timetest", include_bytes!("../../target/signed/timetest")),
    ("timekid", include_bytes!("../../target/signed/timekid")),
    ("randtest", include_bytes!("../../target/signed/randtest")),
    ("iotest", include_bytes!("../../target/signed/iotest")),
    ("aiotest", include_bytes!("../../target/signed/aiotest")),
    ("locktest", include_bytes!("../../target/signed/locktest")),
    ("threadmem", include_bytes!("../../target/signed/threadmem")),
    ("blockhog", include_bytes!("../../target/signed/blockhog")),
    ("blocktest", include_bytes!("../../target/signed/blocktest")),
    ("readtest", include_bytes!("../../target/signed/readtest")),
    ("spawner", include_bytes!("../../target/signed/spawner")),
    ("burn", include_bytes!("../../target/signed/burn")),
    ("initd", include_bytes!("../../target/signed/initd")),
    ("echod", include_bytes!("../../target/signed/echod")),
    ("notifyd", include_bytes!("../../target/signed/notifyd")),
    ("logd", include_bytes!("../../target/signed/logd")),
    ("configd", include_bytes!("../../target/signed/configd")),
    ("devd", include_bytes!("../../target/signed/devd")),
    ("daemonc", include_bytes!("../../target/signed/daemonc")),
    ("echoc", include_bytes!("../../target/signed/echoc")),
    ("sigtest", include_bytes!("../../target/signed/sigtest")),
    ("sigkid", include_bytes!("../../target/signed/sigkid")),
    ("stopkid", include_bytes!("../../target/signed/stopkid")),
    ("argv", include_bytes!("../../target/signed/argv")),
    ("pitest", include_bytes!("../../target/signed/pitest")),
    ("uaccess", include_bytes!("../../target/signed/uaccess")),
    ("sharetest", include_bytes!("../../target/signed/sharetest")),
    ("vmpolicy", include_bytes!("../../target/signed/vmpolicy")),
    ("rttest", include_bytes!("../../target/signed/rttest")),
    ("rtspin", include_bytes!("../../target/signed/rtspin")),
    ("execer", include_bytes!("../../target/signed/execer")),
    ("jittest", include_bytes!("../../target/signed/jittest")),
    ("jitkid", include_bytes!("../../target/signed/jitkid")),
    ("lazymap", include_bytes!("../../target/signed/lazymap")),
];

/// Logs the first HID report each legacy controller delivers per device role.
fn first_report(bus: &str, role: uusb::Role) {
    use core::sync::atomic::AtomicBool;
    static SEEN: [AtomicBool; 4] = [const { AtomicBool::new(false) }; 4];
    let i = (bus == "uhci") as usize * 2 + (role == uusb::Role::Mouse) as usize;
    if !SEEN[i].swap(true, Ordering::Relaxed) {
        serial::write_line(&format!("[ ok ] usb: first {} report received through {}", if i % 2 == 1 { "mouse" } else { "keyboard" }, bus));
    }
}
static USB_KEYS_SEEN: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// Boot log shown in Terminal and mirrored to COM1. Bounded: once it holds
/// LOG_MAX lines the oldest quarter is dropped (COM1 keeps the full record).
static LOG: crate::klock::Mutex<Vec<String>> = crate::klock::Mutex::new(Vec::new());
const LOG_MAX: usize = 2048;

/// When each line of LOG was logged, in ms of kernel uptime (0 before the timer starts), kept beside it.
static LOG_AT: crate::klock::Mutex<Vec<u64>> = crate::klock::Mutex::new(Vec::new());
/// Uptime of the first frame (boot diagnostics measure up to it); 0 until then.
static FIRST_FRAME_MS: AtomicU64 = AtomicU64::new(0);

fn log_push(line: String) {
    let ms = arch::idt::TICKS.load(Ordering::Relaxed) * 10;
    let mut l = LOG.lock();
    let mut at = LOG_AT.lock();
    if l.len() >= LOG_MAX { l.drain(..LOG_MAX / 4); let n = at.len().min(LOG_MAX / 4); at.drain(..n); }
    l.push(line);
    at.push(ms);
}

/// Boot diagnostics, then the boot log with each line's uptime. Diagnostics (roadmap §14.2): the time to the first frame and
/// the longest steps before it, each the gap between a line and the one before it.
fn boot_log_timed() -> Vec<String> {
    let l = LOG.lock();
    let at = LOG_AT.lock();
    let mut v: Vec<String> = Vec::new();
    let first = FIRST_FRAME_MS.load(Ordering::Relaxed);
    if first != 0 {
        let mut steps: Vec<(u64, &String)> = at.windows(2).zip(l.iter().skip(1))
            .filter(|(w, _)| w[1] <= first).map(|(w, line)| (w[1] - w[0], line)).collect();
        steps.sort_by(|a, b| b.0.cmp(&a.0));
        v.push(format!("{}Boot: first frame after {} ms of kernel uptime; longest steps before it:", aurora_gfx::provider::style::HEAD, first));
        for (ms, line) in steps.into_iter().take(5).filter(|s| s.0 > 0) {
            let what: String = line.chars().take(90).collect();
            v.push(format!("  {:>6} ms  until {}", ms, what));
        }
    }
    v.extend(l.iter().zip(at.iter()).map(|(line, ms)| format!("[{:>5}.{:02}] {}", ms / 1000, ms % 1000 / 10, line)));
    v
}

macro_rules! klog {
    ($($t:tt)*) => {{
        let line = alloc::format!($($t)*);
        crate::serial::write_line(&line);
        crate::log_push(line);
    }};
}


fn verify_owned(name: &str, image: &[u8]) -> Result<Vec<u8>, String> { verified(name, image).map(|b| b.to_vec()) }

const NATIVE_PROBE: bool = cfg!(feature = "native-gpu-probe");
const PERFORMANCE_LIVE: bool = cfg!(feature = "performance-live");
const RAM_ONLY: bool = NATIVE_PROBE || PERFORMANCE_LIVE;
#[cfg(all(feature = "performance-live", any(feature = "native-gpu-probe", feature = "test-accounts", feature = "test-serial")))]
compile_error!("performance-live must be built separately from other diagnostic modes");
const TEST_SERIAL: bool = cfg!(feature = "test-serial");
/// The RTC alarm set when acpid asks for sleep (the lid closed, a critical battery); the power button wakes
/// the machine sooner.
const LID_SLEEP_SECS: u64 = 12 * 3600;
use aush::seed::PendingEnrollment;
fn populate_accounts<D: BlockDevice>(fs: &mut AuraFs<D>, verifier: Option<PendingEnrollment>) -> aurafs::Result<()> {
    #[cfg(feature = "test-accounts")]
    { let _ = verifier; aush::seed::populate_fixture(fs) }
    #[cfg(not(feature = "test-accounts"))]
    { aush::seed::populate(fs, verifier) }
}

/// Only accept a verifier from the volume that booted this EFI executable.
/// The verifier can authorize provisioning a blank disk, never an existing root.
fn read_enrollment_verifier() -> Option<PendingEnrollment> {
    use uefi::proto::media::file::{File, FileAttribute, FileMode};
    let mut fs = boot::get_image_file_system(boot::image_handle()).ok()?;
    let mut file = fs.open_volume().ok()?
        .open(uefi::cstr16!("\\aurora\\enrollment.sha256"), FileMode::Read, FileAttribute::empty()).ok()?
        .into_regular_file()?;
    let mut bytes = [0; 65];
    let n = file.read(&mut bytes).ok()?;
    let recovery = match n {
        32 => None,
        64 => Some(bytes[32..64].try_into().ok()?),
        _ => return None,
    };
    PendingEnrollment::from_verifiers(bytes[..32].try_into().ok()?, recovery)
}

/// Read only from the volume that supplied this EFI executable. No storage
/// controller is started by AuroraOS in this build, even if this read fails.
/// What the firmware offered and what was chosen at boot, for the `display` call (no heap yet at that point).
struct DisplayModes { modes: [(u16, u16); 48], n: usize, wanted: Option<(u16, u16)>, applied: bool, current: (u32, u32) }
static DISPLAY_MODES: crate::klock::Mutex<DisplayModes> = crate::klock::Mutex::new(DisplayModes { modes: [(0, 0); 48], n: 0, wanted: None, applied: false, current: (0, 0) });

/// `mode WxH` from `\aurora\display.conf` on the boot volume, read before the kernel heap exists.
fn read_display_conf() -> Option<(u16, u16)> {
    use uefi::proto::media::file::{File, FileAttribute, FileMode};
    let mut fs = boot::get_image_file_system(boot::image_handle()).ok()?;
    let mut file = fs.open_volume().ok()?
        .open(uefi::cstr16!("\\aurora\\display.conf"), FileMode::Read, FileAttribute::empty()).ok()?
        .into_regular_file()?;
    let mut buf = [0u8; 128];
    let n = file.read(&mut buf).ok()?;
    aush::parse_display_mode(core::str::from_utf8(&buf[..n.min(buf.len())]).ok()?)
}

fn read_native_probe() -> Option<Vec<u8>> {
    use uefi::proto::media::file::{File, FileAttribute, FileMode};
    let mut fs = boot::get_image_file_system(boot::image_handle()).ok()?;
    let mut file = fs.open_volume().ok()?
        .open(uefi::cstr16!("\\aurora\\drivers\\intel-hsw-probe"), FileMode::Read, FileAttribute::empty()).ok()?
        .into_regular_file()?;
    const MAX: usize = 64 * 1024;
    let mut bytes = alloc::vec![0; MAX + 1];
    let n = file.read(&mut bytes).ok()?;
    if n == 0 || n > MAX { return None; }
    bytes.truncate(n);
    Some(bytes)
}

fn driver_files(fs: &mut vfs::Vfs<Disk>, dir: &str) -> Vec<aurafs::Listing> {
    fs.list(&Cred::KERNEL, dir).unwrap_or_default().into_iter()
        .filter(|f| f.kind == aurafs::NodeKind::File && f.size <= aurora_drvpack::MAX_PACKAGE
            && aurora_drvpack::package_name(&f.name).is_some()).collect()
}

fn checked_package<'a>(name: &'a str, image: &'a [u8]) -> Option<aurora_drvpack::Manifest<'a>> {
    if image.len() as u64 > aurora_drvpack::MAX_PACKAGE { return None; }
    let body = verified(name, image).ok()?;
    let p = aurora_drvpack::parse(name, body);
    if p.is_none() { klog!("[deny] drivers: {} has an invalid package manifest or payload", name); }
    p
}

/// Stage trusted packages first, then select only from the local store.
fn start_drivers(s: &mut Sess, shadow: bool) {
    let k = &Cred::KERNEL;
    for dir in ["/system", "/system/drivers", udrv::SYSTEM_DIR] {
        match s.fs.stat(k, dir) {
            Ok(n) if n.kind == aurafs::NodeKind::Dir && n.sphere == aurafs::Sphere::System => continue,
            Ok(n) if n.kind == aurafs::NodeKind::Dir => (),
            Err(aurafs::FsError::NotFound) if s.fs.make_dir(k, dir).is_ok() => (),
            _ => { klog!("[fail] drivers: cannot prepare store directory {}", dir); return; }
        }
        if s.fs.set_sphere(k, dir, aurafs::Sphere::System).is_err() {
            klog!("[fail] drivers: cannot protect store directory {}", dir);
            return;
        }
    }
    let points: Vec<String> = s.fs.visible(k).iter().filter(|m| m.ro).map(|m| m.point()).collect();
    for p in points {
        let dir = format!("{}{}", p, udrv::MEDIA_DIR);
        let files = driver_files(&mut s.fs, &dir);
        if files.is_empty() { continue; }
        if s.host.drivers.media.is_none() { s.host.drivers.media = Some(p); }
        for f in files {
            let name = &f.name;
            let Ok(img) = s.fs.read_file(k, &format!("{}/{}", dir, name)) else {
                klog!("[warn] drivers: could not read {}/{}", dir, name); continue;
            };
            if checked_package(name, &img).is_none() {
                klog!("[deny] drivers: rejected {} before staging", name); continue;
            }
            let dst = format!("{}/{}", udrv::SYSTEM_DIR, name);
            match s.fs.stat(k, &dst) {
                Ok(n) => {
                    if n.size == img.len() as u64 && s.fs.read_file(k, &dst).is_ok_and(|old| old == img) {
                        klog!("[info] drivers: {} already staged", name);
                    } else { klog!("[warn] drivers: {} version conflict; retaining stored package", name); }
                    continue;
                }
                Err(aurafs::FsError::NotFound) => (),
                Err(e) => { klog!("[warn] drivers: could not check {}: {:?}", dst, e); continue; }
            }
            let tmp = format!("{}/.pending", udrv::SYSTEM_DIR);
            let _ = s.fs.remove(k, &tmp);
            match s.fs.write_file(k, &tmp, &img, false)
                .and_then(|_| s.fs.set_sphere(k, &tmp, aurafs::Sphere::System))
                .and_then(|_| s.fs.rename(k, &tmp, &dst)) {
                Ok(()) => klog!("[ ok ] drivers: staged {} from {}", name, dir),
                Err(e) => { let _ = s.fs.remove(k, &tmp); klog!("[fail] drivers: staging {}: {:?}", name, e); }
            }
        }
    }
    let mut packages = Vec::new();
    for f in driver_files(&mut s.fs, udrv::SYSTEM_DIR) {
        let Ok(img) = s.fs.read_file(k, &format!("{}/{}", udrv::SYSTEM_DIR, f.name)) else { continue };
        let Some(p) = checked_package(&f.name, &img) else { continue };
        measure::measure(measure::PCR_BOOT, &img, &format!("driver package {}", f.name));
        packages.push((udrv::Entry { name: p.name.into(), file: f.name.clone(), id: p.id,
            version: p.version, probe: false, desc: p.description.into(), builtin: false }, p.elf.to_vec()));
        s.host.drivers.installed.push(f.name);
    }
    // DMA policy (docs/SECURITY-CLAIMS.md): with `iommu=required`, driver packages (network and display
    // drivers from the store, which program DMA-capable devices) start only when an IOMMU confines their devices.
    // Storage, USB, sound and input drivers are built in and start earlier: the machine must still boot and be used.
    let required = s.fs.read_file(k, udrv::DMA_POLICY_FILE)
        .is_ok_and(|b| String::from_utf8_lossy(&b).lines().any(|l| l.trim() == "iommu=required"));
    if required && !crate::iommu::active() {
        for (e, _) in &packages {
            klog!("[warn] dma policy: iommu=required and no IOMMU confines devices; driver package {} not started", e.file);
        }
        packages.clear();
    } else if required {
        klog!("[ ok ] dma policy: iommu=required; driver packages start inside IOMMU domains");
    }
    let mut pci = core::mem::take(&mut s.host.hw.pci);
    s.host.drivers.start(&packages, &mut pci, shadow, &mut |l| klog!("{}", l));
    s.host.drivers.start_net(&packages, &mut pci, &mut |l| klog!("{}", l));
    s.host.hw.pci = pci;
}

/// Kernel services exposed to Aura Shell.
struct Kernel { phys: u64, cpu: String, display: String, disk: String, hw: hw::Hw, drivers: udrv::Drivers, swap: Option<SwapPart>,
    /// Programs started from the session (`run`), for Ctrl+C in the Terminal.
    jobs: Vec<u32>,
    /// A microphone recording under way (`record`).
    rec: Option<Recording> }

/// A recording from the HD Audio capture input: who asked, where it goes, until when, and the sound so far.
struct Recording { cred: Cred, path: String, until: u64, secs: u32, data: Vec<u8> }

impl Host for Kernel {
    fn uptime_ms(&self) -> u64 { arch::idt::TICKS.load(Ordering::Relaxed) * 10 }
    fn epoch(&self) -> u64 { rtc::read().epoch() }
    fn clock_text(&self) -> String { let m = tz_offset_min(); rtc::read().with_offset(m).iso() + " (" + &tz_text(m) + ")" }
    fn mem(&self) -> MemInfo {
        let (u, t) = heap::stats();
        MemInfo { heap_used: u as u64, heap_total: t as u64, phys: self.phys }
    }
    fn sys(&self) -> Vec<(String, String)> {
        alloc::vec![
            ("Kernel".into(), String::from(VERSION) + " x86_64"),
            ("Firmware".into(), "UEFI (boot services exited)".into()),
            ("Processor".into(), self.cpu.clone()),
            ("Display".into(), self.display.clone()),
            ("Disk".into(), self.disk.clone()),
            ("Disk I/O".into(), { let (r, w, nr, nw) = telemetry::disk_totals(); format!("{} KiB read in {} requests, {} KiB written in {} requests since boot", r >> 10, nr, w >> 10, nw) }),
            ("Net I/O".into(), self.hw.nic.as_ref().map(|n| format!("{} packets received, {} sent", n.nic.rx_packets, n.nic.tx_packets)).unwrap_or_else(|| String::from("no network"))),
            ("Devices".into(), format!("{} PCI, {} USB, {}", self.hw.pci.len(), self.hw.usb_count(),
                self.hw.nic.as_ref().map(|n| if n.ip != [0; 4] { format!("eth0 {}", drivers::nic::ip_str(&n.ip)) } else { String::from("eth0 no lease") }).unwrap_or_else(|| String::from("no network")))),
        ]
    }
    fn boot_log(&self) -> Vec<String> { boot_log_timed() }
    fn reboot(&mut self) {
        if begin_shutdown(2) { return; }
        self.reboot_now();
    }
    fn trace(&mut self, line: &str) { if TEST_SERIAL { serial::write_line(line); } }
    fn sessions(&self) -> Vec<(u32, String, usize)> {
        let list = PARKED.lock().clone(); // a leaf lock: not held while `proc` takes SCHED
        list.into_iter().map(|(uid, name, _)| (uid, name, proc::of_uid(uid).len())).collect()
    }
    fn session_usage(&self, uid: u32) -> (u64, u64, u64) {
        let (_, pages, ms) = proc::uid_usage(uid);
        (pages as u64 * 4096, ms, proc::PARKED_SHARE_DIV)
    }
    fn end_session(&mut self, uid: u32) -> Result<usize, String> {
        if !PARKED.lock().iter().any(|p| p.0 == uid) { return Err(String::from("that person has no session in the background")); }
        let n = proc::end_uid(uid);
        PARKED.lock().retain(|p| p.0 != uid);
        sync_parked();
        END_SESSIONS.lock().push(uid);
        serial::write_line(&format!("session: ended uid {} ({} process(es))", uid, n));
        Ok(n)
    }
    fn usb4(&mut self, caller: &Cred, args: &[&str]) -> Vec<String> { self.hw.usb4(caller, args) }
    fn record(&mut self, caller: &Cred, path: &str, secs: u32) -> Result<String, String> {
        if self.rec.is_some() { return Err(String::from("a recording is already under way")); }
        let Some(h) = self.hw.hda.as_mut() else { return Err(String::from("no sound controller")) };
        let Some(input) = h.capture_input() else { return Err(String::from("the sound controller has no microphone or line input")) };
        // An idle controller may have been put in D3hot: bring it back (the driver sets it up again) first.
        if let Some(l) = runtime_pm::hda_wake(h) { serial::write_line(&l); }
        if !h.capture_start() { return Err(String::from("the sound driver did not start capturing")); }
        let until = arch::idt::TICKS.load(Ordering::Relaxed) + secs as u64 * 100;
        self.rec = Some(Recording { cred: *caller, path: String::from(path), until, secs, data: Vec::with_capacity(secs as usize * 192_000 + 4096) });
        serial::write_line(&format!("[ ok ] audio: recording {} s from the {} for uid {} (capture stream, ring-3 hda driver)", secs, input, caller.uid));
        Ok(format!("recording {} s from the {} into {}; the file is written when it ends", secs, input, path))
    }
    fn display_status(&mut self) -> Vec<String> {
        let (modes, wanted, applied, (cur_w, cur_h)) = { let d = DISPLAY_MODES.lock(); (d.modes[..d.n].to_vec(), d.wanted, d.applied, d.current) };
        let mut v = alloc::vec![format!("{}Display", aurora_gfx::provider::style::HEAD)];
        v.push(format!("  {}x{}, {}", cur_w, cur_h, self.display));
        v.push(match (wanted, applied) {
            (Some((w, h)), true) => format!("  set on the boot volume: {}x{} (applied)", w, h),
            (Some((w, h)), false) => format!("  set on the boot volume: {}x{}, which the firmware does not offer; kept its mode", w, h),
            (None, _) => String::from("  mode chosen by the firmware (no setting on the boot volume)"),
        });
        let mut list = modes;
        list.sort_unstable_by_key(|m| (m.0 as u32 * m.1 as u32, m.0));
        let text: Vec<String> = list.iter().map(|(w, h)| format!("{}x{}", w, h)).collect();
        v.push(format!("  modes offered: {}", if text.is_empty() { String::from("none listed") } else { text.join(" ") }));
        for l in display_call(None).unwrap_or_default() { v.push(format!("  {}", l)); }
        use video::stats::{self as st, get};
        let kib = |c: &core::sync::atomic::AtomicU64| get(c) / 1024;
        let (frames, whole) = (get(&st::FRAMES), get(&st::WHOLE));
        v.push(format!("  presentation: {} frame(s), {} of them the whole screen ({} as the kernel's copy was new, {} magnified)",
            frames, whole, get(&st::FRESH), get(&st::ZOOMED)));
        v.push(format!("  copied: {} KiB from desktopd, {} KiB to the screen, {} KiB to the device (the whole screen every frame: {} KiB)",
            kib(&st::PULLED), kib(&st::PRESENTED), kib(&st::DEVICE), frames * (cur_w as u64 * cur_h as u64 * 4) / 1024));
        v.push(format!("  pictures: {} KiB copied once, from the decoder straight to desktopd", proc::COPIED.load(Ordering::Relaxed) / 1024));
        {
            use video::layer as ly;
            v.push(format!("  gpu layers: {}; {} window(s) lifted while dragged, {} move(s) and {} paint(s) composed by the GPU, {} KiB of layer pixels",
                if ly::ok() { "composed by the display driver" } else { "off (the display driver does not compose them)" },
                get(&ly::LIFTS), get(&ly::MOVES), get(&ly::PAINTS), get(&ly::BYTES) / 1024));
        }
        for l in surface::status().lines() { v.push(format!("  {}", l)); }
        use video::pace;
        v.push(format!("  pacing: at most one frame every {} ms; {} frame(s), {} request(s) waited for the next refresh, {} waited longer than two, slowest frame {} ms",
            (get(&pace::PERIOD_US) + 500) / 1000, get(&pace::FRAMES), get(&pace::HELD), get(&pace::LATE), get(&pace::SLOWEST_US) / 1000));
        v.push(format!("  scheduling: desktopd ticked {} time(s), {} tick(s) not needed (nothing due)", get(&st::TICKS_SENT), get(&st::TICKS_SKIPPED)));
        v
    }
    fn display_modes(&self) -> Vec<(u16, u16)> { let d = DISPLAY_MODES.lock(); d.modes[..d.n].to_vec() }
    fn display_output(&mut self, n: u32, role: &str) -> Result<String, String> {
        display_call(Some((n, role))).map(|v| v.join("; "))
    }
    fn boot_volume(&self) -> Option<String> { self.drivers.media.clone() }
    fn print(&mut self, data: &[u8]) -> Result<String, String> {
        if data.is_empty() { return Err(String::from("the file is empty")); }
        let job = uchr::printable(data);
        let waiting = uchr::queue(udrv::LPT_BDF, &job)?;
        serial::write_line(&format!("[ ok ] printer: queued a job of {} bytes for LPT1 ({} bytes waiting)", job.len(), waiting));
        Ok(format!("{} bytes sent to the printer on LPT1 ({} waiting)", job.len(), waiting))
    }
    fn print_net(&mut self, uri: &str, job: &str, user: &str, format: &str, pin: &str, data: &[u8]) -> Result<u32, String> {
        let no = printport::post(printport::ipc::POST_PRINT, format!("{}\n{}\n{}\n{}\n{}", uri, job, user, format, pin), data.to_vec())?;
        serial::write_line(&format!("[ ok ] print: job {} ({} bytes, {}) handed to printd for {}", no, data.len(), format, uri));
        Ok(no)
    }
    fn print_check(&mut self, uri: &str, pin: &str) -> Result<(), String> { printport::post(printport::ipc::POST_CHECK, format!("{}\n{}", uri, pin), Vec::new()).map(|_| ()) }
    fn print_find(&mut self) -> Result<(), String> { printport::post(printport::ipc::POST_FIND, String::new(), Vec::new()).map(|_| ()) }
    fn print_cancel(&mut self, job: u32) -> Result<(), String> { printport::post(printport::ipc::POST_CANCEL, format!("{}", job), Vec::new()).map(|_| ()) }
    fn print_queue(&mut self) -> Vec<String> { printport::status() }
    fn printer_status(&mut self) -> Vec<String> {
        use proc::sysabi::chr::*;
        let Some(s) = uchr::status(udrv::LPT_BDF) else { return alloc::vec![String::from("no printer port (LPT1) on this machine")] };
        let st = s.status;
        let state = if st & LPT_PAPER_OUT != 0 { "out of paper" } else if st & LPT_ERROR_N == 0 { "error" } else if st & LPT_BUSY_N == 0 { "busy" }
                    else if st & LPT_SELECT != 0 { "ready" } else { "offline" };
        alloc::vec![
            format!("{}Printer", aurora_gfx::provider::style::HEAD),
            format!("  LPT1 at 0x378   {} (status {:#04x}), ring-3 lpt driver pid {}", state, st, s.pid),
            format!("  {} job(s), {} bytes printed, {} waiting, {} stall(s)", s.jobs, s.sent, s.waiting, s.errors),
        ]
    }
    fn serial(&mut self, args: &[&str]) -> Vec<String> {
        let b = udrv::COM2_BDF;
        let Some(s) = uchr::status(b) else { return alloc::vec![String::from("no second serial port (COM2) on this machine")] };
        match args {
            [] | ["status"] => alloc::vec![
                format!("{}Serial ports", aurora_gfx::provider::style::HEAD),
                String::from("  COM1 at 0x3f8   kernel log (115200 8N1)"),
                format!("  COM2 at 0x2f8   115200 8N1, ring-3 uart driver pid {}, line status {:#04x}, {} bytes sent, {} waiting, {} line error(s)", s.pid, s.status, s.sent, s.waiting, s.errors),
            ],
            ["send", rest @ ..] if !rest.is_empty() => {
                let mut text = rest.join(" ");
                text.push_str("\r\n");
                match uchr::queue(b, text.as_bytes()) {
                    Ok(_) => alloc::vec![format!("{}{} bytes sent on COM2", aurora_gfx::provider::style::OK, text.len())],
                    Err(e) => alloc::vec![format!("serial: {}", e)],
                }
            }
            ["read"] => {
                let got = uchr::read(b, 4096);
                if got.is_empty() { return alloc::vec![String::from("nothing received on COM2")]; }
                let mut v = alloc::vec![format!("{} bytes received on COM2:", got.len())];
                let text: String = got.iter().map(|&c| if c == b'\n' || (0x20..0x7F).contains(&c) { c as char } else { '.' }).collect();
                v.extend(text.lines().map(|l| format!("  {}", l)));
                v
            }
            ["test"] => match uchr::loopback_test() {
                Ok(m) => { serial::write_line(&format!("[ ok ] serial: COM2 {}", m)); alloc::vec![format!("{}COM2 {}", aurora_gfx::provider::style::OK, m)] }
                Err(e) => { serial::write_line(&format!("[fail] serial: COM2 {}", e)); alloc::vec![format!("serial: {}", e)] }
            },
            _ => alloc::vec![String::from("usage: serial [status | send <text> | read | test]")],
        }
    }
    fn hardware(&mut self, call: u8, args: &[&str]) -> Vec<String> {
        match call {
            aush::calls::DEVICES => match args {
                [] => self.hw.devices(),
                ["links"] => self.hw.links(),
                [slot] if slot.len() == 7 && slot.as_bytes()[2] == b':' && slot.as_bytes()[5] == b'.' => self.hw.describe(slot),
                _ => alloc::vec![String::from("usage: devices [links | <bus:dev.fn>]")],
            },
            aush::calls::DRIVES => {
                let mut v = alloc::vec![format!("{}Drives", aurora_gfx::provider::style::HEAD)];
                v.extend(self.hw.drives.iter().map(|d| format!("  {}", d)));
                for l in self.hw.usb_storage() { v.push(format!("  {}", l)); }
                v
            }
            aush::calls::USB => self.hw.usb(),
            aush::calls::NET => self.hw.net(args),
            aush::calls::CPU => self.hw.cpu(),
            aush::calls::IPC => match args {
                [] => {
                    let mut v = alloc::vec![format!("{}IPC (channels, pipes, local sockets)", aurora_gfx::provider::style::HEAD)];
                    v.extend(chan::report());
                    let t = chan::TRACE.load(core::sync::atomic::Ordering::Relaxed);
                    v.push(if t == 0 { String::from("  trace    off") } else { format!("  trace    process group {}", t) });
                    v
                }
                ["trace", "off"] => {
                    chan::TRACE.store(0, core::sync::atomic::Ordering::Relaxed);
                    alloc::vec![String::from("ipc: trace off")]
                }
                ["trace", pid] => match pid.parse::<u32>().ok().and_then(proc::group_of) {
                    Some(g) => {
                        chan::TRACE.store(g, core::sync::atomic::Ordering::Relaxed);
                        serial::write_line(&format!("ipc: tracing process group {} (pid {})", g, pid));
                        alloc::vec![format!("ipc: tracing the IPC of pid {} (group {}) to the log; `ipc trace off` stops", pid, g)]
                    }
                    None => alloc::vec![format!("ipc: no process {}", pid)],
                },
                _ => alloc::vec![String::from("usage: ipc [trace <pid>|off]")],
            },
            aush::calls::DRIVERS => {
                let mut v = alloc::vec![format!("{}User-mode drivers", aurora_gfx::provider::style::HEAD)];
                v.extend(self.drivers.report());
                v
            }
            _ => alloc::vec![String::from("unknown hardware call")],
        }
    }
    fn spawn(&mut self, name: &str, image: &[u8], uid: u32, user: &str, args: &[u8]) -> Result<u32, String> {
        let pid = start_image_as(name, image, uid, user, true)?;
        proc::set_args(pid, args);
        proc::release(pid);
        self.jobs.retain(|p| proc::alive(*p));
        if self.jobs.len() < 64 { self.jobs.push(pid); }
        Ok(pid)
    }
    fn tasks(&self) -> Vec<String> {
        let mut v = proc::list();
        v.push(format!("{}Rights (what the kernel lets each process do)", aurora_gfx::provider::style::HEAD));
        v.extend(proc::rights());
        v
    }
    fn services(&self) -> Vec<String> {
        let mut v = alloc::vec![];
        let (pid, n) = (SHELL_PID.load(Ordering::Relaxed), SHELL_RESTARTS.load(Ordering::Relaxed));
        let state = if SHELL_GAVE_UP.load(Ordering::Relaxed) { "stopped (restart limit reached)" } else if proc::alive(pid) { "running" } else { "not started" };
        v.push(format!("  aush            {:<8} pid {}, {} restart(s), at most {} per {} s", state, pid, n, SHELL_RESTART_LIMIT, SHELL_RESTART_WINDOW_MS / 1000));
        let (ipid, n) = (proc::init_pid(), INIT_RESTARTS.load(Ordering::Relaxed));
        let state = if INIT_GAVE_UP.load(Ordering::Relaxed) { "stopped (restart limit reached)" } else if ipid != 0 && proc::alive(ipid) { "running" } else { "not started" };
        v.push(format!("  initd           {:<8} pid {}, {} restart(s), at most {} per {} s", state, ipid, n, INIT_RESTART_LIMIT, INIT_RESTART_WINDOW_MS / 1000));
        for (pid, name) in proc::of_uid(proc::SERVICE_UID).into_iter().filter(|(p, _)| *p != ipid) {
            v.push(format!("    {:<13} running  pid {}, started by initd", name, pid));
        }
        // Port daemons run under their own accounts, still started and supervised by initd.
        if proc::init_managed() {
            let pp = pwrport::pid();
            if pp != 0 { v.push(format!("    {:<13} running  pid {}, started by initd (port daemon, uid {})", "powerd", pp, pwrport::POWER_UID)); }
            let np = drivers::stack::netd_pid();
            if np != 0 { v.push(format!("    {:<13} running  pid {}, started by initd (port daemon, uid {})", "netd", np, drivers::stack::NET_UID)); }
            let ap = acpisvc::acpid_pid();
            if ap != 0 { v.push(format!("    {:<13} running  pid {}, started by initd (port daemon, uid {})", "acpid", ap, acpisvc::ACPI_UID)); }
            let sp = speechport::pid();
            if sp != 0 { v.push(format!("    {:<13} running  pid {}, started by initd (port daemon, uid {})", "speechd", sp, speechport::SPEECH_UID)); }
            let pp = printport::pid();
            if pp != 0 { v.push(format!("    {:<13} running  pid {}, started by initd (port daemon, uid {})", "printd", pp, printport::PRINT_UID)); }
        }
        let table = proc::service_report();
        if !table.is_empty() {
            v.push(format!("{}  Units (as initd reports them)", aurora_gfx::provider::style::DIM));
            v.extend(table.lines().map(|l| format!("    {}", l)));
        }
        v.push(format!("  display         running  {}", self.display));
        v.push(format!("  app permissions running  {} app call(s) denied since boot", APP_DENIALS.load(Ordering::Relaxed)));
        v.extend(self.drivers.report());
        v
    }
    fn service_control(&mut self, verb: &str, unit: &str) -> Result<String, String> {
        // Read-only: what initd last published about the unit.
        if verb == "status" {
            return proc::service_detail(unit).map(|v| v.join("\n")).ok_or_else(|| format!("initd has no unit named {}", unit));
        }
        let pid = proc::init_pid();
        if pid == 0 || !proc::alive(pid) { return Err(String::from("initd is not running")); }
        if SHUTDOWN.load(Ordering::Relaxed) != 0 { return Err(String::from("the system is shutting down")); }
        if verb == "reload" {
            INIT_RELOAD.store(true, Ordering::Relaxed);
            proc::end_init();
            svclog!("[ ok ] initd: reload requested by the admin; initd (pid {}) and its services stop, then start again", pid);
            return Ok(format!("reloading initd (pid {}) and every service", pid));
        }
        if unit.is_empty() || unit.len() > 32 || !unit.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') {
            return Err(String::from("unit names are letters, digits, - and _"));
        }
        // From pid 0, which initd accepts as an administrator.
        if !proc::kernel_send(pid, format!("{} {}", verb, unit).as_bytes()) { return Err(String::from("initd is busy; try again")); }
        svclog!("[ ok ] initd: admin asked to {} {}", verb, unit);
        Ok(format!("asked initd to {} {}; see `services`", verb, unit))
    }
    fn end(&mut self, pid: u32, uid: u32, admin: bool) -> Result<String, String> { proc::end(pid, uid, admin) }
    fn power_off(&mut self) {
        if begin_shutdown(1) { return; }
        self.power_off_now();
    }
    fn sleep(&mut self, secs: u64) -> Result<String, String> {
        let ok = self.hw.acpi.as_ref().map_or(false, |a| a.slp_typ_s3.is_some() && a.facs != 0);
        if !ok { return Err(String::from("ACPI S3 is not available (no \\_S3 package or FACS)")); }
        power::request(secs);
        Ok(format!("synced; sleeping (ACPI S3) for {} s, the RTC alarm wakes the machine", secs))
    }
    fn power_check(&mut self) -> Result<String, String> {
        if power::phase() != power::Phase::Running { return Err(format!("the machine is {}", power::phase().name())); }
        power::request_check();
        Ok(String::from("checking the drivers' suspend and resume (no sleep); see `power status`"))
    }
    fn power_status(&self) -> Vec<String> { power::status(self.hw.acpi.as_ref()) }
    fn keyboard(&mut self, name: Option<&str>) -> Result<String, String> {
        use aurora_gfx::intl::layout::Layout;
        if let Some(n) = name {
            let l = Layout::from_name(n).ok_or_else(|| format!("no layout {}", n))?;
            keyboard::set_layout(l);
            klog!("[ ok ] keyboard: layout {}", l.name());
        }
        Ok(String::from(keyboard::layout().name()))
    }
    fn locale(&mut self, tag: Option<&str>) -> Result<String, String> {
        if let Some(t) = tag {
            let l = aurora_gfx::intl::find(t).ok_or_else(|| format!("no locale {}", t))?;
            // Shown at once; configd stores it, and what it applies is what the system keeps.
            rtc::set_locale(&l);
            klog!("[ ok ] locale: {} ({})", l.tag, l.name);
            if let Some(cd) = proc::init_service("configd") { proc::kernel_send(cd, format!("set locale {}", l.tag).as_bytes()); }
        }
        Ok(String::from(rtc::locale().tag))
    }
    fn hostname(&self) -> String { hostname() }
    fn settings(&self) -> Vec<(String, String)> {
        alloc::vec![(String::from("hostname"), hostname()), (String::from("locale"), String::from(rtc::locale().tag)), (String::from("timezone"), tz_text(tz_offset_min()))]
    }
    fn config_set(&mut self, k: &str, v: &str) -> Result<String, String> {
        if !SETTINGS.contains(&k) { return Err(format!("no setting {}; `config` lists them", k)); }
        let Some(cd) = proc::init_service("configd") else { return Err(String::from("configd is not running, so the setting cannot be changed")) };
        if v.is_empty() || v.len() > 64 || v.bytes().any(|b| !b.is_ascii_graphic()) { return Err(String::from("not a value the system can use")); }
        if !proc::kernel_send(cd, format!("set {} {}", k, v).as_bytes()) { return Err(String::from("configd is busy; try again")); }
        Ok(format!("asked configd to set {} to {}", k, v))
    }
    fn power_inject(&mut self, a: &[&str]) -> Result<String, String> {
        if !TEST_SERIAL { return Err(String::from("power inject is only in test images")); }
        use pwrport::ipc::{self as w, Telemetry as T};
        let num = |i: usize| a.get(i).and_then(|v| v.parse::<i64>().ok());
        let idx = num(1).unwrap_or(0).clamp(0, 255) as u8;
        let c = |v: i64| (v * 1000) as i32;
        let t = match a.first().copied() {
            Some("clear") => { acpisvc::inject(None); return Ok(String::from("injected readings cleared")); }
            Some("thermal") => T::Thermal { temp_mc: c(num(2).ok_or("usage: power inject thermal <zone> <C> [passive C] [critical C]")?), passive_mc: num(3).map(c), critical_mc: num(4).map(c) },
            Some("battery") => T::Battery { percent: num(2).ok_or("usage: power inject battery <n> <percent> [charging]")?.clamp(0, 100) as u8,
                state: if a.get(3) == Some(&"charging") { w::BAT_CHARGING } else { w::BAT_DISCHARGING }, critical: false, health: None, minutes: None },
            Some("ac") => T::Ac { online: a.get(2) == Some(&"online") },
            Some("lid") => T::Lid { open: a.get(2) != Some(&"closed") },
            _ => return Err(String::from("usage: power inject thermal|battery|ac|lid <index> <value...> | clear")),
        };
        let b = t.encode();
        if T::decode(t.kind(), &b).is_none() { return Err(String::from("that reading is out of range")); }
        acpisvc::inject(Some((t.kind(), idx, 0, b)));
        Ok(format!("injected {:?} as device {} (flagged as injected; lasts 10 min or until `power inject clear`)", t, idx))
    }
    fn power_report(&self) -> Vec<String> { pwrport::report() }
    fn power_set(&mut self, key: &str, value: u64) -> Result<String, String> { pwrport::push_setting(key, value) }
    fn signing_key(&self) -> Option<[u8; 32]> { Some(*SIGNING_PUB) }
    fn measured_boot(&self) -> (String, Vec<String>) { (measure::status(), measure::log_lines()) }
    fn attest(&mut self, nonce: &[u8]) -> Result<Vec<String>, String> { measure::report(nonce) }
    fn revocation_changed(&mut self, signed: &[u8]) {
        match set_revocation(signed) { Ok(g) => klog!("[ ok ] revocation list generation {} in force", g), Err(e) => klog!("[warn] revocation list: {}", e) }
    }
    fn entropy_source(&self) -> String { String::from("CPU hardware RNG (RDSEED or RDRAND)") }
}

pub(crate) type Sess = Session<Disk, Kernel>;

/// Moves the in-kernel HD Audio controller into an empty DMA domain, sends one verb (its CORB read and RIRB
/// write must be blocked and reported), then puts it back and checks the verb works again.
#[cfg(feature = "test-serial")]
fn iommu_selftest(con: &mut Console) {
    let say = |l: String| serial::write_line(&format!("kselftest: iommu: {}", l));
    let id = |v: Option<u32>| v.map_or(String::from("none"), |v| format!("{:#010x}", v));
    if !iommu::active() { say(String::from("no IOMMU")); return; }
    let Some(bdf) = udrv::snd_device() else { say(String::from("no HD Audio controller with a driver")); return };
    let Some(h) = con.s.host.hw.hda.as_mut() else { say(String::from("no HD Audio driver")); return };
    if let Some(l) = runtime_pm::hda_wake(h) { serial::write_line(&l); }
    // The ring-3 driver's controller already sits in its own DMA domain. The test asks the driver for the
    // codec id (the controller fetches the verb from memory and writes the answer to memory), then cuts the
    // device off from all memory, asks again, and gives the domain back.
    let before = h.codec_id();
    let _ = iommu::faults();
    if !iommu::hold(bdf, true) { say(String::from("the HD Audio controller has no DMA domain of its own")); return; }
    say(format!("{:02x}:{:02x}.{} cut off from memory (its domain is kept)", bdf.0, bdf.1, bdf.2));
    let _ = h.codec_id();
    let blocked = iommu::faults();
    for l in &blocked { say(l.clone()); }
    iommu::hold(bdf, false);
    // The verb the blocked controller could not fetch may still be pending: set the controller up again.
    let _ = h.resume();
    let after = h.codec_id();
    let _ = iommu::faults();
    say(format!("{} blocked access(es) while confined; codec id before {}, after {}: {}", blocked.len(), id(before), id(after),
        if !blocked.is_empty() && before.is_some() && before == after { "ok" } else { "BAD" }));
    // Every device: only a display controller may be open, and a device without a driver may not even master the bus.
    let pci = drivers::pci::scan();
    let all: Vec<_> = pci.iter().map(|d| (d.bus, d.dev, d.func)).collect();
    let Some((closed, confined, open)) = iommu::posture(&all) else { return };
    let odd = pci.iter().filter(|d| open.contains(&(d.bus, d.dev, d.func)) && d.class != 3).count();
    let masters = pci.iter().filter(|d| !matches!(d.class, 3 | 6) && !iommu::confines((d.bus, d.dev, d.func)) && d.read(0x04) & 4 != 0).count();
    say(format!("{} device(s) blocked, {} confined, {} open; {} open without a display, {} without a driver mastering the bus: {}",
        closed, confined, open.len(), odd, masters, if odd == 0 && masters == 0 && confined > 0 { "ok" } else { "BAD" }));
}
/// The desktop's view of the shell. Commands typed in Terminal go to the
/// user-mode Aura Shell process (`/bin/aush`); everything else the desktop
/// needs (Files, Find, Settings) is answered by the kernel session.
struct Console { s: Sess, queue: VecDeque<String>, shell: u32, fresh_cwd: bool, player: Option<player::Playback>,
    resource: telemetry::Recorder, ram_total: u64, ram_fixed: u64, shell_restarts: apppkg::Restarts,
    /// App calls held while the person at the screen decides (the app waits in its call).
    pending: VecDeque<Pending>,
    /// Per-process answers: allowed until the process ends, and refused.
    once: Vec<(u32, u16)>, refused: Vec<(u32, u16)>,
    /// File locks (a waiting lock is a call not answered yet) and change watches.
    locks: fslock::Locks<proc::CallReq>, watches: fslock::Watches,
    /// Files programs opened as byte streams (`CALL_OPEN`).
    files: aush::files::Files,
    /// Requests for admin rights waiting for the person at the screen, and processes refused once.
    elev: VecDeque<Elevation>, elev_refused: Vec<u32>, account_ids: Vec<u32>,
    /// Shells of sessions running in the background, with the lines typed for them: (uid, pid, queue).
    parked_shells: Vec<(u32, u32, VecDeque<String>)>,
    /// Set by a sign-in that parked the previous person's session (their uid): the desktop loop swaps desktops.
    switch: Option<u32>,
    /// `CALL_NET_WAIT` calls held until a connection is ready or their time passes, and when they were last
    /// looked at.
    net_waits: Vec<NetWait>, net_waits_ms: u64 }

/// A held `CALL_NET_WAIT`: the call, its connections, what it waits for (`READY_*`) and its deadline.
struct NetWait { req: proc::CallReq, ids: Vec<u32>, want: u8, until_ms: u64 }

/// The answer to a `CALL_NET_WAIT` for these readiness bytes, or None when nothing it wants is ready.
fn net_wait_answer(ids: &[u32], ready: &[u8], want: u8) -> Option<String> {
    use drivers::stack::ipc as ni;
    let mut words = Vec::new();
    for (id, r) in ids.iter().zip(ready) {
        let got = if *r & ni::READY_GONE != 0 { "x" } else {
            match (r & want & ni::READY_READ != 0, r & want & ni::READY_WRITE != 0) { (true, true) => "rw", (true, false) => "r", (false, true) => "w", _ => continue }
        };
        words.push(format!("{}:{}", id, got));
    }
    (!words.is_empty()).then(|| format!("ok {} {}", words.len(), words.join(" ")))
}

/// A held call waiting for the person's answer. `detail` says exactly what it would do (the file or call, and the
/// program, when a child runs on an app's behalf), so the prompt names the request, not only the permission.
struct Pending { req: proc::CallReq, perm: apppkg::Perms, app: String, at: u64, detail: String }

impl Console {
    /// What the desktop would find if it asked now for a permission prompt or an elevation request: when this
    /// changes, `desktopd` is ticked at once (otherwise only when it asked to be).
    fn ui_ask(&self) -> u64 {
        let me = self.s.me.uid;
        let mut h: u64 = 0xcbf2_9ce4_8422_2325 ^ me as u64;
        let mut mix = |v: u64| { h ^= v; h = h.wrapping_mul(0x100_0000_01b3); };
        mix(self.pending.len() as u64);
        if let Some(p) = self.pending.iter().find(|p| p.req.uid == me) { mix(p.req.pid as u64); mix(p.perm.0 as u64); }
        mix(self.elev.len() as u64);
        if let Some(e) = self.elev.iter().find(|e| e.req.uid == me) { mix(e.req.pid as u64); }
        h
    }
}
struct Elevation { req: proc::CallReq, program: String, user: String, reason: String, at: u64, tries: u8 }
/// Wrong PINs one elevation request takes before it is refused.
const ELEVATE_TRIES: u8 = 3;
const PROMPT_TIMEOUT_MS: u64 = 120_000;

impl Provider for Console {
    fn task_snapshot(&mut self) -> aurora_gfx::provider::TaskSnapshot {
        let c = self.s.cred();
        let mut data = proc::task_snapshot(c.uid, c.admin, self.shell);
        data.ram_total = self.ram_total;
        data.ram_used = self.ram_fixed.saturating_add(data.heap_used).saturating_add(paging::ram_frames().0).min(self.ram_total);
        let host = &self.s.host;
        data.hardware = Some(aurora_gfx::provider::HardwareSnapshot {
            cpu_model: host.cpu.clone(), pci_functions: host.hw.pci.len(), usb_devices: host.hw.usb_count(),
            audio_ready: host.hw.hda.as_ref().is_some_and(|h| h.ready()),
            ethernet: host.hw.nic.as_ref().map(|net| {
                let nic = &net.nic;
                (nic.link_up().then(|| nic.speed()), nic.rx_packets, nic.tx_packets)
            }),
        });
        self.resource.update(&mut data);
        data
    }
    fn task_end(&mut self, pid: u32) -> Result<(), String> {
        let c = self.s.cred();
        proc::end_from_desktop(pid, c.uid, c.admin, self.shell)
    }
    fn private_command(&self, line: &str) -> Option<&'static str> { aush::private_command(line) }
    fn perm_rows(&mut self) -> Vec<aurora_gfx::provider::PermRow> {
        use aurora_gfx::provider::{PermGroup, PermRow};
        let mut rows = self.s.perm_rows();
        let c = self.s.cred();
        let snap = proc::task_snapshot(c.uid, c.admin, self.shell);
        for t in &snap.processes {
            if let Some(r) = rows.iter_mut().find(|r| r.group == PermGroup::Installed && r.name == t.name) { r.running += 1; continue; }
            if let Some(r) = rows.iter_mut().find(|r| r.group == PermGroup::BuiltIn && r.name.eq_ignore_ascii_case(&t.name)) { r.running += 1; continue; }
            if rows.iter().any(|r| r.group == PermGroup::Process && r.name == t.name) {
                if let Some(r) = rows.iter_mut().find(|r| r.group == PermGroup::Process && r.name == t.name) { r.running += 1; }
                continue;
            }
            let note = if t.name == "aush" || t.owner == "system" { String::from("System service, fixed rights") } else { format!("Program run by {}, signed by the build key", t.owner) };
            rows.push(PermRow { name: t.name.clone(), title: t.name.clone(), group: PermGroup::Process, note, version: String::new(), declared: 0, user: 0, allow: 0, deny: 0, running: 1, locked: true });
        }
        rows
    }
    fn set_user_perm(&mut self, app: &str, perm: u16, on: bool) -> Result<(), String> {
        self.s.set_user_permission(app, perm, on)?;
        // Switching a permission off in Settings also ends any "Allow this time" the app's processes hold for it.
        if !on {
            let before = self.once.len();
            self.once.retain(|(pid, m)| !(*m & perm != 0 && proc::app_of(*pid).is_some_and(|(a, _)| a == app)));
            if self.once.len() != before { serial::write_line(&format!("[ ok ] prompt: {} lost {} for this run too", app, apppkg::Perms(perm).name())); }
        }
        Ok(())
    }
    fn set_system_perm(&mut self, app: &str, perm: u16, state: u8) -> Result<(), String> { self.s.set_system_permission(app, perm, state) }
    fn pkg_rows(&mut self) -> Vec<aurora_gfx::provider::PkgRow> { self.s.software_rows() }
    fn pkg_history(&mut self) -> Vec<String> { self.s.software_history() }
    fn backup(&mut self, args: &str) -> Vec<String> { self.s.backup_view(args) }
    fn pkg_install(&mut self, name: &str, system: bool) -> Result<String, String> { Provider::pkg_install(&mut self.s, name, system) }
    fn pkg_install_file(&mut self, path: &str, system: bool) -> Result<String, String> { Provider::pkg_install_file(&mut self.s, path, system) }
    fn pkg_remove(&mut self, name: &str) -> Result<String, String> { self.s.remove_app(name) }
    fn pkg_rollback(&mut self, name: &str) -> Result<String, String> { self.s.rollback_package(name) }
    fn wifi_networks(&mut self) -> Vec<String> {
        use drivers::stack::ipc as ni;
        let Some(n) = self.s.host.hw.nic.as_mut() else { return Vec::new() };
        let Ok((_, t)) = n.wifi(ni::WIFI_SCAN, &[]) else { return Vec::new() };
        t.lines().filter_map(|l| {
            let f: Vec<&str> = l.split('\t').collect();
            if f.len() < 6 || f[0] == "(hidden)" { return None; }
            let known = n.wifi_known.iter().any(|(s, _)| s == f[0].as_bytes());
            Some(format!("{}\t{}\t{}\t{}\t{}", f[0], f[3], (f[4] != "open") as u8, f[5], known as u8))
        }).collect()
    }
    fn wifi_join(&mut self, ssid: &str, pass: &str) -> Result<String, String> {
        let n = self.s.host.hw.nic.as_mut().ok_or_else(|| String::from("no network adapter"))?;
        n.wifi_join(ssid.as_bytes(), pass.as_bytes())
    }
    fn wifi_leave(&mut self) -> bool {
        self.s.host.hw.nic.as_mut().is_some_and(|n| matches!(n.wifi(drivers::stack::ipc::WIFI_LEAVE, &[]), Ok((1, _))))
    }
    fn wifi_known(&mut self) -> Vec<String> {
        let Some(n) = self.s.host.hw.nic.as_ref() else { return Vec::new() };
        n.wifi_known.iter().map(|(s, k)| format!("{}\t{}", String::from_utf8_lossy(s).chars().map(|c| if c.is_control() { '?' } else { c }).collect::<String>(), k.name())).collect()
    }
    fn wifi_forget(&mut self, ssid: &str) -> Result<String, String> {
        let n = self.s.host.hw.nic.as_mut().ok_or_else(|| String::from("no network adapter"))?;
        match n.wifi_forget(ssid.as_bytes())? { true => Ok(format!("Forgot '{}'", ssid)), false => Err(format!("'{}' is not remembered", ssid)) }
    }
    fn wifi_status(&mut self) -> String {
        let Some(n) = self.s.host.hw.nic.as_mut() else { return String::from("No network adapter") };
        match n.wifi(drivers::stack::ipc::WIFI_STATUS, &[]) {
            // netd's first line, e.g. "wifi: connected to 'X' (WPA2-Personal, CCMP), bssid ..., channel 6, -42 dBm, ...".
            // Shown without the BSSID, association id and time: "Connected to 'X' (WPA2-Personal, CCMP), channel 6, -42 dBm".
            Ok((1, t)) => {
                let l = t.lines().next().unwrap_or("").trim_start_matches("wifi: ");
                let l: String = l.split(", ").filter(|p| !p.starts_with("bssid ") && !p.starts_with("association id ") && !p.ends_with(" s")).collect::<Vec<_>>().join(", ");
                let mut c = l.chars();
                c.next().map_or(String::new(), |f| f.to_uppercase().chain(c).collect())
            }
            Ok(_) => String::from("Not connected"),
            Err(e) => e,
        }
    }
    fn printers(&mut self) -> Vec<String> { Provider::printers(&mut self.s) }
    fn print_file(&mut self, path: &str, printer: &str) -> Result<String, String> { Provider::print_file(&mut self.s, path, printer) }
    fn package_at(&mut self, path: &str) -> Result<aurora_gfx::provider::PkgRow, String> { self.s.package_info(path) }
    fn pending_prompt(&mut self) -> Option<aurora_gfx::provider::PromptReq> {
        // Only the person at the screen answers for their own programs; others wait for their person to return.
        let me = self.s.me.uid;
        let i = self.pending.iter().position(|p| p.req.uid == me)?;
        if i != 0 { let p = self.pending.remove(i).unwrap(); self.pending.push_front(p); }
        let p = self.pending.front()?;
        let what = if p.detail.is_empty() { String::from(p.perm.describe()) } else { format!("{} ({})", p.perm.describe(), p.detail) };
        Some(aurora_gfx::provider::PromptReq { app: p.app.clone(), perm: p.perm.0, what })
    }
    fn answer_prompt(&mut self, a: aurora_gfx::provider::Answer) {
        use aurora_gfx::provider::Answer;
        if self.pending.front().is_none_or(|p| p.req.uid != self.s.me.uid) { return; }
        let Some(p) = self.pending.pop_front() else { return };
        let pid = p.req.pid;
        match a {
            Answer::Always => { if let Err(e) = self.s.set_user_permission(&p.app, p.perm.0, true) { serial::write_line(&format!("[fail] prompt: {}", e)); } else { serial::write_line(&format!("[ ok ] prompt: {} may always {}", p.app, p.perm.name())); } }
            Answer::Once => { self.once.push((pid, p.perm.0)); serial::write_line(&format!("[ ok ] prompt: {} may {} until it exits", p.app, p.perm.name())); }
            Answer::Deny => { self.refused.push((pid, p.perm.0)); serial::write_line(&format!("[ ok ] prompt: {} refused {}", p.app, p.perm.name())); }
        }
        self.replay_pending(p.req);
    }
    fn pending_elevation(&mut self) -> Option<aurora_gfx::provider::ElevateReq> {
        let me = self.s.me.uid;
        let i = self.elev.iter().position(|e| e.req.uid == me)?;
        if i != 0 { let e = self.elev.remove(i).unwrap(); self.elev.push_front(e); }
        let e = self.elev.front()?;
        Some(aurora_gfx::provider::ElevateReq { program: e.program.clone(), pid: e.req.pid, user: e.user.clone(), reason: e.reason.clone() })
    }
    fn answer_elevation(&mut self, pin: Option<&str>) -> Result<(), String> {
        if self.elev.front().is_none_or(|e| e.req.uid != self.s.me.uid) { return Ok(()); }
        let Some(e) = self.elev.front_mut() else { return Ok(()) };
        let (pid, program) = (e.req.pid, e.program.clone());
        let Some(pin) = pin else {
            self.refuse_elevation("the person at the screen refused");
            return Ok(());
        };
        // The PIN itself is never logged.
        match self.s.confirm_admin(pin) {
            Ok((uid, name)) => {
                let e = self.elev.pop_front().unwrap();
                if !proc::elevate(pid, uid, &name) { return Ok(()); }
                serial::write_line(&format!("[ ok ] elevate: {} (pid {}) now has admin rights (real user {})", program, pid, e.user));
                self.s.audit(Some(&e.user), &format!("elevation granted: {} (pid {}) runs with {}'s rights: {}", program, pid, name, e.reason));
                self.answer_later(&e.req, "ok");
                Ok(())
            }
            Err(why) => {
                e.tries += 1;
                serial::write_line(&format!("[deny] elevate: {} for {} (pid {}), try {} of {}", why, program, pid, e.tries, ELEVATE_TRIES));
                if self.elev.front().is_some_and(|e| e.tries >= ELEVATE_TRIES) || why.contains("try again") || why.contains("paused") {
                    self.refuse_elevation("too many wrong PINs");
                }
                Err(why)
            }
        }
    }
    fn user_name(&self) -> String { self.s.user_name() }
    fn is_admin(&self) -> bool { self.s.is_admin() }
    fn home(&self) -> String { Provider::home(&self.s) }
    fn prompt(&self) -> String { self.s.prompt() }
    fn list(&mut self, p: &str) -> Result<Vec<Item>, String> { self.s.list(p) }
    fn read_text(&mut self, p: &str) -> Result<String, String> { self.s.read_text(p) }
    fn is_dir(&mut self, p: &str) -> Option<bool> { self.s.is_dir(p) }
    fn search(&mut self, q: &str, n: usize) -> Vec<Found> { self.s.search(q, n) }
    fn run(&mut self, line: &str) -> Run {
        if line.trim().is_empty() { return Run::default(); }
        if TEST_SERIAL { serial::write_line(&format!("cmd: {}{}", self.s.prompt(), aush::trace_line(line))); }
        #[cfg(feature = "test-serial")]
        if let Some(what) = line.trim().strip_prefix("kselftest ") {
            if what == "iommu" { iommu_selftest(self); }
            else if let Some(a) = what.strip_prefix("fault ") {
                serial::write_line(&format!("kselftest: {}", faultinj::command(a)));
                if a.trim() == "status" { let (u, t) = paging::ram_frames(); serial::write_line(&format!("kselftest: fault: frames {} KiB used of {} KiB", u / 1024, t / 1024)); }
            }
            else if let Some(a) = what.strip_prefix("freeze ").or(what.strip_prefix("thaw ")) {
                let stop = what.starts_with("freeze");
                let ok = a.trim().parse().is_ok_and(|p| proc::freeze(p, stop));
                serial::write_line(&format!("kselftest: {} pid {}: {}", if stop { "freeze" } else { "thaw" }, a.trim(), if ok { "done" } else { "no such process" }));
            }
            else { harden_selftest::run(what); }
        }
        if proc::alive(self.shell) {
            self.queue.push_back(String::from(line));
            Run::default()
        } else {
            // The user-mode shell is being restarted: fall back to the kernel interpreter.
            self.s.run(line)
        }
    }
    fn interrupt(&mut self) -> usize {
        self.s.host.jobs.retain(|p| proc::alive(*p));
        let n = proc::interrupt(&self.s.host.jobs, self.s.me.uid);
        serial::write_line(&format!("[ ok ] terminal: ctrl-c sent SIGINT to {} program(s)", n));
        n
    }
    fn job_control(&mut self, stop: bool) -> usize {
        self.s.host.jobs.retain(|p| proc::alive(*p));
        let sig = if stop { sysabi::SIGTSTP } else { sysabi::SIGCONT };
        let n = proc::signal_jobs(&self.s.host.jobs, self.s.me.uid, sig);
        serial::write_line(&format!("[ ok ] terminal: {} sent {} to {} program(s)", if stop { "ctrl-z" } else { "fg" }, if stop { "SIGTSTP" } else { "SIGCONT" }, n));
        n
    }
    fn free_text(&mut self) -> String { self.s.free_text() }
    fn free_text_at(&mut self, p: &str) -> String { self.s.free_text_at(p) }
    fn volumes(&mut self) -> Vec<aurora_gfx::provider::Vol> { self.s.volumes() }
    fn sphere_note(&mut self, p: &str) -> String { self.s.sphere_note(p) }
    fn about(&mut self) -> Vec<(String, String)> { self.s.about() }
    fn health(&mut self) -> Vec<aurora_gfx::provider::Health> { self.s.health() }
    fn complete(&self, pre: &str) -> Vec<String> { self.s.complete(pre) }
    fn accounts(&self) -> Vec<aurora_gfx::provider::Person> { self.s.accounts() }
    fn sign_in_mode(&self) -> aurora_gfx::provider::SignInMode { self.s.sign_in_mode() }
    fn can_reset_setup_code(&self) -> bool { self.s.can_reset_setup_code() }
    fn reset_setup_code(&mut self, recovery_code: &str) -> Result<aurora_gfx::provider::SetupCode, String> {
        self.s.reset_setup_code(recovery_code)
    }
    fn enroll_admin(&mut self, code: &str, password: &str, confirmation: &str) -> Result<(), String> {
        self.s.enroll_admin(code, password, confirmation)
    }
    fn sign_in(&mut self, user: &str, pin: &str) -> Result<(), String> {
        let before = self.s.me.uid;
        let real = before != 65534;
        // A parked session whose shell has ended is gone (sign-in then locks its file key); its desktop is
        // reused if that person signs in again.
        self.parked_shells.retain(|p| proc::alive(p.1));
        // Two statements: a guard taken inside one lives until its end, and `alive` takes SCHED.
        let pids: Vec<u32> = PARKED.lock().iter().map(|p| p.2).collect();
        let ended: Vec<u32> = pids.into_iter().filter(|&p| !proc::alive(p)).collect();
        PARKED.lock().retain(|p| !ended.contains(&p.2));
        sync_parked();
        // The keys of background sessions and of the person signed in so far survive the sign-in.
        self.s.keep_keys = self.parked_shells.iter().map(|p| p.0).chain(real.then_some(before)).collect();
        let r = Provider::sign_in(&mut self.s, user, pin);
        self.s.keep_keys = self.parked_shells.iter().map(|p| p.0).collect();
        r?;
        let (uid, name) = (self.s.me.uid, self.s.me.name.clone());
        // Fast user switching: the previous person's shell and programs keep running, their desktop is kept.
        // A desktop takes 10 to 15 MiB of kernel heap: keep a session only with room to spare.
        // Block-cache blocks count as room: the cache is sized from free heap and gives way as it falls.
        let (used, total) = heap::stats();
        let free = total.saturating_sub(used) + BC_BLOCKS.load(Ordering::Relaxed) as usize * aurafs::BLOCK;
        let room = free >= SESSION_HEAP_RESERVE;
        // Bringing back a parked session swaps one desktop for another: it needs no new room and adds no session.
        let returning = self.parked_shells.iter().any(|p| p.0 == uid);
        let park = returning || (room && self.parked_shells.len() + 1 < MAX_SESSIONS);
        if uid != before && real && !park { serial::write_line(&format!("session: {} KiB of heap free or cached, {} session(s) in the background; the previous session is not kept", free / 1024, self.parked_shells.len())); }
        if uid != before && real && park && self.shell != u32::MAX && proc::alive(self.shell) {
            let q = core::mem::take(&mut self.queue);
            self.parked_shells.push((before, self.shell, q));
            self.shell = u32::MAX;
            if let Some(i) = self.parked_shells.iter().position(|p| p.0 == uid) {
                let (_, pid, q) = self.parked_shells.remove(i);
                if proc::alive(pid) { self.shell = pid; self.queue = q; SHELL_PID.store(pid, Ordering::Relaxed); }
            }
            if self.shell == u32::MAX {
                self.shell_restarts = apppkg::Restarts::new(SHELL_RESTART_LIMIT, SHELL_RESTART_WINDOW_MS);
                SHELL_GAVE_UP.store(false, Ordering::Relaxed);
                start_shell(self);
                self.fresh_cwd = true;
            }
            self.s.keep_keys = self.parked_shells.iter().map(|p| p.0).collect();
            *PARKED.lock() = self.parked_shells.iter().map(|(u, pid, _)| (*u, self.s.accounts.iter().find(|a| a.uid == *u).map(|a| a.name.clone()).unwrap_or_default(), *pid)).collect();
            sync_parked();
            self.switch = Some(before);
            return Ok(());
        }
        // No switch: the previous person's key goes (it was only kept for the sign-in).
        if uid != before && real && !self.s.keep_keys.contains(&before) { self.s.fs.lock(before); }
        if uid != before { self.queue.clear(); self.drop_prompts(); }
        if self.shell != u32::MAX { proc::set_user(self.shell, uid, &name); }
        else { self.shell_restarts = apppkg::Restarts::new(SHELL_RESTART_LIMIT, SHELL_RESTART_WINDOW_MS); SHELL_GAVE_UP.store(false, Ordering::Relaxed); start_shell(self); }
        // The shell's next call starts in the new user's home.
        if uid != before { self.fresh_cwd = true; }
        Ok(())
    }
    fn switching(&self) -> bool { self.switch.is_some() }
    fn power(&mut self, a: aurora_gfx::provider::Power) -> Result<(), String> { Provider::power(&mut self.s, a) }
    fn media_open(&mut self, path: &str) -> Result<aurora_gfx::provider::MediaInfo, String> {
        if let Some(mut old) = self.player.take() { old.stop(self.s.host.hw.hda.as_mut()); }
        let c = self.s.cred();
        let abs = self.s.abs(path);
        let lower = abs.to_ascii_lowercase();
        if [".mp4", ".mov", ".h264", ".h265", ".hevc"].iter().any(|ext| lower.ends_with(ext)) {
            let st = self.s.fs.stat(&c, &abs).map_err(|e| String::from(e.as_str()))?;
            if st.size > media::native::MAX_FILE as u64 { return Err(String::from("native video input exceeds 24 MiB")); }
        }
        let bytes = self.s.fs.read_file(&c, &abs).map_err(|e| String::from(e.as_str()))?;
        let size = bytes.len();
        let Some((_, image)) = PROGRAMS.iter().find(|(n, _)| *n == "mediad") else { return Err(String::from("the media decoder is not installed")) };
        if let Some(h) = self.s.host.hw.hda.as_mut() {
            if let Some(l) = runtime_pm::hda_wake(h) { serial::write_line(&l); }
            if h.running() { h.stop(); }
        }
        let pb = player::Playback::open(&abs, bytes, image, self.s.host.hw.hda.as_mut())?;
        serial::write_line(&format!("[ ok ] player: decoding in mediad (pid {}, uid {}, console/memory/messages only); it reads {} ({} KiB) while the desktop goes on", pb.pid(), player::MEDIA_UID, abs, size / 1024));
        // The details follow once mediad has read the file (`media_info_of`, from the event loop).
        let info = aurora_gfx::provider::MediaInfo { title: String::from(abs.rsplit('/').next().unwrap_or("")), video: String::from("Opening..."), audio: String::new(), output: String::new(), dur_ms: 0 };
        self.player = Some(pb);
        Ok(info)
    }
}

/// What the Player shows about a file `mediad` has read, and the log line for it.
fn media_info_of(pb: &player::Playback, hda: Option<&usnd::Hda>) -> aurora_gfx::provider::MediaInfo {
    let hda = hda.filter(|h| h.ready());
    let output = if pb.native_video() {
        if hda.is_some() && pb.native_audio() { String::from("Native software video, HD Audio clock") }
        else if pb.native_audio() { String::from("Native software video, no sound card, timer clock") }
        else { String::from("Native software video, timer clock") }
    }
        else { match &hda { Some(h) => format!("HD Audio, {}", h.pin_kind), None => String::from("No sound card, timer clock") } };
    let info = aurora_gfx::provider::MediaInfo { title: String::from(pb.path.rsplit('/').next().unwrap_or("")), video: pb.video_text(), audio: pb.audio_text(), output, dur_ms: pb.duration_ms() };
    serial::write_line(&format!("[ ok ] player: open {} ({} KiB): video [{}] audio [{}] -> {} , {} ms", pb.path, pb.size / 1024, info.video, info.audio, info.output, info.dur_ms));
    info
}

impl Kernel {
    fn power_off_now(&mut self) {
        serial::write_line("[ ok ] power off requested (ACPI S5)");
        if let Some(a) = &self.hw.acpi { a.power_off(); }
    }
    fn reboot_now(&mut self) -> ! {
        serial::write_line("[ ok ] restart requested");
        if let Some(a) = &self.hw.acpi { a.reset(); }
        arch::cpu::out8(0x64, 0xFE);
        loop { x86_64::instructions::hlt(); }
    }
}

/// Asks initd to stop its units before power off (1) or restart (2). False if there is nothing to wait for.
fn begin_shutdown(kind: u8) -> bool {
    let pid = proc::init_pid();
    if pid == 0 || !proc::alive(pid) { return false; }
    if SHUTDOWN.compare_exchange(0, kind, Ordering::SeqCst, Ordering::SeqCst).is_err() { return true; }
    SHUTDOWN_AT.store(arch::idt::TICKS.load(Ordering::Relaxed), Ordering::SeqCst);
    if !proc::kernel_send(pid, b"shutdown") { svclog!("[warn] initd: could not deliver shutdown; waiting {} ms", SHUTDOWN_GRACE_MS); }
    svclog!("[ ok ] {}: asking initd (pid {}) to stop every service first", if kind == 1 { "power off" } else { "restart" }, pid);
    true
}

const CRASH_DIR: &str = "/var/log/crash";
/// Crash files kept (reports and core files); the oldest go first.
const CRASH_KEEP: usize = 24;

/// Writes the crash reports of processes stopped by a fault to /var/log/crash/NNNN-program-pid.txt (numbered in
/// order, the newest 16 kept) and notes each in the kernel log.
fn write_crash_reports(s: &mut Sess) {
    let reports = proc::take_crashes();
    if reports.is_empty() { return; }
    let fs = &mut s.fs;
    let k = &Cred::KERNEL;
    if fs.stat(k, "/var/log").is_err() { let _ = fs.provision_dir("/var/log", 0, aurafs::Sphere::System); }
    if fs.stat(k, CRASH_DIR).is_err() { let _ = fs.provision_dir(CRASH_DIR, 0, aurafs::Sphere::System); }
    let mut names: Vec<String> = fs.list(k, CRASH_DIR).map(|v| v.into_iter().map(|l| l.name).collect()).unwrap_or_default();
    names.sort();
    let mut next = names.last().and_then(|n| n.get(..4)).and_then(|n| n.parse::<u32>().ok()).map_or(1, |n| n + 1);
    let at = rtc::read().with_offset(tz_offset_min()).iso();
    for proc::Crash { name, pid, report: text, core } in reports {
        let safe: String = name.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect();
        let stem = format!("{:04}-{}-{}", next % 10000, safe, pid);
        let file = format!("{}.txt", stem);
        next += 1;
        let path = format!("{}/{}", CRASH_DIR, file);
        // The core file goes beside the report, for `gdb <program> <core>`; a report is still written without it.
        let core_note = if core.is_empty() { String::new() } else {
            let cfile = format!("{}.core", stem);
            match fs.provision_file(&format!("{}/{}", CRASH_DIR, cfile), 0, aurafs::Sphere::System, aurafs::NodeKind::File, &core) {
                Ok(()) => { names.push(cfile.clone()); format!("core      {}/{} ({} KiB, ELF: gdb <program> <core>)\n", CRASH_DIR, cfile, core.len() / 1024) }
                Err(e) => format!("core      not written ({:?})\n", e),
            }
        };
        let body = format!("{}{}written   {}\n", text, core_note, at);
        match fs.provision_file(&path, 0, aurafs::Sphere::System, aurafs::NodeKind::File, body.as_bytes()) {
            Ok(()) => { klog!("[warn] crash: {} (pid {}) stopped by a fault; report in {}", name, pid, path); names.push(file); }
            Err(e) => klog!("[warn] crash: {} (pid {}) stopped by a fault; the report could not be written ({:?})", name, pid, e),
        }
        if TEST_SERIAL && !core_note.is_empty() { serial::write_line(&format!("crash| {}", core_note.trim_end())); }
        if TEST_SERIAL { for l in text.lines() { serial::write_line(&format!("crash| {}", l)); } }
    }
    names.sort();
    while names.len() > CRASH_KEEP { let old = names.remove(0); let _ = fs.remove(k, &format!("{}/{}", CRASH_DIR, old)); }
    let _ = fs.sync();
}

/// Hands queued service lines to logd, the owner of the services log. A line goes in messages of up to
/// `MSG_MAX` bytes: a `+` before each part that has more to follow, a `.` before the last. When logd's mailbox is
/// full the rest waits for the next pass, from where it stopped.
fn relay_service_log(logd: u32) {
    // A leaf lock: the lines are taken out, sent without it, and what logd had no room for goes back in front.
    let mut q = core::mem::take(&mut *SVC_LOG.lock());
    send_service_log(logd, &mut q);
    if q.is_empty() { return; }
    let mut now = SVC_LOG.lock();
    q.append(&mut now);
    *now = q;
}
fn send_service_log(logd: u32, q: &mut Vec<String>) {
    let room = sysabi::MSG_MAX - 1;
    while let Some(line) = q.first() {
        // At most 4 parts (logd's mailbox): longer lines are cut there.
        let bytes = &line.as_bytes()[..line.len().min(room * sysabi::MSG_DEPTH)];
        let mut at = SVC_RELAYED.load(Ordering::Relaxed).min(bytes.len());
        loop {
            let end = (at + room).min(bytes.len());
            let mut m = [0u8; sysabi::MSG_MAX];
            m[0] = if end < bytes.len() { b'+' } else { b'.' };
            m[1..1 + end - at].copy_from_slice(&bytes[at..end]);
            // Two of logd's four mailbox slots stay for its clients (`log` from configd and the rest).
            if !proc::kernel_send_leaving(logd, &m[..1 + end - at], 2) { SVC_RELAYED.store(at, Ordering::Relaxed); return; }
            at = end;
            if at >= bytes.len() { break; }
        }
        q.remove(0);
        SVC_RELAYED.store(0, Ordering::Relaxed);
    }
}

/// Where initd runs, logd owns /var/log/services.log: queued lines go to it, and wait while it is not running
/// (starting, or restarting). With `last` (power off, after initd stopped logd) and in images without initd,
/// the kernel appends them itself, moving a full log to services.log.1.
fn flush_service_log(s: &mut Sess, last: bool) {
    if proc::init_managed() && !last {
        if let Some(ld) = proc::init_service("logd") { relay_service_log(ld); }
        return;
    }
    let fs = &mut s.fs;
    let lines = core::mem::take(&mut *SVC_LOG.lock());
    // A line logd had only part of is written whole here (logd keeps no part of a line).
    SVC_RELAYED.store(0, Ordering::Relaxed);
    if lines.is_empty() { return; }
    let k = &Cred::KERNEL;
    let mut text = String::new();
    for l in &lines { text.push_str(l); text.push('\n'); }
    match fs.stat(k, SVC_LOG_PATH) {
        Ok(st) if st.size > SVC_LOG_MAX => {
            let old = String::from(SVC_LOG_OLD);
            if fs.stat(k, &old).is_ok() { let _ = fs.remove(k, &old); }
            let _ = fs.rename(k, SVC_LOG_PATH, &old);
            let _ = fs.provision_file(SVC_LOG_PATH, 0, aurafs::Sphere::System, aurafs::NodeKind::File, text.as_bytes());
        }
        Ok(_) => { let _ = fs.write_file(k, SVC_LOG_PATH, text.as_bytes(), true); }
        Err(_) => { let _ = fs.provision_file(SVC_LOG_PATH, 0, aurafs::Sphere::System, aurafs::NodeKind::File, text.as_bytes()); }
    }
    let _ = fs.sync();
}

/// Starts initd, the service manager, under the system account. At boot it is the first process (pid 1).
fn start_init() -> Option<u32> {
    let Some((_, img)) = PROGRAMS.iter().find(|(n, _)| *n == "initd") else { klog!("[fail] initd: not in /bin"); return None };
    match verified("initd", img).and_then(|elf| proc::spawn("initd", elf, proc::SERVICE_UID, "system")) {
        Ok(pid) => {
            proc::set_init(pid);
            svclog!("[ ok ] initd: service manager started as pid {} (user system, uid {})", pid, proc::SERVICE_UID);
            Some(pid)
        }
        Err(e) => { svclog!("[fail] initd: {}", e); None }
    }
}

fn start_shell(con: &mut Console) -> Option<u32> {
    if con.s.me.uid == 65534 { return None; }
    let img = PROGRAMS[0].1;
    let (uid, name) = (con.s.me.uid, con.s.me.name.clone());
    match verified("aush", img).and_then(|elf| proc::spawn("aush", elf, uid, &name)) {
        Ok(pid) => { serial::write_line(&format!("proc: spawned aush pid {} uid {} (user-mode shell)", pid, uid)); con.shell = pid; SHELL_PID.store(pid, Ordering::Relaxed); Some(pid) }
        Err(e) => { serial::write_line(&format!("[fail] aush: {}", e)); None }
    }
}

impl Console {
    /// Re-serves held requests after an answer (or when the person at the screen changes).
    fn replay_pending(&mut self, first: proc::CallReq) {
        let mut all = alloc::vec![first];
        all.extend(self.pending.drain(..).map(|p| p.req));
        for r in all { if proc::alive(r.pid) { let _ = serve(self, r); } }
    }

    /// Drops prompts for processes that ended, and refuses prompts nobody answered.
    fn prompt_housekeeping(&mut self, now_ms: u64) {
        self.pending.retain(|p| proc::alive(p.req.pid));
        self.once.retain(|(pid, _)| proc::alive(*pid));
        self.refused.retain(|(pid, _)| proc::alive(*pid));
        self.elev.retain(|e| proc::alive(e.req.pid));
        self.elev_refused.retain(|pid| proc::alive(*pid));
        if self.elev.front().is_some_and(|e| now_ms.saturating_sub(e.at) > PROMPT_TIMEOUT_MS) { self.refuse_elevation("no answer within 120 s"); }
        // Accounts `setuid` may switch to.
        let ids: Vec<u32> = self.s.accounts.iter().map(|a| a.uid).collect();
        if ids != self.account_ids {
            let list: Vec<(u32, &str)> = self.s.accounts.iter().map(|a| (a.uid, a.name.as_str())).collect();
            proc::set_accounts(&list);
            self.account_ids = ids;
        }
        if self.pending.front().is_some_and(|p| now_ms.saturating_sub(p.at) > PROMPT_TIMEOUT_MS) {
            serial::write_line("[warn] prompt: no answer within 120 s, refused");
            Provider::answer_prompt(self, aurora_gfx::provider::Answer::Deny);
        }
    }

    /// Refuses the elevation request at the front, and any later one from the same process.
    fn refuse_elevation(&mut self, why: &str) {
        let Some(e) = self.elev.pop_front() else { return };
        serial::write_line(&format!("[deny] elevate: {} (pid {}) refused: {}", e.program, e.req.pid, why));
        self.s.audit_denial(Some(&e.user), &format!("elevation refused: {} (pid {}): {}", e.program, e.req.pid, why));
        self.elev_refused.push(e.req.pid);
        self.answer_later(&e.req, &format!("{}{} {}", aurora_gfx::provider::style::ERR, proc::sysabi::Errno::Perm as i32, why));
    }

    /// `CALL_ELEVATE` from a program: refused at once, or held for the person at the screen.
    fn ask_elevation(&mut self, req: proc::CallReq, reason: &str, is_shell: bool) {
        use proc::sysabi::Errno;
        let program = proc::app_of(req.pid).map(|x| x.0).unwrap_or_default();
        let no = |con: &mut Console, e: Errno, why: &str| {
            serial::write_line(&format!("[deny] elevate: {} (pid {}): {}", program, req.pid, why));
            con.s.audit_denial(None, &format!("elevation refused: {} (pid {}): {}", program, req.pid, why));
            con.answer_later(&req, &format!("{}{} {}", aurora_gfx::provider::style::ERR, e as i32, why));
        };
        let me = self.s.me.uid;
        if req.uid == 0 { self.answer_later(&req, "ok"); return; }
        if is_shell { return no(self, Errno::Perm, "the shell signs in with `become admin`"); }
        if proc::is_app(req.pid) { return no(self, Errno::Perm, "installed apps cannot ask for admin rights"); }
        if proc::filtered(req.pid) { return no(self, Errno::Perm, "a process with a system-call filter cannot ask for admin rights"); }
        if proc::veil_of(req.pid).is_some() { return no(self, Errno::Perm, "a process with path limits cannot ask for admin rights"); }
        if req.uid != me || me == 65534 || proc::ids_of(req.pid).is_none_or(|(r, _, _)| r != me) {
            return no(self, Errno::Perm, "only the signed-in person's own programs can ask");
        }
        if self.elev_refused.contains(&req.pid) { return no(self, Errno::Perm, "already refused once; run the program again to ask"); }
        if self.elev.iter().any(|e| e.req.pid == req.pid) { return no(self, Errno::Again, "a request of this process is already waiting"); }
        if self.elev.len() >= 4 { return no(self, Errno::Again, "too many requests waiting"); }
        let reason: String = reason.chars().filter(|c| !c.is_control()).take(sysabi::ELEVATE_REASON_MAX).collect();
        let user = self.s.me.name.clone();
        serial::write_line(&format!("[ ok ] elevate: {} (pid {}) asks for admin rights: {}", program, req.pid, reason));
        self.s.audit(Some(&user), &format!("elevation asked: {} (pid {}): {}", program, req.pid, reason));
        self.elev.push_back(Elevation { req, program, user, reason, at: arch::idt::TICKS.load(Ordering::Relaxed) * 10, tries: 0 });
    }

    /// The signed-in person changed: nobody may answer for the previous user.
    fn drop_prompts(&mut self) {
        while !self.elev.is_empty() { self.refuse_elevation("the signed-in person changed"); }
        if let Some(first) = self.pending.pop_front() {
            self.refused.extend(self.pending.iter().map(|p| (p.req.pid, p.perm.0)));
            self.refused.push((first.req.pid, first.perm.0));
            self.replay_pending(first.req);
        }
    }
}

/// Where initd reads unit files from disk, besides the units built into it.
pub const UNIT_DIR: &str = "/Library/LaunchDaemons";
/// Whether a call's path argument names the unit folder or a file directly in it (absolute, no `..`).
fn unit_path(args: &[&str]) -> bool { unit_path_in(args, UNIT_DIR) }

fn unit_path_in(args: &[&str], dir: &str) -> bool {
    let p = args.first().copied().unwrap_or("");
    p == dir || p.strip_prefix(dir).and_then(|r| r.strip_prefix('/')).is_some_and(|n| !n.is_empty() && !n.contains('/') && n != "." && n != "..")
}

fn net_allowed(pid: u32) -> bool { proc::allow_of(pid) & sysabi::ALLOW_NET != 0 }
fn net_err(e: proc::sysabi::Errno, m: &str) -> String { format!("{}{} {}", aurora_gfx::provider::style::ERR, e as i32, m) }

/// `CALL_NET_OPEN`, `CALL_NET_RECV` and `CALL_NET_CLOSE`: (answer line, bytes). App permissions were checked
/// already; the filter and the connection's owner are checked here.
fn net_call(s: &mut Sess, pid: u32, id: u8, args: &[&str]) -> (String, Vec<u8>) {
    use proc::sysabi::Errno;
    let a = |i: usize| args.get(i).copied().unwrap_or("");
    if !net_allowed(pid) {
        serial::write_line(&format!("[deny] pid {}: network call {:#04x} outside its system-call filter", pid, id));
        return (net_err(Errno::Perm, "this program's filter has no network calls"), Vec::new());
    }
    let Some(n) = s.host.hw.nic.as_mut() else { return (net_err(Errno::Pipe, "no network adapter"), Vec::new()) };
    let num = |t: &str| t.parse::<u32>().ok();
    match id {
        sysabi::CALL_NET_OPEN => {
            let udp = match a(0) { "tcp" => false, "udp" => true, _ => return (net_err(Errno::Inval, "use tcp or udp"), Vec::new()) };
            let Some(port) = a(2).parse::<u16>().ok().filter(|p| *p != 0) else { return (net_err(Errno::Inval, "bad port"), Vec::new()) };
            if a(1) == "*" {
                return match n.sock_listen(pid, udp, port, s.me.admin) {
                    Ok(sid) => { serial::write_line(&format!("[ ok ] net: pid {} listening on {} port {} (connection {})", pid, a(0), port, sid)); (format!("ok {}", sid), Vec::new()) }
                    Err((e, m)) => (net_err(e, &m), Vec::new()),
                };
            }
            // Asking everyone on the network (multicast DNS) is `printd`'s, to find printers; for any other
            // program the group is a bad address, as every multicast address is.
            if udp && (a(1), port) == ("224.0.0.251", 5353) && pid == printport::pid() {
                return match n.sock_mdns(pid) {
                    Ok(sid) => (format!("ok {}", sid), Vec::new()),
                    Err((e, m)) => (net_err(e, &m), Vec::new()),
                };
            }
            match n.sock_open(pid, udp, a(1), port) {
                Ok((sid, to)) => { serial::write_line(&format!("[ ok ] net: pid {} opened {} {} (connection {})", pid, a(0), to, sid)); (format!("ok {}", sid), Vec::new()) }
                Err((e, m)) => (net_err(e, &m), Vec::new()),
            }
        }
        sysabi::CALL_NET_RECV => {
            let (Some(sid), Some(max)) = (num(a(0)), num(a(1))) else { return (net_err(Errno::Inval, "bad connection id or size"), Vec::new()) };
            match n.sock_recv(pid, sid, max as usize) {
                // A connection taken by a listener: its id and peer are the answer's bytes.
                Ok(("accepted", _, Some(x))) => (format!("ok {} accepted", x.len()), x.into_bytes()),
                Ok((st, d, Some(from))) => (format!("ok {} {} {}", d.len(), st, from), d),
                Ok((st, d, None)) => (format!("ok {} {}", d.len(), st), d),
                Err((e, m)) => (net_err(e, &m), Vec::new()),
            }
        }
        _ => {
            let Some(sid) = num(a(0)) else { return (net_err(Errno::Inval, "bad connection id"), Vec::new()) };
            match n.sock_close(pid, sid) { Ok(()) => (String::from("ok"), Vec::new()), Err((e, m)) => (net_err(e, &m), Vec::new()) }
        }
    }
}

/// Serves one `call` from a user process: runs the Aura call with the
/// process's own credentials and sends back the folder/user header + output.
/// Whether the program of `req` may read `path` (`SURF_PLAY`, ABI 1.22): its path limits, then, for an app,
/// its permissions, as for `CALL_OPEN` to read. No prompt is offered: an app asks for `files.read` there by
/// opening the file itself first.
fn play_allowed(con: &mut Console, req: &proc::CallReq, path: &str) -> Result<(), String> {
    let abs = con.s.abs(path);
    if let Some(v) = proc::veil_of(req.pid) {
        if !v.allows(&abs, apppkg::VEIL_READ) { return Err(String::from("that path is outside this program's limits")); }
    }
    let (app, declared) = proc::app_of(req.pid).unwrap_or_default();
    let (mut effective, blocked) = con.s.app_access(req.uid, &app, declared);
    for (p, m) in con.once.iter() { if *p == req.pid { effective = effective.or(apppkg::Perms(*m)); } }
    let home = con.s.me.home.clone();
    let caller = apppkg::Caller { app: &app, home: &home, declared: apppkg::Perms(declared), effective, blocked };
    let resolve = |p: &str| con.s.abs(p);
    match apppkg::check(&caller, aush::calls::READ, &[path], &resolve) {
        apppkg::Verdict::Allow => Ok(()),
        _ => {
            serial::write_line(&format!("[deny] pid {}: may not play {} (it cannot read it)", req.pid, abs));
            Err(format!("this program may not read {}", abs))
        }
    }
}

fn serve(con: &mut Console, req: proc::CallReq) -> Vec<Effect> {
    let d = &req.data;
    if d.is_empty() { proc::answer_call(&req, b"\0\x03call: empty request"); return Vec::new(); }
    let id = d[0];
    // Bytes written to an open file are not text: the request is the folder, the file number, then raw bytes.
    if id == sysabi::CALL_FWRITE {
        let mut it = d[1..].splitn(3, |&b| b == 0);
        let (_, fid, bytes) = (it.next(), it.next().unwrap_or(&[]), it.next().unwrap_or(&[]));
        let fid = String::from_utf8_lossy(fid).into_owned();
        // logd and devd write only files they opened, and they can open only their own (see `own_files`).
        let acc = if !own_files(&req).is_empty() { con.s.accounts.iter().find(|a| a.admin) } else { con.s.accounts.iter().find(|a| a.uid == req.uid) };
        let Some(acc) = acc.cloned() else { proc::answer_call(&req, b"\0\x03call: unknown account"); return Vec::new(); };
        let line = con.s.file_write(&mut con.files, req.pid, &fid, bytes).unwrap_or_else(|e| e);
        let body = format!("{}\n{}\n{}\n{}\0{}\n", con.s.cwd, acc.name, acc.home, if acc.admin { 1 } else { 0 }, line);
        proc::answer_call(&req, body.as_bytes());
        return Vec::new();
    }
    // Bytes sent on a network connection are not text either: the folder, the connection id, then raw bytes.
    if id == sysabi::CALL_NET_SEND {
        let mut it = d[1..].splitn(3, |&b| b == 0);
        let (_, sid, bytes) = (it.next(), it.next().unwrap_or(&[]), it.next().unwrap_or(&[]));
        let Some(acc) = con.s.accounts.iter().find(|a| a.uid == req.uid).cloned().or_else(|| printport::net_account(req.uid, req.pid, id)) else { proc::answer_call(&req, b"\0\x03call: unknown account"); return Vec::new(); };
        let sid = core::str::from_utf8(sid).ok().and_then(|t| t.parse::<u32>().ok());
        let line = match (net_allowed(req.pid), sid, con.s.host.hw.nic.as_mut()) {
            (false, _, _) => net_err(proc::sysabi::Errno::Perm, "this program's filter has no network calls"),
            (_, None, _) => net_err(proc::sysabi::Errno::Inval, "bad connection id"),
            (_, _, None) => net_err(proc::sysabi::Errno::Pipe, "no network adapter"),
            (true, Some(sid), Some(n)) => match n.sock_send(req.pid, sid, bytes) { Ok(k) => format!("ok {}", k), Err((e, m)) => net_err(e, &m) },
        };
        let body = format!("{}\n{}\n{}\n{}\0{}\n", con.s.cwd, acc.name, acc.home, if acc.admin { 1 } else { 0 }, line);
        proc::answer_call(&req, body.as_bytes());
        return Vec::new();
    }
    let text = String::from_utf8_lossy(&d[1..]).into_owned();
    let mut parts = text.split('\0');
    let cwd = String::from(parts.next().unwrap_or(""));
    let args: Vec<&str> = parts.collect();
    // The service account has no person behind it: initd alone may read the unit folder (its units on disk),
    // with an administrator's rights for those reads.
    let unit_read = req.uid == proc::SERVICE_UID && req.pid == proc::init_pid() && match id {
        sysabi::CALL_LIST => unit_path(&args),
        sysabi::CALL_OPEN => unit_path(&args) && args.get(1).copied() == Some("r"),
        // Only its own open files, and it can only have opened them for reading.
        sysabi::CALL_FREAD | sysabi::CALL_CLOSE => true,
        _ => false,
    };
    // logd, the owner of the services log, alike: that file and the older one, and its own open files; devd
    // its display choices.
    let logd_file = !own_files(&req).is_empty() && match id {
        sysabi::CALL_OPEN => args.first().is_some_and(|p| own_files(&req).contains(p)) && matches!(args.get(1).copied(), Some("r" | "w" | "a")),
        sysabi::CALL_FREAD | sysabi::CALL_CLOSE => true,
        _ => false,
    };
    let acc = if unit_read || logd_file { con.s.accounts.iter().find(|a| a.admin) } else { con.s.accounts.iter().find(|a| a.uid == req.uid) };
    // printd's network calls run under the print account, which has no other calls.
    let Some(acc) = acc.cloned().or_else(|| printport::net_account(req.uid, req.pid, id)) else {
        // Before setup there is no administrator, and nothing on disk to read.
        if unit_read { proc::answer_call(&req, format!("\0\x03{} {}: no such folder\n", proc::sysabi::Errno::NoEnt as i32, UNIT_DIR).as_bytes()); return Vec::new(); }
        proc::answer_call(&req, b"\0\x03call: unknown account"); return Vec::new();
    };
    let is_shell = (req.pid == con.shell || con.parked_shells.iter().any(|p| p.1 == req.pid)) && req.token == 0;
    if id == sysabi::CALL_ELEVATE {
        if req.token != 0 { proc::answer_call(&req, b"\0\x03call: elevation cannot be asked asynchronously"); return Vec::new(); }
        let reason = String::from(args.first().copied().unwrap_or(""));
        con.ask_elevation(req, &reason, is_shell);
        return Vec::new();
    }
    let saved = (con.s.me.clone(), con.s.cwd.clone());
    con.s.me = acc;
    if is_shell && con.fresh_cwd { con.fresh_cwd = false; con.s.cwd = con.s.me.home.clone(); }
    else if !cwd.is_empty() { con.s.cwd = cwd; }
    let mut deny = None;
    // Path limits (unveil, or an app's sandbox) come first: what lies outside them is not offered for a prompt.
    if deny.is_none() {
        if let Some(v) = proc::veil_of(req.pid) {
            let resolve = |p: &str| con.s.abs(p);
            let ok = match id {
                sysabi::CALL_UNWATCH | sysabi::CALL_FREAD | sysabi::CALL_CLOSE => true,
                sysabi::CALL_FLOCK | sysabi::CALL_WATCH => v.allows(&resolve(args.first().copied().unwrap_or(".")), apppkg::VEIL_READ),
                sysabi::CALL_OPEN | sysabi::CALL_LIST | sysabi::CALL_STAT => v.allows_call(checked_as(id, &args), &args[..args.len().min(1)], &resolve),
                _ => v.allows_call(id, &args, &resolve),
            };
            if !ok {
                serial::write_line(&format!("[deny] pid {}: call {:#04x} reaches a path outside its limits", req.pid, id));
                deny = Some(String::from("that path is outside this program's limits"));
            }
        }
    }
    // initd reading its units is checked by `unit_read` above, not as an app, and logd's services log by `logd_file`. agentd, the per-user service
    // manager (a system program, never an app package), may read the person's own ~/Library/LaunchAgents.
    let agent_read = !is_shell && !proc::is_app(req.pid) && proc::app_of(req.pid).is_some_and(|(n, _)| n == "agentd") && {
        let dir = format!("{}/Library/LaunchAgents", con.s.me.home);
        match id {
            sysabi::CALL_LIST => unit_path_in(&args, &dir),
            sysabi::CALL_OPEN => unit_path_in(&args, &dir) && args.get(1).copied() == Some("r"),
            sysabi::CALL_FREAD | sysabi::CALL_CLOSE => true,
            _ => false,
        }
    };
    // printd's network calls are the system's, granted by its sandbox (ALLOW_NET), not an app's permission.
    let print_net = printport::net_account(req.uid, req.pid, id).is_some();
    if !is_shell && !unit_read && !logd_file && !agent_read && !print_net && deny.is_none() {
        let (app, declared) = proc::app_of(req.pid).unwrap_or_default();
        let (mut effective, blocked) = con.s.app_access(req.uid, &app, declared);
        for (p, m) in con.once.iter() { if *p == req.pid { effective = effective.or(apppkg::Perms(*m)); } }
        let home = con.s.me.home.clone();
        let caller = apppkg::Caller { app: &app, home: &home, declared: apppkg::Perms(declared), effective, blocked };
        let resolve = |p: &str| con.s.abs(p);
        // Locks and watches need what reading the file needs; ending a watch needs nothing.
        let verdict = match id {
            sysabi::CALL_UNWATCH | sysabi::CALL_FREAD | sysabi::CALL_CLOSE => apppkg::Verdict::Allow,
            sysabi::CALL_FLOCK | sysabi::CALL_WATCH => apppkg::check(&caller, aush::calls::READ, &args[..args.len().min(1)], &resolve),
            sysabi::CALL_OPEN | sysabi::CALL_LIST | sysabi::CALL_STAT => apppkg::check(&caller, checked_as(id, &args), &args[..args.len().min(1)], &resolve),
            _ => apppkg::check(&caller, id, &args, &resolve),
        };
        // A file dropped on the program's window (ABI 1.23) may be read once, whatever its permissions say:
        // opening it for reading uses the grant up; a stat of it does not.
        let reads = matches!(id, sysabi::CALL_STAT) || (id == sysabi::CALL_OPEN && open_as(&args) == aush::calls::READ) || id == aush::calls::READ;
        let verdict = if verdict != apppkg::Verdict::Allow && reads && args.len() >= 1
            && surface::drop_grant(req.pid, &con.s.abs(args[0]), id != sysabi::CALL_STAT) {
            serial::write_line(&format!("[ ok ] app {} pid {}: reads {} (dropped on its window, once)", app, req.pid, con.s.abs(args[0])));
            apppkg::Verdict::Allow
        } else { verdict };
        if verdict == apppkg::Verdict::Allow && !app.is_empty() {
            // A program's own data folders are made on first use, as the user (the folders above them included).
            let paths: Vec<String> = args.iter().map(|a| con.s.abs(a)).collect();
            for top in [apppkg::support_dir(&home, &app), apppkg::prefs_dir(&home, &app)] {
                if !paths.iter().any(|p| *p == top || p.starts_with(&format!("{}/", top))) { continue; }
                let cred = Cred { uid: con.s.me.uid, admin: false };
                let (parent, _) = top.rsplit_once('/').unwrap_or((&top, ""));
                for d in [format!("{}/Library", home), String::from(parent), top.clone()] {
                    if con.s.fs.stat(&cred, &d).is_err() && con.s.fs.make_dir(&cred, &d).is_ok() { serial::write_line(&format!("[ ok ] app {}: made {}", app, d)); }
                }
            }
        }
        deny = match verdict {
            apppkg::Verdict::Allow => None,
            apppkg::Verdict::NeedsPermission(p) => {
                let declined = con.refused.iter().any(|(pid, m)| *pid == req.pid && *m == p.0);
                // Ask the person at the screen. Only the signed-in user's own apps can ask, and only once per process and permission.
                if !declined && req.uid == saved.0.uid && saved.0.uid != 65534 {
                    // What exactly: the first path the call names, else the call; and the program, if it is not the app itself.
                    let mut detail = if apppkg::file_args(id) > 0 && !args.is_empty() { con.s.abs(args[0]) }
                        else { aush::calls::def(id).map(|d| format!("`{}`", d.name)).unwrap_or_default() };
                    if let Some(prog) = proc::name_of(req.pid).filter(|n| *n != app) {
                        if !detail.is_empty() { detail.push_str(", "); }
                        detail.push_str(&format!("asked by {}, which it started", prog));
                    }
                    serial::write_line(&format!("[ ok ] prompt: {} asks to {} (pid {}; {})", app, p.describe(), req.pid, detail));
                    con.pending.push_back(Pending { req, perm: p, app, at: arch::idt::TICKS.load(Ordering::Relaxed) * 10, detail });
                    con.s.me = saved.0; con.s.cwd = saved.1;
                    return Vec::new();
                }
                serial::write_line(&format!("[deny] app {} pid {}: call {:#04x} needs {}", app, req.pid, id, p.name()));
                Some(if declined { format!("app {} was refused {}; run it again to be asked", app, p.name()) } else { format!("app {} needs {}; the user can allow it with `permit {} {}`", app, p.name(), app, p.name()) })
            }
            apppkg::Verdict::Blocked(p) => { serial::write_line(&format!("[deny] app {} pid {}: call {:#04x} blocked by system policy: {}", app, req.pid, id, p.name())); Some(format!("app {} is blocked from using {} by the administrator", app, p.name())) }
            apppkg::Verdict::Forbidden => { serial::write_line(&format!("[deny] app {} pid {}: call {:#04x} is not available to apps", app, req.pid, id)); Some(format!("app {} may not make call {:#04x}", app, id)) }
            apppkg::Verdict::ProtectedPath => { serial::write_line(&format!("[deny] app {} pid {}: call {:#04x} touches a protected folder", app, req.pid, id)); Some(format!("app {} may not touch system folders or other apps' data", app)) }
        };
        if deny.is_some() { APP_DENIALS.fetch_add(1, Ordering::Relaxed); }
    }
    if let Some(m) = &deny {
        let prog = proc::app_of(req.pid).map(|x| x.0).unwrap_or_default();
        con.s.audit_denial(None, &format!("{} (pid {}) call {:#04x} refused: {}", prog, req.pid, id, m));
    }
    // Another process's exclusive lock refuses changes to the file through the file service.
    if deny.is_none() {
        use aush::calls as k;
        let targets: &[&str] = match id {
            k::PUT | k::ADD | k::DROP | k::NEW | k::SHARE | k::SEAL | k::TAG | k::ALLOW | k::SHRED => &args[..args.len().min(1)],
            sysabi::CALL_OPEN if open_as(&args) == k::PUT => &args[..args.len().min(1)],
            k::MOVE => &args[..args.len().min(2)],
            k::DUP => args.get(1..2).unwrap_or(&[]),
            _ => &[],
        };
        for a in targets {
            let p = con.s.abs(a);
            if let Some(holder) = con.locks.write_blocked(&p, req.pid) { deny = Some(format!("{} is locked by process {}", p, holder)); }
        }
    }
    // A program's own log (`applog <text>`): the kernel names the log after the calling app, so an app cannot
    // write another's. `show` and `list` go on as ordinary calls (reading ~/Library needs files.read).
    if deny.is_none() && id == aush::calls::APPLOG && !args.is_empty() && !matches!(args[0], "show" | "list") {
        let app = proc::app_of(req.pid).map(|a| a.0).unwrap_or_default();
        let words = if args[0] == "line" { &args[1..] } else { &args[..] };
        let line = match con.s.applog_append(&app, req.pid, &words.join(" ")) {
            Ok(()) if is_shell => String::from("applog: logged"),
            Ok(()) => String::from("ok"),
            Err(e) if is_shell => format!("{}applog: {}", aurora_gfx::provider::style::ERR, e),
            Err(e) => net_err(proc::sysabi::Errno::Inval, &e),
        };
        con.answer_later(&req, &line);
        if !is_shell { con.s.me = saved.0; con.s.cwd = saved.1; }
        return Vec::new();
    }
    // Waiting for connections (ABI 1.24): answered now when one is ready, else held (`net_waits_step`).
    if deny.is_none() && id == sysabi::CALL_NET_WAIT {
        use drivers::stack::ipc as ni;
        let ms = args.first().and_then(|m| m.parse::<u32>().ok()).filter(|m| *m <= sysabi::NET_WAIT_MAX_MS);
        let want = match args.get(1).copied() { Some("r") => Some(ni::READY_READ), Some("w") => Some(ni::READY_WRITE), Some("rw") => Some(ni::READY_READ | ni::READY_WRITE), _ => None };
        let ids: Option<Vec<u32>> = args.get(2..).unwrap_or(&[]).iter().map(|t| t.parse::<u32>().ok()).collect();
        let (Some(ms), Some(want), Some(ids)) = (ms, want, ids.filter(|v| !v.is_empty() && v.len() <= sysabi::NET_OPEN_MAX)) else {
            con.answer_later(&req, &net_err(proc::sysabi::Errno::Inval, "usage: ms (at most 60000), r|w|rw, then 1 to 8 connection ids"));
            if !is_shell { con.s.me = saved.0; con.s.cwd = saved.1; }
            return Vec::new();
        };
        let ready = if !net_allowed(req.pid) { Err((proc::sysabi::Errno::Perm, String::from("this program's filter has no network calls"))) }
            else { match con.s.host.hw.nic.as_mut() { None => Err((proc::sysabi::Errno::Pipe, String::from("no network adapter"))), Some(n) => n.sock_poll(req.pid, &ids).map_err(|e| (proc::sysabi::Errno::Pipe, e)) } };
        match ready {
            Err((e, m)) => con.answer_later(&req, &net_err(e, &m)),
            Ok(r) => match net_wait_answer(&ids, &r, want) {
                Some(line) => con.answer_later(&req, &line),
                None if ms == 0 => con.answer_later(&req, "ok 0"),
                None => {
                    let until_ms = arch::idt::TICKS.load(Ordering::Relaxed) * 10 + ms as u64;
                    con.net_waits.push(NetWait { req, ids, want, until_ms });
                }
            },
        }
        if !is_shell { con.s.me = saved.0; con.s.cwd = saved.1; }
        return Vec::new();
    }
    let file_call = matches!(id, sysabi::CALL_FLOCK | sysabi::CALL_WATCH | sysabi::CALL_UNWATCH | sysabi::CALL_OPEN | sysabi::CALL_FREAD | sysabi::CALL_CLOSE | sysabi::CALL_LIST | sysabi::CALL_STAT
        | sysabi::CALL_NET_OPEN | sysabi::CALL_NET_RECV | sysabi::CALL_NET_CLOSE);
    // Network connections (ABI 1.16): the answer line, and for a receive the raw bytes after it.
    if deny.is_none() && matches!(id, sysabi::CALL_NET_OPEN | sysabi::CALL_NET_RECV | sysabi::CALL_NET_CLOSE) {
        let (line, bytes) = net_call(&mut con.s, req.pid, id, &args);
        let mut body = format!("{}\n{}\n{}\n{}\0{}\n", con.s.cwd, con.s.me.name, con.s.me.home, if con.s.me.admin { 1 } else { 0 }, line).into_bytes();
        body.extend_from_slice(&bytes);
        proc::answer_call(&req, &body);
        if !is_shell { con.s.me = saved.0; con.s.cwd = saved.1; }
        return Vec::new();
    }
    // Byte-stream files: the answer line, and for a read the raw bytes after it.
    if deny.is_none() && matches!(id, sysabi::CALL_OPEN | sysabi::CALL_FREAD | sysabi::CALL_CLOSE | sysabi::CALL_LIST | sysabi::CALL_STAT) {
        let a = |i: usize| args.get(i).copied().unwrap_or("");
        let (line, bytes) = match id {
            sysabi::CALL_OPEN => (con.s.file_open(&mut con.files, req.pid, a(0), a(1)).unwrap_or_else(|e| e), Vec::new()),
            sysabi::CALL_FREAD => con.s.file_read(&mut con.files, req.pid, a(0), a(1), a(2)).unwrap_or_else(|e| (e, Vec::new())),
            sysabi::CALL_LIST => con.s.file_list(a(0)).unwrap_or_else(|e| (e, Vec::new())),
            sysabi::CALL_STAT => con.s.file_stat(a(0)).unwrap_or_else(|e| (e, Vec::new())),
            _ => {
                // Another process's exclusive lock still refuses the store.
                let path = con.files.open.iter().find(|o| o.pid == req.pid && a(0).parse() == Ok(o.id) && o.write.is_some()).map(|o| o.path.clone());
                match path.filter(|_| a(1) != "drop").and_then(|p| con.locks.write_blocked(&p, req.pid).map(|h| (p, h))) {
                    Some((p, h)) => (format!("{}{} {} is locked by process {}", aurora_gfx::provider::style::ERR, proc::sysabi::Errno::Again as i32, p, h), Vec::new()),
                    None => (con.s.file_close(&mut con.files, req.pid, a(0), a(1) == "drop").unwrap_or_else(|e| e), Vec::new()),
                }
            }
        };
        let mut body = format!("{}\n{}\n{}\n{}\0{}\n", con.s.cwd, con.s.me.name, con.s.me.home, if con.s.me.admin { 1 } else { 0 }, line).into_bytes();
        body.extend_from_slice(&bytes);
        proc::answer_call(&req, &body);
        if !is_shell { con.s.me = saved.0; con.s.cwd = saved.1; }
        return Vec::new();
    }
    let r = if let Some(m) = deny {
            // Lock and watch answers start with the errno number.
            let code = if file_call { format!("{} ", proc::sysabi::Errno::Acces as i32) } else { String::new() };
            Run { lines: alloc::vec![format!("{}{}call: {}", aurora_gfx::provider::style::ERR, code, m)], ..Run::default() }
        }
        else if matches!(id, sysabi::CALL_FLOCK | sysabi::CALL_WATCH | sysabi::CALL_UNWATCH) {
            match file_service(con, &req, id, &args) {
                Some(line) => Run { lines: alloc::vec![line], ..Run::default() },
                // A lock that has to wait: the caller stays in its call until it is granted or times out.
                None => { con.s.me = saved.0; con.s.cwd = saved.1; return Vec::new(); }
            }
        }
        else if id == 0xFF { Run::default() } else { con.s.call(id, &args) };
    let mut body = format!("{}\n{}\n{}\n{}\0", con.s.cwd, con.s.me.name, con.s.me.home, if con.s.me.admin { 1 } else { 0 });
    for l in &r.lines { body.push_str(l); body.push('\n'); }
    // A changed account (`become`) moves the caller with it; initd's borrowed rights for the unit folder never do.
    if con.s.me.uid != req.uid && !unit_read {
        if is_shell { con.queue.clear(); }
        proc::set_user(req.pid, con.s.me.uid, &con.s.me.name.clone());
    }
    proc::answer_call(&req, body.as_bytes());
    if is_shell { r.effects } else { con.s.me = saved.0; con.s.cwd = saved.1; Vec::new() }
}

/// The call a byte-stream open is checked as: `read` for `r`, `put` for `w` and `a`.
fn open_as(args: &[&str]) -> u8 { if args.get(1).copied() == Some("r") { aush::calls::READ } else { aush::calls::PUT } }

/// The shell call a data request is checked as: `look` for a listing, `info` for a stat, and for an open what
/// `open_as` says.
fn checked_as(id: u8, args: &[&str]) -> u8 {
    match id { sysabi::CALL_LIST => aush::calls::LOOK, sysabi::CALL_STAT => aush::calls::INFO, _ => open_as(args) }
}

/// File locks and watches for `serve`: the answer line, or None when the lock request waits.
fn file_service(con: &mut Console, req: &proc::CallReq, id: u8, args: &[&str]) -> Option<String> {
    use proc::sysabi::Errno;
    let fail = |e: Errno, why: &str| Some(format!("{}{} {}", aurora_gfx::provider::style::ERR, e as i32, why));
    let ok = Some(String::from("ok"));
    let cred = con.s.cred();
    let fs_fail = |e: aurafs::FsError| match e {
        aurafs::FsError::NotFound => fail(Errno::NoEnt, "no such file or folder"),
        aurafs::FsError::Denied => fail(Errno::Acces, "access denied"),
        e => fail(Errno::Inval, e.as_str()),
    };
    match id {
        sysabi::CALL_FLOCK => {
            let (Some(path), Some(mode)) = (args.first(), args.get(1)) else { return fail(Errno::Inval, "usage: path sh|ex|un timeout") };
            let path = con.s.abs(path);
            if *mode == "un" { return if con.locks.unlock(&path, req.pid) { ok } else { fail(Errno::Inval, "not locked by this process") }; }
            let exclusive = match *mode { "ex" => true, "sh" => false, _ => return fail(Errno::Inval, "mode is sh, ex or un") };
            if let Err(e) = con.s.fs.stat(&cred, &path) { return fs_fail(e); }
            // A process that ended let go of its locks, even before the next housekeeping pass.
            for pid in con.locks.pids() { if !proc::alive(pid) { con.locks.release(pid); } }
            let Some(timeout) = args.get(2).map_or(Some(0), |t| t.parse::<i64>().ok()) else { return fail(Errno::Inval, "timeout is a number of ms") };
            match con.locks.try_lock(&path, req.pid, exclusive) {
                Ok(()) => ok,
                Err(fslock::Refused::Limit) => fail(Errno::Again, "too many locks"),
                Err(fslock::Refused::Busy(p)) if timeout == 0 => fail(Errno::Again, &format!("held by process {}", p)),
                Err(fslock::Refused::Busy(_)) => {
                    let now = arch::idt::TICKS.load(Ordering::Relaxed) * 10;
                    let deadline = if timeout < 0 { u64::MAX } else { now.saturating_add(timeout as u64) };
                    con.locks.wait(fslock::Waiter { req: req.clone(), path, pid: req.pid, exclusive, deadline });
                    None
                }
            }
        }
        sysabi::CALL_WATCH => {
            let (Some(path), Some(h)) = (args.first(), args.get(1).and_then(|h| h.parse::<u32>().ok())) else { return fail(Errno::Inval, "usage: path handle [r]") };
            let path = con.s.abs(path);
            if con.s.fs.mount_of(&path).is_some() || path == "/media" { return fail(Errno::Inval, "only the AuraFS system volume can be watched"); }
            if let Err(e) = con.s.fs.stat(&cred, &path) { return fs_fail(e); }
            let Some(group) = proc::group_of(req.pid) else { return fail(Errno::Srch, "no such process") };
            if !chan::is_message(group, h) { return fail(Errno::BadF, "not a message channel end of this process"); }
            let recursive = args.get(2).is_some_and(|f| f.contains('r'));
            let first = con.watches.list.is_empty();
            let w = fslock::Watch { pid: req.pid, group, handle: h, uid: cred.uid, admin: cred.admin, path, recursive, overflow: false };
            if con.watches.add(w).is_err() { return fail(Errno::Again, "too many watches"); }
            if first { con.s.fs.root.track_changes(true); }
            ok
        }
        _ => {
            let Some(h) = args.first().and_then(|h| h.parse::<u32>().ok()) else { return fail(Errno::Inval, "usage: handle [path]") };
            let path = args.get(1).map(|p| con.s.abs(p));
            let n = con.watches.remove(req.pid, h, path.as_deref());
            if con.watches.list.is_empty() { con.s.fs.root.track_changes(false); }
            if n == 0 { fail(Errno::NoEnt, "no such watch") } else { ok }
        }
    }
}

impl Console {
    /// Answers a held file-service request with one line, after the usual header.
    fn answer_later(&self, req: &proc::CallReq, line: &str) {
        // printd's held network waits are answered under the print account (it has no other calls to hold).
        let print = printport::net_account(req.uid, req.pid, sysabi::CALL_NET_WAIT);
        let Some(acc) = self.s.accounts.iter().find(|a| a.uid == req.uid).or(print.as_ref()) else { return };
        let body = format!("{}\n{}\n{}\n{}\0{}\n", acc.home, acc.name, acc.home, if acc.admin { 1 } else { 0 }, line);
        proc::answer_call(req, body.as_bytes());
    }

    /// Held `CALL_NET_WAIT` calls: looked at again once per 10 ms tick; answered when a connection they want is
    /// ready or their time passes, dropped when their process ended.
    fn net_waits_step(&mut self, now_ms: u64) {
        if self.net_waits.is_empty() || now_ms == self.net_waits_ms { return; }
        self.net_waits_ms = now_ms;
        self.net_waits.retain(|w| proc::alive(w.req.pid));
        let waits = core::mem::take(&mut self.net_waits);
        for w in waits {
            let ready = self.s.host.hw.nic.as_mut().map(|n| n.sock_poll(w.req.pid, &w.ids));
            match ready {
                Some(Ok(r)) => match net_wait_answer(&w.ids, &r, w.want) {
                    Some(line) => self.answer_later(&w.req, &line),
                    None if now_ms >= w.until_ms => self.answer_later(&w.req, "ok 0"),
                    None => self.net_waits.push(w),
                },
                Some(Err(e)) => self.answer_later(&w.req, &net_err(proc::sysabi::Errno::Pipe, &e)),
                None => self.answer_later(&w.req, &net_err(proc::sysabi::Errno::Pipe, "no network adapter")),
            }
        }
    }

    /// Locks of processes that ended, waiting locks granted or timed out, and change notices.
    fn files_housekeeping(&mut self, now_ms: u64) {
        for pid in self.locks.pids() { if !proc::alive(pid) { self.locks.release(pid); } }
        if !self.files.open.is_empty() || !self.files.level.is_empty() { self.files.reap(proc::alive); }
        // Network connections of processes that ended are closed.
        if let Some(n) = self.s.host.hw.nic.as_mut() { if n.socks().iter().any(|x| !proc::alive(x.1)) { n.sock_reap(); } }
        self.net_waits_step(now_ms);
        let (granted, expired) = self.locks.service(now_ms);
        for r in granted { self.answer_later(&r, "ok"); }
        for (r, e) in expired {
            let why = match e { fslock::Refused::Busy(p) => format!("still held by process {} when the timeout passed", p), fslock::Refused::Limit => String::from("too many locks") };
            self.answer_later(&r, &format!("{}{} {}", aurora_gfx::provider::style::ERR, proc::sysabi::Errno::Again as i32, why));
        }
        if self.watches.list.is_empty() { return; }
        self.watches.list.retain(|w| proc::alive(w.pid));
        let (changes, lost) = self.s.fs.root.take_changes();
        if lost { for w in &mut self.watches.list { w.overflow = true; } }
        let mut dead: Vec<(u32, u32)> = Vec::new();
        for w in &mut self.watches.list {
            if w.overflow {
                match proc::notify(w.group, w.handle, &fslock::event(sysabi::FSW_OVERFLOW, 0, &w.path)) {
                    Ok(true) => w.overflow = false,
                    Ok(false) => continue,
                    Err(_) => { dead.push((w.pid, w.handle)); continue; }
                }
            }
            let cred = Cred { uid: w.uid, admin: w.admin };
            for c in changes.iter().filter(|c| fslock::matches(&w.path, w.recursive, &c.path)) {
                // Only nodes the watcher may read, reached through folders it may walk.
                if !aurafs::AuraFs::<Disk>::can_read(&cred, &c.node) { continue; }
                let parent = c.path.rsplit_once('/').map(|(p, _)| if p.is_empty() { "/" } else { p }).unwrap_or("/");
                if c.path != w.path && self.s.fs.root.stat(&cred, parent).is_err() { continue; }
                match proc::notify(w.group, w.handle, &fslock::event(c.kind as u8, c.cookie, &c.path)) {
                    Ok(true) => {}
                    Ok(false) => { w.overflow = true; break; }
                    Err(_) => { dead.push((w.pid, w.handle)); break; }
                }
            }
        }
        for (pid, h) in dead { self.watches.remove(pid, h, None); }
        if self.watches.list.is_empty() { self.s.fs.root.track_changes(false); }
    }
}

pub fn cpu_vendor() -> String {
    let r = core::arch::x86_64::__cpuid(0);
    let mut s = String::new();
    for w in [r.ebx, r.edx, r.ecx] { for b in w.to_le_bytes() { s.push(b as char); } }
    s
}

/// A disk the kernel could not find: AuraFS lives in RAM for this boot.
struct Volatile(aurafs::RamDisk);
impl BlockDevice for Volatile {
    fn block_count(&self) -> u64 { self.0.block_count() }
    fn read_block(&mut self, n: u64, b: &mut [u8]) -> Result<(), aurafs::FsError> { self.0.read_block(n, b) }
    fn write_block(&mut self, n: u64, b: &[u8]) -> Result<(), aurafs::FsError> { self.0.write_block(n, b) }
    fn flush(&mut self) -> Result<(), aurafs::FsError> { Ok(()) }
}
enum Dev { Ata(ata::Ata), User(ublk::UserBlock), Ram(Volatile) }
macro_rules! each { ($s:expr, $d:ident => $e:expr) => { match $s { Dev::Ata($d) => $e, Dev::User($d) => $e, Dev::Ram($d) => $e } }; }
/// A disk with the block cache in front of it (none for a RAM volume).
pub(crate) struct Disk { dev: Dev, cache: Option<aurafs::cache::BlockCache> }
impl Disk {
    fn new(dev: Dev) -> Disk {
        let cache = if matches!(dev, Dev::Ram(_)) { None } else { Some(aurafs::cache::BlockCache::new(bcache_target())) };
        Disk { dev, cache }
    }
}
impl BlockDevice for Dev {
    fn block_count(&self) -> u64 { each!(self, d => d.block_count()) }
    fn read_block(&mut self, n: u64, b: &mut [u8]) -> Result<(), aurafs::FsError> { each!(self, d => d.read_block(n, b)) }
    fn write_block(&mut self, n: u64, b: &[u8]) -> Result<(), aurafs::FsError> { each!(self, d => d.write_block(n, b)) }
    fn flush(&mut self) -> Result<(), aurafs::FsError> { each!(self, d => d.flush()) }
    fn max_run(&self) -> usize { each!(self, d => d.max_run()) }
    fn discard(&mut self, n: u64, count: u64) -> Result<(), aurafs::FsError> { each!(self, d => d.discard(n, count)) }
    fn health(&mut self) -> Option<Vec<String>> {
        match self { Dev::User(d) => d.health(), Dev::Ata(_) | Dev::Ram(_) => None }
    }
    fn read_blocks(&mut self, n: u64, b: &mut [u8]) -> Result<(), aurafs::FsError> {
        let io = telemetry::BlockIo::begin(!matches!(self, Dev::Ram(_)));
        each!(self, d => d.read_blocks(n, b))?;
        io.complete(b.len(), false);
        BC_DEV_READS.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }
}

/// Block cache counters across all disks, for `mem_stat` (ABI 1.7).
static BC_HITS: AtomicU64 = AtomicU64::new(0);
static BC_MISSES: AtomicU64 = AtomicU64::new(0);
static BC_AHEAD: AtomicU64 = AtomicU64::new(0);
static BC_AHEAD_USED: AtomicU64 = AtomicU64::new(0);
static BC_BLOCKS: AtomicU64 = AtomicU64::new(0);
static BC_DEV_READS: AtomicU64 = AtomicU64::new(0);
/// The block cache's capacity, in blocks, from free kernel memory: an eighth of what is free, between 64 blocks
/// (256 KiB) and 8192 (32 MiB). It shrinks as programs take memory and grows back when they let it go.
fn bcache_target() -> usize {
    let (used, total) = heap::stats();
    (total.saturating_sub(used) / aurafs::BLOCK / 8).clamp(64, 8192)
}
/// Copies one cache's counters into the totals (each disk adds what changed since its last report).
fn bcache_report(before: aurafs::cache::Stats, after: aurafs::cache::Stats, len_before: usize, len_after: usize) {
    BC_HITS.fetch_add(after.hits - before.hits, Ordering::Relaxed);
    BC_MISSES.fetch_add(after.misses - before.misses, Ordering::Relaxed);
    BC_AHEAD.fetch_add(after.ahead - before.ahead, Ordering::Relaxed);
    BC_AHEAD_USED.fetch_add(after.ahead_used - before.ahead_used, Ordering::Relaxed);
    if len_after >= len_before { BC_BLOCKS.fetch_add((len_after - len_before) as u64, Ordering::Relaxed); } else { BC_BLOCKS.fetch_sub((len_before - len_after) as u64, Ordering::Relaxed); }
}
/// (hits, misses, blocks read ahead, read-ahead blocks used, blocks held, device read requests).
pub fn bcache_stats() -> [u64; 6] {
    [BC_HITS.load(Ordering::Relaxed), BC_MISSES.load(Ordering::Relaxed), BC_AHEAD.load(Ordering::Relaxed),
     BC_AHEAD_USED.load(Ordering::Relaxed), BC_BLOCKS.load(Ordering::Relaxed), BC_DEV_READS.load(Ordering::Relaxed)]
}
fn onoff(b: bool) -> &'static str { if b { "on" } else { "off (CPU lacks it)" } }
fn has_rdrand() -> bool { core::arch::x86_64::__cpuid(1).ecx & (1 << 30) != 0 }

/// Bytes the firmware's RNG protocol gave the entropy pool at boot (0: none).
static FW_RNG: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// Stirs 64 bytes from EFI_RNG_PROTOCOL into the pool, if the firmware has it; returns how many.
fn firmware_entropy() -> u64 {
    use uefi::proto::rng::Rng;
    let Ok(h) = uefi::boot::get_handle_for_protocol::<Rng>() else { return 0 };
    let Ok(mut rng) = uefi::boot::open_protocol_exclusive::<Rng>(h) else { return 0 };
    let mut buf = [0u8; 64];
    if rng.get_rng(None, &mut buf).is_err() { return 0; }
    for c in buf.chunks_exact(8) { entropy::add(u64::from_le_bytes(c.try_into().unwrap())); }
    buf.fill(0);
    64
}

/// A random word before the generator is seeded (KASLR, the heap cookie): the CPU generator mixed with the
/// pool, or the pool alone after collecting its boot jitter samples.
fn boot_entropy() -> u64 {
    if let Some(w) = entropy::word() { return w; }
    entropy::prime();
    entropy::word().unwrap_or_else(entropy::pool_word)
}

/// Prefer the CPU's seed instruction; a supported CPU random instruction is
/// also accepted. Failure is explicit and never replaced by a timer value.
pub(crate) fn hardware_entropy() -> Option<u64> {
    let max_leaf = core::arch::x86_64::__cpuid(0).eax;
    if max_leaf >= 7 && core::arch::x86_64::__cpuid_count(7, 0).ebx & (1 << 18) != 0 {
        for _ in 0..64 {
            let (v, ok): (u64, u8);
            // SAFETY: the CPU reports the instruction; it only writes the two registers named.
            unsafe { core::arch::asm!("rdseed {0}", "setc {1}", out(reg) v, out(reg_byte) ok) };
            if ok == 1 { return Some(v); }
            core::hint::spin_loop();
        }
    }
    if has_rdrand() {
        for _ in 0..10 {
            let (v, ok): (u64, u8);
            // SAFETY: the CPU reports the instruction; it only writes the two registers named.
            unsafe { core::arch::asm!("rdrand {0}", "setc {1}", out(reg) v, out(reg_byte) ok) };
            if ok == 1 { return Some(v); }
            core::hint::spin_loop();
        }
    }
    None
}

/// Requests to the HTTP server, answered from `/public` as an anonymous
/// user: AuraFS itself refuses anything Private, and paths are confined to
/// `/public` after normalisation, so `..` cannot climb out.
fn http_public(fs: &mut aurafs::AuraFs<Disk>, raw: &str) -> drivers::stack::Reply {
    const TXT: &str = "text/plain; charset=utf-8";
    let anon = Cred { uid: 65534, admin: false };
    let path = raw.split(['?', '#']).next().unwrap_or("/");
    let mut dec = Vec::new();
    let b = path.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 3 <= b.len() {
            if let Some(v) = core::str::from_utf8(&b[i + 1..i + 3]).ok().and_then(|h| u8::from_str_radix(h, 16).ok()) { dec.push(v); i += 3; continue; }
        }
        dec.push(b[i]); i += 1;
    }
    let rel = String::from_utf8_lossy(&dec).into_owned();
    let full = aurafs::normalize("/public", rel.trim_start_matches('/'));
    if full != "/public" && !full.starts_with("/public/") { return (403, TXT, b"outside /public\n".to_vec()); }
    // Visitors have public clearance: anything labelled above it is not there for them.
    if aush::mac::label_on(fs, &full) > 0 { return (404, TXT, b"not found\n".to_vec()); }
    let st = match fs.stat(&anon, &full) { Ok(s) => s, Err(_) => return (404, TXT, b"not found\n".to_vec()) };
    if st.kind == aurafs::NodeKind::Dir {
        let Ok(list) = fs.list(&anon, &full) else { return (403, TXT, b"not readable\n".to_vec()) };
        let shown = if full == "/public" { "/" } else { &full["/public".len()..] };
        let mut h = format!("<!doctype html><meta charset=utf-8><title>AuroraOS {}</title><h1>Index of {}</h1><ul>", shown, shown);
        let base = if shown.ends_with('/') { String::from(shown) } else { format!("{}/", shown) };
        for e in &list {
            if aush::mac::label_on(fs, &format!("{}/{}", full, e.name)) > 0 { continue; }
            let d = if e.kind == aurafs::NodeKind::Dir { "/" } else { "" };
            let esc = e.name.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;");
            h.push_str(&format!("<li><a href=\"{}{}{}\">{}{}</a></li>", base, esc.replace(' ', "%20"), d, esc, d));
        }
        h.push_str("</ul><p>Served by AuroraOS with smoltcp</p>\n");
        return (200, "text/html; charset=utf-8", h.into_bytes());
    }
    match fs.read_file(&anon, &full) {
        Ok(d) => {
            let ext = full.rsplit('.').next().unwrap_or("");
            let ct = match ext { "txt" | "md" | "log" => TXT, "html" | "htm" => "text/html; charset=utf-8", "csv" => "text/csv", "json" => "application/json", "gz" => "application/gzip", "png" => "image/png", _ => "application/octet-stream" };
            (200, ct, d)
        }
        Err(_) => (403, TXT, b"not readable\n".to_vec()),
    }
}

impl Disk {
    /// Re-initializes the controller after S3 (QEMU and real boards reset it).
    pub fn restart(&mut self) -> bool {
        // What the disk holds may have changed while the machine slept (another system, a firmware tool).
        if let Some(c) = self.cache.as_mut() { let len = c.len(); c.clear(); BC_BLOCKS.fetch_sub(len as u64, Ordering::Relaxed); }
        match &mut self.dev { Dev::User(d) => d.restart(), Dev::Ata(_) | Dev::Ram(_) => true }
    }
}
impl BlockDevice for Disk {
    fn block_count(&self) -> u64 { self.dev.block_count() }
    fn read_block(&mut self, n: u64, b: &mut [u8]) -> Result<(), aurafs::FsError> {
        if b.len() < aurafs::BLOCK || n >= self.block_count() { return Err(aurafs::FsError::Io); }
        match self.cache.as_mut() {
            Some(c) => {
                let (before, len) = (c.stats, c.len());
                c.set_capacity(bcache_target());
                let r = c.read(&mut self.dev, n, b);
                bcache_report(before, c.stats, len, c.len());
                r
            }
            None => self.dev.read_blocks(n, &mut b[..aurafs::BLOCK]),
        }
    }
    fn write_block(&mut self, n: u64, b: &[u8]) -> Result<(), aurafs::FsError> {
        if b.len() < aurafs::BLOCK || n >= self.block_count() { return Err(aurafs::FsError::Io); }
        let io = telemetry::BlockIo::begin(!matches!(self.dev, Dev::Ram(_)));
        match self.cache.as_mut() {
            Some(c) => c.write(&mut self.dev, n, b)?,
            None => self.dev.write_block(n, b)?,
        }
        io.complete(aurafs::BLOCK, true);
        Ok(())
    }
    fn flush(&mut self) -> Result<(), aurafs::FsError> {
        let _io = telemetry::BlockIo::begin(!matches!(self.dev, Dev::Ram(_)));
        self.dev.flush()
    }
    fn discard(&mut self, n: u64, count: u64) -> Result<(), aurafs::FsError> {
        if n + count > self.block_count() { return Err(aurafs::FsError::Io); }
        self.dev.discard(n, count)?;
        if let Some(c) = self.cache.as_mut() { let len = c.len(); c.forget(n, count); BC_BLOCKS.fetch_sub((len - c.len()) as u64, Ordering::Relaxed); }
        Ok(())
    }
    fn health(&mut self) -> Option<Vec<String>> { self.dev.health() }
    fn drop_cache(&mut self) -> usize {
        let Some(c) = self.cache.as_mut() else { return 0 };
        let len = c.len();
        c.clear();
        BC_BLOCKS.fetch_sub(len as u64, Ordering::Relaxed);
        len
    }
}

/// Mounts AuraFS on `d`, or formats it if blank.
fn try_root(d: Disk, existing: bool, desc: &str, now: u64, verifier: Option<PendingEnrollment>) -> Option<AuraFs<Disk>> {
    if existing {
        match AuraFs::mount(d, now) {
            Ok(fs) => {
                klog!("[ ok ] aurafs: mounted \"{}\" v{}, mount #{}, journal {} blocks{}", fs.label(), fs.version(), fs.mounts(),
                    fs.journal_blocks(), if fs.replays() > 0 { format!(", {} replays", fs.replays()) } else { String::new() });
                Some(fs)
            }
            Err(e) => { klog!("[fail] aurafs: mount of {} failed: {:?}", desc, e); None }
        }
    } else {
        let serial = aurora_crypto::rng::u64();
        match AuraFs::format(d, "Aurora Disk", now, serial) {
            Ok(mut fs) => {
                populate_accounts(&mut fs, verifier).expect("failed to provision the root disk");
                fs.sync().expect("failed to sync the newly provisioned root disk");
                let u = fs.usage();
                klog!("[ ok ] aurafs: formatted blank {}, {} KiB free, journal {} blocks, seeded FHS tree", desc, u.free_blocks * 4, fs.journal_blocks());
                Some(fs)
            }
            Err(e) => { klog!("[fail] aurafs: format failed: {:?}", e); None }
        }
    }
}

/// Picks the root volume: the first AuraFS disk (SATA, then NVMe, then IDE),
/// else the first blank one (formatted), else a RAM volume.
fn mount_root(now: u64, probes: Vec<hw::Probe>, drives: &mut Vec<String>, verifier: Option<PendingEnrollment>) -> (AuraFs<Disk>, String, Vec<(Disk, String)>) {
    let mut cands: Vec<(Disk, Vec<u8>, String)> = Vec::new();
    for mut p in probes {
        let desc = p.describe();
        let b0 = p.first_block();
        let what = b0.as_deref().map(hw::content_of).unwrap_or("unreadable");
        drives.push(format!("{}  [{}]", desc, what));
        if let Some(b0) = b0 {
            let d = Disk::new(match p { hw::Probe::User(x) => Dev::User(x) });
            cands.push((d, b0, desc));
        }
    }
    if cands.is_empty() {
        if let Some(mut d) = ata::Ata::probe(0x170, 0x376) {
            let desc = format!("hdc  {}  {} MiB  ATA PIO", d.model, d.mib());
            let mut b0 = alloc::vec![0u8; aurafs::BLOCK];
            if d.read_block(0, &mut b0).is_ok() {
                drives.push(format!("{}  [{}]", desc, hw::content_of(&b0)));
                cands.push((Disk::new(Dev::Ata(d)), b0, desc));
            }
        }
    }
    // Don't format if the header is zero but early metadata, a recovery
    // block, an ISO descriptor or a Btrfs superblock still exists.
    let blank = |d: &mut Disk, b0: &[u8]| b0.iter().all(|&x| x == 0) && (1..=16u64).all(|n| {
        let mut b = alloc::vec![0u8; aurafs::BLOCK];
        n >= d.block_count() || (d.read_block(n, &mut b).is_ok() && b.iter().all(|&x| x == 0))
    });
    let existing = cands.iter_mut().position(|(disk, b0, _)| {
        if aurafs::probe(b0) { return true; }
        let mut backup = [0; aurafs::BLOCK];
        disk.read_block(1, &mut backup).is_ok() && aurafs::probe_recovery(&backup, disk.block_count())
    });
    let pick = existing.map(|i| (i, true)).or_else(|| {
        if verifier.is_some() || cfg!(feature = "test-accounts") {
            cands.iter_mut().position(|c| blank(&mut c.0, &c.1)).map(|i| (i, false))
        } else { None }
    });
    if let Some((i, existing)) = pick {
        let (d, _, desc) = cands.swap_remove(i);
        if let Some(fs) = try_root(d, existing, &desc, now, verifier) {
            for l in drives.iter_mut() { if l.starts_with(&desc) { *l = format!("{}  [AuraFS]  root /", desc); } }
            return (fs, desc, cands.into_iter().map(|c| (c.0, c.2)).collect());
        }
    } else {
        klog!("[warn] no AuraFS root or authorized blank install target; other disks are left untouched");
    }
    let (fs, label) = ram_root(now, drives);
    (fs, label, cands.into_iter().map(|c| (c.0, c.2)).collect())
}

fn ram_root(now: u64, drives: &mut Vec<String>) -> (AuraFs<Disk>, String) {
    let mut fs = AuraFs::format(Disk::new(Dev::Ram(Volatile(aurafs::RamDisk::new(4096)))), "Aurora RAM", now, 1).expect("ramfs");
    populate_accounts(&mut fs, None).expect("failed to provision RAM root");
    klog!("[warn] aurafs: using a 16 MiB RAM volume (changes are lost at power off)");
    drives.push(String::from("ram0  16 MiB RAM volume  root /"));
    (fs, String::from("RAM volume (no disk)"))
}

/// A non-root disk in 512-byte sectors for the file system layer.
struct Raw(vfs::Blocks<Disk>);
impl vfs::Sectors for Raw {
    fn sector_count(&self) -> u64 { self.0.sector_count() }
    fn read_sectors(&mut self, lba: u64, b: &mut [u8]) -> aurafs::Result<()> { self.0.read_sectors(lba, b) }
    fn write_sectors(&mut self, lba: u64, b: &[u8]) -> aurafs::Result<()> { self.0.write_sectors(lba, b) }
    fn flush(&mut self) -> aurafs::Result<()> { vfs::Sectors::flush(&mut self.0) }
    fn restart(&mut self) -> bool { self.0.invalidate(); self.0.inner.restart() }
    fn discard_sectors(&mut self, lba: u64, count: u64) -> aurafs::Result<()> { self.0.discard_sectors(lba, count) }
    fn health(&mut self) -> Option<Vec<String>> { self.0.inner.health() }
}

/// A swap partition the kernel claimed at boot. Sector 0 is a header ("AURASWAP"); after 8 sectors come fixed
/// slots, one sealed cluster each (length and cluster id, then the blob). The contents are meaningless after a
/// restart: the key lives only in memory.
struct SwapPart { dev: vfs::Shared<Raw>, start: u64, slots: u32, free: Vec<u32>, at: alloc::collections::BTreeMap<u32, u32> }
const SWAP_SLOT_SECTORS: u64 = 264;
impl SwapPart {
    /// Claims a partition only if it is blank, set up by mkswap, or already an AuroraOS swap partition.
    fn claim(mut dev: vfs::Shared<Raw>, start: u64, count: u64, src: &str) -> Result<SwapPart, &'static str> {
        use vfs::Sectors;
        let mut b = alloc::vec![0u8; 4096];
        dev.read_sectors(start, &mut b).map_err(|_| "unreadable")?;
        let ours = &b[0..8] == b"AURASWAP";
        if !(ours || &b[4086..4096] == b"SWAPSPACE2" || b.iter().all(|&x| x == 0)) { return Err("it holds data (only blank, mkswap or AuroraOS swap partitions are used)"); }
        let slots = (count.saturating_sub(8) / SWAP_SLOT_SECTORS).min(4096) as u32;
        if slots == 0 { return Err("too small"); }
        let mut h = alloc::vec![0u8; 512];
        h[0..8].copy_from_slice(b"AURASWAP");
        let note = format!("
AuroraOS swap on {}: sealed with a key that lives only in memory; nothing here survives a restart.
", src);
        let n = note.len().min(400);
        h[16..16 + n].copy_from_slice(&note.as_bytes()[..n]);
        dev.write_sectors(start, &h).map_err(|_| "write failed")?;
        let _ = dev.flush();
        Ok(SwapPart { dev, start, slots, free: (0..slots).rev().collect(), at: Default::default() })
    }
    fn lba(&self, slot: u32) -> u64 { self.start + 8 + slot as u64 * SWAP_SLOT_SECTORS }
    fn write(&mut self, id: u32, blob: &[u8]) -> Result<(), ()> {
        use vfs::Sectors;
        if blob.len() + 8 > (SWAP_SLOT_SECTORS * 512) as usize { return Err(()); }
        let slot = self.free.pop().ok_or(())?;
        let mut buf = alloc::vec![0u8; (blob.len() + 8).div_ceil(512) * 512];
        buf[0..4].copy_from_slice(&(blob.len() as u32).to_le_bytes());
        buf[4..8].copy_from_slice(&id.to_le_bytes());
        buf[8..8 + blob.len()].copy_from_slice(blob);
        let lba = self.lba(slot);
        if self.dev.write_sectors(lba, &buf).is_err() { self.free.push(slot); return Err(()); }
        let _ = self.dev.flush();
        if let Some(old) = self.at.insert(id, slot) { self.free.push(old); }
        Ok(())
    }
    fn read(&mut self, id: u32) -> Result<Vec<u8>, ()> {
        use vfs::Sectors;
        let slot = *self.at.get(&id).ok_or(())?;
        let lba = self.lba(slot);
        let mut first = alloc::vec![0u8; 512];
        self.dev.read_sectors(lba, &mut first).map_err(|_| ())?;
        let len = u32::from_le_bytes(first[0..4].try_into().unwrap()) as usize;
        if u32::from_le_bytes(first[4..8].try_into().unwrap()) != id || len + 8 > (SWAP_SLOT_SECTORS * 512) as usize { return Err(()); }
        let mut buf = alloc::vec![0u8; (len + 8).div_ceil(512) * 512];
        self.dev.read_sectors(lba, &mut buf).map_err(|_| ())?;
        Ok(buf[8..8 + len].to_vec())
    }
    fn delete(&mut self, id: u32) { if let Some(s) = self.at.remove(&id) { self.free.push(s); } }
}

/// Mounts every readable partition on the other disks under /media. New
/// disks are admin-only until the admin shares them (`grant`); the boot
/// partition (an ESP, or any FAT volume holding /EFI/BOOT) is read-only.
fn mount_others(v: &mut vfs::Vfs<Disk>, others: Vec<(Disk, String)>, drives: &mut Vec<String>, epoch: u64, swap: &mut Option<SwapPart>) {
    use vfs::Shared;
    for (d, desc) in others {
        let dev = String::from(desc.split_whitespace().next().unwrap_or("disk"));
        let sh = Shared::new(Raw(vfs::Blocks::new(d)));
        // The first swap partition that holds nothing else becomes the disk swap area.
        if swap.is_none() {
            for p in vfs::part::scan(&mut sh.clone()) {
                if p.kind != "Linux swap" { continue; }
                let src = format!("{}p{}", dev, p.index);
                match SwapPart::claim(sh.clone(), p.start, p.count, &src) {
                    Ok(sp) => {
                        klog!("[ ok ] swap: using partition {} ({} MiB, {} slots of {} pages), sealed with a per-boot key", src, p.count / 2048, sp.slots, swap::CLUSTER_PAGES);
                        swap::DISK_CAPACITY.store(sp.slots as u64 * swap::CLUSTER_PAGES as u64, Ordering::Relaxed);
                        *swap = Some(sp);
                        break;
                    }
                    Err(why) => klog!("[info] swap: partition {} not used: {}", src, why),
                }
            }
        }
        v.disks.push((dev.clone(), alloc::boxed::Box::new(sh.clone())));
        let notes = mount_disk(v, sh, &dev, epoch);
        if !notes.is_empty() {
            for l in drives.iter_mut() { if l.starts_with(&desc) { *l = format!("{}  {}", l, notes.join(", ")); } }
        }
    }
}

/// Scans one disk's partitions and mounts every file system Aurora reads
/// (FAT, exFAT, ext2/3/4, NTFS, APFS, ISO 9660). New disks are admin-only
/// until the admin shares them. Returns one note per partition.
fn mount_disk<S: vfs::Sectors + Clone + 'static>(v: &mut vfs::Vfs<Disk>, mut sh: S, dev: &str, epoch: u64) -> Vec<String> {
    use vfs::{part, Access, Partition};
    let mut notes: Vec<String> = Vec::new();
    for p in part::scan(&mut sh) {
        let kind = part::identify(&mut sh, p.start);
        let src = if p.index == 0 { String::from(dev) } else { format!("{}p{}", dev, p.index) };
        let pd = Partition { disk: sh.clone(), start: p.start, count: p.count };
        // An encrypted AuraFS disk waits locked for its passphrase; a blank one may become one.
        if kind == "AuraFS encrypted" {
            klog!("[ ok ] vfs: {} is an encrypted AuraFS disk, locked (`volumes unlock {} <passphrase>`)", src, src);
            notes.push(format!("{} encrypted (locked)", src));
            v.locked.push((src, vfs::aura::lockbox(pd)));
            continue;
        }
        if kind == "blank" && p.count >= 64 * 8 { v.spare.push((src.clone(), vfs::aura::blank(pd.clone()))); }
        if !vfs::readable(kind) {
            if kind != "blank" {
                klog!("[info] vfs: {} holds {} ({} table{}) - found, not readable", src, kind, p.table, if p.kind.is_empty() { String::new() } else { format!(", {}", p.kind) });
                notes.push(format!("{} {} (not readable)", src, kind));
            }
            continue;
        }
        let mut why = Vec::new();
        match ufs::open_volumes(pd, kind, false, &mut why) {
            Ok(vols) => {
                for w in why { klog!("[info] vfs: {}: {}", src, w); }
                for mut f in vols {
                    let boot = p.kind == "EFI System" || (kind.starts_with("FAT") && f.stat("/EFI/BOOT").map(|e| e.dir).unwrap_or(false));
                    f.set_clock(epoch);
                    let (label, fsn, ro) = (f.label(), f.fs_name(), f.read_only());
                    let name = v.mount(f, &src, boot, Access::Admin);
                    let i = v.find_mount(&name).unwrap_or(0);
                    let acc = v.mounts[i].access.key();
                    klog!("[ ok ] vfs: mounted {} \"{}\" {} at /media/{} ({}{})", fsn, label, src, name, acc,
                        if boot { ", read-only boot partition" } else if ro { ", read-only" } else { "" });
                    notes.push(format!("{} {} -> /media/{}", src, fsn, name));
                }
            }
            Err(e) => { klog!("[warn] vfs: {} looks like {} but did not mount: {:?}", src, kind, e); notes.push(format!("{} {} (mount failed)", src, kind)); }
        }
    }
    notes
}

/// Device numbers of NVMe drives, in the order their driver reported them (at boot, then hot-plugged).
static NEXT_NVME: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

/// PCI Express hot plug of NVMe drives (see `hotplug`): brings up and mounts a drive that arrives, syncs and
/// unmounts one whose eject button was pressed before powering its slot off, drops one pulled out. True when
/// the mounts changed.
/// The kernel's own match for a hot-plugged device: the hot-plug driver whose signed identity fits it. Used to
/// check devd's choice, and alone when devd is not running or does not answer.
/// The kernel's own rule for a device in a PCIe hot-plug slot, and the check on devd's choice: NVMe drives, and
/// storage controller cards whose disks become a drive bay (AHCI SATA, LSI MegaRAID SAS).
fn hotplug_driver(vendor: u16, device: u16, class: u8, subclass: u8, prog_if: u8) -> Option<&'static str> {
    match (class, subclass, prog_if) {
        (0x01, 0x08, 0x02) => Some("nvme"),
        (0x01, 0x06, 0x01) => Some("ahci"),
        (0x01, 0x04, _) if vendor == 0x1000 && matches!(device, 0x0060 | 0x0078 | 0x0079) => Some("megasas"),
        _ => None,
    }
}

/// Brings up a storage controller card that arrived in `slot` with its own ring-3 driver. Its disks are a new
/// drive bay: the next `sync_bays` offers each to devd and mounts it, like a disk plugged into a running controller.
fn hotplug_card(s: &mut Sess, slot: &mut hotplug::Slot, drv: &'static str, id: (u16, u16, u8, u8, u8)) -> bool {
    let (vendor, device, class, subclass, prog_if) = id;
    let what = if drv == "megasas" { "SAS controller" } else { "SATA controller" };
    let Some(bars) = slot.assign_memory() else {
        klog!("[warn] hotplug: slot {}: no room in its memory window for the new {}", slot.name(), what);
        return false;
    };
    let bdf = (slot.sec, 0, 0);
    klog!("[ ok ] hotplug: slot {}: {} {:04x}:{:04x} given {} memory window(s) ({})", slot.name(), what, vendor, device, bars.len(),
        bars.iter().map(|(i, _, len)| format!("BAR {} {} KiB", i, len >> 10)).collect::<Vec<_>>().join(", "));
    s.host.hw.pci.retain(|d| (d.bus, d.dev, d.func) != bdf);
    s.host.hw.pci.push(drivers::pci::Dev { bus: slot.sec, dev: 0, func: 0, vendor, device, class, subclass, prog_if, irq: 0, driver: udrv::BLK_PENDING });
    devlife::discover(core::iter::once(bdf));
    let host = &mut s.host;
    let _ = start_storage(&mut host.drivers, &mut host.hw.pci, &mut |l| klog!("{}", l));
    if !ublk::ready(bdf) {
        klog!("[fail] hotplug: the {} in slot {} did not become ready", what, slot.name());
        s.host.drivers.stop(bdf, &mut |l| klog!("{}", l));
        return false;
    }
    let kind = if drv == "megasas" { "sas" } else { "sata" };
    let others = s.host.hw.bays.iter().filter(|b| b.kind == kind).count();
    let b = ubay::Bay::arriving(bdf, kind, others);
    klog!("[ ok ] hotplug: {} in slot {} is drive bay {} (disks named {}<target>); its disks are offered to devd as they are found",
        what, slot.name(), kind, b.prefix);
    s.host.hw.bays.push(b);
    slot.card = Some(drv);
    false
}

/// Takes the drive bay of the controller card in `slot` away: each disk's volumes are synced and unmounted
/// (`eject`), or dropped (`!eject`, the card was pulled). Returns (disks, volumes).
fn hotplug_card_gone(s: &mut Sess, slot: &hotplug::Slot, eject: bool) -> (usize, Vec<String>) {
    let bdf = (slot.sec, 0, 0);
    let Some(i) = s.host.hw.bays.iter().position(|b| b.bdf == bdf) else { return (0, Vec::new()) };
    let bay = s.host.hw.bays.remove(i);
    let mut vols = Vec::new();
    for (_, name) in &bay.disks {
        if eject {
            let (gone, failed) = s.fs.eject_disk(name);
            for f in &failed { klog!("[warn] hotplug: /media/{} on {} did not sync; its last changes may be lost", f, name); }
            vols.extend(gone);
        } else {
            vols.extend(s.fs.unplug(name));
        }
    }
    if !vols.is_empty() { s.mounts_changed(); }
    (bay.disks.len(), vols)
}

/// Between the kernel loop's slow phases: moves frames between the adapter and netd, and serves the programs'
/// waiting network calls (open, send, receive, close), so a program sending call after call, and the ACKs that
/// pace a TCP sender, do not each wait a whole pass of the loop (100 ms or more while it draws).
fn net_between(session: &mut Console) {
    let Some(n) = session.s.host.hw.nic.as_mut() else { return };
    n.poll();
    if n.service().is_none() { return; }
    let net = |c: u8| matches!(c, sysabi::CALL_NET_OPEN | sysabi::CALL_NET_SEND | sysabi::CALL_NET_RECV | sysabi::CALL_NET_CLOSE);
    for req in proc::take_calls_of(&net, session.shell) { let _ = serve(session, req); }
    if let Some(n) = session.s.host.hw.nic.as_mut() { n.poll(); }
}

/// Brings up the NVMe drive that arrived in `slot` with its own ring-3 driver and mounts its volumes.
fn hotplug_nvme(s: &mut Sess, slot: &mut hotplug::Slot, vendor: u16, device: u16) -> bool {
    if slot.assign_bar0().is_none() {
        klog!("[warn] hotplug: slot {}: no room in its memory window for the new NVMe drive", slot.name());
        return false;
    }
    // The drive gets its own ring-3 driver process, confined to it by the IOMMU.
    let bdf = (slot.sec, 0, 0);
    s.host.hw.pci.retain(|d| (d.bus, d.dev, d.func) != bdf);
    s.host.hw.pci.push(drivers::pci::Dev { bus: slot.sec, dev: 0, func: 0, vendor, device,
        class: 0x01, subclass: 0x08, prog_if: 0x02, irq: 0, driver: udrv::BLK_PENDING });
    devlife::discover(core::iter::once(bdf));
    let host = &mut s.host;
    let Some(n) = start_storage(&mut host.drivers, &mut host.hw.pci, &mut |l| klog!("{}", l)).into_iter().next() else {
        klog!("[fail] hotplug: the NVMe drive in slot {} did not become ready", slot.name());
        s.host.drivers.stop(bdf, &mut |l| klog!("{}", l));
        return false;
    };
    let dev = n.name.clone();
    let desc = format!("{}  {}  {} MiB  NVMe, hot-plugged in slot {}", dev, n.model, n.mib(), slot.name());
    klog!("[ ok ] hotplug: {}", desc);
    let sh = vfs::Shared::new(Raw(vfs::Blocks::new(Disk::new(Dev::User(n)))));
    s.fs.disks.push((dev.clone(), alloc::boxed::Box::new(sh.clone())));
    let notes = mount_disk(&mut s.fs, sh, &dev, rtc::read().epoch());
    s.host.hw.drives.push(if notes.is_empty() { desc } else { format!("{}  {}", desc, notes.join(", ")) });
    slot.disk = Some(dev);
    true
}

fn storage_hotplug(s: &mut Sess, slots: &mut [hotplug::Slot]) -> bool {
    use hotplug::Event;
    let mut changed = false;
    for slot in slots.iter_mut() {
        // devd is the authority for matching devices that arrive after boot (docs/DAEMONS.md): its answer, checked
        // against the driver's signed identity, or the kernel's own match when it is gone or silent.
        if let Some((asked, v, d, c, sc, pi)) = slot.asked {
            let name = slot.name();
            let choice = match udrv::take_match(&name) {
                Some(ch) => Some((ch, "devd")),
                None if proc::init_service("devd").is_some() && arch::idt::TICKS.load(Ordering::Relaxed) * 10 - asked < udrv::devd_wait_ms() => None,
                None => Some((hotplug_driver(v, d, c, sc, pi).map(String::from), if proc::init_service("devd").is_some() { "the kernel; devd did not answer" } else { "the kernel; devd is not running" })),
            };
            let Some((choice, by)) = choice else { continue };
            slot.asked = None;
            match choice.as_deref() {
                Some(drv) if hotplug_driver(v, d, c, sc, pi) == Some(drv) => {
                    klog!("[ ok ] hotplug: slot {}: device {:04x}:{:04x} gets {} (chosen by {})", name, v, d, drv, by);
                    match drv {
                        "nvme" => if hotplug_nvme(s, slot, v, d) { changed = true; },
                        "ahci" => { hotplug_card(s, slot, "ahci", (v, d, c, sc, pi)); }
                        "megasas" => { hotplug_card(s, slot, "megasas", (v, d, c, sc, pi)); }
                        _ => {}
                    }
                }
                Some(drv) => klog!("[deny] hotplug: slot {}: {} named {} for device {:04x}:{:04x} (class {:02x}{:02x}), which that driver does not fit; left without a driver", name, by, drv, v, d, c, sc),
                None => klog!("[info] hotplug: slot {}: device {:04x}:{:04x} (class {:02x}{:02x}) arrived; no hot-plug driver for it (chosen by {})", name, v, d, c, sc, by),
            }
            continue;
        }
        let ev = match slot.poll() {
            Some(e) => Some(e),
            None if slot.waiting > 0 && slot.disk.is_none() && slot.card.is_none() => { slot.waiting -= 1; Some(Event::Arrived) }
            None => None,
        };
        match ev {
            None => {}
            Some(Event::Arrived) => {
                if slot.disk.is_some() || slot.card.is_some() { continue; }
                // A slot left powered off (by the firmware, or after an eject) shows nothing until it has power.
                if !slot.powered() { slot.power_on(); slot.waiting = 20; continue; }
                match slot.device() {
                    None if slot.waiting == 1 => klog!("[info] hotplug: slot {}: a drive is present but does not answer", slot.name()),
                    None => { if slot.waiting == 0 && slot.present() { slot.waiting = 20; } }
                    Some((v, d, c, sc, pi)) => {
                        slot.waiting = 0;
                        let now = arch::idt::TICKS.load(Ordering::Relaxed) * 10;
                        // devd chooses the driver; the next passes carry out its answer (above).
                        let asked = proc::init_service("devd").is_some_and(|devd| proc::kernel_send(devd, format!("arrived {} {:04x}:{:04x} {:02x}{:02x}{:02x}", slot.name(), v, d, c, sc, pi).as_bytes()));
                        if asked { klog!("[info] hotplug: slot {}: device {:04x}:{:04x} (class {:02x}{:02x}) arrived; devd chooses its driver", slot.name(), v, d, c, sc); }
                        // Without devd, the kernel's own match on this same pass.
                        // Without devd the block above makes the kernel's own match on the next pass.
                        slot.asked = Some((if asked { now } else { 0 }, v, d, c, sc, pi));
                    }
                }
            }
            Some(Event::Eject) if slot.card.is_some() => {
                let drv = slot.card.take().unwrap_or("");
                slot.removing();
                let (disks, vols) = hotplug_card_gone(s, slot, true);
                s.host.drivers.stop((slot.sec, 0, 0), &mut |l| klog!("{}", l));
                slot.power_off();
                klog!("[ ok ] hotplug: {} card ejected from slot {}: {} disk(s), {} volume(s) synced and unmounted{}; slot powered off, the card may be pulled",
                    drv, slot.name(), disks, vols.len(), if vols.is_empty() { String::new() } else { format!(" (/media/{})", vols.join(", /media/")) });
                changed = true;
            }
            Some(Event::Gone) if slot.card.is_some() => {
                let drv = slot.card.take().unwrap_or("");
                let (disks, vols) = hotplug_card_gone(s, slot, false);
                s.host.drivers.stop((slot.sec, 0, 0), &mut |l| klog!("{}", l));
                klog!("[warn] hotplug: {} card was pulled out of slot {} without an eject; {} disk(s), {} volume(s) dropped, unsynced changes lost", drv, slot.name(), disks, vols.len());
                slot.waiting = 0;
                slot.power_on();
                changed = true;
            }
            Some(Event::Eject) => {
                let Some(dev) = slot.disk.take() else {
                    klog!("[info] hotplug: slot {}: eject asked, but its drive was there at boot and stays in use until restart", slot.name());
                    continue;
                };
                slot.removing();
                let (gone, failed) = s.fs.eject_disk(&dev);
                for f in &failed { klog!("[warn] hotplug: /media/{} on {} did not sync; its last changes may be lost", f, dev); }
                // Its driver goes before the power does (bus mastering off, IOMMU domain blocked).
                s.host.drivers.stop((slot.sec, 0, 0), &mut |l| klog!("{}", l));
                slot.power_off();
                s.host.hw.drives.retain(|l| !l.starts_with(&format!("{}  ", dev)));
                klog!("[ ok ] hotplug: {} ejected from slot {}: {} volume(s) synced and unmounted{}; slot powered off, the drive may be pulled",
                    dev, slot.name(), gone.len(), if gone.is_empty() { String::new() } else { format!(" (/media/{})", gone.join(", /media/")) });
                changed = true;
            }
            Some(Event::Gone) => {
                if let Some(dev) = slot.disk.take() {
                    let gone = s.fs.unplug(&dev);
                    s.host.drivers.stop((slot.sec, 0, 0), &mut |l| klog!("{}", l));
                    s.host.hw.drives.retain(|l| !l.starts_with(&format!("{}  ", dev)));
                    klog!("[warn] hotplug: {} was pulled out of slot {} without an eject; {} volume(s) dropped, unsynced changes lost", dev, slot.name(), gone.len());
                    changed = true;
                }
                slot.waiting = 0;
                slot.power_on();
            }
        }
    }
    changed
}

/// Mounts one stick a ring-3 USB driver serves (through `ublk`, with the block cache like any other disk).
fn mount_user_stick(session: &mut Sess, d: ublk::UserBlock, epoch: u64) {
    let src = d.name.clone();
    let sh = vfs::Shared::new(Raw(vfs::Blocks::new(Disk::new(Dev::User(d)))));
    session.fs.disks.push((src.clone(), alloc::boxed::Box::new(sh.clone())));
    let notes = mount_disk(&mut session.fs, sh, &src, epoch);
    if notes.is_empty() { klog!("[info] vfs: {} holds no readable file system", src); }
    session.mounts_changed();
}

/// Sticks the ring-3 USB drivers added or removed since the last call: removed ones are dropped from the file
/// system, new ones mounted. True when something changed.
fn sync_usb_sticks(session: &mut Sess, epoch: u64, boot: bool) -> bool {
    let mut changed = false;
    for hi in 0..session.host.hw.usb.len() {
        let x = &mut session.host.hw.usb[hi];
        if !x.sticks_changed() { continue; }
        let now = x.current();
        let gone: Vec<String> = x.sticks.iter().filter(|(i, n)| !now.iter().any(|d| d.index() == *i && &d.name == n)).map(|s| s.1.clone()).collect();
        x.sticks.retain(|(i, n)| now.iter().any(|d| d.index() == *i && &d.name == n));
        let fresh: Vec<ublk::UserBlock> = now.into_iter().filter(|d| !x.sticks.iter().any(|(i, n)| *i == d.index() && *n == d.name)).collect();
        for d in &fresh { x.sticks.push((d.index(), d.name.clone())); }
        for src in &gone {
            for name in session.fs.unplug(src) { klog!("[ ok ] vfs: {} unplugged, /media/{} removed", src, name); }
            session.mounts_changed();
        }
        changed |= !gone.is_empty() || !fresh.is_empty();
        for d in fresh {
            let bytes = aurafs::BlockDevice::block_count(&d) * 4096;
            let size = if bytes >= 1 << 20 { format!("{} MiB", bytes >> 20) } else { format!("{} KiB", bytes >> 10) };
            if !boot { klog!("[ ok ] usb: {} plugged in: {} ({})", d.name, d.model, size); }
            mount_user_stick(session, d, epoch);
        }
    }
    changed
}

/// Display hot plug: tells devd about monitors connected and carries out its answers (and the user's choices,
/// which reach devd through `display`). True when the extended outputs changed: the desktop then takes
/// `video::desk_list()`.
fn sync_displays(devd: Option<u32>, now_ms: u64, primary: (usize, usize), stride: usize) -> bool {
    let mut change = false;
    let events = core::mem::take(&mut udrv::DISPLAYS.lock().events);
    let mut held = Vec::new();
    for e in events {
        let i = e.scanout as usize;
        // Monitors found at start-up wait for devd (started by initd after the display driver), so that devd
        // decides them as it does monitors plugged in later; the driver mirrors them meanwhile.
        if e.connected && devd.is_none() && now_ms < DISPLAY_BOOT_WAIT_MS { held.push(e); continue; }
        if !e.connected {
            let mut d = udrv::DISPLAYS.lock();
            d.asked[i] = 0;
            d.role[i] = 0;
            drop(d);
            klog!("[ ok ] display: the monitor on output {} was disconnected; the driver turned the output off", i);
            if video::exts().iter().any(|x| x.out as usize == i) { drop_extended(primary, i as u8); change = true; }
            continue;
        }
        klog!("[ ok ] display: a monitor was connected to output {} ({}x{})", i, e.w, e.h);
        let msg = format!("display display{} {}x{}", i, e.w, e.h);
        if devd.is_some_and(|p| proc::kernel_send(p, msg.as_bytes())) {
            klog!("[ ok ] display: output {} offered to devd, which chooses what it shows", i);
            udrv::DISPLAYS.lock().asked[i] = now_ms.max(1);
        } else {
            udrv::DISPLAYS.lock().answer[i] = 2;
            klog!("[ ok ] display: output {} mirrors the desktop (chosen by the kernel; devd is not running)", i);
        }
    }
    for i in 0..16 {
        let asked = udrv::DISPLAYS.lock().asked[i];
        if asked == 0 { continue; }
        let key = format!("display{}", i);
        let before = video::exts();
        let mine = before.iter().find(|x| x.out as usize == i).copied();
        let place_words = |side: Side, of: u8| if of == 0 { format!("{} the primary output", side.words()) } else { format!("{} output {}", side.words(), of) };
        let answer = match udrv::take_match(&key) {
            Some(Some(n)) if n == "mirror" => { klog!("[ ok ] display: output {} mirrors the desktop (chosen by devd)", i); 2 }
            Some(Some(n)) if Side::parse_role(&n).is_some() => {
                let (side, of) = Side::parse_role(&n).unwrap_or((Side::Right, 0));
                let (mw, mh) = udrv::DISPLAYS.lock().size[i];
                let want = video::ExtOut { out: i as u8, w: mw as u32, h: (mh as u32).min(primary.1 as u32), side: side.as_u8(), of };
                match fit_extended(primary, stride, &before, want) {
                    Err(why) => { klog!("[ ok ] display: output {} mirrors the desktop (devd chose extend, but {})", i, why); 2 }
                    Ok((list, got)) => {
                        let at = place_words(Side::from_u8(got.side), got.of);
                        match mine {
                            Some(m) if m == got => klog!("[ ok ] display: output {} keeps extending the desktop", i),
                            Some(_) => klog!("[ ok ] display: output {} now extends the desktop {} (chosen by devd)", i, at),
                            None => klog!("[ ok ] display: output {} extends the desktop ({}x{} {}; chosen by devd)", i, got.w, got.h, at),
                        }
                        if got.of != of || got.side != side.as_u8() { klog!("[ ok ] display: output {} stands {} instead of {}", i, at, place_words(side, of)); }
                        if mine != Some(got) || video::exts() != list { set_extended(primary, &before, list); change = true; }
                        4
                    }
                }
            }
            Some(Some(n)) => { klog!("[deny] display: devd named {} for output {}, which is not a display role; left dark", n, i); 3 }
            Some(None) => { klog!("[ ok ] display: devd chose to leave output {} dark", i); 3 }
            None if now_ms.saturating_sub(asked) < udrv::devd_wait_ms() => continue,
            None => { klog!("[ ok ] display: output {} mirrors the desktop (chosen by the kernel; devd did not answer)", i); 2 }
        };
        // An output that extended the desktop and now mirrors or goes dark: the desktop shrinks back.
        if mine.is_some() && answer != 4 { drop_extended(primary, i as u8); change = true; }
        let mut d = udrv::DISPLAYS.lock();
        d.asked[i] = 0;
        d.role[i] = match answer { 2 => 1, 4 => 3, _ => 2 };
        if d.answer[i] == 1 { d.answer[i] = answer; }
    }
    udrv::DISPLAYS.lock().events.extend(held);
    change
}

/// Where extended output `want` can stand beside the others (`list`, which it may already be in): as asked,
/// or else, when that place is taken, on the same side of the last output there. Returns the new list and the
/// place it got, or why it cannot extend the desktop.
fn fit_extended(primary: (usize, usize), stride: usize, list: &[video::ExtOut], want: video::ExtOut) -> Result<(Vec<video::ExtOut>, video::ExtOut), String> {
    let at = list.iter().position(|x| x.out == want.out);
    let base: Vec<video::ExtOut> = list.iter().filter(|x| x.out != want.out).copied().collect();
    if base.len() >= aurora_gfx::compositor::MAX_EXT { return Err(format!("{} outputs already extend the desktop", base.len())); }
    let room = stride.saturating_sub(primary.0 + base.iter().map(|x| x.w as usize).sum::<usize>());
    let w = (want.w as usize).min(room);
    if w < 320 || want.h < 200 { return Err(String::from("the screen buffer has no room for it")); }
    // Beside an output that does not extend the desktop (not connected yet, or mirroring): beside the primary
    // output until it does.
    let want = video::ExtOut { w: w as u32, of: if want.of != 0 && !base.iter().any(|x| x.out == want.of) { 0 } else { want.of }, ..want };
    // Beside the output asked for, then the same side of each other extended output.
    let mut tries = alloc::vec![want];
    for b in base.iter().rev() { if b.out != want.of { tries.push(video::ExtOut { of: b.out, ..want }); } }
    if want.of != 0 { tries.push(video::ExtOut { of: 0, ..want }); }
    for t in tries {
        // In its old place in the list when that still works (the columns of the others stay), else last.
        let mut cand = base.clone();
        let k = at.filter(|&k| t.of == 0 || base[..k.min(base.len())].iter().any(|x| x.out == t.of)).unwrap_or(base.len()).min(base.len());
        cand.insert(k, t);
        if video::place(primary.0, primary.1, &cand).is_ok() { return Ok((cand, t)); }
    }
    Err(String::from("there is no free place beside the outputs"))
}

/// Output `i` no longer extends the desktop: the outputs that stood beside it take its place, and any that no
/// longer fit mirror the desktop instead.
fn drop_extended(primary: (usize, usize), i: u8) {
    let before = video::exts();
    let Some(gone) = before.iter().find(|x| x.out == i).copied() else { return };
    let mut list: Vec<video::ExtOut> = Vec::new();
    for x in before.iter().filter(|x| x.out != i) {
        let x = if x.of == i { video::ExtOut { of: gone.of, ..*x } } else { *x };
        let mut cand = list.clone();
        cand.push(x);
        if video::place(primary.0, primary.1, &cand).is_ok() { list = cand; continue; }
        // Its place is taken now: the same side of the primary output, else it mirrors.
        let y = video::ExtOut { of: 0, ..x };
        let mut cand = list.clone();
        cand.push(y);
        if video::place(primary.0, primary.1, &cand).is_ok() { list = cand; continue; }
        klog!("[ ok ] display: output {} mirrors the desktop now (its place went with output {})", x.out, i);
        let mut d = udrv::DISPLAYS.lock();
        d.role[x.out as usize] = 1;
        if d.answer[x.out as usize] != 1 { d.answer[x.out as usize] = 2; }
    }
    if list.is_empty() {
        klog!("[ ok ] display: the desktop is {}x{} again; windows on output {} come back to the primary output", primary.0, primary.1, i);
    } else {
        klog!("[ ok ] display: output {} no longer extends the desktop; windows on it move onto the other outputs", i);
    }
    set_extended(primary, &before, list);
}

/// The extended outputs are now `list`: each output whose column in the screen buffer moved is shown again
/// from its new column (the driver asks for the answer), and the damage covers them all.
fn set_extended(primary: (usize, usize), before: &[video::ExtOut], list: Vec<video::ExtOut>) {
    let col = |l: &[video::ExtOut], out: u8| { let mut x = primary.0 as u32; for e in l { if e.out == out { return Some((x, e.w)); } x += e.w; } None };
    {
        let mut d = udrv::DISPLAYS.lock();
        for e in &list {
            let (x, w) = col(&list, e.out).unwrap_or((primary.0 as u32, e.w));
            d.at[e.out as usize] = x;
            if col(before, e.out) != Some((x, w)) && before.iter().any(|b| b.out == e.out) && d.answer[e.out as usize] != 1 { d.answer[e.out as usize] = 4; }
        }
    }
    let total: usize = list.iter().map(|e| e.w as usize).sum();
    x86_64::instructions::interrupts::without_interrupts(|| *video::EXTS.lock() = list);
    set_damage_width(primary.0 + total);
}

/// How long after start-up monitors found then wait for devd before the kernel decides them (mirror).
const DISPLAY_BOOT_WAIT_MS: u64 = 30_000;

/// The `display` shell call: what each output shows, or the user's choice for output `n` (`extend`, `mirror`,
/// `dark`), which devd, the authority on device roles, keeps and answers; the loop carries the answer out.
fn display_call(set: Option<(u32, &str)>) -> Result<Vec<String>, String> {
    let names = ["", "mirrors the desktop", "dark", "extends the desktop"];
    match set {
        None => {
            let (pw, ph) = x86_64::instructions::interrupts::without_interrupts(|| { let s = video::SCREEN.lock(); (s.w, s.h) });
            let x = video::exts();
            let d = udrv::DISPLAYS.lock();
            let mut out = alloc::vec![format!("output 0  {}x{}  primary: menu bar, Dock and dialogs", pw, ph)];
            for i in 1..16 {
                if d.role[i] == 0 { continue; }
                let (w, h) = d.size[i];
                let at = match x.iter().find(|e| e.out as usize == i) { Some(e) if d.role[i] == 3 => format!(", {}x{} {} output {}", e.w, e.h, Side::from_u8(e.side).words(), e.of), _ => String::new() };
                out.push(format!("output {}  {}x{}  {}{}", i, w, h, names[d.role[i] as usize], at));
            }
            Ok(out)
        }
        Some((n, role)) => {
            if n == 0 { return Err(String::from("output 0 is the primary output; it always shows the desktop")); }
            // `left`, `right`, `above` and `below` extend the desktop on that side of the primary output
            // (`extend` is right), and `<side>-of-<m>` on that side of output m.
            let (word, of) = match role.split_once("-of-") { Some((w, m)) => (w, m.parse::<u8>().map_err(|_| format!("{} is not an output number", m))?), None => (role, 0) };
            let side = match word { "right" | "extend" => Some(Side::Right), "left" => Some(Side::Left), "above" => Some(Side::Above), "below" => Some(Side::Below), _ => None };
            if of as u32 == n { return Err(format!("output {} cannot stand beside itself", n)); }
            if of >= 16 { return Err(format!("no output {}", of)); }
            let made;
            let role = match side { Some(s) => { made = s.role_of(of); made.as_str() } None if of == 0 => role, None => return Err(format!("{} is not a side (left, right, above, below)", word)) };
            if Side::parse_role(role).is_none() && !["mirror", "dark"].contains(&role) { return Err(format!("{} is not a display role (extend, left, right, above, below, mirror, dark; <side> of <output>)", role)); }
            let i = n as usize;
            if i >= 16 || udrv::DISPLAYS.lock().role[i] == 0 { return Err(format!("no monitor on output {}; `display` lists them", n)); }
            let devd = proc::init_service("devd").ok_or_else(|| String::from("devd is not running; it keeps display roles"))?;
            if !proc::kernel_send(devd, format!("displayset display{} {}", n, role).as_bytes()) { return Err(String::from("devd did not take the message")); }
            let now_ms = arch::idt::TICKS.load(Ordering::Relaxed) * 10;
            let mut d = udrv::DISPLAYS.lock();
            d.asked[i] = now_ms.max(1);
            d.answer[i] = 1;
            Ok(alloc::vec![format!("output {}: {} asked of devd; the driver follows its answer", n, role)])
        }
    }
}

/// The driver's damage rectangles cover the primary output and an extended one.
fn set_damage_width(w: usize) {
    x86_64::instructions::interrupts::without_interrupts(|| {
        let mut s = video::SCREEN.lock();
        let h = s.h;
        s.regions.resize(w as u32, h);
    });
}

/// Disks that arrived in or left a drive bay (SATA port, SAS target) since the last call: devd chooses for each
/// new disk (see `ubay`). True when the mounts changed.
fn sync_bays(session: &mut Sess, epoch: u64, devd: Option<u32>, now_ms: u64) -> bool {
    let mut changed = false;
    for bi in 0..session.host.hw.bays.len() {
        let (gone, fresh) = session.host.hw.bays[bi].sync();
        for src in &gone {
            let names = session.fs.unplug(src);
            if names.is_empty() { klog!("[ ok ] storage: {} left its bay; nothing was mounted from it", src); }
            for name in names { klog!("[ ok ] storage: {} left its bay, /media/{} removed", src, name); }
            session.mounts_changed();
            changed = true;
        }
        let kind = session.host.hw.bays[bi].kind;
        for d in fresh {
            let bytes = aurafs::BlockDevice::block_count(&d) * 4096;
            klog!("[ ok ] storage: {} arrived in its bay: {} ({} MiB)", d.name, d.model, bytes >> 20);
            let msg = format!("disk {} {} {} {}", d.name, kind, bytes >> 20, d.model.replace(' ', "_"));
            if devd.is_some_and(|p| proc::kernel_send(p, msg.as_bytes())) {
                klog!("[ ok ] storage: {} offered to devd, which chooses its driver", d.name);
                session.host.hw.bays[bi].waiting.push((d, now_ms));
            } else {
                klog!("[ ok ] storage: {} gets {} (chosen by the kernel; devd is not running)", d.name, session.host.hw.bays[bi].driver());
                mount_user_stick(session, d, epoch);
                changed = true;
            }
        }
        let driver = session.host.hw.bays[bi].driver();
        for a in session.host.hw.bays[bi].answers(now_ms) {
            match a {
                ubay::Arrival::Mount(d, by) => {
                    klog!("[ ok ] storage: {} gets {} (chosen by {})", d.name, driver, by);
                    mount_user_stick(session, d, epoch);
                    changed = true;
                }
                ubay::Arrival::Refused(d, n) => klog!("[deny] storage: devd named {} for {}, which is a {} disk; left unmounted", n, d.name, kind),
                ubay::Arrival::Left(d) => klog!("[ ok ] storage: devd chose no driver for {}; left unmounted", d.name),
            }
        }
    }
    changed
}

/// Mounts the sticks found at boot on every USB controller.
fn mount_usb_sticks(session: &mut Sess, epoch: u64) {
    sync_usb_sticks(session, epoch, true);
}

/// A RAM screen buffer `w` x `h`, rows `stride` pixels apart (wider than `w` leaves room to the right for an
/// extended display; docs/GRAPHICS.md).
fn ram_framebuffer(w: usize, h: usize, stride: usize) -> video::Framebuffer {
    let pages = (stride * h * 4).div_ceil(4096);
    let p = boot::allocate_pages(AllocateType::AnyPages, MemoryType::LOADER_DATA, pages).expect("screen buffer");
    // SAFETY: the pages just allocated.
    unsafe { core::ptr::write_bytes(p.as_ptr(), 0, pages * 4096) };
    video::Framebuffer { ptr: p.as_ptr() as *mut u32, w, h, stride, rgb: false, shadow: true }
}

/// KASLR: where the firmware loaded the kernel, where it runs now, and the image size (all 0 if it did not move).
pub(crate) static KASLR: [core::sync::atomic::AtomicU64; 3] = [const { core::sync::atomic::AtomicU64::new(0) }; 3];

/// KASLR: copies the kernel image to a random free place between 16 MiB and 4 GiB (4 KiB steps, chosen with the
/// CPU's random generator), applies the image's base relocations to the copy, and returns (old, new, size).
/// Runs first, before anything keeps a pointer into the image; None leaves the kernel where the firmware put it.
fn kaslr_move() -> Option<(u64, u64, u64)> {
    use uefi::proto::loaded_image::LoadedImage;
    let (base, size) = {
        let loaded = boot::open_protocol_exclusive::<LoadedImage>(boot::image_handle()).ok()?;
        let (b, s) = loaded.info();
        (b as u64, s)
    };
    if base % 4096 != 0 || size < 4096 { return None; }
    // SAFETY: the firmware loaded the image at `base` with at least one page (checked), and nothing writes its header.
    let header = unsafe { core::slice::from_raw_parts(base as *const u8, 4096) };
    let (rva, rsize) = arch::pe::reloc_dir(header)?;
    let size = size.div_ceil(4096) * 4096;
    let seed = boot_entropy();
    let (lo_limit, hi_limit) = (16u64 << 20, 4u64 << 30);
    let map = boot::memory_map(MemoryType::LOADER_DATA).ok()?;
    // Every 4 KiB-aligned place in free memory where the whole image fits; pick one of them at random.
    let slots = |d: &uefi::mem::memory_map::MemoryDescriptor| -> u64 {
        if d.ty != MemoryType::CONVENTIONAL { return 0; }
        let lo = d.phys_start.max(lo_limit);
        let hi = (d.phys_start + d.page_count * 4096).min(hi_limit);
        if hi < lo + size { 0 } else { (hi - lo - size) / 4096 + 1 }
    };
    let total: u64 = map.entries().map(slots).sum();
    if total == 0 { return None; }
    let mut pick = seed % total;
    let mut new = 0;
    for d in map.entries() {
        let n = slots(d);
        if pick < n { new = d.phys_start.max(lo_limit) + pick * 4096; break; }
        pick -= n;
    }
    drop(map);
    if new == 0 || new == base { return None; }
    let pages = (size / 4096) as usize;
    let dst = boot::allocate_pages(AllocateType::Address(new), MemoryType::LOADER_CODE, pages).ok()?;
    // SAFETY: `dst` is `size` bytes just allocated, and the firmware's image is mapped whole: its size was rounded up to pages, which is how the firmware loads it.
    let copy = unsafe {
        core::ptr::copy_nonoverlapping(base as *const u8, dst.as_ptr(), size as usize);
        core::slice::from_raw_parts_mut(dst.as_ptr(), size as usize)
    };
    if arch::pe::relocate(copy, rva, rsize, new.wrapping_sub(base)).is_none() {
        // SAFETY: the pages allocated above, and `copy` is not used again.
        unsafe { let _ = boot::free_pages(dst, pages); }
        return None;
    }
    Some((base, new, size))
}

/// The stack cookie (MSVC-style, which LLVM uses on this target): functions with a buffer on the stack
/// store it (mixed with the stack pointer) on entry and check it before returning. Set once at entry.
#[no_mangle]
pub static mut __security_cookie: u64 = 0x2B99_2DDF_A232_5F0D;

/// Called before a protected function returns, with the stored value (mixed back with the stack pointer).
#[no_mangle]
pub extern "C" fn __security_check_cookie(value: u64) {
    // SAFETY: an aligned static, written once before any protected function runs.
    if value != unsafe { core::ptr::read_volatile(core::ptr::addr_of!(__security_cookie)) } {
        panic!("kernel stack smashing detected: a stack buffer overran its function's cookie");
    }
}

/// A random cookie from the CPU generator (with the time stamp counter mixed in, and as the whole value on
/// a CPU with neither instruction). Runs before any protected function is on the stack.
#[inline(never)]
fn init_stack_cookie() {
    let tsc = arch::cpu::rdtsc();
    let r = hardware_entropy().unwrap_or(0) ^ tsc.rotate_left(29) ^ 0x9E37_79B9_7F4A_7C15;
    // SAFETY: an aligned static; only the boot CPU runs, and no function that saved the old value returns after this.
    unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(__security_cookie), r | 1) };
}

/// Test images only: deliberately break the kernel's own hardening, which must stop the machine with a
/// named panic (`kselftest stack` overruns a stack buffer, `kselftest cfi` makes a wrongly typed call).
#[cfg(feature = "test-serial")]
mod harden_selftest {
    use core::hint::black_box;
    #[inline(never)]
    fn overrun(n: usize) -> u8 {
        // One copy, so the destination pointer is read once: a byte-by-byte loop could overwrite a spilled
        // copy of its own pointer (it sits just above the buffer) and go on writing somewhere else entirely.
        let mut buf = [0u8; 32];
        static FILL: [u8; 256] = [0x41; 256];
        // SAFETY: deliberately none: a self-test that overruns its own buffer to see the stack cookie stop the kernel.
        unsafe { core::ptr::copy_nonoverlapping(FILL.as_ptr(), black_box(buf.as_mut_ptr()), n.min(FILL.len())) };
        black_box(&buf);
        buf[0]
    }
    #[inline(never)]
    fn takes_two(a: u64, b: u64) -> u64 { a ^ b }
    pub fn run(what: &str) {
        crate::serial::write_line(&alloc::format!("kselftest: {}", what));
        match what {
            "stack" => { black_box(overrun(black_box(128))); }
            // The watchdog: the kernel task spins 7 s with interrupts on; then CPU 1 spins 4 s with them off.
            "hang" => {
                let until = crate::arch::idt::TICKS.load(core::sync::atomic::Ordering::Relaxed) + 700;
                while crate::arch::idt::TICKS.load(core::sync::atomic::Ordering::Relaxed) < until { core::hint::spin_loop(); }
                crate::serial::write_line("kselftest: hang over");
                return;
            }
            // An interrupt storm: self-IPIs on the first driver's message vector, until the kernel sees it.
            "storm" => {
                use core::sync::atomic::Ordering::Relaxed;
                let Some(v) = crate::udrv::first_vector() else { crate::serial::write_line("kselftest: storm needs a driver with MSI"); return };
                let ticks = &crate::arch::idt::TICKS;
                let until = ticks.load(Relaxed) + 200;
                let mut sent = 0u64;
                while ticks.load(Relaxed) < until {
                    crate::smp::lapic_write(0x300, v as u32 | 1 << 18);
                    while crate::smp::lapic_read(0x300) & 1 << 12 != 0 { core::hint::spin_loop(); }
                    sent += 1;
                }
                crate::serial::write_line(&alloc::format!("kselftest: storm of {} messages on vector {:#x} over", sent, v));
                return;
            }
            "wedge-cpu" => {
                if crate::smp::online() < 2 { crate::serial::write_line("kselftest: wedge-cpu needs two CPUs"); return; }
                crate::watchdog::WEDGE_AP.store(400, core::sync::atomic::Ordering::Relaxed);
                return;
            }
            "cfi" => {
                let right: fn(u64, u64) -> u64 = takes_two;
                // SAFETY: deliberately none: a self-test that calls through the wrong type to see the CFI check stop the kernel.
                let wrong: fn(&str) -> u64 = unsafe { core::mem::transmute(black_box(right as *const ())) };
                black_box(black_box(wrong)("not two numbers"));
            }
            _ => {}
        }
        crate::serial::write_line("kselftest: the kernel carried on (BAD)");
    }
}

/// The firmware's entry point. It holds no stack buffer, so it has no cookie of its own to go stale when the
/// cookie is set; everything else runs in `efi_start`, which gets the random one.
#[entry]
fn efi_main() -> Status {
    init_stack_cookie();
    efi_start()
}

#[inline(never)]
fn efi_start() -> Status {
    serial::init();
    serial::write_line("");
    // Firmware randomness (EFI_RNG_PROTOCOL), when there is one, goes into the entropy pool first.
    FW_RNG.store(firmware_entropy(), Ordering::Relaxed);
    // Continue in a copy of the kernel at a random address; the firmware's copy is wiped once the kernel's own
    // page tables are in place (a failure on the way returns through it, so it stays intact until then).
    if let Some((old, new, size)) = if cfg!(feature = "no-kaslr") { None } else { kaslr_move() } {
        let at = (kernel_main as usize as u64).wrapping_add(new.wrapping_sub(old));
        // SAFETY: `kernel_main` at its place in the relocated copy, with its own type.
        let main: extern "C" fn(u64, u64, u64) -> Status = unsafe { core::mem::transmute(at as usize) };
        return main(old, new, size);
    }
    kernel_main(0, 0, 0)
}

extern "C" fn kernel_main(old: u64, new: u64, size: u64) -> Status {
    for (k, v) in [old, new, size].into_iter().enumerate() { KASLR[k].store(v, Ordering::Relaxed); }
    let fw_flag = |name| {
        let mut byte = [0u8; 1];
        uefi::runtime::get_variable(name, &uefi::runtime::VariableVendor::GLOBAL_VARIABLE, &mut byte)
            .ok().and_then(|(data, _)| data.first().copied())
    };
    match (fw_flag(uefi::cstr16!("SecureBoot")), fw_flag(uefi::cstr16!("SetupMode"))) {
        (Some(1), Some(0)) => serial::write_line("[ ok ] UEFI Secure Boot reported enabled (user mode)"),
        (Some(0), _) => serial::write_line("[info] UEFI Secure Boot reported disabled"),
        _ => serial::write_line("[info] UEFI Secure Boot state unavailable or inconsistent"),
    }
    if !arch::supports_nx() {
        serial::write_line("[fail] AuroraOS requires CPU NX support");
        return Status::UNSUPPORTED;
    }
    let image = {
        use uefi::proto::loaded_image::LoadedImage;
        let Ok(loaded) = boot::open_protocol_exclusive::<LoadedImage>(boot::image_handle()) else {
            return Status::LOAD_ERROR;
        };
        trial::take_nonce(&loaded);
        let (base, size) = loaded.info();
        // After the KASLR move the kernel runs from its copy, not from where the firmware loaded it.
        let (base, size) = if new != 0 { (new as *const core::ffi::c_void, size) } else { (base, size) };
        if base.is_null() || base as u64 % 4096 != 0 || size < 4096 { return Status::LOAD_ERROR; }
        // Only borrow the header, not sections containing mutable statics.
        // SAFETY: the firmware loaded the image at `base` with at least one page (checked), and nothing writes its header.
        let header = unsafe { core::slice::from_raw_parts(base.cast::<u8>(), 4096) };
        let Some(image) = arch::pe::Image::parse(base as u64, header, size) else {
            serial::write_line("[fail] unsupported kernel PE page layout");
            return Status::LOAD_ERROR;
        };
        image
    };

    // 1. Framebuffer from the firmware's Graphics Output Protocol.
    let gop_handle = boot::get_handle_for_protocol::<GraphicsOutput>().ok();
    let fb = if let Some(handle) = gop_handle {
        let mut gop = boot::open_protocol_exclusive::<GraphicsOutput>(handle).expect("open GOP");
        // virtio-gpu (and other Blt-only adapters) give no framebuffer: the
        // desktop draws into RAM and a user-mode driver shows it. Prefer 1280x800.
        let blt_only = matches!(gop.current_mode_info().pixel_format(), PixelFormat::BltOnly);
        if RAM_ONLY && blt_only {
            serial::write_line("[warn] RAM-only diagnostics require a linear GOP framebuffer; leaving firmware in control");
            return Status::UNSUPPORTED;
        }
        // The modes the firmware offers, and the one set on the boot volume (`display mode`), if it is offered.
        let wanted = read_display_conf();
        {
            let mut d = DISPLAY_MODES.lock();
            d.wanted = wanted;
            for m in gop.modes() {
                let (w, h) = m.info().resolution();
                let px = !matches!(m.info().pixel_format(), PixelFormat::BltOnly) || blt_only;
                let r = (w.min(u16::MAX as usize) as u16, h.min(u16::MAX as usize) as u16);
                if px && d.n < d.modes.len() && !d.modes[..d.n].contains(&r) { let n = d.n; d.modes[n] = r; d.n += 1; }
            }
        }
        let pick = wanted.map(|(w, h)| (w as usize, h as usize)).or(if blt_only { Some((1280, 800)) } else { None });
        if let Some(res) = pick {
            if gop.current_mode_info().resolution() != res {
                let want = gop.modes().find(|m| m.info().resolution() == res && (blt_only || !matches!(m.info().pixel_format(), PixelFormat::BltOnly)));
                if let Some(m) = want { if gop.set_mode(&m).is_ok() && wanted.is_some() { DISPLAY_MODES.lock().applied = true; } }
            } else if wanted.is_some() { DISPLAY_MODES.lock().applied = true; }
        }
        let mi = gop.current_mode_info();
        let (w, h) = mi.resolution();
        DISPLAY_MODES.lock().current = (w as u32, h as u32);
        if blt_only {
            // Blt-only GOP: the virtio GPU, whose driver can show more outputs from the same buffer: room for
            // three extended ones as wide as the primary output.
            ram_framebuffer(w, h, (1 + aurora_gfx::compositor::MAX_EXT) * w)
        } else {
            let rgb = matches!(mi.pixel_format(), PixelFormat::Rgb);
            let ptr = gop.frame_buffer().as_mut_ptr() as *mut u32;
            video::Framebuffer { ptr, w, h, stride: mi.stride(), rgb, shadow: false }
        }
    } else {
        if RAM_ONLY {
            serial::write_line("[warn] RAM-only diagnostics require a linear GOP framebuffer");
            return Status::UNSUPPORTED;
        }
        // An adapter without a GOP ROM can be initialized by a staged display
        // driver after boot services exit. Without a match, output is serial-only.
        ram_framebuffer(1280, 800, 1280)
    };
    if fb.shadow {
        let mut s = video::SCREEN.lock();
        s.phys = fb.ptr as u64; s.w = fb.w as u32; s.h = fb.h as u32; s.stride = fb.stride as u32;
        s.regions.resize(fb.w as u32, fb.h as u32);
        drop(s);
        // The GPU layer buffer (`video::layer`): a header page and room for a layer as large as the screen.
        let pages = 1 + (fb.w * fb.h * 4).div_ceil(4096);
        if let Ok(p) = boot::allocate_pages(AllocateType::AnyPages, MemoryType::LOADER_DATA, pages) {
            // SAFETY: the pages just allocated.
            unsafe { core::ptr::write_bytes(p.as_ptr(), 0, pages * 4096) };
            video::layer::BUF.store(p.as_ptr() as u64, Ordering::Relaxed);
            video::layer::CAP.store((fb.w * fb.h) as u64, Ordering::Relaxed);
        }
    }

    // 2. Kernel heap carved out of loader memory before we own the machine.
    let pages = HEAP_MIB * 1024 * 1024 / 4096;
    let heap = boot::allocate_pages(AllocateType::AnyPages, MemoryType::LOADER_DATA, pages)
        .expect("heap pages");
    // SAFETY: called once, with pages just allocated for the heap alone; nothing has allocated from it yet.
    unsafe { heap::init(heap.as_ptr(), pages * 4096, Some(boot_entropy())) };

    klog!("{}", VERSION);
    let heap_ok = heap::self_test();
    klog!("{} Kernel heap: guarded headers, red zones and poisoning on; self-test {}", if heap_ok { "[ ok ]" } else { "[FAIL]" }, if heap_ok { "caught an overrun, a damaged header and a double free" } else { "did not catch the damage" });
    klog!("[ ok ] Kernel heap: slab caches for blocks up to 512 bytes in {} size classes", heap::slab_stats().2);
    if PERFORMANCE_LIVE { klog!("[info] performance-live: RAM-only diagnostic; storage, network and USB drivers disabled"); }
    let native_probe = if NATIVE_PROBE {
        klog!("[info] native GPU live probe: RAM root, storage controllers disabled");
        let probe = read_native_probe();
        if probe.is_none() { klog!("[warn] native GPU live probe: could not read driver from EFI boot volume"); }
        probe
    } else { None };
    let enrollment_verifier = if RAM_ONLY || cfg!(feature = "test-accounts") { None } else { read_enrollment_verifier() };
    if gop_handle.is_none() { klog!("[info] no UEFI GOP; using {}x{} RAM screen buffer for a staged display driver", fb.w, fb.h); }
    else if fb.shadow { klog!("[ ok ] UEFI GOP {}x{} Blt only (no framebuffer): desktop draws into a {} KiB RAM screen buffer at {:#x} for the display driver", fb.w, fb.h, fb.w * fb.h * 4 / 1024, fb.ptr as usize); }
    else { klog!("[ ok ] UEFI GOP {}x{} {}", fb.w, fb.h, if fb.rgb { "RGB" } else { "BGR" }); }
    klog!("[ ok ] Heap {} MiB at {:#x}", HEAP_MIB, heap.as_ptr() as usize);

    // ACPI root pointer from the firmware configuration table.
    let rsdp = uefi::system::with_config_table(|t| {
        t.iter().find(|e| e.guid == uefi::table::cfg::ACPI2_GUID)
            .or_else(|| t.iter().find(|e| e.guid == uefi::table::cfg::ACPI_GUID))
            .map(|e| e.address as u64)
    });

    // 3. Leave firmware boot services: from here the kernel owns the hardware.
    // SAFETY: no boot-services pointer or protocol is used after this line.
    let mmap = unsafe { boot::exit_boot_services(None) };
    let usable: u64 = mmap.entries()
        .filter(|d| matches!(d.ty, MemoryType::CONVENTIONAL | MemoryType::BOOT_SERVICES_CODE | MemoryType::BOOT_SERVICES_DATA))
        .map(|d| d.page_count * 4096)
        .sum();
    let ram: Vec<(u64, u64)> = mmap.entries()
        .filter(|d| matches!(d.ty, MemoryType::CONVENTIONAL | MemoryType::LOADER_CODE | MemoryType::LOADER_DATA | MemoryType::BOOT_SERVICES_CODE
            | MemoryType::BOOT_SERVICES_DATA | MemoryType::RUNTIME_SERVICES_CODE | MemoryType::RUNTIME_SERVICES_DATA | MemoryType::ACPI_RECLAIM | MemoryType::ACPI_NON_VOLATILE))
        .map(|d| (d.phys_start, d.phys_start + d.page_count * 4096)).collect();
    let top = mmap.entries().map(|d| d.phys_start + d.page_count * 4096).max().unwrap_or(4 << 30);
    // Free RAM for the frame pool (page tables, programs' pages, shared memory), outside the heap and the image.
    let free_ram: Vec<(u64, u64)> = mmap.entries().filter(|d| d.ty == MemoryType::CONVENTIONAL)
        .map(|d| (d.phys_start, d.phys_start + d.page_count * 4096)).collect();
    // Two free pages below 1 MiB: the AP start-up trampoline and the S3 wake vector.
    let mut low: Vec<u64> = Vec::new();
    for d in mmap.entries().filter(|d| d.ty == MemoryType::CONVENTIONAL) {
        for i in 0..d.page_count {
            let a = d.phys_start + i * 4096;
            if a >= 0x8000 && a + 4096 <= 0x9F000 && low.len() < 2 { low.push(a); }
        }
    }
    if let Some(&a) = low.first() { smp::TRAMPOLINE.store(a, Ordering::SeqCst); }
    if let Some(&a) = low.get(1) { smp::WAKE_PAGE.store(a, Ordering::SeqCst); }
    // LOADER_DATA includes the heap arena. Count other reserved RAM once,
    // then add only the occupied part of the arena in a live sample.
    let ram_total: u64 = ram.iter().map(|&(start, end)| end - start).sum();
    let ram_fixed = ram_total.saturating_sub(usable).saturating_sub((pages * 4096) as u64)
        .saturating_add(low.len() as u64 * 4096);
    klog!("[ ok ] Exited boot services, {} MiB usable", usable / (1024 * 1024));
    klog!("[ ok ] Serial COM1 115200 8N1");

    // 4. CPU tables, interrupts, timer, keyboard, mouse.
    arch::gdt::init();
    klog!("[ ok ] GDT + TSS loaded (double-fault stack)");
    paging::set_nx(arch::harden_cpu(false).nx);
    let gib = paging::init(ram, top, &image, &low);
    let hard = arch::harden_cpu(true);
    assert!(hard.nx && arch::supervisor_write_protected() && paging::image_permissions_match(&image));
    klog!("[ ok ] Paging: own PML4, {} GiB identity-mapped", gib);
    let pool = paging::add_ram(&free_ram);
    klog!("[ ok ] Frames: {} MiB of free RAM for page tables and programs' memory, apart from the {} MiB kernel heap", pool >> 20, HEAP_MIB);
    klog!("[ ok ] NX: EFER.NXE on; kernel image W^X, supervisor write protection; {} AP/S3 trampoline exceptions", low.len());
    let (k_old, k_new, k_size) = (KASLR[0].load(Ordering::Relaxed), KASLR[1].load(Ordering::Relaxed), KASLR[2].load(Ordering::Relaxed));
    if k_new != 0 {
        // Nothing runs from the firmware's copy any more: fill it with breakpoints so it offers no code to reuse.
        // SAFETY: the firmware's copy of the image, which nothing runs from or points into since the move.
        unsafe { core::ptr::write_bytes(k_old as *mut u8, 0xCC, k_size as usize) };
        klog!("[ ok ] KASLR: kernel image ({} KiB) moved from {:#x} to {:#x} at boot; the firmware's copy is wiped", k_size / 1024, k_old, k_new);
    } else if cfg!(feature = "no-kaslr") {
        klog!("[info] KASLR: off in this build; kernel image at {:#x}", image.base);
    } else {
        klog!("[warn] KASLR: kernel image left at {:#x} (no random generator, relocation table or free room)", image.base);
    }
    klog!("{} SMEP {}, SMAP {}, UMIP {}: {}",
        if hard.smep && hard.smap { "[ ok ]" } else { "[warn]" }, onoff(hard.smep), onoff(hard.smap), onoff(hard.umip),
        match (hard.smep, hard.smap) {
            (true, true) => "the kernel cannot run or touch user pages directly",
            (false, true) => "the kernel cannot touch user pages directly, but this CPU lets it run them",
            (true, false) => "the kernel cannot run user pages, but this CPU lets it touch them",
            (false, false) => "this CPU does not keep the kernel from running or touching user pages",
        });
    let cet = core::arch::x86_64::__cpuid_count(7, 0);
    let (cet_ss, cet_ibt) = (cet.ecx & (1 << 7) != 0, cet.edx & (1 << 20) != 0);
    klog!("[ ok ] Kernel hardening: random stack cookie, KCFI type checks on indirect calls; CET in this CPU: shadow stack {}, IBT {} (not enabled)",
        if cet_ss { "yes" } else { "no" }, if cet_ibt { "yes" } else { "no" });
    if !fb.shadow { paging::map_mmio(fb.ptr as u64, (fb.stride * fb.h * 4) as u64); }
    let acpi = rsdp.and_then(|r| drivers::acpi::parse(r, gib << 30));
    match &acpi {
        Some(a) => klog!("[ ok ] ACPI {} rev {}: {} CPU(s), {} I/O APIC, tables {}", a.oem, a.revision, a.cpus, a.ioapics, a.tables.join(" ")),
        None => klog!("[warn] ACPI tables not found"),
    }
    if let Some(a) = &acpi {
        klog!("{}", acpi_events::init(a));
        klog!("[ ok ] acpi: {}", acpi_events::describe(a));
    }
    // SAFETY: `parse` found the DMAR table whole, and ACPI tables stay mapped and unchanged.
    klog!("{}", iommu::init(acpi.as_ref().and_then(|a| a.dmar).map(|(t, n)| unsafe { core::slice::from_raw_parts(t as *const u8, n) }), acpi.as_ref().is_some_and(|a| a.tables.iter().any(|t| t == "IVRS")), gib << 30));
    let tpm = measure::init(acpi.as_ref().and_then(|a| a.tpm2));
    klog!("{} {}", if measure::present() { "[ ok ]" } else { "[info]" }, tpm);
    measure::measure(measure::PCR_BOOT, VERSION.as_bytes(), &format!("kernel {}", VERSION));
    if let Some(a) = &acpi {
        smp::init(a.lapic, &a.apic_ids);
        match a.slp_typ_s3 {
            Some(_) if RAM_ONLY => klog!("[info] power: S3 disabled during RAM-only diagnostics"),
            Some(t) if a.facs != 0 => klog!("[ ok ] power: ACPI S3 sleep available (SLP_TYP {}, FACS {:#x}), wake by RTC alarm", t, a.facs),
            _ => klog!("[warn] power: firmware offers no ACPI S3 (sleep disabled)"),
        }
    }
    let media_topology = acpi.as_ref().map_or(intel_media::Topology::Absent, |a| a.intel_media);
    if NATIVE_PROBE {
        use intel_media::Topology::*;
        let disposition = match media_topology {
            Absent => "no DMAR table",
            Invalid => "invalid or duplicate DMAR table",
            Unrouted => "DMAR does not route the root IGD",
            Reserved => "DMAR reports an IGD or unresolved reserved-memory scope",
            Candidate(_) => "DMAR route candidate only; no isolated domain installed",
        };
        klog!("[info] Intel VCS: {}; DMA submission disabled", disposition);
    }
    assert!(paging::user_policy_self_check(), "user paging policy failed");
    klog!("[ ok ] User paging policy: W^X and complete syscall buffer validation");
    proc::init();
    proc::set_boot_unix(rtc::read().epoch());
    arch::idt::init();
    x86_64::instructions::interrupts::int3();
    let bp = arch::idt::BREAKPOINTS.load(Ordering::SeqCst);
    klog!("{} IDT loaded, int3 handled ({})", if bp == 1 { "[ ok ]" } else { "[fail]" }, bp);
    arch::pic::init(100);
    x86_64::instructions::interrupts::enable();
    let t0 = arch::idt::TICKS.load(Ordering::SeqCst);
    let mut spins = 0u64;
    while arch::idt::TICKS.load(Ordering::SeqCst) < t0 + 10 && spins < 2_000_000_000 {
        core::hint::spin_loop();
        spins += 1;
    }
    let ticks = arch::idt::TICKS.load(Ordering::SeqCst) - t0;
    klog!("{} PIC remapped, PIT timer {} Hz ({} ticks)", if ticks >= 10 { "[ ok ]" } else { "[fail]" }, 100, ticks);
    if acpi.is_some() {
        let per = smp::calibrate();
        smp::lapic_enable(false);
        klog!("[ ok ] smp: local APIC timer calibrated, {} counts per 10 ms", per);
        for l in smp::start_aps() { klog!("{}", l); }
        klog!("[ ok ] smp: {} CPU(s) online; user processes run on cpu1+, desktop on cpu0", smp::online());
    }

    let now = rtc::read().with_offset(tz_offset_min());
    klog!("[ ok ] RTC {} (UTC+2)", now.iso());
    let cpu_rng = hardware_entropy().is_some();
    if !cpu_rng { entropy::prime(); }
    if !aurora_crypto::rng::set_entropy(entropy::word) {
        panic!("entropy unavailable; refusing to initialize storage or accounts");
    }
    let (events, jitter, _, _) = entropy::stats();
    let fw = match FW_RNG.load(Ordering::Relaxed) { 0 => String::new(), n => format!(", {} bytes from the firmware", n) };
    if cpu_rng {
        klog!("[ ok ] random: ChaCha20 DRBG seeded from the CPU generator mixed with the entropy pool ({} events, {} jitter samples{}), fast key erasure", events, jitter, fw);
    } else {
        klog!("[warn] random: no CPU generator; ChaCha20 DRBG seeded from the entropy pool alone ({} events, {} jitter samples{}); interrupts keep adding to it", events, jitter, fw);
    }
    if TEST_SERIAL { klog!("[warn] test serial tracing enabled; do not enter real credentials or data"); }
    klog!("[ ok ] crypto: Argon2id PINs, XChaCha20-Poly1305 files, X25519 escrow, Ed25519 programs (key {})", aurora_crypto::sign::fingerprint(SIGNING_PUB));

    // 5. Devices, then the root volume.
    let acpi = acpi.map(|mut a| { if RAM_ONLY { a.t.slp_typ_s3 = None; } a });
    let (mut hw, mut probes) = hw::bring_up(acpi, RAM_ONLY, &mut |l| klog!("{}", l));
    let mut drivers = udrv::Drivers::new(media_topology);
    if !RAM_ONLY {
        let mut all = Vec::new();
        for (name, img, _, _) in BOOT_DRIVERS { all.extend_from_slice(name.as_bytes()); all.push(0); all.extend_from_slice(&aurora_crypto::sha256(&[img])); }
        measure::measure(measure::PCR_BOOT, &all, &format!("built-in drivers: {} signed images", BOOT_DRIVERS.len()));
        let disks = start_storage(&mut drivers, &mut hw.pci, &mut |l| klog!("{}", l));
        for (i, d) in disks.into_iter().enumerate() { probes.insert(i, hw::Probe::User(d)); }
        // Controllers whose disks can come and go after boot, with the disks they serve now.
        for d in hw.pci.iter() {
            let kind = match (d.class, d.subclass) { (0x01, 0x06) => "sata", (0x01, 0x04) => "sas", _ => continue };
            let bdf = (d.bus, d.dev, d.func);
            if !ublk::ready(bdf) { continue; }
            let b = ubay::Bay::new(bdf, kind);
            klog!("[ ok ] storage: {} bay {:02x}:{:02x}.{} watched for disks arriving and leaving ({} now)", kind, bdf.0, bdf.1, bdf.2, b.disks.len());
            hw.bays.push(b);
        }
    }
    start_sound(&mut drivers, &mut hw, &mut |l| klog!("{}", l));
    start_usb(&mut drivers, &mut hw, &mut |l| klog!("{}", l));
    start_bmc(&mut drivers, &mut hw, &mut |l| klog!("{}", l));
    start_ps2(&mut drivers, &mut |l| klog!("{}", l));
    start_legacy(&mut drivers, &mut |l| klog!("{}", l));
    start_hostile(&mut drivers, &mut hw.pci, &mut |l| klog!("{}", l));
    let mut drives = Vec::new();
    let (mut fs, disk, others) = if RAM_ONLY {
        let (fs, label) = ram_root(now.epoch(), &mut drives);
        (fs, label, Vec::new())
    } else { mount_root(now.epoch(), probes, &mut drives, enrollment_verifier) };
    hw.drives = drives;
    let rec = format!("{} mount #{} {}\n", now.iso(), fs.mounts(), VERSION);
    let _ = fs.write_file(&Cred::KERNEL, "/var/log/boot.log", rec.as_bytes(), true);
    let _ = fs.sync();
    let mut installed = 0;
    {
        let _ = aush::seed::ensure_layout(&mut fs);
        #[allow(unused_mut)]
        let mut samples = alloc::vec![("appdemo", SAMPLE_APP), ("hello-tool", SAMPLE_TOOL), ("sandboxapp", SAMPLE_SANDBOX), ("hwcheck", SAMPLE_HWCHECK), ("nettest", SAMPLE_NETTEST), ("tlsget", SAMPLE_TLSGET)];
        #[cfg(feature = "test-serial")]
        samples.push(("iowriter", SAMPLE_IOWRITER));
        for (n, img) in samples {
            let path = format!("/System/Library/Packages/{}.aap", n);
            if fs.stat(&Cred::KERNEL, &path).is_ok() { let _ = fs.write_file(&Cred::KERNEL, &path, img, false); }
            else { let _ = fs.provision_file(&path, 0, aurafs::Sphere::System, aurafs::NodeKind::File, img); }
        }
        #[cfg(feature = "test-serial")]
        {
            if fs.stat(&Cred::KERNEL, "/System/Library/Testing").is_err() { let _ = fs.provision_dir("/System/Library/Testing", 0, aurafs::Sphere::System); }
            let path = "/System/Library/Testing/appdemo-1.1.0.aap";
            if fs.stat(&Cred::KERNEL, path).is_ok() { let _ = fs.write_file(&Cred::KERNEL, path, SAMPLE_APPDEMO_NEXT, false); }
            else { let _ = fs.provision_file(path, 0, aurafs::Sphere::System, aurafs::NodeKind::File, SAMPLE_APPDEMO_NEXT); }
        }
        #[cfg(feature = "test-serial")]
        if fs.stat(&Cred::KERNEL, "/System/Library/Certificates/aurora-test-ca.der").is_err() {
            let _ = fs.provision_file("/System/Library/Certificates/aurora-test-ca.der", 0, aurafs::Sphere::System, aurafs::NodeKind::File, TEST_CA);
        }
    }
    {
        let mut all = Vec::new();
        for (name, img) in PROGRAMS { all.extend_from_slice(name.as_bytes()); all.push(0); all.extend_from_slice(&aurora_crypto::sha256(&[img])); }
        measure::measure(measure::PCR_BOOT, &all, &format!("built-in programs: {} signed images", PROGRAMS.len()));
    }
    for (name, img) in PROGRAMS {
        let path = format!("/bin/{}", name);
        let r = if fs.stat(&Cred::KERNEL, &path).is_ok() { fs.write_file(&Cred::KERNEL, &path, img, false) }
                else { fs.provision_file(&path, 0, aurafs::Sphere::System, aurafs::NodeKind::File, img) };
        if r.is_ok() { installed += 1; }
    }
    let _ = fs.sync();
    klog!("[ ok ] Installed {} user programs in /bin (ring 3, own address space each)", installed);
    let u = fs.usage();
    klog!("[ ok ] AuraFS: {} of {} KiB free, {} inodes free", u.free_blocks * 4, u.blocks * 4, u.free_inodes);

    // 6. Session + desktop.
    let display = if fb.shadow { format!("{}x{} RAM screen buffer (user-mode display driver)", fb.w, fb.h) } else { format!("{}x{} UEFI GOP", fb.w, fb.h) };
    let host = Kernel { phys: usable, cpu: hw::cpu_brand(), display, disk, hw, drivers, swap: None, jobs: Vec::new(), rec: None };
    let user = "alice";
    #[cfg(feature = "test-accounts")]
    let mut session = Session::new(fs, host, user);
    #[cfg(not(feature = "test-accounts"))]
    let mut session = Session::new_locked(fs, host);
    session.audit(Some("kernel"), &format!("system started: {}", VERSION));
    if let Ok(list) = session.fs.root.read_file(&Cred::KERNEL, aush::revoke::FILE) {
        match set_revocation(&list) {
            Ok(g) => klog!("[ ok ] revocation list generation {} in force", g),
            Err(e) => klog!("[FAIL] revocation list {}: {}; nothing revoked", aush::revoke::FILE, e),
        }
    }
    // The Terminal is text-only on every image except the scripted diagnostic one.
    session.strict_surface = !TEST_SERIAL;
    {
        let mut drives = core::mem::take(&mut session.host.hw.drives);
        mount_others(&mut session.fs, others, &mut drives, now.epoch(), &mut session.host.swap);
        // Files mapped shared are read and written through the kernel's page cache.
        session.fs.cache = Some(&shm::CACHE);
        session.host.hw.drives = drives;
        mount_usb_sticks(&mut session, now.epoch());
        session.mounts_changed();
    }
    // The service manager is the first process, before drivers and the shell.
    let init_on = !NATIVE_PROBE && !PERFORMANCE_LIVE;
    // With initd, the port daemons (powerd, ...) are its units: it starts them and the kernel no longer does.
    proc::set_init_managed(init_on);
    if init_on { start_init(); }
    let mut init_restarts = apppkg::Restarts::new(INIT_RESTART_LIMIT, INIT_RESTART_WINDOW_MS);
    if NATIVE_PROBE {
        session.host.drivers.start_native_probe(native_probe, &mut session.host.hw.pci, &verify_owned, &mut |l| klog!("{}", l));
    } else if !PERFORMANCE_LIVE {
        start_drivers(&mut session, fb.shadow);
    }
    let mut session = Console { s: session, queue: VecDeque::new(), shell: u32::MAX, fresh_cwd: false, player: None,
        resource: telemetry::Recorder::default(), ram_total, ram_fixed,
        shell_restarts: apppkg::Restarts::new(SHELL_RESTART_LIMIT, SHELL_RESTART_WINDOW_MS),
        pending: VecDeque::new(), once: Vec::new(), refused: Vec::new(),
        locks: fslock::Locks::default(), watches: fslock::Watches::default(), files: aush::files::Files::default(), net_waits: Vec::new(), net_waits_ms: 0,
        elev: VecDeque::new(), elev_refused: Vec::new(), account_ids: Vec::new(), parked_shells: Vec::new(), switch: None };
    if cfg!(feature = "test-accounts") {
        match start_shell(&mut session) {
            Some(pid) => klog!("[ ok ] Aura Shell ready in user mode (/bin/aush pid {}, ring 3), session {}  -  type `calls` in Terminal", pid, user),
            None => klog!("[warn] Aura Shell running in the kernel (user-mode shell failed to start)"),
        }
    }
    klog!("[ ok ] Desktop ready  -  Super+Space opens Find, Super+L locks the screen (also after 5 min idle)");
    let term = LOG.lock().clone();
    let mut desktop = udesk::Screen::new(fb.w, fb.h, fonts, &mut session, term, now.bar());
    if PERFORMANCE_LIVE {
        // This image has no persistent volumes or credentials to unlock.
        use aurora_gfx::desktop::{App, Event, Key};
        desktop.idle_reset(&mut session);
        desktop.close(App::Terminal, &mut session);
        desktop.close(App::Files, &mut session);
        desktop.ensure_open(App::TaskManager, &mut session);
        desktop.handle(Event::Key(Key::Tab), &mut session);
        desktop.handle(Event::Key(Key::Tab), &mut session);
    } else {
        desktop.lock("boot", &mut session);
    }
    fb.present(desktop.render(&mut session).0);
    { let (u, _) = heap::stats(); serial::write_line(&format!("[ ok ] First frame presented ({} KiB of kernel heap in use, {} KiB of it block cache)", u / 1024, BC_BLOCKS.load(Ordering::Relaxed) as usize * aurafs::BLOCK / 1024)); }
    // Boot time for the performance baseline: from the kernel's first timer tick to the first frame.
    FIRST_FRAME_MS.store(arch::idt::TICKS.load(Ordering::Relaxed) * 10, Ordering::Relaxed);
    serial::write_line(&format!("[info] boot: first frame after {} ms of kernel uptime", FIRST_FRAME_MS.load(Ordering::Relaxed)));
    desk_trace(desktop.take_trace());

    // 7. Event loop: sleep until an interrupt, then route input.
    let (mut px, mut py) = ((fb.w / 2) as i32, (fb.h / 2) as i32);
    let mut button = false;
    // When raw input (any key, modifiers included, or pointer motion) last arrived: the display wakes on it
    // even while blanked, when no frames are drawn and the desktop's own idea of the last input is not current.
    let mut raw_input_at: u64 = 0;
    let mut last_min = now.minute;
    let (mut last_bars, mut next_bars) = (0u8, 0u64);
    let mut media_full = false;
    // PCI Express slots that take drives while running.
    let mut slots = hotplug::slots(&session.s.host.hw.pci);
    for sl in &slots { klog!("[ ok ] hotplug: PCIe slot {} (bus {:02x}) watched for drives{}", sl.name(), sl.sec, if sl.present() { ", occupied at boot" } else { "" }); }
    let mut hotplug_at = 0u64;
    let mut backup_at = 0u64;
    // The power daemon: the sleep and wake policy from here on.
    pwrport::start(&mut session.s);
    // Battery, lid and thermal readings: the firmware's AML runs in acpid, never in the kernel.
    acpisvc::start(session.s.host.hw.acpi.as_ref());
    // An emergency power-off in an earlier boot is reported (power status) until the next one.
    if let Ok(b) = session.s.fs.read_file(&Cred::KERNEL, pwrprov::EMERGENCY_LOG) {
        let last = String::from_utf8_lossy(&b).lines().last().map(String::from);
        if let Some(l) = &last { klog!("[warn] power: the last emergency power-off: {}", l); }
        pwrprov::previous_emergency(last);
    }
    // Desktops of sessions running in the background (fast user switching), by uid.
    let mut parked: Vec<(u32, udesk::Screen)> = Vec::new();
    // App windows of programs (`CALL_SURFACE`).
    let mut surfaces = surface::Surfaces::default();
    let mut held_full = false;
    // Whether desktopd was last told the display driver composes GPU layers.
    let mut layers_told = false;
    watchdog::arm();
    loop {
        watchdog::phase(watchdog::IDLE);
        telemetry::halt();
        watchdog::pass();
        let mut redraw = if core::mem::take(&mut media_full) || held_full { Redraw::Full } else { Redraw::None };
        let bump = |r: Redraw, acc: &mut Redraw| {
            *acc = match (*acc, r) { (Redraw::Full, _) | (_, Redraw::Full) => Redraw::Full, (Redraw::Cursor, _) | (_, Redraw::Cursor) => Redraw::Cursor, _ => Redraw::None };
        };
        if ups2::poll() > 0 { raw_input_at = arch::idt::TICKS.load(Ordering::Relaxed) * 10; }
        uchr::pump();
        recording_pump(&mut session);
        while let Some(k) = keyboard::pop_key() {
            let r = desktop.handle(Event::Key(k), &mut session);
            bump(r, &mut redraw);
        }
        // USB HID: keyboard reports become keys, mouse reports join the PS/2 stream.
        let mut usb_motion: Vec<(i32, i32, bool)> = Vec::new();
        let mut usb_keys: Vec<aurora_gfx::Key> = Vec::new();
        let mut usb_report = false;
        // USB devices that appear while devd runs: it chooses their driver (checked against the class here).
        let devd = proc::init_service("devd");
        let now_ms = arch::idt::TICKS.load(Ordering::Relaxed) * 10;
        for x in session.s.host.hw.usb.iter_mut() { for l in x.matching(devd, now_ms) { klog!("{}", l); } }
        if sync_displays(devd, now_ms, (fb.w, fb.h), fb.stride) {
            desktop.set_outputs(&video::desk_list(), &mut session);
            (px, py) = video::pointer_onto_outputs(px, py, fb.w, fb.h);
            redraw = Redraw::Full;
        }
        if let Some(b) = session.s.host.hw.bmc.as_mut() { b.sync(devd, now_ms, &mut |l| klog!("{}", l)); }
        if sync_bays(&mut session.s, rtc::read().epoch(), devd, now_ms) { redraw = Redraw::Full; }
        if let Some(l) = trial::history(&mut session.s.fs, FIRST_FRAME_MS.load(Ordering::Relaxed)) { klog!("{}", l); }
        if trial::pending() {
            if let Some(l) = trial::check(&mut session.s.fs, now_ms, FIRST_FRAME_MS.load(Ordering::Relaxed)) { klog!("{}", l); }
        }
        for x in session.s.host.hw.usb.iter_mut() {
            for (role, rep) in x.poll() {
                usb_report = true;
                // The legacy-USB test looks for the first report per role on EHCI and UHCI.
                if x.kind != "xhci" { first_report(x.kind, role); }
                match role {
                    uusb::Role::Keyboard => {
                        for (u, m) in x.new_keys(&rep) {
                            if let Some(k) = hw::usb_key(u, m) { usb_keys.push(k); }
                            if let Some(k) = keyboard::take_pending() { usb_keys.push(k); }
                        }
                    }
                    uusb::Role::Mouse => usb_motion.push((rep[1] as i8 as i32, rep[2] as i8 as i32, rep[0] & 1 != 0)),
                }
            }
        }
        if usb_report { raw_input_at = arch::idt::TICKS.load(Ordering::Relaxed) * 10; }
        // Hot plug: mount sticks that arrived, drop the ones pulled out.
        if sync_usb_sticks(&mut session.s, rtc::read().epoch(), false) { redraw = Redraw::Full; }
        watchdog::phase(watchdog::NETWORK);
        if session.s.host.hw.nic.is_none() {
            if let Some(mac) = udrv::nic_ready() {
                let nic = drivers::nic::UserNic::new(mac);
                serial::write_line(&format!("[ ok ] {}: user-mode driver ready, per-boot local MAC, link {}", udrv::nic_name().0, if nic.link_up() { "up" } else { "down" }));
                serial::write_line("[ ok ] net: smoltcp 0.12 TCP/IP stack on eth0 (ARP, IPv4, DHCP, ICMP, UDP, DNS, TCP), run by the netd service");
                let mut net = drivers::stack::Net::new(nic);
                // Rules kept from earlier starts.
                let admin = Cred { uid: 0, admin: true };
                if let Ok(text) = session.s.fs.read_file(&admin, drivers::stack::FW_FILE) {
                    let n = net.firewall.load_text(&String::from_utf8_lossy(&text));
                    serial::write_line(&format!("[ ok ] firewall: {} rule(s) loaded from {}", n, drivers::stack::FW_FILE));
                }
                // The admin's static address, kept from earlier starts.
                if let Some(cfg) = session.s.fs.read_file(&admin, drivers::stack::NET_FILE).ok().and_then(|t| drivers::stack::StaticV4::load(&String::from_utf8_lossy(&t))) {
                    // No netd yet (initd starts it): kept, and applied when it is taken over.
                    if net.service().is_none() {
                        net.static_v4 = Some(cfg);
                        serial::write_line(&format!("[ ok ] net: eth0 {} (from {}; applied when netd starts)", cfg.text(), drivers::stack::NET_FILE));
                    } else { match net.ifconfig(Some(cfg)) {
                        Ok(_) => serial::write_line(&format!("[ ok ] net: eth0 {} (from {})", cfg.text(), drivers::stack::NET_FILE)),
                        Err(e) => serial::write_line(&format!("[warn] net: the static address in {} was not applied: {}", drivers::stack::NET_FILE, e)),
                    } }
                    net.net_dirty = false;
                }
                // Remembered Wi-Fi networks: told to netd when it starts.
                if let Ok(text) = session.s.fs.read_file(&Cred::KERNEL, drivers::stack::WIFI_FILE) {
                    let n = net.wifi_load(&String::from_utf8_lossy(&text));
                    serial::write_line(&format!("[ ok ] wifi: {} remembered network(s) loaded from {}", n, drivers::stack::WIFI_FILE));
                }
                session.s.host.hw.nic = Some(net);
            }
        }
        if let Some(n) = session.s.host.hw.nic.as_mut() {
            n.poll();
            let fs = &mut session.s.fs.root;
            n.serve_step(&mut |path| http_public(fs, path));
            n.poll();
            for l in n.events.drain(..) {
                let tag = if l.starts_with("net: the network service") || l.starts_with("netd:") || l.starts_with("panic") { "[warn]" } else { "[ ok ]" };
                serial::write_line(&format!("{} {}", tag, l));
            }
            for l in n.firewall.log.drain(..) { svclog!("[deny] {}", l); }
            if core::mem::take(&mut n.firewall.dirty) {
                let text = n.firewall.save_text();
                let admin = Cred { uid: 0, admin: true };
                let ok = session.s.fs.write_file(&admin, drivers::stack::FW_FILE, text.as_bytes(), false).is_ok() && session.s.fs.sync_all().is_ok();
                serial::write_line(&format!("{} firewall: {} rule(s) saved to {}", if ok { "[ ok ]" } else { "[warn]" }, n.firewall.rules.len(), drivers::stack::FW_FILE));
            }
            if core::mem::take(&mut n.net_dirty) {
                let text = n.static_v4.map_or(String::from("dhcp\n"), |s| s.text() + "\n");
                let admin = Cred { uid: 0, admin: true };
                let ok = session.s.fs.write_file(&admin, drivers::stack::NET_FILE, text.as_bytes(), false).is_ok() && session.s.fs.sync_all().is_ok();
                serial::write_line(&format!("{} net: eth0 configuration saved to {} ({})", if ok { "[ ok ]" } else { "[warn]" }, drivers::stack::NET_FILE, text.trim()));
            }
            if core::mem::take(&mut n.wifi_dirty) {
                let text = n.wifi_save();
                let fs = &mut session.s.fs;
                // A system file only the kernel reads: made as one the first time.
                let ok = if fs.stat(&Cred::KERNEL, drivers::stack::WIFI_FILE).is_ok() { fs.write_file(&Cred::KERNEL, drivers::stack::WIFI_FILE, text.as_bytes(), false).is_ok() }
                         else { fs.provision_file(drivers::stack::WIFI_FILE, aurafs::SYSTEM_UID, aurafs::Sphere::Private, aurafs::NodeKind::File, text.as_bytes()).is_ok() };
                let ok = ok && fs.sync_all().is_ok();
                serial::write_line(&format!("{} wifi: {} remembered network(s) saved to {}", if ok { "[ ok ]" } else { "[warn]" }, n.wifi_known.len(), drivers::stack::WIFI_FILE));
            }
            if let Some(sv) = n.serve.as_mut() { for l in sv.log.drain(..) { serial::write_line(&l); } }
        }
        watchdog::phase(watchdog::INPUT);
        if !usb_keys.is_empty() && !USB_KEYS_SEEN.swap(true, Ordering::Relaxed) { serial::write_line("[ ok ] usb: first keystroke received from the USB keyboard"); }
        for k in usb_keys {
            let r = desktop.handle(Event::Key(k), &mut session);
            bump(r, &mut redraw);
        }
        // Coalesce motion; deliver button edges at the position they happened.
        let mut moved = false;
        let mut packets = usb_motion.into_iter();
        while let Some((dx, dy, b)) = mouse::pop_packet().or_else(|| packets.next()) {
            (px, py) = video::pointer_onto_outputs(px + dx, py + dy, fb.w, fb.h);
            moved |= dx != 0 || dy != 0;
            if b != button {
                let r = desktop.handle(Event::Pointer { x: px, y: py }, &mut session);
                bump(r, &mut redraw);
                button = b;
                let r = desktop.handle(Event::Button(b), &mut session);
                bump(r, &mut redraw);
                moved = false;
            }
        }
        if moved {
            let r = desktop.handle(Event::Pointer { x: px, y: py }, &mut session);
            bump(r, &mut redraw);
        }
        if arch::idt::TICKS.load(Ordering::Relaxed) % 100 == 0 {
            let now = rtc::read().with_offset(tz_offset_min());
            if now.minute != last_min || rtc::clock_stale() { last_min = now.minute; desktop.set_clock(now.bar(), &mut session); session.s.fs.set_clock_all(now.epoch()); redraw = Redraw::Full; }
        }
        // The bar's signal icon follows netd's Wi-Fi state (every 3 s: 300 ticks of 10 ms; a cheap status question,
        // asked only when the radio can be in use).
        let t = arch::idt::TICKS.load(Ordering::Relaxed);
        if t >= next_bars {
            next_bars = t + 300;
            let (bars, stale) = session.s.host.hw.nic.as_mut().map_or((0, false), |n| (n.wifi_bars(), core::mem::take(&mut n.wifi_bar_stale)));
            if bars != last_bars || stale { last_bars = bars; desktop.set_net(bars, &mut session); redraw = Redraw::Full; }
        }
        watchdog::phase(watchdog::SERVICES);
        // User-mode shell: hand it typed lines and serve its calls.
        if session.shell != u32::MAX && !proc::alive(session.shell) {
            session.shell = u32::MAX;
            let now_ms = arch::idt::TICKS.load(Ordering::Relaxed) * 10;
            if session.shell_restarts.allow(now_ms) {
                SHELL_RESTARTS.fetch_add(1, Ordering::Relaxed);
                if start_shell(&mut session).is_some() {
                    let r = desktop.print(&[format!("{}Aura Shell restarted", aurora_gfx::provider::style::DIM)], &mut session);
                    bump(r, &mut redraw);
                }
            } else if !SHELL_GAVE_UP.swap(true, Ordering::Relaxed) {
                serial::write_line("[fail] aush: restart limit reached, shell left stopped until the next sign-in");
                let r = desktop.print(&[format!("{}Aura Shell stopped: it failed {} times in a minute", aurora_gfx::provider::style::ERR, SHELL_RESTART_LIMIT)], &mut session);
                bump(r, &mut redraw);
            }
        }
        // Service manager: if it ends, its services go with it and it starts again (with a limit).
        let ipid = proc::init_pid();
        let shutting = SHUTDOWN.load(Ordering::SeqCst);
        if init_on && ipid != 0 && !proc::alive(ipid) {
            proc::set_init(0);
            proc::clear_service_report();
            let n = proc::end_uid(proc::SERVICE_UID);
            let now_ms = arch::idt::TICKS.load(Ordering::Relaxed) * 10;
            if shutting != 0 {
                svclog!("[ ok ] initd (pid {}) stopped every service and exited", ipid);
            } else if INIT_RELOAD.swap(false, Ordering::Relaxed) {
                svclog!("[ ok ] initd (pid {}) stopped for reload; ended its {} service process(es)", ipid, n);
                INIT_GAVE_UP.store(false, Ordering::Relaxed);
                start_init();
            } else {
                svclog!("[fail] initd (pid {}) ended; ended its {} service process(es)", ipid, n);
                if init_restarts.allow(now_ms) {
                    INIT_RESTARTS.fetch_add(1, Ordering::Relaxed);
                    start_init();
                } else if !INIT_GAVE_UP.swap(true, Ordering::Relaxed) {
                    svclog!("[fail] initd: restart limit reached ({} in {} s), services left stopped", INIT_RESTART_LIMIT, INIT_RESTART_WINDOW_MS / 1000);
                }
            }
        }
        for l in iommu::faults() { svclog!("[deny] {}", l); }
        {
            let busy = session.player.is_some() || session.s.host.rec.is_some() || session.s.host.hw.hda.as_ref().is_some_and(|h| h.running());
            if let Some(l) = runtime_pm::hda_tick(busy) { serial::write_line(&l); }
            // No protocol-3 powerd decides device power states: the kernel's built-in rules.
            if runtime_pm::fallback_due(pwrport::deciding_devices()) {
                serial::write_line("[warn] pm: no powerd decides device power states: the kernel's fallback rules apply");
                for l in runtime_pm::suspend_unclaimed(&mut session.s.host.hw.pci) { serial::write_line(&l); }
            }
        }
        // ACPI events (polled; see acpi_events).
        for ev in acpi_events::poll() {
            let l = match ev {
                acpi_events::Event::PowerButton => {
                    let l = String::from("acpi: power button pressed; shutting down in order");
                    svclog!("[ ok ] {}", l);
                    Host::power_off(&mut session.s.host);
                    l
                }
                acpi_events::Event::SleepButton => { let l = String::from("acpi: sleep button pressed (it does not start sleep; use `sleep`)"); svclog!("[ ok ] {}", l); l }
                acpi_events::Event::Gpe(n) => {
                    // Lids, batteries and thermal zones usually signal through a GPE: read them again now.
                    acpisvc::kick();
                    let l = format!("acpi: GPE {} fired; no AML handler for it, so it is now disabled; acpid reads the devices again", n);
                    svclog!("[info] {}", l); l
                }
            };
            acpi_events::note(format!("{} ms: {}", arch::idt::TICKS.load(Ordering::Relaxed) * 10, l));
        }
        // An emergency power-off: powerd's request, the fallback policy's (no powerd), or the kernel's safety
        // net when a critical temperature was not acted on in time. Recorded for the next boot first.
        if let Some(why) = pwrprov::take_emergency() {
            svclog!("[fail] power: emergency: {}; shutting down in order", why);
            let rec = format!("{} {}\n", rtc::read().iso(), why);
            let _ = session.s.fs.write_file(&Cred::KERNEL, pwrprov::EMERGENCY_LOG, rec.as_bytes(), true);
            let _ = session.s.fs.sync();
            Host::power_off(&mut session.s.host);
        }
        // Power off or restart once initd has stopped its units (or the grace time is over).
        if shutting != 0 {
            let waited = (arch::idt::TICKS.load(Ordering::Relaxed) - SHUTDOWN_AT.load(Ordering::SeqCst)) * 10;
            let pid = proc::init_pid();
            if pid == 0 || !proc::alive(pid) || waited >= SHUTDOWN_GRACE_MS {
                if waited >= SHUTDOWN_GRACE_MS && pid != 0 { svclog!("[warn] initd did not stop within {} ms; going ahead", SHUTDOWN_GRACE_MS); }
                // initd's last lines, then the log file, then the disks.
                for (_, uid, l) in proc::collect() { if uid == proc::SERVICE_UID { svclog!("{}", l.chars().filter(|c| *c as u32 >= 0x20).collect::<String>()); } }
                flush_service_log(&mut session.s, true);
                let _ = session.s.fs.sync_all();
                if shutting == 1 { session.s.host.power_off_now(); } else { session.s.host.reboot_now(); }
            }
        }
        if !desktop.locked() && !session.queue.is_empty() && proc::waiting_input(session.shell) {
            let l = session.queue.pop_front().unwrap();
            proc::deliver_line(session.shell, &l);
        }
        watchdog::phase(watchdog::CALLS);
        // The IO scheduler: requests best rank first, until this pass's time budget is used; the rest wait.
        proc::retry_async();
        let pass = arch::idt::TICKS.load(Ordering::Relaxed);
        let mut reqs = proc::take_calls().into_iter();
        while let Some(req) = reqs.next() {
            if arch::idt::TICKS.load(Ordering::Relaxed).saturating_sub(pass) >= iosched::BUDGET_TICKS {
                proc::untake(req);
                for r in reqs.by_ref() { proc::untake(r); }
                break;
            }
            // App windows: served here, where the desktop is.
            if req.data.first() == Some(&sysabi::CALL_SURFACE) && req.token == 0 {
                let uid = session.s.me.uid;
                if req.data.get(1) == Some(&sysabi::SURF_PLAY) {
                    let path = String::from_utf8_lossy(req.data.get(6..).unwrap_or(&[])).into_owned();
                    if let Err(why) = play_allowed(&mut session, &req, &path) { surface::refuse(&req, sysabi::Errno::Acces, &why); continue; }
                }
                let r = surfaces.serve(&mut desktop, &mut session, req, uid);
                bump(r, &mut redraw);
                continue;
            }
            let shell = req.pid == session.shell && req.token == 0;
            let fx = serve(&mut session, req);
            if shell { let r = desktop.shell_effects(fx, &mut session); bump(r, &mut redraw); }
        }
        watchdog::phase(watchdog::STORAGE);
        // Frames between the adapter and netd move between the slow phases too, not once a pass: a pass that draws
        // can take 100 ms or more, and the ACKs that pace a TCP sender would wait for it.
        net_between(&mut session);
        session.prompt_housekeeping(arch::idt::TICKS.load(Ordering::Relaxed) * 10);
        session.files_housekeeping(arch::idt::TICKS.load(Ordering::Relaxed) * 10);
        // Key rotations of encrypted disks, a few hundred blocks a pass.
        session.s.fs.maintain();
        let t = arch::idt::TICKS.load(Ordering::Relaxed);
        if !slots.is_empty() && t >= hotplug_at {
            hotplug_at = t + 25;
            if storage_hotplug(&mut session.s, &mut slots) { session.s.mounts_changed(); redraw = Redraw::Full; }
        }
        // Scheduled backups: checked every ten seconds, run when due and the disk is there.
        if t >= backup_at {
            backup_at = t + 1000;
            if let Some(l) = session.s.backup_tick() { klog!("[ ok ] backup: {}", l); }
        }
        watchdog::phase(watchdog::DESKTOP);
        let ask = session.ui_ask();
        let r = desktop.tick(arch::idt::TICKS.load(Ordering::Relaxed) * 10, ask, &mut session);
        bump(r, &mut redraw);
        if surfaces.tend(&mut desktop, &mut session) { bump(Redraw::Full, &mut redraw); }
        watchdog::phase(watchdog::POWER);
        // Sleep requests go to powerd; it answers with a plan once its clients are ready (or the deadline passed).
        let mut plan = power::due(&mut session.s).and_then(pwrport::request);
        // acpid only reports. Its telemetry goes to powerd (the policy authority); while no protocol-2 powerd
        // runs, the kernel's fallback policy acts on it and may ask for sleep (lid closed, battery critical).
        acpisvc::poll(session.s.host.hw.acpi.as_ref());
        if let Some(why) = pwrport::telemetry_pass() {
            if plan.is_none() { plan = pwrport::request(power::Plan { secs: LID_SLEEP_SECS, why }); }
        }
        if plan.is_none() { plan = pwrport::poll(&mut session.s, desktop.last_input()); }
        for (warn, text) in pwrport::take_notes() {
            svclog!("[{}] power: {}", if warn { "warn" } else { " ok " }, text);
            desktop.print(&[format!("power: {}", text)], &mut session);
            redraw = Redraw::Full;
        }
        if let Some(lines) = power::check_due() {
            let keep: Vec<String> = lines.into_iter().filter(|l| !l.starts_with("[ ok ] power: ") || l.contains("drivers ") || l.contains("check done")).collect();
            desktop.print(&keep, &mut session);
        }
        if let Some(pw) = plan {
            let (lines, slept) = power::sleep_now(&mut session.s, pw, &fb);
            desktop.print(&lines, &mut session);
            if slept { desktop.lock("wake", &mut session); }
            pwrport::resumed(slept);
            acpisvc::resumed();
            session.resource = telemetry::Recorder::default();
            // The sound card was reset while asleep: a clip starts over from the beginning.
            if let Some(pb) = session.player.as_mut() { pb.stop(None); pb.ended = true; }
            redraw = Redraw::Full;
        }
        watchdog::phase(watchdog::DRIVERS);
        udrv::serve(media_topology, &mut |l| klog!("{}", l));
        udrv::police_irqs(&mut |l| klog!("{}", l));
        watchdog::phase(watchdog::MEMORY);
        // Page-cache entries whose last writable mapping went away: write them back with that user's rights (the
        // write was checked when the mapping was made). The mapped bytes replace the start of the file.
        for (path, uid, data) in shm::take_writebacks() {
            let Some(acc) = session.s.accounts.iter().find(|a| a.uid == uid).cloned() else { continue };
            let cred = Cred { uid: acc.uid, admin: acc.admin };
            let mut out = session.s.fs.read_file(&cred, &path).unwrap_or_default();
            if out.len() < data.len() { out.resize(data.len(), 0); }
            out[..data.len()].copy_from_slice(&data);
            let ok = session.s.fs.write_file(&cred, &path, &out, false).is_ok() && session.s.fs.sync_all().is_ok();
            if TEST_SERIAL { serial::write_line(&format!("pcache: wrote {} bytes back to {} as uid {}: {}", data.len(), path, uid, if ok { "ok" } else { "failed" })); }
        }
        proc::serve_memory(&mut |name, file, uid, user| {
            use proc::sysabi::Errno;
            if let Some(image) = file {
                // A program or package file: signed by the build key, under its own name.
                let pid = start_image_as(name, image, uid, user, true).map_err(|e| if e.contains("refused") { Errno::Acces } else { Errno::NoMem })?;
                serial::write_line(&format!("proc: spawned {} pid {} uid {} (from a file, by a program)", name, pid, uid));
                return Ok(pid);
            }
            // A port daemon, for initd (`proc` let only initd through): its own account, sandbox and port.
            if name == "acpid" {
                let pid = acpisvc::spawn_for_init().map_err(|e| { serial::write_line(&format!("[warn] acpi: initd could not start acpid: {}", e)); Errno::NoMem })?;
                serial::write_line(&format!("proc: spawned acpid pid {} uid {} (by initd)", pid, acpisvc::ACPI_UID));
                return Ok(pid);
            }
            if name == "netd" {
                let pid = drivers::stack::spawn_for_init().map_err(|e| { serial::write_line(&format!("[warn] net: initd could not start netd: {}", e)); Errno::NoMem })?;
                serial::write_line(&format!("proc: spawned netd pid {} uid {} (by initd)", pid, drivers::stack::NET_UID));
                return Ok(pid);
            }
            if name == "speechd" {
                let pid = speechport::spawn_for_init().map_err(|e| { serial::write_line(&format!("[warn] speech: initd could not start speechd: {}", e)); Errno::NoMem })?;
                serial::write_line(&format!("proc: spawned speechd pid {} uid {} (by initd)", pid, speechport::SPEECH_UID));
                return Ok(pid);
            }
            if name == "printd" {
                let pid = printport::spawn_for_init().map_err(|e| { serial::write_line(&format!("[warn] print: initd could not start printd: {}", e)); Errno::NoMem })?;
                serial::write_line(&format!("proc: spawned printd pid {} uid {} (by initd)", pid, printport::PRINT_UID));
                return Ok(pid);
            }
            if name == "powerd" {
                let pid = pwrport::spawn_for_init().map_err(|e| { serial::write_line(&format!("[warn] power: initd could not start powerd: {}", e)); Errno::NoMem })?;
                serial::write_line(&format!("proc: spawned powerd pid {} uid {} (by initd)", pid, pwrport::POWER_UID));
                return Ok(pid);
            }
            let Some((_, img)) = PROGRAMS.iter().find(|(n, _)| *n == name) else { return Err(Errno::Srch) };
            let pid = proc::spawn_held(name, verified(name, img).map_err(|_| Errno::Acces)?, uid, user).map_err(|_| Errno::NoMem)?;
            serial::write_line(&format!("proc: spawned {} pid {} uid {} (by a program)", name, pid, uid));
            Ok(pid)
        }, &mut |pid, path, uid, _user, op| {
            // mmap of a file: the same rules as `read` for an app (its own data folders always), then the file
            // system's own access check for the user. msync: the rules of `put`, then the file system's write check.
            // spawn of a file: built-in programs may start any file the user can read; an app still needs the right to read it.
            use proc::{sysabi::Errno, FileOp};
            let Some(acc) = session.s.accounts.iter().find(|a| a.uid == uid).cloned() else { return Err(Errno::Acces) };
            if !path.starts_with('/') || path.contains("..") { return Err(Errno::Inval); }
            if let Some(v) = proc::veil_of(pid) {
                let mode = if matches!(op, FileOp::Write(_) | FileOp::MapWrite) { apppkg::VEIL_READ | apppkg::VEIL_WRITE } else { apppkg::VEIL_READ };
                if !v.allows(&aurafs::normalize("/", path), mode) { serial::write_line(&format!("[deny] pid {}: {} is outside its limits", pid, path)); return Err(Errno::Acces); }
            }
            let (app, declared) = proc::app_of(pid).unwrap_or_default();
            let (effective, blocked) = session.s.app_access(uid, &app, declared);
            let caller = apppkg::Caller { app: &app, home: &acc.home, declared: apppkg::Perms(declared), effective, blocked };
            let resolve = |p: &str| String::from(p);
            let call = if matches!(op, FileOp::Write(_) | FileOp::MapWrite) { aush::calls::PUT } else { aush::calls::READ };
            let exempt = matches!(op, FileOp::Exec) && !proc::is_app(pid);
            if !exempt && apppkg::check(&caller, call, &[path], &resolve) != apppkg::Verdict::Allow { return Err(Errno::Perm); }
            let cred = Cred { uid: acc.uid, admin: acc.admin };
            if !session.s.mac_allows(&cred, path, false) {
                let saved = core::mem::replace(&mut session.s.me, acc.clone());
                session.s.audit_denial(None, &format!("pid {}: {} is above this account's clearance", pid, path));
                session.s.me = saved;
                return Err(Errno::Acces);
            }
            let fs_err = |e: aurafs::FsError| match e { aurafs::FsError::Denied | aurafs::FsError::ReadOnly => Errno::Acces, aurafs::FsError::NotFound => Errno::NoEnt,
                aurafs::FsError::Quota | aurafs::FsError::NoSpace => Errno::NoSpc, aurafs::FsError::TooLarge => Errno::TooBig, _ => Errno::Inval };
            let current = session.s.fs.read_file(&cred, path).map_err(fs_err)?;
            if matches!(op, FileOp::MapWrite) { session.s.fs.check_write(&cred, path).map_err(fs_err)?; }
            let FileOp::Write(data) = op else { return Ok(current) };
            // The mapped bytes replace the start of the file; anything after them stays.
            let mut out = current;
            if out.len() < data.len() { out.resize(data.len(), 0); }
            out[..data.len()].copy_from_slice(data);
            session.s.fs.write_file(&cred, path, &out, false).map_err(fs_err)?;
            let _ = session.s.fs.sync_all();
            Ok(Vec::new())
        });
        proc::serve_swap(&mut |op| {
            // The swap area: sealed cluster files under /var/swap on the root volume. Files left from an earlier boot are removed first.
            use proc::SwapOp;
            // A swap partition, when the kernel claimed one, takes the place of the files.
            if let Some(sp) = session.s.host.swap.as_mut() {
                return match op {
                    SwapOp::Write(id, data) => sp.write(id, data).map(|_| Vec::new()),
                    SwapOp::Read(id) => sp.read(id),
                    SwapOp::Delete(id) => { sp.delete(id); Ok(Vec::new()) }
                };
            }
            static READY: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
            let fs = &mut session.s.fs;
            let kernel = Cred::KERNEL;
            if !READY.swap(true, core::sync::atomic::Ordering::Relaxed) {
                let _ = fs.make_dir(&kernel, "/var");
                let _ = fs.make_dir(&kernel, "/var/swap");
                if let Ok(old) = fs.list(&kernel, "/var/swap") { for e in old { let _ = fs.remove(&kernel, &format!("/var/swap/{}", e.name)); } }
            }
            match op {
                SwapOp::Write(id, data) => {
                    let u = fs.root.usage();
                    if u.free_blocks * (aurafs::BLOCK as u64) < data.len() as u64 + (6 << 20) { return Err(()); }
                    fs.write_file(&kernel, &format!("/var/swap/c{}", id), data, false).map(|_| Vec::new()).map_err(|_| ())
                }
                SwapOp::Read(id) => fs.read_file(&kernel, &format!("/var/swap/c{}", id)).map_err(|_| ()),
                SwapOp::Delete(id) => fs.remove(&kernel, &format!("/var/swap/c{}", id)).map(|_| Vec::new()).map_err(|_| ()),
            }
        });
        // Programs woken by the requests served above start now on an idle CPU, not at its next tick.
        proc::flush_kick();
        watchdog::phase(watchdog::EXITS);
        session.s.host.drivers.watch(&mut |l| klog!("{}", l));
        let out = proc::collect();
        write_crash_reports(&mut session.s);
        if !out.is_empty() {
            for (pid, uid, l) in &out {
                let c: String = l.chars().filter(|c| *c as u32 >= 0x20).collect();
                // Drivers and system services write to the kernel log, not to whoever is at the screen.
                if session.s.host.drivers.is_driver(*pid) { klog!("{}", c); continue; }
                if acpisvc::owns(*pid) { acpisvc::line(&c); continue; }
                if *uid == proc::SERVICE_UID {
                    // configd is the authority for the system's settings: the kernel applies what it says.
                    if let Some(r) = c.strip_prefix("configd: apply ") { if proc::init_service("configd") == Some(*pid) { apply_setting(r); } }
                    // devd is the authority for restarting drivers started after boot (see udrv.rs).
                    if let Some(r) = c.strip_prefix("devd: ") { if proc::init_service("devd") == Some(*pid) { udrv::devd_line(r); } }
                    svclog!("{}", c);
                    continue;
                }
                if *uid == udesk::DESKTOP_UID { klog!("{}", c); continue; }
                if TEST_SERIAL { serial::write_line(&format!("{}: {}", if *pid == session.shell { "out" } else { "proc" }, c)); }
            }
            let c = session.s.cred();
            // A background session's programs write to their own person's desktop, which shows it on return.
            let mut lines: Vec<String> = Vec::new();
            for (pid, uid, l) in out {
                if session.s.host.drivers.is_driver(pid) || uid == proc::SERVICE_UID || uid == udesk::DESKTOP_UID || uid == acpisvc::ACPI_UID || uid == speechport::SPEECH_UID { continue; }
                if let Some((_, d)) = parked.iter_mut().find(|(u, _)| *u == uid) { let _ = d.print(&[l], &mut session); continue; }
                if c.admin || c.uid == uid { lines.push(l); }
            }
            let r = desktop.print(&lines, &mut session);
            bump(r, &mut redraw);
        }
        flush_service_log(&mut session.s, false);
        watchdog::phase(watchdog::SESSIONS);
        // Fast user switching: a sign-in parked the previous person's desktop; show the new person's.
        if let Some(from) = session.switch.take() {
            desk_trace(desktop.take_trace());
            let to = session.s.me.uid;
            let now_ms = arch::idt::TICKS.load(Ordering::Relaxed) * 10;
            // Sound and pictures belong to the screen: the previous person's playback stops.
            if let Some(mut pb) = session.player.take() { pb.stop(session.s.host.hw.hda.as_mut()); serial::write_line(&format!("player: closed {} (session switch)", pb.path)); }
            let (mut next, fresh) = match parked.iter().position(|(u, _)| *u == to) {
                Some(i) => (parked.remove(i).1, false),
                None => {
                    let clock = rtc::read().with_offset(tz_offset_min()).bar();
                    (udesk::Screen::new(fb.w, fb.h, fonts, &mut session, Vec::new(), clock), true)
                }
            };
            next.carry(desktop.cursor(), desktop.zoom(), &mut session);
            let mut old = core::mem::replace(&mut desktop, next);
            old.close(aurora_gfx::App::Player, &mut session);
            parked.push((from, old));
            desktop.resume(&mut session, now_ms, fresh);
            serial::write_line(&format!("session: {} at the screen, {} session(s) in the background ({} KiB heap in use)",
                session.s.me.name, parked.len(), heap::stats().0 / 1024));
            redraw = Redraw::Full;
        }
        // Background sessions the admin ended.
        let ended: Vec<u32> = core::mem::take(&mut *END_SESSIONS.lock());
        for uid in ended {
            for (_, d) in parked.iter_mut().filter(|(u, _)| *u == uid) { d.end(); }
            parked.retain(|(u, _)| *u != uid);
            session.parked_shells.retain(|p| p.0 != uid);
            session.s.keep_keys.retain(|u| *u != uid);
        }
        desk_trace(desktop.take_trace());
        watchdog::phase(watchdog::REDRAW);
        // Frames between the adapter and netd move between the slow phases too, not once a pass: a pass that draws
        // can take 100 ms or more, and the ACKs that pace a TCP sender would wait for it.
        net_between(&mut session);
        // The magnifier follows the pointer: while it is on, a pointer move redraws the whole (enlarged) screen.
        let (zoom, cursor) = (desktop.zoom(), desktop.cursor());
        if video::set_view(zoom, cursor.0, cursor.1) {
            let (ox, oy) = video::zoom_origin(zoom.max(1) as usize, fb.w, fb.h, cursor.0.max(0) as usize, cursor.1.max(0) as usize);
            if TEST_SERIAL { serial::write_line(&format!("magnifier: {}x around {},{} shows from {},{}", zoom, cursor.0, cursor.1, ox, oy)); }
            bump(Redraw::Full, &mut redraw);
        }
        // GPU layers: desktopd lifts a dragged window onto one only while the display driver composes them.
        let layers = video::layer::ok();
        if layers != layers_told {
            layers_told = layers;
            desktop.set_layers(layers, &mut session);
            if TEST_SERIAL { serial::write_line(&format!("layer: the display driver {} GPU layers", if layers { "composes" } else { "no longer composes" })); }
            bump(Redraw::Full, &mut redraw);
        }
        // Display power (the kernel-display provider): blank after powerd's idle timeout, wake on input. Video
        // playback counts as activity (the Player holds the display on, as a PreventDisplaySleep would).
        {
            let now = arch::idt::TICKS.load(Ordering::Relaxed) * 10;
            let act = if session.player.as_ref().is_some_and(|p| p.playing) { now } else { desktop.last_input().max(raw_input_at) };
            if let Some((l, wake)) = pwrprov::display_tick(now, act, &fb) {
                svclog!("[ ok ] {}", l);
                if wake { let _ = desktop.render(&mut session); fb.present(desktop.back()); }
            }
            if pwrprov::display_blanked() { if redraw != Redraw::None { held_full = true; } redraw = Redraw::None; }
        }
        match redraw {
            Redraw::None => {}
            Redraw::Cursor => {
                let (x0, y0, x1, y1) = desktop.update_cursor(&mut session);
                fb.present_rect(desktop.back(), x0, y0, x1, y1);
            }
            // Frame pacing: at most one frame per refresh; one asked for sooner waits (`held_full`) and takes
            // the changes made meanwhile with it.
            Redraw::Full if !video::pace::due(video::pace::now_us()) => held_full = true,
            Redraw::Full => {
                held_full = false;
                let t0 = arch::idt::TICKS.load(Ordering::Relaxed);
                let us0 = video::pace::now_us();
                let (cv, rects) = desktop.render(&mut session);
                fb.present_rects(cv, &rects);
                // The GPU layer after the desktop it lies over, so the driver never shows one without the other.
                if let Some(l) = desktop.sync_layer() { if TEST_SERIAL { serial::write_line(&l); } }
                let us1 = video::pace::now_us();
                video::pace::presented(us0, us1);
                surfaces.presented(arch::idt::TICKS.load(Ordering::Relaxed) * 10);
                let ms = (arch::idt::TICKS.load(Ordering::Relaxed) - t0) * 10;
                let px: usize = rects.iter().map(|r| (r.2 - r.0) * (r.3 - r.1)).sum();
                video::stats::add(&video::stats::FRAMES, 1);
                if px >= fb.w * fb.h { video::stats::add(&video::stats::WHOLE, 1); }
                if TEST_SERIAL { serial::write_line(&format!("frame: {} ({} ms, {} rect(s), {} kpx, {} us)", desktop.status(), ms, rects.len(), px / 1000, us1.saturating_sub(us0))); }
            }
        }
        watchdog::phase(watchdog::MEDIA);
        // Frames between the adapter and netd move between the slow phases too, not once a pass: a pass that draws
        // can take 100 ms or more, and the ACKs that pace a TCP sender would wait for it.
        net_between(&mut session);
        // Media (after this pass's frame, so the pointer is already settled):
        // control requests from the Player, then one playback step.
        {
            let now_ms = arch::idt::TICKS.load(Ordering::Relaxed) * 10;
            // The reader's voice first: it gives the card up before the Player's sound goes in.
            speechport::poll(session.s.host.hw.hda.as_mut(), session.player.is_some());
            printport::poll();
            for e in printport::take_ended() {
                // Told to its owner while they are the one signed in; `print status` keeps it for later.
                if e.user != session.s.me.name { continue; }
                // Behind the sign-in screen a warning would show the file's name: there it only waits in the centre.
                let warn = !e.ok && !desktop.locked();
                let note = aurora_gfx::provider::Effect::Notify(String::from(if e.ok { "Printed" } else { "Not printed" }), if e.ok { e.name } else { format!("{}: {}", e.name, e.how) }, warn);
                let r = desktop.shell_effects(alloc::vec![note], &mut session);
                bump(r, &mut redraw);
            }
            for req in desktop.take_media_requests() {
                let hda = session.s.host.hw.hda.as_mut();
                match (req, session.player.as_mut()) {
                    (aurora_gfx::provider::MediaCtl::Toggle, Some(pb)) => { pb.toggle(hda, now_ms); serial::write_line(&format!("player: {}", if pb.playing { "pause" } else { "play" })); }
                    (aurora_gfx::provider::MediaCtl::Stop, Some(pb)) => { pb.stop(hda); serial::write_line(&format!("player: closed {}", pb.path)); session.player = None; }
                    _ => {}
                }
            }
            // The player is taken out while the desktop works on the step: the desktop may call into the session.
            if let Some(mut pb) = session.player.take() {
                let st = pb.step(session.s.host.hw.hda.as_mut(), now_ms);
                for l in pb.log.drain(..) { serial::write_line(&format!("[ ok ] {}", l)); }
                if pb.take_opened() {
                    let info = media_info_of(&pb, session.s.host.hw.hda.as_ref());
                    if desktop.media_info(info, &mut session) != Redraw::None { media_full = true; }
                }
                let (presented, dropped) = pb.stats();
                if st.frame.is_some() && presented % 25 == 1 { serial::write_line(&format!("av: frame {} at clock {} ms, {} dropped", presented - 1, st.pos_ms, dropped)); }
                let pic = st.frame.map(|(addr, w, h)| udesk::Picture { pid: pb.pid(), addr, w, h });
                let tick = aurora_gfx::MediaTick { frame: None, pos_ms: st.pos_ms, playing: pb.playing, ended: pb.ended, presented, dropped, levels: st.levels.as_ref().map(|l| &l[..]), error: pb.error.as_deref(), audio_failed: pb.audio_failed };
                let draw = desktop.media_tick(tick, pic, &mut session);
                if st.frame.is_some() { pb.release(); }
                match draw {
                    aurora_gfx::MediaDraw::None => {}
                    aurora_gfx::MediaDraw::Rect(x0, y0, x1, y1) => fb.present_rect(desktop.back(), x0, y0, x1, y1),
                    aurora_gfx::MediaDraw::Full => media_full = true,
                }
                // Unless the step itself started another clip.
                if session.player.is_none() { session.player = Some(pb); } else { pb.stop(session.s.host.hw.hda.as_mut()); }
            }
        }
    }
}

#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    x86_64::instructions::interrupts::disable();
    serial::write_line("[fail] KERNEL PANIC");
    let mut s = heapless_fmt::Buf::new();
    let _ = core::fmt::write(&mut s, format_args!("{}", info));
    serial::write_line(s.as_str());
    // Context for the report: where it happened and what was running (no allocation, no waiting on locks).
    let cpu = smp::cpu();
    let mut c = heapless_fmt::Buf::new();
    let _ = core::fmt::write(&mut c, format_args!("panic context: cpu {} of {}, uptime {} ms, kernel image at {:#x}",
        cpu, smp::online(), arch::idt::TICKS.load(Ordering::Relaxed) * 10, KASLR[1].load(Ordering::Relaxed)));
    match proc::panic_context(cpu) {
        Some((pid, name)) => {
            let n = name.iter().position(|&b| b == 0).unwrap_or(name.len());
            let _ = core::fmt::write(&mut c, format_args!(", running pid {} ({})", pid, core::str::from_utf8(&name[..n]).unwrap_or("?")));
        }
        None => { let _ = core::fmt::write(&mut c, format_args!(", running task unknown (scheduler lock held or kernel idle)")); }
    }
    if let Some(n) = klock::held_here() { let _ = core::fmt::write(&mut c, format_args!(", {} spin lock(s) held", n)); }
    serial::write_line(c.as_str());
    loop { x86_64::instructions::hlt(); }
}

/// Allocation-free formatting for the panic path.
pub(crate) mod heapless_fmt {
    pub struct Buf { b: [u8; 512], n: usize }
    impl Buf {
        pub fn new() -> Self { Self { b: [0; 512], n: 0 } }
        pub fn as_str(&self) -> &str { core::str::from_utf8(&self.b[..self.n]).unwrap_or("?") }
    }
    impl core::fmt::Write for Buf {
        fn write_str(&mut self, s: &str) -> core::fmt::Result {
            for &c in s.as_bytes() { if self.n < self.b.len() { self.b[self.n] = c; self.n += 1; } }
            Ok(())
        }
    }
}

/// The desktop's trace: logged on test images; the screen reader's announcements go to its voice on every image.
/// Announcements from one step (a command and the focus it leaves, say) are spoken together, in order; the next
/// step's cut them short, as a reader does when the focus moves on.
fn desk_trace(lines: Vec<String>) {
    let mut said: Vec<String> = Vec::new();
    for l in lines {
        if let Some(t) = l.strip_prefix("reader: ") {
            // The same element again (typing: "Command line, text field, 3 characters" after "... 2 characters"):
            // only its latest state is said.
            let element = |x: &str| String::from(x.split(", ").next().unwrap_or(""));
            if said.last().is_some_and(|p| element(p) == element(t)) { said.pop(); }
            said.push(String::from(t));
        }
        if TEST_SERIAL { serial::write_line(&l); }
    }
    if !said.is_empty() { speechport::say(&said.join(". ")); }
}

/// Takes a setting from configd's `configd: apply <key> <value>` line. configd checked it; it is checked again.
fn apply_setting(r: &str) {
    let Some((k, v)) = r.split_once(' ') else { return };
    let changed = match k {
        "hostname" if !v.is_empty() && v.len() <= 32 && v.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') => {
            let mut h = HOSTNAME.lock();
            let was = if h.is_empty() { String::from("aurora") } else { h.clone() };
            *h = String::from(v);
            was != v
        }
        "locale" => match aurora_gfx::intl::find(v) {
            Some(l) if l.tag == v => { let was = rtc::locale().tag != l.tag; if was { rtc::set_locale(&l); } was }
            _ => return,
        },
        "timezone" => match aurora_gfx::intl::tz_minutes(v) {
            Some(m) => { let was = TZ_MIN.swap(m as i64, Ordering::Relaxed) != m as i64; if was { rtc::mark_clock_stale(); } was }
            None => return,
        },
        _ => return,
    };
    if changed { klog!("[ ok ] config: {} {} (from configd)", k, v); }
}
