//! Reproducible software-renderer captures. Only synthetic test data is used.
//! Set AURORA_CAPTURE_DIR to an absolute output directory to save P6 files.
mod common;
use aurora_gfx::{App, Desktop, Event, Key};
use aurora_gfx::provider::{Found, Item, Provider, Run, TaskSnapshot, GraphicsActivity, TaskRow, SurfaceUsage, HardwareSnapshot};
use std::io::Write;

#[derive(Default)]
struct Fixtures { tick: u64, bytes: u64 }

impl Provider for Fixtures {
    fn user_name(&self) -> String { "alice".into() }
    fn is_admin(&self) -> bool { false }
    fn home(&self) -> String { "/home/alice".into() }
    fn prompt(&self) -> String { "$".into() }
    fn secret_at(&self, l: &str) -> Option<usize> { l.strip_prefix("become admin ").filter(|r| !r.is_empty()).map(|_| 13) }
    fn list(&mut self, _: &str) -> Result<Vec<Item>, String> { Ok(Vec::new()) }
    fn read_text(&mut self, _: &str) -> Result<String, String> { Err("no".into()) }
    fn is_dir(&mut self, _: &str) -> Option<bool> { None }
    fn search(&mut self, _: &str, _: usize) -> Vec<Found> { Vec::new() }
    fn run(&mut self, _: &str) -> Run { Run::default() }
    fn free_text(&mut self) -> String { String::new() }
    fn sphere_note(&mut self, _: &str) -> String { String::new() }
    fn about(&mut self) -> Vec<(String, String)> { Vec::new() }
    fn complete(&self, _: &str) -> Vec<String> { Vec::new() }
    fn task_snapshot(&mut self) -> TaskSnapshot {
        let t = self.tick;
        let wave = |n: u64| ((t * n) % 192).abs_diff(96) / 4;
        let frames = 60 - wave(5);
        let names = ["Canvas", "Terminal", "Files", "Video player", "Editor", "Settings", "Clock", "Gallery"];
        let processes = names.iter().enumerate().map(|(i, name)| {
            let k = i as u64 + 1;
            TaskRow {
                pid: 21+i as u32, name: (*name).into(), owner: "alice".into(), state: "Ready",
                cpu_ms: t*10*k, pages: 2048*k, files: t*k*32768, net: t*k*1024, can_end: false,
                surfaces: SurfaceUsage { buffers: k*524288, commits: t*k, copied: t*k*262144 },
            }
        }).collect();
        TaskSnapshot {
            system_cpu: Some(12.0 + wave(7) as f32), workers: 3,
            ram_used: (3400 + t*3)<<20, ram_total: 8<<30,
            heap_used: 24<<20, heap_total: 128<<20,
            disk_busy: Some(wave(3) as f32), disk_rates: Some((wave(3)<<19, wave(7)<<17)),
            graphics: if t > 240 { GraphicsActivity::default() } else { GraphicsActivity {
                frames: Some(frames), presented: Some(frames*98304), device: Some(wave(2)<<18),
                layers: Some(wave(6)<<17), submits: Some(frames*2), transfers: Some(10+wave(7)),
                framebuffer: Some(self.bytes), backing: Some(12<<20),
                submit_wait: Some(wave(3) + if t % 76 < 4 { 30 } else { 0 }),
                transfer_wait: (!(120..144).contains(&t)).then_some(wave(5)/2), driver: true, virgl_layers: true,
            } },
            hardware: Some(HardwareSnapshot { cpu_model: "Aurora test system".into(), pci_functions: 9,
                usb_devices: 2, audio_ready: true, ethernet: Some((Some(1000), 402, 218)) }),
            processes, ..Default::default()
        }
    }
}

