//! Hardware bring-up: PCI enumeration, driver binding, drive inventory and
//! the reports behind the shell's hardware calls (0x70..0x75).
use crate::drivers::{acpi::Acpi, busmaster, nic, stack::Net, pci, pci_caps};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use aurafs::{BlockDevice, Cred};

pub struct Hw {
    pub pci: Vec<pci::Dev>,
    pub acpi: Option<Acpi>,
    /// USB host controllers, each with a ring-3 driver (xHCI, EHCI, UHCI): input reports, device list, sticks.
    pub usb: Vec<crate::uusb::Host>,
    /// Storage controllers whose disks can come and go (SATA ports, SAS targets).
    pub bays: Vec<crate::ubay::Bay>,
    /// The BMC behind an IPMI system interface, read by the ring-3 platform-management driver.
    pub bmc: Option<crate::usensor::Bmc>,
    pub nic: Option<Net>,
    pub net_log: Vec<String>,
    pub drives: Vec<String>,
    pub audio: Vec<String>,
    /// The first HD Audio controller with a usable output path.
    /// The ring-3 HD Audio driver's kernel side, once it reported ready.
    pub hda: Option<crate::usnd::Hda>,
    pub gpu: Vec<String>,
}

/// A disk candidate for the root volume.
pub enum Probe { User(crate::ublk::UserBlock) }

pub fn drivers_hda_kib() -> usize { crate::usnd::BUF_BYTES / 1024 }

/// Takes the access to memory away from every device but those the machine itself needs (`host_part`): how many had it, and
/// which of them keep it.
fn stop_dma(devs: &[pci::Dev]) -> (usize, Vec<String>) {
    let (mut n, mut stuck) = (0, Vec::new());
    for d in devs.iter().filter(|d| !pci::host_part(d.class, d.subclass)) {
        match busmaster::stop(&mut pci::Machine, (d.bus, d.dev, d.func)) {
            busmaster::Stop::Off => {}
            busmaster::Stop::Stopped => n += 1,
            busmaster::Stop::Stuck => stuck.push(d.slot()),
        }
    }
    (n, stuck)
}

/// The first thing the kernel does with the hardware, right after the firmware let go of it: the devices the firmware used
/// (a disk it started from, a network card set up for a network start) may still write to memory the kernel now takes, and
/// it is a while until an IOMMU is on, if there is one. Log lines.
///
/// A device that keeps its access does not stop the start. With an IOMMU it is blocked soon. Without one it is no worse than
/// any device, which can ignore the bit as well; the memory of its driver is not used again once that ends (`udrv::ended`).
pub fn after_firmware() -> Vec<String> {
    let (n, stuck) = stop_dma(&pci::scan());
    let mut v = alloc::vec![format!("[ ok ] DMA: {} device(s) the firmware left with access to memory stopped, before anything else is set up", n)];
    if !stuck.is_empty() { v.push(format!("[warn] DMA: {} did not give up access to memory (the bit is fixed)", stuck.join(", "))); }
    v
}

/// Scans PCI and starts every driver we have. Returns the hardware state and
/// the block devices that may hold the root volume.
pub fn bring_up(acpi: Option<Acpi>, probe_only: bool, log: &mut dyn FnMut(String)) -> (Hw, Vec<Probe>) {
    let mut devs = pci::scan();
    // No device has access to memory until its driver starts (`Dev::enable`). `after_firmware` saw to that; one that has it
    // again was plugged in since, or something else in the machine still works with it.
    let (again, stuck) = stop_dma(&devs);
    if again > 0 { log(format!("[warn] DMA: {} device(s) had access to memory again before their drivers started; stopped", again)); }
    if !stuck.is_empty() && !crate::iommu::active() { log(format!("[warn] DMA: no IOMMU keeps {} from memory", stuck.join(", "))); }
    log(format!("[ ok ] PCI: {} functions on {} buses", devs.len(), {
        let mut b: Vec<u8> = devs.iter().map(|d| d.bus).collect(); b.dedup(); b.len() }));
    let mut hw = Hw { pci: Vec::new(), acpi, usb: Vec::new(), bays: Vec::new(), bmc: None, nic: None, net_log: Vec::new(), drives: Vec::new(), audio: Vec::new(), hda: None, gpu: Vec::new() };
    let disks = Vec::new();
    let mut sound = false;
    let mut usb_pending = false;
    for d in devs.iter_mut() {
        if probe_only && d.class != 0x03 { continue; }
        match (d.class, d.subclass, d.prog_if) {
            (0x01, 0x06, 0x01) => {
                // AHCI is driven by a signed ring-3 driver built into the kernel, started before the root mounts.
                d.driver = crate::udrv::BLK_PENDING;
            }
            (0x01, 0x08, 0x02) => {
                // NVMe too: its signed ring-3 driver is built into the kernel and started before the root mounts.
                d.driver = crate::udrv::BLK_PENDING;
            }
            (0x01, 0x04, _) if d.vendor == 0x1000 && matches!(d.device, 0x0060 | 0x0078 | 0x0079) => {
                // LSI MegaRAID SAS (MFI): the signed ring-3 megasas driver built into the kernel.
                d.driver = crate::udrv::BLK_PENDING;
            }
            (0x01, 0x01, _) => { d.driver = "ata-pio"; }
            // An IPMI system interface (KCS): the BMC's power supplies and fans, read by a ring-3 driver.
            (0x0C, 0x07, 0x01) => { d.driver = crate::udrv::SENSOR_PENDING; }
            (0x0C, 0x03, 0x30) if !usb_pending => {
                // Driven by the signed ring-3 xhci driver built into the kernel, started once the other CPUs run.
                d.driver = crate::udrv::USB_PENDING;
                usb_pending = true;
            }
            (0x0C, 0x03, 0x30) => { d.driver = "xhci (second controller, unused)"; }
            (0x0C, 0x03, 0x20) => {
                // Driven by the signed ring-3 ehci driver built into the kernel, one process per controller.
                d.driver = crate::udrv::EHCI_PENDING;
            }
            (0x0C, 0x03, 0x00) => {
                // Driven by the signed ring-3 uhci driver built into the kernel (its I/O ports through `pio`).
                d.driver = crate::udrv::UHCI_PENDING;
            }
            (0x0C, 0x03, p) => { d.driver = match p { 0x10 => "ohci (not supported)", _ => "usb (unknown interface)" }; }
            (0x02, 0x00, _) => {
                // Every Ethernet adapter is driven by a signed ring-3 package (Intel e1000 family, Realtek RTL8139,
                // ...), matched by PCI ID once the driver store is readable; one with no package is reported so.
                d.driver = crate::udrv::NET_PENDING;
            }
            (0x04, 0x03, _) => {
                hw.audio.push(format!("{} {}", d.slot(), pci_label(d)));
                // One controller is driven, by the signed ring-3 driver started once the other CPUs run.
                if sound { d.driver = "hda (second controller, unused)"; continue; }
                sound = true;
                d.driver = crate::udrv::SND_PENDING;
            }
            (0x03, _, _) => { d.driver = "uefi-gop"; hw.gpu.push(format!("{} {}", d.slot(), pci_label(d))); }
            (0x06, _, _) => { d.driver = "bridge"; }
            _ => {}
        }
    }
    if !probe_only {
        crate::devlife::discover(devs.iter().map(|d| (d.bus, d.dev, d.func)));
        // Unclaimed devices wait for powerd's decision (power protocol 3); the kernel's rules run only if no
        // protocol-3 powerd decides (see runtime_pm::fallback_due).
        let idle = devs.iter().filter(|d| crate::runtime_pm::is_unclaimed(d.driver) && crate::runtime_pm::pm_cap(d).is_some()).count();
        if idle > 0 { log(format!("[info] pm: {} device(s) without a driver can sleep; powerd decides (the kernel's rules after {} s without it)", idle, crate::runtime_pm::FALLBACK_AFTER_MS / 1000)); }
    }
    hw.pci = devs;
    (hw, disks)
}

