//! Checks an exFAT volume and repairs it (`check repair`), as `fsck.exfat` would: what a stick pulled out too early, a
//! power cut or a failing disk leaves behind. Nothing that can still be reached is given up. A file keeps the clusters
//! that are surely its own, up to its size, and is shortened where they end. Of two that claim a cluster, one whose entry
//! is as it was written comes before one whose entry is damaged; after that, the one found first.
use super::*;
use alloc::collections::BTreeMap;
use alloc::format;

/// How the allocation table marks a cluster the disk cannot keep anything in.
const BAD: u32 = 0xFFFF_FFF7;
const NOTHING: Chain = Chain { first: 0, len: 0, nofat: false };

/// The letters of a name, all large, as names are compared.
type Names = BTreeSet<Vec<u16>>;

/// A folder: its chain, the clusters it surely has, and its path. The chain may still be broken if nothing is repaired.
#[derive(Clone)]
struct Folder { chain: Chain, clusters: Vec<u32>, path: String }

/// The entries of one file or folder: the one they begin at, what the disk has there, and what they are.
/// `behind`: what looked like the folder's end is before it.
struct Item { at: usize, disk: Vec<u8>, set: Vec<u8>, behind: bool }

struct Mend {
    /// Whether to repair, or only to say what is wrong.
    fix: bool,
    /// The clusters that belong to something.
    had: Vec<bool>,
    /// Where each file starts, and its size: a second entry with both the same is the other name of a file whose
    /// renaming was cut off.
    starts: BTreeMap<u32, (u64, String)>,
    folders: Vec<Folder>,
    /// Entries that are not what their checksum says: they get what is left.
    doubtful: Vec<(Folder, Item)>,
    /// Where the volume's own entries in the root end.
    own: usize,
    said: Vec<String>,
}
impl Mend {
    fn say(&mut self, wrong: String, done: &str) { self.said.push(if self.fix { format!("{}; {}", wrong, done) } else { wrong }); }
}

impl<S: Sectors> ExFat<S> {
    /// Consistency check: the boot sectors and their copy, every entry, and the bitmap against every chain that can be
    /// reached from the root.
    pub fn verify(&mut self) -> Result<Vec<String>> { self.mend(false) }

    /// Repairs what [`ExFat::verify`] finds. Returns what was changed (empty: nothing needed it).
    pub fn repair(&mut self) -> Result<Vec<String>> {
        if self.parts.busy() { return Err(FsError::Busy); }
        if self.ro { Err(FsError::ReadOnly) } else { self.mend(true) }
    }

    fn mend(&mut self, fix: bool) -> Result<Vec<String>> {
        let mut m = Mend { fix, had: vec![false; self.clusters as usize + 2], starts: BTreeMap::new(), folders: Vec::new(), doubtful: Vec::new(), own: 0, said: Vec::new() };
        match (Self::region(&mut self.dev, 0), Self::region(&mut self.dev, 12 * self.bps)) {
            (Some(own), None) => { if fix { write_at(&mut self.dev, 12 * self.bps, &own)?; } m.say(String::from("the copy of the boot sectors is damaged"), "written anew"); }
            (None, Some(copy)) => { if fix { write_at(&mut self.dev, 0, &copy)?; } m.say(String::from("the boot sectors are damaged"), "brought back from their copy"); }
            _ => {}
        }
        // What the volume itself needs comes before every file and before the rest of the root.
        let root = Chain { first: self.root, len: 0, nofat: false };
        let clusters = self.root_clusters()?;
        let data = self.read_clusters(&clusters)?;
        let entries = || data.chunks_exact(32).enumerate().filter(|(_, e)| matches!(e[0], 0x81 | 0x82));
        let own = self.tables(&data);
        let own = [own.bitmap.map(|b| b.0), own.capitals.map(|c| c.0).or(entries().find(|(_, e)| e[0] == 0x82).map(|(at, _)| at))];
        m.own = own.iter().flatten().max().map_or(0, |at| at + 1);
        let end = Self::end_of(&data).max(m.own);
        // With two allocation tables, there are two bitmaps.
        let two = read_at(&mut self.dev, 110, 1)?[0] == 2;
        for (at, e) in entries().take_while(|e| e.0 < end) {
            if !own.contains(&Some(at)) && !(two && e[0] == 0x81 && e[1] & 1 == 1) {
                let mut e = e.to_vec();
                e[0] &= 0x7F;
                if fix { self.put_entries(root, at, &e)?; }
                m.say(format!("/: a second {}", if e[0] == 1 { "bitmap" } else { "table of capital letters" }), "removed");
                continue;
            }
            let ch = if e[0] == 0x82 { self.mend_capitals(&mut m, root, at, e)? } else { Chain { first: le32(e, 20), len: le64(e, 24), nofat: false } };
            let v = self.claim(&mut m, ch, ch.len.div_ceil(self.csize()), false)?;
            if !ch.nofat { self.end(&mut m, if e[0] == 0x81 { "the bitmap" } else { "the table of capital letters" }, &v)?; }
        }
        let clusters = self.claim(&mut m, root, u64::MAX, false)?;
        if clusters.is_empty() { return Err(FsError::Corrupt); }
        self.end(&mut m, "/", &clusters)?;
        m.folders.push(Folder { chain: root, clusters, path: String::new() });
        loop {
            if let Some(f) = m.folders.pop() { self.mend_folder(&mut m, &f)?; }
            else if let Some((f, i)) = m.doubtful.pop() {
                // The names beside it. Its own is put away if it is one of them.
                let data = self.read_clusters(&f.clusters)?;
                let (mut names, mut k, end) = (Names::new(), 0, Self::end_of(&data));
                while k < end {
                    let Some(other) = Self::whole(&data, k) else { k += 1; continue };
                    if k != i.at { names.insert(self.large(&Self::letters(&other.set, set_checksum(&other.set) != le16(&other.set, 2)).0)); }
                    k += other.set.len() / 32;
                }
                self.mend_item(&mut m, &f, i, &mut names, true)?;
            }
            else { break; }
        }
        // What is in use is marked so first. Only then, with the entries on the disk, are the others given back.
        let (mut kept, mut lost) = (0u32, 0u32);
        for c in 2..self.clusters + 2 { if m.had[c as usize] && !self.bit(c) { kept += 1; if fix { self.set_bit(c, true); } } }
        if fix { self.settle()?; }
        for c in 2..self.clusters + 2 { if !m.had[c as usize] && self.bit(c) && self.fat_get(c)? != BAD { lost += 1; if fix { self.set_bit(c, false); } } }
        if fix { self.settle()?; }
        if kept > 0 { m.say(format!("{} cluster(s) are in use and marked free", kept), "marked used"); }
        if lost > 0 { m.say(format!("{} cluster(s) are marked used and belong to nothing", lost), "freed"); }
        // Bit 1 of the volume's flags: something was being written when the volume went away.
        let flags = read_at(&mut self.dev, 106, 2)?;
        if flags[0] & 2 != 0 {
            if fix { write_at(&mut self.dev, 106, &[flags[0] & !2, flags[1]])?; }
            m.say(String::from("the volume is marked as not put away properly"), "cleared");
        }
        if fix { self.dev.flush()?; }
        Ok(m.said)
    }

