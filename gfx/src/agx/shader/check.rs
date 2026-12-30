//! From a framed module to steps: everything the entry point can reach is checked and turned into what [`run`](super::run) does.
//!
//! Constants, variables and values each get registers of their own. The checks are those the steps rest on: what a step takes
//! has the type the instruction asks for, was made on every way to it (its block dominates the one that uses it), and an
//! address points to something of its type. A value that is only a part of another, or the same bits under another type, is
//! that one's registers; that is sound because a value is made once on every way to its uses.
use super::{super::Format, run::{Atomic, Slope, Space, Step, Whole, F1, F2, F3, NONE}, *};
use alloc::{collections::BTreeMap, vec};
use core::cell::Cell;

/// Most functions that call each other in a row.
pub(in crate::agx) const MAX_DEPTH: usize = 32;
/// Most types inside each other.
const MAX_NESTING: u32 = 16;
/// Most blocks of a function.
const MAX_BLOCKS: usize = 4096;
/// Most words of [`Shader::maps`].
const MAX_MAPS: usize = 1 << 18;
/// Most work beyond looking at every instruction once: what types within types and ways between blocks can make of few words.
const MAX_WORK: u64 = 1 << 24;
/// Most registers of all invocations of a workgroup that wait for each other.
const MAX_WAITING: usize = 1 << 22;
/// The block of what is there everywhere.
const EVERYWHERE: u32 = u32::MAX;

/// One instruction: where it is, and its words after the first.
#[derive(Clone, Copy)]
struct Ins<'a> { word: usize, op: u16, w: &'a [u32] }
impl Ins<'_> {
    fn bad(self) -> Error { Error::Invalid { word: self.word, op: self.op } }
    fn no(self) -> Error { Error::Unsupported { word: self.word, op: self.op } }
    fn at(self, i: usize) -> Result<u32, Error> { self.w.get(i).copied().ok_or(self.bad()) }
    /// Its words from this one on; none left is fine, more than there are is not.
    fn from(&self, i: usize) -> Result<&[u32], Error> { self.w.get(i..).ok_or(self.bad()) }
    fn wants(self, yes: bool) -> Result<(), Error> { if yes { Ok(()) } else { Err(self.bad()) } }
    fn len(self, n: usize) -> Result<(), Error> { self.wants(self.w.len() == n) }
}
/// The instruction at `word`, and where the next one is. The module was framed.
fn ins(words: &[u32], word: usize) -> (Ins<'_>, usize) {
    let next = word + (words[word] >> 16) as usize;
    (Ins { word, op: words[word] as u16, w: &words[word + 1..next] }, next)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Class { Handle, Input, Uniform, Output, Shared, Private, Function, Push, Storage }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind { Bool, Int, Float }

enum Ty {
    Void, Bool, Int { signed: bool }, Float,
    Vec { of: u32, n: u32 }, Mat { of: u32, n: u32 }, Array { of: u32, n: u32 },
    /// An array as long as its buffer.
    Open { of: u32 },
    Struct(Vec<u32>),
    Ptr { class: Class, to: u32 },
    Fn { gives: u32, takes: Vec<u32> },
    /// `format`: of the pixels of one that is a storage image, if that is said.
    Image { storage: bool, format: Option<Format> }, Sampler, Both { image: u32 },
}
/// `words`: of a value of the type, 0 for what is no value.
struct Type { ty: Ty, words: u32, deep: u32 }

/// Where a pointer points to. In registers and shared memory, values lie as they do in registers; in buffers as decorated.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Place { Regs, Mem(Space) }

#[derive(Clone, Copy)]
struct Ptr {
    class: Class, to: u32, place: Place,
    /// The register with the address, and the address if it is always the same.
    at: u32, known: Option<u32>,
    lies: Lies,
    read: bool, write: bool,
}

/// How a matrix (or an array of them) lies in a buffer: the bytes from one column to the next, or with `rows` from one row to the next.
#[derive(Clone, Copy)]
struct Mat { stride: u32, rows: bool }
/// How that which is not a structure or an array lies in a buffer. `apart`: the bytes from one number of a vector to the next, which are more than 4 in a
/// column of a matrix that lies there row by row.
#[derive(Clone, Copy)]
struct Lies { matrix: Option<Mat>, apart: u32 }
impl Lies {
    const PLAIN: Lies = Lies { matrix: None, apart: 4 };
    fn of(matrix: Option<Mat>) -> Lies { Lies { matrix, apart: 4 } }
}
impl Mat {
    /// How the columns lie, and the bytes from one to the next.
    fn column(self) -> (Lies, u32) { if self.rows { (Lies { matrix: None, apart: self.stride }, 4) } else { (Lies::PLAIN, self.stride) } }
}

enum Def {
    None, Glsl, Type(Type),
    /// Its registers. `known`: a constant.
    Value { ty: u32, at: u32, block: u32, known: bool },
    Ptr { ptr: Ptr, block: u32 },
    /// A variable of the module that nothing has used yet.
    Var(usize),
    /// A variable that holds a texture, sampler or image; and what loading it gives.
    Handle { ty: u32, binding: u16 },
    Loaded { ty: u32, image: u16, sampler: u16, block: u32 },
    Label { of: usize, block: usize },
    Fn(usize),
}

#[derive(Clone, Default)]
struct Deco {
    block: bool, buffer_block: bool, flat: bool, linear: bool, read_only: bool, write_only: bool, row_major: bool,
    built_in: Option<u32>, location: Option<u32>, component: Option<u32>, binding: Option<u32>, set: Option<u32>,
    stride: Option<u32>, columns: Option<u32>, offset: Option<u32>,
}

#[derive(Clone, Copy)]
struct Var { word: usize, class: Class, to: u32, init: Option<u32> }

struct Block { id: u32, first: usize, end: usize, next: Vec<usize>, label: u32, phis: Vec<usize> }
struct Fun { word: usize, gives: u32, takes: Vec<(u32, u32)>, blocks: Vec<Block>, calls: Vec<usize>, label: u32, regs: Vec<u32>, ret: u32, known: bool }

/// The function being gone through: its blocks' numbers begin at `base`; `inside` says which blocks each one dominates.
#[derive(Default)]
struct Here { base: u32, block: usize, inside: Vec<(u32, u32)> }

struct Checker<'a> {
    words: &'a [u32], stage: Stage, interface: &'a [u32],
    defs: Vec<Def>, deco: BTreeMap<(u32, u32), Deco>, vars: Vec<Var>, funs: Vec<Fun>, constants: BTreeMap<u32, u32>,
    here: Here, blocks: u32,
    labels: Vec<u32>, bound: u32, switches: Vec<(usize, usize)>, first: Vec<Step>, queue: Vec<usize>,
    work: Cell<u64>,
    out: Shader,
}

const WHOLE: u32 = u32::MAX;
type Res<T = ()> = Result<T, Error>;

pub(super) fn compile(module: &Module, stage: Stage, name: &str) -> Res<Shader> {
    let entry = module.entry(stage, name).ok_or(Error::Entry)?;
    if module.id_bound() > MAX_IDS { return Err(Error::Limit); }
    let mut defs = Vec::new();
    defs.try_reserve_exact(module.id_bound() as usize).map_err(|_| Error::Allocation)?;
    defs.resize_with(module.id_bound() as usize, || Def::None);
    let mut c = Checker {
        words: module.words(), stage, interface: &entry.interface, defs, deco: BTreeMap::new(), vars: Vec::new(), funs: Vec::new(), constants: BTreeMap::new(),
        here: Here::default(), blocks: 0, labels: Vec::new(), bound: NONE, switches: Vec::new(), first: Vec::new(), queue: Vec::new(), work: Cell::new(0),
        out: Shader { stage, steps: Vec::new(), maps: Vec::new(), start: Vec::new(), shared: 0, inputs: Vec::new(), outputs: Vec::new(), built_in: Vec::new(), built_out: Vec::new(),
            bindings: Vec::new(), push: 0, group: [1; 3], barriers: false, discards: false, slopes: false, sized: 0 },
    };
    c.module(entry.function_id)?;
    c.functions(entry.function_id)?;
    c.finish()
}

impl<'a> Checker<'a> {
    fn spend(&self, n: usize) -> Res {
        self.work.set(self.work.get() + n as u64);
        if self.work.get() > MAX_WORK { Err(Error::Limit) } else { Ok(()) }
    }

    // --- What the module declares.

    fn module(&mut self, entry: u32) -> Res {
        // Decorations first: they are asked for while types and variables are gone through.
        let (mut at, mut upper_left, mut size) = (5, false, None);
        while at < self.words.len() {
            let (i, next) = ins(self.words, at);
            match i.op {
                54 => break,
                71 | 332 => self.decorate(i, i.at(0)?, WHOLE, 1)?,
                72 => self.decorate(i, i.at(0)?, i.at(1)?, 2)?,
                73..=75 => return Err(i.no()),
                16 | 331 if i.at(0)? == entry => match i.at(1)? {
                    7 => upper_left = true,
                    // Early depth test, and what is said about the depth: the pipeline decides by what the shader does.
                    9 | 12 | 14 | 15 | 16 => {}
                    17 | 38 => { i.len(5)?; size = Some((i, i.at(1)? == 38)); }
                    _ => return Err(i.no()),
                },
                _ => {}
            }
            at = next;
        }
        if self.stage == Stage::Fragment && !upper_left { return Err(Error::Entry); }
        let functions = at;
        at = 5;
        while at < functions {
            let (i, next) = ins(self.words, at);
            self.declare(i)?;
            at = next;
        }
        if self.stage == Stage::Compute {
            // `gl_WorkGroupSize` counts for more than the mode.
            let given = self.deco.iter().find(|(k, d)| k.1 == WHOLE && d.built_in == Some(25)).map(|(k, _)| k.0);
            let from = |c: &Self, id: u32| match c.defs.get(id as usize) { Some(&Def::Value { at, known: true, ty, .. }) => Some((c.out.start[at as usize..].iter().copied().take(c.size(ty) as usize).collect::<Vec<_>>(), c.shape(ty))), _ => None };
            self.out.group = match (given, size) {
                (Some(id), _) => match from(self, id) { Some((v, Some((Kind::Int, 3)))) => [v[0], v[1], v[2]], _ => return Err(Error::Entry) },
                (None, Some((i, false))) => [i.at(2)?, i.at(3)?, i.at(4)?],
                (None, Some((i, true))) => {
                    let mut out = [0; 3];
                    for (o, &id) in out.iter_mut().zip(&i.w[2..5]) { *o = self.integer(id).ok_or(i.bad())?; }
                    out
                }
                (None, None) => return Err(Error::Entry),
            };
            if self.out.group.contains(&0) { return Err(Error::Entry); }
            if self.out.group.iter().try_fold(1u32, |a, &b| a.checked_mul(b)).is_none_or(|n| n > MAX_GROUP) { return Err(Error::Limit); }
        }
        // The functions, and where their blocks go on.
        while at < self.words.len() { at = self.function(at)?; }
        Ok(())
    }

