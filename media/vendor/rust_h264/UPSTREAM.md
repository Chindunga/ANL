# Aurora H.264 decoder copy

This is the `src/` tree and license files from [`rust_h264` 0.6.1](https://crates.io/crates/rust_h264/0.6.1),
by the `rust_h264` contributors, with the optional `minifb` and `pprof` development features removed.

Aurora change: the `no_std` `OnceLock` in `src/once.rs` frees its value when dropped. Upstream leaked it,
which in the kernel lost the motion data of every decoded picture during playback (found by the `media`
fuzz target in `fuzz/`).

Aurora change: the x86 SIMD kernels in `src/simd/mod.rs` are compiled only where SSE2 is a target feature.
Most ring-3 programs are built for the soft-float `x86_64-unknown-none` target, which has none; there the
scalar kernels (the reference the SIMD ones must match bit for bit) are used. The `mediad` decoder process,
which the Player uses, is built for `userland/x86_64-aurora-user-sse.json` (SSE2), so it has the SIMD kernels.
