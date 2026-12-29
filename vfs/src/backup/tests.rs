use crate::backup::{self, Store, PIECE};
use crate::{fat::Fat, FsError, MemDisk, Shared, Volume};
use alloc::{format, string::String, vec, vec::Vec};

fn backup_source() -> aurafs::AuraFs<aurafs::RamDisk> {
    use aurafs::{AuraFs, NodeKind, RamDisk, Sphere};
    let mut fs = AuraFs::format(RamDisk::new(4096), "src", 1, 9).unwrap();
    fs.provision_dir("/home", 0, Sphere::System).unwrap();
    fs.provision_dir("/home/alice", 1000, Sphere::Private).unwrap();
    fs.provision_dir("/public", 0, Sphere::Public).unwrap();
    fs.provision_dir("/tmp", 0, Sphere::Public).unwrap();
    fs.unlock(1000, [5; 32]);
    fs.encrypt_owned(1000).unwrap();
    let alice = aurafs::Cred { uid: 1000, admin: false };
    fs.write_file(&alice, "/home/alice/diary.txt", b"day one", false).unwrap();
    fs.write_file(&alice, "/home/alice/photo.raw", &vec![7u8; 9000], false).unwrap();
    fs.write_file(&aurafs::Cred::KERNEL, "/public/readme.txt", b"public notes", false).unwrap();
    fs.write_file(&aurafs::Cred::KERNEL, "/tmp/scratch", b"not backed up", false).unwrap();
    let _ = NodeKind::File;
    fs
}

