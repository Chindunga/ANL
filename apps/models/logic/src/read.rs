//! Models as other programs write them: STL, in bytes or as text, and OBJ. A file comes in pieces of any length, so that a large
//! one need not be in memory whole. What is left of it is triangles.
use alloc::string::String;
use alloc::vec::Vec;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    /// It is something else, or is broken.
    NotAModel,
    /// There are no triangles in it.
    Empty,
    /// More triangles than may be, or no memory for them.
    TooLarge,
    /// It ends in the middle.
    Cut,
}

/// Bytes of a corner: where it is (three floats), and its normal (three signed bytes; the fourth says whether the file had it).
pub const CORNER: usize = 16;
/// Bytes of a triangle.
pub const TRIANGLE: usize = 3 * CORNER;
/// Bytes of the head of an STL file in bytes, and of a triangle in it.
const HEAD: usize = 84;
const RECORD: usize = 50;
/// A line longer than this is no line of a model. (A polygon may have many corners.)
const LONGEST: usize = 1 << 16;
/// How an STL file that is text begins.
const SOLID: &[u8] = b"solid";

/// A model with its middle at 0 and all of it within 1 of that.
#[derive(Debug)]
pub struct Model {
    /// [`CORNER`] bytes for each, three for a triangle.
    pub corners: Vec<u8>,
    /// How wide, deep and high it is by its file's own axes, in the file's own measure.
    pub size: [f32; 3],
    /// Where its middle is by them, and how long 1 is.
    pub middle: [f64; 3], pub far: f64,
    /// Which axis is up, as programs that write such files mostly have it: z in STL, y in OBJ.
    pub z_up: bool,
}
impl Model { pub fn triangles(&self) -> usize { self.corners.len() / TRIANGLE } }

type Point = [f32; 3];
fn less(a: Point, b: Point) -> Point { [a[0] - b[0], a[1] - b[1], a[2] - b[2]] }
/// As long as 1, if it has a direction at all.
fn unit(p: Point) -> Option<Point> {
    // By the longest part first: the square of a very small or large number is none.
    let most = p.iter().fold(0.0f32, |m, v| m.max(v.abs()));
    // (`max` passes over what is no number.)
    if most == 0.0 || p.iter().any(|v| !v.is_finite()) { return None; }
    let p = p.map(|v| v / most);
    let long = libm::sqrtf(p[0] * p[0] + p[1] * p[1] + p[2] * p[2]);
    Some(p.map(|v| v / long))
}

