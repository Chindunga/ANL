//! Virtio-GPU single-outstanding-command completion checks, independent of DMA.
//! Protocol: OASIS VIRTIO 1.3, section 5.7.6 (control queue and fencing).
pub const FENCE: u32 = 1;
pub const HEADER: u32 = 24;
pub const PAGE: u32 = 4096;

pub fn valid_lengths(request: u32, response: u32) -> bool {
    (HEADER..=PAGE).contains(&request) && (HEADER..=PAGE).contains(&response)
}

/// We only ever submit descriptor head 0, with exactly one chain outstanding.
pub fn valid_used(seen: u16, device_index: u16, id: u32, written: u32, capacity: u32) -> bool {
    device_index == seen.wrapping_add(1) && id == 0 && (HEADER..=capacity).contains(&written)
}

/// Errors only carry a header. Success with a payload must cover all bytes
/// the caller will read. An expected fence must be echoed by the device.
pub fn valid_response(ty: u32, written: u32, capacity: u32, flags: u32, fence: u64, expected: Option<u64>) -> bool {
    if expected.is_some_and(|id| flags & FENCE == 0 || fence != id) { return false; }
    match ty {
        0x1100 => written == HEADER,
        0x1101..=0x1104 => written == capacity,
        0x1200..=0x1205 => written == HEADER,
        _ => false,
    }
}

/// Single-segment attachments remain live until device reset. Merge aliases
/// before counting bytes. No address leaves this driver. If the fixed ledger
/// fills or encounters an unsupported range, suppress the total until reset.
#[derive(Default)]
pub struct Backing {
    ranges: [(u64, u64); 16],
    used: usize,
    unknown: bool,
}
impl Backing {
    pub fn attach(&mut self, start: u64, bytes: u32) {
        let Some(mut hi) = start.checked_add(u64::from(bytes)) else { self.unknown = true; return };
        if bytes == 0 || start == 0 { self.unknown = true; return; }
        let mut lo = start;
        let mut i = 0;
        while i < self.used {
            let (a, b) = self.ranges[i];
            if b < lo || hi < a { i += 1; continue; }
            lo = lo.min(a);
            hi = hi.max(b);
            self.used -= 1;
            self.ranges[i] = self.ranges[self.used];
        }
        if self.used == self.ranges.len() { self.unknown = true; return; }
        self.ranges[self.used] = (lo, hi);
        self.used += 1;
    }
    pub fn bytes(&self) -> Option<u64> {
        if self.unknown { return None; }
        self.ranges[..self.used].iter().try_fold(0u64, |n, &(a,b)| n.checked_add(b-a))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn one_packet_and_only_its_dma_extent() {
        assert!(valid_lengths(24, 4096));
        for len in [0, 23, 4097, u32::MAX] { assert!(!valid_lengths(len, 24)); assert!(!valid_lengths(24, len)); }
        assert!(valid_used(u16::MAX, 0, 0, 24, 24));
        assert!(!valid_used(4, 4, 0, 24, 24));
        assert!(!valid_used(4, 6, 0, 24, 24));
        assert!(!valid_used(4, 5, 1, 24, 24));
        assert!(!valid_used(4, 5, 0, 23, 24));
        assert!(!valid_used(4, 5, 0, 25, 24));
    }
    #[test]
    fn payloads_and_fences_are_not_assumed_complete() {
        assert!(valid_response(0x1100, 24, 24, FENCE, 42, Some(42)));
        assert!(!valid_response(0x1100, 24, 24, 0, 42, Some(42)));
        assert!(!valid_response(0x1100, 24, 24, FENCE, 41, Some(42)));
        assert!(!valid_response(0x1101, 24, 408, 0, 0, None));
        assert!(valid_response(0x1101, 408, 408, 0, 0, None));
        assert!(valid_response(0x1200, 24, 408, 0, 0, None));
        assert!(!valid_response(0, 24, 24, 0, 0, None));
    }
}

#[cfg(test)]
mod accounting {
    use super::Backing;

    #[test]
    fn overlapping_and_bridged_attachments_count_once() {
        let mut b = Backing::default();
        b.attach(0x3000, 4096);
        b.attach(0x1000, 4096);
        b.attach(0x1000, 4096);
        assert_eq!(b.bytes(), Some(8192));
        b.attach(0x1800, 8192);
        assert_eq!(b.bytes(), Some(12288));
        b.attach(0x2000, 256);
        assert_eq!(b.bytes(), Some(12288));
    }

