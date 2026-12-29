//! Text files as pages for a printer: what comes out is read back as the standard describes it (PWG 5102.4), and looked at.
use aurora_gfx::{paper::{Leaves, Photo, Sheets, Strip, PAGES_MAX}, text::{Face, Fonts}};
use printproto::{options::{Kinds, Options, Raster}, raster::{Back, APPLE_HEAD, HEAD}};

fn fonts() -> Fonts {
    static MONO: &[u8] = include_bytes!("../../assets/fonts/JetBrainsMono-Regular-sub.ttf");
    let mut f = Fonts::new(MONO, MONO, MONO);
    f.add_more(Face::Mono, include_bytes!("../../assets/fonts/JetBrainsMono-Regular-more.ttf"));
    f.add_fallback(aurora_gfx::text::Script::Arabic, include_bytes!("../../assets/fonts/NotoSansArabic-sub.ttf"));
    f.add_fallback(aurora_gfx::text::Script::Hebrew, include_bytes!("../../assets/fonts/NotoSansHebrew-sub.ttf"));
    f
}

const HOW: Raster = Raster { dpi: 150, back: Back::Normal, kinds: Kinds::Grey, apple: false };

struct Page { head: Vec<u8>, w: usize, h: usize, px: Vec<u8> }

impl Page {
    fn int(&self, at: usize) -> u32 { u32::from_be_bytes(self.head[at..at + 4].try_into().unwrap()) }
    fn text(&self, at: usize) -> &str { std::str::from_utf8(self.head[at..at + 64].split(|&b| b == 0).next().unwrap()).unwrap() }
    fn row(&self, y: usize) -> &[u8] { &self.px[y * self.w..(y + 1) * self.w] }
    /// The rows with something on them, in runs: about a line of text each.
    fn inked(&self) -> Vec<(usize, usize)> {
        let mut v: Vec<(usize, usize)> = Vec::new();
        for y in (0..self.h).filter(|&y| self.row(y).iter().any(|&g| g < 128)) {
            match v.last_mut() { Some(l) if y <= l.1 + 3 => l.1 = y, _ => v.push((y, y)) }
        }
        v
    }
    fn left(&self) -> usize { (0..self.w).find(|&x| (0..self.h).any(|y| self.px[y * self.w + x] < 128)).unwrap() }
    fn right(&self) -> usize { (0..self.w).rfind(|&x| (0..self.h).any(|y| self.px[y * self.w + x] < 128)).unwrap() }
    fn white(&self) -> bool { self.px.iter().all(|&g| g == 255) }
}

fn read(b: &[u8]) -> Vec<Page> {
    assert_eq!(&b[..4], b"RaS2");
    let (mut at, mut v) = (4, Vec::new());
    while at < b.len() {
        let mut p = Page { head: b[at..at + HEAD].to_vec(), w: 0, h: 0, px: Vec::new() };
        at += HEAD;
        (p.w, p.h) = (p.int(372) as usize, p.int(376) as usize);
        let px = p.int(388) as usize / 8;
        assert_eq!((p.int(384), p.int(392) as usize, p.int(420) as usize), (8, p.w * px, px));
        assert_eq!((p.int(400), px), if px == 3 { (19, 3) } else { (18, 1) });
        while p.px.len() < p.w * p.h {
            let again = b[at] as usize + 1;
            at += 1;
            let mut row = Vec::new();
            while row.len() < p.w * px {
                let c = b[at] as usize;
                at += 1;
                assert_ne!(c, 128);
                if c < 128 { for _ in 0..=c { row.extend_from_slice(&b[at..at + px]); } at += px; } else { row.extend_from_slice(&b[at..at + (257 - c) * px]); at += (257 - c) * px; }
            }
            // (A colour is as grey as the others.)
            let grey: Vec<u8> = row.chunks(px).map(|c| { assert!(c.iter().all(|&g| g == c[0])); c[0] }).collect();
            assert_eq!(grey.len(), p.w);
            for _ in 0..again { p.px.extend_from_slice(&grey); }
        }
        assert_eq!(p.px.len(), p.w * p.h);
        v.push(p);
    }
    v
}