    fn decorate(&mut self, i: Ins, id: u32, member: u32, from: usize) -> Res {
        let (what, value) = (i.at(from)?, i.at(from + 1));
        let d = self.deco.entry((id, member)).or_default();
        match what {
            // Precision, repeating, centre of the pixel's part, invariance, aliasing, order of access: no difference here.
            0 | 1 | 5 | 16 | 17 | 18 | 19 | 20 | 21 | 23 | 26 | 42 | 5300 => {}
            2 => d.block = true,
            3 => d.buffer_block = true,
            4 => d.row_major = true,
            6 => d.stride = Some(value?),
            7 => d.columns = Some(value?),
            11 => d.built_in = Some(value?),
            13 => d.linear = true,
            14 => d.flat = true,
            24 => d.read_only = true,
            25 => d.write_only = true,
            30 => d.location = Some(value?),
            31 => d.component = Some(value?),
            33 => d.binding = Some(value?),
            34 => d.set = Some(value?),
            35 => d.offset = Some(value?),
            _ => return Err(i.no()),
        }
        Ok(())
    }
    fn deco(&self, id: u32, member: u32) -> Deco { self.deco.get(&(id, member)).cloned().unwrap_or_default() }

    /// The place of a new identifier.
    fn new_id(&mut self, i: Ins, id: u32) -> Res<&mut Def> {
        match self.defs.get_mut(id as usize) { Some(d @ Def::None) => Ok(d), _ => Err(i.bad()) }
    }

    fn declare(&mut self, i: Ins) -> Res {
        let ty = match i.op {
            // Names, lines, the text a shader was made from; and what was gone through already.
            0 | 2..=8 | 15 | 16 | 71 | 72 | 317 | 330 | 331 | 332 => return Ok(()),
            17 => return match i.at(0)? { 0 | 1 | 50 | 51 | 55 | 56 | 4427 => Ok(()), _ => Err(i.no()) },
            // An extension only matters by what it allows, which is refused where it is used.
            10 => return Ok(()),
            11 => {
                if i.w.get(1..) != Some(&[0x4C53_4C47, 0x6474_732E, 0x3035_342E, 0]) { return Err(i.no()); }
                *self.new_id(i, i.at(0)?)? = Def::Glsl;
                return Ok(());
            }
            14 => return if i.w == [0, 1] { Ok(()) } else { Err(i.no()) },
            19 => (Ty::Void, 0),
            20 => (Ty::Bool, 1),
            21 => { i.len(3)?; if i.at(1)? != 32 { return Err(i.no()); } (Ty::Int { signed: i.at(2)? != 0 }, 1) }
            22 => { if i.at(1)? != 32 || i.w.len() > 2 { return Err(i.no()); } (Ty::Float, 1) }
            23 => {
                let (of, n) = (i.at(1)?, i.at(2)?);
                i.wants((2..=4).contains(&n) && matches!(self.shape(of), Some((_, 1))) && !matches!(self.ty(of), Some(Ty::Vec { .. })))?;
                (Ty::Vec { of, n }, n)
            }
            24 => {
                let (of, n) = (i.at(1)?, i.at(2)?);
                let rows = match self.shape(of) { Some((Kind::Float, rows @ 2..=4)) => rows, _ => return Err(i.bad()) };
                i.wants((2..=4).contains(&n))?;
                (Ty::Mat { of, n }, n * rows)
            }
            25 => {
                i.wants(i.w.len() >= 8)?;
                // 2D, not an array, one sample; what is read by a sampler, or pixel by pixel as rgba8, as rgba16f or as it comes.
                let (storage, format) = match i.w[2..8] {
                    [1, 0 | 2, 0, 0, 1, _] => (false, None), [1, 0 | 2, 0, 0, 2, 0] => (true, None), [1, 0 | 2, 0, 0, 2, 2] => (true, Some(Format::Rgba16F)), [1, 0 | 2, 0, 0, 2, 4] => (true, Some(Format::Rgba8)),
                    _ => return Err(i.no()),
                };
                if !matches!(self.ty(i.at(1)?), Some(Ty::Float)) { return Err(i.no()); }
                (Ty::Image { storage, format }, 0)
            }
            26 => (Ty::Sampler, 0),
            27 => { let image = i.at(1)?; i.wants(matches!(self.ty(image), Some(Ty::Image { storage: false, .. })))?; (Ty::Both { image }, 0) }
            28 => {
                let (of, n) = (i.at(1)?, self.integer(i.at(2)?).ok_or(i.bad())?);
                let each = self.size(of);
                if each == 0 { return Err(i.no()); }
                i.wants(n > 0)?;
                (Ty::Array { of, n }, each.checked_mul(n).ok_or(Error::Limit)?)
            }
            29 => { let of = i.at(1)?; i.wants(self.size(of) > 0)?; (Ty::Open { of }, 0) }
            30 => {
                let mut words = 0u32;
                for (k, &m) in i.from(1)?.iter().enumerate() {
                    let last = k + 2 == i.w.len();
                    if !(self.size(m) > 0 || last && matches!(self.ty(m), Some(Ty::Open { .. }))) { return Err(i.no()); }
                    words = words.checked_add(self.size(m)).ok_or(Error::Limit)?;
                    if matches!(self.ty(m), Some(Ty::Open { .. })) { words = 0; }
                }
                (Ty::Struct(i.from(1)?.to_vec()), words)
            }
            32 => {
                i.len(3)?;
                let class = match i.at(1)? { 0 => Class::Handle, 1 => Class::Input, 2 => Class::Uniform, 3 => Class::Output, 4 => Class::Shared, 6 => Class::Private, 7 => Class::Function, 9 => Class::Push, 12 => Class::Storage, _ => return Err(i.no()) };
                i.wants(matches!(self.defs.get(i.at(2)? as usize), Some(Def::Type(_))))?;
                (Ty::Ptr { class, to: i.at(2)? }, 0)
            }
            33 => {
                for &t in i.w.get(1..).ok_or(i.bad())? { i.wants(matches!(self.defs.get(t as usize), Some(Def::Type(_))))?; }
                (Ty::Fn { gives: i.at(1)?, takes: i.from(2)?.to_vec() }, 0)
            }
            1 | 41..=46 | 48..=51 => return self.constant(i),
            59 => {
                let (ty, id) = (i.at(0)?, i.at(1)?);
                let Some(&Ty::Ptr { class, to }) = self.ty(ty) else { return Err(i.bad()) };
                i.wants(self.number(class) == i.at(2)? && class != Class::Function)?;
                let n = self.vars.len();
                *self.new_id(i, id)? = Def::Var(n);
                self.vars.push(Var { word: i.word, class, to, init: i.w.get(3).copied() });
                return Ok(());
            }
            _ => return Err(i.no()),
        };
        let id = i.at(0)?;
        // Types are only made of what was there before, so they cannot hold themselves.
        let inner = match &ty.0 { Ty::Vec { of, .. } | Ty::Mat { of, .. } | Ty::Array { of, .. } | Ty::Open { of } => self.deep(*of), Ty::Struct(m) => m.iter().map(|&m| self.deep(m)).max().unwrap_or(0), _ => 0 };
        if inner >= MAX_NESTING { return Err(Error::Limit); }
        *self.new_id(i, id)? = Def::Type(Type { ty: ty.0, words: ty.1, deep: inner + 1 });
        Ok(())
    }

    fn number(&self, class: Class) -> u32 { match class { Class::Handle => 0, Class::Input => 1, Class::Uniform => 2, Class::Output => 3, Class::Shared => 4, Class::Private => 6, Class::Function => 7, Class::Push => 9, Class::Storage => 12 } }

    fn constant(&mut self, i: Ins) -> Res {
        let (ty, id) = (i.at(0)?, i.at(1)?);
        let n = self.size(ty);
        if n == 0 { return Err(i.no()); }
        let at = match i.op {
            41 | 42 | 48 | 49 => { i.wants(self.shape(ty) == Some((Kind::Bool, 1)))?; self.word(u32::from(i.op == 41 || i.op == 48))? }
            43 | 50 => { i.len(3)?; i.wants(matches!(self.ty(ty), Some(Ty::Int { .. } | Ty::Float)))?; self.word(i.at(2)?)? }
            44 | 51 => {
                let parts = i.from(2)?;
                i.wants(self.parts(ty) == Some(parts.len() as u32))?;
                let at = self.alloc(n)?;
                let mut to = at;
                for (k, &p) in parts.iter().enumerate() {
                    let want = self.part(ty, k as u32).ok_or(i.bad())?.0;
                    let Some(&Def::Value { ty: have, at: from, known: true, .. }) = self.defs.get(p as usize) else { return Err(i.bad()) };
                    i.wants(have == want)?;
                    let words = self.size(want);
                    self.out.start.copy_within(from as usize..(from + words) as usize, to as usize);
                    to += words;
                }
                at
            }
            // Nothing, or anything: zeros.
            46 | 1 => self.alloc(n)?,
            _ => return Err(i.no()),
        };
        *self.new_id(i, id)? = Def::Value { ty, at, block: EVERYWHERE, known: true };
        Ok(())
    }

    // --- Types.

    fn ty(&self, id: u32) -> Option<&Ty> { match self.defs.get(id as usize) { Some(Def::Type(t)) => Some(&t.ty), _ => None } }
    fn size(&self, id: u32) -> u32 { match self.defs.get(id as usize) { Some(Def::Type(t)) => t.words, _ => 0 } }
    fn deep(&self, id: u32) -> u32 { match self.defs.get(id as usize) { Some(Def::Type(t)) => t.deep, _ => 0 } }
    /// A number or a vector of them: what they are, and how many.
    fn shape(&self, id: u32) -> Option<(Kind, u32)> {
        match *self.ty(id)? {
            Ty::Bool => Some((Kind::Bool, 1)),
            Ty::Int { .. } => Some((Kind::Int, 1)),
            Ty::Float => Some((Kind::Float, 1)),
            Ty::Vec { of, n } => Some((self.shape(of)?.0, n)),
            _ => None,
        }
    }
    /// Columns and rows.
    fn matrix(&self, id: u32) -> Option<(u32, u32)> { match *self.ty(id)? { Ty::Mat { of, n } => Some((n, self.size(of))), _ => None } }
    /// How many parts a value has.
    fn parts(&self, id: u32) -> Option<u32> { match self.ty(id)? { Ty::Vec { n, .. } | Ty::Mat { n, .. } | Ty::Array { n, .. } => Some(*n), Ty::Struct(m) => Some(m.len() as u32), _ => None } }
    /// The type of part `k`, and which of the whole's words it begins at.
    fn part(&self, id: u32, k: u32) -> Option<(u32, u32)> {
        if k >= self.parts(id)? { return None; }
        match self.ty(id)? {
            Ty::Vec { of, .. } | Ty::Mat { of, .. } | Ty::Array { of, .. } => Some((*of, k * self.size(*of))),
            Ty::Struct(m) => Some((m[k as usize], m[..k as usize].iter().map(|&m| self.size(m)).sum())),
            _ => None,
        }
    }
    /// The constant whole number `id` is.
    fn integer(&self, id: u32) -> Option<u32> {
        match self.defs.get(id as usize) { Some(&Def::Value { ty, at, known: true, .. }) if self.shape(ty) == Some((Kind::Int, 1)) => Some(self.out.start[at as usize]), _ => None }
    }