#[test]
fn backups_are_incremental_encrypted_and_restorable() {
    use aurafs::{Cred, NodeKind};
    let cost = aurora_crypto::kdf::Cost { m_kib: 8, t: 1, p: 1 };
    let alice = Cred { uid: 1000, admin: false };
    let mut src = backup_source();
    let mut dst = Fat::mount(MemDisk(crate::fat::floppy_image("BACKUP", 1)), false).unwrap();
    let (store, _) = backup::create(&mut dst, "aurora-test", b"correct horse", cost).unwrap();
    let skip = ["/tmp"];
    let r1 = store.backup(&mut src, &mut dst, 1_000_000, &skip).unwrap();
    assert_eq!((r1.files, r1.new_objects, r1.reused), (3, 3, 0), "{:?}", r1);
    // Nothing changed: nothing is read or written again.
    let r2 = store.backup(&mut src, &mut dst, 1_000_100, &skip).unwrap();
    assert_eq!((r2.files, r2.new_objects, r2.reused), (3, 0, 3), "{:?}", r2);
    // A change and a copy: one new object; the copy shares the photo's.
    src.set_clock(5);
    src.write_file(&alice, "/home/alice/diary.txt", b"day two", false).unwrap();
    src.write_file(&alice, "/home/alice/copy.raw", &vec![7u8; 9000], false).unwrap();
    let r3 = store.backup(&mut src, &mut dst, 1_000_200, &skip).unwrap();
    assert_eq!((r3.files, r3.new_objects), (4, 1), "{:?}", r3);
    // Alice signs out and changes nothing more: her files cannot be read, their last versions stay.
    src.set_clock(6);
    src.write_file(&alice, "/home/alice/diary.txt", b"day three", false).unwrap();
    src.lock(1000);
    let r4 = store.backup(&mut src, &mut dst, 1_000_300, &skip).unwrap();
    assert_eq!((r4.locked_kept, r4.files), (1, 4), "{:?}", r4);
    // Nothing in the store is readable without the key; /tmp was skipped.
    let raw = dst.into_device().0;
    for needle in [&b"day one"[..], b"day two", b"public notes", b"diary.txt", b"not backed up"] {
        assert!(!raw.windows(needle.len()).any(|w| w == needle), "{:?} in the clear", core::str::from_utf8(needle));
    }
    let mut dst = Fat::mount(MemDisk(raw), false).unwrap();
    // Another machine opens the store with the passphrase alone.
    assert!(matches!(backup::open(&mut dst, "aurora-test", b"wrong horse"), Err(FsError::Denied)));
    let (store, _) = backup::open(&mut dst, "aurora-test", b"correct horse").unwrap();
    assert_eq!(backup::stores(&mut dst), vec![String::from("aurora-test")]);
    let times = store.snapshots(&mut dst).unwrap();
    assert_eq!(times, vec![1_000_000, 1_000_100, 1_000_200, 1_000_300]);
    let first = store.load(&mut dst, times[0]).unwrap();
    let diary = first.iter().find(|i| i.path == "/home/alice/diary.txt").unwrap();
    assert_eq!(store.read(&mut dst, diary).unwrap(), b"day one");
    assert!(first.iter().all(|i| !i.path.starts_with("/tmp")));
    // Restore Alice's folder as it was in the first snapshot; Bob may not; nothing is overwritten.
    src.unlock(1000, [5; 32]);
    let bob = Cred { uid: 1001, admin: false };
    assert_eq!(store.restore(&mut dst, &first, "/home/alice", &mut src, "/home/alice/restored", &bob), Err(FsError::Denied));
    assert_eq!(store.restore(&mut dst, &first, "/home/alice", &mut src, "/home/alice", &alice), Err(FsError::Exists));
    // Existing readable name in a system directory is Exists, but neither an
    // inaccessible existing destination nor a new sibling is authorized.
    src.provision_dir("/home/bob", bob.uid, aurafs::Sphere::Private).unwrap();
    assert_eq!(store.restore(&mut dst, &first, "/home/alice", &mut src, "/home/bob", &alice), Err(FsError::Denied));
    assert_eq!(store.restore(&mut dst, &first, "/home/alice", &mut src, "/home/new-alice", &alice), Err(FsError::Denied));
    assert!(matches!(src.stat(&Cred::KERNEL, "/home/new-alice"), Err(FsError::NotFound)));
    assert_eq!(store.restore(&mut dst, &first, "/home/alice", &mut src, "/home/alice/restored", &alice).unwrap(), 2);
    assert_eq!(src.read_file(&alice, "/home/alice/restored/diary.txt").unwrap(), b"day one");
    let st = src.stat(&Cred::KERNEL, "/home/alice/restored/photo.raw").unwrap();
    assert_eq!((st.owner, st.kind), (1000, NodeKind::File), "restored as Alice's");
    assert!(!src.device().data.windows(4096).any(|w| w.iter().all(|&b| b == 7)), "restored encrypted, not in the clear");
    // Thinning a month later keeps one per day, and drops the objects only old snapshots named.
    let (gone, dropped) = store.thin(&mut dst, 1_000_300 + 40 * 86_400).unwrap();
    assert_eq!((gone, dropped), (3, 1), "the first diary version goes with the old snapshots");
    assert_eq!(store.snapshots(&mut dst).unwrap(), vec![1_000_300]);
    assert_eq!(store.verify(&mut dst).unwrap(), Vec::<String>::new());
    let keep = Store::keep(&[0, 10 * 86_400, 10 * 86_400 + 5, 50 * 86_400 - 10, 50 * 86_400 - 5], 50 * 86_400);
    assert_eq!(keep.into_iter().collect::<Vec<_>>(), vec![0, 10 * 86_400 + 5, 50 * 86_400 - 10, 50 * 86_400 - 5]);
    // A damaged object is found.
    let last = store.load(&mut dst, 1_000_300).unwrap();
    let photo = last.iter().find(|i| i.path == "/home/alice/photo.raw").unwrap().clone();
    let h = aurora_crypto::hex(&photo.id);
    let at = format!("{}/objects/{}/{}", store.folder, &h[..2], h);
    let mut blob = dst.read(&at).unwrap();
    blob[30] ^= 1;
    dst.write(&at, &blob, false).unwrap();
    let p = store.verify(&mut dst).unwrap();
    // The photo and its copy share the object: the first of them is named.
    assert!(p.iter().any(|l| (l.contains("photo.raw") || l.contains("copy.raw")) && l.contains("damaged")), "{:?}", p);
}