/// The pages of either kind of raster: width, height, bytes of a pixel, 1 for one side, 2 or 3 for both, and its rows as they are.
fn split(b: &[u8]) -> Vec<([u32; 4], Vec<u8>)> {
    let int = |at: usize| u32::from_be_bytes(b[at..at + 4].try_into().unwrap());
    let apple = b.starts_with(b"UNIRAST\0");
    let (mut at, mut v) = (if apple { 12 } else { 4 }, Vec::new());
    while at < b.len() {
        let head = if apple { [int(at + 12), int(at + 16), b[at] as u32 / 8, b[at + 2] as u32] } else { [int(at + 372), int(at + 376), int(at + 388) / 8, if int(at + 272) == 0 { 1 } else { 3 - int(at + 368) }] };
        at += if apple { APPLE_HEAD } else { HEAD };
        let (from, mut y, px) = (at, 0, head[2] as usize);
        while y < head[1] {
            y += b[at] as u32 + 1;
            at += 1;
            let mut x = 0;
            while x < head[0] as usize { let c = b[at] as usize; (x, at) = if c < 128 { (x + c + 1, at + 1 + px) } else { (x + 257 - c, at + 1 + (257 - c) * px) }; }
        }
        v.push((head, b[from..at].to_vec()));
    }
    assert!(!apple || int(8) as usize == v.len());
    v
}

/// Apple raster has the same pages, whatever is printed; only what is written around them is another.
#[test]
fn apple_raster_has_the_same_pages() {
    let text: String = (0..200).map(|k| format!("Line {k}\n")).collect();
    for (sides, back) in [("one-sided", Back::Normal), ("two-sided-long-edge", Back::Rotated), ("two-sided-short-edge", Back::Flipped)] {
        let of = |apple: bool| {
            let how = Raster { apple, back, ..HOW };
            let mut f = fonts();
            let mut s = Sheets::new(&mut f, &text, "report.txt", &Options::parse(&format!("sides={sides} copies=2")).unwrap(), how, None).unwrap();
            let (mut t, mut p) = (Vec::new(), Vec::new());
            while s.more(&mut f, &text, &mut t) {}
            let file = &include_bytes!("../../pictures/tests/data/rgb.png")[..];
            let how = Raster { kinds: Kinds::Both, ..how };
            let opts = Options::parse("copies=2").unwrap();
            let place = Photo::place(&pictures::look(file).unwrap(), &opts, how, None).unwrap();
            let mut job = pictures::Job::new(file, 0xFF_FFFF, |i| place.want(i)).unwrap();
            while !job.step().unwrap() {}
            let mut photo = Photo::new(pictures::page::Page::new(job, place), &opts, how, None).unwrap();
            while photo.more(&mut p) {}
            [t, p, document(&[(595.3, 841.9); 2], &format!("sides={sides}"), how, 70_000).unwrap().0]
        };
        for (a, b) in of(true).iter().zip(of(false)) {
            assert!(a.starts_with(b"UNIRAST\0") && b.starts_with(b"RaS2"));
            assert!(split(a) == split(&b) && !split(a).is_empty(), "{sides}");
        }
    }
}

fn print(text: &str, opts: &str, how: Raster) -> Vec<Page> {
    let mut f = fonts();
    let mut s = Sheets::new(&mut f, text, "report.txt", &Options::parse(opts).unwrap(), how, None).unwrap();
    let mut out = Vec::new();
    while s.more(&mut f, text, &mut out) {}
    let n = out.len();
    assert!(!s.more(&mut f, text, &mut out) && out.len() == n, "the end is the end");
    let v = read(&out);
    assert!(v.iter().all(|p| p.int(452) as usize == v.len()));
    v
}

#[test]
fn a_text_on_one_page() {
    let v = print("First line\n\n  indented\n\ttab", "", HOW);
    let p = &v[0];
    assert_eq!((v.len(), p.w, p.h, p.text(0), p.text(1732)), (1, 1240, 1753, "PwgRaster", "iso_a4_210x297mm"));
    assert_eq!((p.int(276), p.int(280), p.int(272), p.int(340), p.int(352), p.int(356)), (150, 150, 0, 1, 595, 841));
    // Three lines with ink, an empty one between the first two; margins of 15 mm (88 dots), and no foot on a single page.
    let ink = p.inked();
    assert_eq!(ink.len(), 3, "{ink:?}");
    let line = (ink[2].0 - ink[0].0) as f32 / 3.0;
    assert!((line - 27.0).abs() < 2.0 && ink[0].0 >= 88 && ink[0].0 < 100, "{ink:?}");
    assert!((88..94).contains(&p.left()));
    let x = |y: (usize, usize)| (0..p.w).find(|&x| (y.0..=y.1).any(|y| p.px[y * p.w + x] < 128)).unwrap() as f32;
    let col = 9.5 / 72.0 * 150.0 * 0.6;
    assert!((x(ink[1]) - x(ink[0]) - 2.0 * col).abs() < 5.0 && (x(ink[2]) - x(ink[0]) - 8.0 * col).abs() < 5.0);
}

