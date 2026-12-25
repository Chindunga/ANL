//! An interpreter for AML, the bytecode in the firmware's DSDT and SSDTs (ACPI 6.5, chapters 19 and 20).
//!
//! The firmware is not trusted to be correct, so every way to run on is bounded and every fault is an [`Error`]:
//! - **Work and memory.** Each operation, and all it allocates, takes from a budget ([`Aml::refill`]): about one unit
//!   for four bytes. A loop that never ends, and memory that grows without end, both run out of it.
//! - **Nesting.** Terms, blocks and method calls nest at most [`DEPTH`] deep.
//! - **Size.** No string, buffer or package is larger than [`SIZE_MAX`].
//! - **Hardware.** All of it goes through [`Hardware`], which may refuse; the evaluation then ends with
//!   [`Error::Hardware`] instead of working with made-up values.
//!
//! A mistake inside a `Device`, `Scope` or other block of a table loses the rest of that block, not the table.
//!
//! Left out: `Load` and `LoadTable` (they report failure). Whoever loads the tables runs `_INI`, `_REG` and event
//! methods, and looks at what `Notify` told ([`Aml::notified`]).
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::cell::RefCell;

/// Deepest nesting of terms, blocks and calls.
pub const DEPTH: u32 = 160;
/// Largest string or buffer in bytes, and package in elements.
pub const SIZE_MAX: usize = 1 << 16;
/// Most named objects.
const NODES_MAX: usize = 1 << 16;
/// Most `Notify` calls remembered until someone looks at them.
const NOTIFIED_MAX: usize = 32;
/// Most nesting of packages in packages.
const PKG_DEPTH: u32 = 16;

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Error {
    /// The hardware was refused.
    Hardware,
    /// The work budget ran out.
    Budget,
    /// Nested too deep.
    Depth,
    /// An object over [`SIZE_MAX`], or too many of them.
    Size,
    /// The code ends inside a term.
    End,
    /// An opcode that is unknown, or not allowed where it stands (0x5Bxx: extended).
    Op(u16),
    /// No such object.
    Name(String),
    /// An operand of the wrong kind.
    Type,
    /// An index or field outside its object.
    Range,
    DivideByZero,
}
type R<T> = Result<T, Error>;

/// What operation regions reach. `space` is the ACPI address space (0 memory, 1 I/O, 2 PCI configuration, 3 embedded
/// controller, ...), `bits` 8, 16, 32 or 64.
pub trait Hardware {
    fn read(&mut self, space: u8, address: u64, bits: u32) -> Option<u64>;
    fn write(&mut self, space: u8, address: u64, bits: u32, value: u64) -> Option<()>;
}

pub type Seg = [u8; 4];
/// A named object: its place in the namespace.
pub type Id = u32;
pub const ROOT: Id = 0;

type Bytes = Rc<RefCell<Vec<u8>>>;

/// The elements of a package. Dropped without recursion, however deep packages hold packages.
#[derive(Debug, Default)]
pub struct Pack(RefCell<Vec<Value>>);
impl Drop for Pack {
    fn drop(&mut self) {
        let mut todo = self.0.take();
        while let Some(v) = todo.pop() {
            if let Value::Pkg(mut p) | Value::Ref(Ref::Item(mut p, _)) = v { if let Some(p) = Rc::get_mut(&mut p) { todo.append(p.0.get_mut()); } }
        }
    }
}

#[derive(Clone, Debug)]
pub enum Value {
    None,
    Int(u64),
    Str(Bytes),
    Buf(Bytes),
    Pkg(Rc<Pack>),
    Ref(Ref),
    /// A name in a package, looked up when it is used (it may be defined later): the scope it stands in, and the name.
    Path(Rc<(Id, Name)>),
}

#[derive(Clone, Debug)]
pub enum Ref {
    Node(Id),
    /// A local (0 to 7) or argument (8 to 14) of a running method, by its place in the call stack.
    Slot(usize, usize),
    Item(Rc<Pack>, usize),
    Byte(Bytes, usize),
}

impl Value {
    fn bytes(v: Vec<u8>) -> Bytes { Rc::new(RefCell::new(v)) }
    pub fn str(s: &str) -> Value { Value::Str(Self::bytes(s.as_bytes().to_vec())) }
    pub fn as_int(&self) -> Option<u64> { if let Value::Int(n) = self { Some(*n) } else { None } }
    pub fn as_str(&self) -> Option<String> { if let Value::Str(s) = self { Some(String::from_utf8_lossy(&s.borrow()).into_owned()) } else { None } }
    pub fn as_bytes(&self) -> Option<Vec<u8>> { if let Value::Buf(b) = self { Some(b.borrow().clone()) } else { None } }
    /// The elements of a package.
    pub fn items(&self) -> Option<Vec<Value>> { if let Value::Pkg(p) = self { Some(p.0.borrow().clone()) } else { None } }
}

/// A name as written: from the root or not, how many levels up, and its segments.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Name { root: bool, up: usize, segs: Vec<Seg> }

impl Name {
    /// `\_SB.PCI0`, `^BAT0`, `_HID`: segments of up to four letters.
    pub fn new(s: &str) -> Name {
        let mut n = Name { root: s.starts_with('\\'), ..Name::default() };
        let s = s.trim_start_matches('\\');
        n.up = s.bytes().take_while(|&b| b == b'^').count();
        for part in s[n.up..].split('.').filter(|p| !p.is_empty()) {
            let mut seg = *b"____";
            for (d, b) in seg.iter_mut().zip(part.bytes()) { *d = b; }
            n.segs.push(seg);
        }
        n
    }
    fn text(&self) -> String {
        let mut s = String::from(if self.root { "\\" } else { "" });
        for _ in 0..self.up { s.push('^'); }
        for (i, seg) in self.segs.iter().take(8).enumerate() { if i > 0 { s.push('.'); } s.push_str(&String::from_utf8_lossy(seg)); }
        s
    }
}

/// A stretch of a table.
#[derive(Clone)]
struct Code { data: Rc<[u8]>, at: usize, end: usize }

impl Code {
    fn more(&self) -> bool { self.at < self.end }
    fn peek(&self) -> Option<u8> { if self.more() { Some(self.data[self.at]) } else { None } }
    fn take(&mut self, n: usize) -> R<&[u8]> {
        if n > self.end - self.at { return Err(Error::End); }
        self.at += n;
        Ok(&self.data[self.at - n..self.at])
    }
    fn num(&mut self, n: usize) -> R<u64> { Ok(self.take(n)?.iter().rev().fold(0, |a, &b| a << 8 | b as u64)) }
    fn u8(&mut self) -> R<u8> { Ok(self.num(1)? as u8) }
    /// A `PkgLength` as a number (it is a count of bits in field lists).
    fn length(&mut self) -> R<usize> {
        let lead = self.u8()? as usize;
        let more = lead >> 6;
        if more == 0 { return Ok(lead & 0x3F); }
        Ok(self.num(more)? as usize * 16 + (lead & 0xF))
    }
    /// A `PkgLength` and the stretch it covers. `self` moves past that stretch.
    fn block(&mut self) -> R<Code> {
        let start = self.at;
        let n = self.length()?;
        let end = start + n;
        if end < self.at || end > self.end { return Err(Error::End); }
        let inner = Code { data: self.data.clone(), at: self.at, end };
        self.at = end;
        Ok(inner)
    }
    /// The next opcode, extended ones as 0x5Bxx, without taking it.
    fn op(&self) -> R<u16> {
        match self.peek().ok_or(Error::End)? {
            0x5B if self.at + 1 < self.end => Ok(0x5B00 | self.data[self.at + 1] as u16),
            b => Ok(b as u16),
        }
    }
    fn skip_op(&mut self) { self.at += if self.data[self.at] == 0x5B { 2 } else { 1 }; }
    fn name_next(&self) -> bool { matches!(self.peek(), Some(b'\\' | b'^' | 0x2E | 0x2F | b'A'..=b'Z' | b'_')) }
    fn seg(&mut self) -> R<Seg> {
        let s: Seg = self.take(4)?.try_into().map_err(|_| Error::End)?;
        if matches!(s[0], b'A'..=b'Z' | b'_') && s[1..].iter().all(|b| matches!(b, b'A'..=b'Z' | b'_' | b'0'..=b'9')) { Ok(s) } else { Err(Error::Op(s[0] as u16)) }
    }
    fn name(&mut self) -> R<Name> {
        let mut n = Name::default();
        if self.peek() == Some(b'\\') { n.root = true; self.at += 1; }
        while !n.root && self.peek() == Some(b'^') { n.up += 1; self.at += 1; }
        let count = match self.peek().ok_or(Error::End)? {
            0 => { self.at += 1; 0 }
            0x2E => { self.at += 1; 2 }
            0x2F => { self.at += 1; self.u8()? as usize }
            _ => 1,
        };
        for _ in 0..count { let s = self.seg()?; n.segs.push(s); }
        Ok(n)
    }
}

