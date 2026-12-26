//! Device drivers written in Rust: PCI enumeration, ACPI, AHCI (SATA),
//! NVMe, USB (xHCI, EHCI and UHCI host controllers, hubs, HID + mass storage)
//! Intel HD Audio (output stream + codec setup). The TCP/IP stack is smoltcp (`stack.rs`).
pub mod acpi;
pub mod acpi_tables;
pub mod busmaster;
pub mod nic;
pub mod dmar;
pub mod ivrs;
pub mod mmio;
pub mod pci;
pub mod pci_caps;
pub mod stack;
pub mod tpm;
pub mod usb4_auth;
