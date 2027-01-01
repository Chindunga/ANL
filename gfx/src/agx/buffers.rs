//! Buffers: plain bytes a queue copies to and from images, or a pass reads its rectangles from.
//!
//! What a buffer may be used for is said when it is made and checked at every use. Handles belong to one pool and end with
//! the buffer, as those of images do. A mapping is a borrow of the pool: while it lives nothing else can touch the pool,
//! so there is no "still mapped" to check when a buffer is used or destroyed.
use super::{commands, render, resources::{ImageHandle, ImagePool}, state::ImageState, SoftwareQueue, SubmitError};
use alloc::vec::Vec;

/// Offsets and lengths are multiples of this many bytes.
pub const ALIGN: usize = 4;
/// Most bytes of one buffer.
pub const MAX_BYTES: usize = 64 << 20;
/// Most buffers of one pool.
pub const MAX_BUFFERS: usize = 4096;

/// What a buffer may be used for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Usage(u8);
impl Usage {
    /// Read by [`BufferPool::read`] and copied from.
    pub const TRANSFER_SRC: Self = Self(1);
    /// Written by [`BufferPool::write`] and [`BufferPool::map`], and copied to.
    pub const TRANSFER_DST: Self = Self(2);
    /// Holds [`RectInstance`]s for `PassEncoder::draw_rects`.
    pub const INSTANCES: Self = Self(4);
    pub const VERTEX: Self = Self(8);
    pub const INDEX: Self = Self(16);
    pub const fn with(self, other: Self) -> Self { Self(self.0 | other.0) }
    pub const fn has(self, other: Self) -> bool { self.0 & other.0 == other.0 }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BufferDesc { pub bytes: usize, pub usage: Usage }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BufferHandle { pool: u64, slot: usize, generation: u64 }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// No bytes, too many, or not a multiple of [`ALIGN`].
    Size,
    Budget, Limit, Allocation, InvalidHandle,
    /// The buffer was not made for this use.
    Usage,
    /// Outside the buffer, or not a multiple of [`ALIGN`].
    Range,
}

/// One rectangle in a buffer: five little-endian 32-bit words.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RectInstance { pub x: i32, pub y: i32, pub w: i32, pub h: i32, pub color: u32 }
impl RectInstance {
    pub const BYTES: usize = 20;
    pub fn to_bytes(self) -> [u8; Self::BYTES] {
        let mut out = [0; Self::BYTES];
        for (b, v) in out.chunks_exact_mut(4).zip([self.x as u32, self.y as u32, self.w as u32, self.h as u32, self.color]) {
            b.copy_from_slice(&v.to_le_bytes());
        }
        out
    }
    /// `b` has [`Self::BYTES`] bytes.
    fn from_bytes(b: &[u8]) -> Self {
        let v = |i: usize| u32::from_le_bytes([b[i * 4], b[i * 4 + 1], b[i * 4 + 2], b[i * 4 + 3]]);
        Self { x: v(0) as i32, y: v(1) as i32, w: v(2) as i32, h: v(3) as i32, color: v(4) }
    }
}

struct Slot { generation: u64, buffer: Option<(Usage, Vec<u8>)> }

/// CPU memory for buffers, with one limit for all of them together.
pub struct BufferPool { id: u64, budget: usize, used: usize, slots: Vec<Slot> }

impl BufferPool {
    pub fn new(budget: usize) -> Self { Self { id: super::resources::next_pool(), budget, used: 0, slots: Vec::new() } }
    pub fn used_bytes(&self) -> usize { self.used }

