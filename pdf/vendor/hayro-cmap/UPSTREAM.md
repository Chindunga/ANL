# Aurora copy of hayro-cmap

This is the `src/` tree and license files from [`hayro-cmap` 0.1.2](https://crates.io/crates/hayro-cmap/0.1.2)
by Laurenz Stampfl (Apache-2.0 or MIT): which character a code stands for in documents in Chinese, Japanese and Korean.

Aurora changes:

- No standard library (`core` and `alloc` instead).
- The tables (`assets/cmaps.bin`) are upstream's, not compressed. Upstream packs them with brotli, whose decompressor alone is larger
  than what it saves and needs the standard library. They are read where they lie, instead of being unpacked at the first use.

The tables come from Adobe's CMap resources; their license is in `assets/LICENSE.txt`.
