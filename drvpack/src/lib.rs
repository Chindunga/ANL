//! AuroraOS driver package metadata and device matching. The caller must
//! verify the signature over the filename and the entire body before parsing.
#![no_std]

pub mod life;
pub mod sleep;

pub const MAX_PACKAGE: u64 = 512 * 1024;

pub fn package_name(file: &str) -> Option<(&str, u32)> {
    let (name, version) = file.strip_suffix(".adp")?.rsplit_once('-')?;
    if name.is_empty() || name.len() > 24 || name.starts_with('-') ||
        !name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-') ||
        version.starts_with('0') || !version.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some((name, version.parse().ok()?))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Id { Subsystem(u16, u16, u16, u16), Exact(u16, u16), Compatible(u8, u8) }

#[derive(Clone, Copy)]
pub struct Device {
    pub vendor: u16, pub device: u16,
    pub subsystem: Option<(u16, u16)>,
    pub class: u8, pub subclass: u8,
}

#[derive(Clone, Copy)]
pub struct Manifest<'a> {
    pub name: &'a str,
    pub version: u32,
    pub id: Id,
    pub description: &'a str,
    pub elf: &'a [u8],
}

fn hex(s: &str, digits: usize) -> Option<u16> {
    if s.len() != digits || !s.bytes().all(|b| b.is_ascii_hexdigit()) { return None; }
    u16::from_str_radix(s, 16).ok()
}

pub fn parse<'a>(file: &'a str, body: &'a [u8]) -> Option<Manifest<'a>> {
    let (name, version) = package_name(file)?;
    let body = body.strip_prefix(b"AURDRV1\n")?;
    let end = body.iter().take(256).position(|&b| b == b'\n')?;
    let line = core::str::from_utf8(&body[..end]).ok()?;
    let (target, description) = line.split_once(' ')?;
    if description.is_empty() || description.chars().any(char::is_control) { return None; }
    let (base, sub) = target.split_once('/').map_or((target, None), |(base, sub)| (base, Some(sub)));
    let (a, b) = base.split_once(':')?;
    let id = if a == "class" {
        if sub.is_some() { return None; }
        let code = hex(b, 4)?;
        if code >> 8 != 3 { return None; } // display packages only in ABI v1
        Id::Compatible(3, code as u8)
    } else {
        let (v, d) = (hex(a, 4)?, hex(b, 4)?);
        if let Some(sub) = sub {
            let (sv, sd) = sub.split_once(':')?;
            let sv = hex(sv, 4)?;
            if matches!(sv, 0 | 0xffff) { return None; }
            Id::Subsystem(v, d, sv, hex(sd, 4)?)
        } else { Id::Exact(v, d) }
    };
    let elf = &body[end + 1..];
    // Full segment validation is done by the process loader before binding.
    if elf.len() < 64 || !elf.starts_with(b"\x7fELF\x02\x01\x01") || elf[18..20] != [62, 0] { return None; }
    Some(Manifest { name, version, id, description, elf })
}

/// Lower is better. Version is compared only after match specificity.
pub fn rank(id: Id, version: u32, dev: Device) -> Option<(u8, core::cmp::Reverse<u32>)> {
    // Compatible-class packages are display only; exact IDs may also name a network adapter.
    if !matches!((dev.class, id), (3, _) | (2, Id::Exact(..) | Id::Subsystem(..))) { return None; }
    let specificity = match id {
        Id::Subsystem(v, d, sv, sd) if (v, d) == (dev.vendor, dev.device) && dev.subsystem == Some((sv, sd)) => 0,
        Id::Exact(v, d) if (v, d) == (dev.vendor, dev.device) => 1,
        Id::Compatible(c, s) if (c, s) == (dev.class, dev.subclass) => 2,
        _ => return None,
    };
    Some((specificity, core::cmp::Reverse(version)))
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;

    #[test]
    fn filename_is_canonical() {
        assert_eq!(package_name("virtio-gpu-2.adp"), Some(("virtio-gpu", 2)));
        for name in ["../d-1.adp", "D-1.adp", "d-01.adp", "d-0.adp", "d-+1.adp", "d-4294967296.adp", ".adp"] {
            assert_eq!(package_name(name), None);
        }
    }

    #[test]
    fn manifest_is_bounded_and_validated() {
        let mut elf = [0; 64];
        elf[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
        elf[18] = 62;
        let mut body = b"AURDRV1\n1af4:1050 Virtio GPU\n".to_vec();
        body.extend_from_slice(&elf);
        let p = parse("virtio-gpu-1.adp", &body).unwrap();
        assert_eq!(p.id, Id::Exact(0x1af4, 0x1050));
        assert_eq!(p.version, 1);
        assert_eq!(p.elf, &elf);
        assert!(parse("virtio-gpu-1.adp", &body[..body.len() - 1]).is_none());
        assert!(parse("virtio-gpu-1.adp", b"AURDRV1\nclass:0200 Wrong class\n").is_none());
    }

    #[test]
    fn exact_before_compatible_then_newest() {
        let dev = Device { vendor: 0x1af4, device: 0x1050, subsystem: None, class: 3, subclass: 0x80 };
        let r = |id, ver| rank(id, ver, dev);
        let exact = Id::Exact(0x1af4, 0x1050);
        let compat = Id::Compatible(3, 0x80);
        assert!(r(exact, 1).unwrap() < r(compat, 99).unwrap());
        assert!(r(exact, 2).unwrap() < r(exact, 1).unwrap());
        assert_eq!(r(Id::Compatible(3, 0), 1), None);
        assert_eq!(r(Id::Exact(0x8086, 0x0412), 1), None);
        assert_eq!(rank(exact, 1, Device { class: 1, ..dev }), None);
    }

    #[test]
    fn qualified_match_cannot_fall_back_to_unqualified_hardware() {
        let mut elf = [0; 64];
        elf[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
        elf[18] = 62;
        let parse_target = |header: &[u8]| {
            let mut body = header.to_vec();
            body.extend_from_slice(&elf);
            parse("radeon-rv100-1.adp", &body).map(|p| p.id)
        };
        let qualified = parse_target(b"AURDRV1\n1002:5159/1af4:1100 Radeon RV100\n").unwrap();
        for header in [b"AURDRV1\n1002:5159/0000:0000 Bad\n".as_slice(),
            b"AURDRV1\n1002:5159/1af4 Bad\n", b"AURDRV1\nclass:0300/1af4:1100 Bad\n"] {
            assert_eq!(parse_target(header), None);
        }
        let dev = Device { vendor: 0x1002, device: 0x5159, subsystem: Some((0x1af4, 0x1100)), class: 3, subclass: 0 };
        assert!(rank(qualified, 1, dev).unwrap() < rank(Id::Exact(0x1002, 0x5159), 99, dev).unwrap());
        assert_eq!(rank(qualified, 1, Device { subsystem: None, ..dev }), None);
        assert_eq!(rank(qualified, 1, Device { subsystem: Some((0x1002, 0x1100)), ..dev }), None);
    }
}
