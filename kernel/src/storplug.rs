//! Storage that comes and goes while the machine runs: USB sticks, disks in bays, cards in PCI Express slots.
use super::*;

/// Device numbers of NVMe drives, in the order their driver reported them (at boot, then hot-plugged).
pub(crate) static NEXT_NVME: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

/// PCI Express hot plug of NVMe drives (see `hotplug`): brings up and mounts a drive that arrives, syncs and
/// unmounts one whose eject button was pressed before powering its slot off, drops one pulled out. True when
/// the mounts changed.
/// The kernel's own match for a hot-plugged device: the hot-plug driver whose signed identity fits it. Used to
/// check devd's choice, and alone when devd is not running or does not answer.
/// The kernel's own rule for a device in a PCIe hot-plug slot, and the check on devd's choice: NVMe drives, and
/// storage controller cards whose disks become a drive bay (AHCI SATA, LSI MegaRAID SAS).
pub(crate) fn hotplug_driver(vendor: u16, device: u16, class: u8, subclass: u8, prog_if: u8) -> Option<&'static str> {
    match (class, subclass, prog_if) {
        (0x01, 0x08, 0x02) => Some("nvme"),
        (0x01, 0x06, 0x01) => Some("ahci"),
        (0x01, 0x04, _) if vendor == 0x1000 && matches!(device, 0x0060 | 0x0078 | 0x0079) => Some("megasas"),
        _ => None,
    }
}

/// Brings up a storage controller card that arrived in `slot` with its own ring-3 driver. Its disks are a new
/// drive bay: the next `sync_bays` offers each to devd and mounts it, like a disk plugged into a running controller.
pub(crate) fn hotplug_card(s: &mut Sess, slot: &mut hotplug::Slot, drv: &'static str, id: (u16, u16, u8, u8, u8)) -> bool {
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
pub(crate) fn hotplug_card_gone(s: &mut Sess, slot: &hotplug::Slot, eject: bool) -> (usize, Vec<String>) {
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

/// Brings up the NVMe drive that arrived in `slot` with its own ring-3 driver and mounts its volumes.
pub(crate) fn hotplug_nvme(s: &mut Sess, slot: &mut hotplug::Slot, vendor: u16, device: u16) -> bool {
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
    let bytes = aurafs::BlockDevice::block_count(&n) * 4096;
    klog!("[ ok ] hotplug: {}", desc);
    let sh = vfs::Shared::new(Raw(vfs::Blocks::new(Disk::new(Dev::User(n)))));
    s.fs.disks.push((dev.clone(), alloc::boxed::Box::new(sh.clone())));
    let notes = mount_disk(&mut s.fs, sh, &dev, rtc::unix());
    arrived(s, &dev, bytes, notes.clone());
    s.host.hw.drives.push(if notes.is_empty() { desc } else { format!("{}  {}", desc, notes.join(", ")) });
    slot.disk = Some(dev);
    true
}

pub(crate) fn storage_hotplug(s: &mut Sess, slots: &mut [hotplug::Slot]) -> bool {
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

/// How many disks wait for somebody to sign in and be told of them; the oldest go first.
const NEW_MAX: usize = 8;
/// Notes a disk that was plugged in, for the person at the screen (`Desk::media`). `found`: what is on it.
fn arrived(session: &mut Sess, src: &str, bytes: u64, found: Vec<String>) {
    let new = &mut session.host.new_disks;
    if new.len() >= NEW_MAX { new.remove(0); }
    new.push(aush::newdisk::NewDisk { src: String::from(src), bytes, found });
}

/// Mounts one stick a ring-3 USB driver serves (through `ublk`, with the block cache like any other disk).
/// `news`: it was plugged in just now, and people are to know.
pub(crate) fn mount_user_stick(session: &mut Sess, d: ublk::UserBlock, epoch: u64, news: bool) {
    let (src, bytes) = (d.name.clone(), aurafs::BlockDevice::block_count(&d) * 4096);
    let sh = vfs::Shared::new(Raw(vfs::Blocks::new(Disk::new(Dev::User(d)))));
    session.fs.disks.push((src.clone(), alloc::boxed::Box::new(sh.clone())));
    let notes = mount_disk(&mut session.fs, sh, &src, epoch);
    if notes.is_empty() { klog!("[info] vfs: {} holds no readable file system", src); }
    if news { arrived(session, &src, bytes, notes); }
    session.mounts_changed();
}

/// Sticks the ring-3 USB drivers added or removed since the last call: removed ones are dropped from the file
/// system, new ones mounted. True when something changed.
pub(crate) fn sync_usb_sticks(session: &mut Sess, epoch: u64, boot: bool) -> bool {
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
            mount_user_stick(session, d, epoch, !boot);
        }
    }
    changed
}

/// Disks that arrived in or left a drive bay (SATA port, SAS target) since the last call: devd chooses for each
/// new disk (see `ubay`). True when the mounts changed.
pub(crate) fn sync_bays(session: &mut Sess, epoch: u64, devd: Option<u32>, now_ms: u64) -> bool {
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
                mount_user_stick(session, d, epoch, true);
                changed = true;
            }
        }
        let driver = session.host.hw.bays[bi].driver();
        for a in session.host.hw.bays[bi].answers(now_ms) {
            match a {
                ubay::Arrival::Mount(d, by) => {
                    klog!("[ ok ] storage: {} gets {} (chosen by {})", d.name, driver, by);
                    mount_user_stick(session, d, epoch, true);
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
pub(crate) fn mount_usb_sticks(session: &mut Sess, epoch: u64) {
    sync_usb_sticks(session, epoch, true);
}