#[test]
fn backups_read_again_files_changed_within_the_clock_step() {
    let cost = aurora_crypto::kdf::Cost { m_kib: 8, t: 1, p: 1 };
    let mut src = backup_source();
    let mut dst = Fat::mount(MemDisk(crate::fat::floppy_image("BACKUP", 2)), false).unwrap();
    let (store, _) = backup::create(&mut dst, "same-minute", b"correct horse", cost).unwrap();
    // The file system's clock moves once a minute: the rewrite keeps the size and the time.
    src.set_clock(2_000_000);
    src.write_file(&aurafs::Cred::KERNEL, "/public/readme.txt", b"version one", false).unwrap();
    store.backup(&mut src, &mut dst, 2_000_010, &[]).unwrap();
    src.write_file(&aurafs::Cred::KERNEL, "/public/readme.txt", b"version two", false).unwrap();
    let r = store.backup(&mut src, &mut dst, 2_000_040, &[]).unwrap();
    assert_eq!(r.new_objects, 1, "{:?}", r);
    let t = store.snapshots(&mut dst).unwrap();
    let items = store.load(&mut dst, t[1]).unwrap();
    let it = items.iter().find(|i| i.path == "/public/readme.txt").unwrap();
    assert_eq!(store.read(&mut dst, it).unwrap(), b"version two");
}

#[test]
fn backups_keep_long_files_in_pieces() {
    
    use aurafs::{AuraFs, Cred, NodeKind, RamDisk, Sphere};
    let cost = aurora_crypto::kdf::Cost { m_kib: 8, t: 1, p: 1 };
    let alice = Cred { uid: 1000, admin: false };
    let mut src = backup_source();
    let film: Vec<u8> = (0..(2 * PIECE + 77_777) as u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 24) as u8).collect();
    src.write_file(&alice, "/home/alice/film", &film, false).unwrap();
    let mut disk = crate::aura::encrypt(Shared::new(MemDisk(vec![0u8; 32 << 20])), b"long passphrase", cost, "BACKUP", 5).unwrap();
    let dst = &mut *disk;
    let (store, _) = backup::create(dst, "long", b"correct horse", cost).unwrap();
    // Three small files, three pieces and their list.
    let r = store.backup(&mut src, dst, 1_000_000, &["/tmp"]).unwrap();
    assert_eq!((r.files, r.new_objects, r.new_bytes), (4, 7, 7 + 9000 + 12 + film.len() as u64 + 96), "{r:?}");
    // One byte in the middle: that piece and the list. Its copy, and the film under another name, take nothing.
    let mut cut = film.clone();
    cut[PIECE + 5] ^= 1;
    src.set_clock(5);
    src.write_file(&alice, "/home/alice/film", &cut, false).unwrap();
    src.write_file(&alice, "/home/alice/copy", &cut, false).unwrap();
    src.write_file(&alice, "/home/alice/first", &film, false).unwrap();
    let r = store.backup(&mut src, dst, 1_000_200, &["/tmp"]).unwrap();
    assert_eq!((r.files, r.new_objects, r.new_bytes, r.reused), (6, 2, PIECE as u64 + 96, 5), "{r:?}");
    let times = store.snapshots(dst).unwrap();
    let old = store.load(dst, times[0]).unwrap();
    let of = |s: &[backup::Item], p: &str| s.iter().find(|i| i.path == p).unwrap().clone();
    let was = of(&old, "/home/alice/film");
    assert!(was.long && was.size == film.len() as u64 && !of(&old, "/home/alice/photo.raw").long);
    assert_eq!(store.read(dst, &was).unwrap(), film);
    // Nobody but her gets it back, and it comes back whole, sealed again, whatever is kept of files elsewhere.
    assert_eq!(store.restore(dst, &old, "/home/alice/film", &mut src, "/home/alice/back", &alice).unwrap(), 1);
    assert_eq!(src.read_file(&alice, "/home/alice/back").unwrap(), film);
    let st = src.stat(&Cred::KERNEL, "/home/alice/back").unwrap();
    assert_eq!((st.owner, st.sphere, st.kind, src.being_written(), src.held()), (1000, Sphere::Private, NodeKind::File, 0, (0, 0)));
    // A volume that cannot take a file in parts has it grow.
    let mut whole = AuraFs::format_shared(RamDisk::new(4096), "old", 1, 4, aurafs::Compression::None).unwrap();
    whole.make_dir(&Cred::KERNEL, "/x").unwrap();
    assert_eq!(store.restore(dst, &old, "/home/alice/film", &mut whole, "/x/film", &Cred::KERNEL).unwrap(), 1);
    assert_eq!(whole.read_file(&Cred::KERNEL, "/x/film").unwrap(), film);
    // A new disk, on which nobody has a key yet: hers all the same, and private.
    let mut new = AuraFs::format_with_compression(RamDisk::new(8192), "new", 1, 5, aurafs::Compression::None).unwrap();
    new.make_dir(&Cred::KERNEL, "/x").unwrap();
    store.put_back(dst, &was, &mut new, "/x/film").unwrap();
    assert_eq!(new.read_file(&Cred::KERNEL, "/x/film").unwrap(), film);
    let st = new.stat(&Cred::KERNEL, "/x/film").unwrap();
    assert_eq!((st.owner, st.sphere, new.being_written()), (1000, Sphere::Private, 0));
    // Thinned to the newest: the piece and the list of the old one stay, its film has another name.
    assert_eq!(store.thin(dst, 1_000_200 + 40 * 86_400).unwrap(), (1, 0));
    for p in ["first", "back"] { src.remove(&alice, &format!("/home/alice/{p}")).unwrap(); }
    src.set_clock(1_000_300);
    store.backup(&mut src, dst, 1_000_400, &["/tmp"]).unwrap();
    assert_eq!(store.thin(dst, 1_000_400 + 40 * 86_400).unwrap(), (1, 2));
    assert_eq!(store.verify(dst).unwrap(), Vec::<String>::new());
    // A piece that is gone, and one that is damaged, are found; the file does not come back, nor a part of it.
    let last = store.load(dst, 1_000_400).unwrap();
    let ids = store.pieces(dst, &of(&last, "/home/alice/film").id).unwrap();
    assert_eq!(ids.len(), 3);
    let at = store.object_path(&ids[1]);
    let mut blob = dst.read(&at).unwrap();
    blob[300] ^= 1;
    dst.write(&at, &blob, false).unwrap();
    let p = store.verify(dst).unwrap();
    assert!(p.len() == 1 && p[0].contains("damaged"), "{p:?}");
    assert_eq!(store.restore(dst, &last, "/home/alice/film", &mut src, "/home/alice/again", &alice), Err(FsError::Corrupt));
    assert!(src.stat(&alice, "/home/alice/again").is_err() && src.being_written() == 0);
    dst.remove(&at).unwrap();
    let p = store.verify(dst).unwrap();
    assert!(p.len() == 1 && p[0].contains("missing"), "{p:?}");
}

