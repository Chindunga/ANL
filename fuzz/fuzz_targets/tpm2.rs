//! Replies from a TPM (a malicious or broken chip must not crash the kernel): every command the kernel
//! sends, answered with fuzzer bytes, and the attestation parser.
#![no_main]
use aurora_tpm2::{self as t, Error, Transport};
use libfuzzer_sys::fuzz_target;

struct Replies<'a>(&'a [u8]);
impl Transport for Replies<'_> {
    fn exec(&mut self, _cmd: &[u8]) -> Result<Vec<u8>, Error> {
        if self.0.len() < 2 { return Err(Error::Io("no more replies")); }
        let n = (u16::from_le_bytes([self.0[0], self.0[1]]) as usize).min(self.0.len() - 2);
        let (r, rest) = self.0[2..].split_at(n);
        self.0 = rest;
        Ok(r.to_vec())
    }
}

fuzz_target!(|data: &[u8]| {
    let _ = t::parse_attest(data);
    let mut r = Replies(data);
    let _ = t::startup(&mut r);
    let _ = t::pcr_extend(&mut r, 9, &[1; 32]);
    let _ = t::pcr_read(&mut r, &[0, 1, 2, 3, 4, 5, 6, 7, 9, 10]);
    if let Ok(ak) = t::create_ak(&mut r) {
        let _ = t::quote(&mut r, &ak, b"nonce", &[9, 10]);
        let _ = t::flush(&mut r, ak.handle);
    }
});
