//! Checks an ext volume and repairs it (`check repair`; ext4), as `e2fsck` would. A check is a repair whose changes stay in
//! memory and are thrown away, so both find the same.
//!
//! First every inode in use is read, and the blocks are given to those that are as they were written. Then come those
//! that are not: what can be told of them is put right, and they get what nobody else has. A block that two files name
//! is copied for the second. From that follow the maps of what is in use, and from then on blocks can be handed out
//! again. Then the folders: entries that name nothing go, the others are kept, also those behind a damaged one. What no
//! folder names comes to `lost+found`, and at last the numbers of names are put right.
use super::*;

const IN_USE: &str = "in use";
/// Changes that a check keeps in memory at most.
const KEPT: usize = 16 << 20;
/// Memory for the maps of a small volume; a large one has more ([`crate::check_memory`]).
const MAPS: u64 = 24 << 20;
const LINES: usize = 200;
const C_RESIZE: u32 = 0x10;
const C_DIR_INDEX: u32 = 0x20;
const BOOT: u32 = 5;
const RESIZE: u32 = 7;
// flags of an inode
const FL_IMMUTABLE: u32 = 0x10;
const FL_APPEND: u32 = 0x20;
/// Those that say something of features that a volume which is written here does not have.
const FL_FOREIGN: u32 = 0x2000 | 0x100 | 0x200 | 0x400 | 0x800 | 0x10_0000 | 0x20_0000 | FL_INLINE | 0x4000_0000;
/// Those that are believed in an inode that is damaged.
const FL_KEPT: u32 = 0x3 | 0x8 | 0x40 | 0x80 | 0x1_0000 | 0x2_0000 | FL_INDEX | FL_EXTENTS;

type Run = (u64, u64, u64, bool);

/// What an inode has on the disk. `whole`: all of it is as it should be.
struct Shape { runs: Vec<Run>, tree: BTreeSet<u64>, whole: bool }
/// A folder: the one its ".." names, the one that names it (0: none yet), and what it is called there.
#[derive(Clone, Default)]
struct Folder { up: u32, parent: u32, name: String }
/// An entry of a folder.
#[derive(Clone)]
struct Name { ino: u32, kind: u8, name: Vec<u8> }

struct Mend {
    fix: bool,
    /// What was found: the inode it is about (0: the volume), what is wrong, and what was done.
    said: Vec<(u32, String, String)>,
    more: usize,
    /// The blocks that the volume itself needs: from, to.
    fixed: Vec<(u64, u64)>,
    /// Which blocks are in use, for each group that has any; and what all these maps take, and may take.
    used: Vec<Vec<u8>>,
    held: u64,
    most: u64,
    first: u64,
    bpg: u64,
    /// For each group with inodes in use, what kind each is (0: free), and how many names were found for it.
    kinds: BTreeMap<u32, Vec<u8>>,
    names: BTreeMap<u32, Vec<u16>>,
    /// The number of names an inode says it has, where that is not one.
    had: BTreeMap<u32, u16>,
    folders: BTreeMap<u32, Folder>,
    /// Blocks with attributes, and how many inodes have them.
    attrs: BTreeMap<u64, u32>,
    /// Inodes whose blocks have to be written down anew: all they keep, and what has to be copied for them.
    anew: Vec<(u32, Vec<Run>, Vec<Run>)>,
    /// What the files are called that something was said about.
    called: BTreeMap<u32, (u32, String)>,
    /// Inodes of the volume's own, which no folder names.
    own: BTreeSet<u32>,
    /// Those in no folder for which the volume has no room for one: left as they are.
    adrift: BTreeSet<u32>,
}

impl Mend {
    fn say(&mut self, ino: u32, what: impl Into<String>, done: impl Into<String>) {
        if self.said.len() < LINES { self.said.push((ino, what.into(), done.into())); } else { self.more += 1; }
        if ino != 0 { self.called.entry(ino).or_default(); }
    }
    fn place(&self, b: u64) -> Option<(usize, usize, u8)> { let b = b.checked_sub(self.first)?; Some(((b / self.bpg) as usize, (b % self.bpg) as usize / 8, 1 << (b % self.bpg % 8))) }
    fn is_used(&self, b: u64) -> bool { self.place(b).is_some_and(|(g, i, m)| self.used.get(g).and_then(|v| v.get(i)).is_some_and(|v| v & m != 0)) }
    fn set_used(&mut self, b: u64, on: bool) {
        let Some((g, i, m)) = self.place(b) else { return };
        if self.used[g].is_empty() {
            if !on { return; }
            self.used[g] = vec![0; self.bpg as usize / 8];
            self.held += self.bpg / 8;
        }
        if on { self.used[g][i] |= m; } else { self.used[g][i] &= !m; }
    }
}

/// The kind that entries of a folder give for a mode, 0 if it is none.
fn kind(mode: u16) -> u8 { match mode & S_IFMT { S_IFREG => 1, S_IFDIR => 2, 0x2000 => 3, 0x6000 => 4, 0x1000 => 5, 0xC000 => 6, S_IFLNK => 7, _ => 0 } }
fn text_len(b: &[u8]) -> usize { b.iter().position(|&c| c == 0).unwrap_or(b.len()) }

impl<S: Sectors> Ext<S> {
    /// Whether all that is in this volume is of a kind that is known here well enough to judge it.
    pub(super) fn known(&self) -> bool { self.compat & C_SPARSE_2 == 0 && self.incompat & !(WRITE_INCOMPAT | I_RECOVER) == 0 && self.ro_compat & !(WRITE_RO | R_ORPHANS) == 0 }

    pub fn verify(&mut self) -> Result<Vec<String>> {
        if !self.known() { return self.glance(); }
        match self.mend(false) { Err(FsError::TooLarge) => self.glance(), r => r }
    }

    /// Repairs what [`Ext::verify`] finds. Returns what was changed (empty: nothing needed it).
    pub fn mend_all(&mut self) -> Result<Vec<String>> {
        if self.parts.busy() { return Err(FsError::Busy); }
        if self.want_ro { return Err(FsError::ReadOnly); }
        if !self.known() || self.incompat & I_EXTENTS == 0 { return Err(FsError::Unsupported); }
        if self.ro && self.hurt.is_empty() { return Err(FsError::ReadOnly); }
        let said = self.mend(true);
        // What was not written yet is given up; the volume is read as it is now.
        self.undo();
        self.sync()?;
        self.load()?;
        said
    }

    fn mend(&mut self, fix: bool) -> Result<Vec<String>> {
        let mut m = Mend { fix, said: Vec::new(), more: 0, fixed: Vec::new(), used: vec![Vec::new(); self.groups as usize], held: 0, most: MAPS + crate::check_memory(self.dev.sector_count()), first: self.first_data, bpg: self.bpg as u64, kinds: BTreeMap::new(), names: BTreeMap::new(), had: BTreeMap::new(),
            folders: BTreeMap::new(), attrs: BTreeMap::new(), anew: Vec::new(), called: BTreeMap::new(), own: BTreeSet::new(), adrift: BTreeSet::new() };
        for (what, done) in self.hurt.clone() { m.say(0, what, done); }
        let ro = core::mem::replace(&mut self.ro, false);
        let features = (self.compat, self.incompat, self.ro_compat);
        (self.mending, self.dry) = (true, !fix);
        let r = self.mend_steps(&mut m).and_then(|()| if fix { self.commit().and_then(|()| self.dev.flush()) } else { Ok(()) });
        if !fix || r.is_err() { self.undo(); (self.compat, self.incompat, self.ro_compat) = features; }
        (self.mending, self.dry) = (false, false);
        self.ro = ro;
        match r {
            // A check keeps what it would change in memory. What it has found by then is worth telling.
            Err(FsError::TooLarge) if !fix && !m.said.is_empty() => m.say(0, "too much is damaged for the check to go on (a repair can)", "stopped"),
            r => r?,
        }
        let mut out: Vec<String> = m.said.iter().map(|(ino, what, done)| {
            let about = if *ino == 0 { String::new() } else { format!("{}: ", self.path_of(&m, *ino)) };
            if done.is_empty() { format!("NOT REPAIRED: {about}{what}") } else if fix { format!("{about}{what}; {done}") } else { format!("{about}{what}") }
        }).collect();
        if m.more > 0 { out.push(format!("and {} more", m.more)); }
        Ok(out)
    }

    fn path_of(&self, m: &Mend, ino: u32) -> String {
        if ino == ROOT { return String::from("/"); }
        let (mut at, mut path) = (ino, String::new());
        for _ in 0..64 {
            if at == ROOT { return path; }
            let (parent, name) = match m.folders.get(&at) { Some(f) if f.parent != 0 => (f.parent, &f.name), _ => match m.called.get(&at) { Some((p, n)) if *p != 0 => (*p, n), _ => break } };
            path = format!("/{name}{path}");
            at = parent;
        }
        format!("inode {ino}{path}")
    }

    /// Writes what was changed, if that is much by now.
    fn save(&mut self, m: &Mend) -> Result<()> {
        if m.held > m.most { return Err(FsError::TooLarge); }
        if m.fix { if self.changed.len() >= 64 { self.commit()?; } } else if self.changed.len() * self.bs as usize > KEPT { return Err(FsError::TooLarge); }
        Ok(())
    }

    fn mend_steps(&mut self, m: &mut Mend) -> Result<()> {
        self.mend_volume(m)?;
        self.mend_journal(m)?;
        self.mend_resize(m)?;
        self.fix_places(m);
        self.mend_inodes(m)?;
        self.mend_orphans(m)?;
        self.mend_maps(m)?;
        self.mend_blocks(m)?;
        self.mend_folders(m)?;
        self.mend_tree(m)?;
        self.mend_names(m)?;
        self.find_names(m)?;
        // Dates to come: when the volume was mounted, written and checked. It may be this machine's clock that is wrong, so
        // they are not worth a word.
        if self.old_sb.is_some() && self.clock != 0 {
            let now = self.clock;
            for (low, high) in [(44, 0x275), (48, 0x274), (64, 0x277)] {
                if le32(&self.sb, low) as u64 | (self.sb[high] as u64) << 32 > now { let sb = self.sb_mut(); put32(sb, low, now as u32); sb[high] = (now >> 32) as u8; }
            }
        }
        Ok(())
    }

    /// What those are called that something was said about, where that is not known yet.
    fn find_names(&mut self, m: &mut Mend) -> Result<()> {
        let mut left = m.called.iter().filter(|(i, c)| c.0 == 0 && !m.folders.contains_key(i) && !m.own.contains(i)).count();
        for dir in m.folders.keys().copied().collect::<Vec<_>>() {
            if left == 0 { break; }
            let n = self.inode(dir)?;
            for e in self.dir_entries(&n)? { if let Some(c) = m.called.get_mut(&e.ino).filter(|c| c.0 == 0 && !e.name.starts_with('.')) { *c = (dir, e.name); left = left.saturating_sub(1); } }
        }
        Ok(())
    }

    // ---- the volume itself
    fn mend_volume(&mut self, m: &mut Mend) -> Result<()> {
        // What the journal had for the volume before it was damaged, and what the copies had.
        for (home, (at, escaped)) in core::mem::take(&mut self.in_log).into_iter().filter(|_| m.fix) {
            let b = Journal::plain(read_at(&mut self.dev, at * self.bs, self.bs as usize)?, escaped);
            write_at(&mut self.dev, home * self.bs, &b)?;
        }
        if !self.hurt.is_empty() { self.sb_mut(); }
        for g in self.regained.clone() { self.gd_mut(g); }
        // Files that keep count of who has how much, on a volume without that.
        if [0x240, 0x244, 0x26C].iter().any(|&o| le32(&self.sb, o) != 0) {
            for o in [0x240, 0x244, 0x26C] { put32(self.sb_mut(), o, 0); }
            m.say(0, "the superblock names files for quotas that there are not", "cleared");
        }
        if le16(&self.sb, 0x3A) & 2 != 0 {
            put16(self.sb_mut(), 0x3A, 1);
            m.say(0, "the volume is marked as having errors", "cleared");
        }
        Ok(())
    }

