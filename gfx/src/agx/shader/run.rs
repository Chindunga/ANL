//! Carries out the steps `check` made of a shader.
//!
//! Every value has its own registers, 32 bits each, for as long as the shader runs: a function cannot call itself, so each
//! needs its registers only once. `check` has seen to it that a step's registers are there. What a program can choose while it
//! runs is held here: an index past the end of an array takes its last element, a buffer read outside gives 0, a write outside
//! does nothing, and `fuel` ends what does not end by itself.
use super::Shader;
use alloc::vec::Vec;

/// No register: a word that is 0, or an operand that is not there.
pub(in crate::agx) const NONE: u32 = u32::MAX;

/// Memory outside the registers. Addresses are in bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::agx) enum Space { Buffer(u16), Push, Shared }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::agx) enum F1 {
    INeg, FNeg, Not, LNot, BitCount, BitReverse, FToU, FToS, SToF, UToF, IsNan, IsInf,
    Round, RoundEven, Trunc, FAbs, SAbs, FSign, SSign, Floor, Ceil, Fract, Radians, Degrees,
    Sin, Cos, Tan, Asin, Acos, Atan, Sinh, Cosh, Tanh, Asinh, Acosh, Atanh, Exp, Log, Exp2, Log2, Sqrt, InverseSqrt,
    FindILsb, FindSMsb, FindUMsb,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::agx) enum F2 {
    IAdd, FAdd, ISub, FSub, IMul, FMul, UDiv, SDiv, FDiv, UMod, SRem, SMod, FRem, FMod,
    LEq, LNe, LOr, LAnd, IEq, INe, UGt, SGt, UGe, SGe, ULt, SLt, ULe, SLe,
    FEq, FUEq, FNe, FUNe, FLt, FULt, FGt, FUGt, FLe, FULe, FGe, FUGe,
    Shr, Sar, Shl, Or, Xor, And, Atan2, Pow, FMin, UMin, SMin, FMax, UMax, SMax, Step, Ldexp,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::agx) enum F3 { FClamp, UClamp, SClamp, Mix, SmoothStep, Fma }
/// What takes whole vectors.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::agx) enum Whole { Dot, Length, Distance, Normalize, Cross, FaceForward, Reflect, Refract, Any, All, PackUnorm4, UnpackUnorm4 }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::agx) enum Atomic { Load, Store, Swap, CompareSwap, Add, Sub, SMin, UMin, SMax, UMax, And, Or, Xor }

/// How a value changes from one pixel to the next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::agx) enum Slope { X, Y, /** Both, without their signs, together. */ Width,
    /// All of X, then all of Y, of a place in a texture: only for those who draw four pixels at a time. For others the texture has one size, and
    /// it does not matter how much of it is in a pixel.
    Both }

