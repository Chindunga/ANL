//! What changed on any volume, for programs that watch a folder and for the folder the desktop shows.
//!
//! The system volume keeps a log of its own ([`aurafs::Change`]). What happens on the others is written down here, where
//! every write to them passes; only while somebody watches.
use super::*;
pub use aurafs::ChangeKind;
use aurafs::CHANGES_MAX;

/// One change. `cookie` is the same on the two halves of a move. What `path` says on another volume is written as the
/// one wrote it who made the change: FAT, exFAT and NTFS hold `A` and `a` for the same.
pub struct Change { pub kind: ChangeKind, pub path: String, pub cookie: u32, pub label: u8, who: Who }

/// Who may know of it.
enum Who { /** Non-admin readers of the original path; None is everyone. */ Readers(Option<Vec<u32>>), /** Who may use the volume. */ Volume(Access) }

#[derive(Default)]
pub(crate) struct Log { on: bool, new: Vec<Change>, lost: bool, moves: u32 }

impl Log {
    fn note(&mut self, kind: ChangeKind, path: String, cookie: u32, who: Access, label: u8) {
        if !self.on { return; }
        if self.new.len() >= CHANGES_MAX { self.new.remove(0); self.lost = true; }
        self.new.push(Change { kind, path, cookie, label, who: Who::Volume(who) });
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
        let mut all: Vec<Change> = own.into_iter().map(|c| Change { kind: c.kind, path: c.path, cookie: c.cookie, label: c.label, who: Who::Readers(c.readers) }).collect();
        all.append(&mut self.log.new);
        (all, core::mem::take(&mut self.log.lost) || lost)
    }
    /// Effective MAC for current watch decisions. Foreign mounts have no
    /// VFS xattrs; their namespace still inherits labels from the physical
    /// root and /media directory.
    pub fn watch_label_at(&mut self, path: &str) -> u8 {
        let p = normalize("/", path);
        match self.at(&p) {
            At::Root => self.root.watch_label_at(&p),
            At::Media | At::Vol(_, _) => self.root.watch_label_at(MEDIA),
        }
    }

    /// Current DAC, including the leaf if it still exists. For a vanished
    /// name, allow an explicit removal notice only when its nearest surviving
    /// ancestor is readable. A missing mount or moved directory can take a
    /// whole watched subtree with it. Never walk past an unreadable replacement.
    pub fn watch_readable(&mut self, c: &Cred, path: &str, allow_missing: bool) -> bool {
        if self.stat(c, path).is_ok() { return true; }
        if !allow_missing || !matches!(self.stat(&Cred::KERNEL, path), Err(FsError::NotFound)) { return false; }
        let path = normalize("/", path);
        let mut at = path.as_str();
        while at != "/" {
            let Some((parent, _)) = at.rsplit_once('/') else { return false };
            at = if parent.is_empty() { "/" } else { parent };
            match self.stat(&Cred::KERNEL, at) {
                Ok(st) => return st.kind == NodeKind::Dir && self.stat(c, at).is_ok(),
                Err(FsError::NotFound) => continue,
                Err(_) => return false,
            }
        }
        false
    }

    /// Both the committed event snapshot and the current DAC must permit it.
    pub fn may_see(&mut self, c: &Cred, ch: &Change, _at: &str) -> bool {
        let snapshot = match &ch.who {
            Who::Volume(a) => a.allows(c),
            Who::Readers(readers) => c.admin || readers.as_ref().is_none_or(|uids| uids.contains(&c.uid)),
        };
        snapshot && self.watch_readable(c, &ch.path, matches!(ch.kind, ChangeKind::Remove | ChangeKind::MovedFrom))
    }

    /// MAC at mutation and delivery are independent; require both.
    pub fn may_see_mac(&mut self, c: &Cred, ch: &Change, at: &str, clearance: u8) -> bool {
        ch.label <= clearance && self.watch_label_at(&ch.path) <= clearance && self.may_see(c, ch, at)
    }
    /// Something other than the calls here changed what is on the volumes.
    pub fn changed_unseen(&mut self) { self.log.lost = self.log.on; }

