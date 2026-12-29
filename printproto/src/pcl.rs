//! Pages for printers that read PCL 5, HP's page language, and what most laser printers with a USB plug and no network still
//! take: each page as an image of black dots. It is made of the grey PWG raster (`raster`) that is drawn for the others, as
//! that comes, so no page has to be in memory.
use crate::raster::{HEAD, SYNC};
use alloc::format;
use alloc::vec::Vec;

/// The only fineness that all of them know.
pub const DPI: u16 = 300;

/// The papers PCL has a number for, those people use most first: the printers' word, the number, PJL's word, and how far from
/// the paper's left edge an image can begin, in dots (PCL 5 Printer Language Technical Reference, "Logical Page").
pub const PAPERS: [(&str, u16, &str, u32); 9] = [
    ("iso_a4_210x297mm", 26, "A4", 71), ("na_letter_8.5x11in", 2, "LETTER", 75), ("iso_a5_148x210mm", 25, "A5", 71), ("na_legal_8.5x14in", 3, "LEGAL", 75), ("iso_a3_297x420mm", 27, "A3", 71),
    ("na_ledger_11x17in", 6, "LEDGER", 75), ("iso_a6_105x148mm", 24, "A6", 71), ("jis_b5_182x257mm", 45, "JISB5", 71), ("na_number-10_4.125x9.5in", 81, "COM10", 75),
];
pub fn paper(keyword: &str) -> Option<&'static (&'static str, u16, &'static str, u32)> { PAPERS.iter().find(|p| p.0 == keyword) }

/// When each dot of an 8 by 8 field turns black as it gets darker: two round spots grow, in rows at 45 degrees. A laser printer
/// does not put single dots on paper reliably, but it does these.
const SPOTS: [[u8; 8]; 8] = [
    [38, 22, 16, 26, 46, 37, 34, 43], [24, 6, 2, 12, 32, 58, 61, 52], [20, 4, 0, 8, 28, 56, 63, 48], [29, 14, 10, 18, 40, 50, 45, 55],
    [47, 36, 33, 42, 39, 23, 17, 27], [35, 59, 60, 53, 25, 7, 3, 13], [30, 57, 62, 51, 21, 5, 1, 9], [41, 49, 44, 54, 31, 15, 11, 19],
];

/// The rows of a page that is under way.
struct Page { width: usize, left: usize, /// Rows left, and the number of the next one.
    rows: u32, y: u32, /// White rows that were not written yet.
    white: u32 }

/// Turns raster into PCL.
#[derive(Default)]
pub struct Pcl { held: Vec<u8>, begun: bool, page: Option<Page>, row: Vec<u8>, dots: Vec<u8> }

impl Pcl {
    /// The next bytes of the raster; what they make is added to `out`. False: they are no raster that is known here.
    pub fn feed(&mut self, raster: &[u8], out: &mut Vec<u8>) -> bool {
        let mut held = core::mem::take(&mut self.held);
        held.extend_from_slice(raster);
        let mut b = &held[..];
        let mut ok = true;
        loop {
            match self.some(b, out) { Some(0) => break, Some(n) => b = &b[n..], None => { ok = false; break } }
        }
        self.held = b.to_vec();
        ok
    }

    /// The end of the job.
    pub fn end(&mut self, out: &mut Vec<u8>) { if self.begun { out.extend_from_slice(b"\x1bE"); } }

    /// Reads one part: how many bytes it took, or 0 when more are needed.
    fn some(&mut self, b: &[u8], out: &mut Vec<u8>) -> Option<usize> {
        let Some(p) = &mut self.page else {
            if b.starts_with(SYNC) { return Some(SYNC.len()); }
            if b.len() < HEAD { return Some(0); }
            return self.head(&b[..HEAD], out).map(|_| HEAD);
        };
        // A row: how often it comes, then its dots, packed.
        let Some((&same, mut left)) = b.split_first() else { return Some(0) };
        self.row.clear();
        while self.row.len() < p.width {
            let Some((&n, rest)) = left.split_first() else { return Some(0) };
            let (n, k) = if n < 128 { (n as usize + 1, 1) } else { (257 - n as usize, 257 - n as usize) };
            if n > p.width - self.row.len() || k == 129 { return None; }
            let Some(d) = rest.get(..k) else { return Some(0) };
            if k == 1 { self.row.resize(self.row.len() + n, d[0]); } else { self.row.extend_from_slice(d); }
            left = &rest[k..];
        }
        let n = u32::from(same) + 1;
        if n > p.rows { return None; }
        for _ in 0..n { p.row(&self.row, &mut self.dots, out); }
        p.rows -= n;
        if p.rows == 0 { out.extend_from_slice(b"\x1b*rB\x0c"); self.page = None; }
        Some(b.len() - left.len())
    }

