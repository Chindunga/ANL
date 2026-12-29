//! What the person at the screen is told when a disk or a printer is plugged in, and what they can do about it.
//!
//! It goes by what this person may see: the name of a volume that an administrator has not let others use is not given away.
use crate::*;
use aurora_gfx::provider::Act;

/// A disk that arrived while the system runs.
pub struct NewDisk {
    /// Its device name, such as `usb0`.
    pub src: String,
    pub bytes: u64,
    /// What was found on it (`mount_disk`).
    pub found: Vec<String>,
}

/// Names of volumes in one notification.
const NAMES: usize = 3;
const PLUGGED: &str = "Disk plugged in";

impl<D: BlockDevice, H: Host> Session<D, H> {
    /// The same about a printer on USB: whether it speaks IPP, vendor and product, the number for its serial number, and what
    /// it calls itself. None: it is one of those the machine knows.
    pub fn printer_news(&mut self, ipp: bool, ids: u32, tag: u16, name: &str) -> Option<(String, String, Vec<Act>)> {
        let uri = printproto::uri::PrinterUri::on_usb(ipp, (ids >> 16) as u16, ids as u16, tag).text();
        if self.printers().iter().any(|p| p.uri == uri) { return None; }
        let name = if name.trim().is_empty() { "Printer" } else { name.trim() };
        let what = if self.me.admin { "Printer plugged in. Add it in Settings to print on it" } else { "Printer plugged in. An administrator can add it" };
        Some((String::from(name), String::from(what), alloc::vec![Act::Printers]))
    }

