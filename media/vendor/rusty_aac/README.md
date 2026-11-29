# Aurora AAC decoder port

Decoder sources from [rusty_aac 2.1.6](https://crates.io/crates/rusty_aac/2.1.6),
under Apache-2.0; see `LICENSE`. Modified for the freestanding AuroraOS
target: `core`/`alloc`, `spin::Once` for table caches, `libm` for floating
point functions, scalar AAC DSP, and no encoder, LATM transport, or lab.
The upstream encoder-dependent test modules are not built in this port.
Aurora tests the raw decoder and MP4 integration against FFmpeg in
`media/src/native.rs`; FFmpeg does not run in the guest.

Aurora enables AAC-LC mono/stereo through the bounded MP4 path. The presence
of other upstream decoder code does not mean those profiles are supported.
