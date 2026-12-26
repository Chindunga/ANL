//! Pictures as they come out: every kind of PNG and BMP, made here from known pixels; JPEG files made by libjpeg's `cjpeg`, against
//! what its `djpeg` makes of them (`tests/data`); parts and sizes; and damaged files.
use miniz_oxide::deflate::compress_to_vec_zlib;
use pictures::{is_picture, look, Format, Info, Job, Source, Turn, Want, Why, PIXELS_MAX};

const BEHIND: u32 = 0x204060;

fn made(data: &[u8], want: impl FnOnce(&Info) -> Want) -> Result<(Want, Vec<u8>, bool), Why> {
    let mut j = Job::new(data, BEHIND, want)?;
    let mut steps = 0;
    while !j.step()? { steps += 1; assert!(steps < 100_000, "it never ends"); }
    assert!(j.step()?);
    let (w, d) = (j.want, j.damaged());
    let px = j.take();
    assert_eq!(px.len(), w.to_w as usize * w.to_h as usize * 3);
    Ok((w, px, d))
}
fn whole(i: &Info) -> Want { Want { x: 0, y: 0, w: i.w, h: i.h, to_w: i.w, to_h: i.h } }
fn all(data: &[u8]) -> Vec<u8> { let (_, px, damaged) = made(data, whole).unwrap(); assert!(!damaged); px }
fn cut(px: &[u8], w: u32, (x, y, cw, ch): (u32, u32, u32, u32)) -> Vec<u8> { (y..y + ch).flat_map(|r| px[(r * w + x) as usize * 3..(r * w + x + cw) as usize * 3].to_vec()).collect() }

/// A file's bytes with a sum that is not checked here (the packing has its own).
fn chunk(out: &mut Vec<u8>, name: &[u8; 4], data: &[u8]) {
    out.extend((data.len() as u32).to_be_bytes());
    out.extend(name);
    out.extend(data);
    out.extend([0; 4]);
}
/// Samples (as stored, up to 16 bits) of a picture in one of the standard's kinds.
struct Raw { w: usize, h: usize, depth: usize, colour: u8, n: usize, s: Vec<u16> }
impl Raw {
    fn new(w: usize, h: usize, depth: usize, colour: u8) -> Raw {
        let n = match colour { 2 => 3, 4 => 2, 6 => 4, _ => 1 };
        let mut x = 7u32;
        let s = (0..w * h * n).map(|_| { x = x.wrapping_mul(1_103_515_245).wrapping_add(12_345); (x >> 12) as u16 & ((1u32 << depth) - 1) as u16 }).collect();
        Raw { w, h, depth, colour, n, s }
    }
    fn packed(&self, rows: &[(usize, Vec<usize>)], filters: bool) -> Vec<u8> {
        let bpp = (self.depth * self.n).div_ceil(8);
        let (mut out, mut above) = (Vec::new(), Vec::new());
        for (k, (y, xs)) in rows.iter().enumerate() {
            let (mut row, mut bits) = (Vec::new(), 0);
            for x in xs { for c in 0..self.n {
                let v = self.s[(y * self.w + x) * self.n + c];
                if self.depth == 16 { row.extend(v.to_be_bytes()); } else {
                    if bits % 8 == 0 { row.push(0); }
                    *row.last_mut().unwrap() |= (v as u8) << (8 - self.depth - bits % 8);
                    bits += self.depth;
                }
            } }
            if above.len() != row.len() { above = vec![0; row.len()]; }
            let f = if filters { k % 5 } else { 0 };
            out.push(f as u8);
            for i in 0..row.len() {
                let (l, u, c) = (if i >= bpp { row[i - bpp] } else { 0 } as i32, above[i] as i32, if i >= bpp { above[i - bpp] } else { 0 } as i32);
                let p = l + u - c;
                let paeth = *[l, u, c].iter().min_by_key(|v| (p - **v).abs()).unwrap();
                out.push(row[i].wrapping_sub([0, l, u, (l + u) / 2, paeth][f] as u8));
            }
            above = row;
        }
        out
    }
    fn png(&self, laced: bool, extra: &[(&[u8; 4], Vec<u8>)], piece: usize) -> Vec<u8> {
        let mut data = Vec::new();
        let passes: &[(usize, usize, usize, usize)] = if laced { &[(0, 0, 8, 8), (4, 0, 8, 8), (0, 4, 4, 8), (2, 0, 4, 4), (0, 2, 2, 4), (1, 0, 2, 2), (0, 1, 1, 2)] } else { &[(0, 0, 1, 1)] };
        for &(x, y, dx, dy) in passes {
            let xs: Vec<usize> = (x..self.w).step_by(dx).collect();
            let rows: Vec<_> = (y..self.h).step_by(dy).filter(|_| !xs.is_empty()).map(|y| (y, xs.clone())).collect();
            data.extend(self.packed(&rows, true));
        }
        let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
        let mut head = Vec::new();
        head.extend((self.w as u32).to_be_bytes());
        head.extend((self.h as u32).to_be_bytes());
        head.extend([self.depth as u8, self.colour, 0, 0, laced as u8]);
        chunk(&mut out, b"IHDR", &head);
        chunk(&mut out, b"tEXt", b"Comment\0nothing");
        for (n, d) in extra { chunk(&mut out, n, d); }
        for d in compress_to_vec_zlib(&data, 6).chunks(piece) { chunk(&mut out, b"IDAT", d); }
        chunk(&mut out, b"IEND", &[]);
        out
    }
    /// What each pixel is, worked out from the samples.
    fn pixels(&self, palette: &[[u8; 4]], clear: Option<&[u16]>) -> Vec<u8> {
        let eight = |v: u16| if self.depth == 16 { (v >> 8) as u8 } else { (v as u32 * 255 / ((1 << self.depth) - 1)) as u8 };
        self.s.chunks(self.n).flat_map(|s| {
            let (c, a) = match self.colour {
                0 => ([eight(s[0]); 3], if clear == Some(s) { 0 } else { 255 }),
                2 => ([eight(s[0]), eight(s[1]), eight(s[2])], if clear == Some(s) { 0 } else { 255 }),
                3 => { let p = palette.get(s[0] as usize).copied().unwrap_or([0, 0, 0, 255]); ([p[0], p[1], p[2]], p[3]) }
                4 => ([eight(s[0]); 3], eight(s[1])),
                _ => ([eight(s[0]), eight(s[1]), eight(s[2])], eight(s[3])),
            };
            [0, 1, 2].map(|i| { let b = (BEHIND >> (16 - 8 * i)) & 255; ((c[i] as u32 * a as u32 + b * (255 - a as u32)) as f64 / 255.0).round() as u8 })
        }).collect()
    }
}

