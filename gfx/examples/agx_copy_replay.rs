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
    if let Some(dir) = std::env::var_os("AURORA_REPLAY_DIR") {
        replay_frames(std::path::Path::new(&dir));
    }
}

fn replay_frames(dir: &std::path::Path) {
    use aurora_gfx::agx::{Capabilities, Format, ImageDesc, SoftwareQueue, resources::ImagePool,
        state::{ImageBarrier, ImageState::*}, native::copy::{Profile, simulation::{Engine, Event}}};
    use std::io::Write;
    const W: usize = 1280;
    const H: usize = 800;
    const BYTES: usize = W*H*4;
    const CHUNK: u64 = (BYTES/10) as u64;
    let input = |name: &str| {
        let file = std::fs::read(dir.join(name)).unwrap();
        let rgb = file.strip_prefix(b"P6\n1280 800\n255\n").expect("gallery dimensions");
        assert_eq!(rgb.len(), W*H*3);
        rgb.chunks_exact(3).flat_map(|p| [p[0],p[1],p[2],255]).collect::<Vec<_>>()
    };
    let cpu = input("cpu-dark.ppm");
    let gpu = input("gpu-light.ppm");
    let mut reference = None;
    for profile in [Profile::AmdSdma52, Profile::IntelGen8Blt, Profile::NvidiaTuringCopy] {
        let mut a = vec![0; BYTES];
        let mut b = vec![0; BYTES];
        let mut engine = Engine::with_bandwidth(profile, 1, CHUNK, 10).unwrap();
        let x = engine.attach(&cpu, &mut a).unwrap();
        let y = engine.attach(&gpu, &mut b).unwrap();
        for c in [x, y] {
            let batch = (0..10).map(|i| c.region(i*CHUNK, i*CHUNK, CHUNK)).collect::<Vec<_>>();
            engine.enqueue(c, &batch).unwrap();
        }
        for step in 0..20 {
            let now = step*2;
            let Event::Submitted(c, ticket) = engine.poll(now).unwrap() else { panic!("dispatch") };
            assert_eq!(c, if step%2 == 0 { x } else { y });
            assert_eq!(engine.poll(now+1), Ok(Event::Waiting));
            assert_eq!(engine.poll(now+2), Ok(Event::Completed(c, ticket, CHUNK)));
        }
        assert_eq!(engine.poll(40), Ok(Event::Idle));
        let mut previews = Vec::new();
        for (client, expected, name) in [(x, &cpu, "cpu"), (y, &gpu, "gpu")] {
            let stats = engine.statistics(client).unwrap();
            assert_eq!((stats.dispatched, stats.completed, stats.bytes), (10,10,BYTES as u64));
            assert_eq!((stats.wait_ms, stats.max_wait_ms), if client == x { (180,36) } else { (200,38) });
            println!("{profile:?} {name} queue wait {} ms total, {} ms maximum", stats.wait_ms, stats.max_wait_ms);
            let image = engine.output(client).unwrap();
            assert!(image == expected.as_slice());
            let mut pool = ImagePool::new(Capabilities::software(BYTES), 2*BYTES);
            let mut make = |div: u32| pool.create(ImageDesc::new(W as u32/div, H as u32/div, Format::Rgba8)).unwrap();
            let base = make(1);
            let levels = [make(2),make(4)];
            pool.barrier(base, ImageBarrier { before: Undefined, after: TransferDst }).unwrap();
            pool.upload(base, 0, image).unwrap();
            pool.barrier(base, ImageBarrier { before: TransferDst, after: ShaderRead }).unwrap();
            for level in levels {
                pool.barrier(level, ImageBarrier { before: Undefined, after: ColorAttachment }).unwrap();
            }
            let mut queue = SoftwareQueue::default();
            assert_eq!(queue.generate_mips(&mut pool, base, &levels), Ok(1));
            for (level, div) in levels.into_iter().zip([2,4]) {
                pool.barrier(level, ImageBarrier { before: ShaderRead, after: TransferSrc }).unwrap();
                let rgba = pool.bytes(level).unwrap();
                assert_eq!(rgba.len(), BYTES/(div*div));
                assert!(rgba.chunks_exact(4).all(|p| p[3] == 255));
                let mut ppm = Vec::new();
                write!(ppm, "P6\n{} {}\n255\n", W/div, H/div).unwrap();
                for pixel in rgba.chunks_exact(4) { ppm.extend_from_slice(&pixel[..3]); }
                if reference.is_none() {
                    std::fs::write(dir.join(format!("replay-{name}-{div}x.ppm")), &ppm).unwrap();
                }
                previews.push(ppm);
            }
        }
        if let Some(previous) = &reference { assert!(previous == &previews); }
        else { reference = Some(previews); }
        println!("Simulated {profile:?}: 20 scheduled transfers, {} matching bytes, four mip previews", 2*BYTES);
    }
}