    /// The table of capital letters has a checksum of its own. It lies in one piece, so a break in its chain can be told.
    /// Returns where it lies.
    fn mend_capitals(&mut self, m: &mut Mend, root: Chain, at: usize, e: &[u8]) -> Result<Chain> {
        let (ch, right) = (Chain { first: le32(e, 20), len: le64(e, 24), nofat: false }, le32(e, 4));
        let sum_of = |fs: &mut Self, ch: Chain| fs.read_chain(ch).ok().filter(|t| t.len() as u64 == ch.len && capitals(t).is_some()).map(|t| capitals_sum(&t));
        let known = |s: Option<u32>| s.is_some_and(|s| s == right || s == CAPITALS);
        let (own, straight) = (sum_of(self, ch), sum_of(self, Chain { nofat: true, ..ch }));
        if own == Some(right) { return Ok(ch); }
        if !known(own) && !known(straight) { m.said.push(String::from("NOT REPAIRED: the table of capital letters is damaged")); return Ok(ch); }
        if !known(own) {
            let v = self.clusters_of(Chain { nofat: true, ..ch })?;
            if m.fix { for w in v.windows(2) { self.fat_set(w[0], w[1])?; } self.fat_set(v[v.len() - 1], EOC)?; }
            m.say(String::from("the chain of the table of capital letters is broken"), "put together");
        }
        let sum = if known(own) { own } else { straight }.unwrap_or(right);
        if sum != right {
            let mut e = e.to_vec();
            put32(&mut e, 4, sum);
            if m.fix { self.put_entries(root, at, &e)?; }
            m.say(String::from("the checksum of the table of capital letters is wrong"), "put right");
        }
        Ok(Chain { nofat: !known(own), ..ch })
    }

    /// The clusters of a chain that nothing else has, marked as had: at most `most` of them, and the first that breaks
    /// the chain ends it. If the chain is `doubtful`, a cluster that is marked free does that too.
    fn claim(&mut self, m: &mut Mend, ch: Chain, most: u64, doubtful: bool) -> Result<Vec<u32>> {
        let (mut v, mut c) = (Vec::new(), ch.first);
        while (v.len() as u64) < most && self.valid(c) && !m.had[c as usize] && !(doubtful && !self.bit(c)) {
            m.had[c as usize] = true;
            v.push(c);
            c = if ch.nofat { c + 1 } else { self.fat_get(c)? };
        }
        Ok(v)
    }

    /// The chain of `v` has to end in the allocation table where it does here.
    fn end(&mut self, m: &mut Mend, what: &str, v: &[u32]) -> Result<()> {
        let Some(&last) = v.last() else { return Ok(()) };
        if self.fat_get(last)? == EOC { return Ok(()); }
        if m.fix { self.fat_set(last, EOC)?; }
        m.say(format!("{}: the chain of its clusters does not end where it should", what), &format!("ended after {}", v.len()));
        Ok(())
    }

