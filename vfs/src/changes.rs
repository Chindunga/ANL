//! What changed on any volume, for programs that watch a folder and for the folder the desktop shows.
//!
//! The system volume keeps a log of its own ([`aurafs::Change`]). What happens on the others is written down here, where
//! every write to them passes; only while somebody watches.
use super::*;
pub use aurafs::ChangeKind;
use aurafs::CHANGES_MAX;

/// One change. `cookie` is the same on the two halves of a move. What `path` says on another volume is written as the
/// one wrote it who made the change: FAT, exFAT and NTFS hold `A` and `a` for the same.
pub struct Change { pub kind: ChangeKind, pub path: String, pub cookie: u32, who: Who }

/// Who may know of it.
enum Who { /** Who may read this node. */ Node(aurafs::Inode), /** Who may use the volume. */ Volume(Access) }

#[derive(Default)]
pub(crate) struct Log { on: bool, new: Vec<Change>, lost: bool, moves: u32 }

impl Log {
    fn note(&mut self, kind: ChangeKind, path: String, cookie: u32, who: Access) {
        if !self.on { return; }
        if self.new.len() >= CHANGES_MAX { self.new.remove(0); self.lost = true; }
        self.new.push(Change { kind, path, cookie, who: Who::Volume(who) });
    }
}

impl<D: BlockDevice> Vfs<D> {
    /// Starts (or stops and forgets) writing changes down.
    pub fn track_changes(&mut self, on: bool) {
        if on == self.log.on { return; }
        self.root.track_changes(on);
        (self.log.on, self.log.lost, self.log.new) = (on, false, Vec::new());
    }
    /// The changes since the last call, and whether some are missing: there were too many, or a repair changed a volume.
    pub fn take_changes(&mut self) -> (Vec<Change>, bool) {
        let (own, lost) = self.root.take_changes();
        let mut all: Vec<Change> = own.into_iter().map(|c| Change { kind: c.kind, path: c.path, cookie: c.cookie, who: Who::Node(c.node) }).collect();
        all.append(&mut self.log.new);
        (all, core::mem::take(&mut self.log.lost) || lost)
    }
    /// Whether `c`, who watches `at`, may know of this change: a node that may be read, in a folder that can be walked.
    pub fn may_see(&mut self, c: &Cred, ch: &Change, at: &str) -> bool {
        match &ch.who {
            Who::Volume(a) => a.allows(c),
            Who::Node(n) => AuraFs::<D>::can_read(c, n) && (ch.path == at || self.root.stat(c, &aurafs::split(&ch.path).0).is_ok()),
        }
    }
    /// Something other than the calls here changed what is on the volumes.
    pub fn changed_unseen(&mut self) { self.log.lost = self.log.on; }