    /// The journal, if it could not be used at the mount: its inode comes back from the copy in the superblock, and it is
    /// made empty. If it has no place any more, the volume goes on without one.
    fn mend_journal(&mut self, m: &mut Mend) -> Result<()> {
        let inum = le32(&self.sb, 0xE0);
        if self.compat & C_HAS_JOURNAL == 0 || inum == 0 { return Ok(()); }
        m.own.insert(inum);
        if let Some(l) = &mut self.log { if m.fix { l.forgive(); } return Ok(()); }
        if !self.hurt.iter().any(|h| h.0 == HURT_JOURNAL) { return Ok(()); }
        self.incompat &= !I_RECOVER;
        let i = self.incompat;
        put32(self.sb_mut(), 96, i);
        let good = |fs: &mut Self, m: &Mend, n: &Inode| -> Result<Option<Shape>> {
            if kind(n.mode()) != 1 { return Ok(None); }
            let s = fs.shape(m, n)?;
            let end = s.runs.iter().map(|r| r.2).sum::<u64>();
            Ok((s.whole && fs.log_can_be(&s.runs) && end >= 1024 && end * fs.bs <= u32::MAX as u64 * 1024).then_some(s))
        };
        // The inode, or the copy if that is more like a journal: it begins like one, and all its blocks are in use.
        let mut found: Option<(u32, bool, Inode, Shape)> = None;
        for (copy, n) in [(false, Some(self.inode(inum)?)), (true, self.log_copy(inum))] {
            let Some(n) = n else { continue };
            let Some(s) = good(self, m, &n)? else { continue };
            let like = jbd2::is_one(&self.block(s.runs[0].1)?) as u32 + self.all_used(&s.runs)? as u32;
            if found.as_ref().is_none_or(|f| like > f.0) { found = Some((like, copy, n, s)); }
        }
        if let Some((_, copy, n, s)) = &mut found {
            if *copy { self.count_blocks(n, s); self.put_inode(n)?; }
            else if self.sb[0xFD] == 1 {
                let (map, size) = (n.iblock().to_vec(), n.size());
                let sb = self.sb_mut();
                sb[0x10C..0x10C + 60].copy_from_slice(&map);
                put32(sb, 0x10C + 60, (size >> 32) as u32);
                put32(sb, 0x10C + 64, size as u32);
            }
        }
        let Some((.., Shape { runs, .. })) = found else {
            self.no_journal();
            self.clear_inode(inum)?;
            m.own.remove(&inum);
            m.say(0, "nothing is left of the journal", "the volume goes on without one");
            return Ok(());
        };
        let len = runs.iter().map(|r| r.2).sum::<u64>();
        let mut blk = vec![0; self.bs as usize];
        // A number that nothing in the log can go on from.
        let next = crc32c(self.clock as u32, &self.block(runs[0].1)?);
        blk[..jbd2::SUPER].copy_from_slice(&Journal::fresh(len as u32, self.bs, &self.sb[104..120], next));
        self.put_block(runs[0].1, blk)
    }
    /// Whether the maps say of all these blocks that they are in use. (A damaged map says nothing.)
    fn all_used(&mut self, runs: &[Run]) -> Result<bool> {
        for r in runs {
            let mut b = r.1;
            while b < r.1 + r.2 {
                let (g, first) = (((b - self.first_data) / self.bpg as u64) as u32, (b - self.first_data) / self.bpg as u64 * self.bpg as u64 + self.first_data);
                let Some(map) = self.blocks_used(g)? else { return Ok(false) };
                let end = (r.1 + r.2).min(first + self.bpg as u64);
                if !(b - first..end - first).all(|i| map[i as usize / 8] & 1 << (i % 8) != 0) { return Ok(false); }
                b = end;
            }
        }
        Ok(true)
    }
    /// Says in the superblock that there is no journal.
    fn no_journal(&mut self) {
        self.compat &= !C_HAS_JOURNAL;
        self.incompat &= !I_RECOVER;
        let (c, i) = (self.compat, self.incompat);
        let sb = self.sb_mut();
        put32(sb, 92, c);
        put32(sb, 96, i);
        put32(sb, 0xE0, 0);
        sb[0xFD] = 0;
        sb[0x10C..0x10C + 68].fill(0);
    }

    /// The inode that keeps room for more group descriptors: if it is not exactly what it has to be, the room is given up.
    fn mend_resize(&mut self, m: &mut Mend) -> Result<()> {
        let room = le16(&self.sb, 0xCE) as u64;
        if self.compat & C_RESIZE == 0 {
            if room != 0 { put16(self.sb_mut(), 0xCE, 0); m.say(0, "there is room for growing that belongs to nothing", "given up"); }
            return Ok(());
        }
        let mut n = self.inode(RESIZE)?;
        let (ptrs, have) = (self.bs / 4, self.gdt.len() as u64 / self.bs);
        let top = le32(n.iblock(), 52) as u64;
        if self.inode_holds(&n) && kind(n.mode()) == 1 && top > self.first_data && top < self.blocks && self.first_data + have + room < self.blocks {
            // What is in its blocks follows from the layout. Without checksums, where they are may be what is damaged: what
            // is there has to be like it then, or it could be something else that is written over.
            let copies: Vec<u32> = (1..self.groups).filter(|&g| self.has_super(g)).take(ptrs as usize).collect();
            let like = |is: &[u8], want: &[u8]| { let same = |set: bool| is.chunks(4).zip(want.chunks(4)).filter(|(a, b)| (**b != [0; 4]) == set && a != b).count(); let all = want.chunks(4).filter(|w| **w != [0; 4]).count(); same(true) * 2 <= all && same(false) <= 16 };
            let block_at = |j: u64| {
                let at = self.first_data + 1 + have + j;
                let mut b = vec![0; self.bs as usize];
                for (i, &g) in copies.iter().enumerate() { put32(&mut b, i * 4, (at + g as u64 * self.bpg as u64) as u32); }
                (at, b)
            };
            let mut list = vec![0; self.bs as usize];
            for j in 0..room { put32(&mut list, ((have + j) % ptrs * 4) as usize, block_at(j).0 as u32); }
            let all: Vec<_> = (0..room).map(block_at).collect();
            let (mut known, mut wrong) = (true, false);
            for (at, want) in all.iter().map(|(at, b)| (*at, b)).chain([(top, &list)]) {
                let is = self.block(at)?;
                known &= self.csum() || like(&is, want);
                wrong |= is != *want;
            }
            if known {
                if wrong { for (at, b) in all { self.put_block(at, b)?; } self.put_block(top, list)?; self.save(m)?; }
                let was = n.raw.clone();
                n.set_links(1);
                n.raw[0x28..0x28 + 60].fill(0);
                put32(&mut n.raw, 0x28 + 52, top as u32);
                put32(&mut n.raw, 0x20, 0);
                put32(&mut n.raw, 0x68, 0);
                put16(&mut n.raw, 0x76, 0);
                self.count_blocks(&mut n, &Shape { runs: vec![(0, top, 1 + room * (1 + copies.len() as u64), true)], tree: BTreeSet::new(), whole: true });
                if n.raw != was { wrong = true; self.put_inode(&mut n)?; }
                if wrong { m.say(0, "the list of the room for growing is damaged", "put right"); }
                m.own.insert(RESIZE);
                return Ok(());
            }
        }
        self.compat &= !C_RESIZE;
        let c = self.compat;
        put32(self.sb_mut(), 92, c);
        put16(self.sb_mut(), 0xCE, 0);
        self.clear_inode(RESIZE)?;
        m.say(0, "the list of the room for growing is damaged", "the room is given up (the volume cannot be made larger in use)");
        Ok(())
    }

    fn clear_inode(&mut self, ino: u32) -> Result<()> {
        // All zero needs no checksum.
        let at = self.inode_loc(ino)?;
        let (b, o) = (at / self.bs, (at % self.bs) as usize);
        let mut blk = self.block(b)?;
        blk[o..o + self.isz].fill(0);
        self.put_block(b, blk)
    }

    /// Marks what the volume itself needs.
    fn fix_places(&mut self, m: &mut Mend) {
        let mut v: Vec<(u64, u64)> = self.places().into_iter().filter(|p| p.0 < self.blocks).map(|(at, n)| (at, at.saturating_add(n).min(self.blocks))).collect();
        v.sort_unstable();
        let mut twice = false;
        for (from, to) in v {
            for b in from..to { m.set_used(b, true); }
            match m.fixed.last_mut() { Some(l) if from <= l.1 => { twice |= from < l.1; l.1 = l.1.max(to); } _ => m.fixed.push((from, to)) }
        }
        if twice { m.say(0, "two groups have their maps or inodes at the same place", ""); }
    }

    // ---- what an inode has
    /// Whether blocks `p..p + n` can be a file's.
    fn can_be(&self, m: &Mend, p: u64, n: u64) -> bool {
        p > 0 && p >= self.first_data && p.checked_add(n).is_some_and(|e| e <= self.blocks && {
            let i = m.fixed.partition_point(|f| f.1 <= p);
            m.fixed.get(i).is_none_or(|f| f.0 >= e)
        })
    }
    /// Whether a node of an extent tree is one, with `depth` levels below it.
    fn is_node(node: &[u8], depth: Option<u16>) -> bool {
        let (count, max, of, room) = (le16(node, 2), le16(node, 4), le16(node, 6), (node.len() as u16 as usize - 12) / 12);
        le16(node, 0) == EXT_MAGIC && count <= max && max as usize <= room && max as usize + 2 >= room && depth.map_or(of <= 5, |d| of == d)
    }

    fn shape(&mut self, m: &Mend, n: &Inode) -> Result<Shape> {
        let mut s = Shape { runs: Vec::new(), tree: BTreeSet::new(), whole: true };
        let ib = n.iblock().to_vec();
        if n.flags() & FL_EXTENTS != 0 {
            if Self::is_node(&ib, None) { self.shape_node(m, n, &ib, (0, 1 << 32), &mut s)?; } else { s.whole = false; }
            return Ok(s);
        }
        for i in 0..12 { self.shape_pointer(m, i as u64, le32(&ib, i * 4) as u64, &mut s); }
        let (mut l, per) = (12, self.bs / 4);
        for (level, i) in [(1u32, 12), (2, 13), (3, 14)] {
            self.shape_list(m, le32(&ib, i * 4) as u64, level, l, &mut s)?;
            l += per.pow(level);
        }
        Ok(s)
    }
    fn shape_pointer(&self, m: &Mend, l: u64, p: u64, s: &mut Shape) {
        if p == 0 { return; }
        if l >= 1 << 32 || !self.can_be(m, p, 1) { s.whole = false; return; }
        match s.runs.last_mut() { Some(r) if r.0 + r.2 == l && r.1 + r.2 == p => r.2 += 1, _ => s.runs.push((l, p, 1, true)) }
    }
    fn shape_list(&mut self, m: &Mend, at: u64, level: u32, l: u64, s: &mut Shape) -> Result<()> {
        if at == 0 { return Ok(()); }
        if !self.can_be(m, at, 1) || !s.tree.insert(at) { s.whole = false; return Ok(()); }
        let (list, each) = (self.block(at)?, (self.bs / 4).pow(level - 1));
        for (i, p) in list.chunks_exact(4).map(|p| le32(p, 0) as u64).enumerate() {
            let l = l + i as u64 * each;
            if level == 1 { self.shape_pointer(m, l, p, s); } else { self.shape_list(m, p, level - 1, l, s)?; }
        }
        Ok(())
    }
    fn shape_node(&mut self, m: &Mend, n: &Inode, node: &[u8], range: (u64, u64), s: &mut Shape) -> Result<()> {
        let (count, depth, mut at) = (le16(node, 2) as usize, le16(node, 6), range.0);
        if depth > 0 && count == 0 { s.whole = false; }
        for i in 0..count {
            let e = &node[12 + i * 12..24 + i * 12];
            let l = le32(e, 0) as u64;
            if depth == 0 {
                let (len, p) = (le16(e, 4) as u64, (le16(e, 6) as u64) << 32 | le32(e, 8) as u64);
                let (len, written) = if len > MAX_LEN { (len - MAX_LEN, false) } else { (len, true) };
                if len == 0 || l < at || l + len > range.1 || !self.can_be(m, p, len) { s.whole = false; continue; }
                s.runs.push((l, p, len, written));
                at = l + len;
                continue;
            }
            let child = (le16(e, 8) as u64) << 32 | le32(e, 4) as u64;
            let end = if i + 1 < count { le32(node, 24 + i * 12) as u64 } else { range.1 };
            if l < at || end <= l || end > range.1 || !self.can_be(m, child, 1) || !s.tree.insert(child) { s.whole = false; continue; }
            let b = self.block(child)?;
            if !Self::is_node(&b, Some(depth - 1)) || le16(&b, 2) == 0 { s.whole = false; continue; }
            s.whole &= le32(&b, 12) as u64 == l && self.node_holds(n, &b);
            self.shape_node(m, n, &b, (l, end), s)?;
            at = l + 1;
        }
        Ok(())
    }

    // ---- extended attributes
    /// Whether what is in `b` from `from` on are attributes, whose values' places are counted from `base`.
    fn attrs_hold(b: &[u8], from: usize, base: usize) -> bool {
        let (mut o, mut taken) = (from, Vec::new());
        loop {
            if o + 4 > b.len() { return false; }
            if le32(b, o) == 0 { break; }
            if o + 16 > b.len() { return false; }
            let (long, place, elsewhere, size, hash) = (b[o] as usize, le16(b, o + 2) as usize, le32(b, o + 4), le32(b, o + 8) as usize, le32(b, o + 12));
            let next = o + (16 + long).next_multiple_of(4);
            if elsewhere != 0 || next > b.len() || size > b.len() || size > 0 && base + place + size > b.len() { return false; }
            let (name, value) = (&b[o + 16..o + 16 + long], if size > 0 { &b[base + place..base + place + size] } else { &[] });
            if hash != 0 && name.is_ascii() {
                let mut h = name.iter().fold(0u32, |h, &c| h << 5 ^ h >> 27 ^ c as u32);
                for w in value.chunks(4) { let mut v = [0; 4]; v[..w.len()].copy_from_slice(w); h = h << 16 ^ h >> 16 ^ u32::from_le_bytes(v); }
                if h != hash { return false; }
            }
            if size > 0 { taken.push((base + place, base + place + size.next_multiple_of(4))); }
            o = next;
        }
        taken.sort_unstable();
        taken.first().is_none_or(|t| t.0 >= o + 4) && taken.windows(2).all(|w| w[0].1 <= w[1].0)
    }
    fn attr_block_holds(&mut self, m: &Mend, at: u64) -> Result<bool> {
        if !self.can_be(m, at, 1) { return Ok(false); }
        let b = self.block(at)?;
        Ok(le32(&b, 0) == ATTRS && le32(&b, 8) == 1 && (!self.csum() || self.attr_sum(at, &b) == le32(&b, 16)) && Self::attrs_hold(&b, 32, 0))
    }

