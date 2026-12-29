//! Deterministic, single-sample solid triangle rasterization for the software
//! backend. Pixel-centre sampling with a top-left rule, no depth or shaders.
//! All coordinates are target pixels, not clip-space or logical UI points.
use super::commands::Error;

/// Large enough to cover any supported target, while keeping all edge
/// arithmetic comfortably within signed 64 bits.
pub const MAX_COORD: i32 = 1 << 24;
pub type Point = (i32, i32);

#[derive(Clone, Copy, Debug)]
pub(super) struct Triangle {
    points: [Point; 3],
    bounds: (i32, i32, i32, i32),
}
impl Triangle {
    pub(super) fn new(mut points: [Point; 3]) -> Result<Option<Self>, Error> {
        if points.iter().any(|&(x,y)| !(-MAX_COORD..=MAX_COORD).contains(&x) || !(-MAX_COORD..=MAX_COORD).contains(&y)) {
            return Err(Error::InvalidRect);
        }
        let [a,b,c] = points;
        let area = i64::from(b.0-a.0)*i64::from(c.1-a.1) - i64::from(b.1-a.1)*i64::from(c.0-a.0);
        if area == 0 { return Ok(None); }
        // No face culling: normalize both windings to the same coverage.
        if area < 0 { points.swap(1,2); }
        let bounds = (a.0.min(b.0).min(c.0), a.1.min(b.1).min(c.1), a.0.max(b.0).max(c.0), a.1.max(b.1).max(c.1));
        Ok(Some(Self { points, bounds }))
    }
    pub(super) fn bounds(self) -> (i32,i32,i32,i32) { self.bounds }

    /// Rasterize a convex row as a half-open span, exactly solving its three
    /// integer half-plane inequalities. Do not visit offscreen pixels.
    pub(super) fn span(self, y: usize, left: usize, right: usize) -> Option<(usize,usize)> {
        let mut lo = 0i64;
        let mut hi = (right-left) as i64;
        for i in 0..3 {
            let (a,b) = (self.points[i], self.points[(i+1)%3]);
            let (dx,dy) = (i64::from(b.0-a.0), i64::from(b.1-a.1));
            let e = dx * (2*y as i64 + 1 - 2*i64::from(a.1)) - dy * (2*left as i64 + 1 - 2*i64::from(a.0));
            // Clockwise in screen coordinates. A top/left edge owns pixels
            // whose centres lie exactly on it; the opposite edge does not.
            let threshold = i64::from(!(dy < 0 || dy == 0 && dx > 0));
            let slope = -2*dy;
            if slope > 0 { lo = lo.max(-(e-threshold).div_euclid(slope)); }
            else if slope < 0 { hi = hi.min((e-threshold).div_euclid(-slope)+1); }
            else if e < threshold { return None; }
            if lo >= hi { return None; }
        }
        Some((left + lo as usize, left + hi as usize))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn two_triangles_cover_a_quad_without_a_shared_edge_twice() {
        let a = Triangle::new([(0,0),(8,0),(8,8)]).unwrap().unwrap();
        let b = Triangle::new([(0,0),(8,8),(0,8)]).unwrap().unwrap();
        for y in 0..8 {
            let mut row = [0;8];
            for shape in [a,b] {
                if let Some((l,r)) = shape.span(y,0,8) { for p in &mut row[l..r] { *p += 1; } }
            }
            assert_eq!(row,[1;8]);
        }
        let reverse = Triangle::new([(8,8),(8,0),(0,0)]).unwrap().unwrap();
        for y in 0..8 { assert_eq!(a.span(y,0,8),reverse.span(y,0,8)); }
    }
    #[test]
    fn clips_and_validation() {
        assert!(Triangle::new([(0,0),(1,1),(2,2)]).unwrap().is_none());
        assert!(Triangle::new([(i32::MAX,0),(0,0),(0,1)]).is_err());
        let a=Triangle::new([(-10,-10),(20,-10),(0,20)]).unwrap().unwrap();
        assert_eq!(a.span(0,0,3),Some((0,3)));
    }
    #[test]
    fn spans_match_a_pixel_centre_oracle() {
        let mut seed = 0x7A87_1931u32;
        for _ in 0..3000 {
            let mut coord = || { seed ^= seed << 13; seed ^= seed >> 17; seed ^= seed << 5; (seed % 31) as i32 - 10 };
            let Some(t) = Triangle::new(core::array::from_fn(|_| (coord(),coord()))).unwrap() else { continue };
            for y in 0..12 {
                let span=t.span(y,0,12);
                for x in 0..12 {
                    let oracle=(0..3).all(|i| {
                        let (a,b)=(t.points[i],t.points[(i+1)%3]);
                        let (dx,dy)=(b.0-a.0,b.1-a.1);
                        let e=dx*(2*y as i32+1-2*a.1)-dy*(2*x as i32+1-2*a.0);
                        e>0 || e==0 && (dy<0 || dy==0 && dx>0)
                    });
                    assert_eq!(span.is_some_and(|(l,r)| x>=l && x<r),oracle);
                }
            }
        }
    }
}