fn external_host(d: &pci::Dev) -> Option<&'static str> {
    pci_caps::external_host(d.vendor, d.device, (d.class as u32) << 16 | (d.subclass as u32) << 8 | d.prog_if as u32)
}

pub fn pci_label(d: &pci::Dev) -> String {
    if let Some(label) = external_host(d) { return String::from(label); }
    let wireless = match (d.class, d.subclass) {
        (0x0d, 0x20 | 0x21) => Some("PCI 802.11 controller"),
        (0x02, 0x80) if matches!(d.vendor, 0x8086 | 0x168c | 0x14e4 | 0x10ec | 0x14c3 | 0x17cb) =>
            Some("Other network (Wi-Fi candidate)"),
        _ => None,
    };
    if let Some(label) = wireless { return format!("{}; no driver", label); }
    let n = d.name();
    if !n.is_empty() { return String::from(n); }
    let v = pci::vendor_name(d.vendor);
    format!("{} {}", if v.is_empty() { "Unknown vendor" } else { v }, d.class_name())
}

impl Probe {
    pub fn describe(&self) -> String {
        match self {
            Probe::User(d) if d.name.starts_with("nvme") => format!("{}  {}  {} MiB  NVMe, ring-3 driver", d.name, d.model, d.mib()),
            Probe::User(d) => format!("{}  {}  {} MiB  AHCI DMA, ring-3 driver", d.name, d.model, d.mib()),
        }
    }
    pub fn first_block(&mut self) -> Option<Vec<u8>> {
        let mut b = alloc::vec![0u8; aurafs::BLOCK];
        let ok = match self { Probe::User(d) => d.read_block(0, &mut b).is_ok() };
        if ok { Some(b) } else { None }
    }
}

pub fn content_of(b: &[u8]) -> &'static str {
    if aurafs::probe(b) { "AuraFS" }
    else if b.iter().all(|&x| x == 0) { "blank" }
    else if b.len() >= 512 && b[510] == 0x55 && b[511] == 0xAA {
        if b[0x1C2] == 0xEE { "GPT" } else if &b[0x52..0x57] == b"FAT32" || &b[0x36..0x39] == b"FAT" { "FAT (EFI system)" } else { "MBR" }
    } else { "unknown data" }
}

fn cpuid(l: u32, s: u32) -> core::arch::x86_64::CpuidResult { core::arch::x86_64::__cpuid_count(l, s) }

pub fn cpu_brand() -> String {
    if cpuid(0x8000_0000, 0).eax < 0x8000_0004 { return crate::cpu_vendor(); }
    let mut s = String::new();
    for l in 0x8000_0002u32..=0x8000_0004 {
        let r = cpuid(l, 0);
        for w in [r.eax, r.ebx, r.ecx, r.edx] { for b in w.to_le_bytes() { if b != 0 { s.push(b as char); } } }
    }
    String::from(s.trim())
}

impl Hw {
    pub fn usb4(&self, caller: &Cred, args: &[&str]) -> Vec<String> {
        use crate::drivers::usb4_auth::{self, RouterId};
        let live_hosts = || self.pci.iter().filter_map(|d| {
            let label = external_host(d)?;
            let live_id = d.read(0);
            (live_id == (u32::from(d.vendor) | (u32::from(d.device) << 16))).then_some((d, label))
        });
        match args {
            [] | ["status"] => {
                let mut lines = alloc::vec![
                    format!("{}USB4 PCIe tunnel authorization", aush_head()),
                    String::from("  OS-created PCIe tunnels: blocked (no connection manager or DMA isolation backend)"),
                    String::from("  Firmware-created tunnels: not controlled by AuroraOS"),
                ];
                let mut hosts = live_hosts().peekable();
                if hosts.peek().is_none() { lines.push(String::from("  no USB4 host detected")); }
                for (host, label) in hosts {
                    lines.push(format!("  {} {} (detected only)", host.slot(), label));
                }
                lines
            }
            ["authorize", slot, uuid] => {
                if !caller.admin { return alloc::vec![String::from(usb4_auth::Denied::AdminOnly.reason())]; }
                let Some(id) = RouterId::parse(uuid) else {
                    return alloc::vec![String::from("USB4 authorization denied: expected a nonzero router UUID")];
                };
                let host = live_hosts().any(|(host, _)| host.slot() == *slot);
                // With no USB4 connection manager there is no hardware
                // authorization path; never infer isolation from PCI or ACPI.
                match usb4_auth::authorize(caller.admin, host, None, id) {
                    Ok(()) => alloc::vec![String::from("USB4 PCIe tunnel authorized")],
                    Err(denied) => alloc::vec![format!("USB4 authorization denied: {}", denied.reason())],
                }
            }
            _ => alloc::vec![String::from("usage: usb4 [status | authorize <PCI slot> <router UUID>]")],
        }
    }