    // ---- inodes
    /// What an inode in use has to be: the inode, its kind, and what it has. None: nothing in it says that. `doubtful`: it
    /// is known to be damaged.
    fn right(&mut self, m: &Mend, n: &Inode, doubtful: bool) -> Result<Option<(Inode, u8, Shape)>> {
        let mut t = n.clone();
        // Whatever it says, this one is a folder.
        let mut what = if n.ino == ROOT && kind(n.mode()) != 2 { 0 } else { kind(n.mode()) };
        let tree = Self::is_node(n.iblock(), None);
        let mut f = n.flags() & !FL_FOREIGN;
        if doubtful { f &= FL_KEPT; }
        if self.ro_compat & R_HUGE_FILE == 0 { f &= !FL_HUGE; }
        if what != 2 || self.compat & C_DIR_INDEX == 0 { f &= !FL_INDEX; }
        if (3..=6).contains(&what) {
            if tree || n.iblock()[16..].iter().any(|&b| b != 0) || doubtful && n.iblock()[8..].iter().any(|&b| b != 0) { return Ok(None); }
            f &= !(FL_IMMUTABLE | FL_APPEND | FL_EXTENTS | FL_HUGE);
            t.set_size(0);
        } else if tree { f |= FL_EXTENTS; } else { f &= !FL_EXTENTS; }
        put32(&mut t.raw, 0x20, f);
        put32(&mut t.raw, 0x14, 0);
        put32(&mut t.raw, 0x70, 0);
        if t.links() == 0 { t.set_links(1); }
        if self.isz > 128 { self.right_extra(&mut t, doubtful); }
        let attr = Self::attr_block(&t);
        if attr != 0 && !self.attr_block_holds(m, attr)? { put32(&mut t.raw, 0x68, 0); put16(&mut t.raw, 0x76, 0); }
        let none = Shape { runs: Vec::new(), tree: BTreeSet::new(), whole: true };
        let mut s = if (3..=6).contains(&what) || what == 7 && !tree { none } else { self.shape(m, &t)? };
        let written = s.runs.iter().filter(|r| r.3).map(|r| r.0 + r.2).max().unwrap_or(0);
        if what == 0 {
            // The mode is lost. A folder begins with an entry for itself.
            let Some(first) = s.runs.first().filter(|_| tree || s.whole).copied() else { return Ok(None) };
            let b = self.block(first.1)?;
            what = if first.0 == 0 && le32(&b, 0) == n.ino && b[6..12] == [1, 2, b'.', 0, 0, 0] { 2 } else { 1 };
            if n.ino == ROOT && what != 2 { return Ok(None); }
            put16(&mut t.raw, 0, if n.ino == ROOT { S_IFDIR | 0o755 } else if what == 2 { S_IFDIR | 0o700 } else { S_IFREG | 0o600 });
        }
        match what {
            1 => {
                if doubtful && !tree && !s.whole && s.runs.is_empty() { return Ok(None); }
                let (size, most) = (t.size(), if tree { (1u64 << 32) * self.bs - 1 } else { let p = self.bs / 4; ((12 + p + p * p + p * p * p) * self.bs).min((1 << 32) * 512) });
                if m.own.contains(&n.ino) {
                    // The journal and its like: all of it is there, and nothing else.
                    if s.runs.iter().try_fold(0, |at, r| (r.0 == at && r.3).then_some(at + r.2)).is_none_or(|end| end == 0) { return Ok(None); }
                    t.set_size(written * self.bs);
                    t.set_links(1);
                } else if size > most || written > 0 && size < (written - 1) * self.bs || doubtful && self.csum() && written > 0 && size > written * self.bs { t.set_size(written * self.bs); }
            }
            2 => {
                if doubtful && s.runs.is_empty() { return Ok(None); }
                // Without gaps, and all of it written.
                let mut at = 0;
                for r in &mut s.runs { if r.0 != at || !r.3 { s.whole = false; (r.0, r.3) = (at, true); } at += r.2; }
                t.set_size(at * self.bs);
            }
            7 => {
                let mut target = if tree {
                    let [(0, p, 1, true)] = s.runs[..] else { return Ok(None) };
                    self.block(p)?
                } else { t.iblock().to_vec() };
                let len = text_len(&target);
                if len == 0 || len == target.len() { return Ok(None); }
                if tree && len < 60 {
                    // Short enough to be in the inode, and so it has to be there.
                    target.truncate(len);
                    target.resize(60, 0);
                    t.raw[0x28..0x28 + 60].copy_from_slice(&target);
                    put32(&mut t.raw, 0x20, f & !FL_EXTENTS);
                    s = Shape { runs: Vec::new(), tree: BTreeSet::new(), whole: true };
                }
                t.set_size(len as u64);
            }
            _ => {}
        }
        self.count_blocks(&mut t, &s);
        Ok(Some((t, what, s)))
    }

    /// How much an inode has, as it says it.
    fn count_blocks(&self, n: &mut Inode, s: &Shape) {
        let all = s.runs.iter().map(|r| r.2).sum::<u64>() + s.tree.len() as u64 + (Self::attr_block(n) != 0) as u64;
        let all = if n.flags() & FL_HUGE != 0 { all } else { all * (self.bs / 512) };
        put32(&mut n.raw, 0x1C, all as u32);
        put16(&mut n.raw, 0x74, (all >> 32) as u16);
    }

    /// The part of an inode behind its first 128 bytes: how long it is, the attributes behind it, and dates.
    fn right_extra(&self, t: &mut Inode, doubtful: bool) {
        let most = self.isz - 128;
        let want = (le16(&self.sb, 0x15E) as usize).max(32).min(most);
        let extra = le16(&t.raw, 0x80) as usize;
        let named = |e: usize| 128 + e + 4 <= self.isz && le32(&t.raw, 128 + e) == ATTRS;
        let extra = if extra != 0 && (extra < 4 || extra > most || extra % 4 != 0) || doubtful && extra != want && (named(want) || !named(extra)) { want } else { extra };
        put16(&mut t.raw, 0x80, extra as u16);
        let at = 128 + extra;
        if at + 4 < self.isz && le32(&t.raw, at) == ATTRS && !Self::attrs_hold(&t.raw, at + 4, at + 4) { t.raw[at..].fill(0); }
        for (low, high) in [(0xC, 0x84), (0x10, 0x88), (8, 0x8C), (0x90, 0x94)] {
            if high + 4 <= at && le32(&t.raw, low) >> 31 == 1 && t.raw[high] & 3 == 3 { t.raw[high] &= !3; }
        }
    }

    /// How many inodes of a group may be in use: behind them nothing was ever written.
    fn scanned(&self, g: u32) -> u32 {
        if self.ro_compat & (R_GDT_CSUM | R_METADATA_CSUM) == 0 { return self.ipg; }
        if self.gflags(g) & BG_INODE_UNINIT != 0 { 0 } else { self.ipg.saturating_sub(self.gd16(g, 0x1C, 0x32)) }
    }

    fn mend_inodes(&mut self, m: &mut Mend) -> Result<()> {
        let first = self.first_ino();
        if self.compat & C_ORPHAN_FILE != 0 {
            let ino = le32(&self.sb, 0x280);
            if self.is_orphan_file(m, ino)? { m.own.insert(ino); } else { self.drop_own(m, ino)?; }
            if self.compat & (C_ORPHAN_FILE | C_HAS_JOURNAL) == C_ORPHAN_FILE { self.drop_orphan_file(m)?; }
        }
        let mut later = Vec::new();
        for g in 0..self.groups {
            let (count, per) = (self.scanned(g), (self.bs / self.isz as u64) as u32);
            for from in (0..count).step_by(per as usize) {
                let blk = self.block(self.inode_table(g) + (from / per) as u64)?;
                for i in from..(from + per).min(count) {
                    let o = (i - from) as usize * self.isz;
                    let raw = &blk[o..o + self.isz];
                    if raw.iter().all(|&b| b == 0) { continue; }
                    let n = Inode { ino: g * self.ipg + i + 1, raw: raw.to_vec() };
                    let holds = self.inode_holds(&n);
                    if n.ino < first && n.ino != ROOT && !m.own.contains(&n.ino) {
                        // Nothing here knows what the others are for. They have a mode if they are used.
                        if holds && n.is_blank() && le32(&n.raw, 0x14) == 0 { continue; }
                        let mut good = None;
                        if n.ino == 1 {
                            // The places where the disk is broken: a list of blocks, and nothing else.
                            if n.mode() == 0 && n.links() == 0 && n.flags() == 0 && le32(&n.raw, 0x14) == 0 && Self::attr_block(&n) == 0 && n.owner() == (0, 0) { good = Some(self.shape(m, &n)?); }
                        } else if n.ino == BOOT { good = self.right(m, &n, false)?.filter(|(t, what, _)| t.raw == n.raw && *what == 1).map(|r| r.2); }
                        if let Some(s) = good.filter(|s| holds && s.whole) { if self.take(m, &s) { continue; } }
                        self.clear_inode(n.ino)?;
                        m.say(0, format!("inode {}, which the format keeps for itself, is damaged", n.ino), "cleared");
                        continue;
                    }
                    if n.ino == RESIZE { m.set_used(le32(n.iblock(), 52) as u64, true); continue; }
                    let gone = le32(&n.raw, 0x14);
                    if n.links() == 0 && !(gone == 0 && kind(n.mode()) != 0 && (!holds || !self.csum())) {
                        if !holds || gone == 0 && n.mode() != 0 || (1..=self.ipg * self.groups).contains(&gone) {
                            self.clear_inode(n.ino)?;
                            // Of one that was never used nothing is lost, whatever is there.
                            if !self.regained.contains(&g) { m.say(0, format!("inode {} is free and damaged", n.ino), "cleared"); }
                        }
                        continue;
                    }
                    if !holds && self.regained.contains(&g) { self.clear_inode(n.ino)?; continue; }
                    if !self.sound(m, &n, holds)? { later.push(n.ino); }
                }
                self.save(m)?;
            }
        }
        for ino in later { self.mend_inode(m, ino)?; self.save(m)?; }
        // The attributes' own count of who has them.
        for (at, count) in m.attrs.clone() {
            let mut b = self.block(at)?;
            if le32(&b, 4) == count { continue; }
            put32(&mut b, 4, count);
            if self.csum() { let c = self.attr_sum(at, &b); put32(&mut b, 16, c); }
            self.put_block(at, b)?;
            m.say(0, format!("a block of attributes (at {at}) counts wrong who has it"), "put right");
        }
        Ok(())
    }

    /// Whether inode `ino` is the file for the list of files that are being deleted. Its blocks say so at their end.
    fn is_orphan_file(&mut self, m: &Mend, ino: u32) -> Result<bool> {
        let Ok(n) = self.inode(ino) else { return Ok(false) };
        if !self.inode_holds(&n) || kind(n.mode()) != 1 || n.size() == 0 || n.size() % self.bs != 0 { return Ok(false); }
        let s = self.shape(m, &n)?;
        let blocks: Vec<u64> = s.runs.iter().flat_map(|r| r.1..r.1 + r.2).take(1024).collect();
        let mut marked = 0;
        for &b in &blocks { if le32(&self.block(b)?, self.bs as usize - 8) == 0x0B10_CA04 { marked += 1; } }
        Ok(s.whole && marked > 0 && marked * 2 >= blocks.len() && blocks.len() as u64 * self.bs == n.size())
    }
    /// Takes the blocks for an inode, if nobody has any of them.
    fn take(&mut self, m: &mut Mend, s: &Shape) -> bool {
        let all = || s.runs.iter().flat_map(|r| r.1..r.1 + r.2).chain(s.tree.iter().copied());
        let mut n = 0;
        for b in all() { if m.is_used(b) { break; } m.set_used(b, true); n += 1; }
        if all().nth(n).is_none() { return true; }
        for b in all().take(n) { m.set_used(b, false); }
        false
    }
    fn enter(&mut self, m: &mut Mend, n: &Inode, what: u8) {
        let (g, i) = ((n.ino - 1) / self.ipg, ((n.ino - 1) % self.ipg) as usize);
        // With what is counted for the names.
        if !m.kinds.contains_key(&g) { m.held += self.ipg as u64 * 3; }
        m.kinds.entry(g).or_insert_with(|| vec![0; self.ipg as usize])[i] = what;
        if n.links() != 1 || what == 2 { m.had.insert(n.ino, n.links()); }
        if what == 2 { m.folders.insert(n.ino, Folder::default()); m.held += 96; }
        let a = Self::attr_block(n);
        if a != 0 { *m.attrs.entry(a).or_default() += 1; m.set_used(a, true); }
    }
    /// Whether the block of attributes can be this inode's: it is nobody's, or others have it for the same.
    fn attrs_free(m: &Mend, n: &Inode) -> bool { let a = Self::attr_block(n); a == 0 || m.attrs.contains_key(&a) || !m.is_used(a) }

    /// Whether an inode is as it was written, and nobody has its blocks. Then they are its own.
    fn sound(&mut self, m: &mut Mend, n: &Inode, holds: bool) -> Result<bool> {
        if !holds || n.links() == 0 { return Ok(false); }
        let Some((t, what, s)) = self.right(m, n, false)? else { return Ok(false) };
        if t.raw != n.raw || !s.whole || !Self::attrs_free(m, n) || !self.take(m, &s) { return Ok(false); }
        self.enter(m, n, what);
        Ok(true)
    }

    fn mend_inode(&mut self, m: &mut Mend, ino: u32) -> Result<()> {
        let n = self.inode(ino)?;
        let holds = self.inode_holds(&n);
        let own = m.own.contains(&ino);
        let Some((mut t, what, s)) = self.right(m, &n, !holds)?.filter(|(_, what, s)| !own || *what == 1 && s.whole) else {
            self.clear_inode(ino)?;
            if m.own.remove(&ino) { return self.drop_own(m, ino); }
            m.say(0, format!("inode {ino} is damaged, and nothing in it can be read"), "cleared");
            return Ok(());
        };
        if !Self::attrs_free(m, &t) { put32(&mut t.raw, 0x68, 0); put16(&mut t.raw, 0x76, 0); self.count_blocks(&mut t, &s); }
        let lost = Self::attr_block(&n) != Self::attr_block(&t);
        if s.whole && self.take(m, &s) {
            if t.links() != n.links() && n.links() != 0 { t.set_links(n.links()); }
            self.put_inode(&mut t)?;
            m.say(ino, if lost { "its inode is damaged, and its attributes are lost" } else { "its inode is damaged" }, "put right");
        } else {
            // What is its own, and what another has too.
            let (mut keep, mut copy): (Vec<Run>, Vec<Run>) = (Vec::new(), Vec::new());
            for &(l, p, c, written) in &s.runs {
                for k in 0..c {
                    let to = if m.is_used(p + k) { &mut copy } else { m.set_used(p + k, true); &mut keep };
                    match to.last_mut() { Some(r) if r.0 + r.2 == l + k && r.1 + r.2 == p + k && r.3 == written => r.2 += 1, _ => to.push((l + k, p + k, 1, written)) }
                }
            }
            if what == 7 && keep.is_empty() {
                self.clear_inode(ino)?;
                m.say(0, format!("inode {ino} is a link, and where it leads is lost"), "cleared");
                return Ok(());
            }
            let had = le32(&n.raw, 0x1C) as u64 / (self.bs / 512);
            let have = keep.iter().chain(&copy).map(|r| r.2).sum::<u64>();
            m.say(ino, if copy.is_empty() { format!("where its blocks are is damaged; {have} of about {had} are found") } else { format!("{} of its blocks belong to another file too", copy.iter().map(|r| r.2).sum::<u64>()) },
                if copy.is_empty() { "written down anew" } else if what == 1 { "copied" } else { "left to that one" });
            if what != 1 { copy.clear(); }
            self.put_inode(&mut t)?;
            m.anew.push((ino, keep, copy));
        }
        self.enter(m, &t, what);
        Ok(())
    }

