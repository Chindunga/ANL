//! Vulkan on a device that is reached by messages: the calls are written into a stream, and the other side makes them.
//!
//! The format is Venus, which virglrenderer reads (a virtio-gpu's host; wire format 1). It writes a call as its number, a
//! word of flags and its arguments in the order of the Vulkan specification: little-endian, in whole words, a pointer as
//! 64 bits that say whether something is there or how many, a structure as its type, the chain and its members. Objects are
//! named by whoever calls. Only what [`call`] has is ever written.
//!
//! [`wire`] knows the format, [`call`] the calls, and [`device`] makes a device of them: it shares memory with it, builds
//! compute pipelines from shaders that have passed AGX's own checks, runs them and waits for them. How a stream gets to
//! the other side is a [`device::Host`]'s business; nothing here knows of virtio. [`proof`] has the device and the
//! interpreter do the same work and compares.
pub mod call;
pub mod device;
pub mod proof;
pub mod wire;
