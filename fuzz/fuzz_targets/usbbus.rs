//! What the xHCI, EHCI and UHCI drivers share, with devices that lie: enumeration, hubs, hot plug, input and mass
//! storage, up to the disk requests the kernel makes. The first byte picks the kind of controller.
#![no_main]
use aurora_fuzz::usbdev::run;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Some((&which, d)) = data.split_first() else { return };
    if which & 1 == 0 { run::<true>(d); } else { run::<false>(d); }
});