    /// Something of the volume's own that cannot be used any more: it goes on without.
    fn drop_own(&mut self, m: &mut Mend, ino: u32) -> Result<()> {
        if ino == le32(&self.sb, 0xE0) {
            // It was opened at the mount, so it is there; its inode is not what it should be.
            if m.fix { self.log = None; }
            m.said.retain(|s| s.0 != ino);
            m.say(0, HURT_JOURNAL, "the volume goes on without one");
            self.no_journal();
            return if self.compat & C_ORPHAN_FILE != 0 { self.drop_orphan_file(m) } else { Ok(()) };
        }
        self.no_orphan_file();
        m.say(0, "the file for the list of files being deleted is damaged", "the volume goes on without one");
        Ok(())
    }
    /// The file for the list of files being deleted goes with the journal: a volume without that may not have it.
    fn drop_orphan_file(&mut self, m: &mut Mend) -> Result<()> {
        let ino = le32(&self.sb, 0x280);
        self.no_orphan_file();
        m.say(0, "the file for the list of files being deleted is of no use without a journal", "removed");
        if !m.own.remove(&ino) { return Ok(()); }
        if self.kind_of(m, ino) != 0 {
            // It was given its blocks already.
            let n = self.inode(ino)?;
            let s = self.shape(m, &n)?;
            for b in s.runs.iter().flat_map(|r| r.1..r.1 + r.2).chain(s.tree.iter().copied()) { m.set_used(b, false); }
            let a = Self::attr_block(&n);
            if let Some(count) = m.attrs.get_mut(&a) { *count -= 1; if *count == 0 { m.attrs.remove(&a); m.set_used(a, false); } }
            if let Some(k) = m.kinds.get_mut(&((ino - 1) / self.ipg)) { k[((ino - 1) % self.ipg) as usize] = 0; }
            m.had.remove(&ino);
        }
        self.clear_inode(ino)
    }
    fn no_orphan_file(&mut self) {
        self.compat &= !C_ORPHAN_FILE;
        self.ro_compat &= !R_ORPHANS;
        let (c, r) = (self.compat, self.ro_compat);
        let sb = self.sb_mut();
        put32(sb, 92, c);
        put32(sb, 100, r);
        put32(sb, 0x280, 0);
    }

    /// The lists of files that were deleted while in use. Those files are gone by now.
    fn mend_orphans(&mut self, m: &mut Mend) -> Result<()> {
        if le32(&self.sb, 0xE8) != 0 { put32(self.sb_mut(), 0xE8, 0); m.say(0, "files that were deleted while in use are still there", "deleted"); }
        if self.compat & C_ORPHAN_FILE != 0 {
            let f = self.inode(le32(&self.sb, 0x280))?;
            let end = self.bs as usize - 8;
            let mut wrong = false;
            for b in self.map(&f)?.into_iter().flat_map(|(_, p, c, _)| p..p + c) {
                let mut want = vec![0; self.bs as usize];
                put32(&mut want, end, 0x0B10_CA04);
                if self.csum() { let c = crc32c(crc32c(self.inode_seed(&f), &b.to_le_bytes()), &want[..end]); put32(&mut want, end + 4, c); }
                if self.block(b)? != want { wrong = true; self.put_block(b, want)?; self.save(m)?; }
            }
            if wrong { m.say(0, "the list of files that were deleted while in use is not empty, or damaged", "emptied"); }
        }
        if self.ro_compat & R_ORPHANS != 0 { self.ro_compat &= !R_ORPHANS; let r = self.ro_compat; put32(self.sb_mut(), 100, r); }
        Ok(())
    }

    // ---- the maps
    fn kind_of(&self, m: &Mend, ino: u32) -> u8 {
        if ino == 0 || ino > self.ipg * self.groups { return 0; }
        m.kinds.get(&((ino - 1) / self.ipg)).map_or(0, |k| k[((ino - 1) % self.ipg) as usize])
    }

    fn mend_maps(&mut self, m: &mut Mend) -> Result<()> {
        let first = self.first_ino();
        let sums = self.ro_compat & (R_GDT_CSUM | R_METADATA_CSUM) != 0;
        let (mut taken, mut lost, mut inodes) = (0u64, 0u64, 0u64);
        for g in 0..self.groups {
            let mut want = core::mem::take(&mut m.used[g as usize]);
            want.resize(self.bpg as usize / 8, 0);
            want.resize(self.bs as usize, 0xFF);
            for i in self.group_blocks(g)..self.bpg { want[i as usize / 8] |= 1 << (i % 8); }
            let free = want.iter().map(|b| b.count_zeros()).sum::<u32>();
            let fresh = sums && self.gflags(g) & BG_BLOCK_UNINIT != 0;
            if !sums && (self.gflags(g) & (BG_INODE_UNINIT | BG_BLOCK_UNINIT) != 0 || self.gd16(g, 0x1C, 0x32) != 0) {
                self.set_gflags(g, !(BG_INODE_UNINIT | BG_BLOCK_UNINIT));
                self.set_gd16(g, 0x1C, 0x32, 0);
                m.say(0, format!("the entry of group {g} in the list of groups is damaged"), "put right");
            }
            // Of a group whose blocks were never used, the map is not on the disk.
            let is = if fresh { self.fresh_map(g) } else { self.block(self.block_bitmap(g))? };
            let holds = fresh || self.map_holds(g, &is, false);
            if is != want || !holds {
                if holds { for (a, b) in is.iter().zip(&want) { taken += (!a & b).count_ones() as u64; lost += (a & !b).count_ones() as u64; } }
                else { m.say(0, format!("the map of the blocks of group {g} is damaged"), "made anew"); }
                self.set_gflags(g, !BG_BLOCK_UNINIT);
                self.bitmap_csum_set(g, &want, false);
                self.put_block(self.block_bitmap(g), want)?;
            }
            if self.free_blocks_in(g) != free { self.set_gd16(g, 0xC, 0x2C, free); if is_ok(&self.hurt) { m.say(0, format!("the number of free blocks in group {g} is wrong"), "put right"); } }

            let mut want = vec![0xFFu8; self.bs as usize];
            let kinds = m.kinds.get(&g);
            for i in 0..self.ipg as usize { if g * self.ipg + i as u32 + 1 >= first && kinds.is_none_or(|k| k[i] == 0) { want[i / 8] &= !(1 << (i % 8)); } }
            let free = want.iter().map(|b| b.count_zeros()).sum::<u32>();
            let folders = kinds.map_or(0, |k| k.iter().filter(|&&k| k == 2).count() as u32);
            if !(sums && self.gflags(g) & BG_INODE_UNINIT != 0) {
                let is = self.block(self.inode_bitmap(g))?;
                let holds = self.map_holds(g, &is, true);
                if is != want || !holds {
                    if holds { inodes += is.iter().zip(&want).map(|(a, b)| (a ^ b).count_ones() as u64).sum::<u64>(); } else { m.say(0, format!("the map of the inodes of group {g} is damaged"), "made anew"); }
                    self.bitmap_csum_set(g, &want, true);
                    self.put_block(self.inode_bitmap(g), want)?;
                }
            }
            if self.free_inodes_in(g) != free || self.gd16(g, 0x10, 0x30) != folders {
                self.set_gd16(g, 0xE, 0x2E, free);
                self.set_gd16(g, 0x10, 0x30, folders);
                if is_ok(&self.hurt) { m.say(0, format!("the number of free inodes or of folders in group {g} is wrong"), "put right"); }
            }
            self.save(m)?;
        }
        if taken > 0 { m.say(0, format!("{taken} block(s) are {IN_USE} and marked free"), "marked used"); }
        if lost > 0 { m.say(0, format!("{lost} block(s) are marked used and belong to nothing"), "freed"); }
        if inodes > 0 { m.say(0, format!("{inodes} inode(s) are marked wrong"), "put right"); }
        // The same numbers for the whole volume.
        let (mut blocks, mut free) = (0u64, 0u32);
        for g in 0..self.groups { blocks += self.free_blocks_in(g) as u64; free += self.free_inodes_in(g); }
        let hi = self.free_hi();
        let is = le32(&self.sb, 12) as u64 | hi.map_or(0, |h| (le32(&self.sb, h) as u64) << 32);
        if is != blocks || le32(&self.sb, 16) != free {
            let sb = self.sb_mut();
            put32(sb, 12, blocks as u32);
            if let Some(h) = hi { put32(sb, h, (blocks >> 32) as u32); }
            put32(sb, 16, free);
        }
        Ok(())
    }

    // ---- blocks written down anew
    fn mend_blocks(&mut self, m: &mut Mend) -> Result<()> {
        // What it takes to say where so many pieces are, when an inode has no room for them. Copies leave that much free.
        let per = (self.bs - 16) / 12;
        let tree = |pieces: usize| if pieces <= 4 { 1 } else { let leaves = (pieces as u64).div_ceil(per); leaves + leaves.div_ceil(per) + 1 };
        let anew = core::mem::take(&mut m.anew);
        let mut later: u64 = anew.iter().map(|(_, runs, copies)| tree(runs.len() + copies.len())).sum();
        for (ino, mut runs, copies) in anew {
            let mut n = self.inode(ino)?;
            let goal = (ino - 1) / self.ipg;
            let before = runs.len() + copies.len();
            for (l, p, c, written) in copies {
                let got = self.room_for(c + later).and_then(|()| self.alloc_blocks(c, goal));
                let Ok(got) = got else { m.say(ino, format!("{c} of its blocks belong to another file, and there is no room to copy them"), "they read as zeros now"); continue };
                let mut done = 0;
                for (to, k) in got {
                    if m.fix && written {
                        self.release_log(&[(to, k)])?;
                        for i in 0..k { let d = self.block(p + done + i)?; write_at(&mut self.dev, (to + i) * self.bs, &d)?; }
                    }
                    runs.push((l + done, to, k, written));
                    done += k;
                }
            }
            runs.sort_unstable();
            if n.is_dir() {
                let mut at = 0;
                for r in &mut runs { r.0 = at; at += r.2; }
                n.set_size(at * self.bs);
            }
            later -= tree(before);
            match self.set_extents(&mut n, &runs) {
                Err(FsError::NoSpace) if runs.len() > 4 => {
                    let rest = runs.split_off(4);
                    self.free_runs(&rest.iter().map(|r| (r.1, r.2)).collect::<Vec<_>>())?;
                    self.set_extents(&mut n, &runs)?;
                    m.say(ino, "the volume is too full to write down where all of it is", "the end of it is gone");
                }
                r => r?,
            }
            if n.mode() & S_IFMT == S_IFREG {
                let end = runs.iter().filter(|r| r.3).map(|r| r.0 + r.2).max().unwrap_or(0) * self.bs;
                if n.size() + self.bs < end { n.set_size(end); }
            }
            self.put_inode(&mut n)?;
            self.save(m)?;
        }
        Ok(())
    }

    // ---- folders
    /// The entries in a block of a folder, and whether they are as they should be. Where one is damaged, others are looked
    /// for behind it: they count if they name an inode that is in use, as the kind it is.
    fn read_names(&self, m: &Mend, blk: &[u8]) -> (Vec<Name>, bool) {
        let (u, all) = (self.usable(), self.ipg * self.groups);
        let (mut out, mut o, mut good) = (Vec::new(), 0, true);
        while o + 8 <= u {
            let (ino, rl, nl, what) = (le32(blk, o), le16(blk, o + 4) as usize, blk[o + 6] as usize, blk[o + 7]);
            let whole = rl >= 12 && rl % 4 == 0 && o + rl <= u && 8 + nl <= rl && ino <= all;
            let known = || nl > 0 && ino <= all && what == self.kind_of(m, ino) && what != 0 && core::str::from_utf8(&blk[o + 8..o + 8 + nl]).is_ok_and(|n| !n.chars().any(char::is_control));
            if whole && (good || known()) {
                if ino != 0 { out.push(Name { ino, kind: what, name: blk[o + 8..o + 8 + nl].to_vec() }); }
                o += rl;
            } else if good && o + 8 + nl <= u && known() {
                // Only its length is damaged. The next one is behind its name, or behind what was a name once.
                out.push(Name { ino, kind: what, name: blk[o + 8..o + 8 + nl].to_vec() });
                (o, good) = (o + (8 + nl).next_multiple_of(4), false);
            } else { good = false; o += 4; }
        }
        (out, good && o == u)
    }
    /// A block with these entries; those that do not fit are given back.
    fn write_names(&self, dir: &Inode, v: &[Name]) -> (Vec<u8>, Vec<Name>) {
        let u = self.usable();
        let mut blk = vec![0; self.bs as usize];
        let (mut o, mut last, mut rest) = (0, 0, Vec::new());
        for n in v {
            let need = (8 + n.name.len()).next_multiple_of(4);
            if o + need > u { rest.push(n.clone()); continue; }
            put32(&mut blk, o, n.ino);
            put16(&mut blk, o + 4, need as u16);
            blk[o + 6] = n.name.len() as u8;
            blk[o + 7] = if self.incompat & I_FILETYPE != 0 { n.kind } else { 0 };
            blk[o + 8..o + 8 + n.name.len()].copy_from_slice(&n.name);
            (last, o) = (o, o + need);
        }
        put16(&mut blk, last + 4, (u - last) as u16);
        self.dir_tail(dir, &mut blk);
        (blk, rest)
    }