/// Which way a triangle faces: to where its corners go around against the clock. In long floats, which hold the products of all short ones.
fn faces(at: [Point; 3]) -> Option<Point> {
    let [a, b] = [at[1], at[2]].map(|p| -> [f64; 3] { core::array::from_fn(|i| p[i] as f64 - at[0][i] as f64) });
    let p = [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
    let most = p.iter().fold(0.0f64, |m, v| m.max(v.abs()));
    if most > 0.0 { unit(p.map(|v| (v / most) as f32)) } else { None }
}
fn dot(a: Point, b: Point) -> f32 { a[0] * b[0] + a[1] * b[1] + a[2] * b[2] }
/// A normal in three signed bytes.
fn small(p: Point) -> [u8; 3] { p.map(|v| libm::roundf(v * 127.0) as i8 as u8) }

/// Sides that meet at less than this angle (its cosine: 35 degrees) are meant to be one round surface.
const ROUND: f32 = 0.819;
/// With more triangles than this they are too small to be seen one by one, and it would take long.
const SOFTENED: usize = 100_000;
/// Triangles that meet in one point, beyond which it stays as it is.
const MEETING: usize = 64;

/// The light goes evenly over a round surface that is made of flat sides: at each point a side takes the middle of the normals of all that
/// meet there, except those beyond an edge. Files with normals of their own say it themselves.
fn soften(corners: &mut [u8]) {
    let n = corners.len() / CORNER;
    let mut order = Vec::new();
    if n > SOFTENED * 3 || order.try_reserve_exact(n).is_err() { return; }
    order.extend(0..n as u32);
    let at = |all: &[u8], c: usize| -> Point { let b = &all[c * CORNER..]; core::array::from_fn(|i| f32::from_le_bytes([b[i * 4], b[i * 4 + 1], b[i * 4 + 2], b[i * 4 + 3]])) };
    let place = |all: &[u8], c: u32| -> [u8; 12] { let b = &all[c as usize * CORNER..]; core::array::from_fn(|i| b[i]) };
    order.sort_unstable_by_key(|c| place(corners, *c));
    let mut from = 0;
    while from < n {
        let here = place(corners, order[from]);
        let many = order[from..].iter().take_while(|c| place(corners, **c) == here).count();
        let group = &order[from..from + many];
        from += many;
        if many > MEETING { continue; }
        // The side each corner belongs to, and how much of the way around the point it takes: so it makes no difference into how many
        // triangles a side is cut.
        let mut sides = [([0.0; 3], 0.0f32); MEETING];
        for (side, c) in sides.iter_mut().zip(group) {
            let (c, first) = (*c as usize, *c as usize / 3 * 3);
            let p = at(corners, c);
            let (a, b) = (at(corners, first + (c + 1) % 3), at(corners, first + (c + 2) % 3));
            let (Some(flat), Some(a), Some(b)) = (faces([p, a, b]), unit(less(a, p)), unit(less(b, p))) else { continue };
            *side = (flat, libm::acosf(dot(a, b).clamp(-1.0, 1.0)));
        }
        for (n, c) in group.iter().enumerate() {
            let b = &mut corners[*c as usize * CORNER + 12..][..4];
            if b[3] != 0 { continue; }
            let own = sides[n].0;
            let all = sides[..many].iter().filter(|s| dot(s.0, own) > ROUND).fold([0.0; 3], |sum: Point, s| core::array::from_fn(|i| sum[i] + s.0[i] * s.1));
            if let Some(p) = unit(all) { b[..3].copy_from_slice(&small(p)); }
        }
    }
}

/// What has been put together so far.
struct Made { corners: Vec<u8>, low: Point, high: Point, most: usize }
impl Made {
    fn add(&mut self, at: [Point; 3], normals: Option<[Point; 3]>) -> Result<(), Why> {
        if at.iter().flatten().any(|v| !v.is_finite()) { return Err(Why::NotAModel); }
        // A triangle without an area shows nothing.
        let Some(flat) = faces(at) else { return Ok(()) };
        if self.corners.len() / TRIANGLE >= self.most { return Err(Why::TooLarge); }
        self.corners.try_reserve(TRIANGLE).map_err(|_| Why::TooLarge)?;
        for (n, p) in at.iter().enumerate() {
            for v in p { self.corners.extend_from_slice(&v.to_le_bytes()); }
            // On the side from which the corners go around against the clock, whatever the file says: `model.frag` counts on it.
            let normal = normals.and_then(|all| unit(all[n])).map_or(flat, |own| if dot(own, flat) < 0.0 { own.map(|v| -v) } else { own });
            self.corners.extend_from_slice(&small(normal));
            self.corners.push(normals.is_some() as u8);
            for (axis, v) in p.iter().enumerate() { self.low[axis] = self.low[axis].min(*v); self.high[axis] = self.high[axis].max(*v); }
        }
        Ok(())
    }

    fn done(mut self, z_up: bool) -> Result<Model, Why> {
        if self.corners.is_empty() { return Err(Why::Empty); }
        // In long floats: a small thing may be far from its file's 0.
        let half: [f64; 3] = core::array::from_fn(|i| (self.high[i] as f64 - self.low[i] as f64) / 2.0);
        let middle: [f64; 3] = core::array::from_fn(|i| self.low[i] as f64 + half[i]);
        let mut far = 0.0f64;
        let place = |c: &[u8]| -> [f64; 3] { core::array::from_fn(|i| f32::from_le_bytes([c[i * 4], c[i * 4 + 1], c[i * 4 + 2], c[i * 4 + 3]]) as f64 - middle[i]) };
        for c in self.corners.chunks_exact(CORNER) { let p = place(c); far = far.max(p[0] * p[0] + p[1] * p[1] + p[2] * p[2]); }
        let far = libm::sqrt(far);
        if far == 0.0 { return Err(Why::Empty); }
        for c in self.corners.chunks_exact_mut(CORNER) {
            let p = place(c);
            for (i, v) in p.iter().enumerate() { c[i * 4..i * 4 + 4].copy_from_slice(&((v / far) as f32).to_le_bytes()); }
        }
        soften(&mut self.corners);
        Ok(Model { corners: self.corners, middle, far, size: core::array::from_fn(|i| (half[i] * 2.0).min(f32::MAX as f64) as f32), z_up })
    }
}

/// An OBJ file's places and normals, which its faces name by number.
#[derive(Default)]
struct Named { places: Vec<Point>, normals: Vec<Point>, face: Vec<(usize, Option<usize>)> }

enum Way {
    /// The first bytes are not all there yet.
    Unknown,
    /// STL in bytes: so many triangles are to come.
    Bytes(u32),
    /// STL as text: the corners of the triangle that is being read.
    Text(Vec<Point>),
    Obj(Named),
}

pub struct Reader {
    way: Way,
    /// What the last piece left: less than a head, a triangle or a line.
    rest: Vec<u8>,
    /// How long the file is.
    long: u64,
    made: Made,
}

/// Whether the name is that of a file this can read.
pub fn known(name: &str) -> bool { ending(name, "stl") || ending(name, "obj") }
fn ending(name: &str, of: &str) -> bool { name.rsplit_once('.').is_some_and(|(_, e)| e.eq_ignore_ascii_case(of)) }

impl Reader {
    /// For a file with this name and length, and not more than `most` triangles.
    pub fn new(name: &str, long: u64, most: usize) -> Reader {
        let way = if ending(name, "obj") { Way::Obj(Named::default()) } else { Way::Unknown };
        Reader { way, rest: Vec::new(), long, made: Made { corners: Vec::new(), low: [f32::INFINITY; 3], high: [f32::NEG_INFINITY; 3], most } }
    }
    pub fn triangles(&self) -> usize { self.made.corners.len() / TRIANGLE }

    /// The next piece of the file.
    pub fn add(&mut self, piece: &[u8]) -> Result<(), Why> {
        self.rest.try_reserve(piece.len()).map_err(|_| Why::TooLarge)?;
        self.rest.extend_from_slice(piece);
        if matches!(self.way, Way::Unknown) {
            // (Blanks at the start say nothing yet.)
            let known = self.rest.len() >= HEAD && self.head().len() >= SOLID.len() || self.rest.len() >= LONGEST;
            if !known && (self.rest.len() as u64) < self.long { return Ok(()); }
            self.begin()?;
        }
        let used = self.take(false)?;
        self.rest.drain(..used);
        if !matches!(self.way, Way::Bytes(_)) && self.rest.len() > LONGEST { return Err(Why::NotAModel); }
        Ok(())
    }

    /// The beginning, without blanks.
    fn head(&self) -> &[u8] { self.rest[..self.rest.len().min(LONGEST)].trim_ascii_start() }
    /// Which kind of STL it is. Many that are not text begin with "solid" too, so the length says it.
    fn begin(&mut self) -> Result<(), Why> {
        let text = self.head().starts_with(SOLID);
        if let Some(n) = self.rest.get(80..HEAD).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])) {
            let needs = HEAD as u64 + n as u64 * RECORD as u64;
            if needs == self.long || !text {
                if n == 0 { return Err(Why::Empty); }
                if needs > self.long { return Err(if n as u64 * 40 < self.long { Why::Cut } else { Why::NotAModel }); }
                if n as usize > self.made.most { return Err(Why::TooLarge); }
                self.made.corners.try_reserve_exact(n as usize * TRIANGLE).map_err(|_| Why::TooLarge)?;
                self.rest.drain(..HEAD);
                self.way = Way::Bytes(n);
                return Ok(());
            }
        }
        if !text { return Err(Why::NotAModel); }
        self.way = Way::Text(Vec::new());
        Ok(())
    }

    /// Reads what is there, and says how many bytes that were. `all`: nothing comes after it.
    fn take(&mut self, all: bool) -> Result<usize, Why> {
        let Reader { way, rest, made, .. } = self;
        if let Way::Bytes(left) = way {
            let mut used = 0;
            for r in rest.chunks_exact(RECORD).take(*left as usize) {
                let f = |n: usize| f32::from_le_bytes([r[n], r[n + 1], r[n + 2], r[n + 3]]);
                // Its normal is left out: many programs write none, and the corners say it anyway.
                made.add(core::array::from_fn(|c| core::array::from_fn(|i| f(12 + c * 12 + i * 4))), None)?;
                used += RECORD;
                *left -= 1;
            }
            // Some programs add something of their own at the end.
            return Ok(if *left == 0 { rest.len() } else { used });
        }
        let mut used = 0;
        while let Some(n) = rest[used..].iter().position(|b| *b == b'\n').map(|n| n + 1).or((all && used < rest.len()).then_some(rest.len() - used)) {
            if n > LONGEST { return Err(Why::NotAModel); }
            let line = &rest[used..used + n];
            used += n;
            // Names in it may be in any encoding; what counts is not.
            let Ok(line) = core::str::from_utf8(line) else { continue };
            match way { Way::Obj(named) => named.line(line, made)?, Way::Text(corners) => text(line, corners, made)?, _ => {} }
        }
        Ok(used)
    }

    /// The file is over.
    pub fn done(mut self) -> Result<Model, Why> {
        if matches!(self.way, Way::Unknown) { self.begin()?; }
        self.take(true)?;
        let z_up = match &self.way {
            Way::Bytes(left) => { if *left != 0 { return Err(Why::Cut); } true }
            Way::Text(corners) => { if !corners.is_empty() { return Err(Why::Cut); } true }
            _ => false,
        };
        self.made.done(z_up)
    }
}

