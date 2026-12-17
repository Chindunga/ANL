//! ACPI tables from the firmware (a broken or hostile firmware must not crash the kernel at boot): the input is
//! physical memory at `ACPI_BASE` with the RSDP at its start.
#![no_main]
use aurora_fuzz::{acpi_tables, Mem, ACPI_BASE};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let _ = acpi_tables::parse(&Mem { base: ACPI_BASE, data }, ACPI_BASE, 1 << 16);
    let mut d = acpi_tables::Devices::default();
    acpi_tables::scan_aml(data, &mut d);
    let _ = acpi_tables::sleep_type(data, b"_S5_");
});