    /// Where each word of a `ty` is in a buffer, from `at` on.
    fn layout(&self, i: Ins, ty: u32, at: u32, lies: Lies, out: &mut Vec<u32>) -> Res {
        let step = |k: u32, stride: u32| k.checked_mul(stride).and_then(|o| o.checked_add(at)).ok_or(Error::Limit);
        match self.ty(ty).ok_or(i.bad())? {
            Ty::Int { .. } | Ty::Float => { i.wants(at.is_multiple_of(4))?; out.push(at); }
            Ty::Vec { of, n } => { for k in 0..*n { self.layout(i, *of, step(k, lies.apart)?, Lies::PLAIN, out)?; } }
            Ty::Mat { of, n } => { let (lies, stride) = lies.matrix.ok_or(i.bad())?.column(); for k in 0..*n { self.layout(i, *of, step(k, stride)?, lies, out)?; } }
            Ty::Array { of, n } => { let stride = self.stride(i, ty)?; for k in 0..*n { self.layout(i, *of, step(k, stride)?, lies, out)?; } }
            Ty::Struct(m) => for (k, &m) in m.iter().enumerate() {
                let (offset, matrix) = self.member(i, ty, k as u32)?;
                self.layout(i, m, at.checked_add(offset).ok_or(Error::Limit)?, Lies::of(matrix), out)?;
            },
            _ => return Err(i.bad()),
        }
        Ok(())
    }
    fn stride(&self, i: Ins, array: u32) -> Res<u32> { self.deco(array, WHOLE).stride.filter(|&s| s > 0 && s.is_multiple_of(4)).ok_or(i.bad()) }
    /// Where a member of a structure begins, and how the matrices in it lie.
    fn member(&self, i: Ins, ty: u32, k: u32) -> Res<(u32, Option<Mat>)> {
        let d = self.deco(ty, k);
        let matrix = d.columns.filter(|&c| c > 0 && c.is_multiple_of(4)).map(|stride| Mat { stride, rows: d.row_major });
        Ok((d.offset.filter(|o| o.is_multiple_of(4)).ok_or(i.bad())?, matrix))
    }
    /// The bytes a `ty` takes in a buffer, but for an open array at the end. Nothing in it may lie on something else: what a device makes of that is
    /// not defined.
    fn span(&self, i: Ins, ty: u32, matrix: Option<Mat>) -> Res<u32> {
        self.spend(1)?;
        let many = |n: u32, stride: u32, each: u32| {
            if n > 1 && stride < each { return Err(i.bad()); }
            (n - 1).checked_mul(stride).and_then(|b| b.checked_add(each)).ok_or(Error::Limit)
        };
        Ok(match self.ty(ty).ok_or(i.bad())? {
            Ty::Int { .. } | Ty::Float => 4,
            Ty::Vec { n, .. } => 4 * n,
            Ty::Mat { of, n } => {
                let (m, high) = (matrix.ok_or(i.bad())?, self.size(*of));
                if m.rows { many(high, m.stride, 4 * n)? } else { many(*n, m.stride, 4 * high)? }
            }
            Ty::Array { of, n } => many(*n, self.stride(i, ty)?, self.span(i, *of, matrix)?)?,
            Ty::Open { of } => { many(2, self.stride(i, ty)?, self.span(i, *of, matrix)?)?; 0 }
            Ty::Struct(m) => {
                // Where a member begins and ends. (An open array ends nowhere: nothing may come after it.)
                let place = |k: usize| -> Res<(u32, u32)> { let (o, lies) = self.member(i, ty, k as u32)?; Ok((o, o.checked_add(self.span(i, m[k], lies)?).ok_or(Error::Limit)?)) };
                let taken = |k: usize, (o, e): (u32, u32)| (o, if matches!(self.ty(m[k]), Some(Ty::Open { .. })) { u32::MAX } else { e });
                let (mut end, mut last, mut order) = (0, 0, true);
                for k in 0..m.len() { let p = place(k)?; order &= p.0 >= last; (last, end) = (taken(k, p).1, end.max(p.1)); }
                // (Nearly always they lie there in their order.)
                if !order {
                    let mut all = Vec::new();
                    all.try_reserve(m.len()).map_err(|_| Error::Allocation)?;
                    for k in 0..m.len() { all.push(taken(k, place(k)?)); }
                    all.sort_unstable();
                    if all.windows(2).any(|w| w[1].0 < w[0].1) { return Err(i.bad()); }
                }
                end
            }
            _ => return Err(i.bad()),
        })
    }

    // --- Registers, steps, labels.

    fn alloc(&mut self, n: u32) -> Res<u32> {
        if n > MAX_VALUE { return Err(Error::Limit); }
        let at = self.out.start.len() as u32;
        if at + n > MAX_REGISTERS { return Err(Error::Limit); }
        self.out.start.try_reserve(n as usize).map_err(|_| Error::Allocation)?;
        self.out.start.resize((at + n) as usize, 0);
        Ok(at)
    }
    /// The register that always holds `v`.
    fn word(&mut self, v: u32) -> Res<u32> {
        if let Some(&at) = self.constants.get(&v) { return Ok(at); }
        let at = self.alloc(1)?;
        self.out.start[at as usize] = v;
        self.constants.insert(v, at);
        Ok(at)
    }
    fn emit(&mut self, s: Step) -> Res {
        if self.out.steps.len() >= super::MAX_STEPS { return Err(Error::Limit); }
        self.out.steps.try_reserve(1).map_err(|_| Error::Allocation)?;
        self.out.steps.push(s);
        Ok(())
    }
    fn map(&mut self, words: &[u32]) -> Res<u32> {
        let at = self.out.maps.len();
        if at + words.len() > MAX_MAPS { return Err(Error::Limit); }
        self.out.maps.try_reserve(words.len()).map_err(|_| Error::Allocation)?;
        self.out.maps.extend_from_slice(words);
        Ok(at as u32)
    }
    fn label(&mut self) -> u32 { self.labels.push(NONE); self.labels.len() as u32 - 1 }
    /// The next step is where `label` is.
    fn bind(&mut self, label: u32) {
        // No jump to what comes next anyway, unless somebody comes to where the jump ends.
        if self.out.steps.last() == Some(&Step::Jump { to: label }) && self.bound != self.out.steps.len() as u32 { self.out.steps.pop(); }
        self.bound = self.out.steps.len() as u32;
        self.labels[label as usize] = self.bound;
    }

    /// Registers with these words one after the other: those there are, if they lie so, or new ones.
    fn gather(&mut self, from: &[u32]) -> Res<u32> {
        if from[0] != NONE && from.iter().enumerate().all(|(k, &f)| f == from[0].wrapping_add(k as u32)) { return Ok(from[0]); }
        let to = self.alloc(from.len() as u32)?;
        let map = self.map(from)?;
        self.emit(Step::Gather { to, map, n: from.len() as u32 })?;
        Ok(to)
    }

    // --- Values.

    /// Whether what `block` makes is there in the block being gone through.
    fn sees(&self, block: u32) -> bool { self.reaches(block, self.here.block) }
    fn reaches(&self, block: u32, to: usize) -> bool {
        if block == EVERYWHERE { return true; }
        let Some(&(a, b)) = block.checked_sub(self.here.base).and_then(|k| self.here.inside.get(k as usize)) else { return false };
        (a..b).contains(&self.here.inside[to].0)
    }
    /// The type and registers of a value.
    fn value(&self, i: Ins, id: u32) -> Res<(u32, u32)> {
        match self.defs.get(id as usize) { Some(&Def::Value { ty, at, block, .. }) if self.sees(block) => Ok((ty, at)), _ => Err(i.bad()) }
    }
    /// A number or vector: what it is of, how many, and its registers.
    fn numbers(&self, i: Ins, id: u32) -> Res<(Kind, u32, u32)> {
        let (ty, at) = self.value(i, id)?;
        let (kind, n) = self.shape(ty).ok_or(i.bad())?;
        Ok((kind, n, at))
    }
    /// The registers of a value that must have this kind and count.
    fn of(&self, i: Ins, id: u32, kind: Kind, n: u32) -> Res<u32> {
        let (k, m, at) = self.numbers(i, id)?;
        i.wants((k, m) == (kind, n))?;
        Ok(at)
    }
    fn now(&self) -> u32 { self.here.base + self.here.block as u32 }
    /// The result of an instruction in registers that are there already.
    fn is(&mut self, i: Ins, at: u32) -> Res {
        let (ty, block) = (i.at(0)?, self.now());
        i.wants(self.size(ty) > 0)?;
        *self.new_id(i, i.at(1)?)? = Def::Value { ty, at, block, known: false };
        Ok(())
    }
    /// New registers for the result.
    fn result(&mut self, i: Ins) -> Res<u32> {
        let n = self.size(i.at(0)?);
        i.wants(n > 0)?;
        let at = self.alloc(n)?;
        self.is(i, at)?;
        Ok(at)
    }

    fn pointer(&mut self, i: Ins, id: u32) -> Res<Ptr> {
        if let Some(&Def::Var(n)) = self.defs.get(id as usize) { self.variable(i, id, n)?; }
        match self.defs.get(id as usize) { Some(&Def::Ptr { ptr, block, .. }) if self.sees(block) => Ok(ptr), _ => Err(i.bad()) }
    }

    /// A variable of the module is used for the first time.
    fn variable(&mut self, i: Ins, id: u32, n: usize) -> Res {
        let v = self.vars[n];
        let own = ins(self.words, v.word).0;
        let d = self.deco(id, WHOLE);
        let ptr = |place, at, known, read, write| Ptr { class: v.class, to: v.to, place, at, known: Some(known), lies: Lies::PLAIN, read, write };
        let words = self.size(v.to);
        let made = match v.class {
            Class::Input | Class::Output => {
                i.wants(self.interface.contains(&id))?;
                if words == 0 || v.init.is_some() { return Err(own.no()); }
                let at = self.alloc(words)?;
                self.interface_variable(own, v, &d, at)?;
                if v.class == Class::Output { self.first.push(Step::Zero { to: at, n: words }); }
                ptr(Place::Regs, self.word(at)?, at, true, v.class == Class::Output)
            }
            Class::Private => {
                if words == 0 { return Err(own.no()); }
                let at = self.alloc(words)?;
                self.first.push(match v.init {
                    None => Step::Zero { to: at, n: words },
                    Some(from) => match self.defs.get(from as usize) { Some(&Def::Value { ty, at: from, known: true, .. }) if ty == v.to => Step::Copy { to: at, from, n: words }, _ => return Err(own.bad()) },
                });
                ptr(Place::Regs, self.word(at)?, at, true, true)
            }
            Class::Shared => {
                if words == 0 || v.init.is_some() || self.stage != Stage::Compute { return Err(own.no()); }
                let at = self.out.shared;
                self.out.shared = words.checked_mul(4).and_then(|b| b.checked_add(at)).filter(|&b| b <= MAX_SHARED).ok_or(Error::Limit)?;
                ptr(Place::Mem(Space::Shared), self.word(at)?, at, true, true)
            }
            Class::Push => {
                own.wants(matches!(self.ty(v.to), Some(Ty::Struct(_))))?;
                let end = self.span(own, v.to, None)?;
                if end > MAX_PUSH { return Err(Error::Limit); }
                self.out.push = self.out.push.max(end);
                ptr(Place::Mem(Space::Push), self.word(0)?, 0, true, false)
            }
            Class::Uniform | Class::Storage => {
                let on = self.deco(v.to, WHOLE);
                // (An array of buffers is outside the subset.)
                if !matches!(self.ty(v.to), Some(Ty::Struct(_))) { return Err(own.no()); }
                own.wants(on.block != on.buffer_block)?;
                let bytes = self.span(own, v.to, None)?;
                let storage = v.class == Class::Storage || on.buffer_block;
                let n = self.binding(own, &d, if storage { Resource::Storage { bytes, write: false } } else { Resource::Uniform { bytes } })?;
                // What is said of every member is said of the buffer.
                let members = self.parts(v.to).unwrap_or(0);
                let all = |f: fn(&Deco) -> bool| f(&d) || members > 0 && (0..members).all(|m| f(&self.deco(v.to, m)));
                let (read, write) = (!all(|d| d.write_only), storage && !all(|d| d.read_only));
                ptr(Place::Mem(Space::Buffer(n)), self.word(0)?, 0, read, write)
            }
            Class::Handle => {
                let resource = match self.ty(v.to) { Some(Ty::Image { storage: false, .. }) => Resource::Texture, Some(&Ty::Image { storage: true, format }) => Resource::Image { read: false, write: false, format }, Some(Ty::Sampler) => Resource::Sampler, Some(Ty::Both { .. }) => Resource::TextureAndSampler, _ => return Err(own.no()) };
                let binding = self.binding(own, &d, resource)?;
                self.defs[id as usize] = Def::Handle { ty: v.to, binding };
                return Ok(());
            }
            Class::Function => return Err(own.bad()),
        };
        self.defs[id as usize] = Def::Ptr { ptr: made, block: EVERYWHERE };
        Ok(())
    }

