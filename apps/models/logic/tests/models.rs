use models_logic::{pace::*, read::*, view::*};

type Point = [f32; 3];
/// A box from 0 to `size`, moved by `to`: 12 triangles.
fn cube(size: Point, to: Point) -> Vec<[Point; 3]> {
    let at = |n: usize| -> Point { core::array::from_fn(|i| to[i] + if n >> i & 1 == 1 { size[i] } else { 0.0 }) };
    [[0, 2, 3, 1], [4, 5, 7, 6], [0, 1, 5, 4], [2, 6, 7, 3], [0, 4, 6, 2], [1, 3, 7, 5]].iter().flat_map(|&[a, b, c, d]| [[at(a), at(b), at(c)], [at(a), at(c), at(d)]]).collect()
}
fn bytes(all: &[[Point; 3]], head: &[u8]) -> Vec<u8> {
    let mut b = head.to_vec();
    b.resize(80, b' ');
    b.extend((all.len() as u32).to_le_bytes());
    for t in all { b.extend([0; 12]); for v in t.iter().flatten() { b.extend(v.to_le_bytes()); } b.extend([0; 2]); }
    b
}
fn text(all: &[[Point; 3]]) -> Vec<u8> {
    let mut t = String::from("solid a thing\r\n");
    for f in all { t += " facet normal 0 0 0\r\n  outer loop\r\n"; for [x, y, z] in f { t += &format!("   vertex {x:e} {y} {z}\r\n"); } t += "  endloop\r\n endfacet\r\n"; }
    (t + "endsolid a thing").into_bytes()
}
fn read(name: &str, b: &[u8], piece: usize) -> Result<Model, Why> {
    let mut r = Reader::new(name, b.len() as u64, 1000);
    for p in b.chunks(piece) { r.add(p)?; }
    r.done()
}
fn corners(m: &Model) -> Vec<Point> { m.corners.chunks(CORNER).map(|c| core::array::from_fn(|i| f32::from_le_bytes(c[i * 4..i * 4 + 4].try_into().unwrap()))).collect() }
fn normals(m: &Model) -> Vec<[i8; 3]> { m.corners.chunks(CORNER).map(|c| [c[12] as i8, c[13] as i8, c[14] as i8]).collect() }

#[test]
fn the_same_box_from_every_kind_of_file_in_pieces_of_any_length() {
    let all = cube([4.0, 2.0, 1.0], [1000.0, -3.0, 0.5]);
    let long = 21.0f32.sqrt() / 2.0;
    let obj = b"# a box\no box\nv 1000 -3 0.5\nv 1004 -3 0.5\nv 1000 -1 0.5\nv 1004 -1 0.5\nv 1000 -3 1.5\nv 1004 -3 1.5\nv 1000 -1 1.5\nv 1004 -1 1.5\nusemtl \xff\xfe\nf 1 3 4 2\nf 5/1 6/2 8/3 7/4\nf -8 -7 -3 -4 # so\ns off\nf 3 7 8 4\nf 1 5 7 3\nf 2 4 8 6";
    let files: [(&str, Vec<u8>, bool); 4] = [("a.stl", bytes(&all, b"made here"), true), ("a.STL", bytes(&all, b"solid, but not text"), true), ("b.stl", text(&all), true), ("c.obj", obj.to_vec(), false)];
    for (name, b, z_up) in &files {
        for piece in [1, 7, 83, 84, 85, 4096] {
            let m = read(name, b, piece).unwrap_or_else(|e| panic!("{name} in pieces of {piece}: {e:?}"));
            assert_eq!((m.triangles(), m.size, m.z_up), (12, [4.0, 2.0, 1.0], *z_up));
            // In the middle, and reaching to 1.
            for p in corners(&m) { for (v, half) in p.iter().zip([2.0, 1.0, 0.5]) { assert!((v.abs() - half / long).abs() < 1e-5, "{name}: {p:?}"); } }
            for (n, t) in normals(&m).chunks(3).zip(corners(&m).chunks(3)) {
                assert!(n[0] == n[1] && n[1] == n[2]);
                let axis = n[0].iter().position(|v| v.abs() == 127).unwrap();
                assert!(t.iter().all(|p| p[axis] == t[0][axis]), "{name}: the normal of a side is across it");
            }
        }
    }
}