    pub fn cpu(&self) -> Vec<String> {
        let r1 = cpuid(1, 0);
        let r7 = cpuid(7, 0);
        let ex = cpuid(0x8000_0001, 0);
        let fam = ((r1.eax >> 8) & 0xF) + if (r1.eax >> 8) & 0xF == 0xF { (r1.eax >> 20) & 0xFF } else { 0 };
        let model = ((r1.eax >> 4) & 0xF) | ((r1.eax >> 12) & 0xF0);
        let feats: [(&str, bool); 16] = [
            ("fpu", r1.edx & 1 != 0), ("sse2", r1.edx & (1 << 26) != 0), ("sse3", r1.ecx & 1 != 0), ("ssse3", r1.ecx & (1 << 9) != 0),
            ("sse4.1", r1.ecx & (1 << 19) != 0), ("sse4.2", r1.ecx & (1 << 20) != 0), ("popcnt", r1.ecx & (1 << 23) != 0),
            ("aes", r1.ecx & (1 << 25) != 0), ("xsave", r1.ecx & (1 << 26) != 0), ("avx", r1.ecx & (1 << 28) != 0),
            ("rdrand", r1.ecx & (1 << 30) != 0), ("avx2", r7.ebx & (1 << 5) != 0), ("bmi2", r7.ebx & (1 << 8) != 0),
            ("nx", ex.edx & (1 << 20) != 0), ("lm", ex.edx & (1 << 29) != 0), ("x2apic", r1.ecx & (1 << 21) != 0),
        ];
        let on: Vec<&str> = feats.iter().filter(|f| f.1).map(|f| f.0).collect();
        let mut v = alloc::vec![
            format!("  model     {}", cpu_brand()),
            format!("  vendor    {}  family {:#x} model {:#x} stepping {}", crate::cpu_vendor(), fam, model, r1.eax & 0xF),
            format!("  cores     {} enabled in ACPI MADT ({} I/O APIC)", self.acpi.as_ref().map(|a| a.cpus).unwrap_or(1), self.acpi.as_ref().map(|a| a.ioapics).unwrap_or(0)),
            format!("  features  {}", on.join(" ")),
        ];
        if r1.ecx & (1 << 31) != 0 {
            let h = cpuid(0x4000_0000, 0);
            let mut s = String::new();
            for w in [h.ebx, h.ecx, h.edx] { for b in w.to_le_bytes() { if b != 0 { s.push(b as char); } } }
            v.push(format!("  hypervisor {}", s.trim()));
        }
        let n = crate::smp::online();
        let lent = crate::proc::CPU0_LENT.load(core::sync::atomic::Ordering::Relaxed) / crate::proc::TICK;
        v.push(if n > 1 {
            format!("  scheduler {} CPUs run programs; CPU 0 also runs them while the kernel is idle ({} ms so far)", n, lent * 10)
        } else { String::from("  scheduler 1 CPU (the kernel and programs share it)") });
        if n > 1 {
            use core::sync::atomic::Ordering::Relaxed;
            v.push(format!("  late timers {} (CPU 0 made a pass happen on a CPU that had none for 30 ms)", crate::proc::LATE_CPUS.load(Relaxed)));
            v.push(format!("  scheduling interrupts that waited for the scheduler's lock {} ({} gave up)", crate::proc::LOCK_WAITS.load(Relaxed), crate::proc::LOCK_MISSES.load(Relaxed)));
            v.push(format!("  TLB shootdowns {} ({} unanswered)", crate::smp::SHOOTDOWNS.load(Relaxed), crate::smp::SHOOTDOWN_TIMEOUTS.load(Relaxed)));
            if cfg!(feature = "test-serial") { v.push(format!("  CPU 0 lent with a spin lock held {}", crate::klock::LEND_WITH_LOCK.load(Relaxed))); v.push(format!("  scheduler lock taken under a leaf lock {}", crate::klock::SCHED_UNDER_LEAF.load(Relaxed))); }
        }
        #[cfg(feature = "test-serial")]
        v.push(format!("  heap used in a tick that stopped the kernel {}", crate::heap::IN_TICK.load(core::sync::atomic::Ordering::Relaxed)));
        {
            use core::sync::atomic::Ordering::Relaxed;
            v.push(format!("  watchdog {} kernel stall(s), {} long wait(s), {} CPU stall(s)", crate::watchdog::SPINS.load(Relaxed), crate::watchdog::WAITS.load(Relaxed), crate::watchdog::AP_STALLS.load(Relaxed)));
            let (n, w, m) = (crate::proc::CALLS_TAKEN.load(Relaxed), crate::proc::CALL_WAIT_TICKS.load(Relaxed), crate::proc::CALL_WAIT_MAX.load(Relaxed));
            let (searches, longest) = crate::proc::reclaim_times();
            v.push(format!("  pages to swap out searched for {} times, longest {} us", searches, longest));
            v.push(format!("  calls served while the desktop drew {}", crate::calls::BETWEEN.load(Relaxed)));
            v.push(format!("  file reads served ahead of the queue {}", crate::calls::READ_AHEAD.load(Relaxed)));
            v.push(format!("  service calls {} taken, average {} ms from the call to being taken, longest {} ms", n, if n == 0 { 0 } else { w * 10 / n }, m * 10));
            let (phases, passes, longest, slow) = crate::watchdog::phase_times();
            let idle = phases.iter().find(|p| p.0 == "idle").map_or(0, |p| p.1);
            v.push(format!("  kernel loop {} passes, longest {} ms, {} over 50 ms (waiting for interrupts included); idle {} ms; slowest phases: {}", passes, longest, slow, idle,
                phases.iter().filter(|p| p.0 != "idle").take(4).map(|p| format!("{} {} ms (longest {} ms)", p.0, p.1, p.2)).collect::<Vec<_>>().join(", ")));
        }
        v
    }

    pub fn devices(&self) -> Vec<String> {
        let mut v = alloc::vec![format!("{}PCI devices  -  {} functions", aush_head(), self.pci.len())];
        for d in &self.pci {
            let life = crate::devlife::state((d.bus, d.dev, d.func)).map_or("-", |l| l.name());
            v.push(format!("  {}  {:04x}:{:04x}  {:<25}{:<11}{}", d.slot(), d.vendor, d.device, trunc(&pci_label(d), 24), life,
                if external_host(d).is_some() { "detected only" } else if d.driver.is_empty() { "-" } else { d.driver }));
        }
        v.push(format!("{}{}", aush_dim(), crate::devlife::summary()));
        if let Some(a) = &self.acpi {
            v.push(format!("{}ACPI {} rev {}: {}", aush_dim(), a.oem, a.revision, a.tables.join(" ")));
        }
        v
    }

    /// One device's description (roadmap 9.1), the same fields for every device: identity (vendor, device,
    /// subsystem, class, revision) and the stable id built from it, the lifecycle state, the driver and the
    /// resources it was granted (BARs, DMA confinement, mailboxes, interrupt).
    pub fn describe(&self, slot: &str) -> Vec<String> {
        let Some(d) = self.pci.iter().find(|d| d.slot() == slot) else { return alloc::vec![format!("devices: no PCI function {} (see `devices`)", slot)] };
        let id = d.read(0);
        if id != (u32::from(d.vendor) | (u32::from(d.device) << 16)) {
            return alloc::vec![format!("devices: {} is no longer present", slot)];
        }
        let sub = d.read(0x2C);
        let (sv, sd) = (sub as u16, (sub >> 16) as u16);
        let rev = d.read(0x08) as u8;
        let bdf = (d.bus, d.dev, d.func);
        let mut v = alloc::vec![
            format!("{}{}  {}", aush_head(), d.slot(), trunc(&pci_label(d), 48)),
            format!("  identity   pci {:04x}:{:04x}  subsystem {:04x}:{:04x}  class {:02x}.{:02x}.{:02x}  rev {:02x}", d.vendor, d.device, sv, sd, d.class, d.subclass, d.prog_if, rev),
            format!("  stable id  pci-{:04x}-{:04x}-{:04x}-{:04x}@{}", d.vendor, d.device, sv, sd, d.slot()),
            format!("  state      {}", crate::devlife::state(bdf).map_or("-", |l| l.name())),
        ];
        match crate::udrv::driver_of(bdf) {
            Some(pid) => {
                v.push(format!("  driver     {} (pid {}, ring 3)", if d.driver.is_empty() { "user-mode driver" } else { d.driver }, pid));
                if let Some(g) = crate::udrv::grant_of(pid) { v.push(format!("  granted    {}", g)); }
            }
            None => {
                v.push(format!("  driver     {}", if external_host(d).is_some() { "none (detected only)" } else if d.driver.is_empty() { "none" } else { d.driver }));
                // Sizing a BAR turns decoding off for a moment: never on a display adapter, whose memory may be
                // the firmware's framebuffer.
                let bars: Vec<String> = if d.class == 0x03 { Vec::new() } else { d.bars().iter().filter(|b| b.1 > 0).map(|&(base, len, mem)| format!("{}{:#x}+{:#x}", if mem { "mem " } else { "io " }, base, len)).collect() };
                if !bars.is_empty() { v.push(format!("  resources  {} (not granted to any driver)", bars.join(" "))); }
            }
        }
        if d.irq != 0 && d.irq != 0xFF { v.push(format!("  legacy irq {}", d.irq)); }
        v
    }

