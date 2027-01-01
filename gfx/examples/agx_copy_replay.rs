//! Run with cargo run --locked -p aurora-gfx --example agx_copy_replay
use aurora_gfx::agx::native::{diagnostic::DiagnosticProfile::*, probe::{software, PAGE_BYTES}};

fn main() {
    for profile in [AmdSdma52, IntelGen8Blt, NvidiaTuringCopy] {
        let mut total = 0;
        for seed in 0..64usize {
            let source: [u8; PAGE_BYTES] = core::array::from_fn(|i|
                (i.wrapping_mul(31) ^ (i >> 8) ^ seed.wrapping_mul(137)) as u8);
            let mut dest = source.map(|b| !b);
            let mut status = 0;
            let report = software::copy(profile, &source, &mut dest, &mut status).expect("CPU replay");
            assert_eq!(report.fence, 1);
            assert_eq!(status, 1);
            assert_eq!(dest, source);
            total += report.bytes;
        }
        assert_eq!(total, 64 * PAGE_BYTES);
        println!("CPU replay {profile:?} passed 64 copies, {total} bytes");
    }
}