#[test]
fn normals_of_its_own_and_faces_with_many_corners() {
    let m = read("round.obj", b"v 0 0 0\nv 1 0 0\nv 1 1 0\nv 0 1 0\nv 2 2 2\nvn 0 0 2\nvn 0 3 3\nf 1//1 2//2 3//1 4//-1\nf 1 2 5\nf 1//1 2//9 5//1\n", 5).unwrap();
    assert_eq!(m.triangles(), 4);
    let n = normals(&m);
    assert_eq!((n[0], n[1], n[2], n[5]), ([0, 0, 127], [0, 90, 90], [0, 0, 127], [0, 90, 90]));
    // They are on the side that the order of the corners says.
    let back = read("back.obj", b"v 0 0 0\nv 1 0 0\nv 1 1 0\nvn 0 0 1\nf 1//1 3//1 2//1\n", 99).unwrap();
    assert_eq!(normals(&back), [[0, 0, -127]; 3]);
    // Without one for each corner, or with one that is not there, the face says it.
    assert_eq!((n[6], n[9]), ([0, -90, 90], [0, -90, 90]));
}

#[test]
fn what_is_no_model_is_refused() {
    let all = cube([1.0; 3], [0.0; 3]);
    let whole = bytes(&all, b"");
    let no = |name: &str, b: &[u8]| { let e: Vec<Why> = [1, 50, 1000].map(|n| read(name, b, n).err().unwrap()).to_vec(); assert!(e.iter().all(|w| *w == e[0]), "{name}: {e:?}"); e[0] };
    assert_eq!(no("a.stl", &whole[..whole.len() - 1]), Why::Cut);
    assert_eq!(no("a.stl", b""), Why::NotAModel);
    assert_eq!(no("a.stl", b"PK\x03\x04"), Why::NotAModel);
    assert_eq!(no("a.stl", &[7; 5000]), Why::NotAModel);
    assert_eq!(no("a.stl", &bytes(&[], b"")), Why::Empty);
    assert_eq!(no("a.stl", b"solid state drives are fast\nand small\n"), Why::Empty);
    assert_eq!(no("a.stl", b"solid a\nvertex 1 2\n"), Why::NotAModel);
    assert_eq!(no("a.stl", b"solid a\nvertex 1 2 inf\n"), Why::NotAModel);
    assert_eq!(no("a.stl", b"solid a\nvertex 1 2 3\nvertex 1 2 4\n"), Why::Cut);
    assert_eq!(no("a.stl", &bytes(&[[[f32::NAN; 3]; 3]], b"")), Why::NotAModel);
    assert_eq!(no("a.stl", &bytes(&[[[1.0; 3]; 3]], b"")), Why::Empty);
    assert_eq!(no("a.obj", b"hello\n"), Why::Empty);
    assert_eq!(no("a.obj", b"v 1 2 3\nv 2 3 4\nv 3 3 3\nf 1 2 4\n"), Why::NotAModel);
    assert_eq!(no("a.obj", b"v 1 2 3\nv 2 3 4\nv 3 3 3\nf 0 1 2\n"), Why::NotAModel);
    assert_eq!(no("a.obj", b"v 1 2 3\nf 1 1\n"), Why::NotAModel);
    assert_eq!(no("a.obj", &vec![b'v'; 200_000]), Why::NotAModel);
    let many: Vec<_> = (0..100).flat_map(|n| cube([1.0; 3], [n as f32; 3])).collect();
    assert_eq!((no("a.stl", &bytes(&many, b"")), no("a.stl", &text(&many))), (Why::TooLarge, Why::TooLarge));
    // Very small and very large ones are models like others.
    for k in [1e-20f32, 1e18] { assert_eq!(read("a.stl", &bytes(&cube([k; 3], [0.0; 3]), b""), 999).unwrap().triangles(), 12); }
}

