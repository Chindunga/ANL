//! Network printing for AuroraOS: what `printd` uses to talk to a printer over the network.
//!
//! * [`uri`]: `ipp://host[:port]/path` printer addresses (port 631 when none is given).
//! * [`ipp`]: IPP/1.1 messages (RFC 8010 encoding, RFC 8011 operations): Print-Job and
//!   Get-Printer-Attributes requests, and responses read into their status and attributes.
//! * [`options`]: what a person chooses for a job, and what a printer can do.
//! * [`raster`]: pages drawn here, for printers that take no text files (PWG raster).
//! * [`http`]: the HTTP/1.1 POST that carries an IPP request, and the reading of the answer (a length, chunks or
//!   up to the close).
//! * [`mdns`]: finding printers on the network, and the address of a `.local` name (DNS-SD over multicast DNS).
//!
//! It does no I/O: `printd` sends the bytes on a connection and feeds back what arrives. Checked by the tests
//! here and in QEMU against a printer written independently in Python (`scripts/ippprinter.py`).
#![no_std]
extern crate alloc;

pub mod http;
pub mod ipp;
pub mod mdns;
pub mod options;
pub mod raster;
pub mod uri;

#[cfg(test)]
mod tests;
