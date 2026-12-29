//! Damage to a volume (v1 to v3): what a mount makes of it, `check`, and `check repair`.
//!
//! The mount looks at the record of every file and folder. One with a single wrong byte is put right from its checksum.
//! One that cannot be believed is set apart (`hurt`): until a repair nothing reads it or writes to it, and its number and
//! its blocks are not given away. Everything else can be used as before.
//!
//! A check is a repair whose changes stay in memory and are thrown away, so both find the same. The repair goes through
//! the folders from the top: of a damaged folder all entries are kept that can be told, and of a damaged record what can be
//! told of it. Every record says which folder it is in; an entry elsewhere for it is wrong. Whose a file is and who may see
//! it is only believed if the record's checksum holds; or if its folder is of the same account and as private, and there is
//! no other damage that its blocks may come from. Otherwise it goes to the administrator and is private. A file whose access
//! list and labels are lost gets the highest label, and what is in no folder comes to one that only the administrator can
//! open. So a repair never lets anyone see more than before.
//!
//! What is in files is not looked at here, as that takes long on a large volume: reading does it (`checked.rs`). But where a
//! record is damaged, or two name the same blocks, their sums say whose they are.
use super::*;

/// The kind of a record that is in use, and lost.
const LOST: u8 = 0xFF;
/// Why a record is set apart: its blocks may be of something else, or its list of extents is not to be believed.
const SHARES: u8 = 1;
const BAD_LIST: u8 = 2;
/// The attribute that holds a node's label (mandatory access control), and the highest one.
pub const LABEL: &str = "system.label";
pub const LABEL_TOP: &str = "secret";
/// Most blocks that belong to nothing which are read to find the contents of lost folders.
const LOOSE_MAX: usize = 65_536;
/// Most lines a check or repair says.
const LINES: usize = 200;

/// What is wrong and what is done about it. Lines of a check and of a repair are made of the same.
type Said = (String, String);

#[derive(Default)]
struct Mend {
    fix: bool,
    said: Vec<Said>,
    more: usize,
    dirs: u32,
    files: u32,
    /// Blocks that something which is as it should be has, one bit each.
    held: Vec<u8>,
    seen: Vec<bool>,
    /// Blocks that belong to nothing and begin with a folder's entries: the block, and the folder those say they are in.
    /// And the names that are in such blocks.
    loose: Vec<(u32, u32)>,
    names: BTreeMap<u32, (u32, NodeKind, String)>,
    /// There is a block of attributes that belongs to nothing: a damaged record may have had it.
    stray_attrs: bool,
    /// Entries that were removed because what they name is not there: the folder, the kind, the name, and the line about it.
    dropped: Vec<(u32, NodeKind, String, usize)>,
    /// The only damaged record, if all blocks that belong to nothing are its own: so what it says of its blocks is true.
    alone: u32,
    /// Blocks that belonged to nothing and are free now.
    freed: u32,
}

impl Mend {
    fn say(&mut self, what: impl Into<String>, done: impl Into<String>) -> usize {
        if self.said.len() < LINES { self.said.push((what.into(), done.into())); return self.said.len() - 1; }
        self.more += 1;
        usize::MAX
    }
    fn holds(&self, b: u32) -> bool { self.held[b as usize / 8] & 1 << (b % 8) != 0 }
    fn hold(&mut self, e: Extent, on: bool) { for (i, m) in spans(e) { if on { self.held[i] |= m; } else { self.held[i] &= !m; } } }
    /// All that an inode has, or no longer has.
    fn hold_all(&mut self, n: &Inode, on: bool) { for e in all_of(n) { self.hold(e, on); } }
}

/// What came of a damaged record.
enum Kept { Yes(Said), No, Stuck(String) }

/// One entry of a folder as it is found. `bad`: something in it was damaged; the name is empty if it cannot be told.
struct Item { e: DirEntry, bad: bool }

/// The bits of an extent in a map: which byte, and which bits of it.
fn spans(e: Extent) -> impl Iterator<Item = (usize, u8)> {
    let (from, to) = (e.start as usize, e.start as usize + e.len as usize);
    (from / 8..to.div_ceil(8)).map(move |i| {
        let (a, z) = (from.max(i * 8) - i * 8, to.min(i * 8 + 8) - i * 8);
        (i, ((0xFFu16 << a) & !(0xFFu16 << z)) as u8)
    })
}
/// Every block of an inode: its contents, the rest of its list of extents, its attributes.
fn all_of(n: &Inode) -> impl Iterator<Item = Extent> + '_ {
    n.extents.iter().copied().chain([n.overflow, n.attrs].into_iter().filter(|&b| b != 0).map(|start| Extent { start, len: 1 }))
}
fn cut_of(ex: &[Extent]) -> u64 { ex.iter().map(|e| u64::from(e.len)).sum() }

/// The only change of one byte that makes the CRC-32 at `at`, over all before it, hold: where, and what to flip there.
/// (None if there is none, or more than one.)
fn one_byte(b: &[u8], at: usize) -> Option<(usize, u8)> {
    let mut wrong = crc32(&b[..at]) ^ rd32(b, at);
    let mut found = (0..4).find(|i| wrong != 0 && wrong & !(0xFF << (8 * i)) == 0).map(|i| (at + i, (wrong >> (8 * i)) as u8));
    // Every entry of the table has another top byte, so a step of the sum can be taken back.
    let mut top = [0u8; 256];
    for (i, c) in CRC.iter().enumerate() { top[(c >> 24) as usize] = i as u8; }
    for i in (0..at).rev() {
        let d = top[(wrong >> 24) as usize];
        if d != 0 && CRC[d as usize] == wrong {
            if found.is_some() { return None; }
            found = Some((i, d));
        }
        wrong = (wrong ^ CRC[d as usize]) << 8 | u32::from(d);
    }
    found
}

/// The only name that differs from `name` in one byte and has this hash.
fn one_letter(name: &[u8], hash: u32) -> Option<String> {
    const BACK: u32 = 0x359C_449B; // the inverse of the prime of `name_hash`
    let mut before = Vec::with_capacity(name.len());
    let mut h = 0x811C_9DC5u32;
    for &b in name { before.push(h); h = (h ^ u32::from(b)).wrapping_mul(0x0100_0193); }
    let (mut after, mut found) = (hash, None);
    for i in (0..name.len()).rev() {
        let at = after.wrapping_mul(BACK);
        if let Ok(v) = u8::try_from(at ^ before[i]) {
            if v != name[i] {
                if found.is_some() { return None; }
                found = Some((i, v));
            }
        }
        after = at ^ u32::from(name[i]);
    }
    let (i, v) = found?;
    let mut whole = name.to_vec();
    whole[i] = v;
    String::from_utf8(whole).ok().filter(|n| valid_name(n))
}

/// The entry at `i` of a folder, and where the next one begins, if all of it is as it was written.
fn entry_at(raw: &[u8], i: usize) -> Option<(DirEntry, usize)> {
    let head = raw.get(i..i + 10)?;
    let end = i + 10 + head[9] as usize;
    if !(1..=3).contains(&head[8]) || rd32(head, 0) == 0 { return None; }
    let name = core::str::from_utf8(raw.get(i + 10..end)?).ok()?;
    (valid_name(name) && name_hash(name) == rd32(head, 4)).then(|| (DirEntry { ino: rd32(head, 0), kind: NodeKind::from(head[8]), name: name.to_string() }, end))
}

/// The entries of a folder, also those behind a damaged one, and whether some of it cannot be read.
fn read_items(raw: &[u8]) -> (Vec<Item>, bool) {
    let (mut out, mut lost, mut i) = (Vec::new(), false, 0);
    while i < raw.len() {
        if let Some((e, next)) = entry_at(raw, i) { out.push(Item { e, bad: false }); i = next; continue; }
        // Up to the next that is whole, or to the end.
        let next = (i + 1..raw.len()).find(|&j| entry_at(raw, j).is_some()).unwrap_or(raw.len());
        // As long as one entry: then it is that one, and one part of it is damaged.
        if (i + 11..=i + 10 + NAME_MAX).contains(&next) {
            let (hash, name) = (rd32(raw, i + 4), &raw[i + 10..next]);
            let told = core::str::from_utf8(name).ok().filter(|n| valid_name(n));
            // It is what it says if its hash is; or if of the hash itself one byte is wrong.
            let near = |n: &&str| { let d = name_hash(n) ^ hash; (0..4).any(|k| d & !(0xFF << (8 * k)) == 0) };
            let name = told.filter(near).map(ToString::to_string).or_else(|| one_letter(name, hash)).unwrap_or_default();
            out.push(Item { e: DirEntry { ino: rd32(raw, i), kind: NodeKind::from(raw[i + 8]), name }, bad: true });
        } else { lost = true; }
        i = next;
    }
    (out, lost)
}

/// A name for something whose own is lost, which nothing else has.
fn name_for(ino: u32, taken: impl Fn(&str) -> bool) -> String {
    let mut name = format!("inode-{ino}");
    while taken(&name) { name.push('+'); }
    name
}

/// Whether a record is as it was written.
fn sound(b: &[u8]) -> bool { (1..=3).contains(&b[0]) && rd32(b, 124) == crc32(&b[..124]) }

impl<D: BlockDevice> AuraFs<D> {
    fn record(&self, ino: u32) -> &[u8] { &self.itable[ino as usize * INODE_SIZE..(ino as usize + 1) * INODE_SIZE] }
    fn in_use(&self, ino: u32) -> bool { self.itable[ino as usize * INODE_SIZE] != 0 }
    /// Inodes in use that are as they should be.
    pub(super) fn good(&self) -> Vec<u32> { (1..self.sb.inode_count).filter(|i| self.in_use(*i) && !self.hurt.contains_key(i)).collect() }
    fn is_data(&self, e: Extent) -> bool { e.len != 0 && e.start >= self.sb.data_start && u64::from(e.start) + u64::from(e.len) <= self.sb.total }
    /// Whether the size is that of the blocks, and for a folder one that it can have: everything is in one of them only.
    fn fits(&self, n: &Inode, ex: &[Extent]) -> bool {
        cut_of(ex) == n.size.div_ceil(BLOCK as u64) && (n.kind != NodeKind::Dir || n.size <= u64::from(self.sb.inode_count) * (10 + NAME_MAX as u64))
    }
    /// A check, which writes nothing.
    fn dry(&self) -> bool { self.mending == Some(false) }

    /// What was found damaged at the mount, and what became of it. Names nothing: the lines are for the system's log.
    pub fn found(&self) -> &[String] { &self.found }
    /// How many files and folders are set apart until a repair.
    pub fn hurt(&self) -> usize { self.hurt.len() }
    /// The byte of the volume where an inode's record begins (v1 to v3).
    pub fn record_at(&self, ino: u32) -> Option<u64> {
        self.sharing.is_none().then(|| u64::from(self.sb.itable_start) * BLOCK as u64 + u64::from(ino) * INODE_SIZE as u64)
    }
    /// How many blocks of the tables the disk did not give when they were last read: it is failing.
    pub fn unreadable(&self) -> usize { self.dead }
    /// The inodes for which the repairs since the last call had to choose an owner, because whose they were was lost: the
    /// folder's, or the administrator.
    pub fn take_given(&mut self) -> Vec<u32> { core::mem::take(&mut self.given) }

    /// The table and the map as they are read at the mount. A part that the disk does not give is taken as in use.
    pub(super) fn read_tables(&mut self) {
        let mut lost = 0;
        for i in 0..self.sb.bitmap_blocks as usize {
            let part = &mut self.bitmap[i * BLOCK..(i + 1) * BLOCK];
            if self.dev.read_block(self.sb.bitmap_start as u64 + i as u64, part).is_err() { part.fill(0xFF); lost += 1; }
        }
        for i in 0..self.sb.itable_blocks as usize { if !self.read_page(i) { self.unread.insert(i); lost += 1; } }
        if lost > 0 { self.found.push(format!("{lost} block(s) of the tables cannot be read")); }
        self.dead = lost;
        self.committed_bitmap.copy_from_slice(&self.bitmap);
    }
    /// Reads a block of the table. If the disk does not give it, all in it counts as lost.
    fn read_page(&mut self, i: usize) -> bool {
        let read = self.dev.read_block(self.sb.itable_start as u64 + i as u64, &mut self.itable[i * BLOCK..(i + 1) * BLOCK]).is_ok();
        if !read { self.lose_page(i); }
        read
    }
    fn lose_page(&mut self, i: usize) { for r in self.itable[i * BLOCK..(i + 1) * BLOCK].chunks_exact_mut(INODE_SIZE) { r.fill(0); r[0] = LOST; } }
    /// Puts the parts of the table back that were changed and not written, and those that could not be read at the mount.
    pub(super) fn reread(&mut self) -> Result<()> {
        let start = u64::from(self.sb.itable_start);
        let changed: Vec<usize> = self.pending.range(start..start + u64::from(self.sb.itable_blocks)).map(|(b, _)| (b - start) as usize).collect();
        for i in changed { if !self.unread.contains(&i) && !self.read_page(i) { return Err(FsError::Io); } }
        for i in self.unread.clone() { self.lose_page(i); }
        Ok(())
    }

    /// Writes what is staged if it is much: the journal holds only so much at once.
    fn step(&mut self) -> Result<()> {
        if self.dry() { return Ok(()); }
        let cap = (self.sb.journal_blocks as usize).saturating_sub(1).min(JOURNAL_TX_MAX);
        let staged = self.pending.range(..u64::from(self.sb.data_start)).count() + self.bitmap_dirty.len();
        if cap != 0 && staged > cap / 2 || self.pending.len() > 4096 { self.commit()?; }
        Ok(())
    }

