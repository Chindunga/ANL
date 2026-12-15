//! USB Video Class (UVC) descriptors: what a camera offers, read from its configuration descriptor.
//!
//! The USB host drivers include this with `#[path]` and call `summary` for a device with a video interface, so
//! the device list names a camera with its UVC version and the formats and frame sizes it offers. There is no
//! streaming yet (isochronous transfers and the probe/commit negotiation are not done): cameras are detected only.
//! Plain `core` and `alloc`, so it is unit-tested on the host (`rustc --test`).
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// One format and the frame sizes it offers, largest last.
#[derive(Debug, PartialEq, Eq)]
pub struct Format { pub name: &'static str, pub sizes: Vec<(u16, u16)>, pub fps: u32 }

/// The camera as its descriptors describe it.
#[derive(Debug, PartialEq, Eq)]
pub struct Camera { pub uvc: (u8, u8), pub formats: Vec<Format> }

fn descriptors(mut data: &[u8]) -> impl Iterator<Item = &[u8]> {
    core::iter::from_fn(move || {
        let len = usize::from(*data.first()?);
        if len < 2 || len > data.len() { data = &[]; return None; }
        let (item, rest) = data.split_at(len);
        data = rest;
        Some(item)
    })
}

/// The pixel format of an uncompressed-format GUID (its first four bytes are a FourCC).
fn fourcc(guid: &[u8]) -> &'static str {
    match &guid[..4] {
        b"YUY2" => "YUY2", b"NV12" => "NV12", b"M420" => "M420", b"I420" => "I420", b"UYVY" => "UYVY",
        b"Y800" | b"GREY" => "GREY", b"Y16 " => "Y16", b"RGBP" => "RGB565", b"BGR3" => "BGR24",
        _ => "uncompressed",
    }
}

/// Parses a configuration descriptor: None if it has no video control interface.
pub fn parse(config: &[u8]) -> Option<Camera> {
    let (mut iface_class, mut iface_sub) = (0u8, 0u8);
    let mut uvc = None;
    let mut formats: Vec<Format> = Vec::new();
    for d in descriptors(config) {
        match d[1] {
            4 if d.len() >= 9 => { iface_class = d[5]; iface_sub = d[6]; }
            // Class-specific interface descriptors (CS_INTERFACE).
            0x24 if iface_class == 0x0E && d.len() >= 3 => match (iface_sub, d[2]) {
                // VC_HEADER: bcdUVC.
                (1, 0x01) if d.len() >= 5 => uvc = Some((d[4], d[3])),
                // VS_FORMAT_UNCOMPRESSED (GUID at 5), VS_FORMAT_MJPEG, VS_FORMAT_FRAME_BASED (GUID at 5).
                (2, 0x04) if d.len() >= 21 => formats.push(Format { name: fourcc(&d[5..21]), sizes: Vec::new(), fps: 0 }),
                (2, 0x06) => formats.push(Format { name: "MJPEG", sizes: Vec::new(), fps: 0 }),
                (2, 0x10) if d.len() >= 21 => formats.push(Format { name: if &d[5..9] == b"H264" { "H.264" } else { "frame-based" }, sizes: Vec::new(), fps: 0 }),
                // Frame descriptors of the last format: width, height, default frame interval (100 ns units).
                (2, 0x05 | 0x07 | 0x11) if d.len() >= 26 => {
                    let Some(f) = formats.last_mut() else { continue };
                    let (w, h) = (u16::from_le_bytes([d[5], d[6]]), u16::from_le_bytes([d[7], d[8]]));
                    let at = if d[2] == 0x11 { 17 } else { 21 };
                    let interval = u32::from_le_bytes([d[at], d[at + 1], d[at + 2], d[at + 3]]);
                    if w > 0 && h > 0 && f.sizes.len() < 32 && !f.sizes.contains(&(w, h)) { f.sizes.push((w, h)); }
                    if interval > 0 { f.fps = f.fps.max(10_000_000 / interval); }
                }
                _ => {}
            },
            _ => {}
        }
    }
    let uvc = uvc?;
    for f in formats.iter_mut() { f.sizes.sort_unstable_by_key(|s| s.0 as u32 * s.1 as u32); }
    Some(Camera { uvc, formats })
}

