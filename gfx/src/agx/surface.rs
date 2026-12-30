//! Owned software presentation images. The front is stable until a complete
//! replacement is submitted. Acquisition borrows the surface exclusively.
//! This is the synchronous AGX path. Platform Vulkan WSI owns its own images.
use super::{
    render::Pass,
    resources::{self, ImageHandle, ImagePool},
    state::{ImageBarrier, ImageState},
    Capabilities, ImageDesc, SoftwareQueue, SubmitError,
};
use alloc::vec::Vec;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    ImageCount,
    BusyBudget,
    Image(resources::Error),
    Submit(SubmitError),
}
impl From<resources::Error> for Error {
    fn from(e: resources::Error) -> Self {
        Self::Image(e)
    }
}

/// Two or three images. The budget includes the old images during resize.
pub struct Surface {
    pool: ImagePool,
    images: Vec<ImageHandle>,
    desc: ImageDesc,
    front: Option<usize>,
    next: usize,
    queue: SoftwareQueue,
}

pub struct Frame<'a> {
    surface: &'a mut Surface,
}

#[derive(Debug)]
pub struct Presented<'a> {
    pub desc: ImageDesc,
    pub serial: u64,
    pub pixels: &'a [u8],
}

/// Copy a completed frame (including GPU readback) into a compositor pool.
/// The caller owns the resulting ShaderRead image and must destroy it after use.
/// Validate the complete extent before allocating or publishing any resource.
pub fn import_frame(
    pool: &mut ImagePool,
    desc: ImageDesc,
    pixels: &[u8],
) -> Result<ImageHandle, resources::Error> {
    let size = desc
        .checked_bytes(usize::MAX)
        .map_err(resources::Error::Descriptor)?;
    if size != pixels.len() {
        return Err(resources::Error::Range);
    }
    let h = pool.create(desc)?;
    let transfer = (|| {
        pool.barrier(
            h,
            ImageBarrier {
                before: ImageState::Undefined,
                after: ImageState::TransferDst,
            },
        )?;
        pool.upload(h, 0, pixels)?;
        pool.barrier(
            h,
            ImageBarrier {
                before: ImageState::TransferDst,
                after: ImageState::ShaderRead,
            },
        )
    })();
    if let Err(e) = transfer {
        pool.destroy(h)?;
        return Err(e);
    }
    Ok(h)
}

impl Surface {
    pub fn new(desc: ImageDesc, count: usize, budget: usize) -> Result<Self, Error> {
        if !(2..=3).contains(&count) {
            return Err(Error::ImageCount);
        }
        let mut pool = ImagePool::new(Capabilities::software(budget), budget);
        let mut images = Vec::new();
        images
            .try_reserve_exact(count)
            .map_err(|_| resources::Error::Allocation)?;
        for _ in 0..count {
            images.push(pool.create(desc)?);
        }
        Ok(Self {
            pool,
            images,
            desc,
            front: None,
            next: 0,
            queue: SoftwareQueue::default(),
        })
    }
    pub fn descriptor(&self) -> ImageDesc {
        self.desc
    }
    pub fn acquire(&mut self) -> Frame<'_> {
        Frame { surface: self }
    }
    pub fn front(&self) -> Option<Presented<'_>> {
        let pixels = self.pool.bytes(self.images[self.front?]).ok()?;
        Some(Presented {
            desc: self.desc,
            serial: self.queue.completed(),
            pixels,
        })
    }
    /// A failed allocation preserves the previous frame and its sequence.
    pub fn resize(&mut self, desc: ImageDesc) -> Result<(), Error> {
        if desc == self.desc {
            return Ok(());
        }
        let budget = self.pool.budget_bytes();
        let bytes = Capabilities::software(budget)
            .validate_image(desc)
            .map_err(resources::Error::Descriptor)?;
        if bytes > (budget - self.pool.used_bytes()) / self.images.len() {
            return Err(Error::BusyBudget);
        }
        let mut replacement = Self::new(desc, self.images.len(), budget)?;
        core::mem::swap(&mut replacement.queue, &mut self.queue);
        *self = replacement;
        Ok(())
    }
}

