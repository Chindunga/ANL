//! For tests only: makes a firmware that says what the screen is out of one that does not. It puts the block in `\edid.bin` where a
//! computer's firmware has it (EFI_EDID_ACTIVE_PROTOCOL on the screen's handle), then starts the system in `\EFI\BOOT\KERNEL.EFI`.
//! The QEMU suite `screens` builds it and puts it on a copy of the boot volume; it is on no other.
#![cfg_attr(target_os = "uefi", no_std, no_main)]

#[cfg(not(target_os = "uefi"))]
fn main() {}

#[cfg(target_os = "uefi")]
mod efi {
    extern crate alloc;
    use alloc::boxed::Box;
    use alloc::vec::Vec;
    use uefi::boot::{self, LoadImageSource};
    use uefi::prelude::*;
    use uefi::proto::console::gop::GraphicsOutput;
    use uefi::proto::device_path::DevicePath;
    use uefi::proto::loaded_image::LoadedImage;

    #[repr(C)]
    struct Edid { size: u32, block: *const u8 }

    fn go() -> uefi::Result<()> {
        let here = boot::image_handle();
        let mut fs = uefi::fs::FileSystem::new(boot::get_image_file_system(here)?);
        let mut file = |path: &uefi::CStr16| -> uefi::Result<Vec<u8>> { fs.read(path).map_err(|_| Status::NOT_FOUND.into()) };
        let block: &'static [u8] = Box::leak(file(cstr16!("\\edid.bin"))?.into_boxed_slice());
        let kernel = file(cstr16!("\\EFI\\BOOT\\KERNEL.EFI"))?;
        // (The system wants the volume for itself.)
        drop(fs);
        let edid: &'static Edid = Box::leak(Box::new(Edid { size: block.len() as u32, block: block.as_ptr() }));
        let screen = boot::get_handle_for_protocol::<GraphicsOutput>()?;
        // SAFETY: both stay where they are for as long as the firmware runs.
        unsafe { boot::install_protocol_interface(Some(screen), &uefi::guid!("bd8c1056-9f36-44ec-92a8-a6337f817986"), core::ptr::from_ref(edid).cast())? };
        // It is started from the volume this program is on.
        let device = boot::open_protocol_exclusive::<LoadedImage>(here)?.device().ok_or(Status::NOT_FOUND)?;
        let path = boot::open_protocol_exclusive::<DevicePath>(device)?;
        let child = boot::load_image(here, LoadImageSource::FromBuffer { buffer: &kernel, file_path: Some(&path) })?;
        drop(path);
        boot::start_image(child)
    }

    #[entry]
    fn main() -> Status { go().status() }
}