/// Registers are named by their number; `n` is how many words in a row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::agx) enum Step {
    Copy { to: u32, from: u32, n: u32 },
    Zero { to: u32, n: u32 },
    /// Each word from the register `maps[map + i]`, or 0 where that is [`NONE`].
    Gather { to: u32, map: u32, n: u32 },
    One { f: F1, to: u32, a: u32, n: u32 },
    /// `every`: `b` is a single number for all of `a`.
    Two { f: F2, to: u32, a: u32, b: u32, n: u32, every: bool },
    Three { f: F3, to: u32, a: u32, b: u32, c: u32, n: u32 },
    Whole { f: Whole, to: u32, a: u32, b: u32, c: u32, n: u32 },
    /// `each`: a condition for every word.
    Select { to: u32, on: u32, a: u32, b: u32, n: u32, each: bool },
    /// `a` has `mid` columns of `rows`, `b` has `cols` of `mid`; so do vectors, with one column or one row.
    Product { to: u32, a: u32, b: u32, rows: u8, mid: u8, cols: u8 },
    /// The bits `offset..offset + count` of `a`; `signed`: the highest of them fills the rest.
    Bits { to: u32, a: u32, offset: u32, count: u32, n: u32, signed: bool },
    PutBits { to: u32, a: u32, insert: u32, offset: u32, count: u32, n: u32 },
    /// An address: `base`, plus `stride` for each of `index`, which is held below `len`. `base` is a register.
    At { to: u32, base: u32, index: u32, len: u32, stride: u32 },
    /// An address: `base` plus `add`.
    Offset { to: u32, base: u32, add: u32 },
    /// Registers whose number is in the register `at`.
    Read { to: u32, at: u32, n: u32 },
    Write { at: u32, from: u32, n: u32 },
    /// One word of `n` from `from` on.
    Pick { to: u32, from: u32, index: u32, n: u32 },
    Put { to: u32, index: u32, from: u32, n: u32 },
    /// `map`: `maps[map + i]` is where word `i` is from the address on, in bytes; [`NONE`]: one after the other.
    Load { to: u32, space: Space, at: u32, map: u32, n: u32 },
    Store { space: Space, at: u32, from: u32, map: u32, n: u32 },
    Atomic { f: Atomic, to: u32, space: Space, at: u32, value: u32, expect: u32 },
    /// How many elements of `stride` bytes a buffer has after `offset`.
    Len { to: u32, buffer: u16, offset: u32, stride: u32 },
    /// `grad`: where the slopes of the place are, two for X and two for Y, or [`NONE`]. `lod`: which size of the texture, or how much is added to what
    /// the slopes say.
    Sample { to: u32, image: u16, sampler: u16, at: u32, lod: u32, grad: u32 },
    /// One pixel by its place. `level`: a register, or [`NONE`] for 0.
    Fetch { to: u32, image: u16, at: u32, level: u32 },
    ImageWrite { image: u16, at: u32, from: u32 },
    /// `level` as above.
    ImageSize { to: u32, image: u16, level: u32 },
    ImageLevels { to: u32, image: u16 },
    Jump { to: u32 },
    Unless { on: u32, to: u32 },
    /// `maps[first..]` has `n` pairs of a value and where to go on; the last word after them is where to go otherwise.
    Switch { on: u32, first: u32, n: u32 },
    Call { to: u32 },
    Return,
    Discard,
    Barrier,
    /// `n` is four at most.
    Slope { f: Slope, to: u32, a: u32, n: u32 },
    /// What the shader promised cannot be reached.
    Trap,
}

/// Why a shader did not come to its end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    /// It took more steps than it was given.
    Fuel,
    /// It reached a place that it said cannot be reached.
    Unreachable,
    /// Invocations of a group ended without having met at the same barriers.
    Barrier,
}

/// How far an invocation got.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::agx) enum Stop { End, Discard, Barrier, /** The same step of the pixels next to this one is needed: see [`Machine::slopes`]. */ Slope }

/// What a shader sees outside its registers. Resources go by their number in [`Shader::bindings`].
pub(in crate::agx) trait World {
    fn buffer(&self, i: u16) -> &[u8];
    /// `None`: it may only be read.
    fn buffer_mut(&mut self, i: u16) -> Option<&mut [u8]>;
    fn push(&self) -> &[u8];
    fn shared(&mut self) -> &mut [u8];
    /// `grad`: how much the place changes to the next pixel in each direction, x and y each; `lod` is added to the level that this makes. `None`: `lod`
    /// is the level.
    fn sample(&self, image: u16, sampler: u16, at: [f32; 2], lod: f32, grad: Option<[f32; 4]>) -> [f32; 4];
    /// `None` outside the image.
    fn pixel(&self, image: u16, at: [i32; 2], level: u32) -> Option<[f32; 4]>;
    fn set_pixel(&mut self, image: u16, at: [i32; 2], v: [f32; 4]);
    /// Of a level it does not have: nothing.
    fn image_size(&self, image: u16, level: u32) -> [u32; 2];
    fn image_levels(&self, image: u16) -> u32;
}

