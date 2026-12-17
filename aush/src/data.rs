//! Data formats built on open-source crates: gzip (RFC 1952) with
//! `miniz_oxide` DEFLATE and `crc32fast`, and SHA-256 digests from RustCrypto
//! `sha2`. Output is byte-compatible with `gzip`/`gunzip`/`sha256sum`.
use alloc::string::String;
#[cfg(feature = "formats")]
use alloc::vec::Vec;
use sha2::{Digest, Sha256};

#[cfg(feature = "formats")]
/// Largest file `unpack` will expand (protects the kernel heap).
pub const MAX_UNPACKED: usize = 32 << 20;

#[cfg(feature = "formats")]
/// Wraps `data` in a gzip member. `name` goes into the FNAME field.
pub fn gzip(data: &[u8], name: &str, mtime: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() / 2 + 64);
    out.extend_from_slice(&[0x1f, 0x8b, 8, 0x08]); // magic, DEFLATE, FNAME
    out.extend_from_slice(&mtime.to_le_bytes());
    out.extend_from_slice(&[0, 3]); // XFL, OS = Unix
    out.extend(name.bytes().filter(|&b| b != 0));
    out.push(0);
    out.extend_from_slice(&miniz_oxide::deflate::compress_to_vec(data, 6));
    out.extend_from_slice(&crc32fast::hash(data).to_le_bytes());
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out
}

#[cfg(feature = "formats")]
/// Unpacks one gzip member, checking the CRC-32 and length trailer.
/// Returns the data and the stored file name, if any.
pub fn gunzip(gz: &[u8]) -> Result<(Vec<u8>, Option<String>), &'static str> {
    if gz.len() < 18 || gz[0] != 0x1f || gz[1] != 0x8b { return Err("not a gzip file"); }
    if gz[2] != 8 { return Err("unsupported compression method"); }
    let flg = gz[3];
    let mut i = 10;
    if flg & 0x04 != 0 { // FEXTRA
        let n = *gz.get(i).ok_or("truncated")? as usize | (*gz.get(i + 1).ok_or("truncated")? as usize) << 8;
        i += 2 + n;
    }
    let mut name = None;
    if flg & 0x08 != 0 { // FNAME
        let end = gz[i..].iter().position(|&b| b == 0).ok_or("truncated")?;
        name = Some(String::from_utf8_lossy(&gz[i..i + end]).into_owned());
        i += end + 1;
    }
    if flg & 0x10 != 0 { let end = gz[i..].iter().position(|&b| b == 0).ok_or("truncated")?; i += end + 1; } // FCOMMENT
    if flg & 0x02 != 0 { i += 2; } // FHCRC
    if i + 8 > gz.len() { return Err("truncated"); }
    let body = &gz[i..gz.len() - 8];
    let t = &gz[gz.len() - 8..];
    let crc = u32::from_le_bytes([t[0], t[1], t[2], t[3]]);
    let size = u32::from_le_bytes([t[4], t[5], t[6], t[7]]) as usize;
    if size > MAX_UNPACKED { return Err("unpacked size exceeds the 32 MiB limit"); }
    let data = miniz_oxide::inflate::decompress_to_vec_with_limit(body, MAX_UNPACKED).map_err(|_| "corrupt DEFLATE data")?;
    if data.len() != size & 0xFFFF_FFFF || crc32fast::hash(&data) != crc { return Err("checksum mismatch (CRC-32)"); }
    Ok((data, name))
}

pub fn sha256_hex(data: &[u8]) -> String { crate::users::hex(&Sha256::digest(data)) }

#[cfg(all(test, feature = "formats"))]
mod tests {
    use super::*;
    #[test]
    fn gzip_roundtrip_and_crc() {
        let text = b"AuroraOS packs files with miniz_oxide. ".repeat(50);
        let gz = gzip(&text, "notes.txt", 0);
        assert!(gz.len() < text.len() / 4);
        let (back, name) = gunzip(&gz).unwrap();
        assert_eq!(back, text);
        assert_eq!(name.as_deref(), Some("notes.txt"));
        let mut bad = gz.clone(); let n = bad.len(); bad[n - 6] ^= 1;
        assert!(gunzip(&bad).is_err());
    }
    #[test]
    fn sha256_known_answer() {
        assert_eq!(sha256_hex(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    }
}