/// Where the bits of a field are.
#[derive(Clone, Copy, Debug)]
enum Unit { Region(Id), Index(Id, Id), Bank(Id, Id, u64) }
#[derive(Clone, Copy, Debug)]
struct Field { unit: Unit, flags: u8, bit: u64, len: u64 }

#[derive(Clone)]
enum Obj {
    Scope,
    Device,
    Power,
    Cpu,
    Zone,
    Alias(Id),
    Value(Value),
    Method(Code, u8),
    /// `\_OSI`.
    Osi,
    Mutex,
    /// Signals not yet waited for.
    Event(u64),
    Region { space: u8, base: u64, len: u64 },
    Field(Field),
    /// Bits of a buffer: an integer when they fit in one, always a buffer with `whole` (made by `CreateField`).
    BufField { buf: Bytes, bit: usize, len: usize, whole: bool },
}

/// What a named object is, for finding devices.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind { Scope, Device, Zone, Other }

struct Node { seg: Seg, parent: Id, children: BTreeMap<Seg, Id>, obj: Obj }

#[derive(Default)]
struct Frame { slots: [Option<Value>; 15] }

enum Flow { Next, Break, Continue, Return(Value) }
enum Target {
    None,
    Slot(usize),
    Node(Id),
    Ref(Ref),
    /// A value on its own, for `SizeOf (DerefOf (...))`. Nothing can be stored in it.
    Value(Value),
}

pub struct Aml<H> {
    nodes: Vec<Node>,
    frames: Vec<Frame>,
    hw: H,
    /// All ones: 32 or 64 bits, by the DSDT's revision.
    ones: u64,
    left: u64,
    clock: u64,
    depth: u32,
    /// Hardware accesses refused so far.
    pub refused: u64,
    /// What `Notify` told: about which object, and what. At most [`NOTIFIED_MAX`], oldest first.
    pub notified: Vec<(Id, u64)>,
    /// What went wrong while loading, the first few.
    pub notes: Vec<String>,
}

/// The systems `_OSI` answers yes for, as other systems do: firmware asks for Windows versions and may turn devices off when none is there.
const OSI: [&str; 24] = ["Windows 2000", "Windows 2001", "Windows 2001 SP1", "Windows 2001 SP2", "Windows 2001.1", "Windows 2001.1 SP1", "Windows 2006",
    "Windows 2006 SP1", "Windows 2006 SP2", "Windows 2006.1", "Windows 2009", "Windows 2012", "Windows 2013", "Windows 2015", "Windows 2016", "Windows 2017",
    "Windows 2017.2", "Windows 2018", "Windows 2018.2", "Windows 2019", "Windows 2020", "Windows 2021", "Windows 2022", "Extended Address Space Descriptor"];

impl<H: Hardware> Aml<H> {
    pub fn new(hw: H) -> Aml<H> {
        let root = Node { seg: *b"\\___", parent: ROOT, children: BTreeMap::new(), obj: Obj::Scope };
        let mut a = Aml { nodes: vec![root], frames: Vec::new(), hw, ones: u64::MAX, left: 1000, clock: 0, depth: 0, refused: 0, notified: Vec::new(), notes: Vec::new() };
        let first = [(b"_GPE", Obj::Scope), (b"_PR_", Obj::Scope), (b"_SB_", Obj::Device), (b"_SI_", Obj::Scope), (b"_TZ_", Obj::Scope), (b"_GL_", Obj::Mutex),
            (b"_OSI", Obj::Osi), (b"_REV", Obj::Value(Value::Int(2))), (b"_OS_", Obj::Value(Value::str("Microsoft Windows NT")))];
        for (seg, obj) in first { let _ = a.add(ROOT, *seg, obj); }
        a
    }

    /// Sets how much work the evaluations that follow may do together.
    pub fn refill(&mut self, budget: u64) { self.left = budget; }

    /// Runs a table's code, which creates its objects. An error means that the rest of the table was not read.
    pub fn load(&mut self, revision: u8, first: bool, code: &[u8]) -> R<()> {
        if first && revision < 2 { self.ones = u32::MAX as u64; }
        let mut c = Code { data: code.into(), at: 0, end: code.len() };
        self.frames.clear();
        self.depth = 0;
        match self.run(&mut c, ROOT) { Ok(_) => Ok(()), Err(e) => { self.note(c.at, &e); Err(e) } }
    }

    fn note(&mut self, at: usize, e: &Error) { if self.notes.len() < 8 { self.notes.push(format!("at {:#x}: {:?}", at, e)); } }

    /// The value of an object; a method is run. References in the answer are followed, and nothing in it is shared.
    pub fn eval(&mut self, id: Id, args: &[Value]) -> R<Value> {
        self.frames.clear();
        self.depth = 0;
        let v = match self.obj(id)? { Obj::Method(..) | Obj::Osi => self.call(id, args.to_vec())?, _ => self.value(id)? };
        let v = self.plain(v)?;
        let v = self.copy(&v, false, 0)?;
        if let Value::Pkg(p) = &v {
            // Names in a package stand for the values of what they name.
            let items = p.0.borrow().clone();
            for (i, item) in items.into_iter().enumerate() { if let Value::Path(_) = item { p.0.borrow_mut()[i] = self.plain(item).unwrap_or(Value::None); } }
        }
        Ok(v)
    }

    // ------------------------------------------------------------------ the namespace

    pub fn kind(&self, id: Id) -> Kind {
        match self.nodes.get(id as usize).map(|n| &n.obj) { Some(Obj::Scope) => Kind::Scope, Some(Obj::Device) => Kind::Device, Some(Obj::Zone) => Kind::Zone, _ => Kind::Other }
    }
    pub fn hardware(&mut self) -> &mut H { &mut self.hw }
    /// The objects that hold an operation region in address space `space`, each once.
    pub fn with_region(&self, space: u8) -> Vec<Id> {
        let mut v: Vec<Id> = self.nodes.iter().filter(|n| matches!(n.obj, Obj::Region { space: s, .. } if s == space)).map(|n| n.parent).collect();
        v.sort_unstable();
        v.dedup();
        v
    }
    pub fn children(&self, id: Id) -> Vec<Id> { self.nodes.get(id as usize).map_or(Vec::new(), |n| n.children.values().copied().collect()) }
    pub fn name(&self, id: Id) -> String { self.nodes.get(id as usize).map_or(String::new(), |n| String::from_utf8_lossy(&n.seg).into_owned()) }
    /// The object of that name directly under `id`.
    pub fn child(&self, id: Id, seg: &Seg) -> Option<Id> { self.nodes.get(id as usize)?.children.get(seg).copied() }

    fn node(&self, id: Id) -> R<&Node> { self.nodes.get(id as usize).ok_or(Error::Name(String::new())) }
    /// The object, past aliases. A method can make a circle of them; that is no object.
    fn real(&self, mut id: Id) -> Id {
        for _ in 0..8 { let Some(Node { obj: Obj::Alias(to), .. }) = self.nodes.get(id as usize) else { break }; id = *to; }
        id
    }
    fn obj(&self, id: Id) -> R<Obj> { Ok(self.node(self.real(id))?.obj.clone()) }

