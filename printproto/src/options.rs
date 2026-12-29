//! What a person chooses for a print job, and what a printer says it can do (RFC 8011 §5.2, PWG 5100.13 for the
//! colours, PWG 5101.1 for the names of papers). Both have a form of one line of text, for the ways between the
//! person and `printd`.
use crate::ipp::{Response, Value};
use crate::raster::Back;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

/// The most copies that can be asked for.
pub const COPIES_MAX: u16 = 99;
/// The most ranges of pages, and the most papers of a printer that are listed.
const RANGES_MAX: usize = 16;
const PAPERS_MAX: usize = 12;
const PAGE_MAX: u32 = 9_999;

/// Which sides of the sheets are printed on, and how the back is turned.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Sides { #[default] One, Long, Short }

impl Sides {
    pub const ALL: [Sides; 3] = [Sides::One, Sides::Long, Sides::Short];
    pub fn keyword(self) -> &'static str { ["one-sided", "two-sided-long-edge", "two-sided-short-edge"][self as usize] }
    fn of(k: &str) -> Option<Sides> { Sides::ALL.into_iter().find(|s| s.keyword() == k) }
}

/// The papers that have a name people use: the printers' word for it, the short one for the command line, and the one
/// that is shown.
const PAPERS: [(&str, &str, &str); 13] = [
    ("iso_a4_210x297mm", "a4", "A4"), ("na_letter_8.5x11in", "letter", "Letter"), ("iso_a5_148x210mm", "a5", "A5"), ("iso_a3_297x420mm", "a3", "A3"),
    ("na_legal_8.5x14in", "legal", "Legal"), ("iso_a6_105x148mm", "a6", "A6"), ("jis_b5_182x257mm", "b5", "B5"), ("na_ledger_11x17in", "tabloid", "Tabloid"),
    ("iso_dl_110x220mm", "dl", "DL envelope"), ("iso_c5_162x229mm", "c5", "C5 envelope"), ("na_number-10_4.125x9.5in", "no10", "No. 10 envelope"),
    ("na_index-4x6_4x6in", "4x6", "4 x 6 in photo"), ("na_5x7_5x7in", "5x7", "5 x 7 in photo"),
];

fn is_paper(k: &str) -> bool { !k.is_empty() && k.len() <= 64 && k.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'.' | b'_' | b'-')) }

/// The printers' word for a paper: from the short one, the one that is shown, or the word itself.
pub fn paper(t: &str) -> Option<String> {
    let t = t.trim().to_ascii_lowercase();
    PAPERS.iter().find(|p| p.1 == t || p.2.to_ascii_lowercase() == t).map(|p| String::from(p.0)).or_else(|| (is_paper(&t) && t.contains('_')).then_some(t))
}

/// The size of a paper in hundredths of a millimetre, across and along: the last part of its keyword (PWG 5101.1).
pub fn paper_size(keyword: &str) -> Option<(u32, u32)> {
    let size = keyword.rsplit('_').next()?;
    let (size, inch) = match size.strip_suffix("mm") { Some(s) => (s, false), None => (size.strip_suffix("in")?, true) };
    let (w, h) = size.split_once('x')?;
    let one = |t: &str| {
        // Thousandths, so that 4.125 in is exact.
        let (whole, part) = t.split_once('.').unwrap_or((t, ""));
        if whole.is_empty() || whole.len() > 5 || part.len() > 3 { return None; }
        let part = format!("{:0<3}", part);
        let n = whole.parse::<u32>().ok()? * 1000 + part.parse::<u32>().ok()?;
        let n = if inch { n * 254 / 100 } else { n / 10 };
        // From a stamp to a poster.
        (1_000..=200_000).contains(&n).then_some(n)
    };
    Some((one(w)?, one(h)?))
}

