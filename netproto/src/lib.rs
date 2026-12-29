//! Network protocol wire formats for the netd service, kept apart from the stack so they can be tested on the host.
//! `no_std` with `alloc`.
#![no_std]
extern crate alloc;

pub mod dhcp6;
pub mod dns;
pub mod filter;
pub mod mdns;
pub mod http;
pub mod ndp;
pub mod ntp;
pub mod tcp;
#[cfg(any(test, feature = "chain"))]
pub mod chain;
#[cfg(any(test, feature = "rsa"))]
pub mod rsa;
pub mod x509;