    /// A new buffer, all zero.
    pub fn create(&mut self, desc: BufferDesc) -> Result<BufferHandle, Error> {
        if self.id == 0 { return Err(Error::Limit); }
        if desc.usage.0 == 0 { return Err(Error::Usage); }
        if desc.bytes == 0 || desc.bytes > MAX_BYTES || !desc.bytes.is_multiple_of(ALIGN) { return Err(Error::Size); }
        let used = self.used.checked_add(desc.bytes).filter(|&u| u <= self.budget).ok_or(Error::Budget)?;
        let slot = match self.slots.iter().position(|s| s.buffer.is_none() && s.generation != u64::MAX) {
            Some(i) => i,
            None if self.slots.len() >= MAX_BUFFERS => return Err(Error::Limit),
            None => { self.slots.try_reserve(1).map_err(|_| Error::Allocation)?; self.slots.len() }
        };
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(desc.bytes).map_err(|_| Error::Allocation)?;
        bytes.resize(desc.bytes, 0);
        if slot == self.slots.len() { self.slots.push(Slot { generation: 1, buffer: None }); }
        self.slots[slot].buffer = Some((desc.usage, bytes));
        self.used = used;
        Ok(BufferHandle { pool: self.id, slot, generation: self.slots[slot].generation })
    }

    pub fn destroy(&mut self, h: BufferHandle) -> Result<(), Error> {
        self.descriptor(h)?;
        let slot = &mut self.slots[h.slot];
        // A slot whose generations are used up is never taken again.
        slot.generation = slot.generation.saturating_add(1);
        self.used -= slot.buffer.take().map_or(0, |b| b.1.len());
        Ok(())
    }

    pub fn descriptor(&self, h: BufferHandle) -> Result<BufferDesc, Error> {
        let (usage, bytes) = self.slots.get(h.slot).filter(|s| h.pool == self.id && s.generation == h.generation)
            .and_then(|s| s.buffer.as_ref()).ok_or(Error::InvalidHandle)?;
        Ok(BufferDesc { bytes: bytes.len(), usage: *usage })
    }

    #[cfg(test)]
    pub(super) fn all(&self) -> Vec<Option<Vec<u8>>> { self.slots.iter().map(|s| s.buffer.as_ref().map(|b| b.1.clone())).collect() }

    /// The bytes `at..at + len` of a buffer made for `usage`.
    fn part(&self, h: BufferHandle, usage: Usage, at: usize, len: usize) -> Result<&[u8], Error> {
        let range = self.checked(h, usage, at, len)?;
        Ok(&self.slots[h.slot].buffer.as_ref().ok_or(Error::InvalidHandle)?.1[range])
    }

    fn part_mut(&mut self, h: BufferHandle, usage: Usage, at: usize, len: usize) -> Result<&mut [u8], Error> {
        let range = self.checked(h, usage, at, len)?;
        Ok(&mut self.slots[h.slot].buffer.as_mut().ok_or(Error::InvalidHandle)?.1[range])
    }

    fn checked(&self, h: BufferHandle, usage: Usage, at: usize, len: usize) -> Result<core::ops::Range<usize>, Error> {
        let desc = self.descriptor(h)?;
        if !desc.usage.has(usage) { return Err(Error::Usage); }
        let end = at.checked_add(len).filter(|&e| e <= desc.bytes).ok_or(Error::Range)?;
        if !at.is_multiple_of(ALIGN) || !len.is_multiple_of(ALIGN) { return Err(Error::Range); }
        Ok(at..end)
    }

    pub fn write(&mut self, h: BufferHandle, at: usize, data: &[u8]) -> Result<(), Error> {
        self.map(h, at, data.len())?.copy_from_slice(data);
        Ok(())
    }

    pub fn read(&self, h: BufferHandle, at: usize, out: &mut [u8]) -> Result<(), Error> {
        out.copy_from_slice(self.part(h, Usage::TRANSFER_SRC, at, out.len())?);
        Ok(())
    }

    /// The bytes themselves, to fill in place; the pool is free again when the borrow ends.
    pub fn map(&mut self, h: BufferHandle, at: usize, len: usize) -> Result<&mut [u8], Error> { self.part_mut(h, Usage::TRANSFER_DST, at, len) }
}

