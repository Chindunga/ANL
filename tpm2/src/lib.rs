//! TPM 2.0 commands for measured boot and attestation, independent of how bytes reach the TPM (TIS or CRB in
//! the kernel, a socket to swtpm in host tests).
//!
//! Only what AuroraOS uses: `PCR_Extend` and `PCR_Read` (SHA-256 bank), a restricted ECDSA P-256 signing
//! key made from the endorsement seed with `CreatePrimary` (the same key on every boot of one TPM), `Quote`
//! and `FlushContext`. Byte layouts follow the TPM 2.0 Library, Part 3.
#![no_std]
extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

pub const ST_NO_SESSIONS: u16 = 0x8001;
pub const ST_SESSIONS: u16 = 0x8002;
pub const CC_PCR_EXTEND: u32 = 0x182;
pub const CC_PCR_READ: u32 = 0x17E;
pub const CC_CREATE_PRIMARY: u32 = 0x131;
pub const CC_QUOTE: u32 = 0x158;
pub const CC_FLUSH_CONTEXT: u32 = 0x165;
pub const CC_STARTUP: u32 = 0x144;
pub const CC_GET_RANDOM: u32 = 0x17B;
pub const RS_PW: u32 = 0x4000_0009;
pub const RH_ENDORSEMENT: u32 = 0x4000_000B;
pub const ALG_SHA256: u16 = 0x000B;
pub const ALG_ECC: u16 = 0x0023;
pub const ALG_ECDSA: u16 = 0x0018;
pub const ALG_NULL: u16 = 0x0010;
pub const ECC_NIST_P256: u16 = 0x0003;
/// `TPM_RC_INITIALIZE`: Startup was already done (by the firmware).
pub const RC_INITIALIZE: u32 = 0x100;
/// `TPM_GENERATED_VALUE`, the magic at the start of every attestation structure.
pub const GENERATED: u32 = 0xFF54_4347;
pub const ST_ATTEST_QUOTE: u16 = 0x8018;

/// The attestation key's attributes: fixedTPM, fixedParent, sensitiveDataOrigin, userWithAuth, restricted, sign.
pub const AK_ATTRIBUTES: u32 = (1 << 1) | (1 << 4) | (1 << 5) | (1 << 6) | (1 << 16) | (1 << 18);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// The TPM answered with this response code.
    Rc(u32),
    /// The answer was too short or malformed.
    Malformed,
    /// The transport failed (timeout, no TPM).
    Io(&'static str),
}

/// Something that carries one command to the TPM and brings back its answer.
pub trait Transport { fn exec(&mut self, cmd: &[u8]) -> Result<Vec<u8>, Error>; }

struct W(Vec<u8>);
impl W {
    fn u8(&mut self, v: u8) -> &mut Self { self.0.push(v); self }
    fn u16(&mut self, v: u16) -> &mut Self { self.0.extend_from_slice(&v.to_be_bytes()); self }
    fn u32(&mut self, v: u32) -> &mut Self { self.0.extend_from_slice(&v.to_be_bytes()); self }
    fn b(&mut self, v: &[u8]) -> &mut Self { self.0.extend_from_slice(v); self }
    fn tpm2b(&mut self, v: &[u8]) -> &mut Self { self.u16(v.len() as u16).b(v) }
}

/// A command: header, handles, the empty-password authorization area when `auth`, then parameters.
fn command(cc: u32, handles: &[u32], auth: bool, params: &[u8]) -> Vec<u8> {
    let mut w = W(Vec::new());
    w.u16(if auth { ST_SESSIONS } else { ST_NO_SESSIONS }).u32(0).u32(cc);
    for h in handles { w.u32(*h); }
    if auth { w.u32(9).u32(RS_PW).u16(0).u8(0).u16(0); }
    w.b(params);
    let n = w.0.len() as u32;
    w.0[2..6].copy_from_slice(&n.to_be_bytes());
    w.0
}

/// A reader over a response.
pub struct R<'a> { b: &'a [u8], at: usize }
impl<'a> R<'a> {
    pub fn new(b: &'a [u8]) -> Self { R { b, at: 0 } }
    pub fn take(&mut self, n: usize) -> Result<&'a [u8], Error> {
        let s = self.b.get(self.at..self.at + n).ok_or(Error::Malformed)?;
        self.at += n;
        Ok(s)
    }
    pub fn u8(&mut self) -> Result<u8, Error> { Ok(self.take(1)?[0]) }
    pub fn u16(&mut self) -> Result<u16, Error> { Ok(u16::from_be_bytes(self.take(2)?.try_into().unwrap())) }
    pub fn u32(&mut self) -> Result<u32, Error> { Ok(u32::from_be_bytes(self.take(4)?.try_into().unwrap())) }
    pub fn u64(&mut self) -> Result<u64, Error> { Ok(u64::from_be_bytes(self.take(8)?.try_into().unwrap())) }
    pub fn tpm2b(&mut self) -> Result<&'a [u8], Error> { let n = self.u16()? as usize; self.take(n) }
    pub fn rest(&self) -> &'a [u8] { &self.b[self.at.min(self.b.len())..] }
}