    /// `path` on mount `i` changed.
    pub(crate) fn note(&mut self, kind: ChangeKind, i: usize, path: &str) {
        if self.log.on {
            let a = self.mounts[i].access;
            let label = self.root.watch_label_at(MEDIA);
            self.log.note(kind, path.to_string(), 0, a, label);
        }
    }
    pub(crate) fn note_move(&mut self, i: usize, from: &str, to: String) {
        if !self.log.on { return; }
        let a = self.mounts[i].access;
        let label = self.root.watch_label_at(MEDIA);
        // (The system volume counts its moves from 1.)
        self.log.moves = self.log.moves.wrapping_add(1) | 1 << 31;
        self.log.note(ChangeKind::MovedFrom, from.to_string(), self.log.moves, a, label);
        self.log.note(ChangeKind::MovedTo, to, self.log.moves, a, label);
    }
    /// A volume came, went, or is for somebody else now.
    pub(crate) fn note_mount(&mut self, kind: ChangeKind, name: &str, who: Access) {
        if self.log.on {
            let label = self.root.watch_label_at(MEDIA);
            self.log.note(kind, format!("{}/{}", MEDIA, name), 0, who, label);
        }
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
        // It is given to all, but once taken away the former reader
        // receives no queued event under the old access rule.
        v.set_access(&Cred::KERNEL, "stick", Access::Everyone).unwrap();
        assert_eq!(told(&mut v, &BOB, "/media"), [(ChangeKind::Attrib, "/media/stick".into())]);
        v.set_access(&Cred::KERNEL, "stick", Access::Admin).unwrap();
        assert!(told(&mut v, &BOB, "/media").is_empty());
        assert_eq!(v.unplug("usb1"), ["stick"]);
        assert!(told(&mut v, &BOB, "/media").is_empty());
    }

    #[test]
    fn historical_and_current_mac_labels_both_filter_events() {
        let mut v = with_stick(Access::Everyone);
        let k = &Cred::KERNEL;
        v.root.provision_dir("/public", 0, Sphere::Public).unwrap();
        v.root.provision_dir("/public/inside", 0, Sphere::Public).unwrap();
        v.root.provision_file("/public/inside/a", 0, Sphere::Public, NodeKind::File, b"secret").unwrap();
        v.xattr_set(k, "/public/inside", aurafs::LABEL, Some(b"secret")).unwrap();
        v.take_changes();

        v.remove(k, "/public/inside/a").unwrap();
        v.xattr_set(k, "/public/inside", aurafs::LABEL, None).unwrap();
        let (changes, _) = v.take_changes();
        let removal = changes.iter().find(|c| c.kind == ChangeKind::Remove).unwrap();
        assert_eq!(removal.label, 3);
        assert!(!v.may_see_mac(&BOB, removal, "/public", 0));
        assert!(v.may_see_mac(k, removal, "/public", 3));

        v.write_file(k, "/public/plain", b"x", false).unwrap();
        v.xattr_set(k, "/public/plain", aurafs::LABEL, Some(b"internal")).unwrap();
        let (changes, _) = v.take_changes();
        let created = changes.iter().find(|c| c.kind == ChangeKind::Create).unwrap();
        assert_eq!(created.label, 0);
        assert!(!v.may_see_mac(&BOB, created, "/public", 0)); // current label
        v.xattr_set(k, "/public/plain", aurafs::LABEL, None).unwrap();
        let raising = changes.iter().find(|c| c.kind == ChangeKind::Attrib).unwrap();
        assert_eq!(raising.label, 1);
        assert!(!v.may_see_mac(&BOB, raising, "/public", 0)); // snapshot label

        v.take_changes();
        v.xattr_set(k, "/public/plain", aurafs::LABEL, Some(b"confidential")).unwrap();
        v.remove(k, "/public/plain").unwrap();
        let (changes, _) = v.take_changes();
        let removal = changes.iter().find(|c| c.kind == ChangeKind::Remove).unwrap();
        assert_eq!(removal.label, 2); // leaf's attrs have already been freed
        assert!(!v.may_see_mac(&BOB, removal, "/public", 0));
    }