/// What a paper is called: `om_small-photo_100x150mm`, which has no name here, is `small photo (100 x 150 mm)`.
pub fn paper_name(keyword: &str) -> String {
    if let Some(p) = PAPERS.iter().find(|p| p.0 == keyword) { return String::from(p.2); }
    let mut parts = keyword.splitn(3, '_');
    let (Some(_), Some(name), Some(size)) = (parts.next(), parts.next(), parts.next()) else { return String::from(keyword) };
    let unit = if size.ends_with("mm") { "mm" } else if size.ends_with("in") { "in" } else { return String::from(keyword) };
    match size[..size.len() - 2].split_once('x') { Some((w, h)) => format!("{} ({} x {} {})", name.replace('-', " "), w, h, unit), None => String::from(keyword) }
}

/// A choice for one job. What is not chosen is left to the printer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Options {
    pub copies: u16,
    pub sides: Option<Sides>,
    pub grey: bool,
    /// The printers' word for the paper; empty: what is in the printer.
    pub paper: String,
    /// Pages from and to, in order; none: all.
    pub pages: Vec<(u32, u32)>,
}
impl Default for Options { fn default() -> Self { Options { copies: 1, sides: None, grey: false, paper: String::new(), pages: Vec::new() } } }

/// Pages as people write them: `1-3, 5, 8-`. They have to go up, as the printers want them.
pub fn pages(t: &str) -> Result<Vec<(u32, u32)>, &'static str> {
    const WRONG: &str = "pages are written like 1-3,5,8-";
    let mut v: Vec<(u32, u32)> = Vec::new();
    for part in t.split(',') {
        let part = part.trim();
        if part.is_empty() && t.trim().is_empty() { return Ok(v); }
        let number = |s: &str| s.trim().parse::<u32>().ok().filter(|n| (1..=PAGE_MAX).contains(n)).ok_or(WRONG);
        let (a, b) = match part.split_once('-') { None => { let n = number(part)?; (n, n) } Some((a, "")) => (number(a)?, PAGE_MAX), Some((a, b)) => (number(a)?, number(b)?) };
        if b < a || v.last().is_some_and(|l| a <= l.1) { return Err("the pages have to go up"); }
        if v.len() == RANGES_MAX { return Err("those are too many ranges of pages"); }
        v.push((a, b));
    }
    Ok(v)
}

pub fn pages_text(v: &[(u32, u32)]) -> String {
    v.iter().map(|&(a, b)| if a == b { a.to_string() } else if b == PAGE_MAX { format!("{}-", a) } else { format!("{}-{}", a, b) }).collect::<Vec<_>>().join(",")
}

impl Options {
    /// `copies=2 sides=two-sided-long-edge grey paper=iso_a4_210x297mm pages=1-3,5`; what is not chosen is not there.
    pub fn text(&self) -> String {
        let mut t = Vec::new();
        if self.copies > 1 { t.push(format!("copies={}", self.copies)); }
        if let Some(s) = self.sides { t.push(format!("sides={}", s.keyword())); }
        if self.grey { t.push(String::from("grey")); }
        if !self.paper.is_empty() { t.push(format!("paper={}", self.paper)); }
        if !self.pages.is_empty() { t.push(format!("pages={}", pages_text(&self.pages))); }
        t.join(" ")
    }

    /// The same as words for the `print` command.
    pub fn words(&self) -> Vec<String> {
        let mut v = Vec::new();
        let mut put = |k: &str, t: String| { v.push(String::from(k)); if !t.is_empty() { v.push(t); } };
        if self.copies > 1 { put("copies", self.copies.to_string()); }
        if let Some(s) = self.sides { put(["one-sided", "two-sided", "two-sided-short"][s as usize], String::new()); }
        if self.grey { put("grey", String::new()); }
        if !self.paper.is_empty() { put("paper", self.paper.clone()); }
        if !self.pages.is_empty() { put("pages", pages_text(&self.pages)); }
        v
    }