#[test]
fn backup_and_restore_handles_belong_to_their_original_mounts() {
    use aurafs::{AuraFs, Compression, Cred, RamDisk};
    use backup::steps::{Making, Restoring};
    let k = &Cred::KERNEL;
    let mut a = AuraFs::format_with_compression(RamDisk::new(2048), "a", 1, 1, Compression::None).unwrap();
    let mut b = AuraFs::format_with_compression(RamDisk::new(2048), "b", 1, 2, Compression::None).unwrap();
    let data = vec![7; PIECE + 17];
    a.write_file(k, "/data", &data, false).unwrap();
    b.write_file(k, "/data", &vec![9; data.len()], false).unwrap();
    let mut vol = Fat::mount(MemDisk(crate::fat::floppy_image("BACKUP", 6)), false).unwrap();
    let cost = aurora_crypto::kdf::Cost { m_kib: 8, t: 1, p: 1 };
    let (store, _) = backup::create(&mut vol, "mounts", b"correct horse", cost).unwrap();

    // Both volumes have the same allocation history, including the first
    // native hold number. Do not read or release B's hold through A's job.
    let mut ma = Making::begin(&store, &mut a, &mut vol, 1_000_000, &[]).unwrap();
    let mut mb = Making::begin(&store, &mut b, &mut vol, 1_000_100, &[]).unwrap();
    for _ in 0..2 {
        assert_eq!(ma.step(&store, &mut a, &mut vol), Ok(false));
        assert_eq!(mb.step(&store, &mut b, &mut vol), Ok(false));
    }
    assert_eq!((a.held().0, b.held().0), (1, 1));
    assert_eq!(ma.step(&store, &mut b, &mut vol), Err(FsError::Busy));
    ma.stop(&mut b);
    assert_eq!((a.held().0, b.held().0), (1, 1));
    mb.stop(&mut b);
    while !ma.step(&store, &mut a, &mut vol).unwrap() {}
    assert_eq!((a.held().0, b.held().0), (0, 0));
    let snap = store.load(&mut vol, 1_000_000).unwrap();
    let item = snap.iter().find(|i| i.path == "/data").unwrap();
    assert_eq!(store.read(&mut vol, item).unwrap(), data);

    // Both destinations now start a fresh write with colliding handle
    // numbers. Cover ordinary begin and the one-file restore entry point.
    let mut ra = Restoring::one(item, "/back");
    let mut rb = Restoring::begin(&snap, "/data", &mut b, "/back", k).unwrap();
    assert_eq!(ra.step(&store, &mut vol, &mut a), Ok(false));
    assert_eq!(rb.step(&store, &mut vol, &mut b), Ok(false));
    assert_eq!((a.being_written(), b.being_written()), (1, 1));
    assert_eq!(ra.step(&store, &mut vol, &mut b), Err(FsError::Busy));
    assert!(ra.abandon_partial(&mut b));
    assert!(ra.stop(&mut b));
    assert_eq!((a.being_written(), b.being_written()), (1, 1));

    // What is changed elsewhere on the volume is no concern of it.
    b.write_file(k, "/unrelated", b"changed", false).unwrap();
    b.write_file(k, "/back too", b"changed", false).unwrap();
    assert_eq!(rb.step(&store, &mut vol, &mut b), Ok(false));
    // Even after losing its revision, a restore may clean up only the
    // mount that originally owned its handles.
    b.write_file(k, "/back", b"somebody else's", false).unwrap();
    assert_eq!(rb.step(&store, &mut vol, &mut b), Err(FsError::Busy));
    assert!(rb.stop(&mut a));
    assert_eq!((a.being_written(), b.being_written()), (1, 1));
    assert!(!ra.stop(&mut a));
    assert!(rb.stop(&mut b));
    assert_eq!((a.being_written(), b.being_written()), (0, 0));
    assert!(!a.exists(k, "/back"));
    assert_eq!(b.read_file(k, "/back").unwrap(), b"somebody else's");
}