    fn binding(&mut self, i: Ins, d: &Deco, resource: Resource) -> Res<u16> {
        let (Some(set), Some(binding)) = (d.set, d.binding) else { return Err(i.bad()) };
        // (Two variables for one resource are outside the subset.)
        if self.out.bindings.iter().any(|b| (b.set, b.binding) == (set, binding)) { return Err(i.no()); }
        if self.out.bindings.len() >= MAX_BINDINGS { return Err(Error::Limit); }
        self.out.bindings.push(Binding { set, binding, resource });
        Ok(self.out.bindings.len() as u16 - 1)
    }

    /// An input or output: what comes from or goes to other stages, and what the pipeline itself gives and takes.
    fn interface_variable(&mut self, i: Ins, v: Var, d: &Deco, at: u32) -> Res {
        if let Some(b) = d.built_in { return self.built_in(i, v.class, v.to, b, at); }
        if let Some(Ty::Struct(members)) = self.ty(v.to) {
            let members = members.clone();
            i.wants(self.deco(v.to, WHOLE).block)?;
            let mut next = d.location;
            for (k, &m) in members.iter().enumerate() {
                let (md, at) = (self.deco(v.to, k as u32), at + self.part(v.to, k as u32).ok_or(i.bad())?.1);
                if let Some(b) = md.built_in { self.built_in(i, v.class, m, b, at)?; continue; }
                let location = md.location.or(next).ok_or(i.bad())?;
                let both = Deco { flat: d.flat || md.flat, linear: d.linear || md.linear, component: md.component, ..Deco::default() };
                next = Some(self.ports(i, v.class, m, location, &both, at)?);
            }
            return Ok(());
        }
        let location = d.location.ok_or(i.bad())?;
        self.ports(i, v.class, v.to, location, d, at).map(|_| ())
    }

    /// The locations from `location` on that a `ty` in the registers from `at` on takes; the one after them.
    fn ports(&mut self, i: Ins, class: Class, ty: u32, location: u32, d: &Deco, at: u32) -> Res<u32> {
        if location >= MAX_LOCATIONS { return Err(Error::Limit); }
        let Some((_, count)) = self.shape(ty) else {
            let parts = match self.ty(ty) { Some(Ty::Mat { .. } | Ty::Array { .. }) => self.parts(ty).unwrap_or(0), _ => return Err(i.no()) };
            let mut next = location;
            for k in 0..parts { let (of, off) = self.part(ty, k).ok_or(i.bad())?; next = self.ports(i, class, of, next, d, at + off)?; }
            return Ok(next);
        };
        let one = match self.ty(ty) { Some(&Ty::Vec { of, .. }) => of, _ => ty };
        let number = match self.ty(one) { Some(Ty::Float) => Number::Float, Some(Ty::Int { signed: true }) => Number::Int, Some(Ty::Int { signed: false }) => Number::Uint, _ => return Err(i.bad()) };
        let blend = if d.flat { Blend::Flat } else if d.linear { Blend::Linear } else { Blend::Smooth };
        i.wants(!(self.stage == Stage::Fragment && class == Class::Input && number != Number::Float && blend != Blend::Flat))?;
        let port = Port { location, component: d.component.unwrap_or(0), count, number, blend, at };
        i.wants(port.component + count <= 4)?;
        let mask = |p: &Port| ((1u32 << p.count) - 1) << p.component;
        let all = if class == Class::Input { &mut self.out.inputs } else { &mut self.out.outputs };
        i.wants(!all.iter().any(|p| p.location == location && mask(p) & mask(&port) != 0))?;
        all.push(port);
        Ok(location + 1)
    }

    fn built_in(&mut self, i: Ins, class: Class, ty: u32, what: u32, at: u32) -> Res {
        use BuiltIn as B;
        let (input, shape) = (class == Class::Input, self.shape(ty));
        let (b, want) = match (self.stage, input, what) {
            (Stage::Vertex, false, 0) => (B::Position, (Kind::Float, 4)),
            (Stage::Vertex, false, 1) => (B::PointSize, (Kind::Float, 1)),
            // Declared with every vertex shader. To use them takes a capability that is refused.
            (Stage::Vertex, false, 3 | 4) => return Ok(()),
            (Stage::Vertex, true, 42) => (B::VertexIndex, (Kind::Int, 1)),
            (Stage::Vertex, true, 43) => (B::InstanceIndex, (Kind::Int, 1)),
            (Stage::Vertex, true, 4424) => (B::BaseVertex, (Kind::Int, 1)),
            (Stage::Vertex, true, 4425) => (B::BaseInstance, (Kind::Int, 1)),
            (Stage::Fragment, true, 15) => (B::FragCoord, (Kind::Float, 4)),
            (Stage::Fragment, true, 17) => (B::FrontFacing, (Kind::Bool, 1)),
            (Stage::Fragment, false, 22) => (B::FragDepth, (Kind::Float, 1)),
            (Stage::Compute, true, 24) => (B::NumWorkgroups, (Kind::Int, 3)),
            (Stage::Compute, true, 26) => (B::WorkgroupId, (Kind::Int, 3)),
            (Stage::Compute, true, 27) => (B::LocalInvocationId, (Kind::Int, 3)),
            (Stage::Compute, true, 28) => (B::GlobalInvocationId, (Kind::Int, 3)),
            (Stage::Compute, true, 29) => (B::LocalInvocationIndex, (Kind::Int, 1)),
            _ => return Err(i.no()),
        };
        i.wants(shape == Some(want))?;
        let all = if input { &mut self.out.built_in } else { &mut self.out.built_out };
        i.wants(!all.iter().any(|x| x.0 == b))?;
        all.push((b, at));
        Ok(())
    }

    // --- Functions.

    /// Goes through a function's blocks without looking into them. Where the next one begins.
    fn function(&mut self, at: usize) -> Res<usize> {
        let (i, mut at) = ins(self.words, at);
        if matches!(i.op, 8 | 317) { return Ok(at); }
        i.wants(i.op == 54)?;
        i.len(4)?;
        let n = self.funs.len();
        let Some(Ty::Fn { gives, takes }) = self.ty(i.at(3)?) else { return Err(i.bad()) };
        i.wants(*gives == i.at(0)?)?;
        let (gives, types) = (*gives, takes.clone());
        *self.new_id(i, i.at(1)?)? = Def::Fn(n);
        let (mut takes, mut blocks, mut open) = (Vec::new(), Vec::<Block>::new(), false);
        loop {
            if at >= self.words.len() { return Err(i.bad()); }
            let (k, next) = ins(self.words, at);
            match k.op {
                56 => { k.wants(!open)?; at = next; break; }
                55 if blocks.is_empty() => { k.len(2)?; k.wants(types.get(takes.len()) == Some(&k.at(0)?))?; takes.push((k.at(0)?, k.at(1)?)); }
                248 => {
                    k.wants(!open)?;
                    if blocks.len() >= MAX_BLOCKS { return Err(Error::Limit); }
                    *self.new_id(k, k.at(0)?)? = Def::Label { of: n, block: blocks.len() };
                    blocks.push(Block { id: k.at(0)?, first: next, end: next, next: Vec::new(), label: NONE, phis: Vec::new() });
                    open = true;
                }
                249..=255 | 4416 => { k.wants(open)?; open = false; blocks.last_mut().ok_or(k.bad())?.end = at; }
                8 | 317 => {}
                _ => k.wants(open)?,
            }
            at = next;
        }
        i.wants(takes.len() == types.len())?;
        if blocks.is_empty() { return Err(i.no()); }
        self.funs.push(Fun { word: i.word, gives, takes, blocks, calls: Vec::new(), label: NONE, regs: Vec::new(), ret: NONE, known: false });
        Ok(at)
    }

    /// Registers for what a function takes and gives; it will be gone through.
    fn wanted(&mut self, f: usize) -> Res {
        if self.funs[f].known { return Ok(()); }
        let i = ins(self.words, self.funs[f].word).0;
        let mut regs = Vec::new();
        for &(ty, _) in &self.funs[f].takes.clone() {
            let n = match self.ty(ty) {
                // An address of a register. Pointers into buffers, and textures, are not passed on.
                Some(Ty::Ptr { class: Class::Function | Class::Private, .. }) => 1,
                _ => match self.size(ty) { 0 => return Err(i.no()), n => n },
            };
            regs.push(self.alloc(n)?);
        }
        let gives = self.funs[f].gives;
        let ret = match self.ty(gives) { Some(Ty::Void) => NONE, _ => match self.size(gives) { 0 => return Err(i.no()), n => self.alloc(n)? } };
        let label = self.label();
        let f_ = &mut self.funs[f];
        (f_.regs, f_.ret, f_.label, f_.known) = (regs, ret, label, true);
        self.queue.push(f);
        Ok(())
    }

    fn functions(&mut self, entry: u32) -> Res {
        let Some(&Def::Fn(main)) = self.defs.get(entry as usize) else { return Err(Error::Entry) };
        if !self.funs[main].takes.is_empty() || !matches!(self.ty(self.funs[main].gives), Some(Ty::Void)) { return Err(Error::Entry); }
        // First what sets the variables, which is only known at the end.
        let begin = self.label();
        self.emit(Step::Jump { to: begin })?;
        self.wanted(main)?;
        while let Some(f) = self.queue.pop() { self.body(f)?; }
        // Nothing may call itself, and not too deep. (`deep`: 0 not looked at, 1 being looked at, from 2 on: how deep it goes.)
        let mut deep = vec![0u32; self.funs.len()];
        let mut stack = vec![(main, 0)];
        while let Some(&(f, k)) = stack.last() {
            deep[f] = deep[f].max(1);
            if let Some(&to) = self.funs[f].calls.get(k) {
                if let Some(top) = stack.last_mut() { top.1 += 1; }
                match deep[to] { 0 => stack.push((to, 0)), 1 => return Err(ins(self.words, self.funs[to].word).0.bad()), _ => {} }
                continue;
            }
            deep[f] = 1 + self.funs[f].calls.iter().map(|&c| deep[c]).max().unwrap_or(1);
            if deep[f] as usize > MAX_DEPTH { return Err(Error::Limit); }
            stack.pop();
        }
        self.bind(begin);
        // Outputs are 0 where a shader does not set them, never what the last invocation left.
        for s in core::mem::take(&mut self.first) { self.emit(s)?; }
        let label = self.funs[main].label;
        self.emit(Step::Jump { to: label })
    }