    /// The description of a file or folder in the entries from `i` on. After the first come one with its clusters, those
    /// with its name, and perhaps others that some maker added. If the checksum is wrong, what the kinds and the number
    /// of the entries have to be is tried first, and it holds if the checksum does then; else it ends where they do.
    fn whole(data: &[u8], i: usize) -> Option<Item> {
        let (n, more) = (data.len() / 32, data[i * 32 + 1] as usize);
        if data[i * 32] != 0x85 || i + 2 >= n { return None; }
        let right = |set: &[u8]| set_checksum(set) == le16(set, 2);
        let take = |more: usize| (more >= 2 && i + more < n).then(|| data[i * 32..(i + more + 1) * 32].to_vec());
        let named = (data[i * 32 + 35] as usize).div_ceil(15).max(1);
        let own = take(more);
        let doubtful = !own.as_deref().is_some_and(right);
        let as_it_was = [more, 1 + named].into_iter().filter(|&m| doubtful && m > named).filter_map(take).map(|mut set| {
            set[1] = (set.len() / 32 - 1) as u8;
            set[32] = 0xC0;
            for k in 2..2 + named { set[k * 32] = 0xC1; }
            set
        }).find(|set| right(set));
        let mut set = match as_it_was { Some(set) => set, None => own.or_else(|| take(more.clamp(2, n - 1 - i)))? };
        if !right(&set) {
            for k in 2..(2 + named).min(set.len() / 32) { if set[k * 32] & 0xC0 == 0xC0 { set[k * 32] = 0xC1; } }
            let names = set.chunks_exact(32).skip(2).take_while(|e| e[0] == 0xC1).count();
            let others = set.chunks_exact(32).skip(2 + names).take_while(|e| matches!(e[0], 0xE0 | 0xE1)).count();
            set.truncate((2 + names + others) * 32);
            set[1] = (1 + names + others) as u8;
        }
        let kind = |k: usize| set[k * 32];
        let names = (2..set.len() / 32).take_while(|&k| kind(k) == 0xC1).count();
        let good = kind(1) == 0xC0 && names > 0 && (2 + names..set.len() / 32).all(|k| kind(k) & 0xC0 == 0xC0 && kind(k) != 0xC1);
        good.then(|| Item { at: i, disk: data[i * 32..i * 32 + set.len()].to_vec(), set, behind: false })
    }

    /// Where the entries of a folder end. An entry of zeros says so, and behind it there is nothing; if there is a file as
    /// it was written, the zeros are damage.
    fn end_of(data: &[u8]) -> usize {
        let (mut k, mut end, mut seems) = (0, 0, false);
        while k * 32 < data.len() {
            seems |= data[k * 32] == 0;
            let item = Self::whole(data, k);
            k += item.as_ref().map_or(1, |i| i.set.len() / 32);
            if !seems || item.is_some_and(|i| set_checksum(&i.set) == le16(&i.set, 2)) { end = k; }
        }
        end
    }

    /// The name in the entries of a file or folder, and how many letters they have room for. If they are damaged, the
    /// length may be too: then it is all that is there.
    fn letters(set: &[u8], doubtful: bool) -> (Vec<u16>, usize) {
        let room = set.chunks_exact(32).filter(|e| e[0] == 0xC1).count() * 15;
        let mut name: Vec<u16> = (0..room).map(|k| le16(set, 64 + k / 15 * 32 + 2 + k % 15 * 2)).collect();
        let long = set[32 + 3] as usize;
        if !doubtful && long <= room && long + 15 > room { name.truncate(long); } else { while name.last() == Some(&0) { name.pop(); } }
        (name, room)
    }
    fn large(&self, name: &[u16]) -> Vec<u16> { name.iter().map(|&c| self.upcase[c as usize]).collect() }

    /// A name that can be one, and that nothing else in the folder has: the same if it is that already. It fills the
    /// entries there are for it, with `room` letters.
    fn good_name(&self, name: &[u16], room: usize, names: &Names) -> Vec<u16> {
        let mut new: Vec<u16> = char::decode_utf16(name.iter().copied()).map(|c| match c { Ok(c) if (c as u32) >= 0x20 && !"\"*/:<>?\\|".contains(c) => c, _ => '_' })
            .flat_map(|c| c.encode_utf16(&mut [0; 2]).to_vec()).collect();
        if let Some(c) = new.first_mut().filter(|_| name.iter().all(|&c| c == b'.' as u16)) { *c = b'_' as u16; }
        while new.len() + 15 <= room { new.push(b'_' as u16); }
        let room = room.min(255);
        let dot = new.iter().rposition(|&c| c == b'.' as u16).filter(|&d| d > 0 && new.len() - d <= 8 && room > 15).unwrap_or(new.len());
        let (stem, kind) = (new[..dot].to_vec(), new[dot..].to_vec());
        for k in 1.. {
            if !names.contains(&self.large(&new)) { break; }
            let number: Vec<u16> = format!("~{}", k).encode_utf16().collect();
            new = stem[..stem.len().min(room - number.len() - kind.len())].to_vec();
            new.extend(number.iter().chain(&kind));
        }
        new
    }