    /// `path` on mount `i` changed.
    pub(crate) fn note(&mut self, kind: ChangeKind, i: usize, path: &str) {
        if self.log.on { let a = self.mounts[i].access; self.log.note(kind, path.to_string(), 0, a); }
    }
    pub(crate) fn note_move(&mut self, i: usize, from: &str, to: String) {
        if !self.log.on { return; }
        let a = self.mounts[i].access;
        // (The system volume counts its moves from 1.)
        self.log.moves = self.log.moves.wrapping_add(1) | 1 << 31;
        self.log.note(ChangeKind::MovedFrom, from.to_string(), self.log.moves, a);
        self.log.note(ChangeKind::MovedTo, to, self.log.moves, a);
    }
    /// A volume came, went, or is for somebody else now.
    pub(crate) fn note_mount(&mut self, kind: ChangeKind, name: &str, who: Access) {
        if self.log.on { self.log.note(kind, format!("{}/{}", MEDIA, name), 0, who); }
    }
    /// Whether a file is there, asked only when it is to be told whether a write made it.
    pub(crate) fn wrote(&mut self, i: usize, rel: &str) -> ChangeKind {
        if self.log.on && self.mounts[i].vol.stat(rel).is_err() { ChangeKind::Create } else { ChangeKind::Modify }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const ALICE: Cred = Cred { uid: 1000, admin: false };
    const BOB: Cred = Cred { uid: 1001, admin: false };

    fn with_stick(who: Access) -> Vfs<aurafs::RamDisk> {
        let mut root = AuraFs::format(aurafs::RamDisk::new(4096), "root", 1, 1).unwrap();
        root.provision_dir("/home", 0, Sphere::System).unwrap();
        root.provision_dir("/home/alice", 1000, Sphere::Private).unwrap();
        for d in ["/etc", "/etc/aura"] { root.provision_dir(d, 0, Sphere::System).unwrap(); }
        let mut v = Vfs::new(root);
        v.track_changes(true);
        assert_eq!(v.mount(Box::new(fat::Fat::mount(MemDisk(fat::floppy_image("STICK", 7)), false).unwrap()), "usb1", false, who), "stick");
        v
    }
    /// What a person watching the folder `at` is told of what is in it.
    fn told(v: &mut Vfs<aurafs::RamDisk>, c: &Cred, at: &str) -> Vec<(ChangeKind, String)> {
        let (all, lost) = v.take_changes();
        assert!(!lost);
        all.into_iter().filter(|ch| ch.path.strip_prefix(at).is_some_and(|r| r.starts_with('/')) && v.may_see(c, ch, at)).map(|ch| (ch.kind, ch.path)).collect()
    }

    #[test]
    fn every_way_to_change_a_stick_is_told() {
        use ChangeKind::*;
        let mut v = with_stick(Access::User(1000));
        assert_eq!(told(&mut v, &ALICE, "/media"), [(Create, "/media/stick".into())]);
        v.write_file(&ALICE, "/media/stick/a.txt", b"one", false).unwrap();
        v.write_file(&ALICE, "/media/stick/a.txt", b"two", true).unwrap();
        v.make_dir(&ALICE, "/media/stick/in").unwrap();
        v.touch(&ALICE, "/media/stick/new").unwrap();
        v.touch(&ALICE, "/media/stick/new").unwrap();
        v.rename(&ALICE, "/media/stick/a.txt", "/media/stick/in").unwrap();
        v.remove(&ALICE, "/media/stick/new").unwrap();
        let w = v.begin(&ALICE, "/media/stick/long", 5).unwrap();
        v.put(&w, b"parts").unwrap();
        v.finish(&ALICE, w).unwrap();
        let (all, lost) = v.take_changes();
        assert!(!lost);
        let short: Vec<_> = all.iter().map(|c| (c.kind, c.path.strip_prefix("/media/stick/").unwrap())).collect();
        assert_eq!(short, [(Create, "a.txt"), (Modify, "a.txt"), (Create, "in"), (Create, "new"), (MovedFrom, "a.txt"), (MovedTo, "in/a.txt"), (Remove, "new"), (Create, "long")]);
        assert!(all[4].cookie == all[5].cookie && all[4].cookie != 0);
        // What fails is not told, and nothing is written down once nobody watches.
        assert!(v.write_file(&BOB, "/media/stick/a.txt", b"x", false).is_err() && v.remove(&ALICE, "/media/stick/none").is_err());
        assert!(v.take_changes().0.is_empty());
        v.track_changes(false);
        v.write_file(&ALICE, "/media/stick/b.txt", b"one", false).unwrap();
        assert!(v.take_changes().0.is_empty());
    }

    #[test]
    fn only_those_who_may_use_the_volume_are_told() {
        let mut v = with_stick(Access::User(1000));
        v.write_file(&ALICE, "/media/stick/a.txt", b"one", false).unwrap();
        v.write_file(&ALICE, "/home/alice/own.txt", b"one", false).unwrap();
        assert!(told(&mut v, &BOB, "/media/stick").is_empty());
        // It is given to all, and taken away again: the one who loses it hears of that, too.
        v.set_access(&Cred::KERNEL, "stick", Access::Everyone).unwrap();
        assert_eq!(told(&mut v, &BOB, "/media"), [(ChangeKind::Attrib, "/media/stick".into())]);
        v.set_access(&Cred::KERNEL, "stick", Access::Admin).unwrap();
        assert_eq!(told(&mut v, &BOB, "/media"), [(ChangeKind::Attrib, "/media/stick".into())]);
        assert_eq!(v.unplug("usb1"), ["stick"]);
        assert!(told(&mut v, &BOB, "/media").is_empty());
    }

    #[test]
    fn a_volume_that_goes_and_too_many_changes() {
        let mut v = with_stick(Access::Everyone);
        v.eject(&Cred::KERNEL, "stick").unwrap();
        assert_eq!(told(&mut v, &BOB, "/media"), [(ChangeKind::Create, "/media/stick".into()), (ChangeKind::Remove, "/media/stick".into())]);
        v.changed_unseen();
        assert!(v.take_changes().1 && !v.take_changes().1);
        for _ in 0..=CHANGES_MAX { v.note_mount(ChangeKind::Create, "x", Access::Everyone); }
        let (all, lost) = v.take_changes();
        assert!(lost && all.len() == CHANGES_MAX);
    }
}
