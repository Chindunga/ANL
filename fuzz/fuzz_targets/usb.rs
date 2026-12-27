//! USB descriptors from a device (a hostile device must not crash the ring-3 host controller drivers): the
//! first byte picks the parser, the rest is what the device returned. The bytes of a PS/2 mouse too.
#![no_main]
use aurora_fuzz::{pointer, usbdesc, uvc};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Some((&which, d)) = data.split_first() else { return };
    match which % 6 {
        0 => {
            if let Some(c) = usbdesc::Config::parse(d) {
                assert!(c.interfaces.len() <= usbdesc::MAX_INTERFACES);
                for i in &c.interfaces {
                    assert!(i.endpoints.len() <= usbdesc::MAX_ENDPOINTS);
                    let _ = (i.interrupt_in(), i.bulk_in(), i.bulk_out());
                }
            }
            let _ = usbdesc::mbim(d);
            let _ = uvc::summary(d);
        }
        1 => { let _ = usbdesc::Device::parse(d); }
        2 => { if let Some((n, ms, think)) = usbdesc::hub(d) { assert!(n <= 15 && ms >= 20 && think <= 3); } }
        3 => { let _ = usbdesc::string(d); }
        // A report descriptor, and after it a report: the first byte says where one ends.
        4 => {
            let Some((&n, d)) = d.split_first() else { return };
            let (desc, report) = d.split_at((n as usize * 2).min(d.len()));
            if let Some(m) = pointer::Media::parse(desc, 64) { assert!(m.read(report, 0) < 16); assert_eq!(m.read(&[], 5), 5); }
            let Some(l) = pointer::Layout::parse(desc) else { return };
            if let Some(m) = l.read(report) {
                assert!(m.absolute == l.absolute() && (!m.absolute || m.x >= 0 && m.y >= 0) && (l.wheel() || m.wheel == 0));
                assert_eq!(pointer::Motion::parse(&m.record()), m);
            }
        }
        _ => {
            let mut p = pointer::Packets::new(d.len() % 2 == 1);
            let n = d.iter().filter_map(|b| p.push(*b)).count();
            assert!(n <= d.len() / 3);
        }
    }
});
