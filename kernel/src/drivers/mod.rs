//! Device drivers written in Rust: PCI enumeration, ACPI, AHCI (SATA),
//! NVMe, USB (xHCI, EHCI and UHCI host controllers, hubs, HID + mass storage)
//! Intel e1000 Ethernet and Intel HD Audio (output stream + codec setup). The TCP/IP stack is smoltcp (`stack.rs`).
pub mod acpi;
pub mod ahci;
pub mod e1000;
pub mod ehci;
pub mod hda;
pub mod mmio;
pub mod nvme;
pub mod pci;
pub mod pci_caps;
pub mod stack;
pub mod uhci;
pub mod usb;
mod usb_config;
pub mod usb4_auth;
pub mod xhci;
