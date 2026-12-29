//! An app's icon: a small drawing in its manifest, so it is signed with the app, needs no picture decoder, and is as
//! sharp at every size as the screen is.
//!
//! `icon=#91BEFB #435DA7; box 24 20 52 60 9 #FFFFFF; line 34 38 66 38 5 #435DA7`
//!
//! First the two colours of the tile, at its top and its bottom; then what is drawn on it, one after another, each over
//! those before it. Places and sizes are whole hundredths of the tile, from its upper left corner; what reaches over its
//! round corners is cut off there. A colour is `#RRGGBB`, or `#RRGGBBAA` for one that lets through what is under it.
//!
//! | | |
//! |---|---|
//! | `box x y w h r colour` | a box with round corners of radius `r` |
//! | `frame x y w h r t colour` | only its edge, `t` thick, inside of it |
//! | `disc x y r colour` | a disc around a point |
//! | `ring x y r t colour` | only its edge, `t` thick, inside of it |
//! | `line x y x y t colour` | a line `t` thick with round ends |
//! | `poly x y x y x y ... colour` | what lies between 3 to 8 corners |
use alloc::vec::Vec;

/// Shapes in a drawing, at most.
pub const SHAPES: usize = 24;
/// Corners of a `poly`, at most.
pub const CORNERS: usize = 8;
/// Letters in a drawing, at most.
pub const LONGEST: usize = 900;

/// A colour, and how much of it (255: all).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ink { pub rgb: u32, pub a: u8 }

/// A place in hundredths of the tile.
pub type At = (u8, u8);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Shape {
    Box { at: At, size: At, r: u8, ink: Ink },
    Frame { at: At, size: At, r: u8, t: u8, ink: Ink },
    Disc { at: At, r: u8, ink: Ink },
    Ring { at: At, r: u8, t: u8, ink: Ink },
    Line { from: At, to: At, t: u8, ink: Ink },
    Poly { at: Vec<At>, ink: Ink },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Drawing { pub top: u32, pub bottom: u32, pub shapes: Vec<Shape> }

fn ink(s: &str) -> Option<Ink> {
    let hex = s.strip_prefix('#').filter(|h| h.bytes().all(|b| b.is_ascii_hexdigit()))?;
    let v = u32::from_str_radix(hex, 16).ok()?;
    match hex.len() { 6 => Some(Ink { rgb: v, a: 255 }), 8 => Some(Ink { rgb: v >> 8, a: v as u8 }), _ => None }
}

/// The hundredths and the colour of a shape.
fn parts<'a>(words: impl Iterator<Item = &'a str>) -> Option<(Vec<u8>, Ink)> {
    let words: Vec<&str> = words.take(2 * CORNERS + 2).collect();
    let (last, numbers) = words.split_last()?;
    let n: Option<Vec<u8>> = numbers.iter().map(|w| w.parse::<u8>().ok().filter(|v| *v <= 100 && w.bytes().all(|b| b.is_ascii_digit()))).collect();
    Some((n?, ink(last)?))
}

fn shape(text: &str) -> Option<Shape> {
    let mut words = text.split_ascii_whitespace();
    let kind = words.next()?;
    let (n, ink) = parts(words)?;
    let some = |v: u8| v > 0;
    Some(match (kind, &n[..]) {
        ("box", &[x, y, w, h, r]) if some(w) && some(h) => Shape::Box { at: (x, y), size: (w, h), r, ink },
        ("frame", &[x, y, w, h, r, t]) if some(w) && some(h) && some(t) => Shape::Frame { at: (x, y), size: (w, h), r, t, ink },
        ("disc", &[x, y, r]) if some(r) => Shape::Disc { at: (x, y), r, ink },
        ("ring", &[x, y, r, t]) if some(r) && some(t) => Shape::Ring { at: (x, y), r, t, ink },
        ("line", &[x0, y0, x1, y1, t]) if some(t) => Shape::Line { from: (x0, y0), to: (x1, y1), t, ink },
        ("poly", c) if c.len() % 2 == 0 && (3..=CORNERS).contains(&(c.len() / 2)) => Shape::Poly { at: c.chunks(2).map(|p| (p[0], p[1])).collect(), ink },
        _ => return None,
    })
}

