//! Offline byte layout for direct AMD SDMA 5.2 and Intel Gen8 BCS rings.
//!
//! This is an image builder, not a ring scheduler. It only plans a single
//! diagnostic frame against an already empty ring (trusted head == tail,
//! no outstanding fetches). It cannot establish emptiness, write device
//! memory, publish a tail, perform cache maintenance, or prove completion.
//! The actual backend must establish per-engine ring/context restrictions,
//! head/tail units, ownership, fences, isolation and reset before use.
use super::copy::Ticket;
use super::diagnostic::{CommandStream, Frame, AMD_FRAME_DWORDS};

pub const MIN_RING_BYTES: usize = 4096;
pub const MAX_RING_BYTES: usize = 65536;
const GUARD_BYTES: usize = 64;
const MAX_FRAME_BYTES: usize = AMD_FRAME_DWORDS * 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error { Profile, RingSize, Offset, NotEmpty, NoSpace, ImageSize }

#[derive(Debug, PartialEq, Eq)]
pub struct Layout {
    ticket: Ticket,
    ring_bytes: usize,
    old_tail: usize,
    frame_offset: usize,
    frame_bytes: usize,
    pad_bytes: usize,
    new_tail: usize,
    frame: [u8; MAX_FRAME_BYTES],
}
impl Layout {
    pub const fn ticket(&self) -> Ticket { self.ticket }
    pub const fn old_tail(&self) -> usize { self.old_tail }
    pub const fn frame_offset(&self) -> usize { self.frame_offset }
    pub const fn pad_bytes(&self) -> usize { self.pad_bytes }
    pub const fn new_tail(&self) -> usize { self.new_tail }
    pub fn frame_bytes(&self) -> &[u8] { &self.frame[..self.frame_bytes] }

    /// Apply to an ordinary host scratch image only. All untouched bytes
    /// remain unchanged. Never pass a live device mapping or publish a tail
    /// based solely on the success of this operation.
    pub fn write_image(&self, image: &mut [u8]) -> Result<(), Error> {
        if image.len() != self.ring_bytes { return Err(Error::ImageSize); }
        // Both engines support a standalone zero-valued NOP dword.
        image[self.old_tail..self.old_tail + self.pad_bytes].fill(0);
        image[self.frame_offset..self.frame_offset + self.frame_bytes]
            .copy_from_slice(self.frame_bytes());
        Ok(())
    }
}