    fn add(&mut self, parent: Id, seg: Seg, obj: Obj) -> R<Id> {
        if let Some(id) = self.child(parent, &seg) {
            // In a method the new one counts (the method may have run before); in a table, the first.
            if !self.frames.is_empty() { self.nodes[id as usize].obj = obj; }
            return Ok(id);
        }
        if self.nodes.len() >= NODES_MAX { return Err(Error::Size); }
        self.spend(16)?;
        let id = self.nodes.len() as Id;
        self.nodes.push(Node { seg, parent, children: BTreeMap::new(), obj });
        self.nodes.get_mut(parent as usize).ok_or(Error::Name(String::new()))?.children.insert(seg, id);
        Ok(id)
    }

    /// Finds a name. One with a single segment and no prefix is also looked for in every scope above.
    pub fn find(&self, scope: Id, n: &Name) -> Option<Id> {
        let mut at = if n.root { ROOT } else { scope };
        for _ in 0..n.up { if at == ROOT { return None; } at = self.nodes.get(at as usize)?.parent; }
        if n.segs.len() == 1 && !n.root && n.up == 0 {
            loop {
                if let Some(id) = self.child(at, &n.segs[0]) { return Some(self.real(id)); }
                if at == ROOT { return None; }
                at = self.nodes.get(at as usize)?.parent;
            }
        }
        for s in &n.segs { at = self.real(self.child(at, s)?); }
        Some(at)
    }
    fn must(&self, scope: Id, n: &Name) -> R<Id> { self.find(scope, n).ok_or_else(|| Error::Name(n.text())) }

    /// Creates the object a declaration names.
    fn make(&mut self, scope: Id, n: &Name, obj: Obj) -> R<Id> {
        let Some((last, over)) = n.segs.split_last() else { return Err(Error::Name(n.text())) };
        // The scope of a declaration is not searched for further up.
        let parent = if over.is_empty() && !n.root && n.up == 0 { scope }
            else {
                let mut at = if n.root { ROOT } else { scope };
                for _ in 0..n.up { if at == ROOT { return Err(Error::Name(n.text())); } at = self.node(at)?.parent; }
                for s in over { at = self.real(self.child(at, s).ok_or_else(|| Error::Name(n.text()))?); }
                at
            };
        self.add(parent, *last, obj)
    }

    // ------------------------------------------------------------------ limits

    fn spend(&mut self, n: usize) -> R<()> {
        self.clock += n as u64;
        match self.left.checked_sub(n as u64) { Some(l) => { self.left = l; Ok(()) } None => { self.left = 0; Err(Error::Budget) } }
    }
    /// Takes the cost of an object of `n` bytes, and refuses one that is too large.
    fn size(&mut self, n: usize) -> R<()> { if n > SIZE_MAX { return Err(Error::Size); } self.spend(n / 4 + 1) }
    fn deeper<T>(&mut self, f: impl FnOnce(&mut Self) -> R<T>) -> R<T> {
        if self.depth >= DEPTH { return Err(Error::Depth); }
        self.depth += 1;
        let r = f(self);
        self.depth -= 1;
        r
    }

    // ------------------------------------------------------------------ values

    /// What an object holds. A device, scope and the like stand for themselves.
    fn value(&mut self, id: Id) -> R<Value> {
        let id = self.real(id);
        match self.obj(id)? {
            Obj::Value(v) => Ok(v),
            Obj::Field(f) => self.read_field(&f),
            Obj::BufField { buf, bit, len, whole } => {
                self.size(len / 8)?;
                let b = buf.borrow();
                if bit + len > b.len() * 8 { return Err(Error::Range); }
                let mut out = vec![0u8; len.div_ceil(8)];
                copy_bits(&mut out, 0, &b, bit, len);
                Ok(self.bits(out, len, whole))
            }
            _ => Ok(Value::Ref(Ref::Node(id))),
        }
    }
    /// A field's bits: an integer when they fit in one.
    fn bits(&self, b: Vec<u8>, len: usize, whole: bool) -> Value {
        if !whole && len <= self.width() * 8 { Value::Int(int_of(&b)) } else { Value::Buf(Value::bytes(b)) }
    }
    /// Bytes in an integer.
    fn width(&self) -> usize { if self.ones == u64::MAX { 8 } else { 4 } }

    fn deref(&mut self, r: &Ref) -> R<Value> {
        match r {
            Ref::Node(id) => self.value(*id),
            Ref::Slot(f, n) => Ok(self.frames.get(*f).and_then(|f| f.slots[*n].clone()).unwrap_or(Value::None)),
            Ref::Item(p, i) => p.0.borrow().get(*i).cloned().ok_or(Error::Range),
            Ref::Byte(b, i) => b.borrow().get(*i).map(|&b| Value::Int(b as u64)).ok_or(Error::Range),
        }
    }
    /// Follows references and names until there is a value, or an object that is none.
    fn plain(&mut self, mut v: Value) -> R<Value> {
        for _ in 0..16 {
            let next = match &v {
                Value::Ref(r) => { let r = r.clone(); self.deref(&r)? }
                Value::Path(p) => { let id = self.must(p.0, &p.1)?; self.value(id)? }
                _ => return Ok(v),
            };
            if let (Value::Ref(Ref::Node(a)), Value::Ref(Ref::Node(b))) = (&v, &next) { if a == b { return Ok(v); } }
            v = next;
        }
        Err(Error::Type)
    }
    fn int(&mut self, v: Value) -> R<u64> {
        Ok(match self.plain(v)? {
            Value::Int(n) => n,
            Value::Buf(b) => int_of(&b.borrow()) & self.ones,
            Value::Str(s) => number(&s.borrow(), 16, self.ones),
            _ => return Err(Error::Type),
        })
    }
    fn to_buf(&mut self, v: Value) -> R<Vec<u8>> {
        let b = match self.plain(v)? {
            Value::Int(n) => n.to_le_bytes()[..self.width()].to_vec(),
            Value::Buf(b) => { self.size(b.borrow().len())?; b.borrow().clone() }
            Value::Str(s) => { self.size(s.borrow().len())?; let mut b = s.borrow().clone(); b.push(0); b }
            _ => return Err(Error::Type),
        };
        Ok(b)
    }
    fn to_str(&mut self, v: Value) -> R<Vec<u8>> {
        Ok(match self.plain(v)? {
            Value::Int(n) => hex(n, self.width() * 2),
            Value::Buf(b) => { let n = b.borrow().len(); self.size(n * 5)?; join(&b.borrow(), b' ', |b| format!("0x{:02X}", b).into_bytes()) }
            Value::Str(s) => { self.size(s.borrow().len())?; s.borrow().clone() }
            _ => return Err(Error::Type),
        })
    }

    /// A copy that shares nothing. References to parts of packages and buffers stay only where `parts` says so (in
    /// locals and arguments), so that no package can come to hold itself.
    fn copy(&mut self, v: &Value, parts: bool, depth: u32) -> R<Value> {
        Ok(match v {
            Value::Str(s) => { self.size(s.borrow().len())?; Value::Str(Value::bytes(s.borrow().clone())) }
            Value::Buf(b) => { self.size(b.borrow().len())?; Value::Buf(Value::bytes(b.borrow().clone())) }
            Value::Pkg(p) => {
                if depth >= PKG_DEPTH { return Err(Error::Depth); }
                let items = p.0.borrow().clone();
                self.spend(items.len() * 8 + 2)?;
                let mut out = Vec::with_capacity(items.len());
                for i in &items { out.push(self.copy(i, false, depth + 1)?); }
                Value::Pkg(Rc::new(Pack(RefCell::new(out))))
            }
            Value::Ref(r @ (Ref::Item(..) | Ref::Byte(..) | Ref::Slot(..))) if !parts => {
                let v = self.deref(r)?;
                let v = self.plain(v)?;
                if matches!(v, Value::Ref(Ref::Slot(..))) { return Err(Error::Type); }
                return self.copy(&v, false, depth + 1);
            }
            _ => v.clone(),
        })
    }