    pub fn links(&self) -> Vec<String> {
        let mut v = alloc::vec![format!("{}PCI Express links (read-only inventory)", aush_head())];
        for d in &self.pci {
            // A function may have disappeared since boot. Check the immutable
            // ID before reading its current config-space link status.
            let id = d.read(0);
            if id != (u32::from(d.vendor) | (u32::from(d.device) << 16)) { continue; }
            if let Some(link) = pci_caps::link(|at| d.read(at)) {
                let state = if link.training { String::from("training") }
                    else if link.width == 0 { String::from("no negotiated width") }
                    else if let Some(rate) = link.rate() { format!("x{} at {} GT/s", link.width, rate) }
                    else { format!("x{} at unknown speed (code {})", link.width, link.speed) };
                // Presence: the port's own flag, or a device enumerated on its secondary bus (with ACPI hot plug,
                // QEMU's root ports do not set the flag).
                let sec = ((d.read(0x18) >> 8) & 0xFF) as u8;
                let behind = sec != 0 && self.pci.iter().any(|x| x.bus == sec);
                let slot = pci_caps::slot(|at| d.read(at)).map(|s| format!("  slot {}{}{}", s.number,
                    if s.hotplug { if s.surprise { ", hot-plug (surprise removal)" } else { ", hot-plug" } } else { "" },
                    if s.present || behind { ", card present" } else { ", empty" })).unwrap_or_default();
                v.push(format!("  {} {}  {}{}", d.slot(), link.port, state, slot));
            }
            if let Some(label) = external_host(d) {
                v.push(format!("  {} {} (detected only; no tunnel management)", d.slot(), label));
            }
        }
        if v.len() == 1 { v.push(String::from("  no reported PCIe links or USB4 hosts")); }
        else { v.push(String::from("  (cabled and external PCIe such as OCuLink, and Thunderbolt or USB4 PCIe tunnels, arrive through hot-plug slots)")); }
        v
    }

    pub fn usb(&self) -> Vec<String> {
        let mut v = Vec::new();
        for x in &self.usb {
            let what = match x.kind { "xhci" => "xHCI (USB 3)", "ehci" => "EHCI (USB 2.0)", _ => "UHCI (USB 1.1)" };
            v.push(format!("{}{}  -  {} devices  (ring-3 driver)", aush_head(), what, x.devices()));
            v.extend(x.describe().into_iter().map(|l| format!("  {}", l)));
        }
        if v.is_empty() { v.push(String::from("no USB host controller found")); }
        v
    }

    pub fn usb_count(&self) -> usize {
        self.usb.iter().map(|x| x.devices()).sum::<usize>()
    }

    /// Storage lines of every USB bus (for `drives`).
    pub fn usb_storage(&self) -> Vec<String> {
        let mut v: Vec<String> = Vec::new();
        let mut add = |kind: &str, lines: Vec<String>| for l in lines.iter().filter(|l| l.contains(" B = ")) { v.push(format!("usb  {}  {}", kind, l.trim())); };
        for x in &self.usb { add(x.kind, x.describe()); }
        v
    }