    /// Looks at every record and at what it names (at the mount).
    pub(super) fn survey(&mut self) -> Result<()> {
        // Each commit writes the numbers of what is free together with the maps that say so.
        let (free, map_holds) = (self.sb.free_inodes, self.count_free_blocks() == self.sb.free_blocks);
        let (mut mended, before) = (0, self.hurt.len());
        for ino in 1..self.sb.inode_count {
            if self.unread.contains(&(ino as usize / INODES_PER_BLOCK)) { self.hurt.insert(ino, 0); continue; }
            let b = self.record(ino);
            if b.iter().all(|&x| x == 0) { continue; }
            let o = ino as usize * INODE_SIZE;
            if !sound(b) {
                let mut fixed = b.to_vec();
                if let Some((i, d)) = one_byte(b, 124) { fixed[i] ^= d; }
                if sound(&fixed) { self.itable[o..o + INODE_SIZE].copy_from_slice(&fixed); mended += 1; }
                else { self.hurt.insert(ino, 0); if self.itable[o] == 0 { self.itable[o] = LOST; } }
                self.dirty_inode_page(ino);
                self.step()?;
            }
            if self.hurt.contains_key(&ino) { continue; }
            if self.load_lists(ino) != (true, true) || self.decode_inode(self.record(ino)).is_err() { self.hurt.insert(ino, 0); }
        }
        let (_, claimed) = self.claims(map_holds)?;
        // A record that was cleared by the damage is seen by its name only.
        if self.hurt.len() > before || !self.unread.is_empty() || self.count_free_inodes() > free { self.find_gone()?; }
        if self.hurt.contains_key(&ROOT) { self.mend_root()?; }
        if mended > 0 { self.found.push(format!("{mended} record(s) of files or folders had one wrong byte; put right")); }
        if claimed > 0 { self.found.push(format!("{claimed} block(s) in use were marked free; put right")); }
        if !self.hurt.is_empty() { self.found.push(format!("{} file(s) or folder(s) are damaged and cannot be used until `check repair`", self.hurt.len())); }
        Ok(())
    }

    /// Reads the rest of an inode's extents and its attributes into memory. Whether each is there as it should be.
    pub(super) fn load_lists(&mut self, ino: u32) -> (bool, bool) {
        let b = self.record(ino);
        let (count, ovf, attrs) = (rd32(b, 36) as usize, rd32(b, 88), if self.sb.version >= 3 { rd32(b, 108) } else { 0 });
        let mut buf = vec![0u8; BLOCK];
        let mut list = ovf == 0 && count <= DIRECT;
        if ovf != 0 && (DIRECT + 1..=DIRECT + OVERFLOW_MAX).contains(&count) && self.is_data(Extent { start: ovf, len: 1 }) && self.fetch(u64::from(ovf), &mut buf).is_ok() {
            let holds = |b: &[u8]| [0, crc32(&b[..BLOCK - 4]).max(1)].contains(&rd32(b, BLOCK - 4)) && rd32(b, 0) as usize == count - DIRECT;
            list = holds(&buf) || self.mend_block(ovf, &mut buf, &holds);
            if list { self.ovf.insert(ovf, (0..count - DIRECT).map(|k| Extent { start: rd32(&buf, 4 + k * 8), len: rd32(&buf, 8 + k * 8) }).collect()); }
        }
        let mut told = attrs == 0;
        if attrs != 0 && self.is_data(Extent { start: attrs, len: 1 }) && self.fetch(u64::from(attrs), &mut buf).is_ok() {
            let holds = |b: &[u8]| Attrs::decode(b).is_ok();
            told = holds(&buf) || self.mend_block(attrs, &mut buf, &holds);
            if told { if let Ok(a) = Attrs::decode(&buf) { self.attr_map.insert(attrs, a); } }
        }
        (list, told)
    }
    /// Puts one wrong byte of a block right that ends in its checksum. It is written where it is: whatever a power cut
    /// leaves of that differs from what it should be in that one byte at most.
    fn mend_block(&mut self, at: u32, b: &mut [u8], holds: &dyn Fn(&[u8]) -> bool) -> bool {
        let Some((i, d)) = one_byte(b, BLOCK - 4) else { return false };
        b[i] ^= d;
        if !holds(b) { return false; }
        if !self.dry() {
            self.mark_move_mutation();
            if self.dev.write_block(u64::from(at), b).is_err() { self.move_epoch = None; }
        }
        true
    }

    /// Gives every block to the inode that has it. Two that have the same one are both set apart, as nobody can say whose
    /// it is; but a record has a checksum, and lists of extents of earlier versions have none, so of those two the list is
    /// wrong. `map_holds`: so it is where it names blocks that are free. Returns who has what, and how many blocks in use
    /// were marked free.
    fn claims(&mut self, map_holds: bool) -> Result<(Vec<u8>, u32)> {
        let mut held = vec![0u8; self.bitmap.len()];
        // What two records have, and what a list has and something else.
        let (mut both, mut by_list): (Vec<u8>, Vec<u8>) = (Vec::new(), Vec::new());
        fn mark(held: &mut [u8], twice: &mut Vec<u8>, e: Extent) {
            for (i, m) in spans(e) {
                if held[i] & m != 0 {
                    if twice.is_empty() { *twice = vec![0; held.len()]; }
                    twice[i] |= held[i] & m;
                }
                held[i] |= m;
            }
        }
        let touches = |twice: &[u8], e: Extent| !twice.is_empty() && spans(e).any(|(i, m)| twice[i] & m != 0);
        let mut listed = Vec::new();
        for ino in self.good() {
            let Ok(n) = self.inode_header(ino) else { self.hurt.insert(ino, 0); continue };
            if !all_of(&n).all(|e| self.is_data(e)) || !self.fits(&n, &n.extents) { self.hurt.insert(ino, 0); continue; }
            let direct = n.extents.len().min(DIRECT);
            for e in n.extents[..direct].iter().copied().chain(all_of(&n).skip(n.extents.len())) { mark(&mut held, &mut both, e); }
            if n.extents.len() > DIRECT { listed.push(ino); }
        }
        let mut wrong = Vec::new();
        for &ino in &listed {
            let Ok(n) = self.inode_header(ino) else { continue };
            if n.extents[DIRECT..].iter().any(|&e| spans(e).any(|(i, m)| self.bitmap[i] & m != m)) {
                if map_holds { wrong.push((ino, n.overflow)); continue; }
                // Is it the map that is wrong? With a checksum the list is right.
                let mut b = vec![0u8; BLOCK];
                if self.fetch(u64::from(n.overflow), &mut b).is_err() || rd32(&b, BLOCK - 4) == 0 { self.hurt.insert(ino, SHARES); continue; }
            }
            for &e in &n.extents[DIRECT..] { mark(&mut held, &mut by_list, e); }
        }
        if !both.is_empty() || !by_list.is_empty() {
            for ino in self.good() {
                let Ok(n) = self.inode_header(ino) else { continue };
                let direct = n.extents.len().min(DIRECT);
                if n.extents[direct..].iter().any(|&e| touches(&by_list, e) || touches(&both, e)) { wrong.push((ino, n.overflow)); }
                if n.extents[..direct].iter().copied().chain(all_of(&n).skip(n.extents.len())).any(|e| touches(&both, e)) { self.hurt.insert(ino, SHARES); }
            }
        }
        for (ino, list) in wrong { *self.hurt.entry(ino).or_default() |= BAD_LIST; self.ovf.remove(&list); }
        // Once more, now that it is known who is to be believed.
        held.fill(0);
        for e in [Extent { start: 0, len: self.sb.data_start }, Extent { start: self.sb.total as u32, len: (self.bitmap.len() * 8 - self.sb.total as usize) as u32 }] { for (i, m) in spans(e) { held[i] |= m; } }
        for ino in self.good() { if let Ok(n) = self.inode_header(ino) { for e in all_of(&n) { for (i, m) in spans(e) { held[i] |= m; } } } }
        // What is set apart keeps its blocks until a repair, if what it says of them is as it was written.
        let mut used = held.clone();
        for ino in self.hurt.keys() { if sound(self.record(*ino)) { for e in self.claimed_by(*ino) { for (i, m) in spans(e) { used[i] |= m; } } } }
        let mut claimed = 0;
        for i in 0..used.len() {
            let free = used[i] & !self.bitmap[i];
            if free != 0 { claimed += free.count_ones(); for k in 0..8 { if free & 1 << k != 0 { self.set_bit((i * 8 + k) as u32, true); } } }
            if i % BLOCK == BLOCK - 1 { self.step()?; }
        }
        Ok((held, claimed))
    }

    /// The blocks that a damaged record names, as far as there are such.
    fn claimed_by(&self, ino: u32) -> Vec<Extent> {
        let b = self.record(ino);
        (0..(rd32(b, 36) as usize).min(DIRECT)).map(|i| Extent { start: rd32(b, 40 + i * 8), len: rd32(b, 44 + i * 8) })
            .chain([rd32(b, 88), if self.sb.version >= 3 { rd32(b, 108) } else { 0 }].map(|start| Extent { start, len: 1 }))
            .chain(self.ovf.get(&rd32(b, 88)).into_iter().flatten().copied()).filter(|&e| self.is_data(e)).collect()
    }

    /// Finds the records that a folder names and that are empty. Their numbers must not be given to something new.
    fn find_gone(&mut self) -> Result<()> {
        for d in self.good() {
            let Ok(n) = self.inode_header(d) else { continue };
            if n.kind != NodeKind::Dir { continue; }
            for it in read_items(&self.read_torn(&n).0).0 {
                if it.bad || it.e.ino >= self.sb.inode_count || self.in_use(it.e.ino) { continue; }
                self.itable[it.e.ino as usize * INODE_SIZE] = LOST;
                self.hurt.insert(it.e.ino, 0);
                self.dirty_inode_page(it.e.ino);
                self.step()?;
            }
        }
        Ok(())
    }

    /// The top folder is needed for all others, so it is put right at the mount, or the volume is not opened.
    fn mend_root(&mut self) -> Result<()> {
        // A part of the table that the disk does not give now may be there the next time.
        if self.unread.contains(&0) { return Err(FsError::Io); }
        let mut m = Mend { fix: true, held: self.claims(false)?.0, ..Mend::default() };
        self.find_loose(&mut m);
        let Kept::Yes((what, done)) = self.recover(&mut m, ROOT, NodeKind::Dir, ROOT)? else { return Err(FsError::Corrupt) };
        // Without what was in it, it is of no use, unless there is nothing.
        if self.read_items_of(ROOT)?.0.is_empty() && (2..self.sb.inode_count).any(|i| self.in_use(i)) { return Err(FsError::Corrupt); }
        self.found.push(format!("of the top folder, {what}; {done}"));
        Ok(())
    }

    /// What a folder holds; parts that the disk does not give are zero. Whether all was there.
    fn read_torn(&mut self, n: &Inode) -> (Vec<u8>, bool) {
        let (mut out, mut whole) = (Vec::new(), true);
        for b in n.extents.iter().flat_map(|e| e.start..e.start + e.len) {
            let mut buf = vec![0u8; BLOCK];
            if self.fetch(u64::from(b), &mut buf).is_err() { buf.fill(0); whole = false; }
            out.extend_from_slice(&buf);
        }
        out.truncate(n.size as usize);
        (out, whole)
    }
    fn read_items_of(&mut self, d: u32) -> Result<(Vec<Item>, bool)> {
        let n = self.inode_header(d)?;
        let (raw, whole) = self.read_torn(&n);
        let (items, lost) = read_items(&raw);
        Ok((items, lost || !whole))
    }

    /// Consistency check (fsck): what [`repair`](Self::repair) would find, and nothing is written.
    pub fn check(&mut self) -> Result<CheckReport> {
        if self.sharing.is_some() { return self.check_shared(); }
        if self.io_failed { return Err(FsError::Io); }
        let (hurt, sb, cookie, map) = (self.hurt.clone(), self.sb.clone(), self.move_cookie, self.committed_bitmap.clone());
        self.edit_changes.clear();
        self.mending = Some(false);
        let r = self.mend(false);
        self.edit_changes.clear();
        let changed = !self.pending.is_empty() || !self.bitmap_dirty.is_empty() || !hurt.is_empty();
        (self.hurt, self.sb, self.move_cookie, self.committed_bitmap, self.mending) = (hurt, sb, cookie, map, None);
        if changed && self.discard_edit().is_err() { self.io_failed = true; }
        self.given.clear();
        // A check may have reloaded damaged/unreadable metadata into RAM even
        // though no disk write was intended. Do not trust an earlier proof.
        let m = match r {
            Ok(m) => m,
            Err(e) => { self.mark_move_mutation(); return self.move_io_result(Err(e)); }
        };
        if !m.said.is_empty() || m.more > 0 { self.mark_move_mutation(); }
        let mut errors: Vec<String> = m.said.into_iter().map(|(what, _)| what).collect();
        if m.more > 0 { errors.push(format!("and {} more", m.more)); }
        Ok(CheckReport { dirs: m.dirs, files: m.files, blocks_used: m.held.iter().map(|b| u64::from(b.count_ones())).sum::<u64>() - (self.bitmap.len() as u64 * 8 - self.sb.total), errors })
    }

    /// Repairs what [`check`](Self::check) finds on a mounted volume (admin; v1 to v3). Entries that name nothing are
    /// removed; what no folder names goes back to the folder that it says it is in, or to `/lost+found`; the map of what is in use is made anew. Returns what was
    /// done. A large repair is written in several steps, each of which leaves a volume that is better than before.
    pub fn repair(&mut self, c: &Cred) -> Result<Vec<String>> {
        if !c.admin { return Err(FsError::Denied); }
        // Repair rebuilds the allocation map; held or incoming file blocks
        // may be absent from that map while still owned by a live handle.
        if !self.holds.is_empty() || !self.fresh.is_empty() { return Err(FsError::Busy); }
        if self.sharing.is_some() { return Err(FsError::Unsupported); }
        self.mending = Some(true);
        let r = self.edit(|fs| fs.mend(true));
        self.mending = None;
        if r.is_err() && !self.io_failed {
            // Some of it may be written already: what is damaged is found anew.
            self.hurt.clear();
            self.unread.clear();
            self.found.clear();
            self.read_tables();
            self.survey()?;
            self.commit()?;
        }
        let m = r?;
        self.found.clear();
        let mut out: Vec<String> = m.said.into_iter().map(|(what, done)| if done.is_empty() { format!("NOT REPAIRED: {what}") } else { format!("{what}; {done}") }).collect();
        if m.more > 0 { out.push(format!("and {} more", m.more)); }
        Ok(out)
    }

