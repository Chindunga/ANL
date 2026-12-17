//! Writes the ACPI seed image (see `aurora_fuzz::acpi_seed`) to the path given.
fn main() {
    let out = std::env::args().nth(1).expect("usage: acpi_seed <file>");
    std::fs::write(out, aurora_fuzz::acpi_seed()).expect("write");
}