    pub fn net(&mut self, args: &[&str]) -> Vec<String> {
        let Some(n) = self.nic.as_mut() else { return alloc::vec![String::from("no supported network adapter")] };
        match args.first().copied() {
            Some("dns") if args.len() == 1 || args.get(1) == Some(&"cache") => {
                let (list, hits, misses) = n.dns_cache();
                let mut v = alloc::vec![format!("{}DNS cache", aush_head())];
                if list.is_empty() { v.push(String::from("  empty")); }
                for (name, kind, addrs, left) in list {
                    let a = if addrs.is_empty() { String::from("not found") } else { addrs.join(", ") };
                    v.push(format!("  {:<28} {:<4} {}  ({} s left)", name, kind, a, left));
                }
                v.push(format!("{}  {} answer(s) from the cache, {} asked of a resolver; answers are kept for their records' TTL (at most a day), missing names for the zone's negative TTL (at most an hour, 10 s without one)", aush_dim(), hits, misses));
                return v;
            }
            Some("dns") if args.get(1) == Some(&"flush") => { n.dns_flush(); return alloc::vec![String::from("DNS cache emptied")]; }
            Some("dns") if args.get(1) == Some(&"server") => {
                // `auto`: DHCP's resolvers again; otherwise an address with an optional port. Until restart.
                let server = match args.get(2).copied() {
                    Some("auto") => None,
                    w => match w.and_then(netproto::filter::parse_endpoint) {
                        Some((ip, port)) if ip != [0; 16] && ip != netproto::filter::v4([0; 4]) => Some((ip, port.unwrap_or(53))),
                        _ => return alloc::vec![String::from("usage: net dns server <address>[:port] | auto   ([address]:port for IPv6)")],
                    },
                };
                return match n.dns_server(server) {
                    Ok(t) => alloc::vec![t],
                    Err(e) => alloc::vec![format!("{}net dns: {}", aurora_gfx::provider::style::ERR, e)],
                };
            }
            Some("dns") => {
                let Some(name) = args.get(1) else { return alloc::vec![String::from("usage: net dns <name>")] };
                // A and AAAA records; the name is missing only when both are.
                let four = n.resolve(name);
                let by4 = n.v6().map(|v| v.answered).unwrap_or_default();
                let six = n.resolve6(name);
                let by6 = n.v6().map(|v| v.answered).unwrap_or_default();
                let note = |k: &str, count: usize, cached: Option<u64>, ms: u64, server: &str| match cached {
                    Some(left) => format!("{}  {} {} record(s), from the cache ({} s left)", aush_dim(), count, k, left),
                    None => format!("{}  {} {} record(s), answered by {} in {} ms", aush_dim(), count, k, server, ms),
                };
                let mut v = alloc::vec![format!("{}{}", aush_head(), name)];
                match (&four, &six) {
                    (Err(e), Err(e6)) => return alloc::vec![format!("{}net dns: {}; {}", aurora_gfx::provider::style::ERR, e, e6)],
                    _ => {}
                }
                if let Ok(d) = &four {
                    for a in &d.addrs { v.push(format!("  address  {}", nic::ip_str(a))); }
                }
                if let Ok(d) = &six {
                    for a in &d.addrs { v.push(format!("  address6 {}", netproto::filter::addr_str(a))); }
                }
                if let Ok(d) = &four { v.push(note("A", d.addrs.len(), d.cached, d.ms, &by4)); }
                if let Ok(d) = &six { v.push(note("AAAA", d.addrs.len(), d.cached, d.ms, &by6)); }
                return v;
            }
            Some("udp") => {
                let (Some(host), Some(port), true) = (args.get(1), args.get(2).and_then(|p| p.parse::<u16>().ok()), args.len() > 3) else {
                    return alloc::vec![String::from("usage: net udp <host> <port> <text>")];
                };
                // `fill:N`: N bytes of a pattern, to try datagrams bigger than one frame (IPv4 fragments).
                let text = match args[3].strip_prefix("fill:").and_then(|n| n.parse::<usize>().ok()) {
                    Some(k) if (1..=8000).contains(&k) => (0..k).map(|i| (b'a' + (i % 26) as u8) as char).collect::<String>(),
                    Some(_) => return alloc::vec![String::from("net udp: fill:N takes 1 to 8000 bytes")],
                    None => args[3..].join(" "),
                };
                let ip = match n.resolve(host) { Ok(d) => d.addrs[0], Err(e) => return alloc::vec![format!("{}net udp: {}", aurora_gfx::provider::style::ERR, e)] };
                let t0 = arch_ticks();
                return match n.udp_ask(ip, port, text.as_bytes(), 2000) {
                    Ok(r) => alloc::vec![
                        format!("  sent {} bytes to {}:{}", text.len(), nic::ip_str(&ip), port),
                        format!("  reply {} bytes in {} ms{}: {}", r.len(), (arch_ticks() - t0) * 10,
                            if r.len() > text.len() && r.ends_with(text.as_bytes()) { " (ends with what was sent)" } else { "" }, trunc(&String::from_utf8_lossy(&r), 200)),
                    ],
                    Err(e) => alloc::vec![format!("{}net udp: {}", aurora_gfx::provider::style::ERR, e)],
                };
            }
            Some("get") => {
                let Some(host) = args.get(1) else { return alloc::vec![String::from("usage: net get <host> [port] [path]")] };
                let port = args.get(2).and_then(|p| p.parse::<u16>().ok()).unwrap_or(80);
                let path = args.get(3).copied().unwrap_or("/");
                let ip = match n.resolve(host) { Ok(d) => d.addrs[0], Err(e) => return alloc::vec![format!("{}net get: {}", aurora_gfx::provider::style::ERR, e)] };
                let req = format!("GET {} HTTP/1.0\r\nHost: {}\r\nUser-Agent: AuroraOS/0.9\r\nConnection: close\r\n\r\n", path, host);
                // 20 s for the connection and as long again for the answer: a lossy link needs retransmissions, and
                // a sender that recovers by its timer alone (about 3 s a loss) can need several in a row.
                return match n.tcp_exchange(ip, port, req.as_bytes(), 20_000) {
                    Ok((data, hs, total)) => {
                        let text = String::from_utf8_lossy(&data);
                        let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
                        let mut v = alloc::vec![format!("{}http://{}:{}{}  ({})", aush_head(), host, port, path, nic::ip_str(&ip))];
                        v.push(format!("  {}", head.lines().next().unwrap_or("(no status line)")));
                        v.push(format!("{}  tcp: handshake {} ms, {} bytes in {} ms, {} header lines", aush_dim(), hs, data.len(), total, head.lines().count().saturating_sub(1)));
                        // The body's digest, to compare with the server's copy.
                        let at = data.windows(4).position(|w| w == b"\r\n\r\n").map_or(data.len(), |p| p + 4);
                        let digest = aurora_crypto::sha256(&[&data[at..]]);
                        v.push(format!("  body {} bytes, sha256 {}", data.len() - at, digest.iter().map(|b| format!("{:02x}", b)).collect::<String>()));
                        for l in body.lines().filter(|l| !l.trim().is_empty()).take(12) { v.push(format!("  | {}", trunc(l.trim_end(), 90))); }
                        v
                    }
                    Err(e) => alloc::vec![format!("{}net get: {}", aurora_gfx::provider::style::ERR, e)],
                };
            }
            Some("wifi") => {
                use crate::drivers::stack::ipc;
                let e = |m: String| alloc::vec![format!("{}net wifi: {}", aurora_gfx::provider::style::ERR, m)];
                let lines = |t: String| t.lines().map(|l| format!("  {}", l)).collect::<Vec<_>>();
                return match &args[1..] {
                    [] | ["status"] => match n.wifi(ipc::WIFI_STATUS, &[]) { Ok((_, t)) => lines(t), Err(m) => e(m) },
                    ["scan"] => match n.wifi(ipc::WIFI_SCAN, &[]) {
                        Ok((0, _)) => alloc::vec![String::from("  no networks in range")],
                        Ok((k, t)) => {
                            let mut v = alloc::vec![format!("  {} network(s):", k), format!("  {:<24} {:<17} {:>4} {:>6}  {}", "NAME", "BSSID", "CH", "SIGNAL", "SECURITY")];
                            for l in t.lines() {
                                let f: Vec<&str> = l.split('\t').collect();
                                if f.len() >= 5 { v.push(format!("  {:<24} {:<17} {:>4} {:>6}  {}", trunc(f[0], 24), f[1], f[2], f[3], f[4])); }
                            }
                            v
                        }
                        Err(m) => e(m),
                    },
                    // The shell keeps this line out of echo, history and the trace; the passphrase is not logged.
                    ["join", ssid] | ["join", ssid, _] => match n.wifi_join(ssid.as_bytes(), args.get(3).map_or(&b""[..], |p| p.as_bytes())) { Ok(t) => lines(t), Err(m) => e(m) },
                    ["known"] if n.wifi_known.is_empty() => alloc::vec![String::from("  no remembered networks")],
                    ["known"] => {
                        let mut v = alloc::vec![format!("  {} remembered network(s), joined by themselves when in range:", n.wifi_known.len())];
                        for (s, p) in &n.wifi_known { v.push(format!("  {:<32} {}", String::from_utf8_lossy(s).chars().map(|c| if c.is_control() { '?' } else { c }).collect::<String>(), p.name())); }
                        v
                    }
                    ["forget", ssid] => match n.wifi_forget(ssid.as_bytes()) {
                        Ok(true) => alloc::vec![format!("  wifi: forgot '{}'", ssid)],
                        Ok(false) => alloc::vec![format!("  wifi: '{}' is not remembered", ssid)],
                        Err(m) => e(m),
                    },
                    ["leave"] => match n.wifi(ipc::WIFI_LEAVE, &[]) { Ok((1, _)) => alloc::vec![String::from("  wifi: left the network")], Ok(_) => alloc::vec![String::from("  wifi: not connected")], Err(m) => e(m) },
                    _ => alloc::vec![String::from("usage: net wifi [status | scan | join <name> [<passphrase>] | leave | known | forget <name>]")],
                };
            }
            Some("vpn") => {
                use crate::drivers::stack::parse_ip;
                let e = |m: String| alloc::vec![format!("{}net vpn: {}", aurora_gfx::provider::style::ERR, m)];
                let lines = |t: String| t.lines().map(|l| format!("  {}", l)).collect::<Vec<_>>();
                return match &args[1..] {
                    // The shell reads /Library/VPN/wg0.conf and passes its text; it is never logged.
                    ["up", conf] => match n.vpn_up(conf.as_bytes()) { Ok(t) => lines(t), Err(m) => e(m) },
                    ["down"] => match n.vpn_down() {
                        Ok(true) if n.vpn_auto => alloc::vec![String::from("  vpn: down until the next start (net vpn auto off ends that)")],
                        Ok(true) => alloc::vec![String::from("  vpn: down")],
                        Ok(false) => alloc::vec![String::from("  vpn: it was not up")],
                        Err(m) => e(m),
                    },
                    [] | ["status"] => match n.vpn_status() {
                        Ok(t) => { let mut v = lines(t); if n.vpn_auto { v.push(String::from("  vpn: comes up at every start")); } v }
                        Err(m) => e(m),
                    },
                    ["auto", w @ ("on" | "off")] => match n.vpn_auto(*w == "on") {
                        Ok(()) if *w == "on" => alloc::vec![String::from("  vpn: comes up at every start from now on")],
                        Ok(()) => alloc::vec![String::from("  vpn: stays down at the next start")],
                        Err(m) => e(String::from(m)),
                    },
                    ["ping", host] => match parse_ip(host).map(netproto::filter::v4).or_else(|| netproto::ndp::parse_ip6(host)) {
                        None => e(format!("{}: an address inside the tunnel", host)),
                        Some(ip) => match n.vpn_ping(&ip) {
                            Ok(ms) => alloc::vec![format!("  reply from {} through the tunnel in {} ms", netproto::filter::addr_str(&ip), ms)],
                            Err(m) => e(m),
                        },
                    },
                    _ => alloc::vec![String::from("usage: net vpn [status | up | down | auto on|off | ping <address>]  (up reads /Library/VPN/wg0.conf, wg-quick style)")],
                };
            }
            _ => {}
        }
        #[cfg(feature = "test-serial")]
        if args.first() == Some(&"junk") {
            let count = args.get(1).and_then(|c| c.parse::<usize>().ok()).unwrap_or(1000);
            let raw = args.get(2) == Some(&"raw");
            let seed = crate::arch::idt::TICKS.load(core::sync::atomic::Ordering::Relaxed).wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0xA5A5;
            let k = n.junk(count, raw, seed);
            crate::serial::write_line(&format!("[ ok ] net: {} malformed frame(s) queued{}", k, if raw { " past the firewall" } else { "" }));
            return alloc::vec![format!("net junk: {} malformed frame(s) queued{}", k, if raw { ", straight to netd" } else { ", through the firewall" })];
        }
        #[cfg(feature = "test-serial")]
        if args.first() == Some(&"impair") {
            let Some(pct) = args.get(1).and_then(|p| p.parse::<u8>().ok()).filter(|p| *p <= 100) else { return alloc::vec![String::from("usage: net impair <percent of frames dropped each way, 0-100>")] };
            n.impair = pct;
            crate::serial::write_line(&format!("[ ok ] net: impair {}% (dropped so far: {} received, {} sent)", pct, n.impaired[0], n.impaired[1]));
            return alloc::vec![format!("net impair: {}% of frames dropped each way; {} received and {} sent dropped so far (of {} and {} while impaired)", pct, n.impaired[0], n.impaired[1], n.impair_seen[0], n.impair_seen[1])];
        }
        if args.first() == Some(&"firewall") {
            use crate::drivers::stack::{parse_policy, parse_rule, rule_words, Firewall};
            let now = crate::arch::idt::TICKS.load(core::sync::atomic::Ordering::Relaxed) * 10;
            let fw = &mut n.firewall;
            let pol = |deny: bool| if deny { "deny" } else { "allow" };
            return match &args[1..] {
                [] | ["status"] => {
                    let mut v = alloc::vec![format!("{}Firewall (IPv4, both directions, connection tracking; kept in {})", aush_head(), crate::drivers::stack::FW_FILE)];
                    v.push(format!("  policy   in {}, out {}{}", pol(fw.deny_in), pol(fw.deny_out),
                        if fw.deny_in { "  (replies to this machine's connections and listening services pass)" } else { "" }));
                    if !fw.services.is_empty() {
                        let s: Vec<String> = fw.services.iter().map(|(p, port)| format!("{} {}", crate::drivers::stack::name(*p), port)).collect();
                        v.push(format!("  listen   {}", s.join(", ")));
                    }
                    if fw.rules.is_empty() { v.push(String::from("  no rules")); }
                    for (i, r) in fw.rules.iter().enumerate() {
                        let note = if r.port.is_none() && matches!(r.proto, crate::drivers::stack::Proto::Tcp | crate::drivers::stack::Proto::Udp) { " (new connections)" } else { "" };
                        v.push(format!("  {:>2}  {}{}", i + 1, rule_words(r), note));
                    }
                    v.push(format!("  tracked  {} connection(s) now, {} since start, {} dropped to make room; {} frame(s) passed as replies", fw.flow_count(), fw.flows_seen, fw.flows_evicted, fw.tracked));
                    v.push(format!("{}  in: {} frame(s) passed, {} dropped; out: {} sent, {} blocked; the first matching rule decides, then tracking, then the policy", aush_dim(), fw.passed, fw.dropped, fw.sent, fw.blocked));
                    v
                }
                ["conns"] | ["connections"] => {
                    let mut v = alloc::vec![format!("{}Tracked connections ({})", aush_head(), fw.flow_count())];
                    for (k, f) in fw.flows().take(40) { v.push(format!("  {}", Firewall::flow_words(k, f, now))); }
                    if fw.flow_count() > 40 { v.push(format!("  ... and {} more", fw.flow_count() - 40)); }
                    if fw.flow_count() == 0 { v.push(String::from("  none")); }
                    v
                }
                ["reset"] => { fw.reset(); alloc::vec![String::from("firewall: every rule removed; policy in deny, out allow")] }
                ["policy", ..] => match parse_policy(&args[1..]) {
                    Err(e) => alloc::vec![format!("firewall: {}", e)],
                    Ok((out, deny)) => {
                        fw.set_policy(out, deny);
                        crate::serial::write_line(&format!("[ ok ] firewall: policy {} {}", if out { "out" } else { "in" }, pol(deny)));
                        alloc::vec![format!("firewall: policy in {}, out {}", pol(fw.deny_in), pol(fw.deny_out))]
                    }
                },
                [verb @ ("allow" | "deny"), ..] => {
                    let _ = verb;
                    match parse_rule(&args[1..]) {
                        Err(e) => alloc::vec![format!("firewall: {}", e)],
                        Ok(r) => {
                            if !fw.add(r) { return alloc::vec![String::from("firewall: 32 rules at most")]; }
                            crate::serial::write_line(&format!("[ ok ] firewall: rule added: {}", rule_words(&r)));
                            alloc::vec![format!("firewall: {} (rule 1 of {})", rule_words(&r), fw.rules.len())]
                        }
                    }
                }
                _ => alloc::vec![String::from("usage: net firewall [status | conns | reset | policy in|out allow|deny | allow|deny [in|out] tcp|udp|icmp|any [port] [from|to address[/len]]]")],
            };
        }
        if args.first() == Some(&"serve") {
            return match args.get(1).copied() {
                Some("stop") => { n.stop_server(); alloc::vec![String::from("http server stopped")] }
                p => {
                    let Some(port) = p.map(|x| x.parse::<u16>().ok()).unwrap_or(Some(80)).filter(|p| *p != 0) else { return alloc::vec![String::from("usage: net serve [port | stop]")] };
                    match n.start_server(port) {
                        Ok(()) => alloc::vec![
                            format!("{}http server listening on {}:{}", aush_head(), nic::ip_str(&n.ip), port),
                            String::from("  serves /public read-only, as an anonymous user: Private files and homes are never reachable"),
                            String::from("  6 connection slots (smoltcp tcp sockets); `net serve stop` closes them"),
                        ],
                        Err(e) => alloc::vec![format!("{}net serve: {}", aurora_gfx::provider::style::ERR, e)],
                    }
                }
            };
        }
        if args.first() == Some(&"static") {
            let cfg = match crate::drivers::stack::StaticV4::parse(&args[1..]) {
                Ok(c) => c,
                Err(e) => return alloc::vec![format!("net static: {}", e), String::from("usage: net static <a.b.c.d/len> [router a.b.c.d] [dns a.b.c.d]   (net dhcp goes back)")],
            };
            return match n.ifconfig(Some(cfg)) {
                Ok(t) => alloc::vec![t, format!("{}  kept in {}; `net dhcp` goes back to DHCP", aush_dim(), crate::drivers::stack::NET_FILE)],
                Err(e) => alloc::vec![format!("{}net static: {}", aurora_gfx::provider::style::ERR, e)],
            };
        }
        if args.first() == Some(&"dhcp") {
            return match n.ifconfig(None) {
                Ok(t) => alloc::vec![t],
                Err(e) => alloc::vec![format!("{}net dhcp: {}", aurora_gfx::provider::style::ERR, e)],
            };
        }
        if args.first() == Some(&"diag") { return net_diag(n); }
        if args.first() == Some(&"ping6") {
            let Some(addr) = args.get(1).and_then(|a| netproto::ndp::parse_ip6(a)) else { return alloc::vec![String::from("usage: net ping6 <IPv6 address>")] };
            let words = netproto::filter::addr_str(&addr);
            let mut v = Vec::new();
            for seq in 1..=3u16 {
                match n.ping6(addr, seq) {
                    Ok(ms) => v.push(format!("  reply from {}: seq {} time {}", words, seq, if ms == 0 { String::from("<10 ms") } else { format!("{} ms", ms) })),
                    Err(e) => v.push(format!("  no reply from {} (seq {}): {}", words, seq, e)),
                }
            }
            return v;
        }
        if args.first() == Some(&"ping") {
            let Some(host) = args.get(1) else { return alloc::vec![String::from("usage: net ping <host>")] };
            let ip = match n.resolve(host) { Ok(d) => d.addrs[0], Err(e) => return alloc::vec![format!("{}net ping: {}", aurora_gfx::provider::style::ERR, e)] };
            let mut v = Vec::new();
            for seq in 1..=3u16 {
                match n.ping(ip, seq) {
                    Some(ms) => v.push(format!("  reply from {}: seq {} time {}", nic::ip_str(&ip), seq, if ms == 0 { String::from("<10 ms") } else { format!("{} ms", ms) })),
                    None => v.push(format!("  no reply from {} (seq {})", nic::ip_str(&ip), seq)),
                }
            }
            return v;
        }
        let mut v = alloc::vec![
            format!("{}eth0  {}  link {} {} Mb/s  -  smoltcp 0.12", aush_head(), crate::udrv::nic_name().1, if n.nic.link_up() { "up" } else { "down" }, n.nic.speed()),
            format!("  mac      {}", nic::mac_str(&n.nic.mac)),
        ];
        if n.ip != [0; 4] {
            if n.static_v4.is_some() { v.push(format!("  inet     {}/{}  static (admin: `net dhcp` goes back)", nic::ip_str(&n.ip), n.prefix)); }
            else { v.push(format!("  inet     {}/{}  DHCP from {}{}", nic::ip_str(&n.ip), n.prefix, nic::ip_str(&n.server), n.lease.map(|l| format!(", lease {} h", l / 3600)).unwrap_or_default())); }
            v.push(format!("  router   {}", nic::ip_str(&n.router)));
            if n.dns_server != [0; 4] { v.push(format!("  dns      {}", nic::ip_str(&n.dns_server))); }
        } else {
            v.push(String::from(if n.static_v4.is_some() { "  inet     none (the static address is being set)" } else { "  inet     none (DHCP failed)" }));
        }
        if !n.found_as.is_empty() { v.push(format!("  name     {}  (others on the network find this computer by it)", n.found_as)); }
        if let Some(six) = n.v6() {
            for a in six.address.split(", ").filter(|a| !a.is_empty()) { v.push(format!("  inet6    {}/64  SLAAC from router {}", a, if six.router.is_empty() { "(none)" } else { six.router.as_str() })); }
            if !six.dhcp.is_empty() { v.push(format!("  inet6    {}  from the DHCPv6 server", six.dhcp)); }
            if six.address.is_empty() && six.dhcp.is_empty() { v.push(String::from("  inet6    no address from a router yet")); }
            for (k, a) in six.temporary.split(", ").filter(|a| !a.is_empty()).enumerate() { v.push(format!("  private6 {}/64  temporary{}", a, if k == 0 { ", for connections from here" } else { "" })); }
            v.push(format!("  link6    {}/64", six.link));
            if !six.resolvers.is_empty() { v.push(format!("  dns6     {}", six.resolvers)); }
        }
        match &n.serve {
            Some(s) => v.push(format!("  http     serving /public on port {} (read-only, {} request(s))", s.port, s.hits)),
            None => v.push(String::from("  http     off  (admin: `net serve [port]`)")),
        }
        v.push(format!("  packets  {} received, {} sent", n.nic.rx_packets, n.nic.tx_packets));
        v.push(match n.service() {
            Some(pid) => format!("  stack    smoltcp 0.12 in netd, pid {} (ring 3, console/memory/messages only); firewall in the kernel{}", pid,
                if n.asked == 0 { String::new() } else { format!("; {} local request(s), average {} us, worst {} us", n.asked, n.ask_us / n.asked, n.ask_max_us) }),
            None => String::from("  stack    netd is not running"),
        });
        if n.sends > 0 { v.push(format!("  sends    {} on programs' connections, average {} us in netd, longest {} us", n.sends, n.send_us / n.sends, n.send_max_us)); }
        if n.recvs > 0 { v.push(format!("  receives {} on programs' connections, {} bytes each, average {} us in netd, longest {} us", n.recvs, n.recv_bytes / n.recvs, n.recv_us / n.recvs, n.recv_max_us)); }
        v
    }
}

