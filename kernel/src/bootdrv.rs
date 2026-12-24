//! Starting drivers at boot: those built into the kernel image, then the packages of the driver store.
use super::*;

/// Signed ring-3 drivers built into the kernel image: they serve the disk the driver store and /bin live on, so
/// they cannot come from there. Never installed into /bin; only the kernel starts them, for their device.
pub(crate) static BOOT_DRIVERS: [(&str, &[u8], (u8, u8), &str); 12] = [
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
pub(crate) const HOSTILE_PENDING: &str = "test: hostile driver";

/// Test images only: starts `baddrv` for QEMU's edu test device (1234:11e8) if there is one (roadmap §7.2 and
/// §9.1; the `hostile-driver` suite). Production images never start it.
pub(crate) fn start_hostile(drivers: &mut udrv::Drivers, pci: &mut [drivers::pci::Dev], log: &mut dyn FnMut(String)) {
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

/// Starts the built-in ring-3 drivers for the legacy character devices that answer: the printer port and the
/// second serial port (the first is the kernel's log).
pub(crate) fn start_legacy(drivers: &mut udrv::Drivers, log: &mut dyn FnMut(String)) {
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
pub(crate) fn start_ps2(drivers: &mut udrv::Drivers, log: &mut dyn FnMut(String)) {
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
pub(crate) fn start_usb(drivers: &mut udrv::Drivers, hw: &mut hw::Hw, log: &mut dyn FnMut(String)) {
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
pub(crate) fn start_bmc(drivers: &mut udrv::Drivers, hw: &mut hw::Hw, log: &mut dyn FnMut(String)) {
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
pub(crate) fn start_sound(drivers: &mut udrv::Drivers, hw: &mut hw::Hw, log: &mut dyn FnMut(String)) {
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
pub(crate) fn start_storage(drivers: &mut udrv::Drivers, pci: &mut [drivers::pci::Dev], log: &mut dyn FnMut(String)) -> Vec<ublk::UserBlock> {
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

pub(crate) fn read_native_probe() -> Option<Vec<u8>> {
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

pub(crate) fn driver_files(fs: &mut vfs::Vfs<Disk>, dir: &str) -> Vec<aurafs::Listing> {
    fs.list(&Cred::KERNEL, dir).unwrap_or_default().into_iter()
        .filter(|f| f.kind == aurafs::NodeKind::File && f.size <= aurora_drvpack::MAX_PACKAGE
            && aurora_drvpack::package_name(&f.name).is_some()).collect()
}

pub(crate) fn checked_package<'a>(name: &'a str, image: &'a [u8]) -> Option<aurora_drvpack::Manifest<'a>> {
    if image.len() as u64 > aurora_drvpack::MAX_PACKAGE { return None; }
    let body = verified(name, image).ok()?;
    let p = aurora_drvpack::parse(name, body);
    if p.is_none() { klog!("[deny] drivers: {} has an invalid package manifest or payload", name); }
    p
}

/// Stage trusted packages first, then select only from the local store.
pub(crate) fn start_drivers(s: &mut Sess, shadow: bool) {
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
