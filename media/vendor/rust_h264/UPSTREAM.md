# Aurora H.264 decoder copy

This is the `src/` tree and license files from [`rust_h264` 0.6.1](https://crates.io/crates/rust_h264/0.6.1),
by the `rust_h264` contributors, with the optional `minifb` and `pprof` development features removed.

Aurora change: the `no_std` `OnceLock` in `src/once.rs` frees its value when dropped. Upstream leaked it,
which in the kernel lost the motion data of every decoded picture during playback (found by the `media`
fuzz target in `fuzz/`).