fn capture(d: &mut Desktop, name: &str) {
    let cv = d.render();
    assert_eq!(cv.px.len(), cv.pw * cv.ph);
    assert!(cv.px.iter().any(|&pixel| pixel != cv.px[0]));
    if let Some(dir) = std::env::var_os("AURORA_CAPTURE_DIR") {
        let dir = std::path::PathBuf::from(dir);
        assert!(dir.is_absolute());
        std::fs::create_dir_all(&dir).unwrap();
        let mut out = Vec::with_capacity(32 + cv.px.len()*3);
        write!(out, "P6\n{} {}\n255\n", cv.pw, cv.ph).unwrap();
        for &p in &cv.px { out.extend_from_slice(&[(p>>16) as u8, (p>>8) as u8, p as u8]); }
        std::fs::write(dir.join(format!("{name}.ppm")), out).unwrap();
    }
}

#[test]
fn renderer_gallery() {
    for (w,h,dark,tag) in [(1280,800,false,"light"), (1280,800,true,"dark"), (640,480,false,"compact")] {
        let mut p = Fixtures { tick: 0, bytes: (w*h*4) as u64 };
        let mut d = Desktop::new(w, h, common::fonts(), &mut p, Vec::new(), "08:30".into());
        d.dark = dark;
        if tag != "compact" {
            d.ensure_open(App::Files, &mut p);
            d.ensure_open(App::Terminal, &mut p);
            d.tick(1000, &mut p);
            capture(&mut d, &format!("desktop-{tag}"));
            let original = d.back().px.clone();
            d.handle(Event::Pointer { x: 517, y: 754 }, &mut p);
            capture(&mut d, &format!("dock-{tag}"));
            assert!(d.back().px != original);
            d.handle(Event::Pointer { x: 640, y: 400 }, &mut p);
            d.render();
            assert!(d.back().px == original, "hover should repaint cleanly");
        }
        d.handle(Event::Key(Key::TaskManager), &mut p);
        for sample in 1..=240 {
            p.tick = sample;
            d.tick(1000 + sample*250, &mut p);
        }
        capture(&mut d, &format!("windows-{tag}"));
        if tag == "compact" {
            // Cold first composition, no intervening desktop render. Both live
            // panes must contain actual window pixels inside the letterbox.
            for x in [171, 468] {
                let pixels = &d.back().px;
                let center = pixels[195*w + x];
                assert!((164..223).any(|y| pixels[y*w+x] != center), "blank preview at {x}");
            }
        }
        d.handle(Event::Key(Key::SwitchTab(false)), &mut p);
        capture(&mut d, &format!("cpu-{tag}"));
        d.handle(Event::Key(Key::Down), &mut p);
        capture(&mut d, &format!("io-{tag}"));
        d.handle(Event::Key(Key::Char('g')), &mut p);
        capture(&mut d, &format!("processes-{tag}"));
        d.handle(Event::Key(Key::SwitchTab(false)), &mut p);
        capture(&mut d, &format!("performance-{tag}"));
        let overview = d.back().px.clone();
        d.handle(Event::Key(Key::Char('g')), &mut p);
        capture(&mut d, &format!("gpu-{tag}"));
        assert!(d.back().px != overview);
        d.handle(Event::Key(Key::Escape), &mut p);
        d.render();
        assert!(d.back().px == overview, "overview must repaint exactly after GPU detail: {tag}");
        if tag == "dark" {
            d.handle(Event::Key(Key::Char('g')), &mut p);
            {
                // Synthetic gallery updates, not scanout or real frame intervals.
                d.render();
                let mut elapsed = Vec::with_capacity(60);
                for sample in 241..=300 {
                    p.tick = sample;
                    let start = std::time::Instant::now();
                    d.tick(1000 + sample*250, &mut p);
                    std::hint::black_box(d.render());
                    elapsed.push(start.elapsed().as_micros());
                }
                elapsed.sort_unstable();
                println!("GPU monitor host tick+render (60 updates, us) p50={} p95={} max={}",
                         elapsed[29], elapsed[56], elapsed[59]);
            }
            p.tick = 484;
            d.tick(122000, &mut p);
            capture(&mut d, "gpu-unavailable");
        }
    }
}