/// Where the matrix puts a point: pixels, how near it is, and how far from the eye.
fn seen(v: &View, p: Point, size: (u32, u32)) -> (f32, f32, f32, f32) {
    let b = v.constants(size, [0.0; 4]);
    let f = |n: usize| f32::from_le_bytes(b[n * 4..n * 4 + 4].try_into().unwrap());
    let row = |r: usize| f(r) * p[0] + f(4 + r) * p[1] + f(8 + r) * p[2] + f(12 + r);
    let w = row(3);
    ((row(0) / w + 1.0) / 2.0 * size.0 as f32, (row(1) / w + 1.0) / 2.0 * size.1 as f32, row(2) / w, w)
}
fn close(a: (f32, f32), b: (f32, f32)) -> bool { (a.0 - b.0).abs() < 0.6 && (a.1 - b.1).abs() < 0.6 }

#[test]
fn the_sides_are_where_they_belong() {
    let size = (300, 200);
    let v = View::whole(true);
    // From the front x goes to the right and z up; the front is where y is small.
    let place = |s: Side, p: Point| { let (x, y, z, _) = seen(&v.from(s), p, size); (x, y, z) };
    let mid = place(Side::Front, [0.0; 3]);
    assert!(close((mid.0, mid.1), (150.0, 100.0)));
    assert!(place(Side::Front, [1.0, 0.0, 0.0]).0 > 200.0 && place(Side::Front, [0.0, 0.0, 1.0]).1 < 50.0 && place(Side::Front, [0.0, -1.0, 0.0]).2 < mid.2);
    assert!(place(Side::Right, [0.0, 1.0, 0.0]).0 > 200.0 && place(Side::Right, [1.0, 0.0, 0.0]).2 < mid.2);
    assert!(place(Side::Top, [0.0, 1.0, 0.0]).1 < 50.0 && place(Side::Top, [0.0, 0.0, 1.0]).2 < mid.2 && place(Side::Top, [1.0, 0.0, 0.0]).0 > 200.0);
    // With y up, the front is where z is large.
    let v = View::whole(false).from(Side::Front);
    assert!(seen(&v, [0.0, 1.0, 0.0], size).1 < 50.0 && seen(&v, [0.0, 0.0, 1.0], size).2 < mid.2);
}

#[test]
fn all_of_it_is_in_the_picture_from_everywhere() {
    for (n, size) in [(300, 200), (200, 300), (640, 640), (1, 1)].into_iter().enumerate() {
        for k in 0..200 {
            let mut v = View::whole(n % 2 == 0).turned(k as f32 * 13.7, k as f32 * 29.0 - 2000.0);
            v.tilt = (k as f32 * 0.7).sin() * 1.5;
            let (a, b) = (k as f32 * 0.37, k as f32 * 1.13);
            let (x, y, z, w) = seen(&v, [a.cos() * b.sin(), a.sin() * b.sin(), b.cos()], size);
            assert!(x >= 0.0 && x <= size.0 as f32 && y >= 0.0 && y <= size.1 as f32 && z > 0.0 && z < 1.0 && w > 1.0, "{size:?}: {x} {y} {z}");
        }
    }
}

/// A model of this size, from there on by its file's axes.
fn box_at(from: Point, size: Point) -> Model {
    read("a.stl", &bytes(&cube(size, from), b"box"), 4096).unwrap()
}