/// One invocation: its registers, and where it is.
pub(in crate::agx) struct Machine { pub regs: Vec<u32>, at: usize, calls: Vec<u32>, /** It is one of four pixels that go together. */ pub fours: bool }

fn f(v: u32) -> f32 { f32::from_bits(v) }

impl Machine {
    /// `None`: no memory.
    pub fn new(s: &Shader) -> Option<Self> {
        let mut regs = Vec::new();
        regs.try_reserve_exact(s.start.len()).ok()?;
        regs.extend_from_slice(&s.start);
        let mut calls = Vec::new();
        calls.try_reserve_exact(super::check::MAX_DEPTH).ok()?;
        Some(Self { regs, at: 0, calls, fours: false })
    }

    /// To the beginning again. Values and constants stay as they are: every value is made before it is used, and the steps at
    /// the beginning set the variables.
    pub fn again(&mut self) { self.at = 0; self.calls.clear(); }

    pub fn put<const N: usize>(&mut self, at: u32, v: [u32; N]) { self.regs[at as usize..][..N].copy_from_slice(&v); }
    pub fn put_f<const N: usize>(&mut self, at: u32, v: [f32; N]) { self.put(at, v.map(f32::to_bits)); }
    pub fn get_f<const N: usize>(&self, at: u32) -> [f32; N] { core::array::from_fn(|i| f(self.regs[at as usize + i])) }