/// Reads what `icon=` says. An error says what is wrong with it.
pub fn parse(text: &str) -> Result<Drawing, &'static str> {
    if text.len() > LONGEST { return Err("icon is longer than 900 letters"); }
    let mut all = text.split(';').map(str::trim);
    let mut tile = all.next().unwrap_or("").split_ascii_whitespace();
    let solid = |w: Option<&str>| w.and_then(ink).filter(|i| i.a == 255).map(|i| i.rgb);
    let (Some(top), Some(bottom), None) = (solid(tile.next()), solid(tile.next()), tile.next()) else {
        return Err("icon must begin with the two colours of its tile, such as #91BEFB #435DA7");
    };
    let mut shapes = Vec::new();
    // (One `;` too many at the end does no harm.)
    let mut rest = all.peekable();
    while let Some(s) = rest.next() {
        if s.is_empty() && rest.peek().is_none() { break; }
        if shapes.len() == SHAPES { return Err("icon has more than 24 shapes"); }
        shapes.push(shape(s).ok_or("icon has a shape that is none of box, frame, disc, ring, line and poly with its numbers (0 to 100) and a colour")?);
    }
    Ok(Drawing { top, bottom, shapes })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_shape_is_read() {
        let d = parse("#91BEFB #435da7; box 24 20 52 60 9 #FFFFFF; frame 0 0 100 100 28 3 #00000080; disc 50 50 12 #010203;ring 50 50 30 4 #FFF00F; line 30 40 70 40 6 #435DA7; poly 20 20 80 20 50 80 #FFFFFF;").unwrap();
        let white = Ink { rgb: 0xFF_FFFF, a: 255 };
        assert_eq!((d.top, d.bottom), (0x91BEFB, 0x435DA7));
        assert_eq!(d.shapes, [
            Shape::Box { at: (24, 20), size: (52, 60), r: 9, ink: white },
            Shape::Frame { at: (0, 0), size: (100, 100), r: 28, t: 3, ink: Ink { rgb: 0, a: 0x80 } },
            Shape::Disc { at: (50, 50), r: 12, ink: Ink { rgb: 0x010203, a: 255 } },
            Shape::Ring { at: (50, 50), r: 30, t: 4, ink: Ink { rgb: 0xFFF00F, a: 255 } },
            Shape::Line { from: (30, 40), to: (70, 40), t: 6, ink: Ink { rgb: 0x435DA7, a: 255 } },
            Shape::Poly { at: [(20, 20), (80, 20), (50, 80)].to_vec(), ink: white },
        ]);
        assert!(parse("#91BEFB #435DA7").unwrap().shapes.is_empty());
    }

    #[test]
    fn what_makes_no_sense_is_refused() {
        for bad in ["", "#91BEFB", "#91BEFB #435DA7 #000000", "91BEFB 435DA7", "#91BEFB80 #435DA7", "#91BEFG #435DA7", "#+1BEFB #435DA7"] {
            assert_eq!(parse(bad).unwrap_err(), "icon must begin with the two colours of its tile, such as #91BEFB #435DA7", "{bad}");
        }
        for bad in ["box 1 2 3 4 #FFFFFF", "box 1 2 0 4 5 #FFFFFF", "box 1 2 3 4 101 #FFFFFF", "box 1 2 3 4 -1 #FFFFFF", "box 1 2 3 4 +5 #FFFFFF", "box 1 2 3 4 5", "disc 50 50 0 #FFFFFF", "disc 50 50 5.5 #FFFFFF",
            "poly 1 2 3 4 #FFFFFF", "poly 1 2 3 4 5 #FFFFFF", "poly 1 1 2 2 3 3 4 4 5 5 6 6 7 7 8 8 9 9 #FFFFFF", "star 50 50 9 #FFFFFF", "line 1 2 3 4 0 #FFFFFF", "", "; box 1 2 3 4 5 #FFFFFF"] {
            assert!(parse(&alloc::format!("#91BEFB #435DA7; {bad}; disc 50 50 5 #FFFFFF")).is_err(), "{bad}");
        }
        let many = |n: usize| alloc::format!("#91BEFB #435DA7{}", "; disc 50 50 5 #FFFFFF".repeat(n));
        assert_eq!(parse(&many(SHAPES)).unwrap().shapes.len(), SHAPES);
        assert_eq!(parse(&many(SHAPES + 1)), Err("icon has more than 24 shapes"));
        assert_eq!(parse(&many(60)), Err("icon is longer than 900 letters"));
    }
}
