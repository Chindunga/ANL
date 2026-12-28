//! The letters of a page for a person who selects and searches.
use alloc::string::String;
use alloc::vec::Vec;

/// A letter and its place on the page (left, top, right, bottom, in points).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Letter { pub c: char, pub at: [f32; 4] }

/// Between which letters a place is: the number of the letter that follows it. None on a page without letters.
pub fn between(l: &[Letter], x: f32, y: f32) -> Option<usize> {
    let far = |v: f32, a: f32, b: f32| if v < a { a - v } else if v > b { v - b } else { 0.0 };
    // The line counts more than how far it is within it.
    let how = |l: &Letter| far(y, l.at[1], l.at[3]) * 8.0 + far(x, l.at[0], l.at[2]);
    let (i, l) = l.iter().enumerate().filter(|(_, l)| !l.c.is_whitespace()).min_by(|a, b| how(a.1).total_cmp(&how(b.1)))?;
    Some(if x > (l.at[0] + l.at[2]) / 2.0 { i + 1 } else { i })
}

/// The word around a letter: from, to.
pub fn word(l: &[Letter], i: usize) -> (usize, usize) {
    let part = |i: usize| l.get(i).is_some_and(|l| l.c.is_alphanumeric() || l.c == '\'' || l.c == '_');
    let i = if part(i) { i } else if i > 0 && part(i - 1) { i - 1 } else { return (i.min(l.len()), (i + 1).min(l.len())) };
    let (mut a, mut b) = (i, i);
    while a > 0 && part(a - 1) { a -= 1; }
    while part(b) { b += 1; }
    (a, b)
}

/// The places to mark for the letters from `a` to `b`: one for each line.
pub fn places(l: &[Letter], a: usize, b: usize) -> Vec<[f32; 4]> {
    let mut out: Vec<[f32; 4]> = Vec::new();
    let mut new = true;
    for l in l.get(a..b.min(l.len())).unwrap_or(&[]) {
        if l.c == '\n' { new = true; }
        if l.c.is_whitespace() { continue; }
        match out.last_mut().filter(|_| !new) {
            Some(r) => { *r = [r[0].min(l.at[0]), r[1].min(l.at[1]), r[2].max(l.at[2]), r[3].max(l.at[3])]; }
            None => out.push(l.at),
        }
        new = false;
    }
    out
}

pub fn text(l: &[Letter], a: usize, b: usize) -> String { l.get(a..b.min(l.len())).unwrap_or(&[]).iter().map(|l| l.c).collect() }

#[cfg(test)]
mod tests {
    use super::*;
    fn page(t: &str) -> Vec<Letter> {
        let (mut x, mut y) = (0.0, 0.0);
        t.chars().map(|c| { let at = [x, y, x + 10.0, y + 12.0]; if c == '\n' { x = 0.0; y += 14.0; } else { x += 10.0; } Letter { c, at } }).collect()
    }
    #[test] fn selects_from_place_to_place() {
        let l = page("one two\nthree");
        assert_eq!((between(&l, 2.0, 5.0), between(&l, 8.0, 5.0), between(&l, 500.0, 3.0)), (Some(0), Some(1), Some(7)));
        assert_eq!((between(&l, -3.0, 20.0), between(&l, 22.0, 900.0), between(&page("  "), 1.0, 1.0)), (Some(8), Some(10), None));
        assert_eq!(text(&l, 4, 10), "two\nth");
        assert_eq!(places(&l, 4, 10), [[40.0, 0.0, 70.0, 12.0], [0.0, 14.0, 20.0, 26.0]]);
        assert!(places(&l, 9, 3).is_empty() && text(&l, 50, 60).is_empty());
        assert_eq!((word(&l, 5), word(&l, 7), word(&l, 3), word(&l, 13), word(&l, 99)), ((4, 7), (4, 7), (0, 3), (8, 13), (13, 13)));
    }
}
