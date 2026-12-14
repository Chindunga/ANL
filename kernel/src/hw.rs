//! Hardware bring-up: PCI enumeration, driver binding, drive inventory and
//! the reports behind the shell's hardware calls (0x70..0x75).
pub type Shared<T> = alloc::rc::Rc<core::cell::RefCell<T>>;
pub fn shared<T>(t: T) -> Shared<T> { alloc::rc::Rc::new(core::cell::RefCell::new(t)) }
use crate::drivers::{acpi::Acpi, ahci, nic, ehci::Ehci, hda::Hda, stack::Net, nvme::Nvme, pci, pci_caps, uhci::Uhci, usb::Bus, xhci::{self, Xhci}};
use crate::paging;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use aurafs::{BlockDevice, Cred};

pub struct Hw {
    pub pci: Vec<pci::Dev>,
    pub acpi: Option<Acpi>,
    /// Shared with mounted USB sticks (see `usb::UsbDisk`).
    pub xhci: Option<Shared<Xhci>>,
    pub ehci: Vec<Shared<Bus<Ehci>>>,
    pub uhci: Vec<Shared<Bus<Uhci>>>,
    pub nic: Option<Net>,
    pub net_log: Vec<String>,
    pub drives: Vec<String>,
    pub audio: Vec<String>,
    /// The first HD Audio controller with a usable output path.
    pub hda: Option<Hda>,
    pub gpu: Vec<String>,
}

/// A disk candidate for the root volume.
pub enum Probe { Ahci(ahci::Disk), Nvme(Nvme) }

fn drivers_hda_kib() -> usize { crate::drivers::hda::BUF_BYTES / 1024 }