    // ------------------------------------------------------------------ storing

    fn store(&mut self, t: Target, v: Value) -> R<()> {
        match t {
            Target::None => Ok(()),
            Target::Slot(n) => {
                let top = self.frames.len().checked_sub(1).ok_or(Error::Type)?;
                // Storing to an argument that was passed by reference goes to what it refers to.
                if let (8.., Some(Value::Ref(r @ (Ref::Node(_) | Ref::Slot(..))))) = (n, self.frames[top].slots[n].clone()) { return self.store_ref(&r, v, 0); }
                let v = self.copy(&v, true, 0)?;
                self.frames[top].slots[n] = Some(v);
                Ok(())
            }
            Target::Node(id) => self.store_node(id, v),
            Target::Ref(r) => self.store_ref(&r, v, 0),
            Target::Value(_) => Err(Error::Type),
        }
    }
    fn store_ref(&mut self, r: &Ref, v: Value, hops: u32) -> R<()> {
        match r {
            Ref::Node(id) => self.store_node(*id, v),
            Ref::Slot(f, n) => {
                if let Some(Value::Ref(next @ (Ref::Node(_) | Ref::Slot(..)))) = self.frames.get(*f).ok_or(Error::Range)?.slots[*n].clone() {
                    if *n >= 8 { return if hops < 16 { self.store_ref(&next, v, hops + 1) } else { Err(Error::Type) }; }
                }
                let v = self.copy(&v, true, 0)?;
                self.frames.get_mut(*f).ok_or(Error::Range)?.slots[*n] = Some(v);
                Ok(())
            }
            Ref::Item(p, i) => {
                let v = self.copy(&v, false, 0)?;
                *p.0.borrow_mut().get_mut(*i).ok_or(Error::Range)? = v;
                Ok(())
            }
            Ref::Byte(b, i) => {
                let n = self.int(v)?;
                *b.borrow_mut().get_mut(*i).ok_or(Error::Range)? = n as u8;
                Ok(())
            }
        }
    }
    /// Into a named object, which keeps its kind: integers, strings and buffers convert what they are given.
    fn store_node(&mut self, id: Id, v: Value) -> R<()> {
        let id = self.real(id);
        let new = match self.obj(id)? {
            Obj::Value(Value::Int(_)) => Value::Int(self.int(v)?),
            Obj::Value(Value::Str(_)) => Value::Str(Value::bytes(self.to_str(v)?)),
            Obj::Value(Value::Buf(old)) => {
                // A buffer keeps its length, and the fields made of it stay valid. An empty one takes the new length.
                let new = self.to_buf(v)?;
                let mut old = old.borrow_mut();
                if old.is_empty() { *old = new; return Ok(()); }
                let n = new.len().min(old.len());
                old.fill(0);
                old[..n].copy_from_slice(&new[..n]);
                return Ok(());
            }
            Obj::Value(_) => self.copy(&v, false, 0)?,
            Obj::Field(f) => { let b = self.raw(v)?; return self.write_field(&f, &b); }
            Obj::BufField { buf, bit, len, .. } => {
                let mut b = self.raw(v)?;
                b.resize(b.len().max(len.div_ceil(8)), 0);
                let mut buf = buf.borrow_mut();
                if bit + len > buf.len() * 8 { return Err(Error::Range); }
                copy_bits(&mut buf, bit, &b, 0, len);
                return Ok(());
            }
            _ => return Err(Error::Type),
        };
        self.nodes[id as usize].obj = Obj::Value(new);
        Ok(())
    }
    /// The bytes a field takes from a value.
    fn raw(&mut self, v: Value) -> R<Vec<u8>> {
        let v = self.plain(v)?;
        if let Value::Str(s) = &v { self.size(s.borrow().len())?; return Ok(s.borrow().clone()); }
        self.to_buf(v)
    }

    // ------------------------------------------------------------------ fields of regions

    /// The access width in bits, and the first and last unit of that width the field touches.
    fn units(&self, f: &Field) -> R<(u64, u64, u64)> {
        let end = f.bit + f.len - 1;
        let w = match f.flags & 0xF {
            0 | 1 => 8, 2 => 16, 3 => 32, 4 => 64,
            // Buffer access: the serial buses.
            _ => return Err(Error::Hardware),
        };
        Ok((w, f.bit / w, end / w))
    }
    /// One unit of a field's region, read or (with `set`) written.
    fn unit(&mut self, f: &Field, w: u64, n: u64, set: Option<u64>) -> R<u64> {
        let off = n * w / 8;
        let region = match f.unit {
            Unit::Index(index, data) => {
                self.store_node(index, Value::Int(off))?;
                return match set { Some(v) => self.store_node(data, Value::Int(v)).map(|_| 0), None => { let v = self.value(data)?; self.int(v) } };
            }
            Unit::Bank(region, bank, value) => { self.store_node(bank, Value::Int(value))?; region }
            Unit::Region(r) => r,
        };
        let Obj::Region { space, base, len } = self.obj(region)? else { return Err(Error::Type) };
        if off + w / 8 > len { return Err(Error::Range); }
        let at = base.wrapping_add(off);
        let r = match set { Some(v) => self.hw.write(space, at, w as u32, v).map(|_| 0), None => self.hw.read(space, at, w as u32) };
        if r.is_none() { self.refused += 1; }
        r.ok_or(Error::Hardware)
    }
    fn read_field(&mut self, f: &Field) -> R<Value> {
        self.deeper(|a| {
            let (w, first, last) = a.units(f)?;
            a.size((f.len / 8) as usize)?;
            let mut out = vec![0u8; (f.len as usize).div_ceil(8)];
            for n in first..=last {
                a.spend(4)?;
                let v = a.unit(f, w, n, None)?.to_le_bytes();
                let (from, to) = ((n * w).max(f.bit), ((n + 1) * w).min(f.bit + f.len));
                copy_bits(&mut out, (from - f.bit) as usize, &v, (from - n * w) as usize, (to - from) as usize);
            }
            Ok(a.bits(out, f.len as usize, false))
        })
    }
    fn write_field(&mut self, f: &Field, v: &[u8]) -> R<()> {
        self.deeper(|a| {
            let (w, first, last) = a.units(f)?;
            a.size((f.len / 8) as usize)?;
            let mut src = v.to_vec();
            src.resize(src.len().max((f.len as usize).div_ceil(8)), 0);
            for n in first..=last {
                a.spend(4)?;
                let (from, to) = ((n * w).max(f.bit), ((n + 1) * w).min(f.bit + f.len));
                // The bits around the field: kept, or written as ones or zeros.
                let mut b = match f.flags >> 5 & 3 {
                    _ if to - from == w => 0,
                    0 => a.unit(f, w, n, None)?,
                    1 => u64::MAX,
                    _ => 0,
                }.to_le_bytes();
                copy_bits(&mut b, (from - n * w) as usize, &src, (from - f.bit) as usize, (to - from) as usize);
                a.unit(f, w, n, Some(u64::from_le_bytes(b)))?;
            }
            Ok(())
        })
    }

    /// The fields listed in a `Field`, `IndexField` or `BankField`.
    fn field_list(&mut self, c: &mut Code, scope: Id, unit: Unit) -> R<()> {
        let mut flags = c.u8()?;
        let mut bit = 0u64;
        while let Some(b) = c.peek() {
            self.spend(1)?;
            match b {
                0 => { c.at += 1; bit += c.length()? as u64; }
                1 => { c.at += 1; flags = flags & 0xF0 | c.u8()? & 0xF; c.u8()?; }
                2 => { c.at += 1; if c.name_next() { c.name()?; } else { self.term(c, scope)?; } }
                3 => { c.at += 1; flags = flags & 0xF0 | c.u8()? & 0xF; c.num(2)?; }
                _ => {
                    let seg = c.seg()?;
                    let len = c.length()? as u64;
                    if len > 0 { self.add(scope, seg, Obj::Field(Field { unit, flags, bit, len }))?; }
                    bit += len;
                }
            }
        }
        Ok(())
    }

