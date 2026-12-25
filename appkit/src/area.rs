//! The lines of a text area: where its text breaks, and which character is where. Plain arithmetic over the
//! characters' widths, which [`Widths`] learns from the fonts when text is drawn, so that keys and clicks need no fonts.
use alloc::collections::BTreeMap;
use alloc::vec::Vec;
use gfx::text::{Face, Fonts};

/// The width of each character seen, in pixels at one text size.
pub(crate) struct Widths { ascii: [f32; 128], more: BTreeMap<char, f32>, size: f32 }

impl Widths {
    /// Until the first drawing: half the text size each.
    pub fn new(size: f32) -> Widths { Widths { ascii: [size * 0.5; 128], more: BTreeMap::new(), size: 0.0 } }
    pub fn of(&self, c: char) -> f32 {
        if (c as usize) < 128 { self.ascii[c as usize] } else { self.more.get(&c).copied().unwrap_or(self.ascii[b'n' as usize]) }
    }
    pub fn sum(&self, s: &str) -> f32 { s.chars().map(|c| self.of(c)).sum() }
    /// Measures what `s` has that was not seen before at this size; true if there was anything.
    pub fn learn(&mut self, fonts: &mut Fonts, size: f32, s: &str) -> bool {
        let mut one = [0u8; 4];
        let mut new = self.size != size;
        if new {
            self.size = size;
            self.more.clear();
            for (i, w) in self.ascii.iter_mut().enumerate() { *w = if (32..127).contains(&i) { fonts.measure(Face::Regular, size, (i as u8 as char).encode_utf8(&mut one), 0.0) } else { 0.0 }; }
        }
        for c in s.chars().filter(|c| *c as u32 >= 128) {
            if self.more.contains_key(&c) { continue; }
            self.more.insert(c, fonts.measure(Face::Regular, size, c.encode_utf8(&mut one), 0.0));
            new = true;
        }
        new
    }
}

/// Where the lines of `text` start and end (bytes) when none may be wider than `max`: broken after a space, or inside a
/// word that is too long for a line. The space at a break belongs to the line it ends. There is always one line.
pub(crate) fn lines(text: &str, max: f32, widths: &Widths) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    // The line's start, its width so far, and what follows its last space.
    let (mut start, mut w, mut space) = (0usize, 0f32, None);
    for (i, c) in text.char_indices() {
        if c == '\n' { out.push((start, i)); (start, w, space) = (i + 1, 0.0, None); continue; }
        let cw = widths.of(c);
        while c != ' ' && w + cw > max && i > start {
            let at = space.take().unwrap_or(i);
            out.push((start, at));
            start = at;
            w = widths.sum(&text[at..i]);
        }
        w += cw;
        if c == ' ' { space = Some(i + 1); }
    }
    out.push((start, text.len()));
    out
}

/// The line byte `at` is in.
pub(crate) fn line_of(lines: &[(usize, usize)], at: usize) -> usize { lines.partition_point(|l| l.0 <= at).saturating_sub(1) }

/// The last place in line `n`: before the space or character it was broken at, whose other side is the next line's.
pub(crate) fn end_of(text: &str, lines: &[(usize, usize)], n: usize) -> usize {
    let (s, e) = lines[n];
    if lines.get(n + 1).is_some_and(|l| l.0 == e) { e - text[s..e].chars().next_back().map_or(0, char::len_utf8) } else { e }
}

/// The place in line `n` nearest to `x` pixels from its start.
pub(crate) fn at_x(text: &str, lines: &[(usize, usize)], n: usize, x: f32, widths: &Widths) -> usize {
    let (s, e) = (lines[n].0, end_of(text, lines, n));
    let mut at = 0.0;
    for (i, c) in text[s..e].char_indices() {
        let w = widths.of(c);
        if x < at + w * 0.5 { return s + i; }
        at += w;
    }
    e
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    /// Ten pixels each.
    fn widths() -> Widths { Widths::new(20.0) }
    fn broken(t: &str, max: f32) -> Vec<&str> { lines(t, max, &widths()).into_iter().map(|(s, e)| &t[s..e]).collect() }

    #[test]
    fn lines_break_after_spaces_and_inside_long_words() {
        assert_eq!(broken("", 50.0), vec![""]);
        assert_eq!(broken("one two three", 80.0), vec!["one two ", "three"]);
        assert_eq!(broken("one two", 70.0), vec!["one two"], "exactly as wide as the line");
        assert_eq!(broken("a\n\nb\n", 50.0), vec!["a", "", "b", ""]);
        assert_eq!(broken("abcdefgh ij", 30.0), vec!["abc", "def", "gh ", "ij"]);
        assert_eq!(broken("a bcdefg", 30.0), vec!["a ", "bcd", "efg"]);
        assert_eq!(broken("ab     cd", 30.0), vec!["ab     ", "cd"], "spaces hang over the edge");
        assert_eq!(broken("héé wörld", 40.0), vec!["héé ", "wörl", "d"]);
        assert_eq!(broken("abc", 1.0), vec!["a", "b", "c"], "a line holds at least one character");
    }

    #[test]
    fn places_and_lines() {
        let t = "one two three\nfour";
        let (w, l) = (widths(), lines(t, 80.0, &widths()));
        assert_eq!(l, vec![(0, 8), (8, 13), (14, 18)]);
        assert_eq!([0, 7, 8, 13, 14, 18].map(|a| line_of(&l, a)), [0, 0, 1, 1, 2, 2]);
        assert_eq!([0, 1, 2].map(|n| end_of(t, &l, n)), [7, 13, 18]);
        assert_eq!(at_x(t, &l, 0, 24.0, &w), 2);
        assert_eq!(at_x(t, &l, 0, 26.0, &w), 3);
        assert_eq!(at_x(t, &l, 0, 500.0, &w), 7);
        assert_eq!(at_x(t, &l, 1, -5.0, &w), 8);
    }

    #[test]
    fn every_byte_is_in_one_line() {
        for t in ["", " ", "\n", "a  b\n c", "ééé éé\u{4e2d}\u{6587} x", "word\nlonger words here   \n"] {
            for max in [1.0, 25.0, 40.0, 1000.0] {
                let l = lines(t, max, &widths());
                assert_eq!((l[0].0, l[l.len() - 1].1), (0, t.len()));
                for p in l.windows(2) { assert!(p[0].0 <= p[0].1 && (p[1].0 == p[0].1 || (p[1].0 == p[0].1 + 1 && t.as_bytes()[p[0].1] == b'\n')), "{t:?} {max} {l:?}"); }
            }
        }
    }
}
