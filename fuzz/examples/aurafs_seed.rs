//! Writes a small AuraFS image with a few files for the fs_image corpus.
use aurafs::{AuraFs, Cred, RamDisk};
fn main() {
    let out = std::env::args().nth(1).expect("output path");
    let mut fs = AuraFs::format(RamDisk::new(96), "Seed", 1, 1).unwrap();
    let k = &Cred::KERNEL;
    fs.make_dir(k, "/docs").unwrap();
    fs.write_file(k, "/docs/a.txt", b"hello aurora", false).unwrap();
    fs.write_file(k, "/big", &vec![7u8; 20000], false).unwrap();
    std::fs::write(out, fs.into_device().into_bytes()).unwrap();
}