    // ------------------------------------------------------------------ running

    /// Runs a method.
    fn call(&mut self, id: Id, args: Vec<Value>) -> R<Value> {
        let id = self.real(id);
        let (mut code, _) = match self.obj(id)? {
            Obj::Method(c, n) => (c, n),
            Obj::Osi => {
                let s = self.to_str(args.into_iter().next().ok_or(Error::Type)?)?;
                return Ok(Value::Int(if OSI.iter().any(|o| o.as_bytes() == s) { self.ones } else { 0 }));
            }
            _ => return Err(Error::Type),
        };
        self.deeper(|a| {
            a.spend(16)?;
            let mut f = Frame::default();
            for (d, v) in f.slots[8..].iter_mut().zip(args) { *d = Some(v); }
            a.frames.push(f);
            let mark = a.nodes.len();
            let r = a.block(&mut code, id);
            // What the method created goes with it.
            for i in (mark..a.nodes.len()).rev() {
                let (p, seg) = (a.nodes[i].parent as usize, a.nodes[i].seg);
                if p < mark { a.nodes[p].children.remove(&seg); }
            }
            a.nodes.truncate(mark);
            // An answer that refers to the method's own locals would refer to nothing.
            let r = match r {
                Ok(Flow::Return(v @ Value::Ref(Ref::Slot(..)))) => a.plain(v),
                Ok(Flow::Return(v)) => Ok(v),
                Ok(_) => Ok(Value::Int(0)),
                Err(e) => Err(e),
            };
            a.frames.pop();
            r
        })
    }

    fn block(&mut self, c: &mut Code, scope: Id) -> R<Flow> {
        self.deeper(|a| {
            while c.more() { match a.object(c, scope)? { Flow::Next => {} f => return Ok(f) } }
            Ok(Flow::Next)
        })
    }
    /// The body of a declaration. While a table loads, a mistake in it costs only the rest of this body.
    fn run(&mut self, c: &mut Code, scope: Id) -> R<()> {
        match self.block(c, scope) {
            Err(e) if self.frames.is_empty() && self.depth > 0 && !matches!(e, Error::Budget | Error::Size) => { self.note(c.at, &e); Ok(()) }
            r => r.map(|_| ()),
        }
    }

    /// A declaration, a statement, or an expression whose value is not used.
    fn object(&mut self, c: &mut Code, scope: Id) -> R<Flow> {
        self.spend(1)?;
        if c.name_next() { self.term(c, scope)?; return Ok(Flow::Next); }
        let op = c.op()?;
        match op {
            0x06 | 0x08 | 0x10 | 0x14 | 0x15 | 0x5B01 | 0x5B02 | 0x5B80..=0x5B88 => { c.skip_op(); self.declare(op, c, scope)?; }
            0x8A..=0x8D | 0x8F | 0x5B13 => { c.skip_op(); self.buffer_field(op, c, scope)?; }
            0xA0 => { c.skip_op(); return self.if_else(c, scope); }
            0xA2 => { c.skip_op(); return self.while_loop(c, scope); }
            // An `Else` on its own follows an `If` that is not there any more.
            0xA1 => { c.skip_op(); c.block()?; }
            0xA3 | 0xCC => c.skip_op(),
            0xA4 => { c.skip_op(); return Ok(Flow::Return(self.term(c, scope)?)); }
            0xA5 => { c.skip_op(); return Ok(Flow::Break); }
            0x9F => { c.skip_op(); return Ok(Flow::Continue); }
            // Notify.
            0x86 => {
                c.skip_op();
                let who = match self.target(c, scope)? {
                    Target::Node(id) => Some(id),
                    Target::Ref(Ref::Node(id)) => Some(id),
                    t @ Target::Slot(_) => match self.target_value(&t) { Ok(Value::Ref(Ref::Node(id))) => Some(id), _ => None },
                    _ => None,
                };
                let what = self.term(c, scope)?;
                let what = self.int(what)?;
                if let Some(id) = who { if self.notified.len() < NOTIFIED_MAX { self.notified.push((self.real(id), what)); } }
            }
            // The waits take no time here.
            0x5B21 | 0x5B22 => { c.skip_op(); self.term(c, scope)?; }
            0x5B24 | 0x5B26 => {
                c.skip_op();
                if let Target::Node(id) = self.target(c, scope)? {
                    let id = self.real(id) as usize;
                    if let Some(Obj::Event(n)) = self.nodes.get_mut(id).map(|n| &mut n.obj) { *n = if op == 0x5B24 { n.saturating_add(1) } else { 0 }; }
                }
            }
            0x5B27 | 0x5B2A => { c.skip_op(); self.target(c, scope)?; }
            // Fatal: the firmware wants the system stopped. That is not its choice; the code goes on, as elsewhere.
            0x5B32 => { c.skip_op(); c.num(5)?; self.term(c, scope)?; }
            _ => { self.term(c, scope)?; }
        }
        Ok(Flow::Next)
    }

    fn if_else(&mut self, c: &mut Code, scope: Id) -> R<Flow> {
        let mut body = c.block()?;
        let mut other = None;
        if c.peek() == Some(0xA1) { c.at += 1; other = Some(c.block()?); }
        let yes = self.term(&mut body, scope).and_then(|v| self.int(v));
        let loading = self.frames.is_empty();
        let r = match (yes, other) {
            (Ok(0), None) => Ok(Flow::Next),
            (Ok(0), Some(mut o)) => self.block(&mut o, scope),
            (Ok(_), _) => self.block(&mut body, scope),
            (Err(e), _) => Err(e),
        };
        match r {
            Err(e) if loading && !matches!(e, Error::Budget | Error::Size) => { self.note(body.at, &e); Ok(Flow::Next) }
            r => r,
        }
    }

    fn while_loop(&mut self, c: &mut Code, scope: Id) -> R<Flow> {
        let whole = c.block()?;
        loop {
            self.spend(1)?;
            let mut body = whole.clone();
            let v = self.term(&mut body, scope)?;
            if self.int(v)? == 0 { return Ok(Flow::Next); }
            match self.block(&mut body, scope)? {
                Flow::Next | Flow::Continue => {}
                Flow::Break => return Ok(Flow::Next),
                r => return Ok(r),
            }
        }
    }