#[test]
fn the_grid_has_round_squares_and_lies_below_the_model() {
    use models_logic::grid::{Grid, REACH};
    // From tiny to huge: two to six squares from the middle to the end, and one line in 2, 5 or 10 is at a ten.
    for (n, (long, side)) in [(1.0, Some((2, 1))), (2.0, Some((5, 1))), (3.0, Some((5, 1))), (7.0, Some((2, 0))), (20.0, Some((5, 0))), (90.0, Some((20, 0))), (0.004, Some((1, 3))), (1.0e8, Some((20_000_000, 0))), (1.0e-6, None), (1.0e30, None)].into_iter().enumerate() {
        let m = box_at([0.0; 3], [long; 3]);
        let g = Grid::below(&m, true);
        assert!(g.squares >= 2.39 && g.squares <= 6.01 && [2.0, 5.0, 10.0].contains(&g.bright), "{n}: {g:?}");
        assert_eq!(g.side, side, "{long}");
        assert!((g.height + long / 2.0 / m.far as f32).abs() < 0.005 && g.height < -long / 2.0 / m.far as f32);
    }
    // The lines go through the file's 0, whichever axis is up: 7 from it with squares of 5 is 1.4 squares after a bright line, also far away.
    let m = box_at([-3.0, 2.0, 9.0], [20.0, 20.0, 20.0]);
    let near = |a: [f32; 2], b: [f32; 2]| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-3);
    assert_eq!(Grid::below(&m, true).side, Some((5, 0)));
    assert!(near(Grid::below(&m, true).from, [1.4, 0.4]) && near(Grid::below(&m, false).from, [1.4, 1.8]), "{:?}", Grid::below(&m, true));
    let far = box_at([-100_003.0, 100_002.0, 9.0], [20.0, 20.0, 20.0]);
    assert!(near(Grid::below(&far, true).from, [1.4, 0.4]), "{:?}", Grid::below(&far, true));
    // All of the floor is between the nearest and the farthest that is drawn, from everywhere; the model stands on it.
    for k in 0..200 {
        let mut v = View::whole(k % 2 == 0).turned(k as f32 * 13.7, 0.0);
        v.tilt = (k as f32 * 0.7).sin() * 1.57;
        let g = Grid::below(&box_at([0.0; 3], if k % 3 == 0 { [1.0, 1.0, 100.0] } else { [1.0, 100.0, 1.0] }), v.z_up);
        let b = v.floor((300, 200), &g, [0.1, 0.2, 0.3, 0.4], 1.5);
        let f = |n: usize| f32::from_le_bytes(b[n * 4..n * 4 + 4].try_into().unwrap());
        assert_eq!([f(16), f(19), f(20), f(23), f(24), f(25), f(26), f(27)], [0.1, 0.4, g.squares, g.bright, g.height, REACH, v.z_up as u8 as f32, 1.5]);
        assert!((0..16).all(|n| f(n).to_bits() == u32::from_le_bytes(v.constants((300, 200), [0.0; 4])[n * 4..n * 4 + 4].try_into().unwrap())));
        // (The triangles reach a little over the circle.)
        let (a, r) = (k as f32 * 0.37, REACH * 1.01);
        let p = if v.z_up { [a.cos() * r, a.sin() * r, g.height] } else { [a.cos() * r, g.height, a.sin() * r] };
        let (_, _, z, w) = seen(&v, p, (300, 200));
        assert!(z > 0.0 && z < 1.0 && w > 1.0, "{z} {w}");
    }
}

#[test]
fn the_model_follows_the_hand() {
    let size = (300, 200);
    let v = View::whole(true).from(Side::Front);
    // What is in front goes with it: to the right, and down.
    let nose = [0.0, -1.0, 0.0];
    let t = v.turned(10.0, 20.0);
    assert!(seen(&t, nose, size).0 > 150.0 && seen(&t, nose, size).1 > 100.0);
    assert_eq!(v.turned(0.0, 1e9).tilt, v.from(Side::Top).tilt);
    // The point under the pointer stays there.
    let p = [0.3, 0.1, 0.4];
    let on = seen(&v, p, size);
    let mut z = v;
    for by in [1.25, 1.25, 3.0, 0.8, 1.1] { z = z.zoomed(by, (on.0, on.1), size); let s = seen(&z, p, size); assert!(close((s.0, s.1), (on.0, on.1)), "{s:?} {on:?}"); }
    let m = seen(&z.moved(12.0, -7.0, size), p, size);
    assert!(close((m.0, m.1), (on.0 + 12.0, on.1 - 7.0)));
    // It cannot be lost.
    let far = (0..1000).fold(v, |v, _| v.moved(500.0, 500.0, size));
    assert!(far.at.0 <= 1.5 && far.at.1 >= -1.5);
    assert!((0..1000).fold(v, |v, _| v.zoomed(1.5, (0.0, 0.0), size)).large <= 60.0);
}