    #[test]
    fn native_events_respect_historical_ancestor_dac_and_acl_traversal() {
        let mut v = with_stick(Access::Everyone);
        let k = &Cred::KERNEL;
        v.root.provision_dir("/public", 0, Sphere::Public).unwrap();
        v.root.provision_dir("/public/hidden", 1000, Sphere::Private).unwrap();
        v.root.provision_file("/public/hidden/plain", 1000, Sphere::Public, NodeKind::File, b"private walk").unwrap();
        v.root.provision_file("/public/hidden/shared", 1000, Sphere::Public, NodeKind::File, b"shared").unwrap();
        v.root.set_acl(k, "/public/hidden/shared", BOB.uid, aurafs::ACL_READ).unwrap();
        v.take_changes();
        assert!(v.stat(&BOB, "/public/hidden/plain").is_err());
        assert!(v.stat(&BOB, "/public/hidden/shared").is_ok());

        v.write_file(k, "/public/hidden/plain", b"private edit", false).unwrap();
        v.write_file(k, "/public/hidden/shared", b"shared edit", false).unwrap();
        v.root.set_sphere(k, "/public/hidden", Sphere::Public).unwrap();
        assert!(v.stat(&BOB, "/public/hidden/plain").is_ok());
        let (changes, _) = v.take_changes();
        let plain = changes.iter().find(|c| c.path == "/public/hidden/plain").unwrap();
        let shared = changes.iter().find(|c| c.path == "/public/hidden/shared").unwrap();
        assert!(!v.may_see_mac(&BOB, plain, "/public", 0)); // not walkable when changed
        assert!(v.may_see_mac(&ALICE, plain, "/public", 0));
        assert!(v.may_see_mac(&BOB, shared, "/public", 0)); // explicit traversal grant
    }

    #[test]
    fn foreign_events_inherit_media_label_and_current_access() {
        let mut v = with_stick(Access::Everyone);
        let k = &Cred::KERNEL;
        v.root.xattr_set(k, MEDIA, aurafs::LABEL, Some(b"secret")).unwrap();
        v.take_changes();
        v.write_file(k, "/media/stick/a", b"secret", false).unwrap();
        v.root.xattr_set(k, MEDIA, aurafs::LABEL, None).unwrap();
        let (changes, _) = v.take_changes();
        let a = changes.iter().find(|c| c.path == "/media/stick/a").unwrap();
        assert_eq!(a.label, 3);
        assert!(!v.may_see_mac(&BOB, a, "/media", 0));
        assert!(v.may_see_mac(&BOB, a, "/media", 3));
        v.set_access(k, "stick", Access::Admin).unwrap();
        assert!(!v.may_see_mac(&BOB, a, "/media", 3));
    }

    #[test]
    fn vanished_subtrees_allow_removal_notices_but_not_unreadable_replacements() {
        let mut v = with_stick(Access::Everyone);
        let k = &Cred::KERNEL;
        let leaf = "/media/stick/inner/file";
        v.make_dir(k, "/media/stick/inner").unwrap();
        v.write_file(k, leaf, b"old", false).unwrap();
        v.take_changes();
        assert!(v.watch_readable(&BOB, leaf, false));
        v.eject(k, "stick").unwrap();
        let (changes, _) = v.take_changes();
        let gone = changes.iter().find(|c| c.path == "/media/stick" && c.kind == ChangeKind::Remove).unwrap();
        assert!(!v.watch_readable(&BOB, leaf, false));
        assert!(v.watch_readable(&BOB, leaf, true)); // /media survives
        assert!(v.may_see_mac(&BOB, gone, leaf, 0));

        v.root.provision_dir("/media/stick", ALICE.uid, Sphere::Private).unwrap();
        assert!(!v.watch_readable(&BOB, leaf, true)); // closest ancestor is private
        assert!(!v.may_see_mac(&BOB, gone, leaf, 0));
        v.root.remove(k, "/media/stick").unwrap();
        v.root.provision_file("/media/stick", ALICE.uid, Sphere::Public, NodeKind::File, b"not a dir").unwrap();
        assert!(!v.watch_readable(&BOB, leaf, true)); // NotDir is not missing
        assert!(v.watch_readable(&BOB, "/", true));
    }

    #[test]
    fn a_volume_that_goes_and_too_many_changes() {
        let mut v = with_stick(Access::Everyone);
        v.eject(&Cred::KERNEL, "stick").unwrap();
        assert_eq!(told(&mut v, &BOB, "/media"), [(ChangeKind::Remove, "/media/stick".into())]);
        v.changed_unseen();
        assert!(v.take_changes().1 && !v.take_changes().1);
        for _ in 0..=CHANGES_MAX { v.note_mount(ChangeKind::Create, "x", Access::Everyone); }
        let (all, lost) = v.take_changes();
        assert!(lost && all.len() == CHANGES_MAX);
    }
}
