//! AuraFS v4: immutable object graph and a journaled extent reference B+ tree.
use super::*;

const CRC_AT: usize = BLOCK - 4;
const PAGE_CRC: usize = 112; // reserved word in the first inode record
const FANOUT: usize = 64; // two index levels cover 4096 inode pages
const MAP_MAX: usize = (CRC_AT - 12) / 8;
const REF_FANOUT: u32 = 340; // 12-byte leaf records
const SNAP_MAX: usize = 64;
const GC_AT: usize = 24 + 16 * SNAP_MAX;
const GC_DEPTH: usize = 4; // root, index, inode page, extent map

fn block(magic: &[u8; 8]) -> Vec<u8> {
    let mut b = vec![0; BLOCK];
    b[..8].copy_from_slice(magic);
    b
}

fn seal(b: &mut [u8], at: usize) {
    wr32(b, at, 0);
    let checksum = crc32(b);
    wr32(b, at, checksum);
}

fn unseal(b: &mut [u8], at: usize) -> Result<()> {
    let checksum = rd32(b, at);
    wr32(b, at, 0);
    if crc32(b) != checksum { return Err(FsError::Corrupt); }
    Ok(())
}

/// The B+ tree has preallocated, fixed key ranges over physical block starts.
/// Its immutable internal fence keys let us route directly to the target
/// leaf without any allocation, splitting, or reference-tree self-reference.
#[derive(Clone)]
pub(super) struct Geometry {
    pub(super) anchor: u32,
    levels: Vec<(u32, u32)>, // (first physical page, page count), leaves first
    pub(super) end: u32,
}

impl Geometry {
    pub(super) fn new(anchor: u32, total: u64) -> Result<Self> {
        let mut first = anchor.checked_add(1).ok_or(FsError::Corrupt)?;
        let mut n = u32::try_from(total.div_ceil(u64::from(REF_FANOUT))).map_err(|_| FsError::Corrupt)?;
        if n == 0 { return Err(FsError::Corrupt); }
        let mut levels = Vec::new();
        loop {
            levels.push((first, n));
            first = first.checked_add(n).ok_or(FsError::Corrupt)?;
            if n == 1 { break; }
            n = n.div_ceil(REF_FANOUT);
        }
        Ok(Self { anchor, levels, end: first })
    }

    fn leaf(&self, i: u32) -> u32 { self.levels[0].0 + i }

    fn leaf_page(i: u32) -> Vec<u8> {
        let mut b = block(b"AURRLEF4");
        wr32(&mut b, 8, i);
        seal(&mut b, CRC_AT);
        b
    }

    fn branch_page(&self, level: usize, index: u32) -> Vec<u8> {
        let mut b = block(b"AURRIDX4");
        let (child_first, child_count) = self.levels[level - 1];
        let base = index * REF_FANOUT;
        let n = REF_FANOUT.min(child_count - base);
        wr32(&mut b, 8, n);
        for i in 0..n {
            let off = 12 + i as usize * 8;
            // The low fence is in leaf-number units (physical key / fanout).
            wr32(&mut b, off, (base + i) * REF_FANOUT.pow(level as u32 - 1));
            wr32(&mut b, off + 4, child_first + base + i);
        }
        seal(&mut b, CRC_AT);
        b
    }

    pub(super) fn initialize(&self, dev: &mut impl BlockDevice) -> Result<()> {
        dev.write_block(u64::from(self.anchor), &Catalog::default().encode())?;
        for (l, &(start, n)) in self.levels.iter().enumerate() {
            for i in 0..n {
                let b = if l == 0 { Self::leaf_page(i) } else { self.branch_page(l, i) };
                dev.write_block(u64::from(start + i), &b)?;
            }
        }
        dev.flush()
    }