    pub fn parse(t: &str) -> Option<Options> {
        let mut o = Options::default();
        for w in t.split_whitespace() {
            match w.split_once('=') {
                None if w == "grey" => o.grey = true,
                Some(("copies", n)) => o.copies = n.parse().ok().filter(|n| (1..=COPIES_MAX).contains(n))?,
                Some(("sides", s)) => o.sides = Some(Sides::of(s)?),
                Some(("paper", p)) if is_paper(p) => o.paper = String::from(p),
                Some(("pages", p)) => o.pages = pages(p).ok()?,
                _ => return None,
            }
        }
        Some(o)
    }

    /// Why a printer that can do this cannot do all of it, in words for a person.
    pub fn refused_by(&self, can: &Can) -> Option<String> {
        if self.copies > can.copies { return Some(if can.copies <= 1 { String::from("it prints one copy at a time") } else { format!("it prints {} copies at most", can.copies) }); }
        if self.sides.is_some_and(|s| s != Sides::One) && !can.two_sided { return Some(String::from("it prints on one side only")); }
        if !self.pages.is_empty() && !can.pages { return Some(String::from("it prints whole documents only")); }
        if !self.paper.is_empty() && !can.papers.is_empty() && !can.papers.contains(&self.paper) { return Some(format!("it has no {}", paper_name(&self.paper))); }
        None
    }
}

/// A document that can be drawn here for a printer that does not take it.
pub fn drawable(format: &str) -> bool { is_picture(format) || matches!(format, "text/plain" | "application/pdf") }
/// A picture that can be drawn here.
pub fn is_picture(format: &str) -> bool { matches!(format, "image/png" | "image/jpeg" | "image/bmp") }

/// The document format for a file name, from its extension; anything else goes as
/// `application/octet-stream`, for the printer to recognise.
pub fn format_of(name: &str) -> &'static str {
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    match ext.as_str() {
        "txt" | "text" | "md" | "log" | "csv" | "conf" | "toml" | "rs" | "py" | "sh" => "text/plain",
        "pdf" => "application/pdf",
        "ps" => "application/postscript",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "bmp" => "image/bmp",
        "pwg" => "image/pwg-raster",
        "urf" => "image/urf",
        "pcl" => "application/vnd.hp-pcl",
        _ => "application/octet-stream",
    }
}

/// What a printer said it went on without, in words. Its own words are never repeated: it may be anything on the network.
pub fn left_out(names: &[&str]) -> String {
    let mut out: Vec<&str> = Vec::new();
    for n in names {
        let w = match *n {
            "copies" => "the copies", "sides" => "the sides", "print-color-mode" => "the colour", "media" => "the paper", "page-ranges" => "the pages",
            _ => "something else",
        };
        if !out.contains(&w) { out.push(w); }
    }
    out.join(", ")
}

/// What a printer can do.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Can {
    pub copies: u16,
    pub two_sided: bool,
    /// What it does when nothing is said.
    pub sides: Sides,
    /// It has colours, and can leave them out.
    pub grey: bool,
    pub pages: bool,
    /// Papers it knows, the one it takes by itself first.
    pub papers: Vec<String>,
    /// It takes text files, PDF documents, and pictures of these kinds.
    pub text: bool,
    pub pdf: bool,
    pub png: bool,
    pub jpeg: bool,
    /// It takes pages as PWG raster, or Apple raster if that is all it takes.
    pub raster: Option<Raster>,
}

/// How a printer takes pages that are drawn for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Raster { pub dpi: u16, pub back: Back, pub kinds: Kinds, pub apple: bool }

/// The pages a printer takes: grey ones, coloured ones, or both.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Kinds { #[default] Grey, Colour, Both }

impl Kinds {
    fn of(grey: bool, colour: bool) -> Option<Kinds> { match (grey, colour) { (true, false) => Some(Kinds::Grey), (true, true) => Some(Kinds::Both), (false, true) => Some(Kinds::Colour), _ => None } }
}