#[test]
fn every_kind_of_png() {
    let palette: Vec<[u8; 4]> = (0..200u32).map(|i| [i as u8, (i * 7) as u8, (255 - i) as u8, if i < 40 { (i * 6) as u8 } else { 255 }]).collect();
    let list = |n: usize| -> Vec<(&[u8; 4], Vec<u8>)> { vec![(b"PLTE", palette[..n].iter().flat_map(|p| [p[0], p[1], p[2]]).collect()), (b"tRNS", palette[..n.min(40)].iter().map(|p| p[3]).collect())] };
    let mut seen = 0;
    for (colour, depths) in [(0u8, &[1usize, 2, 4, 8, 16][..]), (2, &[8, 16]), (3, &[1, 2, 4, 8]), (4, &[8, 16]), (6, &[8, 16])] { for &depth in depths { for (w, h) in [(1, 1), (3, 5), (8, 8), (37, 23), (2, 1), (1, 9)] {
        let r = Raw::new(w, h, depth, colour);
        let n = 200.min(1 << depth);
        // One colour of a picture without its own is the one that is not there.
        let clear: Option<Vec<u16>> = matches!(colour, 0 | 2).then(|| r.s[..r.n].to_vec());
        let extra = if colour == 3 { list(n) } else { clear.iter().map(|c| (b"tRNS", c.iter().flat_map(|v| v.to_be_bytes()).collect())).collect() };
        let want = r.pixels(&palette[..n], clear.as_deref());
        for laced in [false, true] {
            let png = r.png(laced, &extra, [1, 13, 100_000][seen % 3]);
            assert_eq!(look(&png[..]), Ok(Info { format: Format::Png, w: w as u32, h: h as u32, turn: Turn::NONE }));
            let got = all(&png);
            assert!(got.iter().zip(&want).all(|(a, b)| a.abs_diff(*b) <= 1), "colour {colour}, depth {depth}, {w}x{h}, laced {laced}");
            // Any part is what the whole has there.
            let (x, y) = (w as u32 / 3, h as u32 / 2);
            let part = (x, y, w as u32 - x, (h as u32 - y).min(4));
            let (_, px, _) = made(&png, |_| Want { x: part.0, y: part.1, w: part.2, h: part.3, to_w: part.2, to_h: part.3 }).unwrap();
            assert_eq!(px, cut(&got, w as u32, part));
            seen += 1;
        }
    } } }
}