    fn mend_folder(&mut self, m: &mut Mend, f: &Folder) -> Result<()> {
        let data = self.read_clusters(&f.clusters)?;
        let (mut i, mut loose, mut behind, mut names) = (0, false, false, Names::new());
        let end = Self::end_of(&data).max(if f.path.is_empty() { m.own } else { 0 });
        while i < end {
            if data[i * 32] == 0 {
                // One that is not in use, and is not the end either.
                let mut e = data[i * 32..i * 32 + 32].to_vec();
                e[0] = 5;
                if m.fix { self.put_entries(f.chain, i, &e)?; }
                if !behind { m.say(format!("{}/: the folder's end is marked where it is not", f.path), "removed"); }
                (i, loose, behind) = (i + 1, false, true);
                continue;
            }
            if let Some(mut item) = Self::whole(&data, i) {
                let count = item.set.len() / 32;
                // An old entry can be behind the end too. It gets what nothing else has.
                item.behind = behind;
                if !behind && set_checksum(&item.set) == le16(&item.set, 2) { self.mend_item(m, f, item, &mut names, false)?; } else { m.doubtful.push((f.clone(), item)); }
                (i, loose) = (i + count, false);
                continue;
            }
            // Part of a description that is not whole, or that belongs to nothing. Entries of other kinds stay as they are.
            let part = data[i * 32] == 0x85 || data[i * 32] & 0xC0 == 0xC0;
            if part {
                let mut e = data[i * 32..i * 32 + 32].to_vec();
                e[0] &= 0x7F;
                if m.fix { self.put_entries(f.chain, i, &e)?; }
                if !loose { m.say(format!("{}/: an entry that is not whole", f.path), "removed"); }
            }
            (i, loose) = (i + 1, part);
        }
        let mut said = false;
        for i in (end..data.len() / 32).filter(|i| data[i * 32] != 0) {
            if m.fix { self.put_entries(f.chain, i, &[0; 32])?; }
            if !said { m.say(format!("{}/: there is something behind the folder's end", f.path), "removed"); }
            said = true;
        }
        Ok(())
    }