    /// Goes on until the shader ends or waits. `fuel` is what is left of its steps.
    pub fn run(&mut self, s: &Shader, world: &mut impl World, fuel: &mut u64) -> Result<Stop, Fault> {
        let r = &mut self.regs[..];
        let mut at = self.at;
        loop {
            if *fuel == 0 { return Err(Fault::Fuel); }
            *fuel -= 1;
            let step = s.steps[at];
            at += 1;
            match step {
                Step::Copy { to, from, n } => { r.copy_within(from as usize..(from + n) as usize, to as usize); *fuel = fuel.saturating_sub(u64::from(n / 8)); }
                Step::Zero { to, n } => { r[to as usize..(to + n) as usize].fill(0); *fuel = fuel.saturating_sub(u64::from(n / 8)); }
                Step::Gather { to, map, n } => {
                    *fuel = fuel.saturating_sub(u64::from(n / 4));
                    // (The words may come from where others go: only a value of its own is ever the target, never a source.)
                    for (i, &from) in s.maps[map as usize..][..n as usize].iter().enumerate() { r[to as usize + i] = if from == NONE { 0 } else { r[from as usize] }; }
                }
                Step::One { f, to, a, n } => for i in 0..n as usize { r[to as usize + i] = one(f, r[a as usize + i]); },
                Step::Two { f, to, a, b, n, every } => for i in 0..n as usize { r[to as usize + i] = two(f, r[a as usize + i], r[b as usize + if every { 0 } else { i }]); },
                Step::Three { f, to, a, b, c, n } => for i in 0..n as usize { r[to as usize + i] = three(f, r[a as usize + i], r[b as usize + i], r[c as usize + i]); },
                Step::Whole { f, to, a, b, c, n } => whole(r, f, to as usize, [a, b, c], n as usize),
                Step::Select { to, on, a, b, n, each } => for i in 0..n as usize {
                    let from = if r[on as usize + if each { i } else { 0 }] != 0 { a } else { b };
                    r[to as usize + i] = r[from as usize + i];
                },
                Step::Product { to, a, b, rows, mid, cols } => {
                    let (rows, mid) = (rows as usize, mid as usize);
                    for col in 0..cols as usize { for row in 0..rows {
                        let mut sum = f(r[a as usize + row]) * f(r[b as usize + col * mid]);
                        for k in 1..mid { sum += f(r[a as usize + k * rows + row]) * f(r[b as usize + col * mid + k]); }
                        r[to as usize + col * rows + row] = sum.to_bits();
                    } }
                }
                Step::Bits { to, a, offset, count, n, signed } => for i in 0..n as usize {
                    let (offset, count) = (r[offset as usize].min(32), r[count as usize]);
                    let count = count.min(32 - offset);
                    let v = r[a as usize + i];
                    r[to as usize + i] = if count == 0 { 0 } else {
                        let up = v << (32 - offset - count);
                        if signed { ((up as i32) >> (32 - count)) as u32 } else { up >> (32 - count) }
                    };
                },
                Step::PutBits { to, a, insert, offset, count, n } => for i in 0..n as usize {
                    let (offset, count) = (r[offset as usize].min(32), r[count as usize]);
                    let count = count.min(32 - offset);
                    let mask = if count == 0 { 0 } else { (u32::MAX >> (32 - count)) << offset };
                    let ins = if offset > 31 { 0 } else { r[insert as usize + i] << offset };
                    r[to as usize + i] = r[a as usize + i] & !mask | ins & mask;
                },
                Step::At { to, base, index, len, stride } => {
                    let i = r[index as usize].min(len - 1);
                    // (An address that does not fit is outside every buffer; registers never come near it.)
                    r[to as usize] = i.checked_mul(stride).and_then(|o| o.checked_add(r[base as usize])).unwrap_or(u32::MAX & !3);
                }
                Step::Offset { to, base, add } => r[to as usize] = r[base as usize].checked_add(add).unwrap_or(u32::MAX & !3),
                Step::Read { to, at, n } => { let from = r[at as usize] as usize; r.copy_within(from..from + n as usize, to as usize); }
                Step::Write { at, from, n } => { let to = r[at as usize] as usize; r.copy_within(from as usize..(from + n) as usize, to); }
                Step::Pick { to, from, index, n } => r[to as usize] = r[(from + r[index as usize].min(n - 1)) as usize],
                Step::Put { to, index, from, n } => { let i = r[index as usize].min(n - 1); r[(to + i) as usize] = r[from as usize]; }
                Step::Load { to, space, at, map, n } => {
                    *fuel = fuel.saturating_sub(u64::from(n / 4));
                    let from = r[at as usize];
                    let mem: &[u8] = match space { Space::Buffer(i) => world.buffer(i), Space::Push => world.push(), Space::Shared => world.shared() };
                    for i in 0..n { r[(to + i) as usize] = load(mem, address(s, from, map, i)); }
                }
                Step::Store { space, at, from, map, n } => {
                    *fuel = fuel.saturating_sub(u64::from(n / 4));
                    let to = r[at as usize];
                    let mem = match space { Space::Buffer(i) => world.buffer_mut(i), Space::Push => None, Space::Shared => Some(world.shared()) };
                    if let Some(mem) = mem { for i in 0..n { store(mem, address(s, to, map, i), r[(from + i) as usize]); } }
                }
                Step::Atomic { f, to, space, at, value, expect } => {
                    let place = Some(r[at as usize]);
                    let mem = match space { Space::Buffer(i) => world.buffer_mut(i), Space::Push => None, Space::Shared => Some(world.shared()) };
                    let old = mem.as_deref().map_or(0, |m| load(m, place));
                    let v = if value == NONE { 0 } else { r[value as usize] };
                    let new = match f {
                        Atomic::Load => None,
                        Atomic::Store | Atomic::Swap => Some(v),
                        Atomic::CompareSwap => (old == r[expect as usize]).then_some(v),
                        Atomic::Add => Some(old.wrapping_add(v)),
                        Atomic::Sub => Some(old.wrapping_sub(v)),
                        Atomic::SMin => Some((old as i32).min(v as i32) as u32),
                        Atomic::UMin => Some(old.min(v)),
                        Atomic::SMax => Some((old as i32).max(v as i32) as u32),
                        Atomic::UMax => Some(old.max(v)),
                        Atomic::And => Some(old & v),
                        Atomic::Or => Some(old | v),
                        Atomic::Xor => Some(old ^ v),
                    };
                    if let (Some(mem), Some(new)) = (mem, new) { store(mem, place, new); }
                    if to != NONE { r[to as usize] = old; }
                }
                Step::Len { to, buffer, offset, stride } => r[to as usize] = (world.buffer(buffer).len() as u32).saturating_sub(offset) / stride,
                Step::Sample { to, image, sampler, at, lod, grad } => {
                    let lod = if lod == NONE { 0.0 } else { f(r[lod as usize]) };
                    let grad = (grad != NONE).then(|| core::array::from_fn(|i| f(r[grad as usize + i])));
                    let v = world.sample(image, sampler, [f(r[at as usize]), f(r[at as usize + 1])], lod, grad);
                    *fuel = fuel.saturating_sub(8);
                    for (i, v) in v.into_iter().enumerate() { r[to as usize + i] = v.to_bits(); }
                }
                Step::Fetch { to, image, at, level } => {
                    let level = if level == NONE { 0 } else { r[level as usize] };
                    let v = world.pixel(image, [r[at as usize] as i32, r[at as usize + 1] as i32], level).unwrap_or_default();
                    for (i, v) in v.into_iter().enumerate() { r[to as usize + i] = v.to_bits(); }
                }
                Step::ImageWrite { image, at, from } => world.set_pixel(image, [r[at as usize] as i32, r[at as usize + 1] as i32], core::array::from_fn(|i| f(r[from as usize + i]))),
                Step::ImageLevels { to, image } => r[to as usize] = world.image_levels(image),
                Step::ImageSize { to, image, level } => { let v = world.image_size(image, if level == NONE { 0 } else { r[level as usize] }); r[to as usize..][..2].copy_from_slice(&v); }
                Step::Jump { to } => at = to as usize,
                Step::Unless { on, to } => if r[on as usize] == 0 { at = to as usize; },
                Step::Switch { on, first, n } => {
                    let (cases, rest) = s.maps[first as usize..].split_at(2 * n as usize);
                    *fuel = fuel.saturating_sub(u64::from(n / 4));
                    at = cases.chunks_exact(2).find(|c| c[0] == r[on as usize]).map_or(rest[0], |c| c[1]) as usize;
                }
                Step::Call { to } => { self.calls.push(at as u32); at = to as usize; }
                Step::Return => match self.calls.pop() { Some(back) => at = back as usize, None => return Ok(Stop::End) },
                Step::Discard => return Ok(Stop::Discard),
                Step::Barrier => { self.at = at; return Ok(Stop::Barrier); }
                Step::Slope { f: Slope::Both, .. } if !self.fours => {}
                Step::Slope { .. } => { self.at = at; return Ok(Stop::Slope); }
                Step::Trap => return Err(Fault::Unreachable),
            }
        }
    }