/// Where an image's rows are in a buffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Layout {
    pub offset: usize,
    /// From the start of one row to the start of the next.
    pub bytes_per_row: usize,
}
impl Layout {
    /// The bytes from the first row's start to the last row's end.
    fn span(self, width: usize, height: usize) -> Result<usize, SubmitError> {
        let row = width.checked_mul(4).filter(|&r| r <= self.bytes_per_row && self.bytes_per_row.is_multiple_of(ALIGN));
        row.and_then(|r| self.bytes_per_row.checked_mul(height - 1)?.checked_add(r)).ok_or(SubmitError::Buffer(Error::Range))
    }
}

/// Linear buffer-to-buffer transfer. Offsets and count are bytes, not pixels.
/// The handles must be distinct, live and from this pool; the operation is
/// an exact copy, not memmove or a format conversion.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CopyRegion {
    pub source: BufferHandle,
    pub source_offset: usize,
    pub destination: BufferHandle,
    pub destination_offset: usize,
    pub bytes: usize,
}

pub(super) fn check_copy(pool: &BufferPool, r: CopyRegion) -> Result<(), SubmitError> {
    if r.bytes == 0 || r.source == r.destination { return Err(SubmitError::Buffer(Error::Range)); }
    pool.checked(r.source, Usage::TRANSFER_SRC, r.source_offset, r.bytes).map_err(SubmitError::Buffer)?;
    pool.checked(r.destination, Usage::TRANSFER_DST, r.destination_offset, r.bytes).map_err(SubmitError::Buffer)?;
    Ok(())
}

/// After check_copy, with no allocation, aliasing or intermediate staging.
pub(super) fn copy(pool: &mut BufferPool, r: CopyRegion) {
    let (source, destination) = if r.source.slot < r.destination.slot {
        let (left, right) = pool.slots.split_at_mut(r.destination.slot);
        (&left[r.source.slot], &mut right[0])
    } else {
        let (left, right) = pool.slots.split_at_mut(r.source.slot);
        (&right[0], &mut left[r.destination.slot])
    };
    let src = &source.buffer.as_ref().expect("checked source").1;
    let dst = &mut destination.buffer.as_mut().expect("checked destination").1;
    dst[r.destination_offset..r.destination_offset + r.bytes]
        .copy_from_slice(&src[r.source_offset..r.source_offset + r.bytes]);
}

impl SoftwareQueue {
    /// CPU reference for a native linear GPU buffer copy. All validation
    /// precedes serial reservation and writes; both usages are checked.
    pub fn copy_buffer(&mut self, pool: &mut BufferPool, region: CopyRegion) -> Result<u64, SubmitError> {
        check_copy(pool, region)?;
        self.run(|| copy(pool, region))
    }

    /// Copies rows of a buffer into `area` of an image (its state: `TransferDst`), in the image's own order of colours.
    pub fn copy_buffer_to_image(&mut self, buffers: &BufferPool, from: BufferHandle, layout: Layout, images: &mut ImagePool, to: ImageHandle, area: render::Area) -> Result<u64, SubmitError> {
        check_to_image(buffers, from, layout, images, to, area)?;
        self.run(|| to_image(buffers, from, layout, images, to, area))
    }

    /// Copies `area` of an image (its state: `TransferSrc`) into rows of a buffer. The bytes between the rows stay.
    pub fn copy_image_to_buffer(&mut self, images: &ImagePool, from: ImageHandle, area: render::Area, buffers: &mut BufferPool, to: BufferHandle, layout: Layout) -> Result<u64, SubmitError> {
        check_to_buffer(images, from, area, buffers, to, layout)?;
        self.run(|| to_buffer(images, from, area, buffers, to, layout))
    }
}

/// How long the rows of `area` are in a buffer.
fn span(layout: Layout, area: render::Area) -> Result<usize, SubmitError> {
    let (l, t, r, b) = area.bounds();
    layout.span(r - l, b - t)
}

