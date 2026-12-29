//! Generate a shared scene and its pixel-exact AGX software reference for the Vulkan test.
use aurora_gfx::agx::{
    buffers::{BufferDesc, BufferPool, Usage},
    render::{Area, Load, PassEncoder, SolidPipeline},
    resources::ImagePool,
    scene::{Layer, Scene},
    spirv::{Module, Stage},
    surface::{import_frame, Surface},
    Capabilities, Format, ImageDesc, SoftwareQueue,
};
use std::{fs, path::PathBuf};

fn main() {
    let dir = PathBuf::from(std::env::args_os().nth(1).expect("output directory"));
    for (name, stage) in [
        ("vert", Stage::Vertex),
        ("frag", Stage::Fragment),
        ("comp", Stage::Compute),
    ] {
        let shader =
            Module::parse(&fs::read(dir.join(format!("scene.{name}.spv"))).unwrap()).unwrap();
        assert!(shader.entry(stage, "main").is_some());
    }
    let mut surface = Surface::new(ImageDesc::new(64, 64, Format::Rgba8), 3, 256 * 1024).unwrap();
    for (frame, (w, h)) in [(64u32, 64u32), (96, 64)].into_iter().enumerate() {
        surface.resize(ImageDesc::new(w, h, Format::Rgba8)).unwrap();
        let (x, y) = (w - 7, h - 10);
        let vertices: Vec<u8> = [5, 6, x, 6, x, y, 5, y]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect();
        let indices: Vec<u8> = [0u32, 1, 2, 2, 3, 0]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect();
        let mut pool = BufferPool::new(56);
        let mut upload = |usage: Usage, data: &[u8]| {
            let b = pool
                .create(BufferDesc {
                    bytes: data.len(),
                    usage: usage.with(Usage::TRANSFER_DST),
                })
                .unwrap();
            pool.write(b, 0, data).unwrap();
            b
        };
        let v = upload(Usage::VERTEX, &vertices);
        let i = upload(Usage::INDEX, &indices);
        let mut p = PassEncoder::begin(
            Area::new(0, 0, w as usize, h as usize).unwrap(),
            Load::Clear(0),
        )
        .unwrap();
        let color = 0x259bdfu32;
        // Shade the same two triangles with four non-overlapping scissors.
        // This reference uses no texture sampling or GPU shader arithmetic.
        for (sx, dx) in [(0, 0), (w as i32 / 2 - 1, 0xff0000)] {
            for (sy, dy) in [(0, 0), (h as i32 / 2 - 2, 0x00ff00)] {
                let width = if sx == 0 {
                    w as i32 / 2 - 1
                } else {
                    w as i32 - sx
                };
                let height = if sy == 0 {
                    h as i32 / 2 - 2
                } else {
                    h as i32 - sy
                };
                p.set_scissor(Some((sx, sy, width, height))).unwrap();
                p.draw_indexed(SolidPipeline::OPAQUE, &pool, v, i, 0..6, color ^ dx ^ dy)
                    .unwrap();
            }
        }
        surface.acquire().present(&p.finish()).unwrap();
        let front = surface.front().unwrap();
        assert_eq!(front.serial, frame as u64 + 1);
        if std::env::args_os().nth(2).as_deref() == Some(std::ffi::OsStr::new("verify")) {
            let readback = fs::read(dir.join(format!("{frame}.readback"))).unwrap();
            let mut images = ImagePool::new(Capabilities::software(65536), 65536);
            let image = import_frame(&mut images, front.desc, &readback).unwrap();
            let mut scene = Scene::new(w, h);
            let mut change = scene.change().unwrap();
            change
                .add(Layer::new(&images, image, 0, 0).unwrap())
                .unwrap();
            change.commit(&images).unwrap();
            let mut canvas = aurora_gfx::Canvas::new(w as usize, h as usize, 0xff00ff);
            scene
                .draw(&mut SoftwareQueue::default(), &images, &mut canvas)
                .unwrap();
            for (at, (&actual, p)) in canvas
                .px
                .iter()
                .zip(front.pixels.chunks_exact(4))
                .enumerate()
            {
                let expected = u32::from_be_bytes([0, p[0], p[1], p[2]]);
                assert_eq!(actual, expected, "frame {frame} pixel {at}");
            }
            println!("AGX compositor matched {w}x{h}");
            continue;
        }
        let mut scene = Vec::new();
        for n in [w, h, color] {
            scene.extend(n.to_le_bytes());
        }
        scene.extend(vertices);
        scene.extend(indices);
        fs::write(dir.join(format!("{frame}.bin")), scene).unwrap();
        fs::write(dir.join(format!("{frame}.rgba")), front.pixels).unwrap();
    }
}