/// Three numbers, and maybe something after them.
fn point<'a>(words: &mut impl Iterator<Item = &'a str>) -> Result<Point, Why> {
    let mut p = [0.0; 3];
    for v in &mut p { *v = words.next().and_then(|w| w.parse().ok()).filter(|v: &f32| v.is_finite()).ok_or(Why::NotAModel)?; }
    Ok(p)
}

/// A line of an STL file that is text.
fn text(line: &str, corners: &mut Vec<Point>, made: &mut Made) -> Result<(), Why> {
    let mut words = line.split_ascii_whitespace();
    let Some(first) = words.next() else { return Ok(()) };
    if first.eq_ignore_ascii_case("vertex") {
        corners.push(point(&mut words)?);
        if let [a, b, c] = corners[..] { made.add([a, b, c], None)?; corners.clear(); }
        return Ok(());
    }
    // Everything else frames the corners. A word that is no part of such a file says that it is none.
    let ours = ["solid", "facet", "outer", "endloop", "endfacet", "endsolid"].iter().any(|w| first.eq_ignore_ascii_case(w));
    if ours || made.corners.is_empty() && corners.is_empty() { Ok(()) } else { Err(Why::NotAModel) }
}

impl Named {
    fn line(&mut self, line: &str, made: &mut Made) -> Result<(), Why> {
        let mut words = line.split_ascii_whitespace();
        match words.next() {
            Some("v") => push(&mut self.places, point(&mut words)?),
            Some("vn") => push(&mut self.normals, point(&mut words)?),
            Some("f") => {
                self.face.clear();
                for w in words {
                    if w.starts_with('#') { break; }
                    // place, place/texture, place//normal or place/texture/normal
                    let mut parts = w.split('/');
                    let place = number(parts.next(), self.places.len()).ok_or(Why::NotAModel)?;
                    self.face.push((place, number(parts.nth(1), self.normals.len())));
                }
                if self.face.len() < 3 { return Err(Why::NotAModel); }
                // Around the first corner.
                for n in 1..self.face.len() - 1 {
                    let all = [self.face[0], self.face[n], self.face[n + 1]];
                    let normals = match all { [(_, Some(a)), (_, Some(b)), (_, Some(c))] => Some([a, b, c].map(|i| self.normals[i])), _ => None };
                    made.add(all.map(|(p, _)| self.places[p]), normals)?;
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }
}
fn push(to: &mut Vec<Point>, p: Point) -> Result<(), Why> { to.try_reserve(1).map_err(|_| Why::TooLarge)?; to.push(p); Ok(()) }
/// Which one of `n` is meant: from 1 on, or from the last one back.
fn number(word: Option<&str>, n: usize) -> Option<usize> {
    let i: i64 = word?.parse().ok()?;
    let at = if i < 0 { n as i64 + i } else { i - 1 };
    (0..n as i64).contains(&at).then_some(at as usize)
}

/// 80 x 40.5 x 12. `number` writes one that is so many times 10^-places.
pub fn size_text(size: [f32; 3], number: impl Fn(i64, u32) -> String) -> String {
    let most = size.iter().fold(0.0f32, |m, v| m.max(*v));
    let (places, times) = if most >= 100.0 { (0, 1.0) } else if most >= 10.0 { (1, 10.0) } else if most >= 1.0 { (2, 100.0) } else { (4, 10_000.0) };
    let [x, y, z] = size.map(|v| number(libm::round(v as f64 * times) as i64, places));
    alloc::format!("{x} \u{d7} {y} \u{d7} {z}")
}