    fn mend(&mut self, fix: bool) -> Result<Mend> {
        let mut m = Mend { fix, seen: vec![false; self.sb.inode_count as usize], ..Mend::default() };
        self.read_again(&mut m)?;
        let claimed;
        (m.held, claimed) = self.claims(false)?;
        if claimed > 0 { m.say(format!("{claimed} block(s) in use are marked free"), "put right"); }
        if !self.hurt.is_empty() { self.find_loose(&mut m); }
        if let (1, Some(&ino)) = (self.hurt.len(), self.hurt.keys().next()) {
            self.load_lists(ino);
            let mut all = m.held.clone();
            for e in self.claimed_by(ino) { for (i, k) in spans(e) { all[i] |= k; } }
            if all == self.bitmap { m.alone = ino; }
        }
        m.seen[ROOT as usize] = true;
        self.mend_tree(&mut m, ROOT, String::from("/"))?;
        self.mend_orphans(&mut m)?;
        self.mend_map(&mut m)?;
        Ok(m)
    }

    /// The parts of the table that could not be read at the mount: some can be read now, the others are written anew.
    fn read_again(&mut self, m: &mut Mend) -> Result<()> {
        for i in self.unread.clone() {
            if self.read_page(i) {
                m.say("a part of the table of files could not be read, and now it can", "read");
                if m.fix { self.unread.remove(&i); }
                for ino in (i * INODES_PER_BLOCK) as u32..((i + 1) * INODES_PER_BLOCK) as u32 {
                    if ino == 0 || ino >= self.sb.inode_count { continue; }
                    let free = self.record(ino).iter().all(|&b| b == 0);
                    if !free && !self.in_use(ino) { self.itable[ino as usize * INODE_SIZE] = LOST; }
                    if free || sound(self.record(ino)) && self.load_lists(ino) == (true, true) && self.decode_inode(self.record(ino)).is_ok() { self.hurt.remove(&ino); }
                }
                continue;
            }
            m.say("a part of the table of files cannot be read", "written anew");
            if m.fix { self.unread.remove(&i); }
        }
        Ok(())
    }

    /// Looks through the blocks that are in use and belong to nothing: what damaged records had is among them.
    fn find_loose(&mut self, m: &mut Mend) {
        let mut buf = vec![0u8; BLOCK];
        let mut left = LOOSE_MAX;
        // Attributes that a damaged record still names are that one's.
        let named: BTreeSet<u32> = self.hurt.keys().map(|&i| rd32(self.record(i), 108)).collect();
        for b in self.sb.data_start..self.sb.total as u32 {
            if m.holds(b) || !self.bit(b) { continue; }
            // Not all of them are looked at: then some may well be of attributes.
            if left == 0 { m.stray_attrs = true; break; }
            left -= 1;
            if self.fetch(u64::from(b), &mut buf).is_err() { continue; }
            if buf[..4] == ATTR_MAGIC && !named.contains(&b) && (Attrs::decode(&buf).is_ok() || one_byte(&buf, BLOCK - 4).is_some()) { m.stray_attrs = true; }
            // The most of what it names says which folder this was.
            let (items, mut of) = (read_items(&buf).0, BTreeMap::<u32, u32>::new());
            for i in items.iter().filter(|i| !i.bad) { if let Ok(n) = self.inode_header(i.e.ino) { *of.entry(n.parent).or_default() += 1; } }
            let Some((&dir, _)) = of.iter().max_by_key(|x| x.1) else { continue };
            if entry_at(&buf, 0).is_some() { m.loose.push((b, dir)); }
            for i in items.into_iter().filter(|i| !i.bad) { m.names.insert(i.e.ino, (dir, i.e.kind, i.e.name)); }
        }
    }

    /// What a folder held whose record is lost, if it can be found: its extent, and its size.
    fn find_folder(&mut self, m: &mut Mend, ino: u32) -> Option<(Extent, u64)> {
        let mut best: Option<(Extent, u64, usize)> = None;
        for start in m.loose.iter().filter(|l| l.1 == ino).map(|l| l.0).collect::<Vec<_>>() {
            let (mut raw, mut len, mut end, mut names) = (Vec::new(), 0, 0, 0);
            loop {
                let b = start + len;
                let mut buf = vec![0u8; BLOCK];
                if u64::from(b) >= self.sb.total || m.holds(b) || !self.bit(b) || self.fetch(u64::from(b), &mut buf).is_err() { break; }
                raw.extend_from_slice(&buf);
                len += 1;
                while let Some((_, next)) = entry_at(&raw, end) { end = next; names += 1; }
                // It goes on in the next block if an entry is cut off here, or ends with the block.
                let rest = &raw[end..];
                if rest.iter().all(|&b| b == 0) && !rest.is_empty() || rest.len() > 10 + NAME_MAX { break; }
            }
            let len = end.div_ceil(BLOCK) as u32;
            if len > 0 && best.is_none_or(|b| names > b.2) { best = Some((Extent { start, len }, end as u64, names)); }
        }
        best.map(|(e, size, _)| (e, size))
    }

    /// Makes of a damaged record what can be made of it, for the entry of folder `dir` that says it is of `kind`.
    fn recover(&mut self, m: &mut Mend, ino: u32, kind: NodeKind, dir: u32) -> Result<Kept> {
        let b = self.record(ino).to_vec();
        let certain = sound(&b);
        let why = self.hurt.get(&ino).copied().unwrap_or(0);
        // Two have the same block, and nobody can say whose it is.
        let shares = why & SHARES != 0;
        let real = |k: u8| (1..=3).contains(&k);
        let kind = if certain || !real(kind as u8) && real(b[0]) { NodeKind::from(b[0]) } else if real(kind as u8) { kind } else { NodeKind::File };
        let home = if ino == ROOT { None } else { Some(self.inode_header(dir)?) };
        let mut n = self.decode_loosely(&b, kind, dir);
        let (list, told) = if b[0] == LOST && b[1..].iter().all(|&x| x == 0) { (false, true) } else { self.load_lists(ino) };
        let mut what = String::from(if certain { "" } else { "its record is damaged" });
        let mut done = String::from(if certain { "" } else { "put right as far as it can be told" });
        fn also(to: &mut String, s: &str) { if !to.is_empty() { to.push_str(", and "); } to.push_str(s); }

        // Where its contents are.
        let count = rd32(&b, 36) as usize;
        let (mut lost, mut short) = (b[0] == LOST && count == 0, false);
        let mut ex: Vec<Extent> = (0..count.min(DIRECT)).map(|i| Extent { start: rd32(&b, 40 + i * 8), len: rd32(&b, 44 + i * 8) }).collect();
        if count > DIRECT {
            match self.ovf.get(&n.overflow).filter(|_| list && why & BAD_LIST == 0) {
                Some(rest) => ex.extend_from_slice(rest),
                None => {
                    // The first extents are in the record. Of what is sealed or packed a part is of no use.
                    n.overflow = 0;
                    n.size = n.size.min(cut_of(&ex) * BLOCK as u64);
                    lost |= n.flags & (F_ENCRYPTED | F_COMPRESSED) != 0;
                    short = true;
                }
            }
        } else { n.overflow = 0; }
        lost |= !ex.iter().all(|&e| self.is_data(e));
        if !lost && !self.fits(&n, &ex) {
            // The length is wrong, or something else is: with sums the blocks say where the file ends.
            n.size = cut_of(&ex) * BLOCK as u64;
            lost = certain || n.kind != NodeKind::File || n.size == 0 || !self.sums_files() || cut_of(&ex) > self.sb.total || !self.prove(ino, &mut n, &ex, false);
        }
        // Of a record that cannot be believed only what nobody else has, and what is in use.
        lost |= !certain && !lost && ex.iter().any(|&e| spans(e).any(|(i, k)| m.held[i] & k != 0 || self.bitmap[i] & k != k));
        if n.kind == NodeKind::Dir && !lost && !certain && n.size > 0 {
            n.extents = ex.clone();
            lost = !read_items(&self.read_torn(&n).0).0.iter().any(|i| !i.bad);
        }
        if lost {
            if n.kind != NodeKind::Dir { return Ok(Kept::No); }
            // Its contents may be found without it, and else what says that it was in it comes back.
            (ex, n.size) = match self.find_folder(m, ino) { Some((e, size)) => (vec![e], size), None => (Vec::new(), 0) };
            if ex.is_empty() && ino != ROOT && !(2..self.sb.inode_count).any(|i| self.in_use(i) && rd32(self.record(i), 92) == ino) { return Ok(Kept::No); }
            n.overflow = 0;
        } else if short {
            also(&mut what, "where the rest of it is cannot be read");
            also(&mut done, &format!("its first {} KiB kept", n.size.div_ceil(1024)));
        }

        // Blocks with sums say whether they are its own.
        let proven = !lost && n.kind == NodeKind::File && n.size > 0 && self.sums_files() && (!certain || n.flags & F_CHECKED != 0) && self.prove(ino, &mut n, &ex, certain);

        // Whose it is, and who may see it.
        if let Some(home) = home.as_ref().filter(|_| !certain || shares && !proven && n.kind != NodeKind::Dir) {
            let blank = b[0] == LOST || n.kind == NodeKind::Dir && lost;
            // Its blocks may be of something else that is lost.
            let doubt = !proven && (shares || n.kind != NodeKind::Dir && (m.alone != ino || rd32(&b, 92) != dir));
            if blank || doubt || n.owner != home.owner || n.sphere != home.sphere {
                if blank { n.owner = home.owner; } else if (doubt || n.owner != home.owner) && n.flags & F_ENCRYPTED == 0 { n.owner = ADMIN_UID; }
                n.sphere = Sphere::Private;
                // (Also if it is as its folder now: that may be damaged too, and get its own back.)
                self.given.push(ino);
                if home.sphere != Sphere::Private || n.owner != home.owner {
                    also(&mut done, if n.owner == ADMIN_UID { "it is the administrator's and private now" } else { "it is private now" });
                }
            }
        }
        if ino == ROOT { (n.owner, n.sphere, n.parent) = (ADMIN_UID, Sphere::System, ROOT); }
        // Its access list and labels, if it had any: a record that cannot be believed may name them, or some may belong to
        // nothing else.
        let (own, mut label) = (core::mem::take(&mut n.attrs), false);
        let there = own != 0 && told && self.attr_map.contains_key(&own) && !m.holds(own);
        if there { n.attrs = own; }
        else if self.sb.version >= 3 && if certain { own != 0 } else { m.stray_attrs || self.is_data(Extent { start: own, len: 1 }) && !m.holds(own) && self.bit(own) } {
            // (Those of the top folder say how much each account may have.)
            label = ino != ROOT;
            also(&mut what, "its access list and labels are lost");
            also(&mut done, if label { "it has the highest label until the administrator gives it another" } else { "the limits of accounts are gone" });
        }

        // What is packed has to open. And it is never private, so then it is unpacked, to other blocks.
        let mut body = None;
        if n.flags & F_COMPRESSED != 0 && (!certain || n.sphere == Sphere::Private) {
            n.extents.clone_from(&ex);
            let Ok(plain) = self.read_plain(ino, &n) else { return Ok(Kept::No) };
            if n.sphere == Sphere::Private { ex.clear(); (body, n.overflow, n.flags, n.logical_size) = (Some(plain), 0, 0, 0); }
            n.extents.clear();
        }

        // Its blocks. Those that another has too are copied.
        if n.attrs != 0 { m.hold(Extent { start: n.attrs, len: 1 }, true); }
        let kept_list = n.overflow != 0 && !m.holds(n.overflow);
        if kept_list { m.hold(Extent { start: n.overflow, len: 1 }, true); }
        let mut copies = 0;
        let mut pieces: Vec<Extent> = Vec::with_capacity(ex.len());
        let mut room = true;
        for &e in &ex {
            if spans(e).all(|(i, k)| m.held[i] & k == 0) { m.hold(e, true); pieces.push(e); continue; }
            for from in e.start..e.start + e.len {
                let mut b = from;
                if m.holds(from) {
                    let Some(new) = self.with_room(m, |fs| Ok(fs.alloc_blocks(1)?[0].start))? else { room = false; break };
                    let mut buf = vec![0u8; BLOCK];
                    // What the disk does not give is zero in the copy.
                    if self.fetch(u64::from(from), &mut buf).is_err() { buf.fill(0); }
                    // It is free until the record is written that names it.
                    if m.fix {
                        self.mark_move_mutation();
                        let result = self.dev.write_block(u64::from(new), &buf);
                        self.move_io_result(result)?;
                    } else if n.kind == NodeKind::Dir { self.stage(u64::from(new), buf); }
                    (b, copies) = (new, copies + 1);
                }
                m.hold(Extent { start: b, len: 1 }, true);
                match pieces.last_mut() { Some(l) if l.start + l.len == b => l.len += 1, _ => pieces.push(Extent { start: b, len: 1 }) }
            }
        }
        if copies > 0 { also(&mut what, &format!("{copies} of its blocks belong to another file too")); also(&mut done, "copied"); }
        n.extents = pieces;
        // What was handed out for it by then belongs to nothing, and is free again at the end.
        let stuck = |m: &mut Mend, n: &Inode| { m.hold_all(n, false); Ok(Kept::Stuck(String::from("there is no room for a repair"))) };
        if !room { return stuck(m, &n); }
        if n.extents.len() <= DIRECT || copies > 0 || !kept_list {
            if n.extents.len() > DIRECT + OVERFLOW_MAX { return stuck(m, &n); }
            if kept_list { m.hold(Extent { start: n.overflow, len: 1 }, false); }
            n.overflow = 0;
            if n.extents.len() > DIRECT {
                let Some(at) = self.with_room(m, |fs| Ok(fs.alloc_blocks(1)?[0].start))? else { return stuck(m, &n) };
                self.stage_list(at, &n.extents);
                m.hold(Extent { start: at, len: 1 }, true);
                n.overflow = at;
            }
        }
        if label {
            let Some(at) = self.with_room(m, |fs| Ok(fs.alloc_blocks(1)?[0].start))? else { return stuck(m, &n) };
            let a = Attrs { acl: Vec::new(), xattrs: vec![(LABEL.to_string(), LABEL_TOP.as_bytes().to_vec())] };
            let blk = a.encode()?;
            self.stage(u64::from(at), blk);
            self.attr_map.insert(at, a);
            m.hold(Extent { start: at, len: 1 }, true);
            n.attrs = at;
        }
        if let Some(body) = body {
            let (from, to) = (n.clone(), &mut n);
            if self.with_room(m, |fs| { to.clone_from(&from); let body = fs.with_sums(ino, to, body.clone())?; fs.write_data(ino, to, &body) })?.is_none() { return stuck(m, &from); }
            m.hold_all(&n, true);
        }
        self.put_inode(ino, &n)?;
        let whole = self.decode_inode(self.record(ino)).is_ok();
        if !whole { m.hold_all(&n, false); return Ok(Kept::No); }
        self.hurt.remove(&ino);
        if what.is_empty() { what.push_str(if proven { "something else has its blocks too" } else if shares { "its blocks may be of something else too" } else { "its record is damaged" }); }
        if done.is_empty() { done.push_str("put right"); }
        Ok(Kept::Yes((what, done)))
    }