/// Pages are drawn with this many dots per inch if there is a choice, and never with fewer or more than these.
const DPI: u16 = 300;
const DPI_MIN: i32 = 150;
const DPI_MAX: i32 = 600;

impl Raster {
    /// From what a printer that takes PWG raster said of it; none: there is no kind of page that both know.
    fn of(r: &Response) -> Option<Raster> {
        let dpi = match r.get("pwg-raster-document-resolution-supported") {
            None => DPI,
            Some(a) => {
                Raster::best(a.values.iter().filter_map(|v| match *v { Value::Dots(x, y, true) if x == y => Some(x), _ => None }).collect())?
            }
        };
        let kinds = r.texts("pwg-raster-document-type-supported");
        let kinds = Kinds::of(kinds.is_empty() || kinds.contains(&"sgray_8"), kinds.contains(&"srgb_8"))?;
        Some(Raster { dpi, back: r.text("pwg-raster-document-sheet-back").and_then(Back::of).unwrap_or_default(), kinds, apple: false })
    }

    /// The same of one that takes Apple raster: it says it in short words (`W8`, `SRGB24`, `RS300-600`, `DM3`).
    fn of_apple(r: &Response) -> Option<Raster> {
        let words = r.texts("urf-supported");
        let word = |head: &str| words.iter().find_map(|w| w.strip_prefix(head)).unwrap_or("");
        let dpi = Raster::best(word("RS").split('-').filter_map(|d| d.parse().ok()).collect())?;
        let kinds = Kinds::of(word("W").split('-').any(|b| b == "8"), words.contains(&"SRGB24"))?;
        let back = match word("DM") { "2" => Back::Flipped, "3" => Back::Rotated, "4" => Back::Tumble, _ => Back::Normal };
        Some(Raster { dpi, back, kinds, apple: true })
    }

    /// How fine the pages are drawn, of what the printer takes.
    fn best(mut v: Vec<i32>) -> Option<u16> {
        v.retain(|x| (DPI_MIN..=DPI_MAX).contains(x));
        v.sort_unstable();
        v.iter().find(|&&d| d == DPI as i32).or(v.iter().find(|&&d| d > DPI as i32)).or(v.last()).map(|&d| d as u16)
    }

    /// What the pages are, for the printer.
    pub fn format(&self) -> &'static str { if self.apple { "image/urf" } else { "image/pwg-raster" } }

    /// `300/rotated` for one that takes grey pages, `300/rotated/srgb` for coloured ones only, `300/rotated/both`. (Which raster it is
    /// the word before says.)
    fn text(&self) -> String { format!("{}/{}{}", self.dpi, self.back.keyword(), ["", "/srgb", "/both"][self.kinds as usize]) }
    fn parse(t: &str) -> Option<Raster> {
        let mut p = t.split('/');
        let dpi = p.next()?.parse().ok().filter(|&d: &u16| (DPI_MIN..=DPI_MAX).contains(&(d as i32)))?;
        let back = Back::of(p.next()?)?;
        let kinds = match (p.next(), p.next()) { (None, _) => Kinds::Grey, (Some("srgb"), None) => Kinds::Colour, (Some("both"), None) => Kinds::Both, _ => return None };
        Some(Raster { dpi, back, kinds, apple: false })
    }
}

