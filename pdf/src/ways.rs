//! The ways through a document: its table of contents, and the links on its pages.
use crate::text::plain;
use alloc::string::String;
use alloc::vec::Vec;
use hashbrown::{HashMap, HashSet};
use hayro_interpret::util::{RectExt, TransformExt};
use hayro_syntax::object::{Array, Dict, MaybeRef, Name, ObjectIdentifier, Object, Rect, String as PdfString};
use hayro_syntax::Pdf;
use kurbo::Point;

/// A place in the document: a page (from 0), and how far down it, in points.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Place { pub page: u32, pub down: f32 }

/// A line of the table of contents. `level`: 0 for a chapter, 1 for what is in it, and so on.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry { pub level: u8, pub title: String, pub to: Option<Place> }

#[derive(Clone, Debug, PartialEq)]
pub enum To { Place(Place), Web(String) }

/// A part of a page (in points from its upper left corner) that leads somewhere.
#[derive(Clone, Debug, PartialEq)]
pub struct Link { pub x0: f32, pub y0: f32, pub x1: f32, pub y1: f32, pub to: To }

const ENTRIES_MAX: usize = 5000;
const LINKS_MAX: usize = 2000;
const LEVELS: u8 = 16;
/// Branches of a tree of names that are looked into for one name.
const BRANCHES: usize = 2000;
const TITLE_MAX: usize = 200;
const WEB_MAX: usize = 2000;

pub struct Ways<'a> { pdf: &'a Pdf, pages: HashMap<(u32, i32), u32, rustc_hash::FxBuildHasher> }