    /// The beginning of a page, and before the first one that of the job.
    fn head(&mut self, h: &[u8], out: &mut Vec<u8>) -> Option<()> {
        let int = |o: usize| u32::from_be_bytes([h[o], h[o + 1], h[o + 2], h[o + 3]]);
        let (width, rows) = (int(372), int(376));
        let name = h[1732..].split(|&c| c == 0).next().and_then(|n| core::str::from_utf8(n).ok())?;
        let paper = paper(name)?;
        // Grey, one byte for a dot, not turned.
        if int(276) != DPI as u32 || int(388) != 8 || !(1..=32_000).contains(&width) || rows == 0 || rows > 32_000 || int(392) != width || width <= 2 * paper.3 || int(456) != 1 || int(460) != 1 { return None; }
        if !self.begun {
            self.begun = true;
            let sides = if int(272) == 0 { 0 } else if int(368) == 0 { 1 } else { 2 };
            // A clean start; the paper, upright, no margin at the top, and nothing left out between pages; its sides.
            out.extend_from_slice(format!("\x1bE\x1b&l{}A\x1b&l0O\x1b&l0E\x1b&l0L\x1b&l{sides}S\x1b*t{DPI}R", paper.1).as_bytes());
        }
        let width = width - 2 * paper.3;
        // An image as wide as the page can be, from its upper left corner on, with packed rows.
        out.extend_from_slice(format!("\x1b*p0x0Y\x1b*r0F\x1b*r{width}S\x1b*r0A\x1b*b2M").as_bytes());
        self.page = Some(Page { width: int(372) as usize, left: paper.3 as usize, rows, y: 0, white: 0 });
        Some(())
    }
}

impl Page {
    fn row(&mut self, grey: &[u8], dots: &mut Vec<u8>, out: &mut Vec<u8>) {
        let spots = &SPOTS[self.y as usize % 8];
        self.y += 1;
        dots.clear();
        if grey.iter().any(|&g| g != 255) {
            for part in grey[self.left..self.width - self.left].chunks(8) {
                let mut b = 0u8;
                for (x, &g) in part.iter().enumerate() { b |= u8::from((255 - g as u32) * 64 > spots[x] as u32 * 255 + 127) << (7 - x); }
                dots.push(b);
            }
            while dots.last() == Some(&0) { dots.pop(); }
        }
        if dots.is_empty() { self.white += 1; return; }
        if self.white > 0 { out.extend_from_slice(format!("\x1b*b{}Y", self.white).as_bytes()); self.white = 0; }
        let mut packed = Vec::with_capacity(dots.len() + 2);
        pack(dots, &mut packed);
        out.extend_from_slice(format!("\x1b*b{}W", packed.len()).as_bytes());
        out.extend_from_slice(&packed);
    }
}