    /// Gives four pixels, two next to two, the slopes that they wait for. One that has come to its end, or waits elsewhere, has nothing to
    /// compare with: towards it there is no slope.
    pub fn slopes(four: &mut [Self; 4], s: &Shader, stops: [Stop; 4]) {
        let at = core::array::from_fn::<_, 4, _>(|i| (stops[i] == Stop::Slope).then(|| four[i].at));
        let mut found = [[0u32; 4]; 4];
        for (i, out) in found.iter_mut().enumerate() {
            let Some(Step::Slope { f: way, a, n, .. }) = at[i].map(|at| s.steps[at - 1]) else { continue };
            let step = |i: usize, bit: usize, v: usize| {
                let (from, to) = (i & !bit, i | bit);
                if at[from] == at[to] { f(four[to].regs[a as usize + v]) - f(four[from].regs[a as usize + v]) } else { 0.0 }
            };
            if way == Slope::Both {
                // The same for all four, as GPUs have it, so that they see the same size of a texture: from the first and those next to it, if they are here.
                let of = |bit: usize| if at[0] == at[i] && at[bit] == at[i] { 0 } else { i };
                *out = [step(of(1), 1, 0), step(of(1), 1, 1), step(of(2), 2, 0), step(of(2), 2, 1)].map(f32::to_bits);
                continue;
            }
            for (v, o) in out.iter_mut().enumerate().take(n as usize) {
                *o = match way { Slope::Both => 0.0, Slope::X => step(i, 1, v), Slope::Y => step(i, 2, v), Slope::Width => libm::fabsf(step(i, 1, v)) + libm::fabsf(step(i, 2, v)) }.to_bits();
            }
        }
        for (i, v) in found.iter().enumerate() {
            let Some(Step::Slope { f, to, n, .. }) = at[i].map(|at| s.steps[at - 1]) else { continue };
            let n = if f == Slope::Both { 4 } else { n };
            for (r, v) in four[i].regs[to as usize..].iter_mut().zip(v).take(n as usize) { *r = *v; }
        }
    }
}