impl<'a> Ways<'a> {
    pub fn new(pdf: &'a Pdf) -> Self {
        let pages = pdf.pages().iter().enumerate().filter_map(|(i, p)| p.raw().obj_id().map(|o| ((o.obj_number, o.gen_number), i as u32))).collect();
        Ways { pdf, pages }
    }
    fn root(&self) -> Option<Dict<'a>> { self.pdf.xref().get::<Dict<'a>>(self.pdf.xref().root_id()) }

    pub fn contents(&self) -> Vec<Entry> {
        let mut out = Vec::new();
        let mut seen = HashSet::with_hasher(rustc_hash::FxBuildHasher);
        let Some(top) = self.root().and_then(|r| r.get::<Dict<'a>>(b"Outlines")) else { return out };
        // One entry after the other: what is in it, then what comes after it.
        let mut wait: Vec<(Dict<'a>, u8)> = Vec::new();
        if let Some(f) = top.get::<Dict<'a>>(b"First") { wait.push((f, 0)); }
        while let Some((e, level)) = wait.pop() {
            if out.len() >= ENTRIES_MAX || e.obj_id().is_some_and(|i: ObjectIdentifier| !seen.insert((i.obj_number, i.gen_number))) { continue; }
            let title: String = e.get::<PdfString<'_>>(b"Title").map(|t| plain(t.as_bytes())).unwrap_or_default().chars().map(|c| if c.is_control() { ' ' } else { c }).take(TITLE_MAX).collect();
            let to = self.leads(&e).and_then(|t| match t { To::Place(p) => Some(p), To::Web(_) => None });
            out.push(Entry { level, title, to });
            if let Some(n) = e.get::<Dict<'a>>(b"Next") { wait.push((n, level)); }
            if level < LEVELS { if let Some(f) = e.get::<Dict<'a>>(b"First") { wait.push((f, level + 1)); } }
        }
        out
    }

    pub fn links(&self, page: usize) -> Vec<Link> {
        let mut out = Vec::new();
        let Some(p) = self.pdf.pages().get(page) else { return out };
        let t = p.initial_transform(true).to_kurbo();
        let Some(all) = p.raw().get::<Array<'_>>(b"Annots") else { return out };
        for a in all.filter_iter::<Dict<'_>>().take(LINKS_MAX) {
            if a.get::<Name<'_>>(b"Subtype").is_none_or(|n| *n != *b"Link") { continue; }
            let (Some(r), Some(to)) = (a.get::<Rect>(b"Rect"), self.leads(&a)) else { continue };
            let r = t.transform_rect_bbox(r.to_kurbo());
            out.push(Link { x0: r.x0 as f32, y0: r.y0 as f32, x1: r.x1 as f32, y1: r.y1 as f32, to });
        }
        out
    }

    /// Where a link or an entry leads: by a place of its own, or by what it does.
    fn leads(&self, d: &Dict<'_>) -> Option<To> {
        if let Some(o) = d.get::<Object<'_>>(b"Dest") { return self.place(&o, 0).map(To::Place); }
        let act = d.get::<Dict<'_>>(b"A")?;
        match &*act.get::<Name<'_>>(b"S")? {
            b"GoTo" => self.place(&act.get::<Object<'_>>(b"D")?, 0).map(To::Place),
            b"URI" => {
                let u = act.get::<PdfString<'_>>(b"URI")?;
                let s: String = u.as_bytes().iter().map(|&b| b as char).filter(|c| c.is_ascii_graphic()).take(WEB_MAX).collect();
                (!s.is_empty()).then_some(To::Web(s))
            }
            _ => None,
        }
    }

    fn place(&self, o: &Object<'_>, deep: u8) -> Option<Place> {
        if deep > 4 { return None; }
        match o {
            Object::Array(a) => {
                let mut it = a.raw_iter();
                let page = match it.next()? {
                    MaybeRef::Ref(r) => *self.pages.get(&(r.obj_number, r.gen_number))?,
                    MaybeRef::NotRef(n) => u32::try_from(n.into_i32()?).ok().filter(|n| (*n as usize) < self.pdf.pages().len())?,
                };
                let mut num = || match it.next() { Some(MaybeRef::NotRef(o)) => o.into_f32(), _ => None };
                // How it is to be shown decides which number is the height.
                let how = a.flex_iter().nth_name(1);
                num();
                let y = match how.as_deref() { Some(b"XYZ") => { num(); num() } Some(b"FitH" | b"FitBH") => num(), Some(b"FitR") => { num(); num(); num(); num() } _ => None };
                let p = self.pdf.pages().get(page as usize)?;
                let down = y.map_or(0.0, |y| (p.initial_transform(true).to_kurbo() * Point::new(p.crop_box().x0, y as f64)).y as f32);
                Some(Place { page, down: if down.is_finite() { down.clamp(0.0, p.render_dimensions().1) } else { 0.0 } })
            }
            Object::Dict(d) => self.place(&d.get::<Object<'_>>(b"D")?, deep + 1),
            Object::Name(n) => self.place(&self.root()?.get::<Dict<'_>>(b"Dests")?.get::<Object<'_>>(&**n)?, deep + 1),
            Object::String(s) => self.place(&self.named(s.as_bytes())?, deep + 1),
            _ => None,
        }
    }

    /// The place with a name, from the tree of names.
    fn named(&self, name: &[u8]) -> Option<Object<'a>> {
        let mut wait: Vec<Dict<'a>> = alloc::vec![self.root()?.get::<Dict<'a>>(b"Names")?.get::<Dict<'a>>(b"Dests")?];
        for _ in 0..BRANCHES {
            let node = wait.pop()?;
            if let Some(l) = node.get::<Array<'a>>(b"Limits") {
                let mut l = l.filter_iter::<PdfString<'_>>();
                if let (Some(a), Some(b)) = (l.next(), l.next()) { if name < a.as_bytes() || name > b.as_bytes() { continue; } }
            }
            if let Some(n) = node.get::<Array<'a>>(b"Names") {
                let mut it = n.iter::<Object<'a>>();
                while let (Some(k), Some(v)) = (it.next(), it.next()) { if matches!(&k, Object::String(s) if s.as_bytes() == name) { return Some(v); } }
            }
            if let Some(k) = node.get::<Array<'a>>(b"Kids") { wait.extend(k.filter_iter::<Dict<'a>>().take(BRANCHES)); }
        }
        None
    }
}

/// The name at a place of an array, if there is one.
trait NthName { fn nth_name(self, n: usize) -> Option<Vec<u8>>; }
impl NthName for hayro_syntax::object::array::FlexArrayIter<'_> {
    fn nth_name(mut self, n: usize) -> Option<Vec<u8>> {
        for _ in 0..n { self.next::<Object<'_>>()?; }
        self.next::<Name<'_>>().map(|n| n.to_vec())
    }
}