    pub(super) fn journal_target(&self, b: u64) -> bool {
        (u64::from(self.anchor)..u64::from(self.leaf(self.levels[0].1))).contains(&b)
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct Snapshot { id: u64, root: u32, retired: bool }

#[derive(Clone, Copy, Debug)]
struct Frame { object: Object, cursor: usize }

#[derive(Clone, Debug)]
struct Reclaim { slot: usize, frames: Vec<Frame> }

#[derive(Clone, Debug)]
struct Catalog {
    live: u32,
    next: u64,
    snaps: [Snapshot; SNAP_MAX],
    reclaim: Option<Reclaim>,
}

impl Default for Catalog {
    fn default() -> Self { Self { live: 0, next: 1, snaps: [Snapshot::default(); SNAP_MAX], reclaim: None } }
}

impl Catalog {
    fn encode(&self) -> Vec<u8> {
        let mut b = block(b"AURCAT04");
        wr32(&mut b, 8, self.live);
        wr64(&mut b, 16, self.next);
        for (i, s) in self.snaps.iter().enumerate() {
            wr64(&mut b, 24 + i * 16, s.id);
            wr32(&mut b, 32 + i * 16, s.root);
            wr32(&mut b, 36 + i * 16, u32::from(s.retired));
        }
        if let Some(gc) = &self.reclaim {
            wr32(&mut b, GC_AT, 1 + gc.slot as u32);
            wr32(&mut b, GC_AT + 4, gc.frames.len() as u32);
            for (i, f) in gc.frames.iter().enumerate() {
                wr32(&mut b, GC_AT + 8 + i * 8, f.object.start);
                wr32(&mut b, GC_AT + 12 + i * 8, f.cursor as u32);
            }
        }
        seal(&mut b, CRC_AT);
        b
    }

    fn decode(mut b: Vec<u8>) -> Result<Self> {
        unseal(&mut b, CRC_AT)?;
        if &b[..8] != b"AURCAT04" { return Err(FsError::Corrupt); }
        let mut c = Self { live: rd32(&b, 8), next: rd64(&b, 16), ..Self::default() };
        if c.live == 0 || c.next == 0 { return Err(FsError::Corrupt); }
        let mut ids = BTreeSet::new();
        for (i, s) in c.snaps.iter_mut().enumerate() {
            let flag = rd32(&b, 36 + i * 16);
            *s = Snapshot { id: rd64(&b, 24 + i * 16), root: rd32(&b, 32 + i * 16), retired: flag == 1 };
            if (s.id == 0) != (s.root == 0) || s.id >= c.next || (s.id != 0 && !ids.insert(s.id))
                || flag > 1 || (s.id == 0 && s.retired) {
                return Err(FsError::Corrupt);
            }
        }
        let slot = rd32(&b, GC_AT) as usize;
        let depth = rd32(&b, GC_AT + 4) as usize;
        if slot != 0 {
            if slot > SNAP_MAX || !c.snaps[slot - 1].retired || !(1..=GC_DEPTH).contains(&depth) {
                return Err(FsError::Corrupt);
            }
            let frames = [Kind::Root, Kind::Branch, Kind::Inodes, Kind::Map].into_iter().take(depth).enumerate()
                .map(|(i, kind)| Frame { object: Object::page(rd32(&b, GC_AT + 8 + i * 8), kind),
                    cursor: rd32(&b, GC_AT + 12 + i * 8) as usize }).collect();
            c.reclaim = Some(Reclaim { slot: slot - 1, frames });
        } else if depth != 0 { return Err(FsError::Corrupt); }
        Ok(c)
    }
}

pub(super) struct State {
    pub(super) geometry: Geometry,
    pub(super) dirty_inodes: BTreeSet<usize>,
    new_maps: BTreeSet<u32>,
    catalog: Catalog,
    hint: u32,
}

impl State {
    pub(super) fn new(geometry: Geometry) -> Self {
        Self { hint: geometry.end, geometry, dirty_inodes: BTreeSet::new(), new_maps: BTreeSet::new(), catalog: Catalog::default() }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
enum Kind { Root = 1, Branch = 2, Inodes = 3, Map = 4, Data = 5 }

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Object { start: u32, len: u32, kind: Kind }

impl Object {
    fn page(start: u32, kind: Kind) -> Self { Self { start, len: 1, kind } }
}

fn ref_record(b: &[u8], i: usize, start: u32) -> Result<Option<(Object, u32)>> {
    let off = 12 + i * 12;
    let n = rd32(b, off);
    let len = rd32(b, off + 4);
    let kind = match rd32(b, off + 8) {
        0 if n == 0 && len == 0 => return Ok(None),
        1 => Kind::Root,
        2 => Kind::Branch,
        3 => Kind::Inodes,
        4 => Kind::Map,
        5 => Kind::Data,
        _ => return Err(FsError::Corrupt),
    };
    if n == 0 || len == 0 || (kind != Kind::Data && len != 1) { return Err(FsError::Corrupt); }
    Ok(Some((Object { start, len, kind }, n)))
}

fn index_page(kind: Kind, entries: &[u32; FANOUT]) -> Vec<u8> {
    let mut b = block(if kind == Kind::Root { b"AURROOT4" } else { b"AURINIX4" });
    for (i, &p) in entries.iter().enumerate() { wr32(&mut b, 8 + i * 4, p); }
    seal(&mut b, CRC_AT);
    b
}

impl<D: BlockDevice> AuraFs<D> {
    fn state(&self) -> &State { self.sharing.as_ref().expect("v4") }
    fn state_mut(&mut self) -> &mut State { self.sharing.as_mut().expect("v4") }

    fn valid_object(&self, o: Object) -> Result<()> {
        let end = o.start.checked_add(o.len).ok_or(FsError::Corrupt)?;
        if o.len == 0 || o.start < self.sb.data_start || u64::from(end) > self.sb.total || !self.bit(o.start) {
            return Err(FsError::Corrupt);
        }
        Ok(())
    }

    fn read_object(&mut self, o: Object) -> Result<Vec<u8>> {
        self.valid_object(o)?;
        let mut b = vec![0; BLOCK];
        self.fetch(u64::from(o.start), &mut b)?;
        let magic = match o.kind {
            Kind::Root => b"AURROOT4",
            Kind::Branch => b"AURINIX4",
            Kind::Map => b"AURMAP04",
            Kind::Inodes => { unseal(&mut b, PAGE_CRC)?; return Ok(b); }
            Kind::Data => return Err(FsError::Corrupt),
        };
        unseal(&mut b, CRC_AT)?;
        if &b[..8] != magic { return Err(FsError::Corrupt); }
        Ok(b)
    }

    fn read_index(&mut self, p: u32, kind: Kind) -> Result<[u32; FANOUT]> {
        if p == 0 { return Ok([0; FANOUT]); }
        let b = self.read_object(Object::page(p, kind))?;
        Ok(core::array::from_fn(|i| rd32(&b, 8 + i * 4)))
    }

    fn extent_map(&mut self, p: u32) -> Result<Vec<Extent>> {
        let b = self.read_object(Object::page(p, Kind::Map))?;
        let n = rd32(&b, 8) as usize;
        if !(1..=MAP_MAX).contains(&n) { return Err(FsError::Corrupt); }
        Ok((0..n).map(|i| Extent { start: rd32(&b, 12 + i * 8), len: rd32(&b, 16 + i * 8) }).collect())
    }

    pub(super) fn map_extents(&mut self, p: u32, size: u64) -> Result<Vec<Extent>> {
        let ex = self.extent_map(p)?;
        for e in &ex { self.valid_object(Object { start: e.start, len: e.len, kind: Kind::Data })?; }
        if ex.iter().map(|e| u64::from(e.len)).sum::<u64>() != size.div_ceil(BLOCK as u64) {
            return Err(FsError::Corrupt);
        }
        Ok(ex)
    }

    fn new_page(&mut self, b: Vec<u8>) -> Result<u32> {
        if self.sb.free_blocks == 0 { return Err(FsError::NoSpace); }
        let lo = self.sb.data_start;
        let hi = self.sb.total as u32;
        let hint = self.state().hint;
        let p = (hint..hi).chain(lo..hint).find(|&p| self.available(p)).ok_or(FsError::NoSpace)?;
        self.state_mut().hint = if p + 1 == hi { lo } else { p + 1 };
        self.set_bit(p, true);
        self.stage(u64::from(p), b);
        Ok(p)
    }

    pub(super) fn stage_extent_map(&mut self, ex: &[Extent]) -> Result<u32> {
        if ex.is_empty() { return Ok(0); }
        if ex.len() > MAP_MAX { return Err(FsError::TooLarge); }
        let mut b = block(b"AURMAP04");
        wr32(&mut b, 8, ex.len() as u32);
        for (i, e) in ex.iter().enumerate() {
            wr32(&mut b, 12 + i * 8, e.start);
            wr32(&mut b, 16 + i * 8, e.len);
        }
        seal(&mut b, CRC_AT);
        let p = self.new_page(b)?;
        self.state_mut().new_maps.insert(p);
        Ok(p)
    }

    fn read_ref_leaf(&mut self, i: u32) -> Result<Vec<u8>> {
        let mut b = vec![0; BLOCK];
        self.fetch(u64::from(self.state().geometry.leaf(i)), &mut b)?;
        unseal(&mut b, CRC_AT)?;
        if &b[..8] != b"AURRLEF4" || rd32(&b, 8) != i { return Err(FsError::Corrupt); }
        Ok(b)
    }

    fn ref_count(&mut self, o: Object) -> Result<u32> {
        let b = self.read_ref_leaf(o.start / REF_FANOUT)?;
        match ref_record(&b, (o.start % REF_FANOUT) as usize, o.start)? {
            Some((obj, n)) if obj == o => Ok(n),
            Some(_) => Err(FsError::Corrupt),
            None => Ok(0),
        }
    }

    fn set_ref(&mut self, o: Object, n: u32) -> Result<()> {
        let i = o.start / REF_FANOUT;
        let mut b = self.read_ref_leaf(i)?;
        let off = 12 + (o.start % REF_FANOUT) as usize * 12;
        wr32(&mut b, off, n);
        wr32(&mut b, off + 4, if n == 0 { 0 } else { o.len });
        wr32(&mut b, off + 8, if n == 0 { 0 } else { o.kind as u32 });
        seal(&mut b, CRC_AT);
        self.stage(u64::from(self.state().geometry.leaf(i)), b);
        Ok(())
    }

    fn children(&mut self, o: Object) -> Result<Vec<Object>> {
        match o.kind {
            Kind::Root | Kind::Branch => {
                let kind = if o.kind == Kind::Root { Kind::Branch } else { Kind::Inodes };
                Ok(self.read_index(o.start, o.kind)?.into_iter().filter(|&p| p != 0).map(|p| Object::page(p, kind)).collect())
            }
            Kind::Inodes => {
                let b = self.read_object(o)?;
                let mut out = Vec::new();
                for record in b.chunks_exact(INODE_SIZE) {
                    if record[0] == 0 {
                        if record.iter().any(|&x| x != 0) { return Err(FsError::Corrupt); }
                        continue;
                    }
                    let n = self.decode_inode(record)?;
                    if n.map != 0 { out.push(Object::page(n.map, Kind::Map)); }
                }
                Ok(out)
            }
            Kind::Map => Ok(self.extent_map(o.start)?.into_iter().map(|e|
                Object { start: e.start, len: e.len, kind: Kind::Data }).collect()),
            Kind::Data => Ok(Vec::new()),
        }
    }

    fn link(&mut self, o: Object) -> Result<()> {
        self.valid_object(o)?;
        let old = self.ref_count(o)?;
        if old == 0 && self.committed_bit(o.start) { return Err(FsError::Corrupt); }
        self.set_ref(o, old.checked_add(1).ok_or(FsError::TooLarge)?)?;
        if old == 0 {
            for child in self.children(o)? { self.link(child)?; }
        }
        Ok(())
    }

    fn unlink(&mut self, o: Object) -> Result<()> {
        self.valid_object(o)?;
        let new = self.ref_count(o)?.checked_sub(1).ok_or(FsError::Corrupt)?;
        self.set_ref(o, new)?;
        if new == 0 {
            for child in self.children(o)? { self.unlink(child)?; }
            self.free_extents(&[Extent { start: o.start, len: o.len }]);
        }
        Ok(())
    }

    fn put_catalog(&mut self, c: Catalog) {
        self.stage(u64::from(self.state().geometry.anchor), c.encode());
        self.state_mut().catalog = c;
    }

    pub(super) fn publish_inode_pages(&mut self) -> Result<()> {
        if self.state().dirty_inodes.is_empty() { return Ok(()); }
        let pages: Vec<usize> = self.state().dirty_inodes.iter().copied().collect();
        let mut c = self.state().catalog.clone();
        let mut root = self.read_index(c.live, Kind::Root)?;
        for group in pages.chunk_by(|a, b| a / FANOUT == b / FANOUT) {
            let i = group[0] / FANOUT;
            let mut branch = self.read_index(root[i], Kind::Branch)?;
            for &page in group {
                let mut b = self.itable[page * BLOCK..(page + 1) * BLOCK].to_vec();
                branch[page % FANOUT] = if b.iter().all(|&x| x == 0) { 0 } else {
                    seal(&mut b, PAGE_CRC);
                    self.new_page(b)?
                };
            }
            root[i] = if branch.iter().all(|&p| p == 0) { 0 } else { self.new_page(index_page(Kind::Branch, &branch))? };
        }
        let next = self.new_page(index_page(Kind::Root, &root))?;
        self.link(Object::page(next, Kind::Root))?;
        if c.live != 0 { self.unlink(Object::page(c.live, Kind::Root))?; }
        c.live = next;
        self.put_catalog(c);
        // For example, rename inside one directory stages that directory twice.
        // The first version never acquired a parent and must not leak blocks.
        for p in core::mem::take(&mut self.state_mut().new_maps) {
            let o = Object::page(p, Kind::Map);
            if self.ref_count(o)? == 0 {
                let ex = self.extent_map(p)?;
                self.free_extents(&ex);
                self.free_extents(&[Extent { start: p, len: 1 }]);
            }
        }
        self.state_mut().dirty_inodes.clear();
        Ok(())
    }

    pub(super) fn load_shared(&mut self) -> Result<()> {
        let mut b = vec![0; BLOCK];
        self.fetch(u64::from(self.state().geometry.anchor), &mut b)?;
        let c = Catalog::decode(b)?;
        let root = self.read_index(c.live, Kind::Root)?;
        self.itable.fill(0);
        for (i, p) in root.into_iter().enumerate().filter(|&(_, p)| p != 0) {
            let branch = self.read_index(p, Kind::Branch)?;
            for (j, p) in branch.into_iter().enumerate().filter(|&(_, p)| p != 0) {
                let off = (i * FANOUT + j) * BLOCK;
                if off >= self.itable.len() { return Err(FsError::Corrupt); }
                let bytes = self.read_object(Object::page(p, Kind::Inodes))?;
                self.itable[off..off + BLOCK].copy_from_slice(&bytes);
            }
        }
        let s = self.state_mut();
        s.catalog = c;
        s.dirty_inodes.clear();
        s.new_maps.clear();
        Ok(())
    }

    pub(super) fn validate_shared(&mut self) -> Result<()> {
        let g = self.state().geometry.clone();
        let c = self.state().catalog.clone();
        let mut todo = vec![Object::page(c.live, Kind::Root)];
        todo.extend(c.snaps.iter().filter(|s| s.id != 0).map(|s| Object::page(s.root, Kind::Root)));
        let mut cursors = BTreeMap::new();
        if let Some(gc) = &c.reclaim {
            let mut next = Object::page(c.snaps[gc.slot].root, Kind::Root);
            for (i, f) in gc.frames.iter().enumerate() {
                if f.object != next || cursors.insert(next, f.cursor).is_some() { return Err(FsError::Corrupt); }
                let edges = self.children(next)?;
                if f.cursor > edges.len() { return Err(FsError::Corrupt); }
                if i + 1 < gc.frames.len() { next = *edges.get(f.cursor).ok_or(FsError::Corrupt)?; }
            }
        }
        let mut expected = BTreeMap::<u32, (Object, u32)>::new();
        let mut maps = BTreeMap::<u32, u64>::new();
        while let Some(o) = todo.pop() {
            self.valid_object(o)?;
            if let Some((old, n)) = expected.get_mut(&o.start) {
                if *old != o { return Err(FsError::Corrupt); }
                *n = n.checked_add(1).ok_or(FsError::Corrupt)?;
                continue;
            }
            expected.insert(o.start, (o, 1));
            if o.kind == Kind::Inodes && !cursors.contains_key(&o) {
                let b = self.read_object(o)?;
                for record in b.chunks_exact(INODE_SIZE).filter(|r| r[0] != 0) {
                    let n = self.decode_inode(record)?;
                    if n.map != 0 && maps.insert(n.map, n.size).is_some_and(|s| s != n.size) {
                        return Err(FsError::Corrupt);
                    }
                }
            }
            let children = self.children(o)?;
            if o.kind != Kind::Inodes {
                let mut unique = BTreeSet::new();
                if children.iter().any(|ch| !unique.insert(ch.start)) { return Err(FsError::Corrupt); }
            }
            todo.extend(children.into_iter().skip(cursors.get(&o).copied().unwrap_or(0)));
        }
        if cursors.keys().any(|o| expected.get(&o.start) != Some(&(*o, 1))) { return Err(FsError::Corrupt); }
        for (p, size) in maps { self.map_extents(p, size)?; }
        let mut tail = self.sb.data_start;
        for (o, _) in expected.values() {
            if o.start < tail { return Err(FsError::Corrupt); }
            if (tail..o.start).any(|p| self.bit(p)) { return Err(FsError::Corrupt); }
            tail = o.start + o.len;
            if (o.start..tail).any(|p| !self.bit(p)) { return Err(FsError::Corrupt); }
        }
        if (tail..self.sb.total as u32).any(|p| self.bit(p))
            || (0..self.sb.data_start).any(|p| !self.bit(p)) { return Err(FsError::Corrupt); }
        for (l, &(start, n)) in g.levels.iter().enumerate() {
            for i in 0..n {
                if l == 0 {
                    let b = self.read_ref_leaf(i)?;
                    for slot in 0..REF_FANOUT {
                        let p = u64::from(i) * u64::from(REF_FANOUT) + u64::from(slot);
                        let row = ref_record(&b, slot as usize, p as u32)?;
                        if row != u32::try_from(p).ok().and_then(|p| expected.get(&p).copied()) {
                            return Err(FsError::Corrupt);
                        }
                    }
                } else {
                    let mut b = vec![0; BLOCK];
                    self.fetch(u64::from(start + i), &mut b)?;
                    if b != g.branch_page(l, i) { return Err(FsError::Corrupt); }
                }
            }
        }
        Ok(())
    }

    fn snapshot_access(&self, c: &Cred) -> Result<()> {
        if !c.admin { return Err(FsError::Denied); }
        if self.sharing.is_none() { return Err(FsError::Unsupported); }
        if self.io_failed { return Err(FsError::Io); }
        Ok(())
    }

    /// Capture the live inode root without traversing the namespace.
    pub fn snapshot_create(&mut self, c: &Cred) -> Result<u64> {
        self.snapshot_access(c)?;
        self.edit(|fs| {
            let mut cat = fs.state().catalog.clone();
            let id = cat.next;
            let slot = cat.snaps.iter_mut().find(|s| s.id == 0).ok_or(FsError::NoSpace)?;
            cat.next = id.checked_add(1).ok_or(FsError::TooLarge)?;
            *slot = Snapshot { id, root: cat.live, retired: false };
            fs.link(Object::page(cat.live, Kind::Root))?;
            fs.put_catalog(cat);
            Ok(id)
        })
    }

    pub fn snapshots(&self, c: &Cred) -> Result<Vec<u64>> {
        self.snapshot_access(c)?;
        let mut ids: Vec<_> = self.state().catalog.snaps.iter().filter(|s| s.id != 0 && !s.retired).map(|s| s.id).collect();
        ids.sort_unstable();
        Ok(ids)
    }

    /// Restore a snapshot on an offline image. Preserve the previous live
    /// namespace in a new snapshot, and leave the source snapshot intact.
    /// This also restores system files (including historical account state).
    pub fn snapshot_restore_offline(&mut self, c: &Cred, id: u64) -> Result<u64> {
        let root = self.snap_root(c, id)?;
        // Never change namespaces while holding the old namespace's keys.
        if !self.keys.is_empty() || !self.sealed.is_empty() { return Err(FsError::Denied); }
        if self.sharing.as_ref().is_some_and(|s| !s.dirty_inodes.is_empty())
            || !self.pending.is_empty() || !self.bitmap_dirty.is_empty() {
            return Err(FsError::Denied);
        }
        self.edit(|fs| {
            let mut cat = fs.state().catalog.clone();
            let preserved = cat.next;
            let slot = cat.snaps.iter_mut().find(|s| s.id == 0).ok_or(FsError::NoSpace)?;
            cat.next = preserved.checked_add(1).ok_or(FsError::TooLarge)?;
            *slot = Snapshot { id: preserved, root: cat.live, retired: false };
            // The original live reference now belongs to the new snapshot.
            // The new live reference is additional to the selected snapshot.
            fs.link(Object::page(root, Kind::Root))?;
            cat.live = root;
            fs.put_catalog(cat);
            fs.load_shared()?;
            fs.sb.free_inodes = fs.count_free_inodes();
            Ok(preserved)
        })
    }

    /// Hide a snapshot atomically. Shared roots are released immediately;
    /// exclusive roots are reclaimed over bounded, resumable transactions.
    pub fn snapshot_delete(&mut self, c: &Cred, id: u64) -> Result<()> {
        self.snapshot_access(c)?;
        self.edit(|fs| {
            let mut cat = fs.state().catalog.clone();
            let s = cat.snaps.iter_mut().find(|s| id != 0 && s.id == id && !s.retired).ok_or(FsError::NotFound)?;
            let o = Object::page(s.root, Kind::Root);
            if fs.ref_count(o)? > 1 {
                fs.unlink(o)?;
                *s = Snapshot::default();
            } else {
                s.retired = true;
            }
            fs.put_catalog(cat);
            Ok(())
        })
    }

    /// Advance deferred reclamation by at most `budget` journal transactions.
    /// The return value counts steps committed; fewer than `budget` means all
    /// retired roots have been collected. A power cut can safely resume it.
    pub fn snapshot_collect(&mut self, c: &Cred, budget: usize) -> Result<usize> {
        self.snapshot_access(c)?;
        let mut n = 0;
        while n < budget && self.state().catalog.snaps.iter().any(|s| s.retired) {
            self.edit(|fs| fs.collect_step())?;
            n += 1;
        }
        Ok(n)
    }

    fn collect_step(&mut self) -> Result<()> {
        let mut cat = self.state().catalog.clone();
        let mut reclaim = match cat.reclaim.take() {
            Some(r) => r,
            None => {
                let slot = cat.snaps.iter().position(|s| s.retired).ok_or(FsError::Corrupt)?;
                let root = Object::page(cat.snaps[slot].root, Kind::Root);
                if self.ref_count(root)? > 1 {
                    self.unlink(root)?;
                    cat.snaps[slot] = Snapshot::default();
                    self.put_catalog(cat);
                    return Ok(());
                }
                Reclaim { slot, frames: vec![Frame { object: root, cursor: 0 }] }
            }
        };
        let f = *reclaim.frames.last().ok_or(FsError::Corrupt)?;
        let edges = self.children(f.object)?;
        if self.ref_count(f.object)? != 1 || f.cursor > edges.len() { return Err(FsError::Corrupt); }
        if let Some(&child) = edges.get(f.cursor) {
            let count = self.ref_count(child)?;
            if count == 0 { return Err(FsError::Corrupt); }
            if count > 1 || child.kind == Kind::Data {
                self.unlink(child)?;
                reclaim.frames.last_mut().unwrap().cursor += 1;
            } else {
                if reclaim.frames.len() >= GC_DEPTH { return Err(FsError::Corrupt); }
                reclaim.frames.push(Frame { object: child, cursor: 0 });
            }
        } else {
            // All outgoing references have already been retired by earlier
            // transactions. Free only the page, without following stale edges.
            self.set_ref(f.object, 0)?;
            self.free_extents(&[Extent { start: f.object.start, len: 1 }]);
            reclaim.frames.pop();
            if let Some(parent) = reclaim.frames.last_mut() { parent.cursor += 1; }
            else { cat.snaps[reclaim.slot] = Snapshot::default(); }
        }
        if !reclaim.frames.is_empty() { cat.reclaim = Some(reclaim); }
        self.put_catalog(cat);
        Ok(())
    }

    fn snap_root(&self, c: &Cred, id: u64) -> Result<u32> {
        self.snapshot_access(c)?;
        self.state().catalog.snaps.iter().find(|s| id != 0 && s.id == id && !s.retired)
            .map(|s| s.root).ok_or(FsError::NotFound)
    }

    fn view_inode(&mut self, root: u32, ino: u32) -> Result<Inode> {
        if ino == 0 || ino >= self.sb.inode_count { return Err(FsError::NotFound); }
        let page = ino as usize / INODES_PER_BLOCK;
        let a = self.read_index(root, Kind::Root)?[page / FANOUT];
        let p = self.read_index(a, Kind::Branch)?[page % FANOUT];
        if p == 0 { return Err(FsError::NotFound); }
        let b = self.read_object(Object::page(p, Kind::Inodes))?;
        let off = (ino as usize % INODES_PER_BLOCK) * INODE_SIZE;
        let mut n = self.decode_inode(&b[off..off + INODE_SIZE])?;
        if n.map != 0 { n.extents = self.map_extents(n.map, n.size)?; }
        Ok(n)
    }

    fn view_dir(&mut self, n: &Inode) -> Result<Vec<DirEntry>> {
        if n.kind != NodeKind::Dir { return Err(FsError::NotDir); }
        Self::decode_dir(&self.read_data(n)?)
    }

    fn view_resolve(&mut self, root: u32, c: &Cred, path: &str) -> Result<(u32, Inode)> {
        let mut ino = ROOT;
        let mut n = self.view_inode(root, ino)?;
        for part in normalize("/", path).split('/').filter(|s| !s.is_empty()) {
            if !Self::can_read(c, &n) { return Err(FsError::Denied); }
            ino = self.view_dir(&n)?.into_iter().find(|e| e.name == part).ok_or(FsError::NotFound)?.ino;
            n = self.view_inode(root, ino)?;
        }
        if !Self::can_read(c, &n) { return Err(FsError::Denied); }
        Ok((ino, n))
    }

    pub fn snapshot_read_file(&mut self, c: &Cred, id: u64, path: &str) -> Result<Vec<u8>> {
        let root = self.snap_root(c, id)?;
        let (ino, n) = self.view_resolve(root, c, path)?;
        if n.kind == NodeKind::Dir { return Err(FsError::IsDir); }
        self.read_plain(ino, &n)
    }

    pub fn snapshot_list(&mut self, c: &Cred, id: u64, path: &str) -> Result<Vec<Listing>> {
        let root = self.snap_root(c, id)?;
        let (_, dir) = self.view_resolve(root, c, path)?;
        let mut out = Vec::new();
        for e in self.view_dir(&dir)? {
            let n = self.view_inode(root, e.ino)?;
            if Self::can_read(c, &n) {
                out.push(Listing { name: e.name, ino: e.ino, kind: n.kind, sphere: n.sphere, owner: n.owner,
                    size: plain_size(&n), mtime: n.mtime, attrs: n.attrs != 0 });
            }
        }
        out.sort_by(|a, b| (b.kind == NodeKind::Dir).cmp(&(a.kind == NodeKind::Dir)).then(a.name.cmp(&b.name)));
        Ok(out)
    }

    /// Clone a regular file to a new path on the same volume. No payload or
    /// extent-map traversal; encryption bound to another inode is not cloned.
    pub fn reflink(&mut self, c: &Cred, from: &str, to: &str) -> Result<()> {
        if self.sharing.is_none() { return Err(FsError::Unsupported); }
        self.edit(|fs| {
            let src = fs.resolve(c, from)?;
            let src = fs.inode_header(src)?;
            if src.kind == NodeKind::Dir { return Err(FsError::IsDir); }
            if src.kind != NodeKind::File || src.flags & F_ENCRYPTED != 0 { return Err(FsError::Unsupported); }
            let ino = fs.create(c, to, NodeKind::File, c.uid, None)?;
            let mut dst = fs.inode_header(ino)?;
            if fs.wants_encryption(&dst) || (src.flags & F_COMPRESSED != 0 && dst.sphere == Sphere::Private) {
                return Err(FsError::Unsupported);
            }
            dst.map = src.map;
            dst.size = src.size;
            dst.flags = src.flags;
            dst.logical_size = src.logical_size;
            fs.put_inode(ino, &dst)
        })
    }

    pub(super) fn check_shared(&mut self) -> Result<CheckReport> {
        self.validate_shared()?;
        let c = self.state().catalog.clone();
        let mut r = CheckReport { blocks_used: self.sb.total - u64::from(self.sb.free_blocks), ..CheckReport::default() };
        for (id, root) in core::iter::once((0, c.live)).chain(c.snaps.iter().filter(|s| s.id != 0 && !s.retired).map(|s| (s.id, s.root))) {
            let mut seen = BTreeSet::new();
            let mut stack = vec![(ROOT, ROOT, NodeKind::Dir)];
            while let Some((ino, parent, kind)) = stack.pop() {
                if !seen.insert(ino) { r.errors.push(format!("view {id}: inode {ino} linked twice")); continue; }
                let n = self.view_inode(root, ino)?;
                if n.parent != parent || n.kind != kind { r.errors.push(format!("view {id}: invalid link to inode {ino}")); }
                if n.kind == NodeKind::Dir {
                    if id == 0 { r.dirs += 1; }
                    let mut names = BTreeSet::new();
                    for e in self.view_dir(&n)? {
                        if !valid_name(&e.name) || !names.insert(e.name) {
                            r.errors.push(format!("view {id}: bad name in directory {ino}"));
                        }
                        stack.push((e.ino, ino, e.kind));
                    }
                } else {
                    if id == 0 { r.files += 1; }
                    if n.flags & F_COMPRESSED != 0 && self.read_plain(ino, &n).is_err() {
                        r.errors.push(format!("view {id}: inode {ino} has invalid compressed contents"));
                    }
                }
            }
            let top = self.read_index(root, Kind::Root)?;
            for (i, p) in top.into_iter().enumerate().filter(|&(_, p)| p != 0) {
                let branch = self.read_index(p, Kind::Branch)?;
                for (j, p) in branch.into_iter().enumerate().filter(|&(_, p)| p != 0) {
                    let page = i * FANOUT + j;
                    let b = self.read_object(Object::page(p, Kind::Inodes))?;
                    for (k, _) in b.chunks_exact(INODE_SIZE).enumerate().filter(|(_, n)| n[0] != 0) {
                        let ino = (page * INODES_PER_BLOCK + k) as u32;
                        if !seen.contains(&ino) { r.errors.push(format!("view {id}: inode {ino} not linked")); }
                    }
                }
            }
        }
        Ok(r)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    extern crate std;
    const ADMIN: Cred = Cred::KERNEL;
    const ALICE: Cred = Cred { uid: 1000, admin: false };
    const BOB: Cred = Cred { uid: 1001, admin: false };

    #[derive(Clone)]
    struct Disk {
        size: u64,
        blocks: BTreeMap<u64, Vec<u8>>,
        reads: Vec<u64>,
        writes: Vec<u64>,
        budget: usize,
    }
    impl Disk {
        fn new(size: u64) -> Self {
            Self { size, blocks: BTreeMap::new(), reads: Vec::new(), writes: Vec::new(), budget: usize::MAX }
        }
    }
    impl BlockDevice for Disk {
        fn block_count(&self) -> u64 { self.size }
        fn read_block(&mut self, p: u64, b: &mut [u8]) -> Result<()> {
            if p >= self.size { return Err(FsError::Io); }
            self.reads.push(p);
            if let Some(data) = self.blocks.get(&p) { b.copy_from_slice(data); } else { b.fill(0); }
            Ok(())
        }
        fn write_block(&mut self, p: u64, b: &[u8]) -> Result<()> {
            if p >= self.size { return Err(FsError::Io); }
            if self.budget == 0 { return Ok(()); }
            self.budget -= 1;
            self.writes.push(p);
            self.blocks.insert(p, b.to_vec());
            Ok(())
        }
    }

    fn setup(size: u64, codec: Compression) -> AuraFs<Disk> {
        let mut fs = AuraFs::format_shared(Disk::new(size), "shared", 5, 19, codec).unwrap();
        fs.provision_dir("/public", 0, Sphere::Public).unwrap();
        fs.provision_dir("/alice", ALICE.uid, Sphere::Private).unwrap();
        fs
    }

    fn clean(fs: &mut AuraFs<Disk>) {
        let r = fs.check().unwrap();
        assert!(r.errors.is_empty(), "{:?}", r.errors);
        assert_eq!(r.blocks_used + fs.usage().free_blocks, fs.usage().blocks);
        assert_eq!(fs.usage().free_blocks, u64::from(fs.count_free_blocks()));
        assert_eq!(fs.usage().free_inodes, fs.count_free_inodes());
    }

    /// How snapshots, reflinks, quotas and access lists meet on a v4 volume (roadmap §8.1). Documented in
    /// AURAFS.md, "Feature interplay"; this test keeps the documentation honest.
    #[test]
    fn snapshots_reflinks_quotas_and_acls_together() {
        let mut fs = setup(4096, Compression::None);
        let data = vec![0x33; 40 * BLOCK];
        fs.write_file(&ALICE, "/public/big", &data, false).unwrap();
        assert_eq!(fs.quota(ALICE.uid), (40, None));
        // Access lists, extended attributes and quotas are v3 features: a v4 volume refuses them cleanly.
        assert_eq!(fs.set_acl(&ALICE, "/public/big", BOB.uid, ACL_READ | ACL_WRITE), Err(FsError::Unsupported));
        assert_eq!(fs.xattr_set(&ALICE, "/public/big", "user.tag", Some(b"x")), Err(FsError::Unsupported));
        assert_eq!(fs.set_quota(&ADMIN, ALICE.uid, 50), Err(FsError::Unsupported));
        assert_eq!(fs.write_file(&BOB, "/public/big", b"bob", true), Err(FsError::Denied), "no access list, so no write for bob");
        // A reflink shares the blocks but each file is charged in full to its owner.
        let free = fs.usage().free_blocks;
        fs.reflink(&ALICE, "/public/big", "/public/clone").unwrap();
        assert_eq!(fs.quota(ALICE.uid).0, 80);
        assert!(free - fs.usage().free_blocks < 10, "the clone takes metadata, not 40 more data blocks");
        // A snapshot keeps removed data on the disk; it is charged to nobody once the file is gone.
        fs.write_file(&ALICE, "/public/more", &vec![1; 20 * BLOCK], false).unwrap();
        let id = fs.snapshot_create(&ADMIN).unwrap();
        let free = fs.usage().free_blocks;
        fs.remove(&ALICE, "/public/big").unwrap();
        fs.remove(&ALICE, "/public/clone").unwrap();
        assert_eq!(fs.quota(ALICE.uid).0, 20);
        assert!(fs.usage().free_blocks <= free + 4, "the snapshot still holds the blocks");
        assert_eq!(fs.snapshot_read_file(&ADMIN, id, "/public/big").unwrap(), data);
        // Restoring brings back the files, their owner and what they are charged.
        let mut fs = AuraFs::mount(fs.into_device(), 9).unwrap();
        fs.snapshot_restore_offline(&ADMIN, id).unwrap();
        assert_eq!(fs.read_file(&ALICE, "/public/big").unwrap(), data);
        assert_eq!(fs.quota(ALICE.uid).0, 100);
        clean(&mut fs);
    }

    #[test]
    fn snapshot_lifecycle_reflink_and_inode_reuse() {
        let mut fs = setup(4096, Compression::Zstd);
        let old = vec![0x5a; 70 * BLOCK + 17];
        fs.write_file(&ALICE, "/public/src", &old, false).unwrap();
        let id = fs.snapshot_create(&ADMIN).unwrap();
        fs.reflink(&ALICE, "/public/src", "/public/clone").unwrap();
        let src = fs.resolve(&ALICE, "/public/src").unwrap();
        let dst = fs.resolve(&ALICE, "/public/clone").unwrap();
        assert_ne!(src, dst);
        assert_eq!(fs.inode_header(src).unwrap().map, fs.inode_header(dst).unwrap().map);
        fs.rename(&ALICE, "/public/clone", "/public/renamed").unwrap();
        fs.write_file(&ALICE, "/public/renamed", b"independent", false).unwrap();
        fs.remove(&ALICE, "/public/src").unwrap();
        fs.write_file(&ALICE, "/public/reused", b"reused", false).unwrap();
        assert_eq!(fs.resolve(&ALICE, "/public/reused"), Ok(src));
        let mut fs = AuraFs::mount(fs.into_device(), 6).unwrap();
        assert_eq!(fs.snapshot_read_file(&ADMIN, id, "/public/src").unwrap(), old);
        assert_eq!(fs.snapshot_list(&ADMIN, id, "/public").unwrap().len(), 1);
        assert_eq!(fs.read_file(&ALICE, "/public/renamed").unwrap(), b"independent");
        clean(&mut fs);
        fs.snapshot_delete(&ADMIN, id).unwrap();
        assert!(fs.snapshots(&ADMIN).unwrap().is_empty());
        assert_eq!(fs.snapshot_read_file(&ADMIN, id, "/public/src"), Err(FsError::NotFound));
        let before = fs.usage().free_blocks;
        // Persist a partial DFS and reuse available blocks while collection is suspended.
        assert_eq!(fs.snapshot_collect(&ADMIN, 5), Ok(5));
        let mut fs = AuraFs::mount(fs.into_device(), 7).unwrap();
        fs.write_file(&ALICE, "/public/reused", b"newer", true).unwrap();
        clean(&mut fs);
        assert!(fs.snapshot_collect(&ADMIN, 100).unwrap() > 0);
        assert_eq!(fs.snapshot_collect(&ADMIN, 100), Ok(0));
        assert!(before < fs.usage().free_blocks);
        clean(&mut fs);
    }

    #[test]
    fn permissions_legacy_and_encrypted_snapshot() {
        let mut fs = setup(1024, Compression::None);
        let key = [42; 32];
        fs.unlock(ALICE.uid, key);
        fs.write_file(&ALICE, "/alice/keyed", b"private", false).unwrap();
        fs.write_file(&ALICE, "/public/open", b"public", false).unwrap();
        assert_eq!(fs.snapshot_create(&ALICE), Err(FsError::Denied));
        let id = fs.snapshot_create(&ADMIN).unwrap();
        assert!(matches!(fs.snapshot_list(&BOB, id, "/"), Err(FsError::Denied)));
        assert_eq!(fs.reflink(&BOB, "/alice/keyed", "/public/leak"), Err(FsError::Denied));
        assert_eq!(fs.reflink(&ALICE, "/alice/keyed", "/public/leak"), Err(FsError::Unsupported));
        assert_eq!(fs.reflink(&ALICE, "/public/open", "/alice/new"), Err(FsError::Unsupported));
        assert!(!fs.exists(&ALICE, "/alice/new"));
        fs.remove(&ALICE, "/alice/keyed").unwrap();
        let mut fs = AuraFs::mount(fs.into_device(), 9).unwrap();
        assert_eq!(fs.snapshot_read_file(&ADMIN, id, "/alice/keyed"), Err(FsError::Locked));
        fs.unlock(ALICE.uid, key);
        assert_eq!(fs.snapshot_read_file(&ADMIN, id, "/alice/keyed").unwrap(), b"private");
        clean(&mut fs);
        let mut legacy = AuraFs::format(Disk::new(1024), "legacy", 5, 20).unwrap();
        assert_eq!(legacy.snapshot_create(&ADMIN), Err(FsError::Unsupported));
        assert_eq!(legacy.reflink(&ADMIN, "/a", "/b"), Err(FsError::Unsupported));
    }

    #[test]
    fn restore_preserves_current_data_and_rejects_unsafe_states() {
        let mut fs = setup(1024, Compression::Lz4);
        fs.write_file(&ADMIN, "/public/version", b"old", false).unwrap();
        let original = fs.snapshot_create(&ADMIN).unwrap();
        fs.write_file(&ADMIN, "/public/version", b"new", false).unwrap();
        fs.write_file(&ADMIN, "/public/added", b"added", false).unwrap();
        assert_eq!(fs.snapshot_restore_offline(&ALICE, original), Err(FsError::Denied));
        assert_eq!(fs.snapshot_restore_offline(&ADMIN, 0), Err(FsError::NotFound));
        fs.unlock(ALICE.uid, [2; 32]);
        assert_eq!(fs.snapshot_restore_offline(&ADMIN, original), Err(FsError::Denied));
        let mut fs = AuraFs::mount(fs.into_device(), 8).unwrap();
        let preserved = fs.snapshot_restore_offline(&ADMIN, original).unwrap();
        clean(&mut fs);
        let mut fs = AuraFs::mount(fs.into_device(), 9).unwrap();
        assert_eq!(fs.read_file(&ADMIN, "/public/version").unwrap(), b"old");
        assert!(!fs.exists(&ADMIN, "/public/added"));
        assert_eq!(fs.snapshot_read_file(&ADMIN, preserved, "/public/added").unwrap(), b"added");
        assert_eq!(fs.snapshot_read_file(&ADMIN, original, "/public/version").unwrap(), b"old");
        fs.snapshot_delete(&ADMIN, original).unwrap();
        fs.snapshot_collect(&ADMIN, 100).unwrap();
        clean(&mut fs);
        while fs.snapshot_create(&ADMIN).is_ok() {}
        let before = fs.snapshots(&ADMIN).unwrap();
        assert_eq!(fs.snapshot_restore_offline(&ADMIN, preserved), Err(FsError::NoSpace));
        assert_eq!(fs.snapshots(&ADMIN).unwrap(), before);
        clean(&mut fs);
    }

    #[test]
    fn clone_does_not_read_source_map_or_any_fragment() {
        let mut fs = setup(32_768, Compression::None);
        fs.edit(|fs| {
            let mut a = Vec::new();
            let mut b = Vec::new();
            let mut touched = BTreeSet::new();
            for _ in 0..97 {
                let p = fs.alloc_blocks(2)?[0].start;
                assert!(touched.insert(p) && touched.insert(p + 1));
                fs.stage(u64::from(p), vec![0x11; BLOCK]);
                fs.stage(u64::from(p + 1), vec![0x22; BLOCK]);
                a.push(Extent { start: p, len: 1 });
                b.push(Extent { start: p + 1, len: 1 });
            }
            for (path, extents) in [("/public/fragmented", a), ("/public/interleave", b)] {
                let ino = fs.create(&ADMIN, path, NodeKind::File, 0, None)?;
                let mut n = fs.inode_header(ino)?;
                n.map = fs.stage_extent_map(&extents)?;
                n.size = (extents.len() * BLOCK) as u64;
                fs.put_inode(ino, &n)?;
            }
            Ok(())
        }).unwrap();
        let ino = fs.resolve(&ADMIN, "/public/fragmented").unwrap();
        let n = fs.inode(ino).unwrap();
        assert_eq!(n.extents.len(), 97);
        let mut forbidden: BTreeSet<_> = n.extents.iter().map(|e| u64::from(e.start)).collect();
        forbidden.insert(u64::from(n.map));
        let data_start = u64::from(fs.sb.data_start);
        fs.device().reads.clear();
        fs.device().writes.clear();
        let journal_blocks = fs.stats.blocks;
        let id = fs.snapshot_create(&ADMIN).unwrap();
        assert_eq!(fs.stats.blocks - journal_blocks, 3);
        assert!(fs.device().reads.len() <= 2);
        let d = fs.device();
        assert!(d.reads.iter().chain(&d.writes).all(|&p| p < data_start));
        fs.device().reads.clear();
        fs.device().writes.clear();
        fs.reflink(&ADMIN, "/public/fragmented", "/public/clone").unwrap();
        let d = fs.device();
        assert!(d.reads.iter().chain(&d.writes).all(|p| !forbidden.contains(p)));
        assert!(fs.device().writes.iter().filter(|&&p| p >= data_start).count() <= 6);
        assert_eq!(fs.snapshot_read_file(&ADMIN, id, "/public/fragmented").unwrap(), vec![0x11; 97 * BLOCK]);
        assert_eq!(fs.read_file(&ADMIN, "/public/clone").unwrap(), vec![0x11; 97 * BLOCK]);
        clean(&mut fs);
    }

    #[test]
    fn snapshot_survives_writes_to_multiple_inode_index_branches() {
        let mut fs = setup(32_768, Compression::None);
        let far = (FANOUT * INODES_PER_BLOCK + 3) as u32;
        fs.edit(|fs| {
            let parent = fs.resolve(&ADMIN, "/public")?;
            let mut file = Inode::blank(NodeKind::File, Sphere::Public, 0, parent, fs.clock);
            fs.write_data(far, &mut file, b"original")?;
            let mut entries = fs.read_dir(parent)?;
            entries.push(DirEntry { ino: far, kind: NodeKind::File, name: "far".into() });
            fs.write_dir(parent, &entries)
        }).unwrap();
        let id = fs.snapshot_create(&ADMIN).unwrap();
        fs.reflink(&ADMIN, "/public/far", "/public/near").unwrap();
        fs.write_file(&ADMIN, "/public/far", b"updated", false).unwrap();
        let mut fs = AuraFs::mount(fs.into_device(), 10).unwrap();
        assert_eq!(fs.read_file(&ADMIN, "/public/far").unwrap(), b"updated");
        assert_eq!(fs.read_file(&ADMIN, "/public/near").unwrap(), b"original");
        assert_eq!(fs.snapshot_read_file(&ADMIN, id, "/public/far").unwrap(), b"original");
        clean(&mut fs);
    }

    #[test]
    fn reflink_atomic_across_failed_flush_barriers() {
        struct Buffered {
            stable: Disk,
            pending: BTreeMap<u64, Vec<u8>>,
            remaining: usize,
        }
        impl BlockDevice for Buffered {
            fn block_count(&self) -> u64 { self.stable.size }
            fn read_block(&mut self, p: u64, b: &mut [u8]) -> Result<()> {
                if let Some(data) = self.pending.get(&p) { b.copy_from_slice(data); Ok(()) }
                else { self.stable.read_block(p, b) }
            }
            fn write_block(&mut self, p: u64, b: &[u8]) -> Result<()> {
                self.pending.insert(p, b.to_vec());
                Ok(())
            }
            fn flush(&mut self) -> Result<()> {
                if self.remaining == 0 { return Err(FsError::Io); }
                self.remaining -= 1;
                for (p, b) in core::mem::take(&mut self.pending) { self.stable.write_block(p, &b)?; }
                Ok(())
            }
        }
        let mut fs = setup(1024, Compression::None);
        let data = vec![3; BLOCK * 4];
        fs.write_file(&ADMIN, "/public/base", &data, false).unwrap();
        let id = fs.snapshot_create(&ADMIN).unwrap();
        let base = fs.into_device();
        for passed in 0..=4 {
            let mut fs = AuraFs::mount(Buffered { stable: base.clone(), pending: BTreeMap::new(), remaining: usize::MAX }, 10).unwrap();
            fs.device().remaining = passed;
            let op = fs.reflink(&ADMIN, "/public/base", "/public/clone");
            if passed < 4 {
                assert_eq!(op, Err(FsError::Io));
                assert_eq!(fs.snapshot_create(&ADMIN), Err(FsError::Io));
            } else { assert_eq!(op, Ok(())); }
            let mut fs = AuraFs::mount(fs.into_device().stable, 11).unwrap();
            clean(&mut fs);
            assert_eq!(fs.exists(&ADMIN, "/public/clone"), passed >= 2);
            if passed >= 2 { assert_eq!(fs.read_file(&ADMIN, "/public/clone").unwrap(), data); }
            assert_eq!(fs.snapshot_read_file(&ADMIN, id, "/public/base").unwrap(), data);
        }
    }

    #[test]
    fn crash_cuts_snapshot_clone_and_gc_transactions() {
        fn cut(base: &Disk, action: impl Fn(&mut AuraFs<Disk>), mut check: impl FnMut(&mut AuraFs<Disk>)) {
            let mut probe = AuraFs::mount(base.clone(), 10).unwrap();
            probe.device().writes.clear();
            action(&mut probe);
            let writes = probe.device().writes.len();
            for i in 0..=writes {
                let mut f = AuraFs::mount(base.clone(), 10).unwrap();
                f.device().budget = i;
                action(&mut f);
                let mut d = f.into_device();
                d.budget = usize::MAX;
                let mut f = AuraFs::mount(d, 11).unwrap_or_else(|e| panic!("cut {i}/{writes}: {e:?}"));
                clean(&mut f);
                check(&mut f);
            }
        }
        let mut fs = setup(512, Compression::None);
        fs.write_file(&ADMIN, "/public/src", &[2; BLOCK * 2], false).unwrap();
        let base = fs.into_device();
        let mut results = BTreeSet::new();
        cut(&base, |f| { f.snapshot_create(&ADMIN).unwrap(); }, |f| {
            results.insert(f.snapshots(&ADMIN).unwrap().len());
        });
        assert_eq!(results, BTreeSet::from([0, 1]));
        let mut fs = AuraFs::mount(base, 9).unwrap();
        let id = fs.snapshot_create(&ADMIN).unwrap();
        let base = fs.into_device();
        let mut results = BTreeSet::new();
        cut(&base, |f| f.reflink(&ADMIN, "/public/src", "/public/clone").unwrap(), |f| {
            assert_eq!(f.snapshot_read_file(&ADMIN, id, "/public/src").unwrap(), vec![2; BLOCK * 2]);
            let has_clone = f.exists(&ADMIN, "/public/clone");
            results.insert(has_clone);
            if has_clone { assert_eq!(f.read_file(&ADMIN, "/public/clone").unwrap(), vec![2; BLOCK * 2]); }
        });
        assert_eq!(results, BTreeSet::from([false, true]));
        let mut fs = AuraFs::mount(base.clone(), 12).unwrap();
        fs.write_file(&ADMIN, "/public/src", b"after", false).unwrap();
        let mut outcomes = BTreeSet::new();
        cut(&fs.into_device(), |f| { assert_eq!(f.snapshot_restore_offline(&ADMIN, id), Ok(id + 1)); }, |f| {
            let restored = f.read_file(&ADMIN, "/public/src").unwrap() != b"after";
            outcomes.insert(restored);
            if restored {
                assert_eq!(f.read_file(&ADMIN, "/public/src").unwrap(), vec![2; BLOCK * 2]);
                assert_eq!(f.snapshot_read_file(&ADMIN, id + 1, "/public/src").unwrap(), b"after");
            } else {
                assert_eq!(f.snapshots(&ADMIN).unwrap(), vec![id]);
            }
        });
        assert_eq!(outcomes, BTreeSet::from([false, true]));
        let mut fs = AuraFs::mount(base, 12).unwrap();
        fs.remove(&ADMIN, "/public/src").unwrap();
        fs.snapshot_delete(&ADMIN, id).unwrap();
        fs.snapshot_collect(&ADMIN, 5).unwrap();
        cut(&fs.into_device(), |f| { f.snapshot_collect(&ADMIN, 1).unwrap(); }, |f| {
            assert_eq!(f.snapshots(&ADMIN).unwrap(), Vec::<u64>::new());
            f.snapshot_collect(&ADMIN, 100).unwrap();
            clean(f);
        });
    }

    #[test]
    fn rejects_checksumming_refcount_damage_and_recovers_superblock() {
        let mut fs = setup(1024, Compression::None);
        let id = fs.snapshot_create(&ADMIN).unwrap();
        let live = fs.state().catalog.live;
        let lba = fs.state().geometry.leaf(live / REF_FANOUT);
        let mut good = fs.into_device();
        good.blocks.get_mut(&0).unwrap()[..512].fill(0x92);
        let mut fs = AuraFs::mount(good, 7).unwrap();
        assert_eq!(fs.snapshots(&ADMIN).unwrap(), vec![id]);
        clean(&mut fs);
        let mut bad = fs.into_device();
        let page = bad.blocks.get_mut(&u64::from(lba)).unwrap();
        wr32(page, 12 + (live % REF_FANOUT) as usize * 12, 1); // correct CRC, wrong reference count
        seal(page, CRC_AT);
        assert!(matches!(AuraFs::mount(bad, 8), Err(FsError::Corrupt)));
    }
}
