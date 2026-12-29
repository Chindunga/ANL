//! Pages as PWG raster (PWG 5102.4), which every IPP Everywhere printer takes, or as Apple raster, which every AirPrint
//! printer does and some take alone: a header for each page, and its rows of
//! pixels, the same ones only once, with runs of the same pixel shortened. It is written row by row, so that no page has
//! to be in memory.
use alloc::vec::Vec;

/// What the file starts with, before the first page.
pub const SYNC: &[u8; 4] = b"RaS2";
/// Length of a page's header.
pub const HEAD: usize = 1796;
/// The same of Apple raster; the number of pages comes after it.
pub const APPLE: &[u8; 8] = b"UNIRAST\0";
pub const APPLE_HEAD: usize = 32;

/// How the back of a sheet has to be turned for the printer (`pwg-raster-document-sheet-back`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Back { #[default] Normal, Flipped, Rotated, Tumble }

impl Back {
    const WORDS: [&'static str; 4] = ["normal", "flipped", "rotated", "manual-tumble"];
    pub fn keyword(self) -> &'static str { Back::WORDS[self as usize] }
    pub fn of(k: &str) -> Option<Back> { [Back::Normal, Back::Flipped, Back::Rotated, Back::Tumble].into_iter().find(|b| b.keyword() == k) }
    /// Whether the back is mirrored across the paper's width and along its length. `short`: the sheets are turned on their
    /// short edge.
    pub fn turned(self, short: bool) -> (bool, bool) {
        match (self, short) {
            (Back::Flipped, false) => (false, true),
            (Back::Flipped, true) => (true, false),
            (Back::Rotated, false) | (Back::Tumble, true) => (true, true),
            _ => (false, false),
        }
    }
}

/// A page, for its header.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Page<'a> {
    /// Dots per inch, both ways.
    pub dpi: u32,
    /// In dots.
    pub width: u32,
    pub height: u32,
    /// The paper: its keyword, and its size in hundredths of a millimetre.
    pub paper: &'a str,
    pub size: (u32, u32),
    /// Three bytes for a pixel (sRGB) instead of one (grey).
    pub colour: bool,
    /// Printed on both sides, and turned on the short edge.
    pub duplex: bool,
    pub short: bool,
    /// Its rows and pixels come the other way round (`Back::turned`).
    pub turned: (bool, bool),
    /// Pages of the whole job.
    pub pages: u32,
    /// As Apple raster.
    pub apple: bool,
}

impl Page<'_> {
    pub fn pixel(&self) -> usize { if self.colour { 3 } else { 1 } }
    pub fn row_bytes(&self) -> usize { self.width as usize * self.pixel() }

    /// What the file starts with, before the header of the first page.
    pub fn begin(&self, out: &mut Vec<u8>) {
        if !self.apple { return out.extend_from_slice(SYNC); }
        out.extend_from_slice(APPLE);
        out.extend_from_slice(&self.pages.to_be_bytes());
    }

    /// The header.
    pub fn head(&self, out: &mut Vec<u8>) { if self.apple { self.apple_head(out) } else { self.pwg_head(out) } }

    /// Apple has published none of this; it is what CUPS writes and reads. The rows are the same as in PWG raster.
    fn apple_head(&self, out: &mut Vec<u8>) {
        // Bits of a pixel; sGray or sRGB; one side, or both, turned on the short or the long edge; normal quality; the paper's
        // kind and tray are the printer's to choose.
        out.extend([8 * self.pixel() as u8, self.colour as u8, if !self.duplex { 1 } else if self.short { 2 } else { 3 }, 4, 0, 0, 0, 0, 0, 0, 0, 0]);
        for v in [self.width, self.height, self.dpi, 0, 0] { out.extend_from_slice(&v.to_be_bytes()); }
    }

    /// The header of PWG raster. What is not named here is 0, as the standard has it for what is reserved or left to the printer. It is,
    /// byte for byte, the one CUPS 2.4 writes for the same page: what printers were tried with.
    fn pwg_head(&self, out: &mut Vec<u8>) {
        let at = out.len();
        out.resize(at + HEAD, 0);
        let h = &mut out[at..];
        let mut text = |o: usize, t: &str| { let n = t.len().min(63); h[o..o + n].copy_from_slice(&t.as_bytes()[..n]); };
        text(0, "PwgRaster");
        text(1732, self.paper);
        let mut int = |o: usize, v: u32| h[o..o + 4].copy_from_slice(&v.to_be_bytes());
        let points = |mm100: u32| mm100 as f32 * 72.0 / 2540.0;
        int(272, self.duplex as u32);
        int(276, self.dpi);
        int(280, self.dpi);
        int(292, points(self.size.0) as u32);
        int(296, points(self.size.1) as u32);
        int(340, 1);
        int(352, points(self.size.0) as u32);
        int(356, points(self.size.1) as u32);
        int(368, self.short as u32);
        int(372, self.width);
        int(376, self.height);
        int(384, 8);
        int(388, 8 * self.pixel() as u32);
        int(392, self.row_bytes() as u32);
        // Colours one after the other in a pixel; sGray or sRGB.
        int(400, if self.colour { 19 } else { 18 });
        int(420, self.pixel() as u32);
        int(452, self.pages);
        let way = |turned: bool| if turned { u32::MAX } else { 1 };
        int(456, way(self.turned.0));
        int(460, way(self.turned.1));
        // White, where a printer has a colour of its own to put in.
        int(480, 0xFF_FFFF);
    }
}

/// Writes the rows of a page.
pub struct Rows { pixel: usize, last: Vec<u8>, same: u32 }

impl Rows {
    pub fn new(p: &Page) -> Rows { Rows { pixel: p.pixel(), last: Vec::new(), same: 0 } }

    /// `n` more rows that look like this one (`row_bytes` long).
    pub fn push(&mut self, row: &[u8], n: u32, out: &mut Vec<u8>) {
        if self.same > 0 && self.last != row { self.flush(out); }
        if self.same == 0 { self.last.clear(); self.last.extend_from_slice(row); }
        self.same += n;
    }

    /// Writes what is still held back. After the last row of a page.
    pub fn flush(&mut self, out: &mut Vec<u8>) {
        while self.same > 0 {
            let n = self.same.min(256);
            out.push((n - 1) as u8);
            if self.pixel == 3 { pack::<3>(&self.last, out) } else { pack::<1>(&self.last, out) }
            self.same -= n;
        }
    }
}

/// One row: a byte of 0 to 127 says that the next pixel comes once more than that, one from 129 on that 257 less it pixels
/// follow as they are.
fn pack<const PX: usize>(row: &[u8], out: &mut Vec<u8>) {
    let mut left = row.as_chunks::<PX>().0;
    while let Some(first) = left.first() {
        let most = &left[..left.len().min(128)];
        let mut k = most.iter().take_while(|p| *p == first).count();
        if k == 1 {
            // Pixels up to the next two that are the same.
            k = 1 + left[1..].windows(2).take(127).take_while(|p| p[0] != p[1]).count();
            // (The last one of the row is alone.)
            if k + 1 == left.len() && k < 128 { k += 1; }
            if k > 1 {
                out.push((257 - k) as u8);
                out.extend_from_slice(left[..k].as_flattened());
                left = &left[k..];
                continue;
            }
        }
        out.push((k - 1) as u8);
        out.extend_from_slice(first);
        left = &left[k..];
    }
}