pub(super) fn check_to_image(buffers: &BufferPool, from: BufferHandle, layout: Layout, images: &ImagePool, to: ImageHandle, area: render::Area) -> Result<(), SubmitError> {
    buffers.checked(from, Usage::TRANSFER_SRC, layout.offset, span(layout, area)?).map_err(SubmitError::Buffer)?;
    super::inside(area, images.in_state(to, ImageState::TransferDst).map_err(SubmitError::ImageTarget)?)
}

pub(super) fn check_to_buffer(images: &ImagePool, from: ImageHandle, area: render::Area, buffers: &BufferPool, to: BufferHandle, layout: Layout) -> Result<(), SubmitError> {
    super::inside(area, images.in_state(from, ImageState::TransferSrc).map_err(SubmitError::ImageTarget)?)?;
    buffers.checked(to, Usage::TRANSFER_DST, layout.offset, span(layout, area)?).map_err(SubmitError::Buffer)?;
    Ok(())
}

/// After [`check_to_image`].
pub(super) fn to_image(buffers: &BufferPool, from: BufferHandle, layout: Layout, images: &mut ImagePool, to: ImageHandle, area: render::Area) {
    let (l, t, r, _) = area.bounds();
    let Ok(Ok(data)) = span(layout, area).map(|n| buffers.part(from, Usage::TRANSFER_SRC, layout.offset, n)) else { return };
    let Ok((desc, pixels)) = images.transfer_target(to) else { return };
    let stride = desc.width as usize * 4;
    for (row, src) in data.chunks(layout.bytes_per_row).enumerate() {
        let at = (t + row) * stride;
        let line = &mut pixels[at + l * 4..at + r * 4];
        line.copy_from_slice(&src[..(r - l) * 4]);
        desc.color.settle(line);
    }
}

/// After [`check_to_buffer`].
pub(super) fn to_buffer(images: &ImagePool, from: ImageHandle, area: render::Area, buffers: &mut BufferPool, to: BufferHandle, layout: Layout) {
    let (l, t, r, _) = area.bounds();
    let (Ok(desc), Ok(pixels)) = (images.descriptor(from), images.bytes(from)) else { return };
    let Ok(Ok(data)) = span(layout, area).map(|n| buffers.part_mut(to, Usage::TRANSFER_DST, layout.offset, n)) else { return };
    let stride = desc.width as usize * 4;
    for (row, dst) in data.chunks_mut(layout.bytes_per_row).enumerate() {
        let at = (t + row) * stride;
        dst[..(r - l) * 4].copy_from_slice(&pixels[at + l * 4..at + r * 4]);
    }
}

impl render::PassEncoder {
    /// Snapshot a triangle list of little-endian (i32, i32) points and u32 indices.
    /// Reject the entire draw if any reference or coordinate is invalid.
    pub fn draw_indexed(&mut self, pipeline: render::SolidPipeline, buffers: &BufferPool, vertices: BufferHandle,
        indices: BufferHandle, range: core::ops::Range<usize>, color: u32) -> Result<(), DrawError> {
        let invalid = DrawError::Buffer(Error::Range);
        let n = range.end.checked_sub(range.start).ok_or(invalid)?;
        if n % 3 != 0 { return Err(invalid); }
        if n / 3 > commands::MAX_COMMANDS { return Err(DrawError::Record(commands::Error::Limit)); }
        let data = buffers.part(indices, Usage::INDEX, range.start.checked_mul(4).ok_or(invalid)?, n * 4).map_err(DrawError::Buffer)?;
        let bytes = buffers.descriptor(vertices).map_err(DrawError::Buffer)?.bytes;
        if bytes % 8 != 0 { return Err(invalid); }
        let v = buffers.part(vertices, Usage::VERTEX, 0, bytes).map_err(DrawError::Buffer)?;
        let before = self.len();
        let result = (|| {
            for face in data.chunks_exact(12) {
                let mut points = [(0,0); 3];
                for (p, i) in points.iter_mut().zip(face.chunks_exact(4)) {
                    let id = u32::from_le_bytes(i.try_into().map_err(|_| invalid)?) as usize;
                    if id >= bytes / 8 { return Err(invalid); }
                    let point = &v[id * 8..][..8];
                    *p = (i32::from_le_bytes(point[..4].try_into().map_err(|_| invalid)?),
                        i32::from_le_bytes(point[4..].try_into().map_err(|_| invalid)?));
                }
                self.draw_triangle(pipeline, points, color).map_err(DrawError::Record)?;
            }
            Ok(())
        })();
        if result.is_err() { self.truncate(before); }
        result
    }