/// Where word `i` of a value is that begins at `from`. `None`: past everything.
fn address(s: &Shader, from: u32, map: u32, i: u32) -> Option<u32> { from.checked_add(if map == NONE { i * 4 } else { s.maps[(map + i) as usize] }) }
fn load(mem: &[u8], at: Option<u32>) -> u32 {
    at.and_then(|a| mem.get(a as usize..)?.first_chunk()).map_or(0, |b| u32::from_le_bytes(*b))
}
fn store(mem: &mut [u8], at: Option<u32>, v: u32) {
    if let Some(b) = at.and_then(|a| mem.get_mut(a as usize..)?.first_chunk_mut()) { *b = v.to_le_bytes(); }
}

fn one(op: F1, v: u32) -> u32 {
    let (x, i) = (f(v), v as i32);
    let b = |v: bool| u32::from(v);
    match op {
        F1::INeg => i.wrapping_neg() as u32,
        F1::Not => !v,
        F1::LNot => b(v == 0),
        F1::BitCount => v.count_ones(),
        F1::BitReverse => v.reverse_bits(),
        F1::FToU => x as u32,
        F1::FToS => x as i32 as u32,
        F1::IsNan => b(x.is_nan()),
        F1::IsInf => b(x.is_infinite()),
        F1::SAbs => i.wrapping_abs() as u32,
        F1::SSign => i.signum() as u32,
        F1::FindILsb => if v == 0 { u32::MAX } else { v.trailing_zeros() },
        F1::FindUMsb => if v == 0 { u32::MAX } else { 31 - v.leading_zeros() },
        F1::FindSMsb => { let v = if i < 0 { !v } else { v }; if v == 0 { u32::MAX } else { 31 - v.leading_zeros() } }
        _ => float(op, x, v).to_bits(),
    }
}

fn float(op: F1, x: f32, v: u32) -> f32 {
    match op {
        F1::FNeg => -x,
        F1::SToF => v as i32 as f32,
        F1::UToF => v as f32,
        // Halves go to the even neighbour, which GLSL leaves open for `round`.
        F1::Round | F1::RoundEven => libm::rintf(x),
        F1::Trunc => libm::truncf(x),
        F1::FAbs => libm::fabsf(x),
        F1::FSign => if x > 0.0 { 1.0 } else if x < 0.0 { -1.0 } else { 0.0 },
        F1::Floor => libm::floorf(x),
        F1::Ceil => libm::ceilf(x),
        F1::Fract => x - libm::floorf(x),
        F1::Radians => x * (core::f32::consts::PI / 180.0),
        F1::Degrees => x * (180.0 / core::f32::consts::PI),
        F1::Sin => libm::sinf(x),
        F1::Cos => libm::cosf(x),
        F1::Tan => libm::tanf(x),
        F1::Asin => libm::asinf(x),
        F1::Acos => libm::acosf(x),
        F1::Atan => libm::atanf(x),
        F1::Sinh => libm::sinhf(x),
        F1::Cosh => libm::coshf(x),
        F1::Tanh => libm::tanhf(x),
        F1::Asinh => libm::asinhf(x),
        F1::Acosh => libm::acoshf(x),
        F1::Atanh => libm::atanhf(x),
        F1::Exp => libm::expf(x),
        F1::Log => libm::logf(x),
        F1::Exp2 => libm::exp2f(x),
        F1::Log2 => libm::log2f(x),
        F1::Sqrt => libm::sqrtf(x),
        F1::InverseSqrt => 1.0 / libm::sqrtf(x),
        _ => x,
    }
}

