//! Models from strangers (the Models app's `models-logic`): STL and OBJ files, in pieces of any size. What comes of one has only whole
//! triangles inside a ball of radius 1, with normals, and is the same however the file was cut into pieces.
#![no_main]
use libfuzzer_sys::fuzz_target;
use models_logic::{grid::Grid, read::{size_text, Model, Reader, Why, CORNER, TRIANGLE}, view::{Side, View}};

const MOST: usize = 4000;

fn read(name: &str, data: &[u8], step: usize) -> Result<Model, Why> {
    let mut r = Reader::new(name, data.len() as u64, MOST);
    for p in data.chunks(step) { r.add(p)?; assert!(r.triangles() <= MOST); }
    r.done()
}

fuzz_target!(|data: &[u8]| {
    let [how, step, data @ ..] = data else { return };
    let name = if how & 1 == 0 { "a.stl" } else { "a.OBJ" };
    let (one, all) = (read(name, data, 1 + *step as usize), read(name, data, data.len().max(1)));
    match (one, all) {
        (Ok(a), Ok(b)) => {
            assert!(a.corners == b.corners && a.size.map(f32::to_bits) == b.size.map(f32::to_bits) && a.z_up == b.z_up);
            assert!(a.triangles() > 0 && a.triangles() <= MOST && a.corners.len() == a.triangles() * TRIANGLE);
            for c in a.corners.chunks(CORNER) {
                let p: [f32; 3] = core::array::from_fn(|i| f32::from_le_bytes(c[i * 4..i * 4 + 4].try_into().unwrap()));
                assert!(p.iter().map(|v| v * v).sum::<f32>() < 1.01, "{p:?}");
                assert!(c[12..15].iter().map(|v| (*v as i8 as i32).pow(2)).sum::<i32>() > 120 * 120, "{:?}", &c[12..]);
            }
            assert!(a.size.iter().all(|v| v.is_finite() && *v >= 0.0));
            for z_up in [false, true] {
                let g = Grid::below(&a, z_up);
                assert!(g.squares > 2.3 && g.squares < 6.1 && g.from.iter().all(|v| (0.0..=g.bright).contains(v)) && (-1.02..0.0).contains(&g.height), "{g:?}");
            }
            size_text(a.size, |v, places| format!("{v}e-{places}"));
            let v = View::whole(a.z_up).from([Side::Front, Side::Right, Side::Top, Side::Corner][*how as usize >> 1 & 3]).turned(*step as f32, 3.0).zoomed(2.0, (1.0, 2.0), (640, 400));
            assert!(v.constants((640, 400), [0.5; 4]).chunks(4).all(|b| f32::from_le_bytes(b.try_into().unwrap()).is_finite()));
        }
        (Err(_), Err(_)) => {}
        (a, b) => panic!("in pieces {:?}, whole {:?}", a.map(|m| m.triangles()), b.map(|m| m.triangles())),
    }
});
