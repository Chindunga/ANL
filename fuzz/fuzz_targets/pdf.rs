//! PDF documents (`aurora-pdf`, which `pdfd` runs): opening, repairing, unlocking, drawing, letters, links, contents. The first
//! four bytes say how the rest is taken: a whole document, or what a page is made of (its instructions, a colour profile, a font),
//! which is put into a sound document so that what is wrong with it is not only found by the repair.
#![no_main]
use libfuzzer_sys::fuzz_target;
use pdf::ways::Ways;
use pdf::{Area, Doc, Pdf};
use std::cell::Cell;

/// A document of one page with these objects besides (from 10 on): what a dictionary says, and the bytes of the stream.
fn around(page: &str, contents: &[u8], more: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut places = vec![0usize; 10 + more.len()];
    let mut put = |out: &mut Vec<u8>, n: usize, dict: &str, body: Option<&[u8]>| {
        places[n] = out.len();
        out.extend(format!("{n} 0 obj\n<<{dict}").bytes());
        if let Some(b) = body { out.extend(format!("/Length {}>>stream\n", b.len()).bytes()); out.extend(b); out.extend(b"\nendstream\nendobj\n"); } else { out.extend(b">>\nendobj\n"); }
    };
    put(&mut out, 1, "/Type/Catalog/Pages 2 0 R", None);
    put(&mut out, 2, "/Type/Pages/Count 1/Kids[3 0 R]", None);
    put(&mut out, 3, &format!("/Type/Page/Parent 2 0 R/MediaBox[0 0 200 300]/Contents 4 0 R/Resources<<{page}>>"), None);
    put(&mut out, 4, "", Some(contents));
    for (i, (d, b)) in more.iter().enumerate() { put(&mut out, 10 + i, d, Some(b)); }
    let start = out.len();
    out.extend(format!("xref\n0 {}\n", places.len()).bytes());
    for p in &places { out.extend(format!("{p:010} 00000 {} \n", if *p == 0 { "f" } else { "n" }).bytes()); }
    out.extend(format!("trailer\n<</Size {}/Root 1 0 R>>\nstartxref\n{start}\n%%EOF\n", places.len()).bytes());
    out
}

