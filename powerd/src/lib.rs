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
pub mod graph;
pub mod machine;
pub mod platform;
pub mod policy;
pub mod types;

pub use machine::{Config, PowerCore, State};
pub use types::*;