#[test]
fn smaller_ones_are_averages() {
    // Black and white columns: grey at half the width, and as bright as before in any size.
    let (w, h) = (90usize, 60usize);
    let r = Raw { w, h, depth: 8, colour: 0, n: 1, s: (0..w * h).map(|i| if i % w % 2 == 0 { 0 } else { 255 }).collect() };
    let png = r.png(false, &[], 1000);
    let to = |tw, th| made(&png, |i| Want { to_w: tw, to_h: th, ..whole(i) }).unwrap().1;
    assert!(to(45, 60).iter().all(|v| v.abs_diff(127) <= 1));
    for (tw, th) in [(45, 7), (30, 20), (89, 59), (31, 60), (90, 13), (1, 1), (7, 1)] {
        let px = to(tw, th);
        let mean = px.iter().map(|v| *v as u64).sum::<u64>() as f64 / px.len() as f64;
        assert!((mean - 127.5).abs() < 2.0, "{tw}x{th}: {mean}");
    }
    // It is never made larger, and a part that is not there is moved to where there is one.
    let (t, _, _) = made(&png, |_| Want { x: 500, y: 59, w: 10, h: 10, to_w: 50, to_h: 50 }).unwrap();
    assert_eq!(t, Want { x: 89, y: 59, w: 1, h: 1, to_w: 1, to_h: 1 });
    let big = Raw::new(3000, 2, 1, 0).png(true, &[], 1000);
    assert_eq!(made(&big, |i| Want { to_w: 500, to_h: 1, ..whole(i) }).unwrap().1.len(), 1500);
    assert!(PIXELS_MAX < 4000 * 4000);
}

macro_rules! data { ($n:literal) => { include_bytes!(concat!("data/", $n)) } }

#[test]
fn jpeg_as_libjpeg_has_it() {
    let files: [(&str, &[u8], &[u8]); 8] = [
        ("plain", data!("plain.jpg"), data!("plain.png")), ("progressive", data!("progressive.jpg"), data!("plain.png")), ("wide", data!("wide.jpg"), data!("wide.png")), ("turned", data!("turned.jpg"), data!("wide.png")),
        ("grey", data!("grey.jpg"), data!("grey.png")), ("rgb", data!("rgb.jpg"), data!("rgb.png")), ("scans", data!("scans.jpg"), data!("scans.png")), ("print", data!("print.jpg"), data!("print.png"))];
    for (name, jpg, png) in files {
        let i = look(jpg).unwrap();
        assert_eq!((i.format, i.w, i.h, i.turn), (Format::Jpeg, 61, 43, if name == "turned" { Turn { mirrored: false, quarters: 1 } } else { Turn::NONE }), "{name}");
        let (got, want) = (all(jpg), all(png));
        let worst = got.iter().zip(&want).map(|(a, b)| a.abs_diff(*b)).max();
        assert!(worst <= Some(3), "{name}: {worst:?} off");
        for part in [(0, 0, 61, 43), (16, 8, 20, 20), (33, 17, 28, 26), (60, 42, 1, 1), (7, 40, 50, 3)] {
            let (x, y, w, h) = part;
            let (_, px, damaged) = made(jpg, |_| Want { x, y, w, h, to_w: w, to_h: h }).unwrap();
            assert!(!damaged && px == cut(&got, 61, part), "{name}: {part:?}");
        }
        // Worked out small, it is about as bright as made small.
        for (tw, th) in [(31, 22), (16, 11), (8, 6), (20, 14), (1, 1)] {
            let small = made(jpg, |i| Want { to_w: tw, to_h: th, ..whole(i) }).unwrap().1;
            let from = made(png, |i| Want { to_w: tw, to_h: th, ..whole(i) }).unwrap().1;
            let off = small.iter().zip(&from).map(|(a, b)| a.abs_diff(*b) as u32).sum::<u32>() as f64 / small.len() as f64;
            assert!(off < if name == "print" { 20.0 } else { 14.0 }, "{name} {tw}x{th}: {off}"); // print: a product of averages
        }
    }
    assert!(matches!(look(&data!("arithmetic.jpg")[..]), Err(Why::Kind(_))));
}