    #[test]
    fn bad_ranges_and_exhaustion_stay_unknown_until_reset() {
        let mut b = Backing::default();
        b.attach(u64::MAX, 2);
        b.attach(4096, 4096);
        assert_eq!(b.bytes(), None);
        b = Backing::default();
        assert_eq!(b.bytes(), Some(0));
        for i in 1..=17 { b.attach(i*8192, 4096); }
        assert_eq!(b.bytes(), None);
    }
}

/// One coherent snapshot of the movable desktop layer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Layer {
    pub generation: u32, pub x: i32, pub y: i32,
    pub width: u32, pub height: u32, pub pixels: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Draw {
    pub layer: Layer, pub dx: u32, pub dy: u32, pub sx: u32, pub sy: u32,
    pub width: u32, pub height: u32,
}

pub trait Overlay {
    fn snapshot(&self) -> Option<Layer>;
    fn upload(&mut self, width: u32, height: u32) -> bool;
}

/// Prepare the draw before starting a command stream. An upload also uses
/// the request page. A racing writer invalidates even the old texture.
pub fn prepare_draw(source: &mut impl Overlay, cached: &mut Option<(u32, u32, u32)>,
                    damage: [u32; 4]) -> Result<Option<Draw>, ()> {
    let [x0, y0, x1, y1] = damage.map(i64::from);
    for _ in 0..4 {
        let Some(layer) = source.snapshot() else { break };
        let (x, y) = (i64::from(layer.x), i64::from(layer.y));
        let (left, top) = (x0.max(x), y0.max(y));
        let (right, bottom) = (x1.min(x + i64::from(layer.width)), y1.min(y + i64::from(layer.height)));
        if left >= right || top >= bottom { break; }
        let key = (layer.pixels, layer.width, layer.height);
        if *cached != Some(key) {
            *cached = None;
            if !source.upload(layer.width, layer.height) { return Err(()); }
            if source.snapshot() != Some(layer) { continue; }
            *cached = Some(key);
        }
        return Ok(Some(Draw { layer, dx: left as u32, dy: top as u32,
            sx: (left-x) as u32, sy: (top-y) as u32,
            width: (right-left) as u32, height: (bottom-top) as u32 }));
    }
    // No stable visible overlay. The caller still submits the base copy.
    Ok(None)
}

#[cfg(test)]
mod layers {
    use super::*;
    const L: Layer = Layer { generation: 2, x: -3, y: 5, width: 16, height: 10, pixels: 0 };
    const DAMAGE: [u32; 4] = [0, 7, 10, 100];
    struct Mock { l: Option<Layer>, uploads: usize, races: usize, fail: bool }
    impl Overlay for Mock {
        fn snapshot(&self) -> Option<Layer> { self.l }
        fn upload(&mut self, _: u32, _: u32) -> bool {
            self.uploads += 1;
            if self.uploads <= self.races { self.l.as_mut().unwrap().generation += 2; }
            !self.fail
        }
    }
    fn mock() -> Mock { Mock { l: Some(L), uploads: 0, races: 0, fail: false } }

    #[test]
    fn clip_and_reuse_only_matching_pixels_and_dimensions() {
        let (mut m, mut cache) = (mock(), None);
        assert_eq!(prepare_draw(&mut m, &mut cache, DAMAGE), Ok(Some(Draw {
            layer: L, dx: 0, dy: 7, sx: 3, sy: 2, width: 10, height: 8 })));
        m.l = Some(Layer { x: 3, generation: 4, ..L });
        assert_eq!(prepare_draw(&mut m, &mut cache, DAMAGE).unwrap().unwrap().dx, 3);
        assert_eq!(m.uploads, 1);
        m.l = Some(Layer { width: 12, ..L });
        assert!(prepare_draw(&mut m, &mut cache, DAMAGE).unwrap().is_some());
        assert_eq!(m.uploads, 2);
    }

    #[test]
    fn bounded_races_fall_back_to_base_and_drop_stale_cache() {
        let (mut m, mut cache) = (mock(), Some((8, 16, 10)));
        m.races = 4;
        assert_eq!(prepare_draw(&mut m, &mut cache, DAMAGE), Ok(None));
        assert_eq!((m.uploads, cache), (4, None));
        assert!(prepare_draw(&mut m, &mut cache, DAMAGE).unwrap().is_some());
        assert_eq!(m.uploads, 5);
        m.l = Some(Layer { pixels: 9, ..L });
        m.fail = true;
        assert_eq!(prepare_draw(&mut m, &mut cache, DAMAGE), Err(()));
        assert_eq!(cache, None);
    }

    #[test]
    fn empty_and_extreme_positions_skip_uploads() {
        let mut m = mock();
        for l in [None, Some(Layer { x: i32::MAX, ..L }), Some(Layer { y: i32::MIN, ..L }), Some(Layer { x: 10, ..L })] {
            m.l = l;
            assert_eq!(prepare_draw(&mut m, &mut None, DAMAGE), Ok(None));
        }
        assert_eq!(m.uploads, 0);
    }
}
