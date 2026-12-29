//! Any text on its way to paper (`gfx::paper`): laid out for any paper, chosen pages, copies and sides, drawn, and read back
//! as a printer reads it (PWG 5102.4, and Apple raster). And any picture, one page of it.
#![no_main]
use aurora_gfx::{paper::{Photo, Sheets}, text::{Face, Fonts}};
use libfuzzer_sys::fuzz_target;
use printproto::{options::{Kinds, Options, Raster, Sides}, raster::{Back, APPLE, APPLE_HEAD, HEAD}};
use std::cell::RefCell;

thread_local!(static FONTS: RefCell<Fonts> = RefCell::new({
    static MONO: &[u8] = include_bytes!("../../assets/fonts/JetBrainsMono-Regular-sub.ttf");
    let mut f = Fonts::new(MONO, MONO, MONO);
    f.add_more(Face::Mono, include_bytes!("../../assets/fonts/JetBrainsMono-Regular-more.ttf"));
    f.add_fallback(aurora_gfx::text::Script::Arabic, include_bytes!("../../assets/fonts/NotoSansArabic-sub.ttf"));
    f.add_fallback(aurora_gfx::text::Script::Hebrew, include_bytes!("../../assets/fonts/NotoSansHebrew-sub.ttf"));
    f
}));

/// Reads the pages: their number is what each says, and every row is as long as it has to be.
fn read(b: &[u8]) -> usize {
    let apple = b.starts_with(APPLE);
    assert!(apple || &b[..4] == b"RaS2");
    let (mut at, mut n, mut said) = (if apple { 12 } else { 4 }, 0, 0);
    while at < b.len() {
        let int = |i: usize| u32::from_be_bytes(b[at + i..at + i + 4].try_into().unwrap()) as usize;
        let (w, h, px, total) = if apple { (int(12), int(16), b[at] as usize / 8, u32::from_be_bytes(b[8..12].try_into().unwrap()) as usize) } else { (int(372), int(376), int(388) / 8, int(452)) };
        assert!(w > 0 && h > 0 && (apple || int(392) == w * px) && (n == 0 || said == total));
        (said, n, at) = (total, n + 1, at + if apple { APPLE_HEAD } else { HEAD });
        let mut y = 0;
        while y < h {
            y += b[at] as usize + 1;
            at += 1;
            let mut x = 0;
            while x < w {
                let c = b[at] as usize;
                assert_ne!(c, 128);
                (x, at) = if c < 128 { (x + c + 1, at + 1 + px) } else { (x + 257 - c, at + 1 + (257 - c) * px) };
            }
            assert_eq!(x, w);
        }
        assert_eq!((y, at <= b.len()), (h, true));
    }
    assert_eq!(n, said);
    n
}

/// The first line says what is chosen, the rest is the file.
fn picture(d: &[u8], how: Raster) {
    let (opts, file) = d.iter().position(|&b| b == b'\n').map_or((&[][..], d), |i| (&d[..i], &d[i + 1..]));
    let mut opts = core::str::from_utf8(opts).ok().and_then(Options::parse).unwrap_or_default();
    opts.copies = opts.copies.min(3);
    // (One that claims to be large is slow to fill.)
    let Ok(i) = pictures::look(file) else { return };
    if i.w as u64 * i.h as u64 > 1 << 20 { return; }
    let Ok(place) = Photo::place(&i, &opts, how, None) else { return };
    let Ok(mut job) = pictures::Job::new(file, 0xFF_FFFF, |i| place.want(i)) else { return };
    for _ in 0..3000 { match job.step() { Ok(false) => {} Ok(true) => break, Err(_) => return } }
    let Ok(mut p) = Photo::new(pictures::page::Page::new(job, place), &opts, how, None) else { return };
    let mut out = Vec::new();
    while p.more(&mut out) {}
    assert_eq!(read(&out), opts.copies.max(1) as usize);
}

fuzz_target!(|data: &[u8]| {
    let Some((&first, d)) = data.split_first() else { return };
    let back = [Back::Normal, Back::Flipped, Back::Rotated, Back::Tumble][first as usize & 3];
    let how = Raster { dpi: [50, 72, 100, 150][first as usize >> 2 & 3], back, kinds: [Kinds::Grey, Kinds::Colour, Kinds::Both][(first as usize >> 4 & 3) % 3], apple: first >> 7 != 0 };
    if first & 64 != 0 { return picture(d, how); }
    let s = String::from_utf8_lossy(&d[..d.len().min(4096)]);
    let (opts, text) = s.split_once('\n').unwrap_or(("", &s));
    let mut opts = Options::parse(opts).unwrap_or_default();
    opts.copies = opts.copies.min(3);
    FONTS.with_borrow_mut(|f| {
        let Ok(mut s) = Sheets::new(f, text, "a \u{202e}name.txt", &opts, how, None) else { return };
        // What was chosen is there. (Many pages take long to draw.)
        assert!(s.pages() > 0 && s.printed() > 0);
        if s.printed() > 8 { return; }
        let sheets = |n: usize| if opts.sides.unwrap_or(Sides::One) == Sides::One { n } else { n.div_ceil(2) * 2 };
        let copies = opts.copies.max(1) as usize;
        let each = s.printed() / copies;
        let mut out = Vec::new();
        while s.more(f, text, &mut out) {}
        assert_eq!(read(&out), sheets(each) * (copies - 1) + each);
    });
});