#[test]
fn long_lines_break_between_words_and_no_letter_is_lost() {
    let mut f = fonts();
    // Which columns a line has: 89 on this paper.
    let word = "word ".repeat(40);
    let v = print(&word, "", HOW);
    assert_eq!(v[0].inked().len(), 3);
    // A word of 300 letters is broken where the paper ends, and stays within the margins.
    let v = print(&"m".repeat(300), "", HOW);
    assert_eq!((v[0].inked().len(), v[0].right() < 1240 - 88 + 2, v[0].right() > 1240 - 88 - 12), (4, true, true));
    // Line ends of every kind; what cannot be seen takes no room; letters of other scripts are drawn.
    assert_eq!(print("a\r\nb\rc\nd", "", HOW)[0].inked().len(), 4);
    assert_eq!(print(&format!("a{}b", "\u{200b}".repeat(5000)), "", HOW)[0].inked().len(), 2);
    assert_eq!(print("žluťoučký\nשלום\nمرحبا", "", HOW)[0].inked().len(), 3);
    assert!(print("", "", HOW)[0].white());
    // What is written from right to left starts at the right.
    let v = print("שלום", "", HOW);
    assert!(v[0].left() > 1000 && (1240 - 88 - 8..1240 - 88 + 2).contains(&v[0].right()), "{} {}", v[0].left(), v[0].right());
    // Whatever the text is, all of it is there: line by line it comes to its end.
    for t in ["\u{c}\u{c}", "\t\t\t", "a \n b", &" ".repeat(400), &"漢字 ".repeat(200), "\r", "\0\x1b[31m"] {
        let s = Sheets::new(&mut f, t, "", &Options::default(), HOW, None).unwrap();
        assert!(s.pages() >= 1 && s.pages() <= 3, "{t:?}");
    }
}

#[test]
fn pages_copies_and_sides() {
    let text: String = (1..=130).map(|n| format!("line {n}\n")).collect();
    let v = print(&text, "", HOW);
    // 58 lines a page, each page with its number at the foot.
    assert_eq!(v.iter().map(|p| p.inked().len()).collect::<Vec<_>>(), [59, 59, 15]);
    let foot = v[2].inked().pop().unwrap();
    assert!(foot.0 > 1753 - 88 && foot.1 < 1753);
    let same = |a: &Page, b: &Page| a.px == b.px;
    // Some of the pages, in copies: one set after the other.
    let some = print(&text, "pages=1,3- copies=2", HOW);
    assert_eq!(some.len(), 4);
    assert!(same(&some[0], &v[0]) && same(&some[1], &v[2]) && same(&some[2], &v[0]) && same(&some[3], &v[2]));
    let mut f = fonts();
    let ask = |f: &mut Fonts, t: &str, o: &str| Sheets::new(f, t, "x", &Options::parse(o).unwrap(), HOW, None).map(|s| (s.pages(), s.printed())).map_err(|e| e.to_string());
    assert_eq!((ask(&mut f, &text, "pages=4-"), ask(&mut f, "one", "pages=2")), (Err("it has 3 pages only".into()), Err("it has one page only".into())));
    assert_eq!(ask(&mut f, &text, "pages=2- copies=3"), Ok((3, 6)));
    // On both sides a copy starts on a new sheet: an empty back comes after three pages, but not at the very end.
    let both = print(&text, "sides=two-sided-long-edge copies=2", HOW);
    assert_eq!(both.iter().map(|p| p.white()).collect::<Vec<_>>(), [false, false, false, true, false, false, false]);
    assert!(both.iter().all(|p| p.int(272) == 1 && p.int(368) == 0));
    // A form feed starts a page.
    assert_eq!(print("a\u{c}b\u{c}\u{c}c\n", "", HOW).len(), 4);
    // No end of pages.
    assert_eq!(ask(&mut f, &"\u{c}".repeat(PAGES_MAX - 1), "").map(|p| p.0), Ok(PAGES_MAX - 1));
    assert!(ask(&mut f, &"\u{c}".repeat(PAGES_MAX + 5), "").unwrap_err().contains("too long"));
}

