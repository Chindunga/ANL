# Aurora HEVC decoder port

This is the `src/` tree and license files from [`rust_h265` 0.3.0](https://crates.io/crates/rust_h265/0.3.0),
by the `rust_h265` contributors. Aurora builds it without the standard
library, replacing standard-library imports with `core` and `alloc`.
The public SPS parser lets Player check resource limits before reconstruction
and exposes VUI timing and basic color metadata. Aurora bounds reference sets,
does not allocate substitute reference pictures, validates explicit tile
dimensions, and drops references when parameter sets change picture geometry.
Upstream examples and binary conformance fixtures are not vendored; Aurora
generates its own fixtures and compares decoded pictures against FFmpeg.