#[test]
fn what_is_damaged_shows_as_far_as_it_goes() {
    let whole_of = |d: &[u8]| made(d, whole);
    for (jpg, png) in [(&data!("plain.jpg")[..], &data!("plain.png")[..]), (data!("progressive.jpg"), data!("plain.png"))] {
        let good = all(png);
        // Cut off in the data.
        let (_, px, damaged) = whole_of(&jpg[..jpg.len() * 3 / 4]).unwrap();
        assert!(damaged);
        let near = px.iter().zip(&good).filter(|(a, b)| a.abs_diff(**b) < 40).count();
        assert!(near * 2 > px.len(), "{near} of {}", px.len());
        // Whatever byte is wrong, it ends, and with a picture or a reason.
        for at in 0..jpg.len() { for v in [0, 0xFF, jpg[at] ^ 0x10] {
            let mut d = jpg.to_vec();
            d[at] = v;
            let _ = made(&d, |i| Want { to_w: i.w.min(64), to_h: i.h.min(64), ..whole(i) });
        } }
    }
    // One place lost: with restarts, what comes after the next one is right again.
    let plain = data!("plain.jpg");
    let start = plain.windows(2).position(|w| w == [0xFF, 0xDA]).unwrap() + 14;
    let mut d = plain.to_vec();
    d[start + 10..start + 20].fill(0xA5);
    let (_, px, _) = whole_of(&d).unwrap();
    let last = 61 * 3 * 35;
    assert!(px[last..].iter().zip(&all(data!("plain.png"))[last..]).all(|(a, b)| a.abs_diff(*b) <= 3));
    let png = Raw::new(40, 40, 8, 2).png(false, &[], 500);
    let good = all(&png);
    let (_, px, damaged) = whole_of(&png[..png.len() / 2]).unwrap();
    assert!(damaged && px[..1000] == good[..1000] && px[px.len() - 3..] == [0x20, 0x40, 0x60]);
    for at in 8..200 { let mut d = png.clone(); d[at] ^= 0xFF; let _ = made(&d, |i| Want { to_w: i.w.min(64), to_h: i.h.min(64), ..whole(i) }); }
    for n in 0..60 { let _ = whole_of(&png[..n]); }
    // What is none of the two, or claims too much.
    assert_eq!(look(&b"GIF89a"[..]), Err(Why::Unknown));
    assert_eq!(look(&b""[..]), Err(Why::Unknown));
    assert_eq!(look(&b"\x89PNG\r\n\x1a"[..]), Err(Why::Unknown));
    let mut huge = png.clone();
    huge[16..24].copy_from_slice(&[0x7F; 8]);
    assert_eq!(look(&huge[..]), Err(Why::TooLarge));
}