fuzz_target!(|data: &[u8]| {
    let Some((w, file)) = data.split_at_checked(4) else { return };
    let fonts = "/Font<</F1<</Type/Font/Subtype/Type1/BaseFont/Helvetica>>/F2<</Type/Font/Subtype/Type1/BaseFont/Symbol>>>>";
    let file = match w[0] % 8 {
        // Instructions of a page.
        1 | 2 => around(&format!("{fonts}/ExtGState<</G1<</ca .5/BM/Multiply>>/G2<</CA .3/BM/Luminosity>>>>/XObject<</X1 10 0 R/X2 11 0 R>>/Shading<</S1<</ShadingType 2/ColorSpace/DeviceRGB/Coords[0 0 200 300]/Extend[true true]/Function<</FunctionType 2/Domain[0 1]/C0[1 0 0]/C1[0 0 1]/N 1>>>>>>/Pattern<</P1 12 0 R>>"), file, &[
            ("/Type/XObject/Subtype/Form/BBox[0 0 100 100]/Group<</S/Transparency/I true>>/Resources<<>>", b"1 0 0 rg 0 0 60 60 re f 0 1 0 rg 30 30 60 60 re f"),
            ("/Type/XObject/Subtype/Image/Width 2/Height 2/BitsPerComponent 8/ColorSpace/DeviceGray", b"\x00\x80\xc0\xff"),
            ("/Type/Pattern/PatternType 1/PaintType 1/TilingType 1/BBox[0 0 10 10]/XStep 12/YStep 9/Resources<<>>", b"0 0 1 rg 1 1 6 6 re f"),
        ]),
        // A colour profile, for a picture of 1, 3 or 4 colours.
        3 => {
            let n = [1, 3, 4][w[3] as usize % 3];
            let px: Vec<u8> = (0..16 * n).map(|i| (i * 37) as u8).collect();
            around(&format!("/XObject<</X1 10 0 R>>/ColorSpace<</C1[/ICCBased 11 0 R]>>"), format!("q 200 0 0 300 0 0 cm /X1 Do Q /C1 cs {}scn 0 0 50 50 re f", ".3 ".repeat(n)).as_bytes(), &[
                (&format!("/Type/XObject/Subtype/Image/Width 4/Height 4/BitsPerComponent 8/ColorSpace[/ICCBased 11 0 R]"), &px), (&format!("/N {n}"), file)])
        }
        // A font of each kind.
        4 => {
            let (kind, key, sub) = [("TrueType", "FontFile2", ""), ("Type1", "FontFile", ""), ("Type1", "FontFile3", "/Subtype/Type1C"), ("TrueType", "FontFile3", "/Subtype/OpenType")][w[3] as usize % 4];
            around(&format!("/Font<</F1<</Type/Font/Subtype/{kind}/BaseFont/ABCDEF+X/FirstChar 32/LastChar 34/Widths[500 600 700]/FontDescriptor<</Type/FontDescriptor/FontName/ABCDEF+X/Flags 4/{key} 10 0 R>>>>>>"),
                b"BT /F1 24 Tf 10 200 Td (ABC abc !\"# 123) Tj 1 Tr 0 -40 Td (\\001\\002\\003\\200\\377) Tj ET", &[(sub, file)])
        }
        // A picture that is packed.
        5 => {
            let how = ["DCTDecode", "JPXDecode", "JBIG2Decode", "CCITTFaxDecode", "FlateDecode", "LZWDecode", "RunLengthDecode", "ASCII85Decode"][w[3] as usize % 8];
            around("/XObject<</X1 10 0 R>>", b"q 180 20 -20 280 10 10 cm /X1 Do Q", &[(&format!("/Type/XObject/Subtype/Image/Width {}/Height {}/BitsPerComponent {}/ColorSpace/Device{}/Filter/{how}", 1 + w[1] as u32 * 3, 1 + w[2] as u32 * 3, if w[3] & 8 == 0 { 8 } else { 1 }, if w[3] & 16 == 0 { "Gray" } else { "RGB" }), file)])
        }
        _ => file.to_vec(),
    };
    let password = if w[0] & 8 == 0 { "" } else { "sesame" };
    let Ok(file) = Pdf::new_with_password(file, password) else { return };
    let doc = Doc::new(&file);
    let _ = doc.title();
    let ways = Ways::new(&file);
    for e in ways.contents() { assert!(e.title.len() <= 1000); }
    // So long the program would wait for a page. (Counted, so that a run is the same each time.)
    let left = Cell::new(20_000u32);
    let stop = || { left.set(left.get().saturating_sub(1)); left.get() == 0 };
    for n in [0, w[1] as usize % doc.pages().max(1)] {
        let Some((pw, ph)) = doc.size(n) else { continue };
        if !(pw > 0.0 && ph > 0.0) { continue; }
        let k = (w[2] as f32 / 64.0 + 0.1).min(400.0 / pw.max(ph)) as f64;
        let (aw, ah) = ((pw as f64 * k).ceil() as i32, (ph as f64 * k).ceil() as i32);
        // All of it, or what a window shows.
        let area = if w[0] & 16 == 0 { Area::new(0, 0, aw.max(1), ah.max(1)) } else { Area::new(aw / 3, ah / 4, aw / 3 + 90, ah / 4 + 70) };
        if let Some(l) = doc.draw(n, k, k, area, &stop) {
            assert_eq!(l.px.len(), area.pixels());
            assert!(l.px.iter().all(|p| p[3] == 255), "a page has holes");
        }
        let letters = doc.text(n);
        assert!(letters.len() <= pdf::text::LETTERS_MAX);
        for (a, b) in pdf::text::find(&letters, "e") { assert!(a < b && b <= letters.len()); }
        for l in ways.links(n) { assert!(l.x0 <= l.x1 && l.y0 <= l.y1); }
    }
});