/// `net diag`: each layer in turn, from the link to name lookups, and where the first problem is.
fn net_diag(n: &mut crate::drivers::stack::Net) -> Vec<String> {
    use crate::drivers::nic;
    let mut v = alloc::vec![format!("{}Network diagnostics for eth0", aush_head())];
    let mut first: Option<&str> = None;
    let mut step = |v: &mut Vec<String>, ok: bool, what: &'static str, detail: String| {
        v.push(format!("  {}  {:<10} {}", if ok { "ok  " } else { "FAIL" }, what, detail));
        if !ok && first.is_none() { first = Some(what); }
        ok
    };
    let link = n.nic.link_up();
    step(&mut v, link, "link", format!("{} ({}, {} Mb/s)", if link { "up" } else { "down: check the cable or the virtual adapter" }, crate::udrv::nic_name().1, n.nic.speed()));
    let svc = n.service();
    step(&mut v, svc.is_some(), "stack", svc.map_or(String::from("netd is not running"), |p| format!("netd pid {}", p)));
    let addr = n.ip != [0; 4];
    step(&mut v, addr, "address", if addr { format!("{}/{} ({})", nic::ip_str(&n.ip), n.prefix, if n.static_v4.is_some() { "static" } else { "DHCP" }) }
        else { String::from(if n.static_v4.is_some() { "none yet" } else { "no DHCP lease: is a DHCP server on this network?" }) });
    let router = n.router;
    if addr && router != [0; 4] {
        let got = (1..=3u16).find_map(|s| n.ping(router, s));
        step(&mut v, got.is_some(), "router", match got { Some(ms) => format!("{} answers ping ({} ms)", nic::ip_str(&router), ms), None => format!("{} does not answer ping (3 tries)", nic::ip_str(&router)) });
    } else {
        step(&mut v, false, "router", String::from(if addr { "none configured" } else { "skipped: no address" }));
    }
    let dns = n.dns_server;
    if addr && dns != [0; 4] {
        // Any answer, a missing name included, shows the resolver works; .invalid names never exist (RFC 6761).
        let r = n.resolve("aurora-diag.invalid");
        let answered = match &r { Ok(_) => true, Err(e) => e.contains("not found") || e.contains("no IPv4 address") };
        step(&mut v, answered, "dns", if answered { format!("{} answers lookups", nic::ip_str(&dns)) } else { format!("{}: {}", nic::ip_str(&dns), r.err().unwrap_or_default()) });
    } else {
        step(&mut v, false, "dns", String::from(if addr { "no resolver configured" } else { "skipped: no address" }));
    }
    let fw = &n.firewall;
    v.push(format!("  info  firewall   in {}, out {}; {} out blocked, {} in dropped since start", if fw.deny_in { "deny" } else { "allow" }, if fw.deny_out { "deny" } else { "allow" }, fw.blocked, fw.dropped));
    v.push(format!("  info  packets    {} received, {} sent, {} refused from netd", n.nic.rx_packets, n.nic.tx_packets, n.tx_bad));
    v.push(match first {
        None => String::from("net diag: every check passed"),
        Some(w) => format!("net diag: the first problem is at the {} step", w),
    });
    v
}

