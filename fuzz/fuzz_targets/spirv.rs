#![no_main]
use aurora_gfx::agx::spirv::{Module, MAX_BYTES, MAX_ENTRY_POINTS};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Ok(module) = Module::parse(data) {
        assert!(module.words().len() * 4 <= MAX_BYTES);
        assert_eq!(module.words().len() * 4, data.len());
        assert!(module.entry_points().len() <= MAX_ENTRY_POINTS);
        for entry in module.entry_points() {
            assert_eq!(module.entry(entry.stage, &entry.name), Some(entry));
        }
        // The normalized module must parse equivalently in the opposite order.
        let bytes: Vec<u8> = module.words().iter().flat_map(|w| w.to_be_bytes()).collect();
        let other = Module::parse(&bytes).expect("normalized framing");
        assert_eq!(module.words(), other.words());
        assert_eq!(module.entry_points(), other.entry_points());
    }
});
