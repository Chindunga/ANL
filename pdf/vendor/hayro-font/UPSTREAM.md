# Aurora copy of hayro-font

This is the `src/` tree and license files from [`hayro-font` 0.6.0](https://crates.io/crates/hayro-font/0.6.0)
by Laurenz Stampfl (Apache-2.0 or MIT): the fonts in a document, and the 14 every reader must have itself.

Aurora changes:

- No standard library: `core`, `alloc` and `hashbrown` instead; roots, powers and angles by `libm` (`src/math.rs`).
- What upstream shares between threads (`Arc`, `Send + Sync`) is shared within one (`Rc`): `pdfd` has one thread.

The fonts in `assets/` are Foxit's, as PDFium and pdf.js have them; their license is in `assets/LICENSE_FOXIT`.