/// As TIFF packs bits: a byte of 0 to 127 says that one more than that follow as they are, one from 129 on that the next comes
/// 257 less it times.
fn pack(mut b: &[u8], out: &mut Vec<u8>) {
    while let Some(&first) = b.first() {
        let same = b.iter().take(128).take_while(|&&x| x == first).count();
        if same > 1 {
            out.extend([(257 - same) as u8, first]);
            b = &b[same..];
            continue;
        }
        // Up to the next three that are the same: two are no shorter that way.
        let n = (1..b.len().min(128)).find(|&i| b[i..].starts_with(&[b[i]; 3])).unwrap_or(b.len().min(128));
        out.push(n as u8 - 1);
        out.extend_from_slice(&b[..n]);
        b = &b[n..];
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::raster::{self, Rows};

    /// What a printer makes of PCL: its pages, as rows of dots, and the commands it met before the first one.
    fn printed(mut b: &[u8]) -> (alloc::string::String, Vec<Vec<Vec<bool>>>) {
        let (mut pages, mut page, mut first) = (Vec::new(), Vec::new(), alloc::string::String::new());
        while let Some(&c) = b.first() {
            if c == 0xC { pages.push(core::mem::take(&mut page)); b = &b[1..]; continue; }
            assert_eq!(c, 0x1b);
            if b[1] == b'E' { b = &b[2..]; continue; }
            let end = 3 + b[3..].iter().position(|c| c.is_ascii_uppercase()).unwrap();
            let words = core::str::from_utf8(&b[1..=end]).unwrap();
            b = &b[end + 1..];
            let n = || words[2..words.len() - 1].parse::<usize>().unwrap();
            match (&words[..2], &words[words.len() - 1..]) {
                ("*b", "Y") => page.resize(page.len() + n(), Vec::new()),
                ("*b", "W") => {
                    let (mut d, rest) = b.split_at(n());
                    b = rest;
                    let mut row = Vec::new();
                    while let Some(&k) = d.first() {
                        if k < 128 { row.extend(&d[1..k as usize + 2]); d = &d[k as usize + 2..]; } else { row.resize(row.len() + 257 - k as usize, d[1]); d = &d[2..]; }
                    }
                    page.push(row.iter().flat_map(|b| (0..8).map(move |i| b << i & 128 != 0)).collect());
                }
                _ => if pages.is_empty() && page.is_empty() { first.push_str(words); }
            }
        }
        (first, pages)
    }

    fn page(pages: u32, duplex: bool) -> raster::Page<'static> {
        raster::Page { dpi: 300, width: 2480, height: 3507, paper: "iso_a4_210x297mm", size: (21000, 29700), colour: false, duplex, short: false, turned: (false, false), pages, apple: false }
    }

    #[test]
    fn pages_as_dots() {
        let mut r = Vec::from(&SYNC[..]);
        for k in 0..2u32 {
            let p = page(2, true);
            p.head(&mut r);
            let mut rows = Rows::new(&p);
            rows.push(&[255; 2480], 100, &mut r);
            // A black bar, a middle grey field, a grey wedge.
            let row: Vec<u8> = (0..2480).map(|x| match x { 171..=270 => 0, 471..=870 => 128, 1071..=1326 => (x - 1071) as u8, _ => 255 }).collect();
            rows.push(&row, 80 + k, &mut r);
            rows.push(&[255; 2480], 3507 - 180 - k, &mut r);
            rows.flush(&mut r);
        }
        // Whichever way it is cut.
        let mut all: Vec<Vec<u8>> = Vec::new();
        for cut in [r.len(), 1, 1000] {
            let (mut p, mut out) = (Pcl::default(), Vec::new());
            for part in r.chunks(cut) { assert!(p.feed(part, &mut out)); }
            p.end(&mut out);
            all.push(out);
        }
        assert!(all[0] == all[1] && all[0] == all[2]);
        let (first, pages) = printed(&all[0]);
        assert_eq!(first, "&l26A&l0O&l0E&l0L&l1S*t300R*p0x0Y*r0F*r2338S*r0A*b2M");
        assert!(all[0].starts_with(b"\x1bE\x1b&l26A") && all[0].ends_with(b"\x1b*rB\x0c\x1bE") && all[0].len() < 60_000);
        assert_eq!(pages.iter().map(|p| p.len()).collect::<Vec<_>>(), [180, 181]);
        let p = &pages[1];
        assert!(p[..100].iter().all(|r| r.is_empty()) && p[100..].iter().all(|r| !r.is_empty()));
        let dark = |x: core::ops::Range<usize>| p[100..180].iter().map(|r| x.clone().filter(|&x| r.get(x) == Some(&true)).count()).sum::<usize>() * 100 / (80 * x.len());
        // (An image begins 71 dots from the edge.)
        assert_eq!((dark(100..200), dark(0..100), dark(200..400)), (100, 0, 0));
        assert_eq!(dark(400..800), 50);
        // Lighter and lighter.
        let steps: Vec<usize> = (0..16).map(|k| dark(1000 + k * 16..1016 + k * 16)).collect();
        assert!(steps.windows(2).all(|w| w[0] >= w[1]) && steps[0] >= 93 && steps[15] <= 6, "{steps:?}");
    }

    #[test]
    fn what_is_no_page() {
        let good = { let mut r = Vec::new(); page(1, false).head(&mut r); r };
        let feed = |b: &[u8]| { let mut o = Vec::new(); let mut p = Pcl::default(); let ok = p.feed(b, &mut o); p.end(&mut o); (ok, o) };
        assert!(feed(&good).0);
        for (at, v) in [(276, 600u32), (388, 24), (372, 100), (372, u32::MAX), (376, 0), (456, u32::MAX), (1732, 0)] {
            let mut h = good.clone();
            h[at..at + 4].copy_from_slice(&v.to_be_bytes());
            assert_eq!(feed(&h), (false, Vec::new()), "{at}");
        }
        // A row longer than the page, and more rows than it has.
        assert!(!feed(&[&good[..], &[0], &[127, 0].repeat(19), &[127, 0]].concat()).0);
        let mut h = good.clone();
        h[376..380].copy_from_slice(&3u32.to_be_bytes());
        assert!(!feed(&[&h[..], &[3], &[127, 0].repeat(19), &[47, 0]].concat()).0);
        assert!(feed(&[&h[..], &[2], &[127, 0].repeat(19), &[47, 0]].concat()).0);
        assert_eq!(feed(b""), (true, Vec::new()));
    }

    #[test]
    fn packed_rows() {
        for (row, want) in [(&[1u8, 2, 3][..], &[2, 1, 2, 3][..]), (&[7; 130], &[129, 7, 255, 7]), (&[1, 1, 2], &[255, 1, 0, 2]), (&[1, 2, 2, 3, 3, 3], &[2, 1, 2, 2, 254, 3])] {
            let mut o = Vec::new();
            pack(row, &mut o);
            assert_eq!(o, want);
        }
        let mut o = Vec::new();
        pack(&(0..=255).collect::<Vec<u8>>(), &mut o);
        assert_eq!((o.len(), o[0], o[129]), (258, 127, 127));
    }
}