#[test]
fn coarse_while_it_moves_then_all_of_it() {
    let mut p = Pace::new(3, true);
    p.change(1000, true);
    assert_eq!(p.next(1000), Some(Detail::Coarse(3)));
    // Too slow, and slower still: fewer pixels; with time to spare more of them, down to all.
    p.drawn(Detail::Coarse(3), 70, false);
    assert_eq!(p.next(1010), Some(Detail::Coarse(4)));
    p.drawn(Detail::Coarse(4), 500, true);
    assert_eq!((p.next(1100), p.waits(), p.next(1120)), (None, true, Some(Detail::Full)));
    p.drawn(Detail::Full, 10, true);
    assert_eq!(p.next(1130), Some(Detail::Smooth));
    p.drawn(Detail::Smooth, 10_000, true);
    assert_eq!((p.next(9999), p.waits()), (None, false));
    p.change(20_000, true);
    assert_eq!(p.next(20_000), Some(Detail::Full), "all pixels were fast enough");
    for _ in 0..9 { p.drawn(Detail::Coarse(8), 9000, false); }
    assert_eq!(p.next(20_000), Some(Detail::Coarse(8)));
    for n in (2..9).rev() { assert_eq!(p.next(20_000), Some(Detail::Coarse(n))); p.drawn(Detail::Coarse(n), 5, false); }
    assert_eq!(p.next(20_000), Some(Detail::Full));
    let mut p = Pace::new(1, false);
    p.change(5, false);
    p.drawn(Detail::Full, 30, true);
    assert!(!p.waits() && p.next(1 << 40).is_none());
    // On a slow computer something is there soon also when nothing moves, and nobody waits for smooth edges.
    let mut p = Pace::new(4, true);
    p.change(5, false);
    assert_eq!(p.next(5), Some(Detail::Coarse(4)));
    p.drawn(Detail::Coarse(4), 100, true);
    assert_eq!(p.next(200), Some(Detail::Full));
    p.drawn(Detail::Full, 1500, true);
    assert!(!p.waits() && p.next(1 << 40).is_none());
}

#[test]
fn a_coarse_picture_grows_evenly() {
    assert_eq!(coarse((301, 200), 4), (76, 50));
    let one = grown(&[0x123456; 6], (3, 2), (31, 17));
    assert!(one.len() == 31 * 17 && one.iter().all(|c| *c == 0x123456));
    let two = grown(&[0x000000, 0xFF00FE], (2, 1), (64, 3));
    for row in two.chunks(64) { assert!(row.windows(2).all(|w| w[0] <= w[1]) && row[0] == 0 && row[63] == 0xFF00FE && (0x70..0x90).contains(&(row[32] >> 16)), "{row:x?}"); }
    let same: Vec<u32> = (0..12).collect();
    assert_eq!(grown(&same, (4, 3), (4, 3)), same);
    assert!(grown(&same, (5, 3), (9, 9)).is_empty() && grown(&[], (0, 0), (9, 9)).is_empty());
    // Down a column too.
    let down = grown(&[0, 0x40, 0x80], (1, 3), (2, 30));
    assert!(down.chunks(2).map(|r| r[0]).collect::<Vec<_>>().windows(2).all(|w| w[0] <= w[1]) && down[59] == 0x80);
}

#[test]
fn sizes_in_words() {
    let n = |v: i64, d: u32| format!("{:.*}", d as usize, v as f64 / 10f64.powi(d as i32));
    assert_eq!(size_text([80.0, 40.52, 12.04], n), "80.0 \u{d7} 40.5 \u{d7} 12.0");
    assert_eq!(size_text([1200.4, 1.0, 0.2], n), "1200 \u{d7} 1 \u{d7} 0");
}

