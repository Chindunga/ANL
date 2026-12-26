//! Pictures of the screen, written as PNG a piece at a time: a whole screen takes longer than the desktop may stand still.
use alloc::{boxed::Box, vec, vec::Vec};
use miniz_oxide::deflate::core::{compress, create_comp_flags_from_zip_params, CompressorOxide, TDEFLFlush, TDEFLStatus};

/// The most one piece has (it goes to the file system in one call), and how much of the picture is looked at for it.
pub const PIECE: usize = 40 << 10;
const LOOK: usize = 96 << 10;
/// Zlib's level: screens are flat, and more effort takes little off them.
const LEVEL: i32 = 4;

const CRC: [u32; 256] = {
    let (mut t, mut i) = ([0u32; 256], 0);
    while i < 256 {
        let (mut c, mut k) = (i as u32, 0);
        while k < 8 { c = if c & 1 != 0 { 0xEDB8_8320 ^ c >> 1 } else { c >> 1 }; k += 1; }
        t[i] = c;
        i += 1;
    }
    t
};

/// Length, name, contents and the sum of the last two.
fn chunk(out: &mut Vec<u8>, name: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    let from = out.len();
    out.extend_from_slice(name);
    out.extend_from_slice(data);
    let sum = !out[from..].iter().fold(!0u32, |c, b| CRC[(c as u8 ^ b) as usize] ^ c >> 8);
    out.extend_from_slice(&sum.to_be_bytes());
}

/// A picture on its way into a file.
pub struct Png {
    pub w: usize,
    pub h: usize,
    /// 0xAARRGGBB; the top byte counts only with `alpha`.
    px: Vec<u32>,
    alpha: bool,
    y: usize,
    /// The rows ready to be packed, from `at` on, and the one before in its plain bytes.
    rows: Vec<u8>,
    at: usize,
    above: Vec<u8>,
    z: Box<CompressorOxide>,
    begun: bool,
    done: bool,
}

impl Png {
    /// None: there is nothing in it.
    pub fn new(w: usize, h: usize, px: Vec<u32>, alpha: bool) -> Option<Png> {
        if w == 0 || h == 0 || px.len() != w * h { return None; }
        let bpp = if alpha { 4 } else { 3 };
        let z = Box::new(CompressorOxide::new(create_comp_flags_from_zip_params(LEVEL, 15, 0)));
        Some(Png { w, h, px, alpha, y: 0, rows: Vec::new(), at: 0, above: vec![0; w * bpp], z, begun: false, done: false })
    }

    pub fn done(&self) -> bool { self.done }

    /// The next bytes of the file; there may be none yet.
    pub fn piece(&mut self) -> Vec<u8> {
        let mut out = Vec::new();
        if self.done { return out; }
        if !core::mem::replace(&mut self.begun, true) {
            out.extend_from_slice(b"\x89PNG\r\n\x1a\n");
            let mut head = Vec::with_capacity(13);
            head.extend_from_slice(&(self.w as u32).to_be_bytes());
            head.extend_from_slice(&(self.h as u32).to_be_bytes());
            head.extend_from_slice(&[8, if self.alpha { 6 } else { 2 }, 0, 0, 0]);
            chunk(&mut out, b"IHDR", &head);
            chunk(&mut out, b"sRGB", &[0]);
        }
        let mut packed = vec![0u8; PIECE - 128];
        let (mut n, mut looked) = (0, 0);
        while n < packed.len() {
            if self.at == self.rows.len() {
                if looked >= LOOK { break; }
                self.rows.clear();
                self.at = 0;
                while self.y < self.h && self.rows.len() < LOOK / 4 { self.row(); }
                looked += self.rows.len();
            }
            let last = self.y == self.h;
            let (status, took, gave) = compress(&mut self.z, &self.rows[self.at..], &mut packed[n..], if last { TDEFLFlush::Finish } else { TDEFLFlush::None });
            self.at += took;
            n += gave;
            // Nothing else can go wrong here: the buffers are what it asks for.
            if status != TDEFLStatus::Okay || (last && took == 0 && gave == 0) { self.done = true; break; }
        }
        if n > 0 { chunk(&mut out, b"IDAT", &packed[..n]); }
        if self.done { chunk(&mut out, b"IEND", &[]); self.px = Vec::new(); }
        out
    }

