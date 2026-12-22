//! AuroraOS power daemon core.
//!
//! A pure, deterministic policy engine. It owns no clock, no I/O and no
//! kernel handles: the caller feeds it events with a millisecond timestamp
//! and carries out the returned [`Action`]s. That keeps the whole sleep/wake
//! state machine testable on the host. A platform backend (the AuroraOS
//! kernel power port, or an IOKit rig on macOS for validation) sits outside
//! this crate and implements [`platform::PowerPlatform`].
#![no_std]
extern crate alloc;
#[cfg(test)]
extern crate std;

pub mod assertion;
pub mod devpm;
pub mod emergency;
pub mod graph;
pub mod machine;
pub mod platform;
pub mod policy;
pub mod provider;
pub mod telemetry;
pub mod types;
/// The kernel's power port protocol (`abi/poweripc.rs`), shared so its payload codecs are host-tested here.
#[path = "../../abi/poweripc.rs"]
#[allow(dead_code)]
pub mod wire;

pub use machine::{Config, PowerCore, State};
pub use types::*;