    fn mend_folders(&mut self, m: &mut Mend) -> Result<()> {
        if self.kind_of(m, ROOT) != 2 {
            m.say(0, "the root folder is lost", "made anew");
            let mut n = self.new_inode(ROOT, S_IFDIR | 0o755);
            self.fill_folder(&mut n, ROOT)?;
            n.set_links(2);
            self.put_inode(&mut n)?;
            let g = self.gd16(0, 0x10, 0x30);
            self.set_gd16(0, 0x10, 0x30, g + 1);
            m.kinds.entry(0).or_insert_with(|| vec![0; self.ipg as usize])[ROOT as usize - 1] = 2;
            m.had.insert(ROOT, 2);
            m.folders.insert(ROOT, Folder::default());
        }
        let all: Vec<u32> = m.folders.keys().copied().collect();
        for &ino in &all {
            let n = self.inode(ino)?;
            let Some(&(_, at, ..)) = self.map(&n)?.first() else { continue };
            let b = self.block(at)?;
            if le16(&b, 4) == 12 && b[18] == 2 && b[20..22] == *b".." { m.folders.entry(ino).or_default().up = le32(&b, 12); }
        }
        let mut doubtful = Vec::new();
        for ino in all { self.mend_folder(m, ino, &mut doubtful)?; self.save(m)?; }
        // A folder that is named where its ".." does not lead: the name counts if no other does.
        for (dir, to, name) in doubtful {
            if m.folders[&to].parent == 0 { self.name_folder(m, dir, to, &name); continue; }
            self.unname(dir, to, &name)?;
            m.say(dir, format!("\"{}\" is a second name of a folder", String::from_utf8_lossy(&name)), "removed");
        }
        Ok(())
    }

    /// Gives a new folder its first block.
    fn fill_folder(&mut self, n: &mut Inode, parent: u32) -> Result<()> {
        let b = self.alloc_blocks(1, (n.ino - 1) / self.ipg)?[0].0;
        self.set_extents(n, &[(0, b, 1, true)])?;
        n.set_size(self.bs);
        let blk = self.write_names(n, &[Name { ino: n.ino, kind: 2, name: b".".to_vec() }, Name { ino: parent, kind: 2, name: b"..".to_vec() }]).0;
        self.put_block(b, blk)
    }

    fn name_folder(&mut self, m: &mut Mend, dir: u32, to: u32, name: &[u8]) {
        let f = m.folders.entry(to).or_default();
        (f.parent, f.name) = (dir, String::from_utf8_lossy(name).into_owned());
        self.count_name(m, to);
    }
    fn count_name(&mut self, m: &mut Mend, ino: u32) {
        let (g, i) = ((ino - 1) / self.ipg, ((ino - 1) % self.ipg) as usize);
        let n = &mut m.names.entry(g).or_insert_with(|| vec![0; self.ipg as usize])[i];
        *n = n.saturating_add(1);
    }
    /// Takes a name out of a folder.
    fn unname(&mut self, dir: u32, to: u32, name: &[u8]) -> Result<()> {
        let mut d = self.inode(dir)?;
        let name = String::from_utf8_lossy(name);
        let Some(e) = self.dir_entries(&d)?.into_iter().find(|e| e.ino == to && e.name == name) else { return Ok(()) };
        self.remove_entry(&mut d, &e)
    }

    fn mend_folder(&mut self, m: &mut Mend, ino: u32, doubtful: &mut Vec<(u32, u32, Vec<u8>)>) -> Result<()> {
        let first = self.first_ino();
        let typed = self.incompat & I_FILETYPE != 0;
        let mut dir = self.inode(ino)?;
        let blocks: Vec<u64> = self.map(&dir)?.into_iter().flat_map(|(_, p, c, _)| p..p + c).collect();
        if blocks.is_empty() {
            // The index was in what it had.
            let fl = dir.flags() & !FL_INDEX;
            put32(&mut dir.raw, 0x20, fl);
            self.fill_folder(&mut dir, ino)?;
            m.say(ino, "the folder has no place for its entries", "made empty");
            return self.put_inode(&mut dir);
        }
        let mut nodes = BTreeSet::new();
        if dir.flags() & FL_INDEX != 0 {
            match self.index(&dir, &blocks)? {
                Some(n) => nodes = n,
                None => { self.unindex(&mut dir)?; m.say(ino, "the index of the folder is damaged", "removed"); }
            }
        }
        let (mut taken, mut rest): (BTreeSet<Vec<u8>>, Vec<Name>) = (BTreeSet::new(), Vec::new());
        let (mut renamed, mut damaged, mut gone) = (0, 0, 0);
        for (k, &b) in blocks.iter().enumerate() {
            if k > 0 && nodes.contains(&k) { continue; }
            let blk = self.block(b)?;
            if nodes.contains(&k) {
                // The first block of an index has nothing but the two entries every folder has.
                if le32(&blk, 0) != ino { let mut blk = blk; put32(&mut blk, 0, ino); self.index_sum(&dir, &mut blk, 32); self.put_block(b, blk)?; damaged += 1; }
                continue;
            }
            let (was, right) = self.read_names(m, &blk);
            let right = right && self.names_hold(&dir, &blk);
            let mut v = Vec::with_capacity(was.len());
            if k == 0 {
                let up = was.iter().find(|n| n.name == b"..").map_or(0, |n| n.ino);
                v.push(Name { ino, kind: 2, name: b".".to_vec() });
                v.push(Name { ino: if up == 0 { ino } else { up }, kind: 2, name: b"..".to_vec() });
            }
            let begins = k > 0 || was.len() >= 2 && was[0].name == b"." && was[0].ino == ino && was[1].name == b".." && le32(&blk, 12) == was[1].ino && le16(&blk, 4) == 12 && blk[9] == 0 && blk[18] == 2 && blk[22] == 0 && (!typed || was[0].kind == 2 && was[1].kind == 2);
            let mut same = begins;
            for (i, mut n) in was.into_iter().enumerate() {
                if n.name == b"." || n.name == b".." { same &= k == 0 && i < 2; continue; }
                let what = self.kind_of(m, n.ino);
                if what == 0 || n.name.is_empty() || n.ino < first || m.own.contains(&n.ino) { (same, gone) = (false, gone + 1); continue; }
                if typed && n.kind != what { (same, damaged) = (false, damaged + 1); }
                n.kind = what;
                let mut name = n.name.clone();
                for c in &mut name { if matches!(*c, 0 | b'/') { *c = b'_'; } }
                let own = name.clone();
                for t in 1.. {
                    if !taken.contains(&name) { break; }
                    name = [&own[..own.len().min(240)], format!("~{t}").as_bytes()].concat();
                }
                taken.insert(name.clone());
                if name != n.name { (same, renamed) = (false, renamed + 1); n.name = name; }
                if what == 2 {
                    let f = &m.folders[&n.ino];
                    if f.parent == 0 && f.up == ino { self.name_folder(m, ino, n.ino, &n.name); } else { doubtful.push((ino, n.ino, n.name.clone())); }
                } else {
                    if let Some(c) = m.called.get_mut(&n.ino) { *c = (ino, String::from_utf8_lossy(&n.name).into_owned()); }
                    self.count_name(m, n.ino);
                }
                v.push(n);
            }
            if same && right { continue; }
            if !right || !begins { damaged += 1; }
            let (blk, more) = self.write_names(&dir, &v);
            rest.extend(more);
            self.put_block(b, blk)?;
        }
        if damaged > 0 { m.say(ino, "the entries of the folder are damaged", "put right as far as they can be read"); }
        if gone > 0 { m.say(ino, format!("{gone} of the folder's entries name nothing"), "removed"); }
        if renamed > 0 { m.say(ino, format!("{renamed} of the folder's names cannot be, or are there twice"), "changed"); }
        if renamed > 0 || !rest.is_empty() { self.unindex(&mut dir)?; }
        for n in rest { self.add_name(&mut dir, &n)?; }
        Ok(())
    }
    fn add_name(&mut self, dir: &mut Inode, n: &Name) -> Result<()> { self.add_entry_bytes(dir, &n.name, n.ino, n.kind) }

    // ---- the index of a folder
    /// Which blocks of an indexed folder are the index's own; None if it is damaged. Every other block has to be in it
    /// once, with the names whose hashes it says.
    fn index(&mut self, dir: &Inode, blocks: &[u64]) -> Result<Option<BTreeSet<usize>>> {
        let root = self.block(blocks[0])?;
        let (version, levels) = (root[28], root[30]);
        let top = le16(&root, 4) == 12 && root[6] == 1 && root[8] == b'.' && le32(&root, 12) != 0 && le16(&root, 16) as u64 == self.bs - 12 && root[18] == 2 && root[20..22] == *b".."
            && le32(&root, 24) == 0 && version <= 2 && root[29] == 8 && levels <= if self.incompat & I_LARGEDIR != 0 { 2 } else { 1 } && root[31] == 0;
        if !top { return Ok(None); }
        let mut own = BTreeSet::from([0]);
        let mut leaves = BTreeSet::new();
        // Blocks to look at: which, how many levels are below, and from which hash to which.
        let mut todo = vec![(0usize, levels as u32 + 1, 0u32, u32::MAX)];
        while let Some((k, below, low, high)) = todo.pop() {
            let b = self.block(blocks[k])?;
            if below == 0 {
                if !self.names_hold(dir, &b) { return Ok(None); }
                let mut o = 0;
                while o + 8 <= self.usable() {
                    let (ino, rl, nl) = (le32(&b, o), le16(&b, o + 4) as usize, b[o + 6] as usize);
                    if rl < 12 || o + rl > self.usable() || 8 + nl > rl { return Ok(None); }
                    if ino != 0 {
                        let h = self.name_hash(version, &b[o + 8..o + 8 + nl]);
                        if h < low & !1 || if high & 1 == 1 { h > high & !1 } else { h >= high } { return Ok(None); }
                    }
                    o += rl;
                }
                continue;
            }
            let at = if k == 0 { 32 } else { 8 };
            let room = (self.bs as usize - at - if self.csum() { 8 } else { 0 }) / 8;
            let (limit, count) = (le16(&b, at) as usize, le16(&b, at + 2) as usize);
            if limit != room || count == 0 || count > limit || k > 0 && (le32(&b, 0) != 0 || le16(&b, 4) as u64 != self.bs) { return Ok(None); }
            if self.csum() { let mut c = b.clone(); self.index_sum(dir, &mut c, at); if c != b { return Ok(None); } }
            let mut before = low;
            for i in 0..count {
                let (from, to) = (if i == 0 { low } else { le32(&b, at + i * 8) }, if i + 1 < count { le32(&b, at + i * 8 + 8) } else { high });
                let child = (le32(&b, at + i * 8 + 4) & 0x0FFF_FFFF) as usize;
                let new = child < blocks.len() && if below > 1 { own.insert(child) } else { leaves.insert(child) };
                if !new || from < before || to < from { return Ok(None); }
                before = from;
                todo.push((child, below - 1, from, to));
            }
        }
        Ok((own.is_disjoint(&leaves) && own.len() + leaves.len() == blocks.len()).then_some(own))
    }
    /// The checksum of a block of the index whose entries begin at `at`.
    fn index_sum(&self, dir: &Inode, b: &mut [u8], at: usize) {
        if !self.csum() { return; }
        let (limit, count) = (le16(b, at) as usize, le16(b, at + 2) as usize);
        let tail = at + limit * 8;
        if tail + 8 > b.len() { return; }
        let c = crc32c(crc32c(crc32c(self.inode_seed(dir), &b[..at + count * 8]), &b[tail..tail + 4]), &[0; 4]);
        put32(b, tail + 4, c);
    }
    /// The hash of a name, by which the index finds it (ext4's fs/ext4/hash.c).
    fn name_hash(&self, version: u8, name: &[u8]) -> u32 {
        // Whether letters above 127 count as negative depends on the machine that made the volume.
        let wide = |c: u8| if le32(&self.sb, 0x160) & 2 != 0 { c as u32 } else { c as i8 as i32 as u32 };
        let words = |part: &[u8], n: usize| {
            let long = part.len() as u32;
            let pad = (long | long << 8) | (long | long << 8) << 16;
            let mut w = vec![pad; n];
            for (i, c) in part.chunks(4).take(n).enumerate() { w[i] = c.iter().fold(pad, |v, &c| wide(c).wrapping_add(v << 8)); }
            w
        };
        let mut b = [0x6745_2301u32, 0xEFCD_AB89, 0x98BA_DCFE, 0x1032_5476];
        if self.sb[0xEC..0xFC].iter().any(|&x| x != 0) { for (i, b) in b.iter_mut().enumerate() { *b = le32(&self.sb, 0xEC + i * 4); } }
        let hash = match version {
            0 => {
                let (mut h, mut before) = (0x12A3_FE2Du32, 0x37AB_E8F9u32);
                for &c in name {
                    let mut x = before.wrapping_add(h ^ wide(c).wrapping_mul(7_152_373));
                    if x & 0x8000_0000 != 0 { x = x.wrapping_sub(0x7FFF_FFFF); }
                    (before, h) = (h, x);
                }
                h << 1
            }
            1 => {
                for k in (0..name.len()).step_by(32) { half_md4(&mut b, &words(&name[k..], 8)); }
                b[1]
            }
            _ => {
                for k in (0..name.len()).step_by(16) {
                    let w = words(&name[k..], 4);
                    let (mut x, mut y, mut sum) = (b[0], b[1], 0u32);
                    for _ in 0..16 {
                        sum = sum.wrapping_add(0x9E37_79B9);
                        x = x.wrapping_add((y << 4).wrapping_add(w[0]) ^ y.wrapping_add(sum) ^ (y >> 5).wrapping_add(w[1]));
                        y = y.wrapping_add((x << 4).wrapping_add(w[2]) ^ x.wrapping_add(sum) ^ (x >> 5).wrapping_add(w[3]));
                    }
                    (b[0], b[1]) = (b[0].wrapping_add(x), b[1].wrapping_add(y));
                }
                b[0]
            }
        } & !1;
        if hash == 0xFFFF_FFFE { 0xFFFF_FFFC } else { hash }
    }