/// Head and tail are byte offsets normalized by the trusted driver, not raw
/// register values. A frame is never split across the end of the image.
/// AMD: 16-dword alignment; Intel: qword alignment. Leave a 64-byte software
/// guard so advancing the tail cannot make a nonempty ring look empty.
pub fn plan(frame: &Frame, ring_bytes: usize, head: usize, tail: usize) -> Result<Layout, Error> {
    if !(MIN_RING_BYTES..=MAX_RING_BYTES).contains(&ring_bytes) || !ring_bytes.is_power_of_two() {
        return Err(Error::RingSize);
    }
    let (words, alignment): (&[u32], usize) = match frame.commands() {
        CommandStream::Amd(words) => (words, 64),
        CommandStream::Intel(words) => (words, 8),
        CommandStream::Nvidia(_) => return Err(Error::Profile),
    };
    if head >= ring_bytes || tail >= ring_bytes || head % alignment != 0 || tail % alignment != 0 {
        return Err(Error::Offset);
    }
    if head != tail { return Err(Error::NotEmpty); }
    let frame_bytes = words.len() * 4;
    let remaining = ring_bytes - tail;
    let pad_bytes = if remaining < frame_bytes { remaining } else { 0 };
    if pad_bytes + frame_bytes > ring_bytes - GUARD_BYTES { return Err(Error::NoSpace); }
    let frame_offset = if pad_bytes == 0 { tail } else { 0 };
    let new_tail = (frame_offset + frame_bytes) % ring_bytes;
    let mut bytes = [0; MAX_FRAME_BYTES];
    for (chunk, word) in bytes.chunks_exact_mut(4).zip(words) {
        chunk.copy_from_slice(&word.to_le_bytes());
    }
    Ok(Layout { ticket: frame.ticket(), ring_bytes, old_tail: tail, frame_offset,
        frame_bytes, pad_bytes, new_tail, frame: bytes })
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::copy::{Access, Binding, CopyRequest, PAGE};
    use super::super::diagnostic::{DiagnosticProfile, DiagnosticQueue};
    use alloc::vec;

    fn frame(profile: DiagnosticProfile) -> Frame {
        let mut q = DiagnosticQueue::new(profile, 3 * PAGE,
            Binding { backing_id: 1, gpu_va: 0x1000, bytes: PAGE, access: Access::Write }, 0).unwrap();
        let source = q.register(Binding { backing_id: 2, gpu_va: 0x2000, bytes: PAGE, access: Access::Read }).unwrap();
        let destination = q.register(Binding { backing_id: 3, gpu_va: 0x3000, bytes: PAGE, access: Access::Write }).unwrap();
        q.begin(CopyRequest { source, source_offset: 0, destination, destination_offset: 0, bytes: PAGE }, 0).unwrap()
    }

    #[test]
    fn amd_exact_end_and_alignment() {
        let f = frame(DiagnosticProfile::AmdSdma52);
        let layout = plan(&f, 4096, 4032, 4032).unwrap();
        assert_eq!((layout.frame_offset(), layout.pad_bytes(), layout.new_tail()), (4032, 0, 0));
        assert_eq!(layout.frame_bytes().len(), AMD_FRAME_DWORDS * 4);
        assert_eq!(&layout.frame_bytes()[..4], &[1, 0, 0, 0]);
        assert_eq!(layout.ticket(), f.ticket());
        let mut image = vec![0x5a; 4096];
        layout.write_image(&mut image).unwrap();
        assert!(image[..4032].iter().all(|&b| b == 0x5a));
        assert_eq!(&image[4032..], layout.frame_bytes());
        assert_eq!(plan(&f, 4096, 8, 8), Err(Error::Offset));
    }

    #[test]
    fn intel_wrap_padding_and_precise_image() {
        let f = frame(DiagnosticProfile::IntelGen8Blt);
        let layout = plan(&f, 4096, 4080, 4080).unwrap();
        assert_eq!((layout.old_tail(), layout.frame_offset(), layout.pad_bytes(), layout.new_tail()), (4080, 0, 16, 56));
        assert_eq!(layout.frame_bytes().len(), super::super::diagnostic::INTEL_FRAME_DWORDS * 4);
        let mut image = vec![0xaa; 4096];
        assert_eq!(layout.write_image(&mut image[..4095]), Err(Error::ImageSize));
        assert!(image.iter().all(|&b| b == 0xaa));
        layout.write_image(&mut image).unwrap();
        assert_eq!(&image[..56], layout.frame_bytes());
        assert!(image[56..4080].iter().all(|&b| b == 0xaa));
        assert!(image[4080..].iter().all(|&b| b == 0));
    }

    #[test]
    fn rejects_nonempty_wrong_size_and_other_engine() {
        let f = frame(DiagnosticProfile::IntelGen8Blt);
        for size in [0, 2048, 4097, MAX_RING_BYTES * 2, usize::MAX] {
            assert_eq!(plan(&f, size, 0, 0), Err(Error::RingSize));
        }
        assert_eq!(plan(&f, 4096, 0, 8), Err(Error::NotEmpty));
        assert_eq!(plan(&f, 4096, 4096, 4096), Err(Error::Offset));
        assert_eq!(plan(&f, 4096, 4, 4), Err(Error::Offset));
        assert_eq!(plan(&frame(DiagnosticProfile::NvidiaTuringCopy), 4096, 0, 0), Err(Error::Profile));
    }

    #[test]
    fn every_aligned_offset_keeps_frame_contiguous_and_tail_distinct() {
        for (profile, align) in [(DiagnosticProfile::AmdSdma52, 64), (DiagnosticProfile::IntelGen8Blt, 8)] {
            let f = frame(profile);
            for ring in [4096, 8192, 65536] {
                for tail in (0..ring).step_by(align) {
                    let layout = plan(&f, ring, tail, tail).unwrap();
                    assert_ne!(layout.new_tail(), tail);
                    assert!(layout.frame_offset() + layout.frame_bytes().len() <= ring);
                    assert_eq!(layout.new_tail() % align, 0);
                    assert!(layout.pad_bytes() + layout.frame_bytes().len() <= ring - GUARD_BYTES);
                }
            }
        }
    }
}