    /// Adds the next row to `rows`: as it is, or as what differs from the pixel before or from the row above, whichever
    /// is likely to be shortest.
    fn row(&mut self) {
        let bpp = if self.alpha { 4 } else { 3 };
        let mut now = Vec::with_capacity(self.w * bpp);
        for &p in &self.px[self.y * self.w..(self.y + 1) * self.w] {
            now.extend_from_slice(&[(p >> 16) as u8, (p >> 8) as u8, p as u8]);
            if self.alpha { now.push((p >> 24) as u8); }
        }
        let cost = |d: u8| (d as i8).unsigned_abs() as u32;
        let left = |i: usize| if i < bpp { 0 } else { now[i - bpp] };
        let plain: u32 = now.iter().map(|&b| cost(b)).sum();
        let sub: u32 = (0..now.len()).map(|i| cost(now[i].wrapping_sub(left(i)))).sum();
        let up: u32 = now.iter().zip(&self.above).map(|(a, b)| cost(a.wrapping_sub(*b))).sum();
        if up <= sub && up <= plain {
            self.rows.push(2);
            self.rows.extend(now.iter().zip(&self.above).map(|(a, b)| a.wrapping_sub(*b)));
        } else if sub <= plain {
            self.rows.push(1);
            self.rows.extend((0..now.len()).map(|i| now[i].wrapping_sub(left(i))));
        } else {
            self.rows.push(0);
            self.rows.extend_from_slice(&now);
        }
        self.above = now;
        self.y += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Reads a file made here, and checks that it is made as the format says.
    fn read(b: &[u8]) -> (usize, usize, Vec<u32>) {
        assert_eq!(&b[..8], b"\x89PNG\r\n\x1a\n");
        let word = |at: usize| u32::from_be_bytes(b[at..at + 4].try_into().unwrap()) as usize;
        let (mut at, mut z, mut names) = (8, Vec::new(), Vec::new());
        let (mut w, mut h, mut bpp) = (0, 0, 0);
        while at < b.len() {
            let (n, name) = (word(at), &b[at + 4..at + 8]);
            let data = &b[at + 8..at + 8 + n];
            let mut again = Vec::new();
            chunk(&mut again, name.try_into().unwrap(), data);
            assert_eq!(again, b[at..at + 12 + n], "the sum of {names:?}");
            match name {
                b"IHDR" => { (w, h) = (word(at + 8), word(at + 12)); assert_eq!(data[8], 8); bpp = if data[9] == 6 { 4 } else { 3 }; }
                b"IDAT" => z.extend_from_slice(data),
                _ => {}
            }
            names.push(name.to_vec());
            at += 12 + n;
        }
        assert_eq!((names.first().unwrap().as_slice(), names.last().unwrap().as_slice(), at), (&b"IHDR"[..], &b"IEND"[..], b.len()));
        let raw = miniz_oxide::inflate::decompress_to_vec_zlib(&z).expect("the packed rows");
        assert_eq!(raw.len(), h * (1 + w * bpp));
        let (mut above, mut px) = (vec![0u8; w * bpp], Vec::new());
        for r in raw.chunks(1 + w * bpp) {
            let mut now = r[1..].to_vec();
            for i in 0..now.len() {
                let with = match r[0] { 0 => 0, 1 => if i < bpp { 0 } else { now[i - bpp] }, 2 => above[i], f => panic!("filter {f}") };
                now[i] = now[i].wrapping_add(with);
            }
            px.extend(now.chunks(bpp).map(|p| (if bpp == 4 { p[3] as u32 } else { 0 }) << 24 | (p[0] as u32) << 16 | (p[1] as u32) << 8 | p[2] as u32));
            above = now;
        }
        (w, h, px)
    }

    fn written(w: usize, h: usize, px: Vec<u32>, alpha: bool) -> Vec<u8> {
        let mut p = Png::new(w, h, px, alpha).unwrap();
        let (mut b, mut n) = (Vec::new(), 0);
        while !p.done() {
            let more = p.piece();
            assert!(more.len() <= PIECE, "a piece of {}", more.len());
            b.extend(more);
            n += 1;
            assert!(n < 10_000, "it never ends");
        }
        assert!(p.piece().is_empty());
        b
    }

    #[test]
    fn a_picture_comes_back_as_it_was() {
        // Flat, a slope, and noise, which cannot be packed; one pixel, one row, one column.
        let mut r = 0x2545_F491_4F6C_DD1Du64;
        let mut noise = || { r ^= r << 13; r ^= r >> 7; r ^= r << 17; r as u32 };
        for (w, h) in [(1, 1), (1, 300), (3000, 1), (640, 480), (1283, 333)] {
            let flat = vec![0x0020_3040; w * h];
            let slope: Vec<u32> = (0..w * h).map(|i| ((i % w) as u32 & 0xFF) << 16 | ((i / w) as u32 & 0xFF) << 8 | 0x7F).collect();
            let wild: Vec<u32> = (0..w * h).map(|_| noise()).collect();
            for px in [flat, slope, wild] {
                for alpha in [false, true] {
                    let want: Vec<u32> = px.iter().map(|p| if alpha { *p } else { p & 0xFF_FFFF }).collect();
                    assert!(read(&written(w, h, px.clone(), alpha)) == (w, h, want), "{w}x{h}, alpha {alpha}");
                }
            }
        }
        assert!(Png::new(0, 5, Vec::new(), false).is_none() && Png::new(2, 2, vec![0; 3], false).is_none());
    }

    #[test]
    fn a_flat_screen_is_a_small_file() {
        assert!(written(1920, 1080, vec![0x0011_2233; 1920 * 1080], false).len() < 40_000);
    }
}
