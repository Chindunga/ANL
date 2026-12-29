//! `appkit`: the AuroraOS native application SDK (roadmap 11.2).
//!
//! The parts of an app that do not touch the system: its lifecycle ([`lifecycle`]), its input ([`event`]),
//! its controls ([`ui`], [`menu`]), the file dialog ([`dialog`]) and the look it follows ([`theme`]). They are plain
//! `no_std` Rust and run, and are tested, on the build machine. The parts that do touch the system (the
//! window, the clipboard, notifications, sound, files, the network) are in `aurora_userland::sdk`, which
//! drives these with what the kernel reports. An app uses only those two: no desktop internals.
//!
//! Compatibility: [`SDK_VERSION`] follows semantic versioning; [`compat`] says which system services an
//! SDK app can use on which ABI, and `tests/api_v1.rs` pins the 1.x interface (a change that breaks an app
//! built against 1.0 fails to compile there).
#![no_std]
extern crate alloc;

mod access;
mod area;
pub mod compat;
pub mod dialog;
mod drag;
mod edit;
pub mod event;
pub mod gpu;
pub mod lifecycle;
pub mod menu;
mod picture;
mod scroll;
pub mod sound;
pub mod theme;
pub mod time;
pub mod ui;
pub mod watch;
pub mod words;

/// The SDK's version (major, minor). Apps built against 1.x keep working with every later 1.y.
pub const SDK_VERSION: (u32, u32) = (1, 24);
