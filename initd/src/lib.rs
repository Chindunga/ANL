//! initd: unified init + service management core.
//!
//! The library is `no_std` + `alloc` so it can run as PID 1 on the custom OS.
//! All OS access goes through the [`platform::Platform`] trait; the host
//! binary (`hostinit`) implements it with `std::process` for development.

#![cfg_attr(not(test), no_std)]

extern crate alloc;

pub mod aurora;
pub mod calendar;
pub mod graph;
pub mod kernel;
pub mod platform;
pub mod policy;
pub mod registry;
pub mod supervisor;
pub mod unit;