#[test]
fn the_back_is_turned_as_the_printer_wants_it() {
    let text: String = (1..=100).map(|n| format!("line {n}\n")).collect();
    let plain = print(&text, "", HOW);
    let one = |p: &Page, across: bool, along: bool| -> Vec<u8> {
        let mut rows: Vec<Vec<u8>> = (0..p.h).map(|y| p.row(y).to_vec()).collect();
        if along { rows.reverse(); }
        if across { for r in &mut rows { r.reverse(); } }
        rows.concat()
    };
    for (back, long, short) in [(Back::Normal, (false, false), (false, false)), (Back::Flipped, (false, true), (true, false)), (Back::Rotated, (true, true), (false, false)), (Back::Tumble, (false, false), (true, true))] {
        for (sides, (across, along)) in [("two-sided-long-edge", long), ("two-sided-short-edge", short)] {
            let v = print(&text, &format!("sides={sides}"), Raster { back, kinds: if across { Kinds::Colour } else { Kinds::Grey }, ..HOW });
            assert_eq!((v.len(), v[0].int(456), v[0].int(460)), (2, 1, 1));
            assert_eq!((v[1].int(456), v[1].int(460), v[1].int(368)), (if across { u32::MAX } else { 1 }, if along { u32::MAX } else { 1 }, sides.contains("short") as u32), "{back:?} {sides}");
            assert!(v[0].px == plain[0].px && v[1].px == one(&plain[1], across, along), "{back:?} {sides}");
        }
    }
}

#[test]
fn papers_of_all_sizes() {
    let text = "Some words that go over the edge of a small paper, and on.\n".repeat(30);
    for (paper, w, h) in [("na_letter_8.5x11in", 1275, 1650), ("iso_a6_105x148mm", 620, 874), ("om_stamp_10x10mm", 59, 59), ("om_strip_2000x10mm", 11811, 59)] {
        let v = print(&text, &format!("paper={paper}"), HOW);
        assert_eq!((v[0].w, v[0].h, v[0].text(1732)), (w, h, paper));
        assert!(!v[0].white());
    }
    let mut f = fonts();
    let err = Sheets::new(&mut f, "x", "x", &Options::parse("paper=om_odd").unwrap(), HOW, None).err();
    assert_eq!(err.as_deref(), Some("the size of that paper is not known"));
    // Nothing chosen: what the printer has in it, if its size is known.
    for (has, is) in [("na_letter_8.5x11in", "na_letter_8.5x11in"), ("custom", "iso_a4_210x297mm")] {
        assert_eq!(Sheets::new(&mut f, "x", "x", &Options::default(), HOW, Some(has)).unwrap().paper(), is);
    }
}

/// A picture of `w` x `h` pixels as a BMP: red to the right, green downwards, blue in the first pixel only.
fn bmp(w: u32, h: u32) -> Vec<u8> {
    let mut f = vec![0u8; 54];
    f[..2].copy_from_slice(b"BM");
    for (at, v) in [(10, 54u32), (14, 40), (18, w), (22, h), (26, 1 | 24 << 16)] { f[at..at + 4].copy_from_slice(&v.to_le_bytes()); }
    for y in (0..h).rev() {
        for x in 0..w { f.extend_from_slice(&[if x + y == 0 { 255 } else { 0 }, (y * 255 / h) as u8, (x * 255 / w) as u8]); }
        while (f.len() - 54) % 4 != 0 { f.push(0); }
    }
    f
}