    fn body(&mut self, f: usize) -> Res {
        let mut blocks = core::mem::take(&mut self.funs[f].blocks);
        // Where every block goes on to.
        for b in &mut blocks {
            let i = ins(self.words, b.end).0;
            let mut to = |c: &Self, id: u32| match c.defs.get(id as usize) {
                // Nothing goes back to a function's beginning.
                Some(&Def::Label { of, block }) if of == f && block != 0 => { if !b.next.contains(&block) { b.next.push(block); } Ok(()) }
                _ => Err(i.bad()),
            };
            match i.op {
                249 => { i.len(1)?; to(self, i.at(0)?)?; }
                250 => { i.wants(i.w.len() == 3 || i.w.len() == 5)?; to(self, i.at(1)?)?; to(self, i.at(2)?)?; }
                251 => { i.wants(i.w.len() >= 2 && i.w.len().is_multiple_of(2))?; to(self, i.at(1)?)?; for c in i.from(2)?.chunks_exact(2) { to(self, c[1])?; } }
                _ => {}
            }
        }
        let order = self.dominators(&blocks)?;
        self.here.base = self.blocks;
        self.blocks += blocks.len() as u32;
        let base = self.here.base;
        // What the function takes is there in all of it, and so are the results of its phis, which its blocks set for each other.
        for (k, &(ty, id)) in self.funs[f].takes.clone().iter().enumerate() {
            let (i, at) = (ins(self.words, self.funs[f].word).0, self.funs[f].regs[k]);
            let def = match self.ty(ty) {
                Some(&Ty::Ptr { class, to }) => Def::Ptr { ptr: Ptr { class, to, place: Place::Regs, at, known: None, lies: Lies::PLAIN, read: true, write: true }, block: base },
                _ => Def::Value { ty, at, block: base, known: false },
            };
            *self.new_id(i, id)? = def;
        }
        for &b in &order {
            blocks[b].label = self.label();
            let mut at = blocks[b].first;
            loop {
                let (i, next) = ins(self.words, at);
                match i.op {
                    245 => {
                        self.here.block = b;
                        i.wants(i.w.len() >= 2 && i.w.len().is_multiple_of(2))?;
                        self.result(i)?;
                        blocks[b].phis.push(at);
                    }
                    8 | 317 => {}
                    _ => break,
                }
                at = next;
            }
        }
        self.funs[f].blocks = blocks;
        let label = self.funs[f].label;
        self.bind(label);
        for b in order {
            self.here.block = b;
            let block = &self.funs[f].blocks[b];
            let (label, end, mut at, phis) = (block.label, block.end, block.first, block.phis.len());
            self.bind(label);
            let mut left = phis;
            while at < end {
                let (i, next) = ins(self.words, at);
                match i.op {
                    245 => { i.wants(left > 0)?; left -= 1; }
                    0 | 8 | 317 | 246 | 247 => {}
                    57 => self.call(i, f)?,
                    _ => self.instruction(i)?,
                }
                at = next;
            }
            self.end(ins(self.words, end).0, f, b)?;
        }
        Ok(())
    }

    /// The blocks that can be reached, each after those that dominate it; and into `here.inside`, which each one dominates.
    fn dominators(&mut self, blocks: &[Block]) -> Res<Vec<usize>> {
        let n = blocks.len();
        let (mut order, mut seen, mut stack) = (Vec::with_capacity(n), vec![false; n], vec![(0, 0)]);
        seen[0] = true;
        while let Some(top) = stack.last_mut() {
            let (b, k) = *top;
            top.1 += 1;
            match blocks[b].next.get(k) {
                Some(&to) => if !seen[to] { seen[to] = true; stack.push((to, 0)); },
                None => { order.push(b); stack.pop(); }
            }
        }
        order.reverse();
        let mut place = vec![usize::MAX; n];
        for (k, &b) in order.iter().enumerate() { place[b] = k; }
        let mut before = vec![Vec::new(); order.len()];
        for (k, &b) in order.iter().enumerate() { for &to in &blocks[b].next { before[place[to]].push(k); } }
        // Cooper, Harvey and Kennedy: each block's nearest dominator, by its place in the order.
        let mut near = vec![usize::MAX; order.len()];
        near[0] = 0;
        let mut again = true;
        while again {
            again = false;
            for k in 1..order.len() {
                let mut new = usize::MAX;
                for &p in &before[k] {
                    if near[p] == usize::MAX { continue; }
                    if new == usize::MAX { new = p; continue; }
                    let (mut p, mut far) = (p, 1);
                    while p != new { while p > new { p = near[p]; far += 1; } while new > p { new = near[new]; far += 1; } }
                    self.spend(far)?;
                }
                if near[k] != new { near[k] = new; again = true; }
            }
        }
        // Numbers for the tree they make: a block dominates those whose number is in its range.
        let mut many = vec![1u32; order.len()];
        for k in (1..order.len()).rev() { many[near[k]] += many[k]; }
        let (mut from, mut free) = (vec![0u32; order.len()], vec![1u32; order.len()]);
        self.here.inside = vec![(u32::MAX, u32::MAX); n];
        for k in 0..order.len() {
            if k > 0 { let p = near[k]; from[k] = free[p]; free[p] += many[k]; free[k] = from[k] + 1; }
            self.here.inside[order[k]] = (from[k], from[k] + many[k]);
        }
        Ok(order)
    }

    /// From block `b` on to block `to`: what its phis get, and there.
    fn edge(&mut self, i: Ins, f: usize, b: usize, to: usize) -> Res {
        let block = &self.funs[f].blocks[to];
        let (label, phis, own) = (block.label, block.phis.clone(), self.funs[f].blocks[b].id);
        let mut moves = Vec::with_capacity(phis.len());
        for at in phis {
            let p = ins(self.words, at).0;
            self.spend(p.w.len())?;
            let from = p.from(2)?.chunks_exact(2).find(|c| c[1] == own).ok_or(p.bad())?[0];
            let Some(&Def::Value { ty, at: from, block, .. }) = self.defs.get(from as usize) else { return Err(p.bad()) };
            p.wants(ty == p.at(0)? && self.reaches(block, b))?;
            let Some(&Def::Value { at: to, .. }) = self.defs.get(p.at(1)? as usize) else { return Err(p.bad()) };
            moves.push((to, from, self.size(ty)));
        }
        moves.retain(|m| m.0 != m.1);
        // All at once: what one of them sets, another may still want.
        // (What they set lies one after the other, by its number.)
        let mut set: Vec<(u32, u32)> = moves.iter().map(|m| (m.0, m.2)).collect();
        set.sort_unstable();
        let mixed = moves.iter().any(|m| { let k = set.partition_point(|s| s.0 < m.1 + m.2); k > 0 && set[k - 1].0 + set[k - 1].1 > m.1 });
        if mixed {
            for m in &mut moves { let t = self.alloc(m.2)?; self.emit(Step::Copy { to: t, from: m.1, n: m.2 })?; m.1 = t; }
        }
        for (to, from, n) in moves { self.emit(Step::Copy { to, from, n })?; }
        let _ = i;
        self.emit(Step::Jump { to: label })
    }

    /// The last instruction of a block.
    fn end(&mut self, i: Ins, f: usize, b: usize) -> Res {
        let place = |c: &Self, id: u32| match c.defs.get(id as usize) { Some(&Def::Label { block, .. }) => Ok(block), _ => Err(i.bad()) };
        // Straight to a block that has no phis, or by way of the steps that set them.
        let way = |c: &mut Self, to: usize, ways: &mut Vec<(u32, usize)>| {
            let block = &c.funs[f].blocks[to];
            if block.phis.is_empty() { return block.label; }
            if let Some(w) = ways.iter().find(|w| w.1 == to) { return w.0; }
            let l = c.label();
            ways.push((l, to));
            l
        };
        let mut ways = Vec::new();
        match i.op {
            249 => { let to = place(self, i.at(0)?)?; return self.edge(i, f, b, to); }
            250 => {
                let on = self.of(i, i.at(0)?, Kind::Bool, 1)?;
                let (yes, no) = (place(self, i.at(1)?)?, place(self, i.at(2)?)?);
                let to = way(self, no, &mut ways);
                self.emit(Step::Unless { on, to })?;
                self.edge(i, f, b, yes)?;
            }
            251 => {
                let on = self.of(i, i.at(0)?, Kind::Int, 1)?;
                let mut map = Vec::with_capacity(i.w.len());
                for c in i.from(2)?.chunks_exact(2) { let to = place(self, c[1])?; map.extend([c[0], way(self, to, &mut ways)]); }
                let to = place(self, i.at(1)?)?;
                map.push(way(self, to, &mut ways));
                let first = self.map(&map)?;
                self.switches.push((first as usize, map.len()));
                self.emit(Step::Switch { on, first, n: (map.len() / 2) as u32 })?;
            }
            252 | 4416 => { i.wants(self.stage == Stage::Fragment)?; self.out.discards = true; self.emit(Step::Discard)?; }
            253 => { i.wants(self.funs[f].ret == NONE)?; self.emit(Step::Return)?; }
            254 => {
                let (ty, from) = self.value(i, i.at(0)?)?;
                let to = self.funs[f].ret;
                i.wants(to != NONE && ty == self.funs[f].gives)?;
                self.emit(Step::Copy { to, from, n: self.size(ty) })?;
                self.emit(Step::Return)?;
            }
            _ => self.emit(Step::Trap)?,
        }
        for (label, to) in ways { self.bind(label); self.edge(i, f, b, to)?; }
        Ok(())
    }

    fn call(&mut self, i: Ins, from: usize) -> Res {
        let Some(&Def::Fn(f)) = self.defs.get(i.at(2)? as usize) else { return Err(i.bad()) };
        self.wanted(f)?;
        i.wants(i.at(0)? == self.funs[f].gives && i.from(3)?.len() == self.funs[f].takes.len())?;
        if !self.funs[from].calls.contains(&f) { self.funs[from].calls.push(f); }
        for (k, &arg) in i.from(3)?.iter().enumerate() {
            let ((ty, _), to) = (self.funs[f].takes[k], self.funs[f].regs[k]);
            let from = if let Some(&Ty::Ptr { to: of, class }) = self.ty(ty) {
                let p = self.pointer(i, arg)?;
                i.wants(p.to == of && p.class == class && p.place == Place::Regs)?;
                p.at
            } else {
                let (have, at) = self.value(i, arg)?;
                i.wants(have == ty)?;
                at
            };
            self.emit(Step::Copy { to, from, n: self.size(ty).max(1) })?;
        }
        let (label, ret) = (self.funs[f].label, self.funs[f].ret);
        self.emit(Step::Call { to: label })?;
        if ret == NONE { *self.new_id(i, i.at(1)?)? = Def::Fn(usize::MAX); return Ok(()); }
        let to = self.result(i)?;
        self.emit(Step::Copy { to, from: ret, n: self.size(i.at(0)?) })
    }

    // --- Instructions.