    fn declare(&mut self, op: u16, c: &mut Code, scope: Id) -> R<()> {
        match op {
            0x06 => { let (n, alias) = (c.name()?, c.name()?); let to = self.must(scope, &n)?; self.make(scope, &alias, Obj::Alias(to))?; }
            0x08 => {
                let n = c.name()?;
                let v = self.term(c, scope)?;
                let v = self.copy(&v, false, 0)?;
                self.make(scope, &n, Obj::Value(v))?;
            }
            0x14 => {
                let mut b = c.block()?;
                let n = b.name()?;
                let args = b.u8()? & 7;
                self.make(scope, &n, Obj::Method(b, args))?;
            }
            0x15 => { c.name()?; c.num(2)?; }
            0x5B01 => { let n = c.name()?; c.u8()?; self.make(scope, &n, Obj::Mutex)?; }
            0x5B02 => { let n = c.name()?; self.make(scope, &n, Obj::Event(0))?; }
            0x5B80 => {
                let n = c.name()?;
                let space = c.u8()?;
                let base = self.term(c, scope)?; let base = self.int(base)?;
                let len = self.term(c, scope)?; let len = self.int(len)?;
                self.make(scope, &n, Obj::Region { space, base, len })?;
            }
            // A region over another ACPI table: not given.
            0x5B88 => { let n = c.name()?; for _ in 0..3 { self.term(c, scope)?; } self.make(scope, &n, Obj::Region { space: 0xFF, base: 0, len: u64::MAX })?; }
            0x5B81 => { let mut b = c.block()?; let n = b.name()?; let r = self.must(scope, &n)?; self.field_list(&mut b, scope, Unit::Region(r))?; }
            0x5B86 => {
                let mut b = c.block()?;
                let (i, d) = (b.name()?, b.name()?);
                let unit = Unit::Index(self.must(scope, &i)?, self.must(scope, &d)?);
                self.field_list(&mut b, scope, unit)?;
            }
            0x5B87 => {
                let mut b = c.block()?;
                let (r, k) = (b.name()?, b.name()?);
                let (r, k) = (self.must(scope, &r)?, self.must(scope, &k)?);
                let v = self.term(&mut b, scope)?; let v = self.int(v)?;
                self.field_list(&mut b, scope, Unit::Bank(r, k, v))?;
            }
            _ => {
                // The declarations with a body: its objects are created in the new scope.
                let mut b = c.block()?;
                let id = (|| {
                    let n = b.name()?;
                    let (obj, skip) = match op {
                        0x10 => return self.must(scope, &n),
                        0x5B82 => (Obj::Device, 0),
                        0x5B83 => (Obj::Cpu, 6),
                        0x5B84 => (Obj::Power, 3),
                        _ => (Obj::Zone, 0),
                    };
                    b.take(skip)?;
                    self.make(scope, &n, obj)
                })();
                match id {
                    Ok(id) => self.run(&mut b, id)?,
                    Err(e) if self.frames.is_empty() && e != Error::Size && e != Error::Budget => self.note(b.at, &e),
                    Err(e) => return Err(e),
                }
            }
        }
        Ok(())
    }

    /// `CreateByteField` and the like: a name for some bits of a buffer.
    fn buffer_field(&mut self, op: u16, c: &mut Code, scope: Id) -> R<()> {
        let v = self.term(c, scope)?;
        let Value::Buf(buf) = self.plain(v)? else { return Err(Error::Type) };
        let i = self.operand(c, scope)?;
        let (bit, len) = match op {
            0x8D => (i, 1),
            0x5B13 => (i, self.operand(c, scope)?),
            _ => (i.checked_mul(8).ok_or(Error::Range)?, match op { 0x8C => 8, 0x8B => 16, 0x8A => 32, _ => 64 }),
        };
        let n = c.name()?;
        if len == 0 || bit.checked_add(len).is_none_or(|e| e > buf.borrow().len() as u64 * 8) { return Err(Error::Range); }
        self.make(scope, &n, Obj::BufField { buf, bit: bit as usize, len: len as usize, whole: op == 0x5B13 })?;
        Ok(())
    }

    // ------------------------------------------------------------------ terms

    fn operand(&mut self, c: &mut Code, scope: Id) -> R<u64> { let v = self.term(c, scope)?; self.int(v) }

    /// Where a result goes.
    fn target(&mut self, c: &mut Code, scope: Id) -> R<Target> { self.maybe(c, scope)?.map_err(Error::Name) }
    /// The same; the name, when there is no such object.
    fn maybe(&mut self, c: &mut Code, scope: Id) -> R<Result<Target, String>> {
        if c.name_next() {
            let n = c.name()?;
            return Ok(self.find(scope, &n).map(Target::Node).ok_or_else(|| n.text()));
        }
        Ok(Ok(match c.op()? {
            0 | 0x5B31 => { c.skip_op(); Target::None }
            op @ 0x60..=0x6E => { c.skip_op(); Target::Slot(op as usize - 0x60) }
            0x71 | 0x83 | 0x88 => match self.term(c, scope)? {
                Value::Ref(r) => Target::Ref(r),
                Value::Path(p) => Target::Node(self.must(p.0, &p.1)?),
                v => Target::Value(v),
            },
            op => return Err(Error::Op(op)),
        }))
    }
    fn target_value(&mut self, t: &Target) -> R<Value> {
        match t {
            Target::None => Err(Error::Type),
            Target::Slot(n) => self.frames.last().and_then(|f| f.slots[*n].clone()).ok_or(Error::Type),
            Target::Node(id) => self.value(*id),
            Target::Ref(r) => self.deref(r),
            Target::Value(v) => Ok(v.clone()),
        }
    }
    fn ref_to(&self, t: Target) -> R<Ref> {
        Ok(match t {
            Target::None | Target::Value(_) => return Err(Error::Type),
            Target::Slot(n) => Ref::Slot(self.frames.len().checked_sub(1).ok_or(Error::Type)?, n),
            Target::Node(id) => Ref::Node(id),
            Target::Ref(r) => r,
        })
    }

    /// An operator with two operands and a target.
    fn two(&mut self, c: &mut Code, scope: Id, f: impl FnOnce(u64, u64) -> R<u64>) -> R<Value> {
        let (a, b) = (self.operand(c, scope)?, self.operand(c, scope)?);
        let n = f(a, b)? & self.ones;
        self.finish(c, scope, Value::Int(n))
    }
    /// Stores a result in the target that follows.
    fn finish(&mut self, c: &mut Code, scope: Id, v: Value) -> R<Value> {
        let t = self.target(c, scope)?;
        self.store(t, v.clone())?;
        Ok(v)
    }
    fn truth(&self, b: bool) -> Value { Value::Int(if b { self.ones } else { 0 }) }

    /// A term with a value.
    fn term(&mut self, c: &mut Code, scope: Id) -> R<Value> { self.spend(1)?; self.deeper(|a| a.term_at(c, scope)) }