/// Runs a command; returns the response after its 10-byte header, or the TPM's error.
fn run(t: &mut dyn Transport, cmd: &[u8]) -> Result<Vec<u8>, Error> {
    // RETRY, YIELDED and TESTING ask for the same command again.
    let mut r = t.exec(cmd)?;
    for _ in 0..50 {
        let rc = if r.len() >= 10 { u32::from_be_bytes(r[6..10].try_into().unwrap()) } else { 0 };
        if !matches!(rc, 0x922 | 0x908 | 0x90A) { break; }
        r = t.exec(cmd)?;
    }
    if r.len() < 10 { return Err(Error::Malformed); }
    let size = u32::from_be_bytes(r[2..6].try_into().unwrap()) as usize;
    let rc = u32::from_be_bytes(r[6..10].try_into().unwrap());
    if rc != 0 { return Err(Error::Rc(rc)); }
    if size != r.len() { return Err(Error::Malformed); }
    Ok(r[10..].to_vec())
}

/// A selection of SHA-256 PCRs (0 to 23) as a `TPML_PCR_SELECTION`.
pub fn selection(pcrs: &[u8]) -> Vec<u8> {
    let mut bits = [0u8; 3];
    for p in pcrs { bits[(*p / 8) as usize] |= 1 << (p % 8); }
    let mut w = W(Vec::new());
    w.u32(1).u16(ALG_SHA256).u8(3).b(&bits);
    w.0
}

/// `TPM2_Startup(CLEAR)`; a TPM the firmware already started is fine.
pub fn startup(t: &mut dyn Transport) -> Result<(), Error> {
    match run(t, &command(CC_STARTUP, &[], false, &0u16.to_be_bytes())) { Ok(_) | Err(Error::Rc(RC_INITIALIZE)) => Ok(()), Err(e) => Err(e) }
}

/// Extends SHA-256 PCR `pcr` with `digest`.
pub fn pcr_extend(t: &mut dyn Transport, pcr: u8, digest: &[u8; 32]) -> Result<(), Error> {
    let mut p = W(Vec::new());
    p.u32(1).u16(ALG_SHA256).b(digest);
    run(t, &command(CC_PCR_EXTEND, &[pcr as u32], true, &p.0)).map(|_| ())
}

/// Reads SHA-256 PCRs, in ascending order (the TPM gives at most 8 per call, so this asks as often as needed).
pub fn pcr_read(t: &mut dyn Transport, pcrs: &[u8]) -> Result<Vec<(u8, [u8; 32])>, Error> {
    let mut want: Vec<u8> = pcrs.to_vec();
    want.sort_unstable();
    want.dedup();
    let mut out = Vec::new();
    for chunk in want.chunks(8) {
        let r = run(t, &command(CC_PCR_READ, &[], false, &selection(chunk)))?;
        let mut r = R::new(&r);
        let _counter = r.u32()?;
        // The selection the TPM actually read, then the digests in that order.
        let n = r.u32()?;
        let mut got = Vec::new();
        for _ in 0..n {
            let _alg = r.u16()?;
            let size = r.u8()? as usize;
            let bits = r.take(size)?;
            for (i, b) in bits.iter().enumerate() { for k in 0..8 { if b & (1 << k) != 0 { got.push((i * 8 + k) as u8); } } }
        }
        let count = r.u32()? as usize;
        if count != got.len() { return Err(Error::Malformed); }
        for p in got { out.push((p, r.tpm2b()?.try_into().map_err(|_| Error::Malformed)?)); }
    }
    Ok(out)
}

/// The template of the attestation key: a restricted ECDSA P-256 signing key, SHA-256 throughout.
pub fn ak_template() -> Vec<u8> {
    let mut w = W(Vec::new());
    w.u16(ALG_ECC).u16(ALG_SHA256).u32(AK_ATTRIBUTES).tpm2b(&[])
        .u16(ALG_NULL)                    // symmetric: none
        .u16(ALG_ECDSA).u16(ALG_SHA256)   // scheme
        .u16(ECC_NIST_P256)
        .u16(ALG_NULL)                    // kdf
        .tpm2b(&[]).tpm2b(&[]);           // unique x, y
    w.0
}

/// The attestation key, loaded: its handle and its public area as a `TPM2B_PUBLIC` (what verifiers take).
pub struct Ak { pub handle: u32, pub public: Vec<u8> }