    // ---- what is in no folder
    fn mend_tree(&mut self, m: &mut Mend) -> Result<()> {
        // Folders that are in themselves, by way of others or not: one of the ring is taken out.
        let mut fine = BTreeSet::from([ROOT]);
        for ino in m.folders.keys().copied().collect::<Vec<_>>() {
            let (mut at, mut way) = (ino, BTreeSet::new());
            while at != 0 && !fine.contains(&at) && way.insert(at) { at = m.folders.get(&at).map_or(0, |f| f.parent); }
            if at != 0 && !fine.contains(&at) {
                let f = m.folders[&at].clone();
                self.unname(f.parent, at, f.name.as_bytes())?;
                m.say(at, "the folder is inside itself", "taken out");
                m.folders.entry(at).or_default().parent = 0;
                if let Some(n) = m.names.get_mut(&((at - 1) / self.ipg)) { n[((at - 1) % self.ipg) as usize] = 0; }
            }
            fine.extend(way);
        }
        let mut lost = Vec::new();
        for (g, kinds) in &m.kinds {
            for (i, &what) in kinds.iter().enumerate() {
                let ino = g * self.ipg + i as u32 + 1;
                if what != 0 && ino != ROOT && !m.own.contains(&ino) && m.names.get(g).is_none_or(|n| n[i] == 0) { lost.push((ino, what)); }
            }
        }
        let mut place = 0;
        for (ino, what) in lost {
            let mut n = self.inode(ino)?;
            if what == 1 && n.size() == 0 && le32(&n.raw, 0x1C) == 0 {
                n.set_links(0);
                self.delete_inode(&mut n)?;
                m.kinds.entry((ino - 1) / self.ipg).and_modify(|k| k[((ino - 1) % self.ipg) as usize] = 0);
                m.had.remove(&ino);
                m.say(0, format!("inode {ino} is an empty file in no folder"), "removed");
                continue;
            }
            let mut name = format!("#{ino}");
            let named = (|| {
                if place == 0 { place = self.lost_folder(m)?; }
                let mut dir = self.inode(place)?;
                while self.lookup(&dir, &name)?.is_some() { name.push('~'); }
                self.add_name(&mut dir, &Name { ino, kind: what, name: name.clone().into_bytes() })
            })();
            if named == Err(FsError::NoSpace) {
                m.say(ino, "it is in no folder, and the volume is too full to put it in one", "");
                m.adrift.insert(ino);
                continue;
            }
            named?;
            if what == 2 { self.name_folder(m, place, ino, name.as_bytes()); } else { self.count_name(m, ino); m.called.insert(ino, (place, name)); }
            m.say(ino, "it was in no folder", "it is here now");
            self.save(m)?;
        }
        Ok(())
    }

    /// `lost+found`, made if it is not there.
    fn lost_folder(&mut self, m: &mut Mend) -> Result<u32> {
        let mut root = self.inode(ROOT)?;
        let mut name = String::from("lost+found");
        while let Some(e) = self.lookup(&root, &name)? {
            if self.kind_of(m, e.ino) == 2 { return Ok(e.ino); }
            name.push('~');
        }
        // A block for it, one for its name in the root, and what says where those are.
        self.room_for(4)?;
        let ino = self.alloc_inode(true, 0)?;
        let mut n = self.new_inode(ino, S_IFDIR | 0o700);
        self.fill_folder(&mut n, ROOT)?;
        n.set_links(2);
        self.put_inode(&mut n)?;
        self.add_name(&mut root, &Name { ino, kind: 2, name: name.clone().into_bytes() })?;
        m.kinds.entry((ino - 1) / self.ipg).or_insert_with(|| vec![0; self.ipg as usize])[((ino - 1) % self.ipg) as usize] = 2;
        m.had.insert(ino, 2);
        m.folders.insert(ino, Folder { up: ROOT, ..Folder::default() });
        self.name_folder(m, ROOT, ino, name.as_bytes());
        Ok(ino)
    }

    // ---- how often everything is named
    fn mend_names(&mut self, m: &mut Mend) -> Result<()> {
        let mut inside: BTreeMap<u32, u32> = BTreeMap::new();
        for (&ino, f) in &m.folders { if ino != ROOT { *inside.entry(f.parent).or_default() += 1; } }
        for (ino, f) in m.folders.clone() {
            let parent = if ino == ROOT { ROOT } else { f.parent };
            if m.adrift.contains(&ino) { continue; }
            let n = self.inode(ino)?;
            let at = self.map(&n)?.first().map(|r| r.1).ok_or(FsError::Corrupt)?;
            let mut b = self.block(at)?;
            if le32(&b, 12) == parent { continue; }
            put32(&mut b, 12, parent);
            if n.flags() & FL_INDEX != 0 { self.index_sum(&n, &mut b, 32); } else { self.dir_tail(&n, &mut b); }
            self.put_block(at, b)?;
            m.say(ino, "its \"..\" does not lead to the folder it is in", "put right");
            self.save(m)?;
        }
        for g in m.kinds.keys().copied().collect::<Vec<_>>() {
            for i in 0..self.ipg as usize {
                let (ino, what) = (g * self.ipg + i as u32 + 1, m.kinds[&g][i]);
                if what == 0 || m.adrift.contains(&ino) { continue; }
                let has = m.had.get(&ino).copied().unwrap_or(1);
                let named = m.names.get(&g).map_or(0, |n| n[i]);
                let want = if m.own.contains(&ino) { 1 } else if what == 2 { let n = 2 + inside.get(&ino).copied().unwrap_or(0); if n > 65000 { 1 } else { n as u16 } } else { named };
                if has == want { continue; }
                let mut n = self.inode(ino)?;
                n.set_links(want);
                self.put_inode(&mut n)?;
                m.say(ino, format!("it has {want} name(s) and says {has}"), "put right");
                self.save(m)?;
            }
        }
        Ok(())
    }
}

fn is_ok(hurt: &[(&'static str, &'static str)]) -> bool { !hurt.iter().any(|h| h.0 == HURT_GROUPS) }