/// One line for the device list: `UVC 1.10 camera: YUY2 640x480..1280x720 @30, MJPEG ...; detected only`.
pub fn summary(config: &[u8]) -> Option<String> {
    let c = parse(config)?;
    let mut s = format!("UVC {}.{:02x} camera", c.uvc.0, c.uvc.1);
    let parts: Vec<String> = c.formats.iter().take(4).map(|f| {
        let sizes = match (f.sizes.first(), f.sizes.last()) {
            (Some(a), Some(b)) if a != b => format!(" {}x{}..{}x{}", a.0, a.1, b.0, b.1),
            (Some(a), _) => format!(" {}x{}", a.0, a.1),
            _ => String::new(),
        };
        format!("{}{}{}", f.name, sizes, if f.fps > 0 { format!(" @{}", f.fps) } else { String::new() })
    }).collect();
    if !parts.is_empty() { s.push_str(": "); s.push_str(&parts.join(", ")); }
    s.push_str("; detected only, no video streaming yet");
    Some(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A camera like most built-in webcams: video control (UVC 1.10), then streaming with YUY2 at two sizes
    /// and MJPEG at one.
    fn webcam() -> Vec<u8> {
        let mut c = alloc::vec![9, 2, 0, 0, 2, 1, 0, 0x80, 250];
        c.extend([8, 0x0B, 0, 2, 0x0E, 3, 0, 0]); // interface association
        c.extend([9, 4, 0, 0, 1, 0x0E, 1, 0, 0]); // video control
        c.extend([13, 0x24, 1, 0x10, 0x01, 0x40, 0, 0x80, 0x8D, 0x5B, 0, 1, 1]); // VC_HEADER bcdUVC 1.10
        c.extend([9, 4, 1, 0, 0, 0x0E, 2, 0, 0]); // video streaming
        let mut fmt = alloc::vec![27, 0x24, 0x04, 1, 2];
        fmt.extend(b"YUY2"); fmt.extend([0, 0, 0x10, 0, 0x80, 0, 0, 0xAA, 0, 0x38, 0x9B, 0x71]);
        fmt.extend([16, 1, 0, 0, 0, 0]);
        c.extend(fmt);
        for (w, h) in [(1280u16, 720u16), (640, 480)] {
            let mut f = alloc::vec![30, 0x24, 0x05, 1, 0];
            f.extend(w.to_le_bytes()); f.extend(h.to_le_bytes());
            f.extend([0u8; 12]);
            f.extend(333_333u32.to_le_bytes()); // 30 fps
            f.extend([1]); f.extend(333_333u32.to_le_bytes());
            c.extend(f);
        }
        c.extend([11, 0x24, 0x06, 2, 1, 0, 1, 0, 0, 0, 0]); // MJPEG
        let mut f = alloc::vec![30, 0x24, 0x07, 1, 0];
        f.extend(1920u16.to_le_bytes()); f.extend(1080u16.to_le_bytes());
        f.extend([0u8; 12]); f.extend(666_666u32.to_le_bytes()); f.extend([1]); f.extend(666_666u32.to_le_bytes());
        c.extend(f);
        let n = c.len() as u16;
        c[2..4].copy_from_slice(&n.to_le_bytes());
        c
    }

    #[test]
    fn webcam_formats_sizes_and_rates() {
        let cam = parse(&webcam()).unwrap();
        assert_eq!(cam.uvc, (1, 0x10));
        assert_eq!(cam.formats.len(), 2);
        assert_eq!(cam.formats[0], Format { name: "YUY2", sizes: alloc::vec![(640, 480), (1280, 720)], fps: 30 });
        assert_eq!(cam.formats[1], Format { name: "MJPEG", sizes: alloc::vec![(1920, 1080)], fps: 15 });
        assert_eq!(summary(&webcam()).unwrap(),
            "UVC 1.10 camera: YUY2 640x480..1280x720 @30, MJPEG 1920x1080 @15; detected only, no video streaming yet");
    }

    #[test]
    fn not_a_camera_and_broken_descriptors() {
        let kbd = [9u8, 2, 34, 0, 1, 1, 0, 0xA0, 50, 9, 4, 0, 0, 1, 3, 1, 1, 0];
        assert_eq!(parse(&kbd), None);
        let mut cam = webcam();
        // A descriptor whose length runs past the end stops the walk; nothing panics.
        let n = cam.len();
        cam[n - 30] = 200;
        assert!(parse(&cam).is_some());
        for cut in 0..cam.len() { let _ = parse(&cam[..cut]); }
        // A frame before any format is ignored.
        let mut stray = alloc::vec![9u8, 4, 0, 0, 0, 0x0E, 1, 0, 0, 5, 0x24, 1, 0x00, 0x01, 9, 4, 1, 0, 0, 0x0E, 2, 0, 0];
        stray.extend([30, 0x24, 0x05, 1, 0, 0x80, 2, 0xE0, 1]); stray.extend([0u8; 21]);
        assert_eq!(parse(&stray), Some(Camera { uvc: (1, 0), formats: Vec::new() }));
    }
}
