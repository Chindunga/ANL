# Aurora copy of `uefi` 0.35.0

The `src/` tree, manifest and license files of [`uefi` 0.35.0](https://crates.io/crates/uefi/0.35.0), by
the rust-osdev contributors. One change: `src/lib.rs` turns KCFI off for this crate
(`#![sanitize(kcfi = "off")]`), because its calls into the firmware go through function pointers whose
targets have no KCFI type id. The rest of the kernel is built with KCFI.