fn bind(d: &mut pci::Dev, name: &'static str) { d.driver = name; d.enable(); }

/// Scans PCI and starts every driver we have. Returns the hardware state and
/// the block devices that may hold the root volume.
pub fn bring_up(acpi: Option<Acpi>, probe_only: bool, log: &mut dyn FnMut(String)) -> (Hw, Vec<Probe>) {
    let mut devs = pci::scan();
    log(format!("[ ok ] PCI: {} functions on {} buses", devs.len(), {
        let mut b: Vec<u8> = devs.iter().map(|d| d.bus).collect(); b.dedup(); b.len() }));
    let mut hw = Hw { pci: Vec::new(), acpi, xhci: None, ehci: Vec::new(), uhci: Vec::new(), nic: None, net_log: Vec::new(), drives: Vec::new(), audio: Vec::new(), hda: None, gpu: Vec::new() };
    let mut disks = Vec::new();
    for d in devs.iter_mut() {
        if probe_only && d.class != 0x03 { continue; }
        match (d.class, d.subclass, d.prog_if) {
            (0x01, 0x06, 0x01) => {
                bind(d, "ahci");
                let abar = d.bar(5);
                paging::map_mmio(abar, 0x2000);
                let (vs, found) = ahci::init(abar);
                log(format!("[ ok ] AHCI {}.{} at {:#x}: {} SATA disk(s)", vs >> 16, (vs >> 8) & 0xFF, abar, found.len()));
                for k in found {
                    log(format!("[ ok ]   sata{}: {} {} MiB", k.port, k.model, k.mib()));
                    disks.push(Probe::Ahci(k));
                }
            }
            (0x01, 0x08, 0x02) => {
                bind(d, "nvme");
                let bar = d.bar(0);
                paging::map_mmio(bar, 0x4000);
                match Nvme::init(bar) {
                    Some(n) => {
                        log(format!("[ ok ] NVMe {}.{}: {} fw {}, {} MiB ({} B LBAs)", n.version >> 16, (n.version >> 8) & 0xFF,
                            n.model, n.firmware, n.mib(), n.lba_size));
                        disks.push(Probe::Nvme(n));
                    }
                    None => log(String::from("[fail] NVMe controller did not become ready")),
                }
            }
            (0x01, 0x01, _) => { d.driver = "ata-pio"; }
            (0x0C, 0x03, 0x30) => {
                bind(d, "xhci");
                let bar = d.bar(0);
                paging::map_mmio(bar, 0x10000);
                match Xhci::init(bar) {
                    Some(mut x) => {
                        x.enumerate();
                        for l in x.log.drain(..) { log(format!("[ ok ] usb: {}", l)); }
                        hw.xhci = Some(shared(x));
                    }
                    None => log(String::from("[fail] xHCI controller reset failed")),
                }
            }
            (0x0C, 0x03, 0x20) => {
                bind(d, "ehci");
                let bar = d.bar(0);
                paging::map_mmio(bar, 0x1000);
                match Ehci::init(bar, d) {
                    Some(e) => {
                        let mut b = Bus::new(e, "ehci");
                        b.enumerate();
                        log(format!("[ ok ] EHCI {} at {:#x}: {} ports, {} device(s)", d.slot(), bar, b.hc_ports(), b.devices.len()));
                        for l in b.log.drain(..) { log(format!("[ ok ] usb: {}", l)); }
                        hw.ehci.push(shared(b));
                    }
                    None => log(String::from("[fail] EHCI controller reset failed")),
                }
            }
            (0x0C, 0x03, 0x00) => {
                bind(d, "uhci");
                let c = d.read(0x04);
                d.write(0x04, (c & 0xFFFF) | 0x01 | 0x04 | 0x400); // I/O space + bus master
                let leg = d.read(0xC0);
                d.write(0xC0, (leg & 0xFFFF_0000) | 0x8F00); // BIOS legacy support off, clear its status
                let io = (d.read(0x20) & 0xFFE0) as u16;
                match Uhci::init(io) {
                    Some(u) => {
                        let mut b = Bus::new(u, "uhci");
                        b.enumerate();
                        log(format!("[ ok ] UHCI {} at io {:#x}: {} ports, {} device(s)", d.slot(), io, b.hc_ports(), b.devices.len()));
                        for l in b.log.drain(..) { log(format!("[ ok ] usb: {}", l)); }
                        hw.uhci.push(shared(b));
                    }
                    None => log(String::from("[fail] UHCI controller reset failed")),
                }
            }
            (0x0C, 0x03, p) => { d.driver = match p { 0x10 => "ohci (not supported)", _ => "usb (unknown interface)" }; }
            (0x02, 0x00, _) if d.vendor == 0x8086 && matches!(d.device, 0x100E | 0x100F | 0x10D3 | 0x153A | 0x10EA) => {
                // The adapter is driven by a signed ring-3 package, started once the driver store is readable.
                d.driver = crate::udrv::NET_PENDING;
            }
            (0x04, 0x03, _) => {
                hw.audio.push(format!("{} {}", d.slot(), pci_label(d)));
                if hw.hda.is_some() { d.driver = "hda (second controller, unused)"; continue; }
                bind(d, "hda");
                let bar = d.bar(0);
                paging::map_mmio(bar, 0x4000);
                match Hda::init(bar) {
                    Some(mut h) => {
                        for l in h.log.drain(..) { log(format!("[ ok ] audio: {}", l)); }
                        if h.ready() { log(format!("[ ok ] audio: 48 kHz 16-bit stereo output stream ready on {} (DMA ring {} KiB, LPIB clock)", h.pin_kind, drivers_hda_kib())); }
                        hw.hda = Some(h);
                        log(crate::runtime_pm::track_hda(d));
                    }
                    None => log(String::from("[fail] HDA controller reset failed")),
                }
            }
            (0x03, _, _) => { d.driver = "uefi-gop"; hw.gpu.push(format!("{} {}", d.slot(), pci_label(d))); }
            (0x06, _, _) => { d.driver = "bridge"; }
            _ => {}
        }
    }
    if !probe_only { for l in crate::runtime_pm::suspend_unclaimed(&mut devs) { log(l); } }
    hw.pci = devs;
    disks.sort_by_key(|p| matches!(p, Probe::Nvme(_)));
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
            Probe::Ahci(d) => format!("sata{}  {}  {} MiB  AHCI DMA", d.port, d.model, d.mib()),
            Probe::Nvme(n) => format!("nvme0n1  {}  {} MiB  NVMe", n.model, n.mib()),
        }
    }
    pub fn first_block(&mut self) -> Option<Vec<u8>> {
        let mut b = alloc::vec![0u8; aurafs::BLOCK];
        let ok = match self { Probe::Ahci(d) => d.read_block(0, &mut b).is_ok(), Probe::Nvme(n) => n.read_block(0, &mut b).is_ok() };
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
        v.push(String::from("  scheduler 1 CPU in use (application processors stay parked)"));
        v
    }

    pub fn devices(&self) -> Vec<String> {
        let mut v = alloc::vec![format!("{}PCI devices  -  {} functions", aush_head(), self.pci.len())];
        for d in &self.pci {
            v.push(format!("  {}  {:04x}:{:04x}  {:<25}{}", d.slot(), d.vendor, d.device, trunc(&pci_label(d), 24),
                if external_host(d).is_some() { "detected only" } else if d.driver.is_empty() { "-" } else { d.driver }));
        }
        if let Some(a) = &self.acpi {
            v.push(format!("{}ACPI {} rev {}: {}", aush_dim(), a.oem, a.revision, a.tables.join(" ")));
        }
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
                v.push(format!("  {} {}  {}", d.slot(), link.port, state));
            }
            if let Some(label) = external_host(d) {
                v.push(format!("  {} {} (detected only; no tunnel management)", d.slot(), label));
            }
        }
        if v.len() == 1 { v.push(String::from("  no reported PCIe links or USB4 hosts")); }
        v
    }

    pub fn usb(&self) -> Vec<String> {
        let mut v = Vec::new();
        if let Some(x) = &self.xhci {
            let x = x.borrow();
            v.push(format!("{}xHCI {}.{:x} (USB 3)  -  {} ports, {} devices", aush_head(), x.version >> 8, x.version & 0xFF, x.ports, x.devices.len()));
            v.extend(x.describe().into_iter().map(|l| format!("  {}", l)));
        }
        for b in &self.ehci {
            let b = b.borrow();
            v.push(format!("{}EHCI (USB 2.0)  -  {} ports, {} devices", aush_head(), b.hc_ports(), b.devices.len()));
            v.extend(b.describe().into_iter().map(|l| format!("  {}", l)));
        }
        for b in &self.uhci {
            let b = b.borrow();
            v.push(format!("{}UHCI (USB 1.1)  -  {} ports, {} devices", aush_head(), b.hc_ports(), b.devices.len()));
            v.extend(b.describe().into_iter().map(|l| format!("  {}", l)));
        }
        if v.is_empty() { v.push(String::from("no USB host controller found")); }
        v
    }

    pub fn usb_count(&self) -> usize {
        self.xhci.as_ref().map(|x| x.borrow().devices.len()).unwrap_or(0) + self.ehci.iter().map(|b| b.borrow().devices.len()).sum::<usize>()
            + self.uhci.iter().map(|b| b.borrow().devices.len()).sum::<usize>()
    }

    /// Storage lines of every USB bus (for `drives`).
    pub fn usb_storage(&self) -> Vec<String> {
        let mut v: Vec<String> = Vec::new();
        let mut add = |kind: &str, lines: Vec<String>| for l in lines.iter().filter(|l| l.contains(" B = ")) { v.push(format!("usb  {}  {}", kind, l.trim())); };
        if let Some(x) = &self.xhci { add("xhci", x.borrow().describe()); }
        for b in &self.ehci { add("ehci", b.borrow().describe()); }
        for b in &self.uhci { add("uhci", b.borrow().describe()); }
        v
    }

    pub fn net(&mut self, args: &[&str]) -> Vec<String> {
        let Some(n) = self.nic.as_mut() else { return alloc::vec![String::from("no supported network adapter")] };
        match args.first().copied() {
            Some("dns") if args.len() == 1 || args.get(1) == Some(&"cache") => {
                let (list, hits, misses) = n.dns_cache();
                let mut v = alloc::vec![format!("{}DNS cache", aush_head())];
                if list.is_empty() { v.push(String::from("  empty")); }
                for (name, addrs, left) in list {
                    let a = if addrs.is_empty() { String::from("not found") } else { addrs.iter().map(nic::ip_str).collect::<Vec<_>>().join(", ") };
                    v.push(format!("  {:<28} {}  ({} s left)", name, a, left));
                }
                v.push(format!("{}  {} answer(s) from the cache, {} asked of {}; answers are kept {} s, failures 10 s", aush_dim(), hits, misses, nic::ip_str(&n.dns_server), crate::drivers::stack::DNS_TTL_S));
                return v;
            }
            Some("dns") if args.get(1) == Some(&"flush") => { n.dns_flush(); return alloc::vec![String::from("DNS cache emptied")]; }
            Some("dns") => {
                let Some(name) = args.get(1) else { return alloc::vec![String::from("usage: net dns <name>")] };
                return match n.resolve(name) {
                    Ok(d) => {
                        let mut v = alloc::vec![format!("{}{}", aush_head(), name)];
                        for a in &d.addrs { v.push(format!("  address  {}", nic::ip_str(a))); }
                        match d.cached {
                            Some(left) => v.push(format!("{}  {} record(s), from the cache ({} s left)", aush_dim(), d.addrs.len(), left)),
                            None => v.push(format!("{}  {} record(s), answered by {} in {} ms (smoltcp dns)", aush_dim(), d.addrs.len(), nic::ip_str(&n.dns_server), d.ms)),
                        }
                        v
                    }
                    Err(e) => alloc::vec![format!("{}net dns: {}", aurora_gfx::provider::style::ERR, e)],
                };
            }
            Some("udp") => {
                let (Some(host), Some(port), true) = (args.get(1), args.get(2).and_then(|p| p.parse::<u16>().ok()), args.len() > 3) else {
                    return alloc::vec![String::from("usage: net udp <host> <port> <text>")];
                };
                let text = args[3..].join(" ");
                let ip = match n.resolve(host) { Ok(d) => d.addrs[0], Err(e) => return alloc::vec![format!("{}net udp: {}", aurora_gfx::provider::style::ERR, e)] };
                let t0 = arch_ticks();
                return match n.udp_ask(ip, port, text.as_bytes(), 2000) {
                    Ok(r) => alloc::vec![
                        format!("  sent {} bytes to {}:{}", text.len(), nic::ip_str(&ip), port),
                        format!("  reply {} bytes in {} ms: {}", r.len(), (arch_ticks() - t0) * 10, trunc(&String::from_utf8_lossy(&r), 200)),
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
                return match n.tcp_exchange(ip, port, req.as_bytes(), 5000) {
                    Ok((data, hs, total)) => {
                        let text = String::from_utf8_lossy(&data);
                        let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
                        let mut v = alloc::vec![format!("{}http://{}:{}{}  ({})", aush_head(), host, port, path, nic::ip_str(&ip))];
                        v.push(format!("  {}", head.lines().next().unwrap_or("(no status line)")));
                        v.push(format!("{}  tcp: handshake {} ms, {} bytes in {} ms, {} header lines", aush_dim(), hs, data.len(), total, head.lines().count().saturating_sub(1)));
                        for l in body.lines().filter(|l| !l.trim().is_empty()).take(12) { v.push(format!("  | {}", trunc(l.trim_end(), 90))); }
                        v
                    }
                    Err(e) => alloc::vec![format!("{}net get: {}", aurora_gfx::provider::style::ERR, e)],
                };
            }
            _ => {}
        }
        if args.first() == Some(&"firewall") {
            use crate::drivers::stack::{name, parse_proto, Rule, EPHEMERAL};
            let fw = &mut n.firewall;
            let rule_text = |r: &Rule| format!("{} {} {}", if r.allow { "allow" } else { "deny " }, name(r.proto),
                r.port.map(|p| format!("port {}", p)).unwrap_or_else(|| format!("ports below {}", EPHEMERAL)));
            return match &args[1..] {
                [] | ["status"] => {
                    let mut v = alloc::vec![format!("{}Inbound firewall (IPv4)", aush_head())];
                    if fw.rules.is_empty() { v.push(String::from("  no rules: everything passes")); }
                    for (i, r) in fw.rules.iter().enumerate() { v.push(format!("  {:>2}  {}", i + 1, rule_text(r))); }
                    v.push(format!("{}  {} frame(s) passed, {} dropped; the first matching rule decides, otherwise a frame passes", aush_dim(), fw.passed, fw.dropped));
                    v
                }
                ["reset"] => { fw.rules.clear(); alloc::vec![String::from("firewall: every rule removed; everything passes")] }
                [verb @ ("allow" | "deny"), proto, rest @ ..] if rest.len() <= 1 => {
                    let Some(proto) = parse_proto(proto) else { return alloc::vec![String::from("firewall: the protocol is tcp, udp, icmp or any")] };
                    let port = match rest.first() { None => None, Some(p) => match p.parse::<u16>() { Ok(p) if p != 0 && proto != crate::drivers::stack::Proto::Icmp => Some(p), _ => return alloc::vec![String::from("firewall: the port is 1 to 65535 (not for icmp)")] } };
                    let r = Rule { allow: *verb == "allow", proto, port };
                    if !fw.add(r) { return alloc::vec![String::from("firewall: 32 rules at most")]; }
                    crate::serial::write_line(&format!("[ ok ] firewall: rule added: {}", rule_text(&r)));
                    alloc::vec![format!("firewall: {} (rule 1 of {})", rule_text(&r), fw.rules.len())]
                }
                _ => alloc::vec![String::from("usage: net firewall [status | reset | allow|deny tcp|udp|icmp|any [port]]")],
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
            format!("{}eth0  Intel e1000  link {} {} Mb/s  -  smoltcp 0.12", aush_head(), if n.nic.link_up() { "up" } else { "down" }, n.nic.speed()),
            format!("  mac      {}", nic::mac_str(&n.nic.mac)),
        ];
        if n.ip != [0; 4] {
            v.push(format!("  inet     {}/{}  DHCP from {}{}", nic::ip_str(&n.ip), n.prefix, nic::ip_str(&n.server), n.lease.map(|l| format!(", lease {} h", l / 3600)).unwrap_or_default()));
            v.push(format!("  router   {}", nic::ip_str(&n.router)));
            v.push(format!("  dns      {}", nic::ip_str(&n.dns_server)));
        } else {
            v.push(String::from("  inet     none (DHCP failed)"));
        }
        match &n.serve {
            Some(s) => v.push(format!("  http     serving /public on port {} (read-only, {} request(s))", s.port, s.hits)),
            None => v.push(String::from("  http     off  (admin: `net serve [port]`)")),
        }
        v.push(format!("  packets  {} received, {} sent", n.nic.rx_packets, n.nic.tx_packets));
        v
    }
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
    use aurora_gfx::Key;
    let shift = mods & 0x22 != 0;
    let ctrl_or_super = mods & 0x99 != 0;
    let alt = mods & 0x44 != 0;
    let super_key = mods & 0x88 != 0;
    Some(match usage {
        0x29 if shift && mods & 0x11 != 0 => Key::TaskManager,
        0x2B if alt => Key::CycleWindow(shift),
        0x3D if alt => Key::CloseWindow,
        0x3F if super_key => Key::FocusShelf,
        0x52 if super_key => Key::MaximizeWindow,
        0x2E if super_key => Key::Zoom(1),
        0x2D if super_key => Key::Zoom(-1),
        0x27 if super_key => Key::Zoom(0),
        0x28 | 0x58 => Key::Enter, 0x29 => Key::Escape, 0x2A => Key::Backspace,
        0x2B => if shift { Key::BackTab } else { Key::Tab },
        0x2C if ctrl_or_super => Key::ToggleFind,
        0x0F if super_key => Key::Lock,
        0x4A => Key::Home, 0x4D => Key::End,
        0x4F => Key::Right, 0x50 => Key::Left, 0x51 => Key::Down, 0x52 => Key::Up, 0x4B => Key::PageUp, 0x4E => Key::PageDown,
        u => { let (lo, hi) = xhci::usage_char(u)?; Key::Char(if shift { hi } else { lo }) }
    })
}

impl Hw {
    /// After S3 wake every controller has been reset by the platform:
    /// initialize them again and enumerate their buses from scratch.
    /// After wake, once user processes run again: the network driver resets its adapter,
    /// then DHCP and the HTTP server (if any) come back with the same boot-scoped MAC.
    pub fn resume_net(&mut self, log: &mut dyn FnMut(String)) {
        let Some(previous) = self.nic.as_ref() else { return };
        let port = previous.serve.as_ref().map(|s| s.port);
        let mac = previous.nic.mac;
        crate::udrv::nic_reset();
        let ticks = || crate::arch::idt::TICKS.load(core::sync::atomic::Ordering::Relaxed);
        let end = ticks() + 500;
        while !crate::udrv::nic_acked() && ticks() < end { core::hint::spin_loop(); }
        if !crate::udrv::nic_acked() { log(String::from("[fail] resume: e1000 driver did not come back")); self.nic = None; return; }
        let mut n = Net::new(nic::UserNic::new(mac));
        let ok = n.dhcp(5000);
        n.events.clear();
        log(if ok { format!("[ ok ] resume: e1000 back, DHCP lease {}", nic::ip_str(&n.ip)) } else { String::from("[warn] resume: e1000 back, no DHCP lease") });
        if let Some(p) = port { if n.start_server(p).is_ok() { log(format!("[ ok ] resume: HTTP server listening again on port {}", p)); } }
        self.nic = Some(n);
    }

    pub fn resume(&mut self, log: &mut dyn FnMut(String)) {
        let devs = self.pci.clone();
        let (mut ehci, mut uhci) = (Vec::new(), Vec::new());
        for d in &devs {
            match (d.class, d.subclass, d.prog_if) {
                (0x0C, 0x03, 0x30) if self.xhci.is_some() => {
                    d.enable();
                    match Xhci::init(d.bar(0)) {
                        Some(mut x) => {
                            x.enumerate(); log(format!("[ ok ] resume: xHCI back, {} device(s)", x.devices.len())); x.log.clear();
                            // Replace in place so mounted sticks keep their handle.
                            match &self.xhci { Some(old) => *old.borrow_mut() = x, None => self.xhci = Some(shared(x)) }
                        }
                        None => { log(String::from("[fail] resume: xHCI reset failed")); self.xhci = None; }
                    }
                }
                (0x0C, 0x03, 0x20) => {
                    d.enable();
                    if let Some(e) = Ehci::init(d.bar(0), d) {
                        let mut b = Bus::new(e, "ehci"); b.enumerate(); for l in b.log.drain(..).filter(|l| l.contains("failed")) { log(format!("[warn] resume: {}", l)); }
                        log(format!("[ ok ] resume: EHCI {} back, {} device(s)", d.slot(), b.devices.len()));
                        ehci.push(b);
                    } else { log(format!("[fail] resume: EHCI {} reset failed", d.slot())); }
                }
                (0x0C, 0x03, 0x00) => {
                    let c = d.read(0x04);
                    d.write(0x04, (c & 0xFFFF) | 0x01 | 0x04 | 0x400);
                    let leg = d.read(0xC0);
                    d.write(0xC0, (leg & 0xFFFF_0000) | 0x8F00);
                    if let Some(u) = Uhci::init((d.read(0x20) & 0xFFE0) as u16) {
                        let mut b = Bus::new(u, "uhci"); b.enumerate(); for l in b.log.drain(..).filter(|l| l.contains("failed")) { log(format!("[warn] resume: {}", l)); }
                        log(format!("[ ok ] resume: UHCI {} back, {} device(s)", d.slot(), b.devices.len()));
                        uhci.push(b);
                    } else { log(format!("[fail] resume: UHCI {} reset failed", d.slot())); }
                }
                (0x04, 0x03, _) if self.hda.is_some() => {
                    d.enable();
                    let h = self.hda.as_mut().unwrap();
                    if h.resume() { log(format!("[ ok ] resume: HD Audio back ({})", h.pin_kind)); }
                    else { log(String::from("[warn] resume: HD Audio did not come back")); }
                }
                // Bus mastering back on; the driver itself is reset by `resume_net` once the other CPUs run again.
                (0x02, 0x00, _) if d.driver == "user-mode driver" => d.enable(),
                _ => {}
            }
        }
        // Replace in place so mounted sticks keep their handle.
        for (i, b) in ehci.into_iter().enumerate() { match self.ehci.get(i) { Some(old) => *old.borrow_mut() = b, None => self.ehci.push(shared(b)) } }
        for (i, b) in uhci.into_iter().enumerate() { match self.uhci.get(i) { Some(old) => *old.borrow_mut() = b, None => self.uhci.push(shared(b)) } }
    }
}