    fn instruction(&mut self, i: Ins) -> Res {
        use Kind::{Bool as B, Float as F, Int as I};
        let one = |f, a, b| Some((f, a, b));
        if let Some((f, takes, gives)) = match i.op {
            109 => one(F1::FToU, F, I), 110 => one(F1::FToS, F, I), 111 => one(F1::SToF, I, F), 112 => one(F1::UToF, I, F),
            126 => one(F1::INeg, I, I), 127 => one(F1::FNeg, F, F), 156 => one(F1::IsNan, F, B), 157 => one(F1::IsInf, F, B),
            168 => one(F1::LNot, B, B), 200 => one(F1::Not, I, I), 204 => one(F1::BitReverse, I, I), 205 => one(F1::BitCount, I, I),
            _ => None,
        } { i.len(3)?; return self.one(i, f, takes, gives, i.at(2)?); }
        if let Some((f, takes, gives)) = match i.op {
            128 => Some((F2::IAdd, I, I)), 129 => Some((F2::FAdd, F, F)), 130 => Some((F2::ISub, I, I)), 131 => Some((F2::FSub, F, F)), 132 => Some((F2::IMul, I, I)), 133 => Some((F2::FMul, F, F)),
            134 => Some((F2::UDiv, I, I)), 135 => Some((F2::SDiv, I, I)), 136 => Some((F2::FDiv, F, F)), 137 => Some((F2::UMod, I, I)), 138 => Some((F2::SRem, I, I)), 139 => Some((F2::SMod, I, I)),
            140 => Some((F2::FRem, F, F)), 141 => Some((F2::FMod, F, F)),
            164 => Some((F2::LEq, B, B)), 165 => Some((F2::LNe, B, B)), 166 => Some((F2::LOr, B, B)), 167 => Some((F2::LAnd, B, B)),
            170 => Some((F2::IEq, I, B)), 171 => Some((F2::INe, I, B)), 172 => Some((F2::UGt, I, B)), 173 => Some((F2::SGt, I, B)), 174 => Some((F2::UGe, I, B)), 175 => Some((F2::SGe, I, B)),
            176 => Some((F2::ULt, I, B)), 177 => Some((F2::SLt, I, B)), 178 => Some((F2::ULe, I, B)), 179 => Some((F2::SLe, I, B)),
            180 => Some((F2::FEq, F, B)), 181 => Some((F2::FUEq, F, B)), 182 => Some((F2::FNe, F, B)), 183 => Some((F2::FUNe, F, B)), 184 => Some((F2::FLt, F, B)), 185 => Some((F2::FULt, F, B)),
            186 => Some((F2::FGt, F, B)), 187 => Some((F2::FUGt, F, B)), 188 => Some((F2::FLe, F, B)), 189 => Some((F2::FULe, F, B)), 190 => Some((F2::FGe, F, B)), 191 => Some((F2::FUGe, F, B)),
            194 => Some((F2::Shr, I, I)), 195 => Some((F2::Sar, I, I)), 196 => Some((F2::Shl, I, I)), 197 => Some((F2::Or, I, I)), 198 => Some((F2::Xor, I, I)), 199 => Some((F2::And, I, I)),
            _ => None,
        } { i.len(4)?; return self.two(i, f, takes, gives, i.at(2)?, i.at(3)?); }
        match i.op {
            1 => { let at = self.alloc(self.size(i.at(0)?))?; self.is(i, at) }
            12 => self.glsl(i),
            59 => {
                let ty = i.at(0)?;
                let Some(&Ty::Ptr { class: Class::Function, to }) = self.ty(ty) else { return Err(i.bad()) };
                let n = self.size(to);
                if n == 0 { return Err(i.no()); }
                i.wants(i.at(2)? == 7)?;
                let at = self.alloc(n)?;
                self.emit(match i.w.get(3) {
                    None => Step::Zero { to: at, n },
                    Some(&v) => { let (have, from) = self.value(i, v)?; i.wants(have == to)?; Step::Copy { to: at, from, n } }
                })?;
                let ptr = Ptr { class: Class::Function, to, place: Place::Regs, at: self.word(at)?, known: Some(at), lies: Lies::PLAIN, read: true, write: true };
                let block = self.now();
                *self.new_id(i, i.at(1)?)? = Def::Ptr { ptr, block };
                Ok(())
            }
            61 => self.load(i),
            62 => { let p = self.pointer(i, i.at(0)?)?; let (ty, from) = self.value(i, i.at(1)?)?; i.wants(ty == p.to)?; self.store(i, p, from) }
            63 => {
                let (to, from) = (self.pointer(i, i.at(0)?)?, self.pointer(i, i.at(1)?)?);
                i.wants(to.to == from.to)?;
                let at = self.alloc(self.size(to.to))?;
                self.fetch(i, from, at)?;
                self.store(i, to, at)
            }
            65 | 66 => self.chain(i),
            68 => {
                let p = self.pointer(i, i.at(2)?)?;
                let (Place::Mem(Space::Buffer(buffer)), Some(0), Some(Ty::Struct(m))) = (p.place, p.known, self.ty(p.to)) else { return Err(i.bad()) };
                let k = i.at(3)?;
                let array = *m.get(k as usize).ok_or(i.bad())?;
                i.wants(matches!(self.ty(array), Some(Ty::Open { .. })) && self.shape(i.at(0)?) == Some((I, 1)))?;
                let (offset, stride) = (self.member(i, p.to, k)?.0, self.stride(i, array)?);
                let to = self.result(i)?;
                self.emit(Step::Len { to, buffer, offset, stride })
            }
            77 => {
                let ((ty, from), index) = (self.value(i, i.at(2)?)?, self.of(i, i.at(3)?, I, 1)?);
                let Some(&Ty::Vec { of, n }) = self.ty(ty) else { return Err(i.bad()) };
                i.wants(of == i.at(0)?)?;
                let to = self.result(i)?;
                self.emit(Step::Pick { to, from, index, n })
            }
            78 => {
                let ((ty, a), (part, from), index) = (self.value(i, i.at(2)?)?, self.value(i, i.at(3)?)?, self.of(i, i.at(4)?, I, 1)?);
                let Some(&Ty::Vec { of, n }) = self.ty(ty) else { return Err(i.bad()) };
                i.wants(ty == i.at(0)? && part == of)?;
                let to = self.result(i)?;
                self.emit(Step::Copy { to, from: a, n })?;
                self.emit(Step::Put { to, index, from, n })
            }
            79 => {
                let ((k, n, a), (l, m, b)) = (self.numbers(i, i.at(2)?)?, self.numbers(i, i.at(3)?)?);
                i.wants(k == l && self.shape(i.at(0)?) == Some((k, i.from(4)?.len() as u32)) && i.w.len() > 5)?;
                let mut from = Vec::with_capacity(4);
                for &s in i.from(4)? { from.push(if s < n { a + s } else if s < n + m { b + s - n } else if s == u32::MAX { NONE } else { return Err(i.bad()) }); }
                let at = self.gather(&from)?;
                self.is(i, at)
            }
            80 => {
                let ty = i.at(0)?;
                let mut from = Vec::new();
                if let Some((kind, n)) = self.shape(ty) {
                    for &p in i.from(2)? { let (k, m, at) = self.numbers(i, p)?; i.wants(k == kind)?; from.extend(at..at + m); }
                    i.wants(from.len() == n as usize && n > 1)?;
                } else {
                    i.wants(self.parts(ty) == Some(i.from(2)?.len() as u32))?;
                    for (k, &p) in i.from(2)?.iter().enumerate() { let (t, at) = self.value(i, p)?; i.wants(self.part(ty, k as u32).map(|p| p.0) == Some(t))?; from.extend(at..at + self.size(t)); }
                }
                i.wants(!from.is_empty())?;
                let at = self.gather(&from)?;
                self.is(i, at)
            }
            81 => {
                let (ty, at) = self.value(i, i.at(2)?)?;
                let (ty, off) = self.inner(i, ty, i.from(3)?)?;
                i.wants(ty == i.at(0)?)?;
                self.is(i, at + off)
            }
            82 => {
                let ((part, from), (ty, a)) = (self.value(i, i.at(2)?)?, self.value(i, i.at(3)?)?);
                let (want, off) = self.inner(i, ty, i.from(4)?)?;
                i.wants(ty == i.at(0)? && part == want)?;
                let to = self.result(i)?;
                self.emit(Step::Copy { to, from: a, n: self.size(ty) })?;
                self.emit(Step::Copy { to: to + off, from, n: self.size(part) })
            }
            83 => { let (ty, at) = self.value(i, i.at(2)?)?; i.wants(ty == i.at(0)?)?; self.is(i, at) }
            84 => {
                let (ty, a) = self.value(i, i.at(2)?)?;
                let (Some((cols, rows)), Some(t)) = (self.matrix(ty), self.matrix(i.at(0)?)) else { return Err(i.bad()) };
                i.wants(t == (rows, cols))?;
                let from: Vec<u32> = (0..rows).flat_map(|r| (0..cols).map(move |c| a + c * rows + r)).collect();
                let at = self.gather(&from)?;
                self.is(i, at)
            }
            86 => {
                i.len(4)?;
                let Some(&Ty::Both { image: want }) = self.ty(i.at(0)?) else { return Err(i.bad()) };
                let ((it, image, _), (st, _, sampler)) = (self.loaded(i, i.at(2)?)?, self.loaded(i, i.at(3)?)?);
                i.wants(it == want && matches!(self.ty(st), Some(Ty::Sampler)))?;
                let block = self.now();
                *self.new_id(i, i.at(1)?)? = Def::Loaded { ty: i.at(0)?, image, sampler, block };
                Ok(())
            }
            87 | 88 => {
                let (ty, image, sampler) = self.loaded(i, i.at(2)?)?;
                i.wants(matches!(self.ty(ty), Some(Ty::Both { .. })) && self.shape(i.at(0)?) == Some((F, 4)))?;
                let at = self.of(i, i.at(3)?, F, 2)?;
                let (lod, grad) = if i.op == 87 {
                    // By how much of it is in a pixel, and what is added to that.
                    i.wants(self.stage == Stage::Fragment)?;
                    let more = match i.w.get(4) { None | Some(0) => NONE, Some(1) => self.of(i, i.at(5)?, F, 1)?, _ => return Err(i.no()) };
                    let to = self.alloc(4)?;
                    self.emit(Step::Slope { f: Slope::Both, to, a: at, n: 2 })?;
                    self.out.sized |= 1 << image;
                    (more, to)
                } else {
                    match i.at(4)? {
                        2 => (self.of(i, i.at(5)?, F, 1)?, NONE),
                        4 => { let (x, y) = (self.of(i, i.at(5)?, F, 2)?, self.of(i, i.at(6)?, F, 2)?); (NONE, self.gather(&[x, x + 1, y, y + 1])?) }
                        _ => return Err(i.no()),
                    }
                };
                let to = self.result(i)?;
                self.emit(Step::Sample { to, image, sampler, at, lod, grad })
            }
            95 | 98 => {
                let (ty, image, _) = self.loaded(i, i.at(2)?)?;
                i.wants(self.shape(i.at(0)?) == Some((F, 4)) && matches!(self.ty(ty), Some(Ty::Image { storage, .. }) if *storage == (i.op == 98)))?;
                let at = self.of(i, i.at(3)?, I, 2)?;
                let level = match i.w.get(4) { None | Some(0) => NONE, Some(2) if i.op == 95 => self.of(i, i.at(5)?, I, 1)?, _ => return Err(i.no()) };
                if let Resource::Image { read, .. } = &mut self.out.bindings[image as usize].resource { *read = true; }
                let to = self.result(i)?;
                self.emit(Step::Fetch { to, image, at, level })
            }
            99 => {
                let (ty, image, _) = self.loaded(i, i.at(0)?)?;
                i.wants(matches!(self.ty(ty), Some(Ty::Image { storage: true, .. })))?;
                let (at, from) = (self.of(i, i.at(1)?, I, 2)?, self.of(i, i.at(2)?, F, 4)?);
                if !matches!(i.w.get(3), None | Some(0)) { return Err(i.no()); }
                if let Resource::Image { write, .. } = &mut self.out.bindings[image as usize].resource { *write = true; }
                self.emit(Step::ImageWrite { image, at, from })
            }
            100 => {
                let (ty, image, _) = self.loaded(i, i.at(2)?)?;
                i.wants(matches!(self.ty(ty), Some(&Ty::Both { image }) if image == i.at(0)?))?;
                let block = self.now();
                *self.new_id(i, i.at(1)?)? = Def::Loaded { ty: i.at(0)?, image, sampler: u16::MAX, block };
                Ok(())
            }
            103 | 104 => {
                let (ty, image, _) = self.loaded(i, i.at(2)?)?;
                i.wants(self.shape(i.at(0)?) == Some((I, 2)) && matches!(self.ty(ty), Some(Ty::Image { storage, .. }) if *storage == (i.op == 104)))?;
                let level = if i.op == 103 { self.of(i, i.at(3)?, I, 1)? } else { NONE };
                let to = self.result(i)?;
                self.emit(Step::ImageSize { to, image, level })
            }
            106 => {
                let (ty, image, _) = self.loaded(i, i.at(2)?)?;
                i.wants(self.shape(i.at(0)?) == Some((I, 1)) && matches!(self.ty(ty), Some(Ty::Image { storage: false, .. })))?;
                let to = self.result(i)?;
                self.emit(Step::ImageLevels { to, image })
            }
            124 => {
                let ((k, n, at), to) = (self.numbers(i, i.at(2)?)?, self.shape(i.at(0)?));
                i.wants(k != B && matches!(to, Some((t, m)) if t != B && m == n))?;
                self.is(i, at)
            }
            142 | 143 => {
                let ((ty, a), b) = (self.value(i, i.at(2)?)?, self.of(i, i.at(3)?, F, 1)?);
                i.wants(ty == i.at(0)? && if i.op == 142 { matches!(self.shape(ty), Some((F, 2..))) } else { self.matrix(ty).is_some() })?;
                let to = self.result(i)?;
                self.emit(Step::Two { f: F2::FMul, to, a, b, n: self.size(ty), every: true })
            }
            144..=147 => {
                let ((ta, a), (tb, b)) = (self.value(i, i.at(2)?)?, self.value(i, i.at(3)?)?);
                // As columns and rows: a vector is one column, or one row where it comes first.
                let vector = |t: u32| self.shape(t).filter(|s| s.0 == F && s.1 > 1).map(|s| s.1);
                let (x, y) = match i.op { 144 => (vector(ta).map(|n| (n, 1)), self.matrix(tb)), 145 => (self.matrix(ta), vector(tb).map(|n| (1, n))), 146 => (self.matrix(ta), self.matrix(tb)), _ => (vector(ta).map(|n| (1, n)), vector(tb).map(|n| (n, 1))) };
                let (Some((mid, rows)), Some((cols, rows_b))) = (x, y) else { return Err(i.bad()) };
                i.wants(mid == rows_b)?;
                let gives = i.at(0)?;
                i.wants(match i.op { 144 => vector(gives) == Some(cols), 145 => vector(gives) == Some(rows), _ => self.matrix(gives) == Some((cols, rows)) })?;
                let to = self.result(i)?;
                self.emit(Step::Product { to, a, b, rows: rows as u8, mid: mid as u8, cols: cols as u8 })
            }
            148 => { let (_, n, _) = self.numbers(i, i.at(2)?)?; self.whole(i, Whole::Dot, n, F, &[i.at(2)?, i.at(3)?], (F, 1)) }
            154 | 155 => { let (_, n, _) = self.numbers(i, i.at(2)?)?; self.whole(i, if i.op == 154 { Whole::Any } else { Whole::All }, n, B, &[i.at(2)?], (B, 1)) }
            169 => {
                let ((k, m, on), (ta, a), (tb, b)) = (self.numbers(i, i.at(2)?)?, self.value(i, i.at(3)?)?, self.value(i, i.at(4)?)?);
                let n = self.size(ta);
                i.wants(k == B && ta == i.at(0)? && tb == ta && (m == 1 || self.shape(ta).is_some_and(|s| s.1 == m)))?;
                let to = self.result(i)?;
                self.emit(Step::Select { to, on, a, b, n, each: m > 1 })
            }
            201..=203 => {
                let (ty, a) = self.value(i, i.at(2)?)?;
                let (k, n) = self.shape(ty).ok_or(i.bad())?;
                i.wants(k == I && ty == i.at(0)?)?;
                let put = usize::from(i.op == 201);
                let (offset, count) = (self.of(i, i.at(3 + put)?, I, 1)?, self.of(i, i.at(4 + put)?, I, 1)?);
                let insert = if put == 1 { self.of(i, i.at(3)?, I, n)? } else { 0 };
                let to = self.result(i)?;
                self.emit(if put == 1 { Step::PutBits { to, a, insert, offset, count, n } } else { Step::Bits { to, a, offset, count, n, signed: i.op == 202 } })
            }
            // (Fine or coarse: the finest that there is.)
            207..=215 => {
                let (k, n, a) = self.numbers(i, i.at(2)?)?;
                i.wants(k == F && self.shape(i.at(0)?) == Some((F, n)))?;
                if self.stage != Stage::Fragment { return Err(i.no()); }
                self.out.slopes = true;
                let to = self.result(i)?;
                self.emit(Step::Slope { f: [Slope::X, Slope::Y, Slope::Width][(i.op - 207) as usize % 3], to, a, n })
            }
            224 => {
                i.len(3)?;
                if self.stage != Stage::Compute || self.integer(i.at(0)?) != Some(2) { return Err(i.no()); }
                for &s in i.from(1)? { i.wants(self.integer(s).is_some())?; }
                self.out.barriers = true;
                self.emit(Step::Barrier)
            }
            // Everything is written in order already.
            225 => { i.len(2)?; for &s in i.w { i.wants(self.integer(s).is_some())?; } Ok(()) }
            227..=230 | 232..=242 => self.atomic(i),
            400 => {
                let (ty, at) = self.value(i, i.at(2)?)?;
                i.wants(self.alike(ty, i.at(0)?)?)?;
                self.is(i, at)
            }
            _ => Err(i.no()),
        }
    }

