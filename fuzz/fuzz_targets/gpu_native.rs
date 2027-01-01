#![no_main]
// Offline only: no MMIO, DMA, firmware loading or device access.
use aurora_gfx::agx::native::{amd_firmware, gpu_vm as vm, mtt_memory as mtt, Adapter};
use libfuzzer_sys::fuzz_target;

fn word(data: &[u8], at: usize) -> u64 {
    let mut buf = [0; 8];
    if let Some(tail) = data.get(at..) {
        let n = tail.len().min(8);
        buf[..n].copy_from_slice(&tail[..n]);
    }
    u64::from_le_bytes(buf)
}

fuzz_target!(|data: &[u8]| {
    let w = |at| word(data, at);
    if let Ok(info) = amd_firmware::inspect(data) {
        let payload = info.payload();
        assert!(!payload.is_empty() && payload.len() % 4 == 0);
        assert!(payload.len() <= data.len());
        let offset = u32::from_le_bytes(data[24..28].try_into().unwrap()) as usize;
        assert_eq!(data.get(offset..offset + payload.len()), Some(payload));
    }
    let _ = Adapter::from_header(w(0) as u32, w(8) as u32, w(16) as u32, w(24) as u32);
    // Separate the 44-byte metadata prefix from the CPU page array.
    let cpu: Vec<_> = data.get(44..).unwrap_or_default().chunks_exact(8)
        .take(32).map(|chunk| word(chunk, 0)).collect();
    let aperture = mtt::Aperture { base: w(24), bytes: w(32) };
    if let Ok(s) = mtt::inspect(w(0) as u32, w(4) as u32, w(8), w(16),
                               w(40) as u32, &cpu, aperture) {
        assert_eq!(s.page_count as usize, cpu.len());
        assert_eq!(s.mapped_bytes, u64::from(s.page_bytes) * u64::from(s.page_count));
        assert!((1..=s.page_count).contains(&s.contiguous_runs));
    }
    // Generate a valid pin snapshot with input-controlled page ordering and
    // gaps. Then test explicit overlap rejection independently.
    let page = [4096, 16384, 65536, 262144, 2097152][(w(0) % 5) as usize];
    let count = (w(8) % 8 + 2) as usize;
    let page64 = u64::from(page);
    let mut cpu: Vec<_> = (0..count).map(|i|
        0x2000_0000 + (i as u64 * 2 + (w(i * 8) & 1)) * page64).collect();
    if w(16) & 1 != 0 { cpu.reverse(); }
    let aperture = mtt::Aperture { base: 0x2000_0000, bytes: 32 * page64 };
    let s = mtt::inspect(mtt::VERSION_1_0, page, page64, count as u64 * page64,
                         count as u32, &cpu, aperture).unwrap();
    assert_eq!(s.page_count as usize, count);
    cpu[1] = cpu[0];
    assert_eq!(mtt::inspect(mtt::VERSION_1_0, page, page64, count as u64 * page64,
                           count as u32, &cpu, aperture), Err(mtt::Error::Aliased));

    let roles = [vm::Role::Source, vm::Role::Destination, vm::Role::Fence, vm::Role::Pushbuffer];
    let formats = [vm::Format::AmdGmc10System, vm::Format::IntelGen8Legacy32, vm::Format::NvidiaTuringV2];
    for (format, n) in formats.into_iter().zip([3, 2, 4]) {
        let mut pages = [vm::Page { role: vm::Role::Source, gpu_va: 0, dma_addr: 0, backing_id: 0 }; 4];
        for (i, p) in pages.iter_mut().enumerate() {
            *p = vm::Page { role: roles[i], gpu_va: w(i * 24), dma_addr: w(i * 24 + 8), backing_id: w(i * 24 + 16) };
        }
        let _ = vm::build(format, w(96), &pages[..n]);
        let limit = if format == vm::Format::IntelGen8Legacy32 { 1u64 << 32 } else { 1u64 << 47 };
        let base = w(0) & (limit - vm::WINDOW);
        let start = 1 + w(8) % 508;
        for (i, p) in pages.iter_mut().enumerate() {
            *p = vm::Page { role: roles[i], gpu_va: base + (start + i as u64) * vm::PAGE,
                dma_addr: 0x1000_0000 + i as u64 * vm::PAGE, backing_id: i as u64 + 1 };
        }
        let leaf = vm::build(format, base, &pages[..n]).unwrap();
        assert_eq!(leaf.words().iter().filter(|&&x| x != 0).count(), n);
        let mut bytes = [0u8; 4096];
        leaf.write_le(&mut bytes).unwrap();
        for (word, encoded) in leaf.words().iter().zip(bytes.chunks_exact(8)) {
            assert_eq!(word.to_le_bytes().as_slice(), encoded);
        }
        assert!(leaf.write_le(&mut bytes[..4095]).is_err());
        let dirs = [0x3000_0000, 0x3000_1000, 0x3000_2000, 0x3000_3000];
        let table = 0x3000_4000;
        let dirs_image = match format {
            vm::Format::AmdGmc10System => {
                let h = vm::amd_four_level(&leaf, vm::AmdGeometry::FourLevelNoTranslateFurther, [dirs[0], dirs[1], dirs[2]], table).unwrap();
                assert_eq!(h.directories().len(), 3);
                assert!(vm::amd_four_level(&leaf, vm::AmdGeometry::FourLevelNoTranslateFurther, [dirs[0], dirs[0], dirs[2]], table).is_err());
                h.directories().to_vec()
            }
            vm::Format::IntelGen8Legacy32 => {
                let h = vm::intel32(&leaf, dirs, table).unwrap();
                assert!(vm::intel32(&leaf, dirs, pages[0].dma_addr).is_err());
                h.directories().to_vec()
            }
            vm::Format::NvidiaTuringV2 => {
                let h = vm::turing_four_level(&leaf, dirs, table).unwrap();
                assert!(vm::turing_four_level(&leaf, dirs, dirs[0]).is_err());
                h.directories().to_vec()
            }
        };
        let present = dirs_image.iter().flatten().filter(|&&x| x != 0).count();
        assert_eq!(present, match format { vm::Format::AmdGmc10System => 3, vm::Format::IntelGen8Legacy32 => 1, vm::Format::NvidiaTuringV2 => 4 });
        pages[1].dma_addr = pages[0].dma_addr;
        assert_eq!(vm::build(format, base, &pages[..n]), Err(vm::Error::Aliased));
    }
});