impl Frame<'_> {
    /// Discard the old back buffer, so uncovered pixels never leak from
    /// earlier frames. Dropping an acquired frame cancels it.
    pub fn present(self, pass: &Pass) -> Result<u64, Error> {
        let s = self.surface;
        let image = s.images[s.next];
        let before = s.pool.state(image)?;
        s.pool.barrier(
            image,
            ImageBarrier {
                before,
                after: ImageState::ColorAttachment,
            },
        )?;
        let (_, bytes) = s.pool.color_attachment_mut(image)?;
        bytes.fill(0);
        s.desc.settle(bytes);
        let serial = s
            .queue
            .submit_image_pass(pass, &mut s.pool, image)
            .map_err(Error::Submit)?;
        s.pool.barrier(
            image,
            ImageBarrier {
                before: ImageState::ColorAttachment,
                after: ImageState::TransferSrc,
            },
        )?;
        s.front = Some(s.next);
        s.next = (s.next + 1) % s.images.len();
        Ok(serial)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agx::{
        render::{Area, Load, PassEncoder},
        Format,
    };
    fn pass(w: usize, c: u32) -> Pass {
        PassEncoder::begin(Area::new(0, 0, w, 1).unwrap(), Load::Clear(c))
            .unwrap()
            .finish()
    }
    #[test]
    fn failed_present_cancel_and_resize_preserve_front() {
        let d = ImageDesc::new(2, 1, Format::Rgba8);
        assert!(matches!(Surface::new(d, 1, 100), Err(Error::ImageCount)));
        assert!(Surface::new(d, 2, 15).is_err());
        let mut s = Surface::new(d, 2, 48).unwrap();
        assert!(s.front().is_none());
        assert_eq!(s.acquire().present(&pass(2, 0xabcdef)), Ok(1));
        {
            let _cancelled = s.acquire();
        }
        assert!(s.acquire().present(&pass(3, 0)).is_err());
        assert_eq!(
            s.resize(ImageDesc::new(5, 1, Format::Rgba8)),
            Err(Error::BusyBudget)
        );
        assert_eq!(
            s.front().unwrap().pixels,
            &[0xab, 0xcd, 0xef, 255, 0xab, 0xcd, 0xef, 255]
        );
        assert_eq!(s.acquire().present(&pass(2, 0x00ff00)), Ok(2));
        assert_eq!(s.acquire().present(&pass(1, 0x112233)), Ok(3));
        assert_eq!(s.front().unwrap().pixels, &[17, 34, 51, 255, 0, 0, 0, 0]);
        s.resize(ImageDesc::new(4, 1, Format::Bgra8)).unwrap();
        assert!(s.front().is_none());
        assert_eq!(s.acquire().present(&pass(4, 0x112233)), Ok(4));
        assert_eq!(&s.front().unwrap().pixels[..4], &[51, 34, 17, 255]);
    }
    #[test]
    fn what_only_draws_bytes_refuses_halves() {
        let halves = ImageDesc::new(2, 1, Format::Rgba16F);
        let mut s = Surface::new(halves, 2, 64).unwrap();
        assert!(s.acquire().present(&pass(2, 0xabcdef)).is_err());
        assert!(s.front().is_none());
        // As what is drawn on, and as what is drawn from, beside one of bytes.
        let mut pool = ImagePool::new(Capabilities::software(64), 64);
        let (h, b) = (import_frame(&mut pool, halves, &[0x3C; 16]).unwrap(), import_frame(&mut pool, ImageDesc::new(2, 1, Format::Rgba8), &[9; 8]).unwrap());
        assert_eq!(pool.used_bytes(), 24);
        let mut q = SoftwareQueue::default();
        let go = |pool: &mut ImagePool, i, after| { let before = pool.state(i).unwrap(); pool.barrier(i, ImageBarrier { before, after }).unwrap(); };
        for (from, to) in [(h, b), (b, h)] {
            go(&mut pool, to, ImageState::ColorAttachment);
            assert_eq!(pool.pair(from, to), Err(resources::Error::Format));
            assert_eq!(pool.texture(from).err(), (from == h).then_some(resources::Error::Format));
            assert_eq!(q.submit_image_pass(&pass(2, 1), &mut pool, to).is_err(), to == h);
            go(&mut pool, to, ImageState::ShaderRead);
        }
        go(&mut pool, h, ImageState::TransferSrc);
        assert_eq!(pool.bytes(h).unwrap(), [0x3C; 16]);
    }
    #[test]
    fn import_is_exact_and_preserves_budget_on_error() {
        let mut pool = ImagePool::new(Capabilities::software(8), 8);
        let d = ImageDesc::new(2, 1, Format::Rgba8);
        for size in [0, 4, 7, 9, 12] {
            assert_eq!(
                import_frame(&mut pool, d, &[0; 12][..size]),
                Err(resources::Error::Range)
            );
            assert_eq!(pool.used_bytes(), 0);
        }
        let h = import_frame(&mut pool, d, &[255; 8]).unwrap();
        assert_eq!(pool.state(h), Ok(ImageState::ShaderRead));
        assert_eq!(
            import_frame(&mut pool, d, &[255; 8]),
            Err(resources::Error::Budget)
        );
        pool.destroy(h).unwrap();
        assert_eq!(pool.used_bytes(), 0);
    }
}