fn two(op: F2, v: u32, w: u32) -> u32 {
    let ((x, y), (i, j)) = ((f(v), f(w)), (v as i32, w as i32));
    let b = |v: bool| u32::from(v);
    match op {
        F2::IAdd => v.wrapping_add(w),
        F2::FAdd => (x + y).to_bits(),
        F2::ISub => v.wrapping_sub(w),
        F2::FSub => (x - y).to_bits(),
        F2::IMul => v.wrapping_mul(w),
        F2::FMul => (x * y).to_bits(),
        // Dividing by nothing gives 0, which SPIR-V leaves open.
        F2::UDiv => v.checked_div(w).unwrap_or(0),
        F2::SDiv => if j == 0 { 0 } else { i.wrapping_div(j) as u32 },
        F2::FDiv => (x / y).to_bits(),
        F2::UMod => v.checked_rem(w).unwrap_or(0),
        F2::SRem => if j == 0 { 0 } else { i.wrapping_rem(j) as u32 },
        F2::SMod => if j == 0 { 0 } else { let m = i.wrapping_rem(j); (if m != 0 && (m < 0) != (j < 0) { m.wrapping_add(j) } else { m }) as u32 },
        F2::FRem => libm::fmodf(x, y).to_bits(),
        F2::FMod => (x - y * libm::floorf(x / y)).to_bits(),
        F2::LEq => b((v != 0) == (w != 0)),
        F2::LNe => b((v != 0) != (w != 0)),
        F2::LOr => b(v != 0 || w != 0),
        F2::LAnd => b(v != 0 && w != 0),
        F2::IEq => b(v == w),
        F2::INe => b(v != w),
        F2::UGt => b(v > w),
        F2::SGt => b(i > j),
        F2::UGe => b(v >= w),
        F2::SGe => b(i >= j),
        F2::ULt => b(v < w),
        F2::SLt => b(i < j),
        F2::ULe => b(v <= w),
        F2::SLe => b(i <= j),
        F2::FEq => b(x == y),
        F2::FUEq => b(x == y || unordered(x, y)),
        F2::FNe => b(x < y || x > y),
        F2::FUNe => b(x != y),
        F2::FLt => b(x < y),
        F2::FULt => b(x < y || unordered(x, y)),
        F2::FGt => b(x > y),
        F2::FUGt => b(x > y || unordered(x, y)),
        F2::FLe => b(x <= y),
        F2::FULe => b(x <= y || unordered(x, y)),
        F2::FGe => b(x >= y),
        F2::FUGe => b(x >= y || unordered(x, y)),
        F2::Shr => v.wrapping_shr(w),
        F2::Sar => i.wrapping_shr(w) as u32,
        F2::Shl => v.wrapping_shl(w),
        F2::Or => v | w,
        F2::Xor => v ^ w,
        F2::And => v & w,
        F2::Atan2 => libm::atan2f(x, y).to_bits(),
        F2::Pow => libm::powf(x, y).to_bits(),
        F2::FMin => min(x, y).to_bits(),
        F2::UMin => v.min(w),
        F2::SMin => i.min(j) as u32,
        F2::FMax => max(x, y).to_bits(),
        F2::UMax => v.max(w),
        F2::SMax => i.max(j) as u32,
        // `x` is the edge.
        F2::Step => if y < x { 0.0f32 } else { 1.0 }.to_bits(),
        F2::Ldexp => libm::ldexpf(x, j).to_bits(),
    }
}
fn unordered(x: f32, y: f32) -> bool { x.is_nan() || y.is_nan() }
/// The number, if the other one is none.
fn min(x: f32, y: f32) -> f32 { if y < x || x.is_nan() { y } else { x } }
fn max(x: f32, y: f32) -> f32 { if y > x || x.is_nan() { y } else { x } }