impl Can {
    /// From what it answered to Get-Printer-Attributes.
    pub fn of(r: &Response) -> Can {
        let copies = match r.get("copies-supported").and_then(|a| a.values.last()) { Some(&Value::Range(_, n) | &Value::Int(n)) => n.clamp(1, COPIES_MAX as i32) as u16, _ => 1 };
        let yes = |n: &str| matches!(r.get(n).and_then(|a| a.values.first()), Some(Value::Bool(true)));
        let modes = r.texts("print-color-mode-supported");
        let formats = r.texts("document-format-supported");
        let takes = |f: &str| formats.iter().any(|t| t.split(';').next().is_some_and(|t| t.trim().eq_ignore_ascii_case(f)));
        let mut papers: Vec<String> = Vec::new();
        let known = r.texts("media-supported");
        let common = PAPERS.iter().map(|p| p.0).filter(|p| known.contains(p));
        for p in r.text("media-default").into_iter().chain(r.texts("media-ready")).chain(common) {
            if is_paper(p) && papers.len() < PAPERS_MAX && !papers.iter().any(|q| q == p) { papers.push(String::from(p)); }
        }
        Can {
            copies,
            two_sided: r.texts("sides-supported").contains(&Sides::Long.keyword()),
            sides: r.text("sides-default").and_then(Sides::of).unwrap_or_default(),
            grey: modes.contains(&"monochrome") && (modes.contains(&"color") || yes("color-supported")),
            pages: yes("page-ranges-supported"),
            papers,
            text: takes("text/plain"),
            pdf: takes("application/pdf"),
            png: takes("image/png"),
            jpeg: takes("image/jpeg"),
            raster: takes("image/pwg-raster").then(|| Raster::of(r)).flatten().or_else(|| takes("image/urf").then(|| Raster::of_apple(r)).flatten()),
        }
    }

    /// A document of this type is no use to the printer as it is, and is sent as pages that are drawn here.
    pub fn drawn(&self, format: &str) -> bool {
        self.raster.is_some() && match format { "text/plain" => !self.text, "application/pdf" => !self.pdf, "image/png" => !self.png, "image/jpeg" => !self.jpeg, "image/bmp" => true, _ => false }
    }

    /// What can be chosen for a document of this type: pages that are drawn here can be any of them, any number of times. A
    /// picture has one page.
    pub fn with(mut self, format: &str) -> Can {
        if self.drawn(format) { (self.copies, self.pages) = (COPIES_MAX, !is_picture(format)); }
        self
    }

    pub fn text(&self) -> String {
        let mut t = format!("copies={}", self.copies);
        if self.two_sided { t.push_str(&format!(" sides={}", self.sides.keyword())); }
        if self.grey { t.push_str(" grey"); }
        if self.pages { t.push_str(" pages"); }
        if !self.papers.is_empty() { t.push_str(&format!(" papers={}", self.papers.join(","))); }
        for (has, word) in [(self.text, " text"), (self.pdf, " pdf"), (self.png, " png"), (self.jpeg, " jpeg")] { if has { t.push_str(word); } }
        if let Some(r) = &self.raster { t.push_str(&format!(" {}={}", if r.apple { "urf" } else { "raster" }, r.text())); }
        t
    }

    pub fn parse(t: &str) -> Option<Can> {
        let mut c = Can { copies: 1, ..Can::default() };
        for w in t.split_whitespace() {
            match w.split_once('=') {
                None if w == "grey" => c.grey = true,
                None if w == "pages" => c.pages = true,
                None if w == "text" => c.text = true,
                None if w == "pdf" => c.pdf = true,
                None if w == "png" => c.png = true,
                None if w == "jpeg" => c.jpeg = true,
                Some((k @ ("raster" | "urf"), r)) => c.raster = Some(Raster { apple: k == "urf", ..Raster::parse(r)? }),
                Some(("copies", n)) => c.copies = n.parse().ok().filter(|n| (1..=COPIES_MAX).contains(n))?,
                Some(("sides", s)) => { c.two_sided = true; c.sides = Sides::of(s)?; }
                Some(("papers", p)) => c.papers = p.split(',').filter(|p| is_paper(p)).take(PAPERS_MAX).map(String::from).collect(),
                _ => return None,
            }
        }
        Some(c)
    }

    /// What it does, for a person: `both sides, grey or colour, A4, Letter`.
    pub fn about(&self) -> String {
        let mut t: Vec<String> = Vec::new();
        if self.two_sided { t.push(String::from("both sides")); }
        if self.grey { t.push(String::from("colour")); }
        t.extend(self.papers.iter().take(4).map(|p| paper_name(p)));
        t.join(", ")
    }
}