#[test]
fn a_picture_on_paper() {
    let photo = |w: u32, h: u32, opts: &str, how: Raster| -> Result<Vec<u8>, String> {
        let (f, o) = (bmp(w, h), Options::parse(opts).unwrap());
        let i = pictures::look(&f[..]).unwrap();
        let place = Photo::place(&i, &o, how, None)?;
        let mut job = pictures::Job::new(&f[..], 0xFF_FFFF, |i| place.want(i)).unwrap();
        while !job.step().unwrap() {}
        assert!(!job.damaged());
        let mut p = Photo::new(pictures::page::Page::new(job, place), &o, how, None).unwrap();
        let mut out = Vec::new();
        while p.more(&mut out) {}
        let n = out.len();
        assert!(!p.more(&mut out) && out.len() == n, "the end is the end");
        Ok(out)
    };
    // Grey: twice on A4, turned, 10 mm from the edges it reaches (59 of 1240 x 1753 dots).
    let v = read(&photo(200, 100, "copies=2", HOW).unwrap());
    assert_eq!((v.len(), v[0].w, v[0].h, v[0].int(452), v[0].int(272)), (2, 1240, 1753, 2, 0));
    assert_eq!(v[0].px, v[1].px);
    // Two hundred pixels at 72 an inch are 416 dots: in the middle, and white around it.
    let (top, bottom) = (v[0].inked()[0].0, v[0].inked().last().unwrap().1);
    assert!((668..=672).contains(&top) && bottom < 1085 && v[0].left() >= 516 && v[0].right() < 724, "{top} {bottom} {} {}", v[0].left(), v[0].right());
    assert!((0..v[0].h).all(|y| y >= 668 && y < 1085 || v[0].row(y).iter().all(|&g| g == 255)));
    // In colour, as large as the page: what was at the left is at the top, and what was at the top at the right.
    let both = Raster { kinds: Kinds::Both, ..HOW };
    let b = photo(1300, 900, "", both).unwrap();
    let int = |at: usize| u32::from_be_bytes(b[4 + at..8 + at].try_into().unwrap());
    assert_eq!((int(388), int(392), int(400), int(420)), (24, 3 * 1240, 19, 3));
    let (px, w) = (colours(&b), 1240usize);
    let at = |x: usize, y: usize| px[y * w + x];
    assert_eq!((at(20, 800), at(620, 20)), ([255; 3], [255; 3]));
    let (a, b, c) = (at(620, 100), at(620, 1650), at(90, 876));
    assert!(a[0] < 12 && b[0] > 240 && (120..136).contains(&a[1]) && c[1] > 235 && c[0].abs_diff(127) < 8, "{a:?} {b:?} {c:?}");
    // Grey was asked for, and the printer takes coloured pages only.
    read(&photo(300, 300, "grey", Raster { kinds: Kinds::Colour, ..HOW }).unwrap());
    assert_eq!(photo(300, 300, "pages=2", HOW).unwrap_err(), "it has one page only");
    assert!(photo(300, 300, "pages=1-3", HOW).is_ok());
}

/// The first page's pixels, coloured.
fn colours(b: &[u8]) -> Vec<[u8; 3]> {
    let int = |at: usize| u32::from_be_bytes(b[4 + at..8 + at].try_into().unwrap()) as usize;
    let (w, h, mut at, mut v) = (int(372), int(376), 4 + HEAD, Vec::new());
    while v.len() < w * h {
        let (again, mut row) = (b[at] as usize + 1, Vec::new());
        at += 1;
        while row.len() < w {
            let (c, px) = (b[at] as usize, |i: usize| [b[i], b[i + 1], b[i + 2]]);
            if c < 128 { row.resize(row.len() + c + 1, px(at + 1)); at += 4; } else { row.extend((0..257 - c).map(|k| px(at + 1 + k * 3))); at += 1 + (257 - c) * 3; }
        }
        for _ in 0..again { v.extend_from_slice(&row); }
    }
    v
}

/// A document whose pages (in points) are red to the right, green downwards, and as blue as their number says.
fn document(pages: &[(f32, f32)], opts: &str, how: Raster, most: usize) -> Result<(Vec<u8>, Vec<Strip>), String> {
    fn side(points: f32, k: f32) -> Option<i32> { let n = points * k; (n > 0.0).then_some((n + 0.999) as i32) }
    let mut l = Leaves::new(pages.to_vec(), &Options::parse(opts).unwrap(), how, None, side)?;
    let (mut out, mut strips) = (Vec::new(), Vec::new());
    while let Some(s) = l.next(most, &mut out) {
        let (w, h) = (side(pages[s.page].0, s.k).unwrap(), side(pages[s.page].1, s.k).unwrap());
        assert!(s.w > 0 && s.h > 0 && s.x >= 0 && s.y >= 0 && s.x + s.w <= w && s.y + s.h <= h && (s.w * s.h) as usize <= most, "{s:?} of {w} x {h}");
        let px: Vec<u8> = (s.y..s.y + s.h).flat_map(|y| (s.x..s.x + s.w).flat_map(move |x| [s.page as u8 * 50, (y * 255 / h) as u8, (x * 255 / w) as u8, 0])).collect();
        assert!(l.give(&px, &mut out));
        strips.push(s);
    }
    let n = out.len();
    assert!(l.next(most, &mut out).is_none() && out.len() == n && !l.give(&[], &mut out), "the end is the end");
    Ok((out, strips))
}