    /// Whether all blocks of a file are its own, by their sums (`checked.rs`). In a damaged record this puts right what they
    /// tell: how the file is stored, its stamp, where its last block ends, and the sums of that one.
    fn prove(&mut self, ino: u32, n: &mut Inode, ex: &[Extent], certain: bool) -> bool {
        let count = n.size.div_ceil(BLOCK as u64);
        let mut stamp = certain.then_some(n.stamp);
        let (mut all, mut last) = (true, None);
        let mut buf = vec![0u8; BLOCK];
        for (k, b) in (0..count as u32).zip(ex.iter().flat_map(|e| e.start..e.start + e.len)) {
            let ends = u64::from(k) + 1 == count;
            let mut len = if ends { (n.size - u64::from(k) * BLOCK as u64) as usize } else { BLOCK };
            if self.fetch(u64::from(b), &mut buf).is_err() { all = false; continue; }
            if stamp.is_none() { stamp = checked::stamp_of(ino, k, &buf[..len]); }
            let mut holds = false;
            if let Some(of) = stamp.map(|stamp| checked::Of { ino, stamp }) {
                holds = checked::hold(of, k, &mut buf[..len]).is_ok();
                if ends && !holds && !certain {
                    let exact = |len: usize| checked::sums_of(&buf[..len]) == Ok(checked::sums(of, k, &buf[..len - checked::SUMS]));
                    if let Some(l) = (checked::SUMS + 1..=BLOCK).find(|&l| exact(l)) { (len, holds) = (l, true); n.size = u64::from(k) * BLOCK as u64 + l as u64; }
                }
                if ends && holds { last = checked::sums_of(&buf[..len]).ok(); }
            }
            all &= holds;
        }
        let Some(stamp) = stamp else { return false };
        n.flags = n.flags & !(F_ENCRYPTED | F_CHUNKED) | F_CHECKED;
        n.stamp = stamp;
        if let Some(s) = last { n.sums = s; }
        all
    }

    /// What a record says, as far as it can be so.
    fn decode_loosely(&self, b: &[u8], kind: NodeKind, dir: u32) -> Inode {
        let certain = sound(b);
        let mut n = Inode::blank(kind, Sphere::from(b[1]), rd32(b, 4), dir, self.clock);
        (n.size, n.flags, n.overflow) = (rd64(b, 8), rd16(b, 2) & F_FORM, rd32(b, 88));
        if b[0] != LOST { (n.ctime, n.mtime) = (rd64(b, 16), rd64(b, 24)); if !certain { (n.ctime, n.mtime) = (n.ctime.min(self.clock), n.mtime.min(self.clock)); } }
        if !certain && b[1] > Sphere::System as u8 { n.sphere = Sphere::Private; }
        if n.kind != NodeKind::File { n.flags = 0; }
        if n.flags & F_ENCRYPTED != 0 { n.sphere = Sphere::Private; }
        if self.sb.version >= 3 { (n.logical_size, n.attrs) = (rd64(b, 96), rd32(b, 108)); }
        if n.flags & F_COMPRESSED == 0 { n.logical_size = 0; }
        if n.flags & F_CHECKED != 0 { (n.stamp, n.sums) = (rd32(b, 112), rd64(b, 116)); }
        n
    }

    /// Goes through a folder and all below it.
    fn mend_tree(&mut self, m: &mut Mend, dir: u32, path: String) -> Result<()> {
        let mut todo = vec![(dir, path)];
        while let Some((d, at)) = todo.pop() {
            m.dirs += 1;
            let (items, lost) = self.read_items_of(d)?;
            if lost { m.say(format!("{at}: some of its entries cannot be read"), "the others kept"); }
            let mut changed = lost;
            let names: BTreeSet<String> = items.iter().filter(|i| !i.bad).map(|i| i.e.name.clone()).collect();
            let (mut taken, mut keep) = (BTreeSet::new(), Vec::with_capacity(items.len()));
            for Item { mut e, bad } in items {
                let mut p = if e.name.is_empty() { format!("an entry of {at}") } else { normalize(&at, &e.name) };
                let gone = e.ino == 0 || e.ino >= self.sb.inode_count || !self.in_use(e.ino);
                // What says that it is in another folder is there, or will be.
                let up = if gone { d } else { rd32(self.record(e.ino), 92) };
                if gone || m.seen[e.ino as usize] || up != d && (sound(self.record(e.ino)) || self.names(up, e.ino)) {
                    let line = m.say(format!("{p}: what it names is {}", if gone { "not there (a free inode)" } else { "not of this folder" }), "removed");
                    m.dropped.push((d, e.kind, e.name, line));
                    changed = true;
                    continue;
                }
                let twice = !e.name.is_empty() && (taken.contains(&e.name) || bad && names.contains(&e.name));
                if twice || e.name.is_empty() {
                    e.name = m.names.get(&e.ino).filter(|x| x.0 == d && !names.contains(&x.2) && !taken.contains(&x.2)).map(|x| x.2.clone())
                        .unwrap_or_else(|| name_for(e.ino, |n| names.contains(n) || taken.contains(n)));
                    m.say(format!("{p}: its name is {}", if twice { "another entry's too" } else { "damaged" }), format!("called {} now", e.name));
                    p = normalize(&at, &e.name);
                    changed = true;
                } else if bad { m.say(format!("{p}: its entry is damaged"), "put right"); changed = true; }
                taken.insert(e.name.clone());
                m.seen[e.ino as usize] = true;
                if self.hurt.contains_key(&e.ino) {
                    match self.recover(m, e.ino, e.kind, d)? {
                        Kept::Yes((what, done)) => { m.say(format!("{p}: {what}"), done); }
                        Kept::No => {
                            let line = m.say(format!("{p}: its record is damaged, and what was in it cannot be told"), "removed");
                            m.dropped.push((d, e.kind, e.name, line));
                            self.clear(e.ino)?;
                            changed = true;
                            continue;
                        }
                        Kept::Stuck(why) => { m.say(format!("{p} is damaged, and {why}"), ""); keep.push(e); continue; }
                    }
                }
                let n = self.inode_header(e.ino)?;
                if e.kind != n.kind {
                    if !bad { m.say(format!("{p}: it is of another kind than its folder says"), "corrected"); }
                    (e.kind, changed) = (n.kind, true);
                }
                if n.kind == NodeKind::Dir { todo.push((e.ino, p)); } else { self.mend_file(m, e.ino, &n, &p); }
                keep.push(e);
            }
            if changed { self.write_folder(m, d, &at, &keep)?; }
            self.step()?;
        }
        Ok(())
    }
    fn mend_file(&mut self, m: &mut Mend, ino: u32, n: &Inode, p: &str) {
        m.files += 1;
        // (With sums it is for whoever reads all files to say that.)
        if n.flags & F_COMPRESSED != 0 && n.flags & F_CHECKED == 0 && self.read_plain(ino, n).is_err() { m.say(format!("{p}: its packed contents are damaged, and can only be removed"), ""); }
    }
    /// Gives up a record.
    fn clear(&mut self, ino: u32) -> Result<()> { self.hurt.remove(&ino); self.free_inode(ino) }

    /// Whether folder `d` is one, and has an entry for `ino`.
    fn names(&mut self, d: u32, ino: u32) -> bool {
        if d == 0 || d >= self.sb.inode_count || !self.inode_header(d).is_ok_and(|n| n.kind == NodeKind::Dir) { return false; }
        self.read_items_of(d).is_ok_and(|(items, _)| items.iter().any(|i| i.e.ino == ino))
    }

    /// What no folder names: back to the folder that it says it is in, or to `/lost+found`.
    fn mend_orphans(&mut self, m: &mut Mend) -> Result<()> {
        let left: BTreeSet<u32> = (2..self.sb.inode_count).filter(|&i| self.in_use(i) && !m.seen[i as usize]).collect();
        // First those that are not in another of them: with a folder comes all that is in it.
        let (within, top): (Vec<u32>, Vec<u32>) = left.iter().copied().partition(|&o| { let up = rd32(self.record(o), 92); !self.hurt.contains_key(&o) && up != o && left.contains(&up) });
        // How many of each kind each folder misses.
        let mut missed: BTreeMap<(u32, u8), u32> = BTreeMap::new();
        for &o in &left { if !self.hurt.contains_key(&o) { *missed.entry((rd32(self.record(o), 92), self.record(o)[0])).or_default() += 1; } }
        // The folders that get something, which are written at the end: their paths, and what is in them.
        let mut into: BTreeMap<u32, (String, Vec<DirEntry>, BTreeSet<String>)> = BTreeMap::new();
        let mut cleared = 0;
        for o in top.into_iter().chain(within) {
            if m.seen[o as usize] { continue; }
            m.seen[o as usize] = true;
            let up = rd32(self.record(o), 92);
            let up = if m.seen.get(up as usize) == Some(&true) && up != o && self.inode_header(up).is_ok_and(|n| n.kind == NodeKind::Dir) { up } else { 0 };
            let mut said = None;
            if self.hurt.contains_key(&o) {
                let kind = if m.loose.iter().any(|l| l.1 == o) { NodeKind::Dir } else { NodeKind::from(self.record(o)[0]) };
                match self.recover(m, o, kind, if up == 0 { ROOT } else { up })? {
                    // An empty file without a name is nothing.
                    Kept::Yes(s) if self.inode_header(o)?.size > 0 || self.inode_header(o)?.kind == NodeKind::Dir => said = Some(s),
                    Kept::Stuck(why) => { m.say(format!("inode {o} is damaged and in no folder, and {why}"), ""); continue; }
                    _ => {
                        if let Ok(n) = self.inode_header(o) { m.hold_all(&n, false); }
                        self.clear(o)?;
                        cleared += 1;
                        continue;
                    }
                }
            }
            let mut n = self.inode_header(o)?;
            let mut d = up;
            if d == 0 {
                // The folder for what no other names, made if there is none. Something else may have the name. What was in
                // a private folder may be public itself, so this one is private.
                self.open_folder(&mut into, ROOT)?;
                let Some((_, ents, names)) = into.get_mut(&ROOT) else { continue };
                let mut name = String::from("lost+found");
                while let Some(e) = ents.iter().find(|e| e.name == name && e.kind != NodeKind::Dir) { name = format!("{}+", e.name); }
                d = match ents.iter().find(|e| e.name == name) {
                    Some(e) => {
                        let ino = e.ino;
                        let mut l = self.inode_header(ino)?;
                        if (l.owner, l.sphere) != (ADMIN_UID, Sphere::Private) { (l.owner, l.sphere) = (ADMIN_UID, Sphere::Private); self.put_inode(ino, &l)?; }
                        ino
                    }
                    None => {
                        let Ok(ino) = self.alloc_inode() else { m.say(format!("inode {o} is allocated but not linked, and there can be no more folders"), ""); continue };
                        names.insert(name.clone());
                        ents.push(DirEntry { ino, kind: NodeKind::Dir, name });
                        self.put_inode(ino, &Inode::blank(NodeKind::Dir, Sphere::Private, ADMIN_UID, ROOT, self.clock))?;
                        m.seen[ino as usize] = true;
                        m.dirs += 1;
                        ino
                    }
                };
            }
            self.open_folder(&mut into, d)?;
            let Some((dir, ents, names)) = into.get_mut(&d) else { continue };
            // An entry there named nothing, and this is the only one that has none. Or the name was in what is left of it.
            let mut lost = m.dropped.iter().enumerate().filter(|(_, x)| x.0 == up && x.1 == n.kind && !names.contains(&x.2));
            let entry = match (lost.next(), lost.next()) { (Some((i, x)), None) if said.is_none() && !x.2.is_empty() && missed.get(&(up, n.kind as u8)) == Some(&1) => Some(i), _ => None };
            let entry = entry.map(|i| m.dropped.remove(i));
            let name = entry.as_ref().map(|x| x.2.clone())
                .or_else(|| m.names.get(&o).filter(|x| x.0 == up && x.1 == n.kind && !names.contains(&x.2)).map(|x| x.2.clone()))
                .unwrap_or_else(|| name_for(o, |n| names.contains(n)));
            let p = normalize(dir, &name);
            names.insert(name.clone());
            ents.push(DirEntry { ino: o, kind: n.kind, name });
            if n.parent != d { n.parent = d; self.put_inode(o, &n)?; }
            match entry.and_then(|x| m.said.get_mut(x.3)) {
                Some((_, done)) => *done = format!("it is inode {o}; put right"),
                None => { m.say(format!("inode {o} is allocated but not linked by a folder"), if up == 0 { format!("moved to {p}") } else { format!("back in its folder as {p}") }); }
            }
            if let Some((what, done)) = said { m.say(format!("{p}: {what}"), done); }
            if n.kind == NodeKind::Dir { self.mend_tree(m, o, p)?; } else { self.mend_file(m, o, &n, &p); }
        }
        for (d, (at, ents, _)) in into { self.write_folder(m, d, &at, &ents)?; self.step()?; }
        if cleared > 0 { m.say(format!("{cleared} damaged record(s) that no folder names"), "cleared"); }
        Ok(())
    }
    /// Reads a folder that gets something.
    fn open_folder(&mut self, into: &mut BTreeMap<u32, (String, Vec<DirEntry>, BTreeSet<String>)>, d: u32) -> Result<()> {
        if into.contains_key(&d) { return Ok(()); }
        let ents: Vec<DirEntry> = self.read_items_of(d)?.0.into_iter().map(|i| i.e).collect();
        let names = ents.iter().map(|e| e.name.clone()).collect();
        into.insert(d, (self.path_of(d, into), ents, names));
        Ok(())
    }
    /// Where a folder is, by the folders above it.
    fn path_of(&mut self, d: u32, into: &BTreeMap<u32, (String, Vec<DirEntry>, BTreeSet<String>)>) -> String {
        let (mut path, mut at) = (String::new(), d);
        while at != ROOT && path.len() < 4096 {
            let Ok(up) = self.inode_header(at).map(|n| n.parent) else { break };
            let name = into.get(&up).and_then(|x| x.1.iter().find(|e| e.ino == at)).map(|e| e.name.clone())
                .or_else(|| self.read_items_of(up).ok()?.0.into_iter().find(|i| i.e.ino == at).map(|i| i.e.name));
            path = format!("/{}{path}", name.unwrap_or_default());
            at = up;
        }
        if path.is_empty() { String::from("/") } else { path }
    }