#[test]
fn a_file_that_goes_away() {
    struct Gone(&'static [u8], u64);
    impl Source for Gone { fn read_at(&mut self, off: u64, buf: &mut [u8]) -> Option<usize> { if off >= self.1 { None } else { let n = buf.len().min(100); (&mut &self.0[..]).read_at(off, &mut buf[..n]) } } }
    let mut j = Job::new(Gone(data!("plain.jpg"), 1000), 0, whole).unwrap();
    let r = loop { match j.step() { Ok(true) => break Ok(()), Ok(false) => {} Err(e) => break Err(e) } };
    assert_eq!(r, Err(Why::Gone));
    assert_eq!(look(Gone(data!("plain.jpg"), 100)), Err(Why::Gone));
}

#[test]
fn every_kind_of_bmp() {
    let (w, h) = (13usize, 7usize);
    // Colours a 16-bit file has exactly: five bits each, or six for green.
    let at = |x: usize, y: usize| -> [u32; 3] { [(x * 2) as u32 & 31, (y * 9) as u32 & 31, (x + y) as u32 & 31] };
    for (bits, packing, down) in [(1, 0, false), (4, 0, true), (8, 0, false), (16, 0, false), (24, 0, true), (24, 0, false), (32, 0, false), (16, 3, false), (32, 3, true)] {
        let mut body = Vec::new();
        for r in 0..h {
            let y = if down { r } else { h - 1 - r };
            let mut row = vec![0u8; (w * bits).div_ceil(32) * 4];
            for x in 0..w {
                let c = at(x, y);
                let v = match (bits, packing) {
                    (1 | 4 | 8, _) => { let i = (x * 5 + y) % (1 << bits); row[x * bits / 8] |= (i << (8 - bits - x * bits % 8)) as u8; continue; }
                    (16, 0) => c[0] << 10 | c[1] << 5 | c[2],
                    (16, _) => c[0] << 11 | c[1] << 6 | c[2],
                    (24, _) | (_, 0) => (c[0] * 8) << 16 | (c[1] * 8) << 8 | c[2] * 8,
                    _ => (c[0] * 8) << 24 | (c[1] * 8) << 16 | (c[2] * 8) << 8,
                };
                row[x * bits / 8..(x + 1) * bits / 8].copy_from_slice(&v.to_le_bytes()[..bits / 8]);
            }
            body.extend(row);
        }
        let mut f = b"BM\0\0\0\0\0\0\0\0".to_vec();
        let list: Vec<u8> = if bits <= 8 { (0..1u32 << bits).flat_map(|i| [i as u8, (i * 3) as u8, 255 - i as u8, 0]).collect() } else if packing == 3 { [[0xF800u32, 0x7E0, 0x1F], [0xFF00_0000, 0xFF_0000, 0xFF00]][(bits == 32) as usize].iter().flat_map(|m| m.to_le_bytes()).collect() } else { vec![] };
        f.extend((54 + list.len() as u32).to_le_bytes());
        for v in [40u32, w as u32, if down { (-(h as i32)) as u32 } else { h as u32 }, 1 | (bits as u32) << 16, packing, 0, 0, 0, 0, 0] { f.extend(v.to_le_bytes()); }
        f.extend(list);
        f.extend(body);
        assert_eq!(look(&f[..]), Ok(Info { format: Format::Bmp, w: 13, h: 7, turn: Turn::NONE }));
        let got = all(&f);
        for y in 0..h { for x in 0..w {
            let c = at(x, y);
            let want = match (bits, packing) {
                (1 | 4 | 8, _) => { let i = ((x * 5 + y) % (1 << bits)) as u32; [255 - i as u8 as u32, (i * 3) as u8 as u32, i as u8 as u32] }
                (16, 0) => c.map(|v| v * 255 / 31),
                (16, _) => [c[0] * 255 / 31, c[1] * 2 * 255 / 63, c[2] * 255 / 31],
                _ => c.map(|v| v * 8),
            };
            assert_eq!(got[(y * w + x) * 3..][..3], want.map(|v| v as u8), "{bits} bits, packing {packing}, {x},{y}");
        } }
        let (_, px, damaged) = made(&f, |_| Want { x: 3, y: 2, w: 9, h: 4, to_w: 9, to_h: 4 }).unwrap();
        assert!(!damaged && px == cut(&got, 13, (3, 2, 9, 4)));
        let (_, _, damaged) = made(&f[..f.len() - 9], whole).unwrap();
        assert!(damaged);
        for at in 0..60 { let mut d = f.clone(); d[at] ^= 0xFF; let _ = made(&d, |i| Want { to_w: i.w.min(64), to_h: i.h.min(64), ..whole(i) }); }
    }
}

#[test]
fn names() {
    for (n, yes) in [("a.png", true), ("A photo.JPG", true), ("x.jpeg", true), ("png", false), ("a.png.txt", false), ("a.gif", false), ("scan.bmp", true), ("", false)] { assert_eq!(is_picture(n), yes, "{n}"); }
}

#[test]
fn a_picture_covers_an_area() {
    use pictures::cover::cover;
    for file in [data!("plain.jpg") as &[u8], data!("plain.png")] {
        // An area of the picture's own size shows it as it is; the others are filled whole.
        let info = look(file).unwrap();
        for (w, h) in [(info.w, info.h), (40, 90), (300, 200), (7, 3)] {
            let mut out = vec![0xFFFF_FFFFu32; (w * h) as usize];
            assert_eq!(cover(file, w, h, &mut out), Ok(false));
            assert!(out.iter().all(|p| p >> 24 == 0));
            if (w, h) == (info.w, info.h) { assert!(out.iter().zip(all(file).chunks(3)).all(|(p, c)| *p == (c[0] as u32) << 16 | (c[1] as u32) << 8 | c[2] as u32)); }
        }
    }
    let mut out = vec![0u32; 100];
    assert_eq!(cover(&b"GIF89a"[..], 10, 10, &mut out), Err(Why::Unknown));
    assert!(cover(data!("plain.jpg") as &[u8], 10, 11, &mut out).is_err() && cover(data!("plain.jpg") as &[u8], 0, 0, &mut []).is_err());
    let jpg = data!("plain.jpg");
    assert_eq!(cover(&jpg[..jpg.len() / 2], 10, 10, &mut out), Ok(true));
}