    /// Title, text and buttons of the notification about `d` for whoever is signed in. None: it is gone again.
    pub fn disk_news(&self, d: &NewDisk) -> Option<(String, String, Vec<Act>)> {
        if !self.fs.disks.iter().any(|(n, _)| *n == d.src) { return None; }
        let c = self.cred();
        let on = |src: &str| vfs::on_disk(src, &d.src);
        let seen: Vec<_> = self.fs.visible(&c).into_iter().filter(|m| on(&m.source)).collect();
        let locked = self.fs.locked.iter().find(|(s, _)| on(s)).map(|l| &l.0);
        let size = human(d.bytes);
        let say = |title: &str, text: String| (String::from(title), text, Vec::new());
        Some(match seen.as_slice() {
            [m] => {
                let (label, ro) = (m.vol.label(), if m.read_only() { ", can only be read" } else { "" });
                let title = if label.trim().is_empty() { m.name.clone() } else { label };
                (title, format!("{PLUGGED}: {size}, {}{ro}", m.vol.fs_name()), alloc::vec![Act::Open(m.point())])
            }
            [_, _, ..] => {
                let mut names = seen.iter().take(NAMES).map(|m| m.name.as_str()).collect::<Vec<_>>().join(", ");
                if seen.len() > NAMES { names.push_str(&format!(" and {} more", seen.len() - NAMES)); }
                (String::from(PLUGGED), format!("{size}, {} volumes: {names}", seen.len()), alloc::vec![Act::Open(String::from(vfs::MEDIA))])
            }
            [] if self.fs.mounts.iter().any(|m| on(&m.source)) => say(PLUGGED, format!("{size}. Only an administrator can open it, or let you use it")),
            [] => match (locked, self.fs.spare.iter().find(|(s, _)| on(s)).map(|s| &s.0)) {
                (Some(src), _) if c.admin => say("Encrypted disk plugged in", format!("{size}. In the Terminal, `volumes unlock {src} <passphrase>` opens it")),
                (Some(_), _) => say("Encrypted disk plugged in", format!("{size}. Only an administrator can unlock it")),
                (_, Some(src)) if c.admin && d.found.is_empty() => say("Empty disk plugged in", format!("{size}. In the Terminal, `volumes encrypt {src} <passphrase>` makes it an encrypted disk")),
                (_, Some(_)) if d.found.is_empty() => say("Empty disk plugged in", size),
                _ if c.admin && !d.found.is_empty() => say(PLUGGED, format!("{size}. It cannot be read here: {}", d.found.join(", "))),
                _ => say(PLUGGED, format!("{size}. It cannot be read here")),
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::session;
    use vfs::{fat::Fat, Access, MemDisk};

    type Alice = Session<aurafs::RamDisk, crate::tests::MockHost>;
    fn disk(src: &str, found: &[&str]) -> NewDisk { NewDisk { src: String::from(src), bytes: 64 << 20, found: found.iter().map(|f| String::from(*f)).collect() } }
    fn plug(s: &mut Alice, src: &str, label: &str, serial: u32) -> String {
        let image = vfs::fat::floppy_image(label, serial);
        s.fs.mount(alloc::boxed::Box::new(Fat::mount(MemDisk(image), false).unwrap()), src, false, Access::Admin)
    }
    fn there(s: &mut Alice, src: &str) { s.fs.disks.push((String::from(src), alloc::boxed::Box::new(MemDisk(alloc::vec![0; 4096])))); }

    #[test]
    fn a_printer_on_usb_is_told_of_unless_it_is_known() {
        let mut s = session("admin");
        let (title, text, acts) = s.printer_news(false, 0x04f9_0042, 0x1a2b, " Laser 9 ").unwrap();
        assert!(title == "Laser 9" && text.contains("Settings") && acts == [Act::Printers], "{title}: {text}");
        assert_eq!(s.printer_news(false, 0x04f9_0042, 1, "").unwrap().0, "Printer");
        s.exec("print add laser usb://04f9-0042-1a2b");
        // Known by its address: another of the same kind, or the same one by IPP, is a new one.
        assert!(s.printer_news(false, 0x04f9_0042, 0x1a2b, "Laser 9").is_none());
        assert!(s.printer_news(false, 0x04f9_0042, 0x1a2c, "Laser 9").is_some() && s.printer_news(true, 0x04f9_0042, 0x1a2b, "Laser 9").is_some());
        // Only an administrator is sent to Settings.
        assert!(session("alice").printer_news(true, 1, 1, "X").unwrap().1.contains("An administrator can add it"));
    }

    #[test]
    fn a_disk_is_told_of_as_far_as_the_person_may_see_it() {
        let mut s = session("alice");
        let d = disk("usb0", &["usb0 FAT12 -> /media/travel"]);
        assert!(s.disk_news(&d).is_none(), "it was gone before anybody signed in");
        there(&mut s, "usb0");
        plug(&mut s, "usb0", "TRAVEL", 0xCAFE_0001);
        // Neither its name nor a button that would open nothing.
        let (title, text, acts) = s.disk_news(&d).unwrap();
        assert!(title == PLUGGED && text.contains("Only an administrator") && acts.is_empty() && !text.to_lowercase().contains("travel"), "{title}: {text}");
        s.fs.mounts[0].access = Access::Everyone;
        let (title, text, acts) = s.disk_news(&d).unwrap();
        assert_eq!((title.as_str(), text.as_str(), acts), ("TRAVEL", "Disk plugged in: 64.0 MiB, FAT12", alloc::vec![Act::Open(String::from("/media/travel"))]));
        // Another disk's volumes are not this one's, also if the names begin alike.
        there(&mut s, "usb01");
        assert!(s.disk_news(&disk("usb01", &[])).unwrap().1.contains("cannot be read"));
    }

    #[test]
    fn several_volumes_share_one_notification() {
        let mut s = session("admin");
        there(&mut s, "sata2");
        for (k, l) in ["ONE", "TWO", "THREE", "FOUR"].iter().enumerate() { plug(&mut s, &format!("sata2p{}", k + 1), l, k as u32 + 1); }
        let (title, text, acts) = s.disk_news(&disk("sata2", &["x"])).unwrap();
        assert_eq!((title.as_str(), text.as_str()), (PLUGGED, "64.0 MiB, 4 volumes: one, two, three and 1 more"));
        assert_eq!(acts, alloc::vec![Act::Open(String::from("/media"))]);
    }

    #[test]
    fn what_cannot_be_read_is_said_too() {
        let mut s = session("admin");
        there(&mut s, "usb0");
        let d = disk("usb0", &["usb0p1 LUKS (not readable)"]);
        assert_eq!(s.disk_news(&d).unwrap().1, "64.0 MiB. It cannot be read here: usb0p1 LUKS (not readable)");
        s.exec("become alice 1111");
        assert_eq!(s.disk_news(&d).unwrap().1, "64.0 MiB. It cannot be read here");
    }
}