    /// The part of a value that `path` leads to: its type, and its first word.
    fn inner(&self, i: Ins, mut ty: u32, path: &[u32]) -> Res<(u32, u32)> {
        let mut off = 0;
        for &k in path { let (t, o) = self.part(ty, k).ok_or(i.bad())?; ty = t; off += o; }
        Ok((ty, off))
    }
    /// Whether two types hold the same, but for how they lie in buffers.
    fn alike(&self, a: u32, b: u32) -> Res<bool> {
        self.spend(1)?;
        if a == b { return Ok(self.size(a) > 0); }
        match (self.ty(a), self.ty(b)) {
            (Some(Ty::Array { of: x, n }), Some(Ty::Array { of: y, n: m })) => Ok(n == m && self.alike(*x, *y)?),
            (Some(Ty::Struct(x)), Some(Ty::Struct(y))) if self.size(a) > 0 && x.len() == y.len() => { for (&x, &y) in x.iter().zip(y) { if !self.alike(x, y)? { return Ok(false); } } Ok(true) }
            _ => Ok(false),
        }
    }

    fn one(&mut self, i: Ins, f: F1, takes: Kind, gives: Kind, a: u32) -> Res {
        let (k, n, a) = self.numbers(i, a)?;
        i.wants(k == takes && self.shape(i.at(0)?) == Some((gives, n)))?;
        let to = self.result(i)?;
        self.emit(Step::One { f, to, a, n })
    }
    fn two(&mut self, i: Ins, f: F2, takes: Kind, gives: Kind, a: u32, b: u32) -> Res {
        let (k, n, a) = self.numbers(i, a)?;
        let b = self.of(i, b, takes, n)?;
        i.wants(k == takes && self.shape(i.at(0)?) == Some((gives, n)))?;
        let to = self.result(i)?;
        self.emit(Step::Two { f, to, a, b, n, every: false })
    }
    fn whole(&mut self, i: Ins, f: Whole, n: u32, takes: Kind, args: &[u32], gives: (Kind, u32)) -> Res {
        let mut r = [0; 3];
        for (r, &a) in r.iter_mut().zip(args) { *r = self.of(i, a, takes, n)?; }
        i.wants(self.shape(i.at(0)?) == Some(gives))?;
        let to = self.result(i)?;
        self.emit(Step::Whole { f, to, a: r[0], b: r[1], c: r[2], n })
    }

    /// The type, image and sampler of a loaded handle.
    fn loaded(&self, i: Ins, id: u32) -> Res<(u32, u16, u16)> {
        match self.defs.get(id as usize) { Some(&Def::Loaded { ty, image, sampler, block }) if self.sees(block) => Ok((ty, image, sampler)), _ => Err(i.bad()) }
    }

    fn load(&mut self, i: Ins) -> Res {
        let (ty, id, from) = (i.at(0)?, i.at(1)?, i.at(2)?);
        if let Some(&Def::Var(n)) = self.defs.get(from as usize) { self.variable(i, from, n)?; }
        if let Some(&Def::Handle { ty: have, binding }) = self.defs.get(from as usize) {
            i.wants(ty == have)?;
            let block = self.now();
            *self.new_id(i, id)? = Def::Loaded { ty, image: binding, sampler: binding, block };
            return Ok(());
        }
        let p = self.pointer(i, from)?;
        i.wants(p.to == ty && p.read)?;
        // An input does not change while the shader runs.
        if let (Class::Input, Some(at)) = (p.class, p.known) { return self.is(i, at); }
        let to = self.result(i)?;
        self.fetch(i, p, to)
    }
    /// The words of a `ty` as they lie at a pointer's place.
    fn lie(&mut self, i: Ins, p: Ptr) -> Res<u32> {
        if p.place == Place::Mem(Space::Shared) { return Ok(NONE); }
        if self.size(p.to) > MAX_VALUE { return Err(Error::Limit); }
        let mut map = Vec::new();
        self.layout(i, p.to, 0, p.lies, &mut map)?;
        if map.iter().enumerate().all(|(k, &o)| o == 4 * k as u32) { return Ok(NONE); }
        self.map(&map)
    }
    fn fetch(&mut self, i: Ins, p: Ptr, to: u32) -> Res {
        i.wants(p.read && self.size(p.to) > 0)?;
        let n = self.size(p.to);
        let step = match (p.place, p.known) {
            (Place::Regs, Some(from)) => Step::Copy { to, from, n },
            (Place::Regs, None) => Step::Read { to, at: p.at, n },
            (Place::Mem(space), _) => Step::Load { to, space, at: p.at, map: self.lie(i, p)?, n },
        };
        self.emit(step)
    }
    fn store(&mut self, i: Ins, p: Ptr, from: u32) -> Res {
        i.wants(p.write && p.class != Class::Input && self.size(p.to) > 0)?;
        self.writes(p);
        let n = self.size(p.to);
        let step = match (p.place, p.known) {
            (Place::Regs, Some(to)) => Step::Copy { to, from, n },
            (Place::Regs, None) => Step::Write { at: p.at, from, n },
            (Place::Mem(space), _) => Step::Store { space, at: p.at, from, map: self.lie(i, p)?, n },
        };
        self.emit(step)
    }
    fn writes(&mut self, p: Ptr) {
        if let Place::Mem(Space::Buffer(b)) = p.place { if let Resource::Storage { write, .. } = &mut self.out.bindings[b as usize].resource { *write = true; } }
    }