#[test]
fn backups_keep_labels_tags_and_access_lists() {
    use aurafs::{Cred, Sphere};
    let cost = aurora_crypto::kdf::Cost { m_kib: 8, t: 1, p: 1 };
    let (alice, bob, k) = (Cred { uid: 1000, admin: false }, Cred { uid: 1001, admin: false }, Cred::KERNEL);
    let mut src = backup_source();
    let mut dst = Fat::mount(MemDisk(crate::fat::floppy_image("BACKUP", 4)), false).unwrap();
    let (store, _) = backup::create(&mut dst, "attrs", b"correct horse", cost).unwrap();
    // Without any, a snapshot is as every version reads it.
    store.backup(&mut src, &mut dst, 1_000_000, &["/tmp"]).unwrap();
    let plain = |store: &backup::Store, dst: &mut Fat<MemDisk>, t| {
        let blob = dst.read(&store.snap_path(t)).unwrap();
        String::from_utf8(aurora_crypto::aead::open(&store.enc, format!("snapshot {t}").as_bytes(), &blob).unwrap()).unwrap()
    };
    let t = plain(&store, &mut dst, 1_000_000);
    assert!(t.lines().count() == 6 && t.lines().all(|l| (l.starts_with("D\t") || l.starts_with("F\t")) && l.split('\t').count() == 7 && !l.contains('*')), "{t}");
    src.set_acl(&alice, "/home/alice/photo.raw", 1001, aurafs::ACL_READ).unwrap();
    src.xattr_set(&alice, "/home/alice/photo.raw", "colour", Some(b"red\t=,\n\xff")).unwrap();
    src.xattr_set(&k, "/public", aurafs::LABEL, Some(b"internal")).unwrap();
    src.set_quota(&k, 1000, 900).unwrap();
    // Nothing of that changes a file's time, and yet it is in the next one, for files that were not read again.
    let r = store.backup(&mut src, &mut dst, 1_000_200, &["/tmp"]).unwrap();
    assert_eq!((r.new_objects, r.reused), (0, 3), "{r:?}");
    let snap = store.load(&mut dst, 1_000_200).unwrap();
    assert_eq!(snap.iter().filter(|i| !i.attrs.is_empty()).map(|i| i.path.as_str()).collect::<Vec<_>>(), ["/", "/public", "/home/alice/photo.raw"]);
    store.restore(&mut dst, &snap, "/home/alice", &mut src, "/home/alice/back", &alice).unwrap();
    assert_eq!(src.attrs(&k, "/home/alice/back/photo.raw").unwrap(), src.attrs(&k, "/home/alice/photo.raw").unwrap());
    assert_eq!(src.read_file(&bob, "/home/alice/back/photo.raw").is_ok(), src.read_file(&bob, "/home/alice/photo.raw").is_ok());
    assert_eq!(src.read_file(&alice, "/home/alice/back/photo.raw").unwrap(), vec![7u8; 9000]);
    // Everything, to a place of its own.
    assert_eq!(store.restore(&mut dst, &snap, "/", &mut src, "/all", &k).unwrap(), 3);
    assert_eq!(src.xattr_get(&k, "/all/public", aurafs::LABEL).unwrap(), b"internal");
    assert_eq!(src.stat(&k, "/all/home/alice/diary.txt").unwrap().sphere, Sphere::Private);
    assert_eq!(src.read_file(&k, "/all/public/readme.txt").unwrap(), b"public notes");
    // A line that is not right is damage.
    for bad in ["A\t1000\t", "A\t1:x\t", "A\t\tzz=00", "A\t\t00", "A\t"] {
        let text = format!("F\t0\t1\t0\t0\t{}\t/f\n{bad}\n", "00".repeat(32));
        dst.write(&store.snap_path(7), &aurora_crypto::aead::seal(&store.enc, b"snapshot 7", text.as_bytes()), false).unwrap();
        assert_eq!(store.load(&mut dst, 7), Err(FsError::Corrupt), "{bad:?}");
    }
}

