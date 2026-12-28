# Aurora copy of hayro-interpret

This is the `src/` tree and license files from [`hayro-interpret` 0.10.0](https://crates.io/crates/hayro-interpret/0.10.0)
by Laurenz Stampfl (Apache-2.0 or MIT): it goes through the instructions of a page and says what is to be drawn. Aurora's own code
draws it (`pdf/src/device.rs`) and collects the words (`pdf/src/text.rs`).

Aurora changes:

- No standard library: `core`, `alloc` and `hashbrown` instead; roots, powers and angles by `libm` (`src/math.rs`).
- Colour profiles are read by code of our own (`src/color/icc.rs`) in place of `moxcms`, which needs the standard library. It knows
  the one direction a page needs, to sRGB with eight bits a colour. Lab is computed (`src/color/lab.rs`) instead of going
  through a profile, so that profile is left out here.
- What upstream shares between threads (`Arc`, `Mutex`, `Send + Sync`) is shared within one (`Rc`, `RefCell`): `pdfd` has one thread.
- Where upstream writes a path as SVG text to tell two apart, its numbers are used.

The profile for CMYK without one of its own (`assets/CGATS001Compat-v2-micro.icc`) is Saucecontrol's Compact ICC Profiles', public domain
(CC0); see `assets/CGATS_LICENSE.txt`.