    fn term_at(&mut self, c: &mut Code, scope: Id) -> R<Value> {
        if c.name_next() { return self.named(c, scope); }
        let op = c.op()?;
        c.skip_op();
        match op {
            0x00 => Ok(Value::Int(0)),
            0x01 => Ok(Value::Int(1)),
            0xFF => Ok(Value::Int(self.ones)),
            0x0A => c.num(1).map(Value::Int),
            0x0B => c.num(2).map(Value::Int),
            0x0C => c.num(4).map(Value::Int),
            0x0E => Ok(Value::Int(c.num(8)? & self.ones)),
            0x0D => {
                let n = c.data[c.at..c.end].iter().position(|&b| b == 0).ok_or(Error::End)?;
                self.size(n)?;
                let s = c.take(n + 1)?[..n].to_vec();
                Ok(Value::Str(Value::bytes(s)))
            }
            0x11..=0x13 => self.literal(op, c, scope),
            0x60..=0x6E => self.target_value(&Target::Slot(op as usize - 0x60)),
            0x5B30 => Ok(Value::Int(0x2023_0628)),
            0x5B31 => Ok(Value::None),
            0x72 => self.two(c, scope, |a, b| Ok(a.wrapping_add(b))),
            0x74 => self.two(c, scope, |a, b| Ok(a.wrapping_sub(b))),
            0x77 => self.two(c, scope, |a, b| Ok(a.wrapping_mul(b))),
            0x79 | 0x7A => {
                let width = self.width() as u64 * 8;
                self.two(c, scope, |a, b| Ok(if b >= width { 0 } else if op == 0x79 { a << b } else { a >> b }))
            }
            0x7B => self.two(c, scope, |a, b| Ok(a & b)),
            0x7C => self.two(c, scope, |a, b| Ok(!(a & b))),
            0x7D => self.two(c, scope, |a, b| Ok(a | b)),
            0x7E => self.two(c, scope, |a, b| Ok(!(a | b))),
            0x7F => self.two(c, scope, |a, b| Ok(a ^ b)),
            0x85 => self.two(c, scope, |a, b| a.checked_rem(b).ok_or(Error::DivideByZero)),
            0x78 => {
                let (a, b) = (self.operand(c, scope)?, self.operand(c, scope)?);
                if b == 0 { return Err(Error::DivideByZero); }
                self.finish(c, scope, Value::Int(a % b))?;
                self.finish(c, scope, Value::Int(a / b))
            }
            0x80 => { let n = !self.operand(c, scope)? & self.ones; self.finish(c, scope, Value::Int(n)) }
            0x81 => { let n = 64 - self.operand(c, scope)?.leading_zeros(); self.finish(c, scope, Value::Int(n as u64)) }
            0x82 => { let n = self.operand(c, scope)?; self.finish(c, scope, Value::Int(if n == 0 { 0 } else { n.trailing_zeros() as u64 + 1 })) }
            0x75 | 0x76 => {
                let t = self.target(c, scope)?;
                let v = self.target_value(&t)?;
                let n = self.int(v)?;
                let v = Value::Int((if op == 0x75 { n.wrapping_add(1) } else { n.wrapping_sub(1) }) & self.ones);
                self.store(t, v.clone())?;
                Ok(v)
            }
            0x90 | 0x91 => { let (a, b) = (self.operand(c, scope)? != 0, self.operand(c, scope)? != 0); Ok(self.truth(if op == 0x90 { a && b } else { a || b })) }
            0x92 => { let n = self.operand(c, scope)?; Ok(self.truth(n == 0)) }
            0x93..=0x95 => {
                let (a, b) = (self.term(c, scope)?, self.term(c, scope)?);
                let o = self.compare(a, b)?;
                Ok(self.truth(match op { 0x93 => o.is_eq(), 0x94 => o.is_gt(), _ => o.is_lt() }))
            }
            0x70 => { let v = self.term(c, scope)?; let v = self.unread(v)?; self.finish(c, scope, v) }
            0x9D => self.copy_object(c, scope),
            0x71 => { let t = self.target(c, scope)?; Ok(Value::Ref(self.ref_to(t)?)) }
            0x5B12 => {
                let t = self.maybe(c, scope)?;
                let to = self.target(c, scope)?;
                let Ok(t) = t else { return Ok(Value::Int(0)) };
                // A local that was never set is not there either.
                if let Target::Slot(n) = t { if self.frames.last().is_none_or(|f| f.slots[n].is_none()) { return Ok(Value::Int(0)); } }
                let r = self.ref_to(t)?;
                self.store(to, Value::Ref(r))?;
                Ok(self.truth(true))
            }
            0x83 => {
                match self.term(c, scope)? {
                    Value::Ref(r) => self.deref(&r),
                    Value::Str(s) => { let n = Name::new(&String::from_utf8_lossy(&s.borrow())); let id = self.must(scope, &n)?; self.value(id) }
                    v => self.plain(v),
                }
            }
            0x87 | 0x8E => { let t = self.target(c, scope)?; self.measure(op, t) }
            0x88 => self.index(c, scope),
            0x73 | 0x84 | 0x96..=0x99 | 0x9C | 0x9E | 0x5B28 | 0x5B29 => self.convert(op, c, scope),
            0x89 => self.find_match(c, scope),
            0x5B23 => { self.target(c, scope)?; c.num(2)?; Ok(Value::Int(0)) }
            0x5B25 => {
                let t = self.target(c, scope)?;
                self.term(c, scope)?;
                if let Target::Node(id) = t { let id = self.real(id) as usize; if let Some(Obj::Event(n @ 1..)) = self.nodes.get_mut(id).map(|n| &mut n.obj) { *n -= 1; return Ok(Value::Int(0)); } }
                // Nothing will signal it: the wait times out.
                Ok(self.truth(true))
            }
            // The clock counts the work done, so it always moves on.
            0x5B33 => Ok(Value::Int(self.clock.wrapping_mul(10) & self.ones)),
            0x5B20 => { c.name()?; self.finish(c, scope, Value::Int(0)) }
            0x5B1F => { for _ in 0..6 { self.term(c, scope)?; } Ok(Value::Int(0)) }
            _ => Err(Error::Op(op)),
        }
    }

    /// A name in an expression: the call of a method with the arguments that follow, or what the object holds.
    fn named(&mut self, c: &mut Code, scope: Id) -> R<Value> {
        let n = c.name()?;
        let id = self.must(scope, &n)?;
        let count = match self.obj(id)? { Obj::Method(_, n) => n, Obj::Osi => 1, _ => return self.value(id) };
        let mut args = Vec::new();
        for _ in 0..count {
            let v = self.term(c, scope)?;
            args.push(self.unread(v)?);
        }
        self.call(id, args)
    }
    /// A value of its own where the term was an integer in a package or the like; packages and buffers are shared.
    fn unread(&mut self, v: Value) -> R<Value> { if let Value::Path(_) = v { self.plain(v) } else { Ok(v) } }

    /// `Buffer`, `Package` and `VarPackage`.
    fn literal(&mut self, op: u16, c: &mut Code, scope: Id) -> R<Value> {
        let mut b = c.block()?;
        let n = if op == 0x12 { b.u8()? as u64 } else { self.operand(&mut b, scope)? };
        let n = usize::try_from(n).map_err(|_| Error::Size)?;
        if op == 0x11 {
            let given = b.end - b.at;
            self.size(n.max(given))?;
            let mut v = b.take(given)?.to_vec();
            v.resize(n.max(given), 0);
            return Ok(Value::Buf(Value::bytes(v)));
        }
        self.size(n)?;
        self.spend(n * 8)?;
        let mut v = Vec::with_capacity(n);
        while b.more() && v.len() < n {
            let item = if b.name_next() {
                self.spend(1)?;
                Value::Path(Rc::new((scope, b.name()?)))
            } else { let v = self.term(&mut b, scope)?; self.copy(&v, false, 1)? };
            v.push(item);
        }
        v.resize(n, Value::None);
        Ok(Value::Pkg(Rc::new(Pack(RefCell::new(v)))))
    }

    fn compare(&mut self, a: Value, b: Value) -> R<core::cmp::Ordering> {
        Ok(match self.plain(a)? {
            Value::Int(a) => a.cmp(&self.int(b)?),
            Value::Str(a) => { let b = self.to_str(b)?; self.size(a.borrow().len())?; a.borrow().as_slice().cmp(&b) }
            Value::Buf(a) => { let b = self.to_buf(b)?; self.size(a.borrow().len())?; a.borrow().as_slice().cmp(&b) }
            _ => return Err(Error::Type),
        })
    }

    /// `CopyObject`: like a store, but a named object takes the kind of the new value.
    fn copy_object(&mut self, c: &mut Code, scope: Id) -> R<Value> {
        let v = self.term(c, scope)?;
        let v = self.unread(v)?;
        match self.target(c, scope)? {
            Target::Node(id) if matches!(self.obj(id)?, Obj::Value(_)) => {
                let new = self.copy(&v, false, 0)?;
                let id = self.real(id);
                self.nodes[id as usize].obj = Obj::Value(new);
            }
            t => self.store(t, v.clone())?,
        }
        Ok(v)
    }

    /// `SizeOf` and `ObjectType`.
    fn measure(&mut self, op: u16, t: Target) -> R<Value> {
        let mut id = match &t { Target::Node(id) | Target::Ref(Ref::Node(id)) => Some(*id), _ => None };
        let mut v = Value::None;
        if id.is_none() {
            v = match t { Target::None => return Ok(Value::Int(16)), Target::Slot(n) => self.frames.last().and_then(|f| f.slots[n].clone()).unwrap_or(Value::None), t => self.target_value(&t)? };
            // By reference, down to the object itself.
            for _ in 0..16 {
                match &v {
                    Value::Ref(Ref::Node(n)) => { id = Some(*n); break; }
                    Value::Ref(r) => { let r = r.clone(); v = self.deref(&r)?; }
                    Value::Path(p) => { id = Some(self.must(p.0, &p.1)?); break; }
                    _ => break,
                }
            }
        }
        if let Some(id) = id {
            let kind = match self.obj(id)? {
                Obj::Value(o) => { v = o; 0 }
                Obj::Field(_) => 5, Obj::Device => 6, Obj::Event(_) => 7, Obj::Method(..) | Obj::Osi => 8, Obj::Mutex => 9, Obj::Region { .. } => 10,
                Obj::Power => 11, Obj::Cpu => 12, Obj::Zone => 13, Obj::BufField { .. } => 14, Obj::Scope | Obj::Alias(_) => 0,
            };
            if op == 0x8E && kind != 0 { return Ok(Value::Int(kind)); }
            if kind != 0 { v = self.value(id)?; }
        }
        let v = self.plain(v)?;
        Ok(Value::Int(match (&v, op) {
            (Value::Int(_), 0x8E) => 1, (Value::Str(_), 0x8E) => 2, (Value::Buf(_), 0x8E) => 3, (Value::Pkg(_), 0x8E) => 4, (_, 0x8E) => 0,
            (Value::Int(_), _) => self.width() as u64,
            (Value::Str(b) | Value::Buf(b), _) => b.borrow().len() as u64,
            (Value::Pkg(p), _) => p.0.borrow().len() as u64,
            _ => return Err(Error::Type),
        }))
    }