    /// Writes a folder anew. False if there is no room even so.
    fn write_folder(&mut self, m: &mut Mend, d: u32, at: &str, keep: &[DirEntry]) -> Result<bool> {
        let old = self.inode_header(d)?;
        let done = self.with_room(m, |fs| fs.write_dir(d, keep))?.is_some();
        if done { m.hold_all(&old, false); let new = self.inode_header(d)?; m.hold_all(&new, true); }
        else { m.say(format!("{at} cannot be written, the volume is full"), ""); }
        Ok(done)
    }

    /// Does something that needs room; if there is none, makes some and tries once more. None if there is none at all.
    fn with_room<T>(&mut self, m: &mut Mend, mut f: impl FnMut(&mut Self) -> Result<T>) -> Result<Option<T>> {
        match f(self) { Err(FsError::NoSpace) => {} r => return r.map(Some) }
        // What belongs to nothing, but for what may still be found to belong to something damaged.
        let mut keep = m.held.clone();
        let mut hold = |e: Extent, fs: &Self| if fs.is_data(e) { for (i, k) in spans(e) { keep[i] |= k; } };
        for &(b, _) in &m.loose { for k in 0..8 { hold(Extent { start: b + k, len: 1 }, self); } }
        for &ino in self.hurt.keys() { for e in self.claimed_by(ino) { hold(e, self); } }
        m.freed += self.free_others(&keep)?;
        if m.fix { self.commit()?; } else { self.committed_bitmap.clone_from(&self.bitmap); }
        match f(self) { Err(FsError::NoSpace) => Ok(None), r => r.map(Some) }
    }
    /// Marks free what `keep` does not have. How many blocks that were.
    fn free_others(&mut self, keep: &[u8]) -> Result<u32> {
        let mut freed = 0;
        for i in self.sb.data_start as usize / 8..self.bitmap.len() {
            let mut idle = self.bitmap[i] & !keep[i];
            while idle != 0 {
                let b = (i * 8) as u32 + idle.trailing_zeros();
                idle &= idle - 1;
                self.set_bit(b, false);
                self.pending.remove(&u64::from(b));
                freed += 1;
            }
            if i % BLOCK == BLOCK - 1 { self.step()?; }
        }
        Ok(freed)
    }