fn parse_ip(s: &str) -> Option<[u8; 4]> {
    let p: Vec<u8> = s.split('.').filter_map(|x| x.parse().ok()).collect();
    if p.len() == 4 { Some([p[0], p[1], p[2], p[3]]) } else { None }
}
fn arch_ticks() -> u64 { crate::arch::idt::TICKS.load(core::sync::atomic::Ordering::Relaxed) }
fn trunc(s: &str, n: usize) -> String { s.chars().take(n).collect() }
fn aush_head() -> char { aurora_gfx::provider::style::HEAD }
fn aush_dim() -> char { aurora_gfx::provider::style::DIM }

/// USB HID usage -> desktop key.
pub fn usb_key(usage: u8, mods: u8) -> Option<aurora_gfx::Key> {
    use aurora_gfx::{desktop::{desks::To, Shot, Way}, Key};
    let shift = mods & 0x22 != 0;
    let ctrl_or_super = mods & 0x99 != 0;
    let alt = if crate::keyboard::altgr_layout() { mods & 0x04 != 0 } else { mods & 0x44 != 0 };
    let altgr = crate::keyboard::altgr_layout() && mods & 0x40 != 0;
    let super_key = mods & 0x88 != 0;
    Some(match usage {
        0x29 if shift && mods & 0x11 != 0 => Key::TaskManager,
        0x2B if alt => Key::CycleWindow(shift),
        0x3D if alt => Key::CloseWindow,
        0x3F if super_key => Key::FocusShelf,
        0x43 if super_key => Key::FocusMenus,
        0x43 if shift => return Some(Key::ContextMenu),
        0x65 => return Some(Key::ContextMenu),
        0x40 if alt => Key::MoveWindow,
        0x41 if alt => Key::SizeWindow,
        0x3B => Key::Rename,
        0x52 if super_key => Key::MaximizeWindow,
        0x51 if super_key => Key::Place(Way::Down),
        0x50 if super_key && mods & 0x11 != 0 => Key::Desk(To::Before),
        0x4F if super_key && mods & 0x11 != 0 => Key::Desk(To::Next),
        0x50 if super_key => Key::Place(Way::Left),
        0x4F if super_key => Key::Place(Way::Right),
        0x2E if super_key => Key::Zoom(1),
        0x2D if super_key => Key::Zoom(-1),
        0x27 if super_key => Key::Zoom(0),
        0x46 => Key::Shot(if mods & 0x44 != 0 { Shot::Window } else if shift { Shot::Area } else { Shot::Screen }),
        0x20 if super_key && shift => Key::Shot(Shot::Screen),
        0x21 if super_key && shift => Key::Shot(Shot::Area),
        0x22 if super_key && shift => Key::Shot(Shot::Window),
        0x1E..=0x21 if super_key && !shift => Key::Desk(To::Nr(usage - 0x1E)),
        0x28 | 0x58 => Key::Enter, 0x29 => Key::Escape, 0x2A => Key::Backspace,
        0x2B if mods & 0x11 != 0 => Key::SwitchTab(shift),
        0x2B => if shift { Key::BackTab } else { Key::Tab },
        0x2C if ctrl_or_super => Key::ToggleFind,
        0x0F if super_key => Key::Lock,
        0x11 if super_key => Key::Notifications,
        0x4A => Key::Home, 0x4D => Key::End, 0x4C => Key::Delete,
        0x4F => Key::Right, 0x50 => Key::Left, 0x51 => Key::Down, 0x52 => Key::Up, 0x4B => Key::PageUp, 0x4E => Key::PageDown,
        0x2C => Key::Char(' '),
        u => {
            // Character keys go through the layout (and its dead keys) by position.
            let code = aurora_gfx::intl::layout::usage_to_set1(u);
            if code != 0 { return crate::keyboard::typed(code, shift, altgr, mods & 0x11 != 0); }
            let (lo, hi) = crate::uusb::usage_char(u)?;
            if mods & 0x11 != 0 && lo.is_ascii_lowercase() { Key::Ctrl(lo) } else { Key::Char(if shift { hi } else { lo }) }
        }
    }.with_shift(shift))
}