    fn index(&mut self, c: &mut Code, scope: Id) -> R<Value> {
        let v = self.term(c, scope)?;
        let v = self.plain(v)?;
        let i = usize::try_from(self.operand(c, scope)?).map_err(|_| Error::Range)?;
        let (len, r) = match v {
            Value::Pkg(p) => (p.0.borrow().len(), Ref::Item(p.clone(), i)),
            Value::Buf(b) | Value::Str(b) => (b.borrow().len(), Ref::Byte(b.clone(), i)),
            _ => return Err(Error::Type),
        };
        if i >= len { return Err(Error::Range); }
        self.finish(c, scope, Value::Ref(r))
    }

    /// The operators that join, cut and convert.
    fn convert(&mut self, op: u16, c: &mut Code, scope: Id) -> R<Value> {
        let v = self.term(c, scope)?;
        let v = self.plain(v)?;
        let r = match op {
            0x73 => {
                let other = self.term(c, scope)?;
                let (mut a, text) = match &v { Value::Str(_) => (self.to_str(v.clone())?, true), _ => (self.to_buf(v.clone())?, false) };
                let b = if text { self.to_str(other)? } else if let Value::Int(_) = v { let n = self.int(other)?; self.to_buf(Value::Int(n))? } else { self.to_buf(other)? };
                self.size(a.len() + b.len())?;
                a.extend_from_slice(&b);
                if text { Value::Str(Value::bytes(a)) } else { Value::Buf(Value::bytes(a)) }
            }
            // Two resource templates: one, with one end tag.
            0x84 => {
                let other = self.term(c, scope)?;
                let (mut a, mut b) = (self.to_buf(v)?, self.to_buf(other)?);
                for x in [&mut a, &mut b] { if x.len() >= 2 && x[x.len() - 2] == 0x79 { x.truncate(x.len() - 2); } }
                self.size(a.len() + b.len() + 2)?;
                a.extend_from_slice(&b);
                // A checksum of 0 stands for none.
                a.extend_from_slice(&[0x79, 0]);
                Value::Buf(Value::bytes(a))
            }
            0x96 => if let Value::Buf(_) = v { v } else { Value::Buf(Value::bytes(self.to_buf(v)?)) },
            0x97 | 0x98 => match v {
                Value::Str(_) => v,
                Value::Int(n) => Value::Str(Value::bytes(if op == 0x97 { format!("{}", n).into_bytes() } else { hex(n, self.width() * 2) })),
                Value::Buf(b) => {
                    let n = b.borrow().len();
                    self.size(n * 5)?;
                    let s = if op == 0x97 { join(&b.borrow(), b',', |b| format!("{}", b).into_bytes()) } else { join(&b.borrow(), b',', |b| format!("0x{:02X}", b).into_bytes()) };
                    Value::Str(Value::bytes(s))
                }
                _ => return Err(Error::Type),
            },
            0x99 => match &v {
                Value::Str(s) => Value::Int(number(&s.borrow(), 10, self.ones)),
                _ => Value::Int(self.int(v)?),
            },
            0x9C => {
                let len = self.operand(c, scope)?;
                let b = self.to_buf(v)?;
                let n = (len.min(b.len() as u64)) as usize;
                Value::Str(Value::bytes(b[..n].iter().copied().take_while(|&b| b != 0).collect()))
            }
            0x9E => {
                let (at, len) = (self.operand(c, scope)?, self.operand(c, scope)?);
                let (b, text) = match &v { Value::Str(_) => (self.to_str(v)?, true), _ => (self.to_buf(v)?, false) };
                let at = at.min(b.len() as u64) as usize;
                let end = at + len.min((b.len() - at) as u64) as usize;
                let b = Value::bytes(b[at..end].to_vec());
                if text { Value::Str(b) } else { Value::Buf(b) }
            }
            // Packed decimal digits.
            _ => {
                let mut n = self.int(v)?;
                let (from, to) = if op == 0x5B28 { (16, 10) } else { (10, 16) };
                let (mut out, mut place) = (0u64, 1u64);
                while n > 0 {
                    if n % from > 9 { return Err(Error::Range); }
                    out = out.wrapping_add((n % from).wrapping_mul(place));
                    place = place.wrapping_mul(to);
                    n /= from;
                }
                Value::Int(out & self.ones)
            }
        };
        self.finish(c, scope, r)
    }

    fn find_match(&mut self, c: &mut Code, scope: Id) -> R<Value> {
        let v = self.term(c, scope)?;
        let Value::Pkg(p) = self.plain(v)? else { return Err(Error::Type) };
        let (op1, a) = (c.u8()?, self.operand(c, scope)?);
        let (op2, b) = (c.u8()?, self.operand(c, scope)?);
        let start = self.operand(c, scope)?;
        let items = p.0.borrow().clone();
        self.spend(items.len())?;
        let test = |op: u8, v: u64, m: u64| match op { 0 => true, 1 => v == m, 2 => v <= m, 3 => v < m, 4 => v >= m, _ => v > m };
        for (i, v) in items.into_iter().enumerate().skip(usize::try_from(start).unwrap_or(usize::MAX)) {
            if let Ok(Value::Int(n)) = self.plain(v) { if test(op1, n, a) && test(op2, n, b) { return Ok(Value::Int(i as u64)); } }
        }
        Ok(self.truth(true))
    }
}

/// The first eight bytes, the lowest first.
fn int_of(b: &[u8]) -> u64 { b.iter().take(8).rev().fold(0, |a, &b| a << 8 | b as u64) }

fn hex(n: u64, digits: usize) -> Vec<u8> { format!("{:0w$X}", n, w = digits).into_bytes() }

/// The number at the start of a text, as far as it goes and fits. After `0x` it is hexadecimal.
fn number(s: &[u8], radix: u32, max: u64) -> u64 {
    let (s, radix) = match s.trim_ascii_start() { [b'0', b'x' | b'X', rest @ ..] => (rest, 16), s => (s, radix) };
    let mut n = 0u64;
    for d in s.iter().map_while(|&b| (b as char).to_digit(radix)) {
        match n.checked_mul(radix as u64).and_then(|n| n.checked_add(d as u64)) { Some(m) if m <= max => n = m, _ => break }
    }
    n
}

fn join(b: &[u8], sep: u8, f: impl Fn(u8) -> Vec<u8>) -> Vec<u8> {
    let mut out = Vec::new();
    for (i, &x) in b.iter().enumerate() { if i > 0 { out.push(sep); } out.extend_from_slice(&f(x)); }
    out
}

/// Copies `n` bits; bit 0 is the lowest of the first byte. Both ranges must be inside.
fn copy_bits(to: &mut [u8], at: usize, from: &[u8], start: usize, n: usize) {
    if at % 8 == 0 && start % 8 == 0 && n % 8 == 0 { to[at / 8..(at + n) / 8].copy_from_slice(&from[start / 8..(start + n) / 8]); return; }
    for i in 0..n {
        let b = from[(start + i) / 8] >> ((start + i) % 8) & 1;
        let d = &mut to[(at + i) / 8];
        *d = *d & !(1 << ((at + i) % 8)) | b << ((at + i) % 8);
    }
}