#[test]
fn as_fine_as_there_is_room_for() {
    // A window on a usual screen and on one with small pixels, with a graphics card and with the memory of a small computer.
    assert_eq!(room((640, 400), 96 << 20), (1, true));
    assert_eq!(room((2048, 1500), 96 << 20), (1, false));
    assert_eq!(room((640, 400), 16 << 20), (1, true));
    assert_eq!(room((2048, 1500), 16 << 20), (2, false));
    assert_eq!(room((2048, 1500), 0), (8, false));
}

#[test]
fn colours_as_light() {
    assert_eq!(light(0), [0.0; 3]);
    let [r, g, b] = light(0xFF8000);
    assert!((r - 1.0).abs() < 1e-5 && (g - 0.2158).abs() < 1e-3 && b == 0.0);
}

#[test]
fn a_sliver_from_end_to_end_of_the_numbers_has_a_normal() {
    // Found by the fuzz target: one part of the cross product was no number, the others were.
    let m = read("a.stl", &bytes(&[[[1.0e25, 0.0, -1.5e32], [-1.0e25, 0.0, -1.4e32], [-1.0e25, 1.0e-9, 1.5e32]]], b""), 9).unwrap();
    assert!(normals(&m).iter().all(|n| n.iter().map(|v| *v as i32 * *v as i32).sum::<i32>() > 120 * 120), "{:?}", normals(&m));
    // Also found by it: many blanks before the first word.
    let text = format!("{}solid x\nvertex 0 0 0\nvertex 1 0 0\nvertex 0 1 0\nendsolid", " \n".repeat(200));
    assert_eq!(read("a.stl", text.as_bytes(), 9).unwrap().triangles(), 1);
    // Larger than any number that says how large it is.
    let m = read("a.stl", &bytes(&[[[-3.0e38, 0.0, 0.0], [3.0e38, 0.0, 0.0], [0.0, 3.0e38, 0.0]]], b""), 9).unwrap();
    assert_eq!(m.size, [f32::MAX, 3.0e38, 0.0]);
}

#[test]
fn round_things_are_round_and_edges_stay() {
    // A drum of 18 sides, one in two of them cut the other way.
    let at = |i: usize, z: f32| { let a = (i % 18) as f32 * std::f32::consts::TAU / 18.0; [a.cos(), a.sin(), z] };
    let mut all = Vec::new();
    for i in 0..18 {
        let (a, b, c, d) = (at(i, -1.0), at(i + 1, -1.0), at(i + 1, 1.0), at(i, 1.0));
        if i % 2 == 0 { all.extend([[a, b, c], [a, c, d]]); } else { all.extend([[a, b, d], [b, c, d]]); }
        all.extend([[[0.0, 0.0, 1.0], d, c], [[0.0, 0.0, -1.0], b, a]]);
    }
    let m = read("drum.stl", &bytes(&all, b""), 999).unwrap();
    for (p, n) in corners(&m).iter().zip(normals(&m)) {
        let round = [p[0], p[1]].map(|v| v / p[0].hypot(p[1]) * 127.0);
        // On the lids straight up or down, around it straight outwards.
        let lid = n[2].abs() == 127 && n[2] as f32 * p[2] > 0.0;
        let side = n[2] == 0 && (n[0] as f32 - round[0]).abs() < 1.6 && (n[1] as f32 - round[1]).abs() < 1.6;
        assert!(lid || side, "{p:?} {n:?}");
    }
    assert_eq!(normals(&m).iter().filter(|n| n[2] == 0).count(), 18 * 6);
    // Very many that meet in one point, all alike, and one twice: nothing goes wrong.
    let fan: Vec<_> = (0..300).map(|i| [[0.0; 3], at(i, 0.3), at(i + 1, 0.3)]).collect();
    assert_eq!(read("fan.stl", &bytes(&fan, b""), 999).unwrap().triangles(), 300);
}
