//! What programs, networks and files say, on its way to the screen: cleaned for the Terminal, taken apart into rows,
//! wrapped, laid out in both directions with the fallback fonts, measured and drawn, small and large.
//! (The fonts are the ones built into the system, which are signed with it; only the text is anybody's.)
#![no_main]
use aurora_gfx::{apps::{self, TermState}, canvas::Canvas, printsheet, sysui, text::{self, Face, Fonts}, wifimenu, provider::{PrinterRow, ServiceRow}};
use libfuzzer_sys::fuzz_target;
use std::cell::RefCell;

static R: &[u8] = include_bytes!("../../assets/fonts/Inter-Regular-sub.ttf");
static S: &[u8] = include_bytes!("../../assets/fonts/Inter-SemiBold-sub.ttf");
static M: &[u8] = include_bytes!("../../assets/fonts/JetBrainsMono-Regular-sub.ttf");
static AR: &[u8] = include_bytes!("../../assets/fonts/NotoSansArabic-sub.ttf");
static HE: &[u8] = include_bytes!("../../assets/fonts/NotoSansHebrew-sub.ttf");

thread_local!(static SCREEN: RefCell<(Fonts, Canvas)> = RefCell::new({
    let mut f = Fonts::new(R, S, M);
    assert!(f.add_fallback(text::Script::Arabic, AR) && f.add_fallback(text::Script::Hebrew, HE));
    f.add_more(Face::Regular, include_bytes!("../../assets/fonts/Inter-Regular-more.ttf"));
    f.add_more(Face::Semibold, include_bytes!("../../assets/fonts/Inter-SemiBold-more.ttf"));
    f.add_more(Face::Mono, include_bytes!("../../assets/fonts/JetBrainsMono-Regular-more.ttf"));
    (f, Canvas::new(420, 200, 0))
}));

fuzz_target!(|data: &[u8]| {
    let Some((&how, d)) = data.split_first() else { return };
    let s = String::from_utf8_lossy(&d[..d.len().min(2048)]);
    SCREEN.with_borrow_mut(|(f, cv)| {
        f.set_scale([1.0, 1.25, 1.5, 2.0][how as usize & 3]);
        let face = [Face::Regular, Face::Semibold, Face::Mono, Face::Mono][how as usize >> 2 & 3];
        let clean = apps::clean_line(&s);
        // A mark of ours may stand first; after it there is nothing that moves the cursor or rings.
        assert!(!clean.chars().skip(1).any(|c| c.is_control()), "{clean:?}");
        for line in s.lines().take(8) {
            let (glyphs, wide) = f.layout(face, 13.0, line, 0.0);
            assert!(wide.is_finite() && glyphs.iter().all(|g| g.x.is_finite() && g.y.is_finite()));
            let m = f.measure(face, 13.0, line, 0.0);
            assert!((m - wide).abs() < 0.01 * (1.0 + wide.abs()), "{m} {wide}");
            f.draw(cv, face, 13.0, 4.0, 20.0, line, 0xFFFFFF, 1.0, 0.5);
            // Every character is somewhere in the line, whichever way its paragraph goes, and a caret stands in it everywhere.
            for right in [false, true] {
                let (cells, wide) = f.cells(face, 13.0, line, right);
                assert!(cells.iter().map(|c| (c.at, c.end)).eq(line.char_indices().map(|(i, c)| (i, i + c.len_utf8()))), "{line:?}");
                let near = 0.02 * (1.0 + wide.abs());
                assert!(cells.iter().all(|c| c.x0 <= c.x1 + near && c.x0 >= -near && c.x1 <= wide + near), "{line:?} {wide} {cells:?}");
                let at = text::caret_x(&cells, how as usize * line.len() / 256);
                assert!(at >= -near && at <= wide + near, "{at} {wide}");
                let marked: f32 = text::stretches(&cells, 0, line.len()).iter().map(|m| m.1 - m.0).sum();
                assert!((marked - wide).abs() <= near + 0.1 * cells.len() as f32, "{marked} {wide}");
                f.draw_line(cv, face, 13.0, 4.0, 20.0, line, right, 0xFFFFFF);
            }
            let short = f.fit(face, 13.0, line, 90.0, "...");
            assert!(f.measure(face, 13.0, &short, 0.0) <= 90.0, "{short:?}");
        }
        for line in f.wrap(face, 13.0, &s, 120.0) {
            // (A joined letter can be wider than the same one alone, by which words are broken.)
            assert!(f.measure(face, 13.0, &line, 0.0) <= 240.0, "{line:?}");
        }
        let name = text::plain(&s, 72);
        assert!(name.chars().count() <= 72 && !name.contains(text::hidden));
        let lines: Vec<String> = s.lines().map(String::from).collect();
        // Whole panels take long to draw, so only some inputs do.
        match how >> 6 {
            1 => {
                let mut t = TermState::new(lines.clone(), "$ ".into());
                for c in s.chars().take(64) { t.edit(aurora_gfx::desktop::Key::Char(c)); }
                t.scroll = how as usize >> 4 & 3;
                apps::terminal(cv, f, &t, 0x33AAFF);
            }
            2 => {
                // What a printer says of itself comes from the network too.
                let rows = lines.iter().map(|l| PrinterRow { name: l.clone(), uri: l.clone(), heard: s.clone().into_owned(), can: l.clone(), ..Default::default() }).collect();
                let mut sheet = printsheet::Sheet::new(&s, rows);
                sheet.step(how as isize & 15);
                printsheet::panel(cv, f, &sheet, 0x33AAFF, 420.0, 200.0);
            }
            _ => {}
        }
        for l in &lines { if let Some(n) = wifimenu::Net::parse(l) { n.bars(); } }
        ServiceRow::parse(&s);
        sysui::merge_history(sysui::system_history_lines(&s), lines);
        assert!(f.cached() <= text::GLYPHS + 2 * 2048, "the glyph cache grows without end");
    });
});