/// A full disk: what nobody needs goes, then the oldest snapshots, and none for a backup that does not fit anyway.
#[test]
fn backups_make_room_on_a_full_disk() {
    use aurafs::{AuraFs, Cred, RamDisk};
    let cost = aurora_crypto::kdf::Cost { m_kib: 8, t: 1, p: 1 };
    let k = Cred::KERNEL;
    let noise = |seed: u32, n: usize| -> Vec<u8> { let mut x = seed | 1; (0..n).map(|_| { x ^= x << 13; x ^= x >> 17; x ^= x << 5; x as u8 }).collect() };
    let mut src = AuraFs::format(RamDisk::new(8192), "src", 1, 9).unwrap();
    let mut dst = Fat::mount(MemDisk(crate::fat::floppy_image("BACKUP", 5)), false).unwrap();
    let (store, _) = backup::create(&mut dst, "small", b"correct horse", cost).unwrap();
    // Each of 300 KiB, on a disk of 1.4 MiB. An hour apart: all are to be kept.
    for i in 0..4u64 {
        src.set_clock(1_000_000 + i * 3600);
        src.write_file(&k, "/data", &noise(i as u32 * 2 + 1, 300_000), false).unwrap();
        let r = store.backup(&mut src, &mut dst, 1_000_000 + i * 3600, &[]).unwrap();
        assert_eq!((r.new_objects, r.for_room), (1, 0), "{r:?}");
    }
    // What a backup that was cut short left there goes first.
    dst.remove(&store.snap_path(1_000_000)).unwrap();
    let mut t = 1_000_000 + 4 * 3600;
    src.set_clock(t);
    src.write_file(&k, "/data", &noise(99, 300_000), false).unwrap();
    let r = store.backup(&mut src, &mut dst, t, &[]).unwrap();
    assert_eq!((r.dropped, r.for_room, store.snapshots(&mut dst).unwrap().len()), (1, 0, 4), "{r:?}");
    // Then the oldest, as many as it takes.
    t += 3600;
    src.set_clock(t);
    src.write_file(&k, "/data", &noise(101, 600_000), false).unwrap();
    let r = store.backup(&mut src, &mut dst, t, &[]).unwrap();
    assert_eq!((r.dropped, r.for_room), (2, 2), "{r:?}");
    let left = store.snapshots(&mut dst).unwrap();
    assert_eq!((left.len(), *left.last().unwrap()), (3, t));
    assert_eq!(store.verify(&mut dst).unwrap(), Vec::<String>::new());
    // One that never fits costs nothing.
    t += 3600;
    src.set_clock(t);
    src.write_file(&k, "/more", &noise(103, 900_000), false).unwrap();
    assert_eq!(store.backup(&mut src, &mut dst, t, &[]), Err(FsError::NoSpace));
    assert_eq!(store.snapshots(&mut dst).unwrap(), left);
    // One that seems not to, and does because it has moved, takes no room and costs nothing either.
    src.remove(&k, "/more").unwrap();
    let used: Vec<u8> = noise(105, 200_000);
    src.write_file(&k, "/new", &used, false).unwrap();
    src.rename(&k, "/data", "/moved").unwrap();
    src.set_clock(t + 1);
    src.write_file(&k, "/other", &noise(107, 250_000), false).unwrap();
    let r = store.backup(&mut src, &mut dst, t, &[]).unwrap();
    assert_eq!((r.files, r.new_objects, r.reused), (3, 2, 1), "{r:?}");
    assert_eq!(store.verify(&mut dst).unwrap(), Vec::<String>::new());
    let last = store.load(&mut dst, t).unwrap();
    assert_eq!(store.read(&mut dst, last.iter().find(|i| i.path == "/new").unwrap()).unwrap(), used);
}