fn three(op: F3, u: u32, v: u32, w: u32) -> u32 {
    let (x, y, z) = (f(u), f(v), f(w));
    match op {
        F3::FClamp => min(max(x, y), z).to_bits(),
        F3::UClamp => u.max(v).min(w),
        F3::SClamp => (u as i32).max(v as i32).min(w as i32) as u32,
        F3::Mix => (x * (1.0 - z) + y * z).to_bits(),
        F3::SmoothStep => { let t = min(max((z - x) / (y - x), 0.0), 1.0); (t * t * (3.0 - 2.0 * t)).to_bits() }
        F3::Fma => libm::fmaf(x, y, z).to_bits(),
    }
}

fn whole(r: &mut [u32], op: Whole, to: usize, [a, b, c]: [u32; 3], n: usize) {
    let v = |r: &[u32], from: u32, i: usize| f(r[from as usize + i]);
    let dot = |r: &[u32], a: u32, b: u32| { let mut sum = v(r, a, 0) * v(r, b, 0); for i in 1..n { sum += v(r, a, i) * v(r, b, i); } sum };
    match op {
        Whole::Dot => r[to] = dot(r, a, b).to_bits(),
        Whole::Length => r[to] = libm::sqrtf(dot(r, a, a)).to_bits(),
        Whole::Distance => r[to] = libm::sqrtf((0..n).map(|i| { let d = v(r, a, i) - v(r, b, i); d * d }).sum()).to_bits(),
        Whole::Normalize => { let k = 1.0 / libm::sqrtf(dot(r, a, a)); for i in 0..n { r[to + i] = (v(r, a, i) * k).to_bits(); } }
        Whole::Cross => {
            let (p, q): ([f32; 3], [f32; 3]) = (core::array::from_fn(|i| v(r, a, i)), core::array::from_fn(|i| v(r, b, i)));
            for i in 0..3 { let (j, k) = ((i + 1) % 3, (i + 2) % 3); r[to + i] = (p[j] * q[k] - q[j] * p[k]).to_bits(); }
        }
        // N, I, Nref.
        Whole::FaceForward => { let s = if dot(r, c, b) < 0.0 { 1.0 } else { -1.0 }; for i in 0..n { r[to + i] = (v(r, a, i) * s).to_bits(); } }
        // I, N.
        Whole::Reflect => { let d = 2.0 * dot(r, b, a); for i in 0..n { r[to + i] = (v(r, a, i) - d * v(r, b, i)).to_bits(); } }
        // I, N, and eta, a single number.
        Whole::Refract => {
            let (d, eta) = (dot(r, b, a), v(r, c, 0));
            let k = 1.0 - eta * eta * (1.0 - d * d);
            for i in 0..n { r[to + i] = if k < 0.0 { 0 } else { (eta * v(r, a, i) - (eta * d + libm::sqrtf(k)) * v(r, b, i)).to_bits() }; }
        }
        Whole::Any => r[to] = u32::from(r[a as usize..][..n].iter().any(|&v| v != 0)),
        Whole::All => r[to] = u32::from(r[a as usize..][..n].iter().all(|&v| v != 0)),
        Whole::PackUnorm4 => r[to] = u32::from_le_bytes(core::array::from_fn(|i| libm::rintf(min(max(v(r, a, i), 0.0), 1.0) * 255.0) as u8)),
        Whole::UnpackUnorm4 => { let b = r[a as usize].to_le_bytes(); for i in 0..4 { r[to + i] = (f32::from(b[i]) / 255.0).to_bits(); } }
    }
}
