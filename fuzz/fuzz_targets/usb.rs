//! USB descriptors from a device (a hostile device must not crash the ring-3 host controller drivers): the
//! first byte picks the parser, the rest is what the device returned.
#![no_main]
use aurora_fuzz::{usbdesc, uvc};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Some((&which, d)) = data.split_first() else { return };
    match which % 4 {
        0 => {
            if let Some(c) = usbdesc::Config::parse(d) {
                assert!(c.endpoints.len() <= usbdesc::MAX_ENDPOINTS);
                let _ = (c.interrupt_in(), c.bulk_in(), c.bulk_out());
            }
            let _ = usbdesc::mbim(d);
            let _ = uvc::summary(d);
        }
        1 => { let _ = usbdesc::Device::parse(d); }
        2 => { if let Some((n, ms)) = usbdesc::hub(d) { assert!(n <= 15 && ms >= 20); } }
        _ => { let _ = usbdesc::string(d); }
    }
});