    fn chain(&mut self, i: Ins) -> Res {
        let (gives, id) = (i.at(0)?, i.at(1)?);
        let mut p = self.pointer(i, i.at(2)?)?;
        let buffer = matches!(p.place, Place::Mem(Space::Buffer(_) | Space::Push));
        let unit = if p.place == Place::Regs { 1 } else { 4 };
        let mut add = 0u32;
        for &index in i.from(3)? {
            let at = self.of(i, index, Kind::Int, 1)?;
            let known = self.integer(index);
            let (of, len, stride) = match self.ty(p.to).ok_or(i.bad())? {
                Ty::Struct(m) => {
                    let k = known.ok_or(i.bad())?;
                    let to = *m.get(k as usize).ok_or(i.bad())?;
                    let off = if buffer { let (o, m) = self.member(i, p.to, k)?; p.lies = Lies::of(m); o } else { unit * self.part(p.to, k).ok_or(i.bad())?.1 };
                    (p.to, add) = (to, add.checked_add(off).ok_or(Error::Limit)?);
                    continue;
                }
                &Ty::Vec { of, n } => (of, n, if buffer { core::mem::replace(&mut p.lies, Lies::PLAIN).apart } else { unit }),
                &Ty::Mat { of, n } => (of, n, if buffer { let (lies, stride) = p.lies.matrix.ok_or(i.bad())?.column(); p.lies = lies; stride } else { unit * self.size(of) }),
                &Ty::Array { of, n } => (of, n, if buffer { self.stride(i, p.to)? } else { unit * self.size(of) }),
                &Ty::Open { of } => (of, u32::MAX, self.stride(i, p.to)?),
                _ => return Err(i.bad()),
            };
            p.to = of;
            if let Some(k) = known { add = k.min(len - 1).checked_mul(stride).and_then(|o| add.checked_add(o)).ok_or(Error::Limit)?; continue; }
            if let Some(base) = p.known.take() { p.at = self.word(base.checked_add(add).ok_or(Error::Limit)?)?; add = 0; }
            let to = self.alloc(1)?;
            self.emit(Step::At { to, base: p.at, index: at, len, stride })?;
            p.at = to;
        }
        if add > 0 {
            if let Some(base) = &mut p.known { *base = base.checked_add(add).ok_or(Error::Limit)?; let k = *base; p.at = self.word(k)?; }
            else { let to = self.alloc(1)?; self.emit(Step::Offset { to, base: p.at, add })?; p.at = to; }
        }
        i.wants(matches!(self.ty(gives), Some(&Ty::Ptr { class, to }) if class == p.class && to == p.to))?;
        let block = self.now();
        *self.new_id(i, id)? = Def::Ptr { ptr: p, block };
        Ok(())
    }

    fn atomic(&mut self, i: Ins) -> Res {
        let store = i.op == 228;
        let (ptr, first) = if store { (i.at(0)?, 1) } else { (i.at(2)?, 3) };
        let p = self.pointer(i, ptr)?;
        let Place::Mem(space) = p.place else { return Err(i.no()) };
        let (kind, n) = self.shape(p.to).ok_or(i.bad())?;
        i.wants(n == 1 && (kind == Kind::Int || kind == Kind::Float && matches!(i.op, 227..=229)) && (store || i.at(0)? == p.to) && p.read && (p.write || i.op == 227))?;
        // How far it must be seen, and in what order: everybody sees everything at once.
        let orders = if i.op == 230 { 3 } else { 2 };
        for k in 0..orders { i.wants(self.integer(i.at(first + k)?).is_some())?; }
        let mut args = i.from(first + orders)?.iter();
        let mut arg = |c: &Self| -> Res<u32> { let (ty, at) = c.value(i, *args.next().ok_or(i.bad())?)?; i.wants(ty == p.to)?; Ok(at) };
        let (f, value, expect) = match i.op {
            227 => (Atomic::Load, NONE, NONE),
            228 => (Atomic::Store, arg(self)?, NONE),
            229 => (Atomic::Swap, arg(self)?, NONE),
            230 => { let v = arg(self)?; (Atomic::CompareSwap, v, arg(self)?) }
            232 => (Atomic::Add, self.word(1)?, NONE),
            233 => (Atomic::Sub, self.word(1)?, NONE),
            234 => (Atomic::Add, arg(self)?, NONE),
            235 => (Atomic::Sub, arg(self)?, NONE),
            236 => (Atomic::SMin, arg(self)?, NONE),
            237 => (Atomic::UMin, arg(self)?, NONE),
            238 => (Atomic::SMax, arg(self)?, NONE),
            239 => (Atomic::UMax, arg(self)?, NONE),
            240 => (Atomic::And, arg(self)?, NONE),
            241 => (Atomic::Or, arg(self)?, NONE),
            _ => (Atomic::Xor, arg(self)?, NONE),
        };
        if i.op != 227 { self.writes(p); }
        let to = if store { NONE } else { self.result(i)? };
        self.emit(Step::Atomic { f, to, space, at: p.at, value, expect })
    }

    fn glsl(&mut self, i: Ins) -> Res {
        use Kind::{Float as F, Int as I};
        i.wants(matches!(self.defs.get(i.at(2)? as usize), Some(Def::Glsl)))?;
        let (what, args) = (i.at(3)?, i.from(4)?);
        let one = |f, k| Some((f, k));
        if let Some((f, k)) = match what {
            1 => one(F1::Round, F), 2 => one(F1::RoundEven, F), 3 => one(F1::Trunc, F), 4 => one(F1::FAbs, F), 5 => one(F1::SAbs, I), 6 => one(F1::FSign, F), 7 => one(F1::SSign, I),
            8 => one(F1::Floor, F), 9 => one(F1::Ceil, F), 10 => one(F1::Fract, F), 11 => one(F1::Radians, F), 12 => one(F1::Degrees, F), 13 => one(F1::Sin, F), 14 => one(F1::Cos, F),
            15 => one(F1::Tan, F), 16 => one(F1::Asin, F), 17 => one(F1::Acos, F), 18 => one(F1::Atan, F), 19 => one(F1::Sinh, F), 20 => one(F1::Cosh, F), 21 => one(F1::Tanh, F),
            22 => one(F1::Asinh, F), 23 => one(F1::Acosh, F), 24 => one(F1::Atanh, F), 27 => one(F1::Exp, F), 28 => one(F1::Log, F), 29 => one(F1::Exp2, F), 30 => one(F1::Log2, F),
            31 => one(F1::Sqrt, F), 32 => one(F1::InverseSqrt, F), 73 => one(F1::FindILsb, I), 74 => one(F1::FindSMsb, I), 75 => one(F1::FindUMsb, I),
            _ => None,
        } { i.wants(args.len() == 1)?; return self.one(i, f, k, k, args[0]); }
        if let Some((f, k)) = match what {
            25 => Some((F2::Atan2, F)), 26 => Some((F2::Pow, F)), 37 | 79 => Some((F2::FMin, F)), 38 => Some((F2::UMin, I)), 39 => Some((F2::SMin, I)), 40 | 80 => Some((F2::FMax, F)),
            41 => Some((F2::UMax, I)), 42 => Some((F2::SMax, I)), 48 => Some((F2::Step, F)),
            _ => None,
        } { i.wants(args.len() == 2)?; return self.two(i, f, k, k, args[0], args[1]); }
        if let Some((f, k)) = match what { 43 | 81 => Some((F3::FClamp, F)), 44 => Some((F3::UClamp, I)), 45 => Some((F3::SClamp, I)), 46 => Some((F3::Mix, F)), 49 => Some((F3::SmoothStep, F)), 50 => Some((F3::Fma, F)), _ => None } {
            i.wants(args.len() == 3)?;
            let (kind, n, a) = self.numbers(i, args[0])?;
            let (b, c) = (self.of(i, args[1], k, n)?, self.of(i, args[2], k, n)?);
            i.wants(kind == k && self.shape(i.at(0)?) == Some((k, n)))?;
            let to = self.result(i)?;
            return self.emit(Step::Three { f, to, a, b, c, n });
        }
        let n = self.numbers(i, *args.first().ok_or(i.bad())?)?.1;
        let (f, count, takes, gives) = match what {
            53 => {
                i.wants(args.len() == 2)?;
                let (a, b) = (self.of(i, args[0], F, n)?, self.of(i, args[1], I, n)?);
                i.wants(self.shape(i.at(0)?) == Some((F, n)))?;
                let to = self.result(i)?;
                return self.emit(Step::Two { f: F2::Ldexp, to, a, b, n, every: false });
            }
            55 => { i.wants(n == 4)?; (Whole::PackUnorm4, 1, F, (I, 1)) }
            64 => { i.wants(n == 1)?; (Whole::UnpackUnorm4, 1, I, (F, 4)) }
            66 => (Whole::Length, 1, F, (F, 1)),
            67 => (Whole::Distance, 2, F, (F, 1)),
            68 => { i.wants(n == 3)?; (Whole::Cross, 2, F, (F, 3)) }
            69 => (Whole::Normalize, 1, F, (F, n)),
            70 => (Whole::FaceForward, 3, F, (F, n)),
            71 => (Whole::Reflect, 2, F, (F, n)),
            72 => {
                i.wants(args.len() == 3 && self.shape(i.at(0)?) == Some((F, n)))?;
                let (a, b, c) = (self.of(i, args[0], F, n)?, self.of(i, args[1], F, n)?, self.of(i, args[2], F, 1)?);
                let to = self.result(i)?;
                return self.emit(Step::Whole { f: Whole::Refract, to, a, b, c, n });
            }
            _ => return Err(i.no()),
        };
        i.wants(args.len() == count)?;
        self.whole(i, f, n, takes, args, gives)
    }

    /// Places for the labels, and the shader.
    fn finish(mut self) -> Res<Shader> {
        if self.out.barriers && self.out.start.len() * self.out.group.iter().product::<u32>() as usize > MAX_WAITING { return Err(Error::Limit); }
        for &(first, n) in &self.switches {
            for k in (1..n - 1).step_by(2).chain([n - 1]) { let w = &mut self.out.maps[first + k]; *w = self.labels[*w as usize]; }
        }
        for s in &mut self.out.steps {
            if let Step::Jump { to } | Step::Unless { to, .. } | Step::Call { to } = s { *to = self.labels[*to as usize]; }
        }
        self.out.inputs.sort_by_key(|p| (p.location, p.component));
        self.out.outputs.sort_by_key(|p| (p.location, p.component));
        Ok(self.out)
    }
}