/// Makes the attestation key from the endorsement seed. The same TPM always gives the same key.
pub fn create_ak(t: &mut dyn Transport) -> Result<Ak, Error> {
    let tpl = ak_template();
    let mut p = W(Vec::new());
    p.u16(4).u16(0).u16(0);               // TPM2B_SENSITIVE_CREATE: no auth, no data
    p.tpm2b(&tpl);                         // TPM2B_PUBLIC
    p.tpm2b(&[]);                          // outsideInfo
    p.u32(0);                              // creationPCR: none
    let r = run(t, &command(CC_CREATE_PRIMARY, &[RH_ENDORSEMENT], true, &p.0))?;
    let mut r = R::new(&r);
    let handle = r.u32()?;
    let _param_size = r.u32()?;
    let public = r.tpm2b()?;
    let mut tpm2b = Vec::with_capacity(public.len() + 2);
    tpm2b.extend_from_slice(&(public.len() as u16).to_be_bytes());
    tpm2b.extend_from_slice(public);
    Ok(Ak { handle, public: tpm2b })
}

pub fn flush(t: &mut dyn Transport, handle: u32) -> Result<(), Error> {
    run(t, &command(CC_FLUSH_CONTEXT, &[], false, &handle.to_be_bytes())).map(|_| ())
}

/// A quote: the signed `TPMS_ATTEST` and its `TPMT_SIGNATURE`, as the TPM gave them.
pub struct Quote { pub attest: Vec<u8>, pub signature: Vec<u8> }

/// Quotes SHA-256 PCRs `pcrs` with `nonce` (at most 32 bytes) using the attestation key.
pub fn quote(t: &mut dyn Transport, ak: &Ak, nonce: &[u8], pcrs: &[u8]) -> Result<Quote, Error> {
    if nonce.len() > 32 { return Err(Error::Io("a nonce is at most 32 bytes")); }
    let mut p = W(Vec::new());
    p.tpm2b(nonce).u16(ALG_NULL).b(&selection(pcrs));
    let r = run(t, &command(CC_QUOTE, &[ak.handle], true, &p.0))?;
    let mut r = R::new(&r);
    let _param_size = r.u32()?;
    let attest = r.tpm2b()?.to_vec();
    // TPMT_SIGNATURE for ECDSA: sigAlg, hash, r, s.
    let start = r.at;
    let (_alg, _hash) = (r.u16()?, r.u16()?);
    let (_r, _s) = (r.tpm2b()?, r.tpm2b()?);
    let signature = r.b[start..r.at].to_vec();
    Ok(Quote { attest, signature })
}

/// What a `TPMS_ATTEST` of a quote says.
#[derive(Debug, PartialEq, Eq)]
pub struct Attested { pub nonce: Vec<u8>, pub clock: u64, pub reset_count: u32, pub restart_count: u32, pub pcr_select: Vec<u8>, pub pcr_digest: Vec<u8> }

pub fn parse_attest(a: &[u8]) -> Result<Attested, Error> {
    let mut r = R::new(a);
    if r.u32()? != GENERATED || r.u16()? != ST_ATTEST_QUOTE { return Err(Error::Malformed); }
    let _signer = r.tpm2b()?;
    let nonce = r.tpm2b()?.to_vec();
    let clock = r.u64()?;
    let reset_count = r.u32()?;
    let restart_count = r.u32()?;
    let _safe = r.u8()?;
    let _firmware = r.u64()?;
    let n = r.u32()?;
    let mut pcr_select = Vec::new();
    for _ in 0..n {
        let _alg = r.u16()?;
        let size = r.u8()? as usize;
        for (i, b) in r.take(size)?.iter().enumerate() { for k in 0..8 { if b & (1 << k) != 0 { pcr_select.push((i * 8 + k) as u8); } } }
    }
    let pcr_digest = r.tpm2b()?.to_vec();
    Ok(Attested { nonce, clock, reset_count, restart_count, pcr_select, pcr_digest })
}

/// A PCR's value after extending `start` with each digest in turn (SHA-256 via `sha256`).
pub fn replay(start: [u8; 32], digests: &[[u8; 32]], sha256: &dyn Fn(&[&[u8]]) -> [u8; 32]) -> [u8; 32] {
    digests.iter().fold(start, |pcr, d| sha256(&[&pcr, d]))
}

/// One entry of the kernel's measurement log.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Event { pub pcr: u8, pub digest: [u8; 32], pub what: String }

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn commands_have_their_size_and_auth_area() {
        let c = command(CC_PCR_EXTEND, &[9], true, &[1, 2, 3]);
        assert_eq!(&c[..2], &ST_SESSIONS.to_be_bytes());
        assert_eq!(u32::from_be_bytes(c[2..6].try_into().unwrap()) as usize, c.len());
        assert_eq!(&c[10..14], &9u32.to_be_bytes());
        assert_eq!(&c[14..18], &9u32.to_be_bytes(), "authorization area size");
        assert_eq!(&c[18..22], &RS_PW.to_be_bytes());
        assert_eq!(selection(&[0, 7, 9, 10]), [0, 0, 0, 1, 0, 0x0B, 3, 0x81, 0x06, 0]);
    }
}