    /// Records `count` rectangles from a buffer, from the `first` on. They are read now: what is written to the buffer later
    /// does not change the pass. All are recorded, or, if one is not valid or there is no room for all, none.
    pub fn draw_rects(&mut self, pipeline: render::SolidPipeline, buffers: &BufferPool, from: BufferHandle, first: usize, count: usize) -> Result<(), DrawError> {
        let range = |n: usize| n.checked_mul(RectInstance::BYTES).ok_or(DrawError::Buffer(Error::Range));
        let data = buffers.part(from, Usage::INSTANCES, range(first)?, range(count)?).map_err(DrawError::Buffer)?;
        let before = self.len();
        for b in data.chunks_exact(RectInstance::BYTES) {
            let i = RectInstance::from_bytes(b);
            if let Err(e) = self.draw_rect(pipeline, (i.x, i.y, i.w, i.h), i.color) {
                self.truncate(before);
                return Err(DrawError::Record(e));
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DrawError { Buffer(Error), Record(commands::Error) }

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agx::{render::{Area, Load, PassEncoder, SolidPipeline}, resources, state::{self, ImageBarrier, ImageState}, Capabilities, Format, ImageDesc};
    use alloc::vec;

    const BOTH: Usage = Usage::TRANSFER_SRC.with(Usage::TRANSFER_DST);
    fn desc(bytes: usize, usage: Usage) -> BufferDesc { BufferDesc { bytes, usage } }

    fn image(pool: &mut ImagePool, w: u32, h: u32, states: &[ImageState]) -> ImageHandle {
        let i = pool.create(ImageDesc::new(w, h, Format::Bgra8)).unwrap();
        to(pool, i, states);
        i
    }
    fn to(pool: &mut ImagePool, i: ImageHandle, states: &[ImageState]) {
        for &after in states { let before = pool.state(i).unwrap(); pool.barrier(i, ImageBarrier { before, after }).unwrap(); }
    }

    #[test]
    fn linear_copy_preserves_unwritten_bytes_and_rejects_invalid_work() {
        let mut p = BufferPool::new(64);
        let a = p.create(desc(32, BOTH)).unwrap();
        let b = p.create(desc(32, BOTH)).unwrap();
        let pattern: Vec<u8> = (0..32).map(|i| i as u8).collect();
        p.write(a, 0, &pattern).unwrap();
        p.write(b, 0, &[0xff; 32]).unwrap();
        let mut q = SoftwareQueue::default();
        let r = CopyRegion { source: a, source_offset: 4, destination: b, destination_offset: 8, bytes: 16 };
        assert_eq!(q.copy_buffer(&mut p, r), Ok(1));
        let mut out = [0; 32];
        p.read(b, 0, &mut out).unwrap();
        assert_eq!(&out[0..8], &[0xff; 8]);
        assert_eq!(&out[8..24], &pattern[4..20]);
        assert_eq!(&out[24..], &[0xff; 8]);
        let before = p.all();
        for invalid in [CopyRegion { bytes: 0, ..r }, CopyRegion { source_offset: usize::MAX, ..r },
            CopyRegion { destination_offset: 20, ..r }, CopyRegion { destination: a, ..r },
            CopyRegion { bytes: 3, ..r }] {
            assert_eq!(q.copy_buffer(&mut p, invalid), Err(SubmitError::Buffer(Error::Range)));
            assert_eq!((q.submitted(), p.all()), (1, before.clone()));
        }
        let reverse = CopyRegion { source: b, source_offset: 8, destination: a, destination_offset: 0, bytes: 16 };
        assert_eq!(q.copy_buffer(&mut p, reverse), Ok(2));
        p.read(a, 0, &mut out).unwrap();
        assert_eq!(&out[..16], &pattern[4..20]);
        assert_eq!(&out[16..], &pattern[16..]);
        let mut other = BufferPool::new(32);
        let foreign = other.create(desc(32, BOTH)).unwrap();
        assert_eq!(q.copy_buffer(&mut p, CopyRegion { source: foreign, ..r }), Err(SubmitError::Buffer(Error::InvalidHandle)));
        p.destroy(a).unwrap();
        assert_eq!(q.copy_buffer(&mut p, r), Err(SubmitError::Buffer(Error::InvalidHandle)));
        let read_only = p.create(desc(32, Usage::TRANSFER_SRC)).unwrap();
        assert_eq!(q.copy_buffer(&mut p, CopyRegion { destination: read_only, source: b, ..r }), Err(SubmitError::Buffer(Error::Usage)));
        assert_eq!(q.submitted(), 2);
    }

    #[test]
    fn a_buffer_does_only_what_it_was_made_for() {
        let mut p = BufferPool::new(64);
        for (bytes, usage, e) in [(0, BOTH, Error::Size), (6, BOTH, Error::Size), (MAX_BYTES + 4, BOTH, Error::Size), (4, Usage(0), Error::Usage), (68, BOTH, Error::Budget)] {
            assert_eq!(p.create(desc(bytes, usage)), Err(e), "{bytes}");
        }
        let a = p.create(desc(16, Usage::TRANSFER_DST)).unwrap();
        assert_eq!(p.write(a, 4, &[1, 2, 3, 4]), Ok(()));
        assert_eq!(p.read(a, 4, &mut [0; 4]), Err(Error::Usage));
        let b = p.create(desc(48, BOTH)).unwrap();
        assert_eq!((p.used_bytes(), p.create(desc(4, BOTH))), (64, Err(Error::Budget)));
        for (at, len) in [(45, 0), (48, 4), (44, 8), (2, 4), (0, 3), (usize::MAX - 3, 8)] {
            assert_eq!(p.map(b, at, len).err(), Some(Error::Range), "{at} {len}");
        }
        p.map(b, 40, 8).unwrap().fill(7);
        let mut out = [9; 12];
        p.read(b, 36, &mut out).unwrap();
        assert_eq!(out, [0, 0, 0, 0, 7, 7, 7, 7, 7, 7, 7, 7]);
        // A handle ends with its buffer, and is no use to another pool.
        p.destroy(a).unwrap();
        assert_eq!((p.used_bytes(), p.destroy(a), p.write(a, 0, &[0; 4])), (48, Err(Error::InvalidHandle), Err(Error::InvalidHandle)));
        let c = p.create(desc(16, BOTH)).unwrap();
        assert_eq!((c.slot, p.descriptor(a), p.descriptor(c)), (a.slot, Err(Error::InvalidHandle), Ok(desc(16, BOTH))));
        assert_eq!(BufferPool::new(64).descriptor(c), Err(Error::InvalidHandle));
    }

    #[test]
    fn rows_go_to_an_image_and_back() {
        let (mut images, mut buffers, mut q) = (ImagePool::new(Capabilities::software(1024), 1024), BufferPool::new(1024), SoftwareQueue::default());
        let (i, b) = (image(&mut images, 4, 3, &[ImageState::TransferDst]), buffers.create(desc(64, BOTH)).unwrap());
        let bytes: Vec<u8> = (1..=64).collect();
        buffers.write(b, 0, &bytes).unwrap();
        // Two pixels of two rows, 12 bytes apart, from byte 8 on.
        let (layout, area) = (Layout { offset: 8, bytes_per_row: 12 }, Area::new(1, 1, 2, 2).unwrap());
        assert_eq!(q.copy_buffer_to_image(&buffers, b, layout, &mut images, i, area), Ok(1));
        to(&mut images, i, &[ImageState::TransferSrc]);
        let mut want = vec![0u8; 48];
        want[20..28].copy_from_slice(&bytes[8..16]);
        want[36..44].copy_from_slice(&bytes[20..28]);
        assert_eq!(images.bytes(i).unwrap(), want);
        // Back into another place: what is between the rows stays.
        let c = buffers.create(desc(40, BOTH)).unwrap();
        buffers.map(c, 0, 40).unwrap().fill(0xEE);
        assert_eq!(q.copy_image_to_buffer(&images, i, area, &mut buffers, c, Layout { offset: 4, bytes_per_row: 16 }), Ok(2));
        let mut out = [0; 40];
        buffers.read(c, 0, &mut out).unwrap();
        assert_eq!((&out[..4], &out[4..12], &out[12..20], &out[20..28], &out[28..]), (&[0xEE; 4][..], &bytes[8..16], &[0xEE; 8][..], &bytes[20..28], &[0xEE; 12][..]));
    }

    #[test]
    fn a_copy_that_is_refused_changes_nothing() {
        let (mut images, mut buffers, mut q) = (ImagePool::new(Capabilities::software(1024), 1024), BufferPool::new(1024), SoftwareQueue::default());
        let i = image(&mut images, 4, 3, &[ImageState::TransferDst]);
        let b = buffers.create(desc(48, Usage::TRANSFER_SRC)).unwrap();
        let area = |x, y, w, h| Area::new(x, y, w, h).unwrap();
        let tight = Layout { offset: 0, bytes_per_row: 16 };
        for (layout, a, e) in [
            (Layout { offset: 4, ..tight }, area(0, 0, 4, 3), SubmitError::Buffer(Error::Range)),
            (Layout { offset: 2, ..tight }, area(0, 0, 4, 1), SubmitError::Buffer(Error::Range)),
            (Layout { bytes_per_row: 12, ..tight }, area(0, 0, 4, 1), SubmitError::Buffer(Error::Range)),
            (Layout { bytes_per_row: 18, ..tight }, area(0, 0, 4, 2), SubmitError::Buffer(Error::Range)),
            (Layout { bytes_per_row: usize::MAX - 3, ..tight }, area(0, 0, 1, 3), SubmitError::Buffer(Error::Range)),
            (tight, area(usize::MAX / 4, 0, usize::MAX / 2, 1), SubmitError::Buffer(Error::Range)),
            (tight, area(1, 0, 4, 1), SubmitError::InvalidRenderArea),
            (tight, area(0, 3, 1, 1), SubmitError::InvalidRenderArea),
        ] {
            assert_eq!(q.copy_buffer_to_image(&buffers, b, layout, &mut images, i, a), Err(e), "{layout:?} {a:?}");
        }
        assert_eq!(q.copy_image_to_buffer(&images, i, area(0, 0, 1, 1), &mut buffers, b, tight), Err(SubmitError::ImageTarget(resources::Error::State(state::Error::StateMismatch))));
        to(&mut images, i, &[ImageState::TransferSrc]);
        assert_eq!(q.copy_image_to_buffer(&images, i, area(0, 0, 1, 1), &mut buffers, b, tight), Err(SubmitError::Buffer(Error::Usage)));
        assert_eq!((q.submitted(), images.bytes(i).unwrap().iter().all(|&b| b == 0)), (0, true));
    }

    #[test]
    fn rectangles_come_from_a_buffer_all_or_none() {
        let mut buffers = BufferPool::new(1024);
        let b = buffers.create(desc(80, Usage::INSTANCES.with(Usage::TRANSFER_DST))).unwrap();
        let rect = |x, y, w, h, color| RectInstance { x, y, w, h, color }.to_bytes();
        for (i, r) in [rect(0, 0, 2, 2, 0x111111), rect(1, 1, 5, 5, 0x222222), rect(-3, 0, 4, 1, 0x333333), rect(0, 0, 0, 1, 0x444444)].iter().enumerate() {
            buffers.write(b, i * RectInstance::BYTES, r).unwrap();
        }
        let mut pass = PassEncoder::begin(Area::new(0, 0, 3, 3).unwrap(), Load::Clear(0)).unwrap();
        assert_eq!(pass.draw_rects(SolidPipeline::OPAQUE, &buffers, b, 1, 3), Err(DrawError::Record(commands::Error::InvalidRect)));
        assert_eq!(pass.len(), 1, "nothing of a refused draw is left");
        assert_eq!(pass.draw_rects(SolidPipeline::OPAQUE, &buffers, b, 2, 3), Err(DrawError::Buffer(Error::Range)));
        assert_eq!(pass.draw_rects(SolidPipeline::OPAQUE, &buffers, b, usize::MAX / 2, 1), Err(DrawError::Buffer(Error::Range)));
        assert_eq!(pass.draw_rects(SolidPipeline::OPAQUE, &buffers, b, 0, 3), Ok(()));
        // Read when recorded: this comes too late.
        buffers.map(b, 0, 80).unwrap().fill(0);
        let mut screen = crate::Canvas::new(3, 3, 0x999999);
        SoftwareQueue::default().submit_pass(&pass.finish(), &mut screen).unwrap();
        assert_eq!(screen.px, [0x333333, 0x111111, 0, 0x111111, 0x222222, 0x222222, 0, 0x222222, 0x222222]);
        let plain = buffers.create(desc(20, BOTH)).unwrap();
        let mut pass = PassEncoder::begin(Area::new(0, 0, 3, 3).unwrap(), Load::Preserve).unwrap();
        assert_eq!(pass.draw_rects(SolidPipeline::OPAQUE, &buffers, plain, 0, 1), Err(DrawError::Buffer(Error::Usage)));
    }
    #[test]
    fn indexed_draw_is_atomic_and_owns_its_inputs() {
        let mut p = BufferPool::new(64);
        let v = p.create(desc(32, BOTH.with(Usage::VERTEX))).unwrap();
        let i = p.create(desc(24, BOTH.with(Usage::INDEX))).unwrap();
        for (n,x) in [0i32,0,2,0,2,2,0,2].iter().enumerate() { p.write(v,4*n,&x.to_le_bytes()).unwrap(); }
        for (n,x) in [0u32,1,2,2,3,99].iter().enumerate() { p.write(i,4*n,&x.to_le_bytes()).unwrap(); }
        let mut pass = PassEncoder::begin(Area::new(0,0,2,2).unwrap(),Load::Clear(0)).unwrap();
        let solid = SolidPipeline::OPAQUE;
        for range in [0..6,0..5,usize::MAX..usize::MAX] {
            assert!(pass.draw_indexed(solid,&p,v,i,range,1).is_err());
            assert_eq!(pass.len(),1);
        }
        assert!(pass.draw_indexed(solid,&p,i,v,0..3,1).is_err());
        p.write(i,20,&0u32.to_le_bytes()).unwrap();
        pass.draw_indexed(solid,&p,v,i,0..6,0x123456).unwrap();
        p.destroy(v).unwrap();
        p.destroy(i).unwrap();
        let mut canvas = crate::Canvas::new(2,2,0);
        SoftwareQueue::default().submit_pass(&pass.finish(), &mut canvas).unwrap();
        assert_eq!(canvas.px, [0x123456;4]);
    }

}