#[test]
fn a_document_on_paper() {
    const A4: (f32, f32) = (595.276, 841.89);
    let both = Raster { kinds: Kinds::Both, ..HOW };
    let near = |a: [u8; 3], b: [u8; 3]| a.iter().zip(b).all(|(a, b)| a.abs_diff(b) < 4);
    // As large as the paper: up to its edges, at its own size, in strips.
    let (b, strips) = document(&[A4], "", both, 100_000).unwrap();
    let (px, w, h) = (colours(&b), 1240usize, 1753usize);
    assert!(near(px[0], [0, 0, 0]) && near(px[w - 1], [255, 0, 0]) && near(px[(h - 1) * w], [0, 255, 0]) && near(px[h * w - 1], [255, 255, 0]));
    assert_eq!((strips.len(), strips[0]), (22, Strip { page: 0, k: 150.0 / 72.0, x: 0, y: 0, w: 1240, h: 80 }));
    // The same lying: its right edge is at the top, its top at the left.
    let (b, _) = document(&[(A4.1, A4.0)], "", both, 100_000).unwrap();
    let px = colours(&b);
    assert!(near(px[0], [255, 0, 0]) && near(px[w - 1], [255, 255, 0]) && near(px[(h - 1) * w], [0, 0, 0]) && near(px[h * w - 1], [0, 255, 0]));
    // A small page is in the middle as large as it is; a large one gets smaller, with a margin.
    let (b, s) = document(&[(144.0, 72.0), (2000.0, 1000.0), (10.0, 3000.0)], "", both, 100_000).unwrap();
    let px = colours(&b);
    let (x0, y0) = ((w - 150) / 2, (h - 300) / 2);
    let at = |x: usize, y: usize| px[y * w + x];
    assert!(at(x0 - 1, y0 + 5) == [255; 3] && near(at(x0, y0), [255, 0, 0]) && near(at(x0 + 149, y0 + 299), [0, 255, 0]) && at(x0 + 5, y0 + 300) == [255; 3]);
    let large = s.iter().find(|s| s.page == 1).unwrap();
    assert!((large.k - (1753.0 - 58.0) / 2000.0).abs() < 0.01, "{large:?}");
    // Backs are turned as the printer wants them, copies begin on a new sheet, and only the pages that were chosen come.
    let how = Raster { back: Back::Rotated, ..HOW };
    let one = read(&document(&[A4, A4, A4], "pages=2", HOW, 70_000).unwrap().0);
    let two = read(&document(&[A4, A4, A4], "sides=two-sided-long-edge copies=2", how, 70_000).unwrap().0);
    assert_eq!((one.len(), two.len(), two[0].int(272), two[0].int(452)), (1, 7, 1, 7));
    assert!(two[1].px.iter().rev().eq(one[0].px.iter()) && two[3].white() && two[4].px == two[0].px && !two[6].white());
    for (back, turned) in [(Back::Flipped, (false, true)), (Back::Normal, (false, false))] {
        let v = read(&document(&[A4, A4], "sides=two-sided-long-edge", Raster { back, ..HOW }, 70_000).unwrap().0);
        assert!((0..h).step_by(97).all(|y| v[1].row(y) == one[0].row(if turned.1 { h - 1 - y } else { y })));
    }
    let v = read(&document(&[A4, (A4.1, A4.0)], "sides=two-sided-short-edge", Raster { back: Back::Flipped, ..HOW }, 70_000).unwrap().0);
    let lying = read(&document(&[A4, (A4.1, A4.0)], "pages=2", HOW, 1_000_000).unwrap().0);
    assert!((0..h).step_by(97).all(|y| v[1].row(y).iter().rev().eq(lying[0].row(y).iter())));
    // Grey was asked for of a printer that takes coloured pages only; a page without a size is an empty one.
    let v = read(&document(&[A4, (0.0, 5.0)], "grey", Raster { kinds: Kinds::Colour, ..HOW }, 70_000).unwrap().0);
    assert!(v[0].px == read(&document(&[A4], "", HOW, 3_000).unwrap().0)[0].px && v[1].white());
    assert_eq!(document(&[A4; 3], "pages=4-", HOW, 1000).unwrap_err(), "it has 3 pages only");
}
