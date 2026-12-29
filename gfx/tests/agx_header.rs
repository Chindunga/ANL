//! `gfx/include/agx.h` says the same as `agx::abi`: a C11 and a C++11 program that include it are built with every warning
//! an error, and what they make of the descriptor (its bytes, right and wrong ones) is read here.
use aurora_gfx::agx::{abi::{self, ImageDescV1}, colors::{Alpha, ColorInfo, Encoding}, Format, ImageDesc};
use std::process::Command;

/// Prints the constants, the places of the fields, and descriptors as bytes: one good one, then one wrong thing at a time.
const PROGRAM: &str = r#"
#include "agx.h"
#include <stddef.h>
#include <stdio.h>
static void bytes(const agx_image_desc_v1 *d) {
    const unsigned char *p = (const unsigned char *)d;
    size_t i;
    for (i = 0; i < sizeof *d; i++) printf("%02x", (unsigned)p[i]);
    printf("\n");
}
int main(void) {
    const agx_image_desc_v1 good = { (uint32_t)sizeof(agx_image_desc_v1), 640, 480, AGX_FORMAT_BGRA8, 0 };
    agx_image_desc_v1 d = good;
    printf("%lu %lu %lu %lu %lu\n", (unsigned long)AGX_API_VERSION, (unsigned long)AGX_FORMAT_RGBA8, (unsigned long)AGX_FORMAT_BGRA8,
        (unsigned long)AGX_COLOR_LINEAR, (unsigned long)AGX_COLOR_OPAQUE);
    printf("%u %u %u %u %u %u\n", (unsigned)sizeof d, (unsigned)offsetof(agx_image_desc_v1, struct_size), (unsigned)offsetof(agx_image_desc_v1, width),
        (unsigned)offsetof(agx_image_desc_v1, height), (unsigned)offsetof(agx_image_desc_v1, format), (unsigned)offsetof(agx_image_desc_v1, color));
    bytes(&d);
    d = good; d.struct_size = 0; bytes(&d);
    d = good; d.struct_size = 24; bytes(&d);
    d = good; d.format = 0; bytes(&d);
    d = good; d.format = UINT32_C(0xFFFFFFFF); bytes(&d);
    d = good; d.color = 4; bytes(&d);
    d = good; d.color = AGX_COLOR_LINEAR | AGX_COLOR_OPAQUE; bytes(&d);
    return 0;
}
"#;

fn descriptor(line: &str) -> ImageDescV1 {
    let b: Vec<u8> = (0..line.len() / 2).map(|i| u8::from_str_radix(&line[2 * i..2 * i + 2], 16).unwrap()).collect();
    assert_eq!(b.len(), size_of::<ImageDescV1>());
    let v = |i: usize| u32::from_ne_bytes(b[4 * i..4 * i + 4].try_into().unwrap());
    ImageDescV1 { struct_size: v(0), width: v(1), height: v(2), format: v(3), color: v(4) }
}

#[test]
fn c_and_cpp_see_the_same_descriptor() {
    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("agx-header");
    std::fs::create_dir_all(&dir).unwrap();
    let include = concat!(env!("CARGO_MANIFEST_DIR"), "/include");
    for (compiler, language, file) in [("cc", "c11", "header.c"), ("c++", "c++11", "header.cpp")] {
        let (source, program) = (dir.join(file), dir.join(language));
        std::fs::write(&source, PROGRAM).unwrap();
        let built = Command::new(compiler).args([&format!("-std={language}"), "-Wall", "-Wextra", "-Wpedantic", "-Werror", "-I", include, "-o"]).arg(&program).arg(&source).output();
        // A computer without a compiler for C can still run the other tests; GitHub's checks must have one.
        let built = match built {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && std::env::var_os("CI").is_none() => { eprintln!("no {compiler}: {language} not checked"); continue; }
            b => b.unwrap(),
        };
        assert!(built.status.success(), "{compiler}: {}", String::from_utf8_lossy(&built.stderr));
        let out = String::from_utf8(Command::new(&program).output().unwrap().stdout).unwrap();
        let mut lines = out.lines();
        assert_eq!(lines.next(), Some(&*format!("{} {} {} {} {}", abi::VERSION, abi::FORMAT_RGBA8, abi::FORMAT_BGRA8, abi::COLOR_LINEAR, abi::COLOR_OPAQUE)));
        use std::mem::offset_of;
        assert_eq!(lines.next(), Some(&*format!("{} {} {} {} {} {}", size_of::<ImageDescV1>(), offset_of!(ImageDescV1, struct_size), offset_of!(ImageDescV1, width),
            offset_of!(ImageDescV1, height), offset_of!(ImageDescV1, format), offset_of!(ImageDescV1, color))));
        let got: Vec<_> = lines.map(|l| ImageDesc::try_from(descriptor(l))).collect();
        assert_eq!(got, [Ok(ImageDesc::new(640, 480, Format::Bgra8)), Err(abi::Error::Size), Err(abi::Error::Size), Err(abi::Error::Format), Err(abi::Error::Format), Err(abi::Error::Color),
            Ok(ImageDesc::new(640, 480, Format::Bgra8).with(ColorInfo { encoding: Encoding::Linear, alpha: Alpha::Opaque }))]);
    }
}