    fn mend_item(&mut self, m: &mut Mend, f: &Folder, i: Item, names: &mut Names, doubtful: bool) -> Result<()> {
        let Some(n) = self.parse(&i.set).pop() else { return Ok(()) };
        let (path, before, was) = (format!("{}/{}", f.path, n.name), m.said.len(), n.chain);
        let (mut new, mut valid, mut set) = (NOTHING, 0, i.set.clone());
        let mut gone = m.starts.get(&was.first).filter(|(len, _)| *len == was.len).map(|(_, first)| format!("{}: a second name of {}", path, first));
        if gone.is_none() && was.first != 0 {
            // A folder whose length is lost goes on as far as its clusters do.
            let most = match was.len.div_ceil(self.csize()) { 0 if n.dir() => if was.nofat { 1 } else { u64::MAX }, k => k };
            let v = self.claim(m, was, most, doubtful)?;
            let room = v.len() as u64 * self.csize();
            if !v.is_empty() {
                m.starts.insert(was.first, (was.len, path.clone()));
                if !was.nofat { self.end(m, &path, &v)?; }
                new = Chain { len: if n.dir() { room } else { was.len.min(room) }, ..was };
                valid = if n.dir() { room } else { n.valid.min(new.len) };
                if n.dir() { m.folders.push(Folder { chain: new, clusters: v, path: path.clone() }); }
            } else if n.dir() { gone = Some(format!("{}: a folder at a cluster that cannot be its own", path)); }
            else if i.behind { gone = Some(format!("{}: an old entry", path)); }
        }
        if let Some(why) = gone {
            for e in set.chunks_exact_mut(32) { e[0] &= 0x7F; }
            m.say(why, "removed");
        } else {
            if new.len != was.len { m.say(format!("{}: {} bytes long, with clusters for {}", path, was.len, new.len), &format!("now {} bytes long", new.len)); }
            let (old, room) = Self::letters(&set, doubtful);
            let name = self.good_name(&old, room, names);
            if name != old || doubtful {
                for k in 0..room { put16(&mut set, 64 + k / 15 * 32 + 2 + k % 15 * 2, name.get(k).copied().unwrap_or(0)); }
            }
            if name != old {
                m.say(format!("{}: a name that cannot be, or that is there twice", path), &format!("now {}", String::from_utf16_lossy(&name)));
            }
            names.insert(self.large(&name));
            let hash = self.hash(&name);
            let s = &mut set[32..64];
            s[3] = name.len() as u8;
            s[1] = s[1] & !2 | if new.nofat { 2 } else { 0 } | if new.first != 0 { 1 } else { 0 };
            put16(s, 4, hash);
            put64(s, 8, valid);
            put32(s, 20, new.first);
            put64(s, 24, new.len);
            let c = set_checksum(&set);
            put16(&mut set, 2, c);
            if set != i.disk && m.said.len() == before { m.say(format!("{}: its entry is damaged", path), "put right"); }
        }
        if m.fix && set != i.disk { self.put_entries(f.chain, i.at, &set)?; }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use crate::tests_fs::{disk, pattern, run, save, sh, tmp, tools};
    use crate::{MemDisk, Shared};

    type Fs = ExFat<Shared<MemDisk>>;
    /// A small volume from `mkfs.exfat` with a tree Aurora wrote: whole files, one in pieces, folders.
    fn volume(name: &str) -> Option<(String, Vec<u8>)> {
        if !tools(&["mkfs.exfat", "fsck.exfat"]) { return None; }
        let img = tmp(name);
        sh(&format!("rm -f {img}; truncate -s 4M {img} && mkfs.exfat -c 4096 {img} >/dev/null"));
        let d = disk(&img);
        let mut v = ExFat::mount(d.clone(), false).unwrap();
        v.set_clock(1_795_000_000, 0);
        v.make_dir("/docs").unwrap();
        v.make_dir("/docs/old").unwrap();
        v.write("/docs/old/letter.txt", b"dear reader", false).unwrap();
        v.write("/docs/A rather long name, Zürich 東京.txt", b"long", false).unwrap();
        for i in 0..150 { v.write(&format!("/docs/{i}.txt"), &pattern(300 + i, 3), false).unwrap(); }
        for i in (0..150).step_by(3) { v.remove(&format!("/docs/{i}.txt")).unwrap(); }
        for i in 0..30 { v.write(&format!("/{i}.bin"), &pattern(9000, i), false).unwrap(); }
        for i in (0..30).step_by(2) { v.remove(&format!("/{i}.bin")).unwrap(); }
        // As a disk that is nearly full would have it.
        let rest = v.capacity().1 as usize - 100 * 4096;
        v.write("/rest", &vec![1; rest], false).unwrap();
        v.write("/pieces.bin", &pattern(30 * 4096, 7), false).unwrap();
        v.remove("/rest").unwrap();
        v.write("/whole.bin", &pattern(50_000, 11), false).unwrap();
        v.sync().unwrap();
        assert!(!v.locate("/pieces.bin").unwrap().1.chain.nofat && v.locate("/whole.bin").unwrap().1.chain.nofat);
        assert_eq!(v.verify().unwrap(), Vec::<String>::new());
        let bytes = d.0.borrow().0.clone();
        Some((img, bytes))
    }
    fn mount(bytes: &[u8]) -> (Shared<MemDisk>, Fs) { let d = Shared::new(MemDisk(bytes.to_vec())); let v = ExFat::mount(d.clone(), false).unwrap(); (d, v) }
    /// The entries of a file changed, with a checksum that says nothing of it or not.
    fn change(v: &mut Fs, path: &str, sum: bool, f: impl Fn(&mut [u8])) {
        let (dir, n) = v.locate(path).unwrap();
        let mut set = v.read_chain(dir).unwrap()[n.slot * 32..(n.slot + n.count) * 32].to_vec();
        f(&mut set);
        if sum { let c = set_checksum(&set); put16(&mut set, 2, c); }
        v.put_entries(dir, n.slot, &set).unwrap();
    }
    /// Repairs, and has it judged: by this crate, by a second repair, by `fsck.exfat`, and by a mount afterwards.
    fn repaired(img: &str, d: &Shared<MemDisk>, mut v: Fs) -> (Vec<String>, Fs) {
        let wrong = v.verify().unwrap();
        let fixed = v.repair().unwrap();
        assert_eq!(wrong.len(), fixed.len(), "{wrong:?} {fixed:?}");
        assert_eq!((v.verify().unwrap(), v.repair().unwrap()), (Vec::new(), Vec::<String>::new()), "after {fixed:#?}");
        save(d, img);
        let (ok, out) = run(&format!("fsck.exfat -n {img}"));
        assert!(ok && out.contains("clean"), "{out}\nafter {fixed:#?}");
        (fixed, ExFat::mount(d.clone(), false).unwrap())
    }

    #[test]
    fn exfat_repair_passes_fsck() {
        let Some((img, good)) = volume("exfat-repair.img") else { return };
        let case = |hurt: &dyn Fn(&mut Fs), says: &[&str], after: &dyn Fn(&mut Fs)| {
            let (d, mut v) = mount(&good);
            hurt(&mut v);
            v.sync().unwrap();
            let v = ExFat::mount(d.clone(), false).unwrap();
            let (fixed, mut v) = repaired(&img, &d, v);
            assert_eq!(fixed.len(), says.len(), "{fixed:#?}");
            for s in says { assert!(fixed.iter().any(|f| f.contains(s)), "{s} in {fixed:#?}"); }
            after(&mut v);
            // Whatever happened to others, these are as they were.
            assert_eq!(v.read("/docs/old/letter.txt").unwrap(), b"dear reader");
            assert_eq!(v.read("/1.bin").unwrap(), pattern(9000, 1));
        };
        let at = |v: &mut Fs, p: &str| v.locate(p).unwrap().1.chain;
        let whole = |v: &mut Fs| assert_eq!(v.read("/whole.bin").unwrap(), pattern(50_000, 11));
        let pieces = |v: &mut Fs| assert_eq!(v.read("/pieces.bin").unwrap(), pattern(30 * 4096, 7));
        // Nothing wrong: nothing done.
        case(&|_| {}, &[], &|v| { whole(v); pieces(v); });
        // Clusters marked used that nothing has, and one of a file marked free.
        case(&|v| { let n = v.clusters; v.set_bit(n, true); v.set_bit(n - 7, true); let c = at(v, "/whole.bin").first; v.set_bit(c + 1, false); },
            &["2 cluster(s) are marked used and belong to nothing; freed", "1 cluster(s) are in use and marked free; marked used"], &|v| { whole(v); pieces(v); });
        // One the disk is broken at stays used.
        case(&|v| { let n = v.clusters; v.set_bit(n, true); v.fat_set(n, BAD).unwrap(); }, &[], &|v| { let n = v.clusters; assert!(v.bit(n)); });
        // A chain broken off after four clusters; one that goes on into another file.
        case(&|v| { let c = at(v, "/pieces.bin"); let c = v.clusters_of(c).unwrap(); v.fat_set(c[3], 0).unwrap(); },
            &["/pieces.bin: the chain of its clusters does not end where it should; ended after 4", "/pieces.bin: 122880 bytes long, with clusters for 16384; now 16384", "26 cluster(s)"],
            &|v| { assert_eq!(v.read("/pieces.bin").unwrap(), &pattern(30 * 4096, 7)[..4 * 4096]); whole(v); });
        case(&|v| { let (c, w) = (at(v, "/pieces.bin"), at(v, "/whole.bin").first); let c = v.clusters_of(c).unwrap(); v.fat_set(c[29], w).unwrap(); },
            &["/pieces.bin: the chain of its clusters does not end where it should; ended after 30"], &|v| { whole(v); pieces(v); });
        // A folder's chain that comes back to its beginning.
        case(&|v| { for i in 0..150 { v.write(&format!("/docs/more {i}"), b"", false).unwrap(); } let c = at(v, "/docs"); let c = v.clusters_of(c).unwrap(); assert!(c.len() > 2); v.fat_set(*c.last().unwrap(), c[0]).unwrap(); },
            &["/docs: the chain of its clusters does not end where it should"], &|v| assert_eq!(v.list("/docs").unwrap().len(), 252));
        // An entry with a length that takes in the files after it, without the checksum to go with it: they come first.
        case(&|v| change(v, "/docs/1.txt", false, |s| put64(s, 32 + 24, 1 << 40)), &["/docs/1.txt: 1099511627776 bytes long, with clusters for 4096; now 4096"],
            &|v| { assert_eq!(v.read("/docs/1.txt").unwrap()[..301], pattern(301, 3)); whole(v); pieces(v); assert_eq!(v.read("/docs/2.txt").unwrap(), pattern(302, 3)); });
        // More that is said to be there than is long; a flag, a hash, a checksum.
        case(&|v| change(v, "/whole.bin", true, |s| put64(s, 32 + 8, 60_000)), &["/whole.bin: its entry is damaged; put right"], &|v| whole(v));
        case(&|v| change(v, "/whole.bin", true, |s| s[36] ^= 1), &["/whole.bin: its entry is damaged; put right"], &|v| whole(v));
        case(&|v| change(v, "/whole.bin", false, |s| s[12] ^= 1), &["/whole.bin: its entry is damaged; put right"], &|v| whole(v));
        // The kind of one of its entries, or how many there are: what is right follows from the checksum. If more is
        // wrong, what surely belongs to it is kept.
        const LONG: &str = "/docs/A rather long name, Zürich 東京.txt";
        for hurt in [|s: &mut [u8]| s[32] = 0x40, |s: &mut [u8]| s[4 * 32] = 0xF2, |s: &mut [u8]| s[3 * 32] = 0, |s: &mut [u8]| s[1] = 9, |s: &mut [u8]| s[1] = 3] {
            case(&|v| change(v, LONG, false, hurt), &["東京.txt: its entry is damaged; put right"], &|v| assert_eq!(v.read(LONG).unwrap(), b"long"));
        }
        // An entry of zeros in the midst of a folder, which would hide all files behind it; and in the root, before the
        // bitmap. Something behind the real end.
        case(&|v| change(v, "/docs/1.txt", false, |s| s[..32].fill(0)), &["/docs/: the folder's end is marked where it is not; removed", "/docs/: an entry that is not whole", "1 cluster(s)"],
            &|v| { assert_eq!(v.list("/docs").unwrap().len(), 101); assert_eq!(v.read("/docs/149.txt").unwrap(), pattern(449, 3)); });
        case(&|v| { let root = Chain { first: v.root, len: 0, nofat: false }; v.put_entries(root, 0, &[0; 32]).unwrap(); }, &["/: the folder's end is marked where it is not; removed"], &|v| { whole(v); pieces(v); });
        case(&|v| { let c = at(v, "/docs/old"); v.put_entries(c, 20, &[0x40; 64]).unwrap(); }, &["/docs/old/: there is something behind the folder's end; removed"], &|v| whole(v));
        case(&|v| change(v, LONG, false, |s| { s[4 * 32] = 0xF2; s[8] ^= 1; }), &["東京.txt: its entry is damaged; put right"], &|v| assert_eq!(v.read(LONG).unwrap(), b"long"));
        // A file at a cluster that is not there, a folder at one, and an empty file with a cluster.
        case(&|v| change(v, "/whole.bin", true, |s| put32(s, 32 + 20, 99_999)), &["/whole.bin: 50000 bytes long, with clusters for 0; now 0", "13 cluster(s)"], &|v| assert!(v.read("/whole.bin").unwrap().is_empty()));
        case(&|v| { v.make_dir("/gone").unwrap(); change(v, "/gone", true, |s| put32(s, 32 + 20, 1)); }, &["/gone: a folder at a cluster that cannot be its own; removed", "1 cluster(s)"], &|v| assert!(v.stat("/gone").is_err()));
        case(&|v| { v.write("/empty", b"", false).unwrap(); change(v, "/empty", true, |s| { s[33] |= 2; put32(s, 32 + 20, 5) }); }, &["/empty: its entry is damaged; put right"], &|v| assert_eq!(v.stat("/empty").unwrap().size, 0));
        // A folder that has lost its length.
        case(&|v| change(v, "/docs", true, |s| { put64(s, 32 + 8, 0); put64(s, 32 + 24, 0) }), &["/docs: 0 bytes long, with clusters for"], &|v| { whole(v); assert_eq!(v.list("/docs").unwrap().len(), 102); });
        // Names that cannot be; two files with one name.
        case(&|v| change(v, "/whole.bin", true, |s| put16(s, 66, b'/' as u16)), &["now _hole.bin"], &|v| assert_eq!(v.read("/_hole.bin").unwrap(), pattern(50_000, 11)));
        case(&|v| { let (_, n) = v.locate("/29.bin").unwrap(); let set = v.entry_set("WHOLE.bin", n.attr, n.chain, n.valid, None).unwrap(); v.remove("/27.bin").unwrap(); v.insert("/", &set).unwrap(); let (dir, n) = v.locate("/29.bin").unwrap(); v.delete_set(dir, &n).unwrap(); },
            &["a name that cannot be, or that is there twice; now "], &|v| { let n = v.list("/").unwrap().iter().filter(|e| e.name.to_lowercase().starts_with("whole")).count(); assert_eq!(n, 2); });
        // Both names of a renamed file; a description of which half was written, and one half taken away.
        case(&|v| { let (_, n) = v.locate("/whole.bin").unwrap(); let set = v.entry_set("the other name", n.attr, n.chain, n.valid, None).unwrap(); v.insert("/docs", &set).unwrap(); },
            &["a second name of /"], &|v| { assert!(v.read("/whole.bin").is_ok() != v.read("/docs/the other name").is_ok()); });
        case(&|v| change(v, "/whole.bin", false, |s| { s[64] = 0x41; s[8] ^= 1; }),
            &["/: an entry that is not whole; removed", "13 cluster(s)"], &|v| assert!(v.stat("/whole.bin").is_err()));
        case(&|v| { let (dir, n) = v.locate("/whole.bin").unwrap(); let mut e = v.read_chain(dir).unwrap()[n.slot * 32..(n.slot + 1) * 32].to_vec(); e[0] = 5; v.put_entries(dir, n.slot, &e).unwrap(); },
            &["/: an entry that is not whole; removed", "13 cluster(s)"], &|v| assert!(v.stat("/whole.bin").is_err()));
        // What looks like a second bitmap or table: the first is the volume's.
        case(&|v| change(v, "/whole.bin", false, |s| s[0] = 0x81), &["/: a second bitmap; removed", "/: an entry that is not whole; removed", "13 cluster(s)"], &pieces);
        case(&|v| change(v, "/whole.bin", false, |s| s[0] = 0x82), &["/: a second table of capital letters; removed", "/: an entry that is not whole; removed", "13 cluster(s)"], &pieces);
        // The table of capital letters: its chain, its checksum.
        let capitals = |v: &mut Fs| { let root = Chain { first: v.root, len: 0, nofat: false }; let d = v.read_chain(root).unwrap(); let at = d.chunks(32).position(|e| e[0] == 0x82).unwrap(); (root, at, d[at * 32..at * 32 + 32].to_vec()) };
        case(&|v| { let (_, _, e) = capitals(v); assert!(le64(&e, 24) > 4096); v.fat_set(le32(&e, 20), 0).unwrap(); }, &["the chain of the table of capital letters is broken; put together"], &|v| assert_eq!(v.upcase[0xE4], 0xC4));
        case(&|v| { let (root, at, mut e) = capitals(v); e[7] ^= 9; v.put_entries(root, at, &e).unwrap(); }, &["the checksum of the table of capital letters is wrong; put right"], &|v| whole(v));
        // The mark of a volume that was pulled out.
        case(&|v| write_at(&mut v.dev, 106, &[2, 0]).unwrap(), &["not put away properly; cleared"], &|v| whole(v));
        let _ = std::fs::remove_file(&img);
    }

    /// Damage to the bitmap must not lead to a file being written over the root, the bitmap itself or the table of capitals.
    #[test]
    fn exfat_keeps_what_the_volume_needs() {
        let Some((img, good)) = volume("exfat-own.img") else { return };
        let (d, mut v) = mount(&good);
        let own: Vec<u32> = (2..v.clusters + 2).filter(|&c| v.parts.keeps(c.into())).collect();
        assert!(own.len() >= 3 && own.contains(&v.root));
        for &c in &own { v.set_bit(c, false); }
        v.sync().unwrap();
        let mut v = ExFat::mount(d.clone(), false).unwrap();
        for i in 0..20 { v.write(&format!("/new {i}"), &pattern(40_000, i), false).unwrap(); }
        for i in 0..20 { assert_eq!(v.read(&format!("/new {i}")).unwrap(), pattern(40_000, i)); }
        assert_eq!(v.read("/docs/old/letter.txt").unwrap(), b"dear reader");
        let (fixed, _) = repaired(&img, &d, v);
        assert!(fixed.iter().any(|l| l.contains("cluster(s)")), "{fixed:?}");
        // A new file is to be seen also where damage has put the folder's end before other entries.
        let (_, mut v) = mount(&good);
        let (dir, n) = v.locate("/9.bin").unwrap();
        v.put_entries(dir, n.slot, &[0; 32]).unwrap();
        for i in 0..20 { v.write(&format!("/new {i}"), b"seen", false).unwrap(); }
        for i in 0..20 { assert_eq!(v.read(&format!("/new {i}")).unwrap(), b"seen"); }
        let _ = std::fs::remove_file(&img);
    }

    #[test]
    fn exfat_boot_sectors_come_back_from_their_copy() {
        let Some((img, good)) = volume("exfat-boot.img") else { return };
        for (off, says) in [(120, "the boot sectors are damaged; brought back from their copy"), (12 * 512 + 120, "the copy of the boot sectors is damaged; written anew")] {
            let mut bytes = good.clone();
            bytes[off] ^= 0x55;
            let (d, v) = mount(&bytes);
            let (fixed, mut v) = repaired(&img, &d, v);
            assert_eq!(fixed, [says]);
            assert_eq!(v.read("/whole.bin").unwrap(), pattern(50_000, 11));
            assert_eq!(d.0.borrow().0[..24 * 512], good[..24 * 512]);
        }
        // Without either there is nothing to go by.
        let mut bytes = good.clone();
        (bytes[120], bytes[12 * 512 + 120]) = (1, 1);
        assert_eq!(ExFat::mount(MemDisk(bytes), false).err(), Some(FsError::Corrupt));
        let _ = std::fs::remove_file(&img);
    }

    /// Bytes changed at random wherever the volume keeps its own tables: whatever comes of it, a repair leaves a volume
    /// that this crate and `fsck.exfat` call clean, and what can be listed can be read.
    #[test]
    fn exfat_repair_after_random_damage() {
        let Some((img, good)) = volume("exfat-random.img") else { return };
        let (_, mut v) = mount(&good);
        let mut places = Vec::new();
        for ch in [Chain { first: v.root, len: 0, nofat: false }, v.locate("/docs").unwrap().1.chain, v.locate("/docs/old").unwrap().1.chain] {
            let used = v.read_chain(ch).unwrap().chunks(32).take_while(|e| e[0] != 0).count() * 32;
            for (k, c) in v.clusters_of(ch).unwrap().into_iter().enumerate() { let from = v.coff(c) as usize; places.extend((from..from + 4096).take(used.saturating_sub(k * 4096))); }
        }
        // The entries of the bitmap and of the table of capital letters are left alone: without them there is no volume.
        let system = v.coff(v.root) as usize;
        places.retain(|p| !(system..system + 128).contains(p));
        let table = v.fat_off as usize;
        places.extend(table + 16..table + 4 * 700);
        let runs = std::env::var("REPAIR_RUNS").ok().and_then(|n| n.parse().ok()).unwrap_or(150u32);
        for seed in 1..=runs {
            let mut x = seed.wrapping_mul(0x9E37_79B9) | 1;
            let mut dice = || { x ^= x << 13; x ^= x >> 17; x ^= x << 5; x as usize };
            let mut bytes = good.clone();
            for _ in 0..1 + dice() % 12 { let p = places[dice() % places.len()]; bytes[p] = if dice() % 3 == 0 { 0 } else { dice() as u8 }; }
            let d = Shared::new(MemDisk(bytes));
            let Ok(v) = ExFat::mount(d.clone(), false) else { continue };
            let (_, mut v) = repaired(&img, &d, v);
            let mut folders = vec![String::new()];
            while let Some(f) = folders.pop() {
                for e in v.list(if f.is_empty() { "/" } else { &f }).unwrap() {
                    let p = format!("{f}/{}", e.name);
                    if e.dir { folders.push(p); } else { let same = v.stat(&p).unwrap().size == e.size; assert_eq!(v.read(&p).unwrap().len() as u64 == e.size, same, "seed {seed}: {p}"); }
                }
            }
            v.write("/after.txt", b"and it goes on", false).unwrap();
        }
        let _ = std::fs::remove_file(&img);
    }
}