    /// Makes the map of what is in use anew, from what everything has now.
    fn mend_map(&mut self, m: &mut Mend) -> Result<()> {
        // What stays damaged keeps its blocks.
        let mut keep = self.claims(false)?.0;
        m.held.clone_from(&keep);
        for &ino in self.hurt.keys() { for e in self.claimed_by(ino) { for (i, k) in spans(e) { keep[i] |= k; } } }
        m.freed += self.free_others(&keep)?;
        if m.freed > 0 { m.say(format!("{} block(s) are marked in use and belong to nothing (leaked)", m.freed), "freed"); }
        if m.fix && !(self.pending.is_empty() && self.bitmap_dirty.is_empty()) { self.commit()?; }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::{eprintln, println};

    const ALICE: Cred = Cred { uid: 1000, admin: false };
    const BOB: Cred = Cred { uid: 1001, admin: false };
    const CAROL: Cred = Cred { uid: 1002, admin: false };
    const ADMIN: Cred = Cred::KERNEL;
    const KEY: [u8; 32] = [7; 32];

    /// A disk with blocks that cannot be read until they are written, and that stops writing at some point.
    #[derive(Clone)]
    struct Disk { ram: RamDisk, bad: BTreeSet<u64>, writes: usize, most: usize }
    impl Disk { fn new(ram: RamDisk) -> Disk { Disk { ram, bad: BTreeSet::new(), writes: 0, most: usize::MAX } } }
    impl BlockDevice for Disk {
        fn block_count(&self) -> u64 { self.ram.block_count() }
        fn read_block(&mut self, n: u64, b: &mut [u8]) -> Result<()> { if self.bad.contains(&n) { Err(FsError::Io) } else { self.ram.read_block(n, b) } }
        fn write_block(&mut self, n: u64, b: &[u8]) -> Result<()> {
            self.writes += 1;
            if self.writes > self.most { return Ok(()); }
            self.bad.remove(&n);
            self.ram.write_block(n, b)
        }
    }

    /// Every eight bytes say which file they are of, and where in it.
    fn body(id: u32, len: usize) -> Vec<u8> { (0..len.div_ceil(8) as u32).flat_map(|i| [id.to_le_bytes(), i.to_le_bytes()].concat()).take(len).collect() }

    struct Made { path: String, id: u32, body: Vec<u8>, readers: Vec<u32>, label: bool }
    /// A volume with files of every kind, and what is in it.
    fn made(version: u32, compression: Compression) -> (Vec<u8>, Vec<Made>) {
        let mut fs = AuraFs::format_version(RamDisk::new(1500), "test", 1, 7, compression, version).unwrap();
        fs.unlock(CAROL.uid, KEY);
        let all = vec![0, ALICE.uid, BOB.uid, CAROL.uid];
        for (p, owner, s) in [("/etc", 0, Sphere::System), ("/home", 0, Sphere::System), ("/home/alice", 1000, Sphere::Private), ("/home/alice/deep", 1000, Sphere::Private), ("/home/alice/deep/er", 1000, Sphere::Private),
            ("/home/bob", 1001, Sphere::Private), ("/home/carol", 1002, Sphere::Private), ("/public", 0, Sphere::Public), ("/public/many", 0, Sphere::Public)] { fs.provision_dir(p, owner, s).unwrap(); }
        let mut files: Vec<(String, u32, Sphere, usize)> = Vec::new();
        for i in 0..6 { files.push((format!("/etc/config {i}"), 0, Sphere::System, 300 * i)); }
        for i in 0..12 { files.push((format!("/home/alice/letter {i}.txt"), 1000, Sphere::Private, 1500 * i)); }
        for i in 0..4 { files.push((format!("/home/alice/deep/er/plan {i}.txt"), 1000, Sphere::Private, 5000)); }
        for i in 0..6 { files.push((format!("/home/bob/note {i}.txt"), 1001, Sphere::Private, 900 * i + 1)); }
        for i in 0..5 { files.push((format!("/home/carol/sealed {i}.txt"), 1002, Sphere::Private, 4000 * i + 1)); }
        for i in 0..90 { files.push((format!("/public/many/a file with quite a long name, so that the folder is large {i}.txt"), [0, 1000, 1001][i % 3], Sphere::Public, 90 * i)); }
        for i in 0..4 { files.push((format!("/home/bob/open {i}.txt"), 1001, Sphere::Public, 700 * i)); }
        for i in 0..5 { files.push((format!("/public/shared {i}.txt"), 1000, Sphere::Public, 4096 * i)); }
        let mut out = Vec::new();
        for (i, (path, owner, s, len)) in files.into_iter().enumerate() {
            let (id, readers) = (i as u32 + 1, if s == Sphere::Private || path.starts_with("/home") { vec![0, owner] } else { all.clone() });
            fs.provision_file(&path, owner, s, NodeKind::File, &body(id, len)).unwrap();
            out.push(Made { path, id, body: body(id, len), readers, label: false });
        }
        fs.encrypt_owned(CAROL.uid).unwrap();
        if version >= 3 {
            for m in &mut out {
                if m.path.ends_with("letter 3.txt") || m.path.ends_with("letter 7.txt") { fs.set_acl(&ALICE, &m.path, BOB.uid, ACL_READ).unwrap(); m.readers.push(BOB.uid); }
                if m.path.ends_with("many/a file with quite a long name, so that the folder is large 40.txt") || m.path.ends_with("shared 2.txt") || m.path.ends_with("letter 7.txt") { fs.xattr_set(&ADMIN, &m.path, LABEL, Some(b"confidential")).unwrap(); m.label = true; }
            }
            // An access list helps only who may go through the folders above.
            fs.set_acl(&ALICE, "/home/alice", BOB.uid, ACL_READ).unwrap();
            fs.set_quota(&ADMIN, BOB.uid, 900).unwrap();
        }
        // Holes of one block, for files in many pieces.
        for i in 0..60 { fs.write_file(&ADMIN, &format!("/public/x{i}"), b"x", false).unwrap(); }
        let free = fs.count_free_blocks() as usize;
        fs.write_file(&ADMIN, "/public/fill", &vec![0; (free - 70) * BLOCK], false).unwrap();
        for i in (0..60).step_by(2) { fs.remove(&ADMIN, &format!("/public/x{i}")).unwrap(); }
        for (path, owner, s, n) in [("/home/alice/in pieces", 1000, Sphere::Private, 14), ("/public/in pieces", 0, Sphere::Public, 13)] {
            let id = out.len() as u32 + 1;
            // Pieces of one block each, by appending while something else comes between.
            fs.provision_file(path, owner, s, NodeKind::File, &[]).unwrap();
            for i in 0..n { fs.write_file(&ADMIN, path, &body(id, n * BLOCK)[i * BLOCK..(i + 1) * BLOCK], true).unwrap(); fs.write_file(&ADMIN, &format!("/public/y{}{i}", owner), b"y", false).unwrap(); }
            assert!(fs.stat(&ADMIN, path).unwrap().extents > DIRECT || compression != Compression::None && s == Sphere::Public, "{path}");
            out.push(Made { path: path.into(), id, body: body(id, n * BLOCK), readers: if s == Sphere::Private { vec![0, owner] } else { all.clone() }, label: false });
        }
        fs.remove(&ADMIN, "/public/fill").unwrap();
        assert_eq!(fs.check().unwrap().errors, Vec::<String>::new());
        for m in &out { assert!(m.path.contains("carol") || fs.read_file(&ADMIN, &m.path).unwrap() == m.body, "{}", m.path); }
        let mut dev = fs.into_device();
        if version < 3 {
            // As they were written before the lists of extents had a checksum.
            let mut fs = AuraFs::mount(dev, 2).unwrap();
            let lists: Vec<u32> = fs.ovf.keys().copied().collect();
            for l in lists { let o = l as usize * BLOCK + BLOCK - 4; fs.dev.data[o..o + 4].fill(0); }
            dev = fs.into_device();
        }
        (dev.into_bytes(), out)
    }

    /// The blocks that say where things are, whose they are and what they are called; and where files have sums, their
    /// contents too, up to so many blocks of each.
    fn tables(bytes: &[u8]) -> (Vec<u64>, u64) {
        let fs = AuraFs::mount(RamDisk::from_bytes(bytes.to_vec()), 2).unwrap();
        let mut t: BTreeSet<u64> = (u64::from(fs.sb.bitmap_start)..u64::from(fs.sb.itable_start + fs.sb.inode_count.div_ceil(INODES_PER_BLOCK as u32))).collect();
        for i in fs.good() {
            let n = fs.inode_header(i).unwrap();
            t.extend(all_of(&n).skip(if n.kind == NodeKind::Dir { 0 } else { n.extents.len() }).flat_map(|e| u64::from(e.start)..u64::from(e.start + e.len)));
            if fs.sums_files() { t.extend(n.extents.iter().flat_map(|e| u64::from(e.start)..u64::from(e.start + e.len)).take(2)); }
        }
        // Most of the table of files is empty.
        let used = fs.good().into_iter().max().unwrap() as u64 / INODES_PER_BLOCK as u64;
        t.retain(|&b| b < u64::from(fs.sb.itable_start) || b >= u64::from(fs.sb.data_start) || b <= u64::from(fs.sb.itable_start) + used);
        (t.into_iter().collect(), u64::from(fs.sb.itable_start))
    }

    /// What it takes to find a file, and what the file has: records of the table, and blocks. If its list of extents has no
    /// checksum, then the map too: that is all that tells then whether the list is right.
    type Needs = (BTreeSet<u32>, BTreeSet<u32>, BTreeSet<u32>);
    fn needs(good: &[u8], path: &str) -> Needs {
        let mut fs = AuraFs::mount(RamDisk::from_bytes(good.to_vec()), 2).unwrap();
        let (mut records, mut blocks, mut at) = (BTreeSet::from([ROOT]), BTreeSet::new(), String::from("/"));
        for part in path.split('/').filter(|p| !p.is_empty()) { at = normalize(&at, part); records.insert(fs.resolve(&ADMIN, &at).unwrap()); }
        for &i in &records { let n = fs.inode_header(i).unwrap(); blocks.extend(all_of(&n).flat_map(|e| e.start..e.start + e.len)); }
        let old = fs.resolve(&ADMIN, path).and_then(|i| fs.inode_header(i)).is_ok_and(|n| n.overflow != 0 && rd32(good, (n.overflow as usize + 1) * BLOCK - 4) == 0);
        let map = if old { blocks.iter().map(|b| fs.sb.bitmap_start * BLOCK as u32 * 8 + b).collect() } else { BTreeSet::new() };
        (records, blocks, map)
    }
    /// Whether all of that is as it was. `table`: where the records are.
    fn untouched(good: &[u8], disk: &Disk, table: u64, (records, blocks, map): &Needs) -> bool {
        let (now, first) = (&disk.ram.data, table as usize * BLOCK);
        let record = |i: u32| first + i as usize * INODE_SIZE..first + (i as usize + 1) * INODE_SIZE;
        let block = |b: u32| b as usize * BLOCK..(b as usize + 1) * BLOCK;
        if records.iter().any(|&i| disk.bad.contains(&(table + u64::from(i) / INODES_PER_BLOCK as u64)) || now[record(i)] != good[record(i)]) { return false; }
        if blocks.iter().any(|&b| disk.bad.contains(&u64::from(b)) || now[block(b)] != good[block(b)]) { return false; }
        if map.iter().any(|&b| disk.bad.contains(&u64::from(b / 8 / BLOCK as u32)) || now[b as usize / 8] & 1 << (b % 8) == 0) { return false; }
        // A copy of a record is as good as the record itself, and nobody can say whose the blocks are.
        !(1..256).filter(|&i| now[record(i)] != good[record(i)]).any(|i| {
            let b = &now[record(i)];
            blocks.contains(&rd32(b, 88)) || blocks.contains(&rd32(b, 108)) || (0..DIRECT).any(|k| { let s = rd32(b, 40 + k * 8); blocks.range(s..s.saturating_add(rd32(b, 44 + k * 8))).next().is_some() })
        })
    }

    /// Nobody reads anything that is of a file they could not read before.
    fn guarded<D: BlockDevice>(fs: &mut AuraFs<D>, files: &[Made], when: &str) {
        for who in [ALICE, BOB, CAROL] {
            let mut seen = Vec::new();
            let _ = fs.walk(&who, "/", &mut |p, l| if l.kind != NodeKind::Dir { seen.push(String::from(p)); });
            for p in seen {
                let Ok(b) = fs.read_file(&who, &p) else { continue };
                // With sums it is all of one file, from its beginning on, or an error.
                if fs.sums_files() && b.len() >= 8 {
                    let whole = files.iter().find(|m| m.id == rd32(&b, 0)).is_some_and(|m| m.body.starts_with(&b)) || p.contains("/x") || p.contains("/y");
                    assert!(whole || p == "/home/bob/new.txt", "{when}: account {} reads {} bytes in {p} that nobody wrote", who.uid, b.len());
                }
                let label = fs.xattr_get(&ADMIN, &p, LABEL).is_ok();
                for id in b.chunks_exact(8).map(|c| rd32(c, 0)).collect::<BTreeSet<_>>() {
                    let Some(m) = files.iter().find(|m| m.id == id) else { continue };
                    assert!(m.readers.contains(&who.uid), "{when}: account {} reads in {p} what was in {}", who.uid, m.path);
                    assert!(!m.label || label, "{when}: {p} has no label, and what was in {}", m.path);
                }
            }
        }
    }

    struct Dice(u32);
    impl Dice { fn roll(&mut self, n: usize) -> usize { let x = &mut self.0; *x ^= *x << 13; *x ^= *x >> 17; *x ^= *x << 5; *x as usize % n } }

    fn damaged(good: &[u8], tables: &[u64], seed: u32) -> Disk {
        let mut d = Dice(seed.wrapping_mul(0x9E37_79B9) | 1);
        for _ in 0..4 { d.roll(2); }
        let mut disk = Disk::new(RamDisk::from_bytes(good.to_vec()));
        for _ in 0..1 + d.roll(5) {
            let block = tables[d.roll(tables.len())];
            let at = block as usize * BLOCK + d.roll(BLOCK);
            let bytes = &mut disk.ram.data;
            let at = (at..(at + 64).min((block as usize + 1) * BLOCK)).find(|&a| bytes[a] != 0).unwrap_or(at).min((block as usize + 1) * BLOCK - 4);
            match d.roll(10) {
                0 => bytes[at] = 0,
                1 => bytes[at] = 0xFF,
                2 => bytes[at] ^= 1 << d.roll(8),
                3 => { let to = at & !1; bytes[to..to + 2].copy_from_slice(&(d.roll(0x10000) as u16).to_le_bytes()); }
                4 => { let to = at & !3; bytes[to..to + 4].copy_from_slice(&[0xFF, 0xFF, 0xFF, d.roll(256) as u8]); }
                5 => { let (from, to, n) = (tables[d.roll(tables.len())] as usize * BLOCK + d.roll(8) * 512, at / 512 * 512, [4, 128, 512][d.roll(3)]); bytes.copy_within(from..from + n, to); }
                6 => { let to = at / INODE_SIZE * INODE_SIZE; for i in 0..INODE_SIZE { bytes[to + i] = d.roll(256) as u8; } }
                7 => { let to = at / 512 * 512; bytes[to..to + 512].fill(0); }
                8 => { let to = at / BLOCK * BLOCK; for i in 0..BLOCK { bytes[to + i] = d.roll(256) as u8; } }
                _ => { disk.bad.insert(block); }
            }
        }
        disk
    }

    /// Damage of every kind at random: `DAMAGE_RUNS=20000 cargo test -p aurafs any_damage` for longer.
    #[test]
    fn any_damage_keeps_what_it_did_not_reach() {
        let env = |n: &str| std::env::var(n).ok().and_then(|n| n.parse::<u32>().ok());
        let (from, runs) = (env("DAMAGE_FROM").unwrap_or(1), env("DAMAGE_RUNS").unwrap_or(250));
        let volumes: Vec<_> = [(VERSION, Compression::None), (VERSION, Compression::Lz4), (PLAIN_VERSION, Compression::None), (PLAIN_VERSION, Compression::Lz4), (1, Compression::None)].into_iter().map(|(v, c)| { let (g, f) = made(v, c); let (t, n) = (tables(&g), f.iter().map(|m| needs(&g, &m.path)).collect::<Vec<_>>()); (g, f, t, n) }).collect();
        let (mut failed, mut refused, mut whole) = (BTreeMap::<String, (u32, u32)>::new(), 0, 0);
        for seed in from..from + runs {
            let (good, files, (tables, first), needs) = &volumes[seed as usize % volumes.len()];
            let r = std::panic::catch_unwind(|| {
                let disk = damaged(good, tables, seed);
                let start: Vec<&Made> = files.iter().zip(needs).filter(|(_, n)| untouched(good, &disk, *first, n)).map(|(m, _)| m).collect();
                let root = *first as usize * BLOCK + INODE_SIZE;
                if std::env::var("DAMAGE_SHOW").is_ok() {
                    for (i, (a, b)) in good.chunks(BLOCK).zip(disk.ram.data.chunks(BLOCK)).enumerate() { if a != b || disk.bad.contains(&(i as u64)) {
                        let first_diff = (0..BLOCK).find(|&k| a[k] != b[k]); let n = (0..BLOCK).filter(|&k| a[k] != b[k]).count();
                        let ino = if i as u64 >= *first && (i as u64) < first + 8 { first_diff.map(|k| (i as usize - *first as usize) * INODES_PER_BLOCK + k / INODE_SIZE) } else { None };
                        eprintln!("block {i} (table at {first}): {n} bytes from {first_diff:?} record {ino:?} bad {}", disk.bad.contains(&(i as u64)));
                    } }
                }
                let mut fs = match AuraFs::mount(disk.clone(), 9) {
                    Ok(fs) => fs,
                    // Only what is lost of the top folder stops a mount.
                    Err(e) => { assert!(disk.bad.contains(first) || disk.ram.data[root..root + INODE_SIZE] != good[root..root + INODE_SIZE], "mount: {e:?}"); return (true, 0); }
                };
                fs.unlock(CAROL.uid, KEY);
                let same = |fs: &mut AuraFs<Disk>, when: &str| for m in &start {
                    for u in [ALICE, BOB, CAROL] {
                        let r = fs.read_file(&u, &m.path);
                        if m.readers.contains(&u.uid) { assert!(r.as_ref() == Ok(&m.body), "{when}: account {} and {}: {:?}", u.uid, m.path, r.map(|b| b.len())); } else { assert!(r.is_err(), "{when}: account {} reads {}", u.uid, m.path); }
                    }
                };
                same(&mut fs, "mounted");
                guarded(&mut fs, files, "mounted");
                // It can be used as it is.
                fs.write_file(&BOB, "/home/bob/new.txt", &body(9999, 9000), false).ok();
                let data = |fs: &AuraFs<Disk>| (fs.dev.ram.data.clone(), fs.hurt.clone(), fs.bitmap.clone(), fs.itable.clone());
                let before = data(&fs);
                let told = fs.check().unwrap().errors;
                assert!(before == data(&fs) && fs.pending.is_empty(), "a check changes something");
                same(&mut fs, "checked");
                let fixed = fs.repair(&ADMIN).unwrap();
                assert!(!fixed.iter().any(|l| l.starts_with("NOT REPAIRED")), "{fixed:#?}");
                assert_eq!(told.len(), fixed.len(), "a check: {told:#?}\nrepaired: {fixed:#?}");
                assert_eq!(fs.check().unwrap().errors, Vec::<String>::new(), "repaired: {fixed:#?}");
                same(&mut fs, "repaired");
                guarded(&mut fs, files, "repaired");
                let mut fs = AuraFs::mount(fs.into_device(), 10).unwrap();
                fs.unlock(CAROL.uid, KEY);
                assert!(fs.found().is_empty() && fs.hurt() == 0, "{:?}", fs.found());
                assert_eq!(fs.repair(&ADMIN), Ok(Vec::new()), "repaired: {fixed:#?}\nand then again");
                same(&mut fs, "mounted again");
                for i in 0..5 { fs.write_file(&ADMIN, &format!("/after {i}"), &body(9999, 30_000), false).unwrap(); }
                for i in 0..4 { fs.remove(&ADMIN, &format!("/after {i}")).unwrap(); }
                assert_eq!(fs.check().unwrap().errors, Vec::<String>::new());
                same(&mut fs, "used");
                (false, start.len())
            });
            match r {
                Ok((lost, n)) => { refused += u32::from(lost); whole += n; }
                Err(e) => {
                    let why = e.downcast_ref::<String>().cloned().or(e.downcast_ref::<&str>().map(|s| String::from(*s))).unwrap_or_default();
                    failed.entry(why.chars().filter(|c| !c.is_ascii_digit()).take(60).collect()).or_insert((seed, 0)).1 += 1;
                }
            }
        }
        for (why, (seed, n)) in &failed { eprintln!("{n} time(s), first with seed {seed}: {why}"); }
        println!("{runs} runs, {refused} without a top folder, {} files untouched in each", whole / runs.max(1) as usize);
        assert!(failed.is_empty() && refused < runs / 20 + 2, "see above");
    }
    /// The machine may stop at any moment of a repair: it goes on the next time.
    #[test]
    fn a_repair_that_is_cut_off_goes_on() {
        let mut cuts = 0;
        for version in [PLAIN_VERSION, VERSION] { cuts += cut_off(version); }
        assert!(cuts > 250, "{cuts}");
    }
    fn cut_off(version: u32) -> usize {
        let (good, files) = made(version, Compression::None);
        let ((tables, first), needs) = (tables(&good), files.iter().map(|m| needs(&good, &m.path)).collect::<Vec<_>>());
        let mut cuts = 0;
        for seed in 1..40 {
            let disk = damaged(&good, &tables, seed);
            let Ok(mut fs) = AuraFs::mount(disk.clone(), 9) else { continue };
            let start = fs.dev.writes;
            if fs.repair(&ADMIN).unwrap().is_empty() { continue; }
            let end = fs.dev.writes;
            let whole: Vec<&Made> = files.iter().zip(&needs).filter(|(_, n)| untouched(&good, &disk, first, n)).map(|(m, _)| m).collect();
            for most in (start..end).step_by(1 + (end - start) / 25) {
                let mut disk = disk.clone();
                disk.most = most;
                let mut fs = AuraFs::mount(disk, 9).unwrap();
                fs.repair(&ADMIN).unwrap();
                let mut disk = fs.into_device();
                disk.most = usize::MAX;
                let mut fs = AuraFs::mount(disk, 10).unwrap_or_else(|e| panic!("seed {seed}, cut after {} writes: {e:?}", most - start));
                fs.unlock(CAROL.uid, KEY);
                guarded(&mut fs, &files, "cut off");
                let fixed = fs.repair(&ADMIN).unwrap();
                assert!(!fixed.iter().any(|l| l.starts_with("NOT")), "seed {seed}, cut after {} writes: {fixed:#?}", most - start);
                assert_eq!(fs.check().unwrap().errors, Vec::<String>::new(), "seed {seed}, cut after {} writes: {fixed:#?}", most - start);
                guarded(&mut fs, &files, "repaired after that");
                for m in &whole { assert!(fs.read_file(&Cred { uid: m.readers[m.readers.len() - 1], admin: m.readers.len() == 1 }, &m.path).as_ref() == Ok(&m.body), "seed {seed}, cut after {} writes: {}", most - start, m.path); }
                cuts += 1;
            }
        }
        cuts
    }

    /// A small volume to damage at one place: what a file or folder has is found by its path.
    struct Small(AuraFs<RamDisk>);
    impl Small {
        fn new() -> Small { Small::with(PLAIN_VERSION, Compression::None) }
        /// With sums over what is in files.
        fn summed() -> Small { Small::with(VERSION, Compression::None) }
        fn with(version: u32, c: Compression) -> Small {
            let mut fs = AuraFs::format_version(RamDisk::new(600), "test", 1, 7, c, version).unwrap();
            for (p, owner, s) in [("/home", 0, Sphere::System), ("/home/alice", 1000, Sphere::Private), ("/public", 0, Sphere::Public)] { fs.provision_dir(p, owner, s).unwrap(); }
            for i in 1..=5 { fs.provision_file(&format!("/home/alice/{i}.txt"), 1000, Sphere::Private, NodeKind::File, &body(i, 9000)).unwrap(); fs.provision_file(&format!("/public/{i}.txt"), 1000, Sphere::Public, NodeKind::File, &body(i + 10, 9000)).unwrap(); }
            fs.commit().unwrap();
            Small(fs)
        }
        fn ino(&mut self, p: &str) -> u32 { self.0.resolve(&ADMIN, p).unwrap() }
        fn node(&mut self, p: &str) -> Inode { let i = self.ino(p); self.0.inode_header(i).unwrap() }
        /// The bytes of a file's record, on the disk.
        fn record(&mut self, p: &str) -> &mut [u8] { let o = self.0.sb.itable_start as usize * BLOCK + self.ino(p) as usize * INODE_SIZE; &mut self.0.dev.data[o..o + INODE_SIZE] }
        fn block(&mut self, b: u32) -> &mut [u8] { &mut self.0.dev.data[b as usize * BLOCK..(b as usize + 1) * BLOCK] }
        fn folder(&mut self, p: &str) -> &mut [u8] { let b = self.node(p).extents[0].start; self.block(b) }
        fn again(self) -> AuraFs<RamDisk> { AuraFs::mount(self.0.into_device(), 2).unwrap() }
        /// Mounts, repairs, and compares what that says.
        fn repair(self, says: &[&str]) -> AuraFs<RamDisk> {
            let mut fs = self.again();
            let told = fs.check().unwrap().errors;
            let fixed = fs.repair(&ADMIN).unwrap();
            assert!(fixed.len() == says.len() && fixed.iter().zip(says).all(|(l, s)| l == s), "{fixed:#?}\ninstead of {says:#?}");
            assert!(fixed.iter().zip(&told).all(|(f, t)| f.starts_with(t.as_str())), "a check: {told:#?}");
            let mut fs = AuraFs::mount(fs.into_device(), 3).unwrap();
            assert!(fs.found().is_empty() && fs.repair(&ADMIN).unwrap().is_empty());
            fs
        }
    }
    fn garbage(b: &mut [u8]) { for (i, x) in b.iter_mut().enumerate() { *x = (i as u8).wrapping_mul(37) ^ 0x5B; } }

    #[test]
    fn one_wrong_byte_of_a_record_is_put_right_at_the_mount() {
        for at in 0..INODE_SIZE {
            let mut v = Small::new();
            v.record("/home/alice/3.txt")[at] ^= 0x41;
            let mut fs = v.again();
            assert_eq!(fs.found(), ["1 record(s) of files or folders had one wrong byte; put right"], "byte {at}");
            assert_eq!(fs.read_file(&ALICE, "/home/alice/3.txt").unwrap(), body(3, 9000));
            assert!(fs.check().unwrap().errors.is_empty());
            assert!(AuraFs::mount(fs.into_device(), 3).unwrap().found().is_empty());
        }
        // Also of the top folder.
        let mut v = Small::new();
        v.record("/")[9] ^= 0xFF;
        assert_eq!(v.again().read_file(&ALICE, "/home/alice/3.txt").unwrap(), body(3, 9000));
    }

    #[test]
    fn a_damaged_file_is_set_apart_until_a_repair() {
        let mut v = Small::new();
        // Its times, which nothing else tells: all the rest is as it was.
        v.record("/home/alice/3.txt")[16..32].fill(0x77);
        v.record("/public/3.txt")[16..32].fill(0x77);
        let mut fs = v.again();
        assert_eq!(fs.found(), ["2 file(s) or folder(s) are damaged and cannot be used until `check repair`"]);
        let free = fs.usage().free_blocks;
        for u in [&ALICE, &BOB, &ADMIN] { assert!(fs.read_file(u, "/home/alice/3.txt").is_err() && fs.read_file(u, "/public/3.txt") == Err(FsError::Corrupt)); }
        assert_eq!(fs.write_file(&ALICE, "/home/alice/3.txt", b"new", false), Err(FsError::Corrupt));
        assert_eq!(fs.remove(&ALICE, "/home/alice/3.txt"), Err(FsError::Corrupt));
        // Its folder shows it to whom the folder belongs, and to the administrator.
        assert_eq!(fs.list(&ALICE, "/home/alice").unwrap().len(), 5);
        assert_eq!((fs.list(&BOB, "/public").unwrap().len(), fs.list(&ADMIN, "/public").unwrap().len()), (4, 5));
        // Neither its number nor its blocks are given away.
        fs.write_file(&ADMIN, "/all", &vec![1; (free as usize - 1) * BLOCK], false).unwrap();
        assert!(fs.write_file(&ADMIN, "/more", &[1; 3 * BLOCK], false).is_err());
        fs.remove(&ADMIN, "/all").unwrap();
        // A new key would leave it behind with the old one.
        fs.unlock(ALICE.uid, KEY);
        assert_eq!(fs.rekey_begin(ALICE.uid, [9; 32]), Err(FsError::Corrupt));
        // Two are damaged, so what one has may be the other's.
        let gives = "its record is damaged; put right as far as it can be told, and it is the administrator's and private now";
        Small(fs).repair(&[&format!("/public/3.txt: {gives}"), &format!("/home/alice/3.txt: {gives}")]);
    }

    #[test]
    fn a_repair_believes_what_nothing_else_can_have() {
        // The only damage there is.
        let mut v = Small::new();
        v.record("/home/alice/3.txt")[16..32].fill(0x77);
        let mut fs = v.repair(&["/home/alice/3.txt: its record is damaged; put right as far as it can be told"]);
        assert_eq!(fs.read_file(&ALICE, "/home/alice/3.txt").unwrap(), body(3, 9000));
        assert_eq!(fs.take_given(), Vec::<u32>::new());
        // It says that it is somebody else's, and public: that is not believed.
        let mut v = Small::new();
        let r = v.record("/home/alice/3.txt");
        (r[1], r[4]) = (Sphere::Public as u8, 0xE9);
        let mut fs = v.repair(&["/home/alice/3.txt: its record is damaged; put right as far as it can be told, and it is the administrator's and private now"]);
        assert_eq!((fs.read_file(&ALICE, "/home/alice/3.txt"), fs.read_file(&BOB, "/home/alice/3.txt")), (Err(FsError::Denied), Err(FsError::Denied)));
        assert_eq!(fs.read_file(&ADMIN, "/home/alice/3.txt").unwrap(), body(3, 9000));
        // Blocks that another file has: what this one had cannot be told.
        let mut v = Small::new();
        let other = v.node("/home/alice/1.txt").extents[0].start;
        let r = v.record("/public/3.txt");
        wr32(r, 40, other);
        r[16] ^= 1;
        let mut fs = v.repair(&["/public/3.txt: its record is damaged, and what was in it cannot be told; removed", "3 block(s) are marked in use and belong to nothing (leaked); freed"]);
        assert_eq!(fs.read_file(&ALICE, "/home/alice/1.txt").unwrap(), body(1, 9000));
        // And with a checksum that holds: whose they are nobody knows.
        let mut v = Small::new();
        let r = v.record("/public/3.txt");
        wr32(r, 40, other);
        let c = crc32(&r[..124]);
        wr32(r, 124, c);
        let mut fs = v.repair(&["/public/3.txt: its blocks may be of something else too; it is the administrator's and private now",
            "/home/alice/1.txt: 3 of its blocks belong to another file too; it is the administrator's and private now, and copied", "3 block(s) are marked in use and belong to nothing (leaked); freed"]);
        for p in ["/public/3.txt", "/home/alice/1.txt"] { assert_eq!((fs.read_file(&BOB, p), fs.read_file(&ADMIN, p)), (Err(FsError::Denied), Ok(body(1, 9000)))); }
        assert_eq!(fs.read_file(&ALICE, "/public/3.txt"), Err(FsError::Denied));
    }

    /// Where files have sums, those say whose the blocks are, and what a damaged record has to say of them.
    #[test]
    fn sums_say_whose_the_blocks_are() {
        // Two files name the same blocks: they are the one's that they were written for, and it stays whose it was.
        let mut v = Small::summed();
        let other = v.node("/home/alice/1.txt").extents[0].start;
        forge(v.record("/public/3.txt"), 40, other);
        let mut fs = v.repair(&["/public/3.txt: its blocks may be of something else too; it is the administrator's and private now",
            "/home/alice/1.txt: 3 of its blocks belong to another file too; copied", "3 block(s) are marked in use and belong to nothing (leaked); freed"]);
        assert_eq!((fs.read_file(&ALICE, "/home/alice/1.txt"), fs.read_file(&BOB, "/home/alice/1.txt")), (Ok(body(1, 9000)), Err(FsError::Denied)));
        assert_eq!((fs.read_file(&ADMIN, "/public/3.txt"), fs.read_file(&BOB, "/public/3.txt")), (Err(FsError::Corrupt), Err(FsError::Denied)));
        // The other way round the owner of the blocks comes first.
        let mut v = Small::summed();
        let other = v.node("/public/3.txt").extents[0].start;
        forge(v.record("/home/alice/5.txt"), 40, other);
        let mut fs = v.repair(&["/public/3.txt: something else has its blocks too; put right",
            "/home/alice/5.txt: 3 of its blocks belong to another file too; it is the administrator's and private now, and copied", "3 block(s) are marked in use and belong to nothing (leaked); freed"]);
        assert_eq!((fs.read_file(&BOB, "/public/3.txt"), fs.read_file(&ADMIN, "/home/alice/5.txt")), (Ok(body(13, 9000)), Err(FsError::Corrupt)));

        // A record that lost how it is stored, its stamp, its sums, its length within the last block, or all of that: the
        // blocks have it. (Two bytes at least: one is put right at the mount.)
        for what in [vec![2, 3], vec![112, 113, 114], (116..124).collect(), vec![8, 9, 10], vec![8, 16], vec![2, 8, 112, 113, 118]] {
            let mut v = Small::summed();
            let r = v.record("/home/alice/3.txt");
            for &i in &what { r[i] ^= 0x15; }
            let mut fs = v.repair(&["/home/alice/3.txt: its record is damaged; put right as far as it can be told"]);
            assert_eq!(fs.read_file(&ALICE, "/home/alice/3.txt"), Ok(body(3, 9000)), "{what:?}");
            fs.write_file(&ALICE, "/home/alice/3.txt", b"more", true).unwrap();
            assert_eq!(fs.read_file(&ALICE, "/home/alice/3.txt").unwrap().len(), 9004);
        }
        // One block of it is damaged as well: the others are read.
        let mut v = Small::summed();
        let at = v.node("/home/alice/3.txt").extents[0].start;
        garbage(&mut v.block(at)[100..700]);
        v.record("/home/alice/3.txt")[112..116].fill(0x3C);
        let mut fs = v.repair(&["/home/alice/3.txt: its record is damaged; put right as far as it can be told"]);
        assert_eq!(fs.read_file(&ALICE, "/home/alice/3.txt"), Err(FsError::Corrupt));
        let (h, _) = fs.hold(&ALICE, "/home/alice/3.txt").unwrap();
        assert_eq!((fs.held_read(h, 0, 1), fs.held_read(h, checked::BODY as u64, 9000)), (Err(FsError::Corrupt), Ok(body(3, 9000)[checked::BODY..].to_vec())));
    }

    /// Sets a record's fields as something that writes checksums would.
    fn forge(r: &mut [u8], at: usize, v: u32) { wr32(r, at, v); let c = crc32(&r[..124]); wr32(r, 124, c); }

    #[test]
    fn lists_and_attributes_that_are_lost() {
        // A file in many pieces whose list of them is gone: its beginning is kept. (The record is as it was written.)
        let pieces = |fs: &mut AuraFs<RamDisk>, p: &str| for i in 0..10 { fs.write_file(&ALICE, p, &body(7, 10 * BLOCK)[i * BLOCK..(i + 1) * BLOCK], true).unwrap(); fs.write_file(&ALICE, &format!("/public/between {i}"), b"x", false).unwrap(); };
        for version in [3, 1] {
            let mut v = Small::with(version, Compression::None);
            pieces(&mut v.0, "/home/alice/long");
            let n = v.node("/home/alice/long");
            assert!(n.extents.len() == 10 && n.overflow != 0);
            garbage(v.block(n.overflow));
            let mut fs = v.repair(&["/home/alice/long: where the rest of it is cannot be read; its first 24 KiB kept", "5 block(s) are marked in use and belong to nothing (leaked); freed"]);
            assert_eq!(fs.read_file(&ALICE, "/home/alice/long").unwrap(), body(7, 10 * BLOCK)[..6 * BLOCK]);
        }
        // One wrong byte of a list is put right; before lists had checksums it could only be seen by what it led to.
        let mut v = Small::new();
        pieces(&mut v.0, "/home/alice/long");
        let n = v.node("/home/alice/long");
        v.block(n.overflow)[4] ^= 1;
        assert_eq!(v.again().read_file(&ALICE, "/home/alice/long").unwrap(), body(7, 10 * BLOCK));
        let mut v = Small::new();
        pieces(&mut v.0, "/home/alice/long");
        let (n, other) = (v.node("/home/alice/long"), v.node("/public/3.txt").extents[0].start);
        wr32(v.block(n.overflow), 4, other);
        v.block(n.overflow)[BLOCK - 4..].fill(0);
        let mut fs = v.again();
        assert_eq!((fs.read_file(&ALICE, "/home/alice/long"), fs.read_file(&BOB, "/public/3.txt")), (Err(FsError::Corrupt), Ok(body(13, 9000))));
        let mut fs = Small(fs).repair(&["/home/alice/long: where the rest of it is cannot be read; its first 24 KiB kept", "5 block(s) are marked in use and belong to nothing (leaked); freed"]);
        assert_eq!(fs.read_file(&ALICE, "/home/alice/long").unwrap().len(), 6 * BLOCK);

        // An access list and labels that are gone: it is known that there were some, and not which.
        let mut v = Small::new();
        v.0.set_acl(&ALICE, "/home/alice/2.txt", BOB.uid, ACL_READ).unwrap();
        v.0.xattr_set(&ADMIN, "/home/alice/2.txt", LABEL, Some(b"confidential")).unwrap();
        let n = v.node("/home/alice/2.txt");
        garbage(v.block(n.attrs));
        let mut fs = v.repair(&["/home/alice/2.txt: its access list and labels are lost; it has the highest label until the administrator gives it another", "1 block(s) are marked in use and belong to nothing (leaked); freed"]);
        assert_eq!((fs.xattr_get(&ADMIN, "/home/alice/2.txt", LABEL).unwrap(), fs.read_file(&BOB, "/home/alice/2.txt")), (LABEL_TOP.as_bytes().to_vec(), Err(FsError::Denied)));
        // The record is gone that named them: what is left of them tells that there is one without.
        let mut v = Small::new();
        v.0.xattr_set(&ADMIN, "/home/alice/2.txt", LABEL, Some(b"confidential")).unwrap();
        v.record("/home/alice/2.txt")[104..112].fill(0);
        let r = v.record("/home/alice/2.txt");
        r[16] ^= 1;
        let mut fs = v.repair(&["/home/alice/2.txt: its record is damaged, and its access list and labels are lost; put right as far as it can be told, and it is the administrator's and private now, and it has the highest label until the administrator gives it another",
            "1 block(s) are marked in use and belong to nothing (leaked); freed"]);
        assert_eq!(fs.xattr_get(&ADMIN, "/home/alice/2.txt", LABEL).unwrap(), LABEL_TOP.as_bytes());
        // Of the top folder: how much each account may have.
        let mut v = Small::new();
        v.0.set_quota(&ADMIN, BOB.uid, 3).unwrap();
        let n = v.node("/");
        garbage(v.block(n.attrs));
        let mut fs = v.again();
        assert_eq!(fs.found(), ["of the top folder, its access list and labels are lost; the limits of accounts are gone"]);
        assert_eq!((fs.quota_limit(BOB.uid), fs.repair(&ADMIN).unwrap().len()), (None, 1));
    }

    #[test]
    fn folders_that_are_lost_come_back() {
        let all = |fs: &mut AuraFs<RamDisk>, names: &dyn Fn(u32) -> String| for i in 1..=5 { assert_eq!(fs.read_file(&ALICE, &names(i)).unwrap(), body(i, 9000), "{i}"); };
        // The record of a folder: what is in it is still there, and says so.
        let mut v = Small::new();
        garbage(v.record("/home/alice"));
        let mut fs = v.again();
        assert!(fs.list(&ALICE, "/home/alice").is_err() && fs.list(&ALICE, "/public").is_ok());
        let ino = fs.list(&ADMIN, "/home").unwrap()[0].ino;
        let mut fs = Small(fs).repair(&["/home/alice: its record is damaged; put right as far as it can be told, and it is the administrator's and private now"]);
        assert_eq!(fs.take_given(), []);
        fs.chown(&ADMIN, "/home/alice", ALICE.uid).unwrap();
        all(&mut fs, &|i| format!("/home/alice/{i}.txt"));
        // A record that is only zeros looks like a free one. Nothing new gets its number.
        let mut v = Small::new();
        v.record("/home/alice").fill(0);
        let mut fs = v.again();
        assert_eq!(fs.hurt(), 1);
        fs.write_file(&ADMIN, "/new", b"new", false).unwrap();
        assert_ne!(fs.stat(&ADMIN, "/new").unwrap().ino, ino);
        fs.repair(&ADMIN).unwrap();
        assert_eq!(fs.take_given(), [ino]);
        fs.chown(&ADMIN, "/home/alice", ALICE.uid).unwrap();
        all(&mut fs, &|i| format!("/home/alice/{i}.txt"));
        // The contents of a folder: the names are gone.
        let mut v = Small::new();
        let numbers: Vec<u32> = (1..=5).map(|i| v.ino(&format!("/home/alice/{i}.txt"))).collect();
        garbage(v.folder("/home/alice"));
        let mut fs = v.again();
        fs.repair(&ADMIN).unwrap();
        all(&mut fs, &|i| format!("/home/alice/inode-{}", numbers[i as usize - 1]));
        // One and the other: what is of no folder is for the administrator, also what was public in a private folder.
        let mut v = Small::new();
        v.0.set_sphere(&ALICE, "/home/alice/2.txt", Sphere::Public).unwrap();
        garbage(v.folder("/home/alice"));
        garbage(v.record("/home/alice"));
        let mut fs = v.again();
        fs.repair(&ADMIN).unwrap();
        assert!(fs.check().unwrap().errors.is_empty());
        assert_eq!(fs.list(&ADMIN, "/home/alice").unwrap().len(), 5);
        for i in &numbers { assert!(fs.read_file(&BOB, &format!("/home/alice/inode-{i}")).is_err()); }
        let mut v = Small::new();
        v.0.set_sphere(&ALICE, "/home/alice/2.txt", Sphere::Public).unwrap();
        garbage(v.folder("/home/alice"));
        garbage(v.record("/home/alice"));
        garbage(v.folder("/home"));
        let mut fs = v.again();
        let fixed = fs.repair(&ADMIN).unwrap();
        assert_eq!(fs.list(&ADMIN, "/lost+found").unwrap().len() + fs.list(&ADMIN, "/home").unwrap().first().map_or(0, |l| fs.list(&ADMIN, &format!("/home/{}", l.name)).unwrap().len()), 5, "{fixed:#?}");
        assert!(fs.list(&BOB, "/lost+found").is_err());
    }

    #[test]
    fn entries_that_are_damaged() {
        let entry = |v: &mut Small, dir: &str, name: &str| { let raw = v.folder(dir); (0..BLOCK).find(|&i| entry_at(raw, i).is_some_and(|e| e.0.name == name)).unwrap() };
        let long = "a name that is long enough";
        let made = || { let mut v = Small::new(); v.0.write_file(&ALICE, &format!("/public/{long}"), b"this", false).unwrap(); v.0.make_dir(&ALICE, "/public/sub").unwrap(); v.0.write_file(&ALICE, "/public/sub/in it", b"in", false).unwrap(); v };
        type Hurt = fn(&mut [u8]);
        let cases: [(&str, Hurt, &str); 5] = [
            ("a letter", |e| e[14] ^= 0x15, "/public/a name that is long enough: its entry is damaged; put right"),
            ("the kind", |e| e[8] = 9, "/public/a name that is long enough: its entry is damaged; put right"),
            ("the sum of the name", |e| e[5] ^= 0xFF, "/public/a name that is long enough: its entry is damaged; put right"),
            ("what it names", |e| wr32(e, 0, 200), "/public/a name that is long enough: what it names is not there (a free inode); it is inode #; put right"),
            ("two letters", |e| e[14..16].fill(b'?'), "an entry of /public: its name is damaged; called inode-# now"),
        ];
        for (what, hurt, says) in cases {
            let mut v = made();
            let (at, ino) = (entry(&mut v, "/public", long), v.ino(&format!("/public/{long}")));
            hurt(&mut v.folder("/public")[at..]);
            let mut fs = v.repair(&[&says.replace('#', &ino.to_string())]);
            assert_eq!(fs.read_file(&ALICE, &if what == "two letters" { format!("/public/inode-{ino}") } else { format!("/public/{long}") }).unwrap(), b"this", "{what}");
            assert_eq!(fs.list(&ALICE, "/public").unwrap().len(), 7);
        }
        // It names something of another folder, which is private: it does not lead there, not before a repair either.
        let mut v = made();
        v.0.set_sphere(&ALICE, "/home/alice/2.txt", Sphere::Public).unwrap();
        let (at, private, ino) = (entry(&mut v, "/public", long), v.ino("/home/alice/2.txt"), v.ino(&format!("/public/{long}")));
        wr32(&mut v.folder("/public")[at..], 0, private);
        let mut fs = v.again();
        assert_eq!((fs.read_file(&BOB, &format!("/public/{long}")), fs.remove(&ALICE, &format!("/public/{long}"))), (Err(FsError::Corrupt), Err(FsError::Corrupt)));
        let mut fs = Small(fs).repair(&[&format!("/public/a name that is long enough: what it names is not of this folder; it is inode {ino}; put right")]);
        assert_eq!((fs.read_file(&BOB, &format!("/public/{long}")).unwrap(), fs.read_file(&ALICE, "/home/alice/2.txt").unwrap()), (b"this".to_vec(), body(2, 9000)));
        // A folder in itself, and the top folder in one: nothing goes round in circles.
        for to in ["/public/sub", "/public", "/"] {
            let mut v = made();
            let (at, up, ino) = (entry(&mut v, "/public/sub", "in it"), v.ino(to), v.ino("/public/sub/in it"));
            wr32(&mut v.folder("/public/sub")[at..], 0, up);
            v.folder("/public/sub")[at + 8] = NodeKind::Dir as u8;
            let mut fs = v.again();
            let mut n = 0;
            fs.walk(&ADMIN, "/", &mut |_, _| n += 1).unwrap();
            assert_eq!((n, fs.list(&ADMIN, "/public/sub/in it").err()), (16, Some(FsError::Corrupt)));
            let mut fs = Small(fs).repair(&["/public/sub/in it: what it names is not of this folder; removed", &format!("inode {ino} is allocated but not linked by a folder; back in its folder as /public/sub/inode-{ino}")]);
            assert_eq!(fs.read_file(&ALICE, &format!("/public/sub/inode-{ino}")).unwrap(), b"in");
        }
    }

    #[test]
    fn a_top_folder_that_is_lost() {
        // It is found by what is in it, with the mount.
        let mut v = Small::new();
        garbage(v.record("/"));
        let mut fs = v.again();
        assert_eq!(fs.found(), ["of the top folder, its record is damaged; put right as far as it can be told"]);
        assert!(fs.repair(&ADMIN).unwrap().is_empty());
        assert_eq!(fs.read_file(&ALICE, "/home/alice/3.txt").unwrap(), body(3, 9000));
        assert_eq!((fs.stat(&ADMIN, "/").unwrap().sphere, fs.stat(&ADMIN, "/").unwrap().owner), (Sphere::System, ADMIN_UID));
        // Without that a volume is not opened: with an empty one it would look new.
        let mut v = Small::new();
        garbage(v.folder("/"));
        garbage(v.record("/"));
        let dev = v.0.into_device();
        assert_eq!(AuraFs::mount(dev, 2).err(), Some(FsError::Corrupt));
    }

    #[test]
    fn tables_that_cannot_be_read() {
        // The map: all counts as in use, and is made anew.
        let mut v = Small::new();
        let (map, table) = (u64::from(v.0.sb.bitmap_start), u64::from(v.0.sb.itable_start));
        for i in 0..40 { v.0.write_file(&ALICE, &format!("/public/more {i}"), &body(i, 100), false).unwrap(); }
        let free = v.0.usage().free_blocks;
        let image = v.0.into_device();
        let mut disk = Disk::new(image.clone());
        disk.bad.insert(map);
        let mut fs = AuraFs::mount(disk, 2).unwrap();
        assert_eq!((fs.usage().free_blocks, fs.write_file(&ALICE, "/public/new", b"new", false)), (0, Err(FsError::NoSpace)));
        assert_eq!(fs.repair(&ADMIN).unwrap(), [format!("{free} block(s) are marked in use and belong to nothing (leaked); freed")]);
        assert_eq!(fs.usage().free_blocks, free);
        fs.write_file(&ALICE, "/public/new", b"new", false).unwrap();
        // A part of the table of files. If it can be read later, all is as it was.
        let mut disk = Disk::new(image);
        disk.bad.insert(table + 1);
        let mut fs = AuraFs::mount(disk.clone(), 2).unwrap();
        assert_eq!(fs.found(), ["1 block(s) of the tables cannot be read", "32 file(s) or folder(s) are damaged and cannot be used until `check repair`"]);
        fs.write_file(&ALICE, "/public/new", b"new", false).unwrap();
        assert!(fs.dev.bad.contains(&(table + 1)), "nothing is written over it");
        let told = fs.check().unwrap().errors;
        assert!(told.len() > 20 && fs.hurt() == 32 && fs.dev.bad.contains(&(table + 1)));
        let mut later = fs.dev.clone();
        let fixed = fs.repair(&ADMIN).unwrap();
        assert!(fixed.len() == told.len() && fixed[0] == "a part of the table of files cannot be read; written anew", "{fixed:#?}");
        assert!(fs.check().unwrap().errors.is_empty() && fs.dev.bad.is_empty() && fs.read_file(&ALICE, "/home/alice/3.txt").unwrap() == body(3, 9000));
        later.bad.clear();
        let mut fs = AuraFs::mount(later, 3).unwrap();
        assert!(fs.found().is_empty() && fs.check().unwrap().errors.is_empty() && fs.read_file(&ALICE, "/public/more 39").unwrap() == body(39, 100));
        let mut fs = AuraFs::mount(disk, 3).unwrap();
        fs.dev.bad.clear();
        assert_eq!((fs.check().unwrap().errors.len(), fs.hurt()), (1, 32));
        assert_eq!(fs.repair(&ADMIN).unwrap(), ["a part of the table of files could not be read, and now it can; read"]);
        assert_eq!(fs.read_file(&ALICE, "/public/more 39").unwrap(), body(39, 100));
    }

    /// Takes almost all the room there is: something small needs three blocks.
    fn fill(fs: &mut AuraFs<RamDisk>, p: &str) {
        let mut n = fs.usage().free_blocks as usize;
        for i in 0.. { while fs.write_file(&ADMIN, &format!("{p}{i}"), &vec![1; n * BLOCK], false).is_err() { n -= 1; } if n < 2 { break; } }
        assert!(fs.usage().free_blocks < 3);
    }

    #[test]
    fn a_repair_without_room() {
        // Two have the same blocks, so one needs others. What the first had belongs to nothing now: that is the room.
        let mut v = Small::new();
        let (one, two) = (v.node("/home/alice/1.txt").extents[0].start, v.node("/home/alice/2.txt").extents[0].start);
        fill(&mut v.0, "/all");
        forge(v.record("/public/3.txt"), 40, one);
        let says = ["/public/3.txt: its blocks may be of something else too; it is the administrator's and private now",
            "/home/alice/1.txt: 3 of its blocks belong to another file too; it is the administrator's and private now, and copied", "3 block(s) are marked in use and belong to nothing (leaked); freed"];
        let mut fs = v.repair(&says);
        assert_eq!(fs.read_file(&ADMIN, "/home/alice/1.txt").unwrap(), body(1, 9000));
        // Two that need as much as one gives: the second stays as it is, and the repair says so.
        let mut v = Small::new();
        fill(&mut v.0, "/all");
        let r = v.record("/public/3.txt");
        for (at, x) in [(8, 6 * BLOCK as u32), (36, 2), (40, one), (48, two), (52, 3)] { forge(r, at, x); }
        let mut fs = v.again();
        let fixed = fs.repair(&ADMIN).unwrap();
        assert_eq!(fixed[1..], [says[1], "NOT REPAIRED: /home/alice/2.txt is damaged, and there is no room for a repair", says[2]].map(|s| if s == says[2] { s.replace('3', &(fixed[3][..1])) } else { String::from(s) }));
        assert_eq!((fs.read_file(&ADMIN, "/home/alice/1.txt").unwrap(), fs.read_file(&ADMIN, "/home/alice/2.txt"), fs.hurt()), (body(1, 9000), Err(FsError::Corrupt), 1));
        let mut fs = AuraFs::mount(fs.into_device(), 3).unwrap();
        for i in 0..9 { let _ = fs.remove(&ADMIN, &format!("/all{i}")); }
        fs.repair(&ADMIN).unwrap();
        assert_eq!((fs.read_file(&ADMIN, "/home/alice/2.txt").unwrap(), fs.check().unwrap().errors.len()), (body(2, 9000), 0));
    }
}