/// After a damaged snapshot the next backup goes on from the one before it.
#[test]
fn backups_go_on_after_a_damaged_snapshot() {
    let cost = aurora_crypto::kdf::Cost { m_kib: 8, t: 1, p: 1 };
    let mut src = backup_source();
    let mut dst = Fat::mount(MemDisk(crate::fat::floppy_image("BACKUP", 6)), false).unwrap();
    let (store, _) = backup::create(&mut dst, "hurt", b"correct horse", cost).unwrap();
    store.backup(&mut src, &mut dst, 1_000_000, &["/tmp"]).unwrap();
    store.backup(&mut src, &mut dst, 1_000_100, &["/tmp"]).unwrap();
    let mut b = dst.read(&store.snap_path(1_000_100)).unwrap();
    b[40] ^= 1;
    dst.write(&store.snap_path(1_000_100), &b, false).unwrap();
    let r = store.backup(&mut src, &mut dst, 1_000_200, &["/tmp"]).unwrap();
    assert_eq!((r.files, r.reused, r.new_objects), (3, 3, 0), "{r:?}");
    // Nothing is taken for unused while one does not open.
    assert_eq!(store.thin(&mut dst, 1_000_300), Err(FsError::Corrupt));
    assert_eq!(store.verify(&mut dst).unwrap(), ["snapshot 1000100 does not open"]);
}

/// Until 2026-12-25 every file on the system volume had the time the machine was started at.
#[test]
fn backups_do_not_trust_the_times_of_old_snapshots() {
    let cost = aurora_crypto::kdf::Cost { m_kib: 8, t: 1, p: 1 };
    let mut src = backup_source();
    let mut dst = Fat::mount(MemDisk(crate::fat::floppy_image("BACKUP", 3)), false).unwrap();
    let (store, _) = backup::create(&mut dst, "old-times", b"correct horse", cost).unwrap();
    let put = |src: &mut aurafs::AuraFs<aurafs::RamDisk>, text: &[u8]| src.write_file(&aurafs::Cred::KERNEL, "/public/readme.txt", text, false).unwrap();
    let kept = |dst: &mut Fat<MemDisk>, t: u64| {
        let items = store.load(dst, t).unwrap();
        store.read(dst, items.iter().find(|i| i.path == "/public/readme.txt").unwrap()).unwrap()
    };
    put(&mut src, b"version one");
    store.backup(&mut src, &mut dst, 3_000_000, &[]).unwrap();
    // As an older system left it: its folders say nothing about the times.
    let items = store.load(&mut dst, 3_000_000).unwrap();
    store.save(&mut dst, 3_000_000, &items, "-").unwrap();
    // Changed much later, with the clock standing still.
    put(&mut src, b"version two");
    store.backup(&mut src, &mut dst, 3_009_000, &[]).unwrap();
    assert_eq!(kept(&mut dst, 3_009_000), b"version two");
    // From there on what did not change is not read again.
    let r = store.backup(&mut src, &mut dst, 3_019_000, &[]).unwrap();
    assert_eq!((r.new_objects, r.reused), (0, r.files), "{r:?}");
    // The volumes' clocks go on, the system's too.
    let mut v = crate::tests::vfs_with_stick();
    v.set_clock_all(4_000_000, 0);
    v.root.write_file(&aurafs::Cred::KERNEL, "/now.txt", b"now", false).unwrap();
    assert_eq!(v.root.stat(&aurafs::Cred::KERNEL, "/now.txt").unwrap().mtime, 4_000_000);
}
