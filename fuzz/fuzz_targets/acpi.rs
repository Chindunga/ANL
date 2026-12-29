//! ACPI tables from the firmware (a broken or hostile firmware must not crash the kernel at boot): the input is
//! physical memory at `ACPI_BASE` with the RSDP at its start.
#![no_main]
use aurora_fuzz::{acpi_tables, dmar, ivrs, Mem, ACPI_BASE};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let _ = acpi_tables::parse(&Mem { base: ACPI_BASE, data }, ACPI_BASE, 1 << 16);
    let mut d = acpi_tables::Devices::default();
    acpi_tables::scan_aml(data, &mut d);
    let _ = acpi_tables::sleep_type(data, b"_S5_");
    // The remapping units, on a machine where every other device is a bridge to the next bus.
    if let Some((_, _, s)) = dmar::choose(data, |b| (b.1 % 2 == 0 && b.0 < 0xF0).then_some((b.0 + 1, 0xFF))) {
        let _ = (s.covers((0, 2, 0)), s.elsewhere());
    }
    if let Some(u) = ivrs::parse(data) { let _ = u.covers((0, 2, 0)); }
    // What a screen says about itself comes from the firmware as well (or over a driver). The head and the sum are right here.
    let mut b = [0u8; aurora_gfx::edid::BLOCK];
    for (to, v) in b[8..127].iter_mut().zip(data) { *to = *v; }
    b[1..7].fill(255);
    b[127] = b.iter().fold(0u8, |n, v| n.wrapping_sub(*v));
    let m = aurora_gfx::edid::Monitor::read(&b).expect("a block with a right sum");
    let (w, h) = (m.px.0 as usize, m.px.1 as usize);
    let s = aurora_gfx::scale::Scale::for_screen(w, h, m.size()).fitting(w, h, &[]);
    assert!((100..=300).contains(&s.percent()) && m.name().len() <= 13 && m.size().is_some() == m.inches().is_some());
});