fn half_md4(b: &mut [u32; 4], w: &[u32]) {
    let f = |x: u32, y: u32, z: u32| z ^ (x & (y ^ z));
    let g = |x: u32, y: u32, z: u32| (x & y).wrapping_add((x ^ y) & z);
    let h = |x: u32, y: u32, z: u32| x ^ y ^ z;
    let mut s = *b;
    let mut turn = |k: usize, v: fn(u32, u32, u32) -> u32, x: u32, by: u32| {
        // The four take turns: a, d, c, b.
        let i = (4 - k % 4) % 4;
        let (p, q, r) = (s[(i + 1) % 4], s[(i + 2) % 4], s[(i + 3) % 4]);
        s[i] = s[i].wrapping_add(v(p, q, r)).wrapping_add(x).rotate_left(by);
    };
    for (k, (&i, by)) in [0usize, 1, 2, 3, 4, 5, 6, 7].iter().zip([3, 7, 11, 19].into_iter().cycle()).enumerate() { turn(k, f, w[i], by); }
    for (k, (&i, by)) in [1usize, 3, 5, 7, 0, 2, 4, 6].iter().zip([3, 5, 9, 13].into_iter().cycle()).enumerate() { turn(k, g, w[i].wrapping_add(0x5A82_7999), by); }
    for (k, (&i, by)) in [3usize, 7, 2, 6, 1, 5, 0, 4].iter().zip([3, 9, 11, 15].into_iter().cycle()).enumerate() { turn(k, h, w[i].wrapping_add(0x6ED9_EBA1), by); }
    for (b, s) in b.iter_mut().zip(s) { *b = b.wrapping_add(s); }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use crate::tests_fs::{disk, ext_seed, E2FSCK, pattern, run, save, sh, tmp, tools};
    use crate::{MemDisk, Shared};

    type Fs = Ext<Shared<MemDisk>>;
    const NOW: u64 = 1_798_000_000;
    fn many(i: u32) -> String { format!("/many/file with a long name number {i:04}.txt") }

    /// A volume from `mkfs.ext4` with a tree on it, some of it written by Aurora: a file in many pieces, folders, a long link.
    fn volume(name: &str, mib: u32, opts: &str) -> Option<(String, Vec<u8>)> {
        if !tools(&["mkfs.ext4", "e2fsck", "debugfs"]) { return None; }
        let (src, img) = (ext_seed(name), tmp(&format!("{name}.img")));
        std::os::unix::fs::symlink("Photos/2026/../../Photos/2026/../../Photos/2026/../../Photos/2026/big.bin", format!("{src}/long link")).unwrap();
        sh(&format!("rm -f {img}; truncate -s {mib}M {img} && mkfs.ext4 -q -F -J size={} {opts} -d {src} {img} && {{ e2fsck -fyD {img} >/dev/null; [ $? -le 1 ]; }}", if opts.contains("4096") { 4 } else { 1 }));
        let _ = std::fs::remove_dir_all(&src);
        let d = disk(&img);
        let mut v = Ext::mount(d.clone(), false).unwrap();
        v.set_clock(NOW, 0);
        v.make_dir("/docs").unwrap();
        v.make_dir("/docs/old").unwrap();
        v.write("/docs/old/letter.txt", b"dear reader", false).unwrap();
        v.write("/whole.bin", &pattern(50_000, 11), false).unwrap();
        // Every other block free, and a file that needs more of them than an inode has room for.
        let bs = v.bs as usize;
        for i in 0..80 { v.write(&format!("/docs/{i}"), &pattern(bs, i), false).unwrap(); }
        let mut n = v.walk("/docs/old/letter.txt").unwrap();
        let mut runs = v.map(&n).unwrap();
        for i in 0..20 { let b = v.alloc_blocks(2, 0).unwrap()[0].0; v.free_runs(&[(b + 1, 1)]).unwrap(); let mut data = vec![0; bs]; data.copy_from_slice(&pattern(bs, 100 + i)); write_at(&mut v.dev, b * bs as u64, &data).unwrap(); runs.push((1 + i as u64, b, 1, true)); v.alloc_blocks(1, 0).unwrap(); }
        v.set_extents(&mut n, &runs).unwrap();
        n.set_size(21 * bs as u64);
        n.ino = v.alloc_inode(false, 0).unwrap();
        let mut dir = v.walk("/docs").unwrap();
        // The letter's own block is copied, so that the file in pieces shares nothing.
        let own = v.alloc_blocks(1, 0).unwrap()[0].0;
        runs[0].1 = own;
        write_at(&mut v.dev, own * bs as u64, &pattern(bs, 99)).unwrap();
        v.set_extents(&mut n, &runs).unwrap();
        v.put_inode(&mut n).unwrap();
        v.add_entry(&mut dir, "pieces.bin", n.ino, 1).unwrap();
        v.put_inode(&mut dir).unwrap();
        v.commit().unwrap();
        // What the steps above left marked used.
        v.repair().unwrap();
        v.sync().unwrap();
        assert_eq!(v.check().unwrap(), Vec::<String>::new());
        assert!(v.tree_blocks(&n).unwrap().len() == 1 && v.map(&n).unwrap().len() > 10);
        let bytes = d.0.borrow().0.clone();
        Some((img, bytes))
    }
    fn pieces(bs: usize) -> Vec<u8> { (99..120).flat_map(|k| pattern(bs, k)).collect() }
    fn mount(bytes: &[u8]) -> (Shared<MemDisk>, Fs) { let d = Shared::new(MemDisk(bytes.to_vec())); let mut v = Ext::mount(d.clone(), false).unwrap(); v.set_clock(NOW, 0); (d, v) }
    fn judged(img: &str, d: &Shared<MemDisk>, what: &dyn core::fmt::Debug) {
        save(d, img);
        let (ok, out) = run(&format!("{E2FSCK} {img}"));
        assert!(ok, "{out}\nafter {what:#?}");
    }
    /// Damages a volume, repairs it, and has it judged: by this crate, by a second repair, by `e2fsck`, by a mount.
    fn case(img: &str, good: &[u8], hurt: &dyn Fn(&mut Fs), says: &[&str], after: &dyn Fn(&mut Fs)) {
        let (d, mut v) = mount(good);
        hurt(&mut v);
        let left = v.commit().and_then(|()| v.sync());
        left.unwrap();
        let (_, mut v) = { let mut v = Ext::mount(d.clone(), false).unwrap(); v.set_clock(NOW, 0); ((), v) };
        let wrong = v.check().unwrap();
        let fixed = v.repair().unwrap();
        assert_eq!(wrong.len(), fixed.len(), "{wrong:#?} {fixed:#?}");
        // It says all of this, and nothing else.
        for s in says { assert!(fixed.iter().any(|f| f.contains(s)), "not said: {s}\n{fixed:#?}"); }
        for f in &fixed { assert!(says.iter().any(|s| f.contains(s)), "also said: {f}\n{fixed:#?}"); }
        assert_eq!((v.check().unwrap(), v.repair().unwrap()), (Vec::new(), Vec::<String>::new()), "after {fixed:#?}");
        assert!(!v.read_only(), "{}", v.read_only_reason());
        v.sync().unwrap();
        judged(img, &d, &fixed);
        let mut v = Ext::mount(d.clone(), false).unwrap();
        v.set_clock(NOW, 0);
        after(&mut v);
        // It can be used like any other.
        v.write("/after.txt", &pattern(20_000, 3), false).unwrap();
        v.make_dir("/after").unwrap();
        assert_eq!(v.read("/after.txt").unwrap(), pattern(20_000, 3));
        v.sync().unwrap();
        judged(img, &d, &fixed);
    }
    /// All that `volume` made, but for what is under one of `but`.
    fn all_there(v: &mut Fs, but: &[&str]) {
        let bs = v.bs as usize;
        let mut want: Vec<(String, Vec<u8>)> = vec![(String::from("/hello.txt"), b"hello from mkfs\n".to_vec()), (String::from("/tiny"), b"ab".to_vec()), (String::from("/Photos/2026/big.bin"), pattern(200_000, 7)),
            (String::from("/link"), b"hello from mkfs\n".to_vec()), (String::from("/long link"), pattern(200_000, 7)), (String::from("/docs/old/letter.txt"), b"dear reader".to_vec()),
            (String::from("/whole.bin"), pattern(50_000, 11)), (String::from("/docs/pieces.bin"), pieces(bs))];
        want.extend((0..80).map(|i| (format!("/docs/{i}"), pattern(bs, i))));
        want.extend((0..400).map(|i| (many(i), format!("{i}\n").into_bytes())));
        for (p, data) in want { if !but.iter().any(|b| p.starts_with(b)) { assert!(v.read(&p).is_ok_and(|d| d == data), "{p}: {:?}", v.read(&p).map(|d| d.len())); } }
    }
    /// An inode changed, with a checksum that says nothing of it or not.
    fn change(v: &mut Fs, path: &str, sum: bool, f: impl Fn(&mut Inode)) {
        let mut n = v.walk(path).unwrap();
        f(&mut n);
        if sum { v.put_inode(&mut n).unwrap(); return; }
        let at = v.inode_loc(n.ino).unwrap();
        let (b, o) = (at / v.bs, (at % v.bs) as usize);
        let mut blk = v.block(b).unwrap();
        blk[o..o + n.raw.len()].copy_from_slice(&n.raw);
        v.put_block(b, blk).unwrap();
    }
    fn raw(v: &mut Fs, b: u64, f: impl Fn(&mut [u8])) { let mut d = v.block(b).unwrap(); f(&mut d); v.put_block(b, d).unwrap(); }
    /// What the volume says of itself is written past the driver, which would put it right.
    fn on_disk(d: &mut Fs, at: u64, bytes: &[u8]) { d.commit().unwrap(); d.sync().unwrap(); write_at(&mut d.dev, at, bytes).unwrap(); d.log = None; }

    #[test]
    fn ext4_repair_of_files_and_folders() {
        for (name, mib, opts, sums) in [("extrepair", 20, "-b 1024 -O metadata_csum", true), ("extrepair-old", 32, "-b 4096 -O ^metadata_csum,^uninit_bg,^64bit -N 2048", false)] {
            let Some((img, good)) = volume(name, mib, opts) else { return };
            let case = |hurt: &dyn Fn(&mut Fs), says: &[&str], after: &dyn Fn(&mut Fs)| case(&img, &good, hurt, says, after);
            case(&|_| {}, &[], &|v| all_there(v, &[]));
            let whole = &|v: &mut Fs| all_there(v, &[]);
            // The mode lost, what kind of file it is follows from what is in it.
            if sums {
                case(&|v| change(v, "/whole.bin", false, |n| put16(&mut n.raw, 0, 0)), &["/whole.bin: its inode is damaged; put right"], &|v| assert_eq!(v.read("/whole.bin").unwrap()[..50_000], pattern(50_000, 11)));
                case(&|v| change(v, "/docs", false, |n| put16(&mut n.raw, 0, 0)), &["/docs: its inode is damaged; put right"], &|v| all_there(v, &[]));
                case(&|v| change(v, "/whole.bin", false, |n| n.set_size(1 << 41)), &["/whole.bin: its inode is damaged; put right"], &|v| { let d = v.read("/whole.bin").unwrap(); assert_eq!(d[..50_000], pattern(50_000, 11)); assert!(d.len() < 50_000 + 4096); });
            }
            // Fewer bytes than there are blocks.
            case(&|v| change(v, "/whole.bin", true, |n| n.set_size(3)), &["/whole.bin: its inode is damaged; put right"], &|v| assert_eq!(v.read("/whole.bin").unwrap()[..50_000], pattern(50_000, 11)));
            // Names: too many, too few.
            case(&|v| { change(v, "/whole.bin", true, |n| n.set_links(7)); change(v, "/docs", true, |n| n.set_links(9)); }, &["/whole.bin: it has 1 name(s) and says 7; put right", "/docs: it has 3 name(s) and says 9; put right"], &|v| all_there(v, &[]));
            // The maps of what is used.
            case(&|v| { let b = v.walk("/whole.bin").unwrap(); let r = v.map(&b).unwrap()[0]; v.alloc_blocks(5, 0).unwrap(); v.free_runs(&[(r.1, 2)]).unwrap(); }, &["2 block(s) are in use and marked free; marked used", "5 block(s) are marked used and belong to nothing; freed", "the number of free blocks in group"], &|v| all_there(v, &[]));
            // Two files with the same block: each has its own afterwards.
            case(&|v| { let r = { let n = v.walk("/docs/3").unwrap(); v.map(&n).unwrap() }; let mut n = v.walk("/docs/4").unwrap(); let old = v.map(&n).unwrap(); v.set_extents(&mut n, &r).unwrap(); v.put_inode(&mut n).unwrap(); v.free_runs(&[(old[0].1, 1)]).unwrap(); },
                &["1 of its blocks belong to another file too; copied"], &|v| { all_there(v, &["/docs/3", "/docs/4"]); let bs = v.bs as usize; assert_eq!(v.read("/docs/3").unwrap(), pattern(bs, 3)); assert_eq!(v.read("/docs/4").unwrap(), pattern(bs, 3)); });
            // A list of blocks that goes nowhere; what is in the others is there.
            case(&|v| { let n = v.walk("/docs/pieces.bin").unwrap(); let t = v.tree_blocks(&n).unwrap()[0]; raw(v, t, |b| put32(b, 12 + 3 * 12 + 8, 0x7FFF_FFFF)); if v.csum() { let mut b = v.block(t).unwrap(); let max = le16(&b, 4) as usize; v.ext_tail(&n, &mut b, max); v.put_block(t, b).unwrap(); } },
                &["/docs/pieces.bin: where its blocks are is damaged", "block(s) are marked used and belong to nothing; freed", "the number of free blocks in group"], &|v| {
                    all_there(v, &["/docs/pieces.bin"]);
                    let (bs, d) = (v.bs as usize, v.read("/docs/pieces.bin").unwrap());
                    let want = pieces(bs);
                    assert_eq!(d.len(), want.len());
                    assert!((0..21).filter(|k| d[k * bs..(k + 1) * bs] == want[k * bs..(k + 1) * bs]).count() >= 19);
                });
            // A folder's inode gone: what was in it comes to lost+found.
            case(&|v| { let n = v.walk("/docs").unwrap(); v.clear_inode(n.ino).unwrap(); }, &["/: 1 of the folder's entries name nothing; removed", "block(s) are marked used and belong to nothing", "inode(s) are marked wrong", "the number of free blocks", "the number of free inodes", "it was in no folder; it is here now",
                "its \"..\" does not lead", "/: it has", "/lost+found: it has"], &|v| {
                all_there(v, &["/docs"]);
                let found = v.list("/lost+found").unwrap();
                assert_eq!(found.len(), 82);
                let bs = v.bs as usize;
                let have: Vec<Vec<u8>> = found.iter().filter(|e| !e.dir).map(|e| v.read(&format!("/lost+found/{}", e.name)).unwrap()).collect();
                for i in 0..80 { assert!(have.contains(&pattern(bs, i))); }
                assert!(have.contains(&pieces(bs)));
            });
            // An entry that ends in the midst of the next: all others are found.
            case(&|v| { let n = v.walk("/docs").unwrap(); let b = v.map(&n).unwrap()[0].1; raw(v, b, |b| { let o = 24 + le16(b, 28) as usize; put16(b, o + 4, 7); }); }, &["/docs: the entries of the folder are damaged; put right as far as they can be read"], whole);
            // The index of a large folder.
            case(&|v| { let n = v.walk("/many").unwrap(); assert!(n.flags() & FL_INDEX != 0); let b = v.map(&n).unwrap()[0].1; raw(v, b, |b| put32(b, 40 + 4, 0x0FFF_FFF0)); }, &["/many: the index of the folder is damaged; removed"], &|v| all_there(v, &[]));
            // The same folder with none of its blocks.
            case(&|v| { let mut n = v.walk("/many").unwrap(); assert!(n.flags() & FL_INDEX != 0); n.raw[0x28..0x28 + 60].fill(0x5A); v.put_inode(&mut n).unwrap(); }, &["/many: where its blocks are is damaged", "the number of free blocks in group", "belong to nothing; freed", "/many: the folder has no place for its entries; made empty", "it was in no folder", " more"], &|v| { assert!(v.list("/many").unwrap().is_empty()); all_there(v, &["/many"]); });
            // Two folders, each in the other.
            case(&|v| {
                for p in ["/one", "/one/two"] { v.make_dir(p).unwrap(); }
                v.write("/one/two/kept", b"kept", false).unwrap();
                let (mut root, one, mut two) = (v.walk("/").unwrap(), v.walk("/one").unwrap(), v.walk("/one/two").unwrap());
                let e = v.lookup(&root, "one").unwrap().unwrap();
                v.remove_entry(&mut root, &e).unwrap();
                v.add_entry(&mut two, "one", one.ino, 2).unwrap();
                v.set_dotdot(&one, two.ino).unwrap();
                v.bump_links(&mut root, -1);
                v.bump_links(&mut two, 1);
                v.put_inode(&mut root).unwrap();
                v.put_inode(&mut two).unwrap();
            }, &["the folder is inside itself; taken out", "it was in no folder; it is here now", "its \"..\" does not lead", "it has", "it has"], &|v| {
                all_there(v, &[]);
                let e = v.list("/lost+found").unwrap().remove(0);
                let inner = v.list(&format!("/lost+found/{}", e.name)).unwrap();
                assert!(e.dir && !inner.is_empty());
            });
            // An entry that names the journal. It is not a file: it cannot be read, written, moved or deleted, and the
            // folder's others are there.
            case(&|v| {
                let mut root = v.walk("/").unwrap();
                v.add_entry(&mut root, "trap", 8, 1).unwrap();
                v.commit().unwrap();
                assert!(v.list("/").unwrap().iter().all(|e| e.name != "trap"));
                assert!(v.read("/trap").is_err() && v.write("/trap", b"x", false).is_err() && v.remove("/trap").is_err() && v.rename("/trap", "/x").is_err());
            }, &["/: 1 of the folder's entries name nothing; removed"], whole);
            // Inodes the format keeps for itself, with a date of deletion; the journal, larger than it is.
            case(&|v| for ino in [1, 4, 9] { let mut n = v.inode(ino).unwrap(); put32(&mut n.raw, 0x14, 200); v.put_inode(&mut n).unwrap(); }, &["which the format keeps for itself, is damaged; cleared"], whole);
            case(&|v| { let mut n = v.inode(8).unwrap(); let s = n.size(); n.set_size(s * 5); v.put_inode(&mut n).unwrap(); }, &["inode 8: its inode is damaged; put right"], &|v| { all_there(v, &[]); assert!(v.log.is_some()); });
            // A name with a slash; one name twice.
            case(&|v| { let n = v.walk("/docs/old").unwrap(); let b = v.map(&n).unwrap()[0].1; raw(v, b, |b| { let o = 24 + b[24..].windows(6).position(|w| w == b"letter").unwrap(); b[o] = b'/'; }); let n = v.walk("/docs/old").unwrap(); let mut blk = v.block(b).unwrap(); v.dir_tail(&n, &mut blk); v.put_block(b, blk).unwrap(); },
                &["/docs/old: 1 of the folder's names cannot be, or are there twice; changed"], &|v| assert_eq!(v.read("/docs/old/_etter.txt").unwrap(), b"dear reader"));
            // The root folder gone.
            case(&|v| v.clear_inode(ROOT).unwrap(), &["the root folder is lost; made anew", "block(s) are marked used and belong to nothing", "the number of free blocks", "the number of free inodes",
                "it was in no folder; it is here now", "its \"..\" does not lead", "/: it has", "lost+found: it has"], &|v| {
                    let tops = v.list("/lost+found").unwrap();
                    assert!(tops.iter().any(|e| e.dir && v.read(&format!("/lost+found/{}/old/letter.txt", e.name)).is_ok_and(|d| d == b"dear reader")), "{tops:?}");
                });
            let _ = std::fs::remove_file(&img);
        }
    }

    /// Damage to the bitmaps must not lead to a file being written over what the volume needs.
    #[test]
    fn ext4_keeps_what_the_volume_needs() {
        let Some((img, good)) = volume("extrepair-own", 20, "-b 1024 -O ^metadata_csum,^uninit_bg,^orphan_file") else { return };
        let (d, mut v) = mount(&good);
        for g in 0..v.groups {
            // Nothing is in use, it says.
            let at = v.block_bitmap(g);
            let n = v.group_blocks(g);
            v.put_block(at, vec![0; v.bs as usize]).unwrap();
            v.set_gd16(g, 0xC, 0x2C, n);
        }
        v.commit().unwrap();
        v.sync().unwrap();
        let mut v = Ext::mount(d.clone(), false).unwrap();
        v.set_clock(NOW, 0);
        let mut wrote = 0;
        for i in 0..200 { if v.write(&format!("/new {i}"), &pattern(90_000, i), false).is_ok() { wrote += 1; } }
        assert!(wrote > 150, "{wrote} files");
        v.sync().unwrap();
        // What others had is lost where it was written over, but the volume is there, and so is what was written last.
        let mut v = Ext::mount(d.clone(), false).unwrap();
        assert!(!v.read_only(), "{}", v.read_only_reason());
        for i in 0..wrote { assert_eq!(v.read(&format!("/new {i}")).unwrap(), pattern(90_000, i)); }
        // It is full now, and files are in no folder: the rest is repaired, and they are once there is room.
        let fixed = v.repair().unwrap();
        assert!(fixed.iter().any(|l| l.contains("where all of it is")), "{fixed:#?}");
        for i in 0..5 { v.remove(&format!("/new {i}")).unwrap(); }
        v.repair().unwrap();
        v.sync().unwrap();
        assert_eq!(v.check().unwrap(), Vec::<String>::new());
        judged(&img, &d, &"the repair");

        // Files in no folder, no `lost+found`, and not a block for one: the rest is repaired, and those are once there is room.
        let Some((img, good)) = volume("extrepair-full", 20, "-m 0 -b 1024 -O ^metadata_csum,^uninit_bg,^orphan_file") else { return };
        let (d, mut v) = mount(&good);
        for e in v.list("/lost+found").unwrap() { panic!("{}", e.name); }
        v.remove("/lost+found").unwrap();
        let docs = v.stat("/docs/old").unwrap();
        assert!(docs.dir);
        for size in [60_000, 1000] { for i in 0.. { if v.write(&format!("/docs/full {size} {i}"), &vec![7; size], false).is_err() { break; } } }
        assert_eq!(v.capacity().1, 0);
        change(&mut v, "/whole.bin", true, |n| n.set_links(9));
        let (dir, e) = { let root = v.inode(ROOT).unwrap(); let e = v.dir_entries(&root).unwrap().into_iter().find(|e| e.name == "docs").unwrap(); (root, e) };
        v.remove_entry(&mut dir.clone(), &e).unwrap();
        v.commit().unwrap();
        v.sync().unwrap();
        let mut v = Ext::mount(d.clone(), false).unwrap();
        v.set_clock(NOW, 0);
        let wrong = v.check().unwrap();
        let fixed = v.repair().unwrap();
        assert_eq!(wrong.len(), fixed.len(), "{wrong:#?} {fixed:#?}");
        assert!(fixed.iter().any(|l| l.starts_with("NOT REPAIRED") && l.contains("too full")) && fixed.iter().any(|l| l.contains("says 9; put right")), "{fixed:#?}");
        assert!(v.check().unwrap().iter().all(|l| l.contains("too full")), "{:#?}", v.check());
        v.remove("/whole.bin").unwrap();
        v.repair().unwrap();
        v.sync().unwrap();
        assert_eq!(v.check().unwrap(), Vec::<String>::new());
        assert!(v.list("/lost+found").unwrap().iter().any(|e| e.dir && v.read(&format!("/lost+found/{}/old/letter.txt", e.name)).is_ok_and(|d| d == b"dear reader")));
        judged(&img, &d, &"the second repair");
        let _ = std::fs::remove_file(&img);
    }

    #[test]
    fn ext4_repair_of_the_volume_itself() {
        let Some((img, good)) = volume("extrepair-volume", 26, "-b 1024 -O metadata_csum,64bit,^orphan_file") else { return };
        let case = |hurt: &dyn Fn(&mut Fs), says: &[&str], after: &dyn Fn(&mut Fs)| case(&img, &good, hurt, says, after);
        let whole = |v: &mut Fs| all_there(v, &[]);
        // Until it is repaired the volume can be read, and is not written to.
        let read_only = |hurt: &dyn Fn(&mut Fs), why: &str| {
            let (d, mut v) = mount(&good);
            hurt(&mut v);
            let before = d.0.borrow().0.clone();
            let mut v = Ext::mount(d.clone(), false).unwrap();
            assert!(v.read_only() && v.read_only_reason().contains("check repair") && v.write("/x", b"x", false).is_err());
            all_there(&mut v, &[]);
            assert!(v.check().unwrap().iter().any(|l| l.contains(why)));
            assert!(*d.0.borrow().0 == before, "a check has written");
        };
        type Hurt = fn(&mut Fs);
        let head: Hurt = |v| { let mut sb = v.sb.clone(); sb[..56].fill(0xA5); sb[60..200].fill(0); on_disk(v, 1024, &sb); };
        let groups: Hurt = |v| on_disk(v, 2048, &[0; 200]);
        let log: Hurt = |v| { let n = v.inode(8).unwrap(); let b = v.map(&n).unwrap()[0].1; let bs = v.bs; on_disk(v, b * bs, &[0x5A; 1024]); };
        let log_errors: Hurt = |v| { let n = v.inode(8).unwrap(); let at = v.map(&n).unwrap()[0].1 * v.bs; v.sync().unwrap(); let mut b = read_at(&mut v.dev, at, 1024).unwrap(); b[0x23] = 5; if b[0x50] == 4 { let c = crc32c(crc32c(crc32c(!0, &b[..0xFC]), &[0; 4]), &b[0x100..]); b[0xFC..0x100].copy_from_slice(&c.to_be_bytes()); } on_disk(v, at, &b); };
        let log_inode: Hurt = |v| { let at = v.inode_loc(8).unwrap(); on_disk(v, at, &[0xEE; 100]); };
        for (hurt, why) in [(head, HURT_SUPER), (groups, HURT_GROUPS), (log, HURT_JOURNAL), (log_errors, HURT_ERRORS), (log_inode, HURT_JOURNAL)] { read_only(&hurt, why); }
        case(&head, &["the superblock is damaged; taken from its copy"], &whole);
        // The copy is as old as the volume, so it does not have the checksums of the maps of today.
        case(&groups, &["the list of block groups is damaged; taken from its copy", "is damaged; made anew"], &whole);
        case(&log, &["the journal is damaged; made empty"], &|v| { whole(v); assert!(v.log.is_some()); });
        case(&log_errors, &["the journal says that the volume has errors; cleared"], &whole);
        // The superblock has a copy of the journal's inode.
        case(&log_inode, &["the journal is damaged; made empty"], &|v| { whole(v); assert!(v.log.is_some()); });
        // The journal cannot be found again: its blocks are free then.
        case(&|v| { v.sb_mut()[0xFD] = 0; log_inode(v); }, &["the journal is damaged; made empty", "nothing is left of the journal; the volume goes on without one", "block(s) are marked used and belong to nothing; freed", "the number of free blocks in group"], &|v| { whole(v); assert!(v.log.is_none()); });
        // The inode leads to other blocks of the volume, and holds: what is there would be written over. The copy knows better.
        let last_run = |n: &mut Inode, to: u32| { let i = le16(n.iblock(), 2) as usize - 1; put32(&mut n.raw, 0x28 + 12 + i * 12 + 8, to); };
        for to in [0, 3, 90, 6000] {
            let moved = |v: &mut Fs| { let mut n = v.inode(8).unwrap(); last_run(&mut n, to); v.put_inode(&mut n).unwrap(); v.commit().unwrap(); v.sync().unwrap(); v.log = None; };
            read_only(&moved, HURT_JOURNAL);
            case(&moved, &["the journal is damaged; made empty"], &|v| { whole(v); assert!(v.log.is_some() && v.inode(8).unwrap().iblock() == &v.sb[0x10C..0x10C + 60]); });
        }
        // The copy is what is damaged.
        case(&|v| { v.sb_mut()[0x10C + 20] ^= 1; }, &["the journal is damaged; made empty"], &|v| { whole(v); assert!(v.log.is_some() && v.inode(8).unwrap().iblock() == &v.sb[0x10C..0x10C + 60]); });
        // Cut off with a change that is only in the journal, whose inode is damaged besides: the change is not lost.
        {
            let (d, mut v) = mount(&good);
            let (bs, runs, at) = (v.bs as usize, { let n = v.inode(8).unwrap(); v.map(&n).unwrap() }, v.inode_loc(8).unwrap() as usize);
            v.write("/cut.txt", b"in the journal", false).unwrap();
            let new = d.0.borrow().0.clone();
            let mut cut = good.clone();
            // (What is in the file is written to its place before.)
            let data = { let n = v.walk("/cut.txt").unwrap(); v.map(&n).unwrap() };
            for r in runs.iter().chain(&data) { let r = r.1 as usize * bs..(r.1 + r.2) as usize * bs; cut[r.clone()].copy_from_slice(&new[r]); }
            cut[1024..2048].copy_from_slice(&new[1024..2048]);
            assert!(le32(&cut[1024..], 96) & I_RECOVER != 0);
            cut[at + 0x28..at + 0x28 + 60].fill(0xEE);
            let d = Shared::new(MemDisk(cut));
            let mut v = Ext::mount(d.clone(), false).unwrap();
            assert!(v.read_only() && v.read("/cut.txt").unwrap() == b"in the journal");
            all_there(&mut v, &[]);
            v.set_clock(NOW, 0);
            assert_eq!(v.repair().unwrap(), ["the journal is damaged; made empty"]);
            v.sync().unwrap();
            let mut v = Ext::mount(d.clone(), false).unwrap();
            assert!(!v.read_only() && v.read("/cut.txt").unwrap() == b"in the journal");
            all_there(&mut v, &[]);
            judged(&img, &d, &"the journal's inode");
        }
        // The superblock names another file as the journal.
        case(&|v| { let n = v.walk("/whole.bin").unwrap().ino; let mut sb = v.sb.clone(); put32(&mut sb, 0xE0, n); on_disk(v, 1024, &sb); }, &["the superblock is damaged; taken from its copy"], &whole);
        // It says that it has a feature that there never was.
        case(&|v| { let mut sb = v.sb.clone(); let r = le32(&sb, 100) | R_BTREE_DIR; put32(&mut sb, 100, r); on_disk(v, 1024, &sb); }, &["the superblock is damaged; taken from its copy"], &whole);
        // The list of the blocks that are kept for growing.
        case(&|v| { let n = v.inode(RESIZE).unwrap(); let b = le32(n.iblock(), 52) as u64; raw(v, b, |b| b.fill(7)); }, &["the list of the room for growing is damaged; put right"], &whole);
        case(&|v| v.clear_inode(RESIZE).unwrap(), &["the list of the room for growing is damaged; the room is given up", "block(s) are marked used and belong to nothing; freed", "the number of free blocks in group"], &whole);
        // Maps, and the numbers that go with them.
        case(&|v| { let (a, b) = (v.block_bitmap(0), v.inode_bitmap(0)); raw(v, a, |b| b.fill(0)); raw(v, b, |b| b.fill(0xFF)); }, &["the map of the blocks of group 0 is damaged; made anew", "the map of the inodes of group 0 is damaged; made anew"], &whole);
        case(&|v| { put16(v.sb_mut(), 0x3A, 3); let n = v.walk("/whole.bin").unwrap().ino; put32(v.sb_mut(), 0xE8, 0); v.set_gd16(0, 0x10, 0x30, 99); let _ = n; }, &["the volume is marked as having errors; cleared", "the number of free inodes or of folders in group 0 is wrong; put right"], &whole);
        // A volume with a file for the list of files being deleted, which newer systems make, may not have it without a journal.
        let Some((img, good)) = volume("extrepair-list", 26, "-b 1024 -O metadata_csum,64bit,orphan_file") else { return };
        let list = |v: &Fs| (v.compat & C_ORPHAN_FILE != 0, le32(&v.sb, 0x280));
        let (_, v) = mount(&good);
        assert!(list(&v).0 && list(&v).1 != 0);
        super::tests::case(&img, &good, &|v| { v.sb_mut()[0xFD] = 0; log_inode(v); }, &["the journal is damaged; made empty", "nothing is left of the journal; the volume goes on without one", "is of no use without a journal; removed", "block(s) are marked used and belong to nothing; freed", "the number of free blocks in group", "the number of free inodes", "1 inode(s) are marked wrong; put right"],
            &|v| { all_there(v, &[]); assert!(v.log.is_none() && list(v) == (false, 0)); });
        super::tests::case(&img, &good, &|v| v.no_journal(), &["inode 8, which the format keeps for itself, is damaged; cleared", "is of no use without a journal; removed", "block(s) are marked used and belong to nothing; freed", "the number of free blocks in group", "the number of free inodes", "1 inode(s) are marked wrong; put right"], &|v| { all_there(v, &[]); assert!(list(v) == (false, 0)); });
        // The journal is there at first, and turns out not to be a journal when the list has its blocks already.
        super::tests::case(&img, &good, &|v| { let mut n = v.inode(8).unwrap(); put16(&mut n.raw, 0, 0x6180); v.put_inode(&mut n).unwrap(); }, &["the journal is damaged; the volume goes on without one", "is of no use without a journal; removed", "block(s) are marked used and belong to nothing; freed", "the number of free blocks in group", "the number of free inodes", "1 inode(s) are marked wrong; put right"],
            &|v| { all_there(v, &[]); assert!(v.log.is_none() && list(v) == (false, 0)); });
        let _ = std::fs::remove_file(&img);
    }

    /// What Linux makes and Aurora does not: all of it is as it should be for a check, and stays as it was.
    #[test]
    fn ext4_check_of_what_others_wrote() {
        if !tools(&["mkfs.ext4", "tune2fs", "e2fsck", "debugfs"]) { return; }
        let (src, img) = (ext_seed("extothers"), tmp("extothers.img"));
        for i in 0..300 { std::fs::write(format!("{src}/many/größe {i} 東京 \u{fb01}"), "x").unwrap(); }
        std::fs::write(format!("{src}/value"), pattern(700, 3)).unwrap();
        std::fs::File::create(format!("{src}/sparse")).unwrap().set_len(5 << 30).unwrap();
        for (hash, sign) in [("legacy", 1), ("half_md4", 1), ("tea", 1), ("half_md4", 2), ("tea", 2), ("legacy", 2)] {
            for sums in ["metadata_csum", "^metadata_csum"] {
                sh(&format!("rm -f {img}; truncate -s 20M {img} && mkfs.ext4 -q -F -b 1024 -O {sums} -d {src} {img} && tune2fs -E hash_alg={hash} {img} >/dev/null"));
                let cmds = format!("set_super_value flags {sign}\nmknod pipe p\nmknod disk b 8 1\nea_set /hello.txt user.short abc\nea_set -f {src}/value /tiny user.long\nea_set -f {src}/value /many user.long\nfallocate /hello.txt 100 180\nsymlink /to nowhere\n");
                std::fs::write(format!("{img}.cmd"), cmds).unwrap();
                sh(&format!("debugfs -w -f {img}.cmd {img} >/dev/null 2>&1; e2fsck -fyD {img} >/dev/null 2>&1; e2fsck -fn {img}"));
                let before = std::fs::read(&img).unwrap();
                let d = disk(&img);
                let mut v = Ext::mount(d.clone(), false).unwrap();
                v.set_clock(NOW, 0);
                assert!(v.walk("/many").unwrap().flags() & FL_INDEX != 0 && v.sb[0x160] & 3 == sign);
                assert_eq!(v.check().unwrap(), Vec::<String>::new(), "{hash} {sign} {sums}");
                assert_eq!(v.repair().unwrap(), Vec::<String>::new());
                assert!(before == d.0.borrow().0, "{hash} {sign} {sums}: it was written to");
            }
        }
        let _ = (std::fs::remove_file(&img), std::fs::remove_file(format!("{img}.cmd")), std::fs::remove_dir_all(&src));
    }
}