impl Hw {
    /// After S3 wake every controller has been reset by the platform:
    /// initialize them again and enumerate their buses from scratch.
    /// After wake, once user processes run again: the network driver resets its adapter,
    /// then DHCP and the HTTP server (if any) come back with the same boot-scoped MAC.
    /// After wake: the ring-3 HD Audio driver resets the controller and the codec.
    pub fn resume_audio(&mut self, log: &mut dyn FnMut(String)) {
        let Some(h) = self.hda.as_mut() else { return };
        if h.resume() { log(format!("[ ok ] resume: HD Audio back ({})", h.pin_kind)); }
        else { log(String::from("[warn] resume: HD Audio did not come back")); }
    }

    pub fn resume_net(&mut self, log: &mut dyn FnMut(String)) {
        let Some(previous) = self.nic.as_mut() else { return };
        let port = previous.serve.as_ref().map(|s| s.port);
        // The rules and policies stay; connections tracked before the sleep do not.
        let mut firewall = core::mem::take(&mut previous.firewall);
        firewall.forget();
        let mac = previous.nic.mac;
        crate::udrv::nic_reset();
        let ticks = || crate::arch::idt::TICKS.load(core::sync::atomic::Ordering::Relaxed);
        let end = ticks() + 500;
        while !crate::udrv::nic_back() && ticks() < end { core::hint::spin_loop(); }
        let driver = crate::udrv::nic_name().0;
        if !crate::udrv::nic_back() { log(format!("[fail] resume: {} driver did not come back", driver)); self.nic = None; return; }
        // Where initd supervises netd, the running netd stays (only initd starts one): the adapter was reset
        // under it, so DHCP starts afresh for a lease on whatever network the machine woke up on.
        if crate::proc::init_managed() && previous.service().is_some() {
            // The rules, policies and listening services stay; tracked connections were forgotten above.
            previous.firewall = firewall;
            let ok = match previous.static_v4 {
                Some(st) => { log(format!("[ ok ] resume: {} back, static address {}", driver, st.text())); true }
                None => previous.ifconfig(None).is_ok() && { previous.ip = [0; 4]; previous.dhcp(5000) },
            };
            if previous.static_v4.is_none() {
                log(if ok { format!("[ ok ] resume: {} back, DHCP lease {}", driver, nic::ip_str(&previous.ip)) } else { format!("[warn] resume: {} back, no DHCP lease", driver) });
            }
            previous.events.clear();
            if let Some(p) = port { log(format!("[ ok ] resume: HTTP server listening again on port {}", p)); }
            return;
        }
        let mut n = Net::new(nic::UserNic::new(mac));
        firewall.services.clear();
        n.firewall = firewall;
        n.set_name(crate::settings::network_name());
        let ok = n.dhcp(5000);
        n.events.clear();
        log(if ok { format!("[ ok ] resume: {} back, DHCP lease {}", driver, nic::ip_str(&n.ip)) } else { format!("[warn] resume: {} back, no DHCP lease", driver) });
        if let Some(p) = port { if n.start_server(p).is_ok() { log(format!("[ ok ] resume: HTTP server listening again on port {}", p)); } }
        self.nic = Some(n);
    }

    pub fn resume(&mut self, _log: &mut dyn FnMut(String)) {
        let devs = self.pci.clone();
        for d in &devs {
            match (d.class, d.subclass, d.prog_if) {
                // Bus mastering back on; the ring-3 driver sets the controller up again when it sees the new epoch
                // (and logs "resume: xHCI back" or the like).
                (0x0C, 0x03, 0x30 | 0x20 | 0x00) if self.usb.iter().any(|x| x.bdf == (d.bus, d.dev, d.func)) => {
                    d.enable();
                    crate::uusb::resume((d.bus, d.dev, d.func));
                }
                // Bus mastering back on; the driver sets the controller up again in `resume_audio`, once the
                // other CPUs run again.
                (0x04, 0x03, _) if self.hda.is_some() => d.enable(),
                // Bus mastering back on; the driver itself is reset by `resume_net` once the other CPUs run again.
                (0x02, 0x00, _) if d.driver == "user-mode driver" => d.enable(),
                _ => {}
            }
        }
    }
}
