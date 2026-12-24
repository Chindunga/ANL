//! Just enough of X.509 for choosing a trust anchor: a certificate's issuer and subject names (the raw DER of
//! each `Name`, compared byte for byte), and PEM to DER. The signature checks, validity and host name are the
//! TLS library's. `no_std` with `alloc`; every read is bounds-checked.
use alloc::vec::Vec;

/// One DER element at the start of `b`: (tag, the whole element, its contents).
fn element(b: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    let tag = *b.first()?;
    let first = *b.get(1)? as usize;
    let (len, head) = if first < 0x80 { (first, 2) } else {
        let n = first & 0x7f;
        if n == 0 || n > 4 { return None; }
        let mut l = 0usize;
        for i in 0..n { l = (l << 8) | *b.get(2 + i)? as usize; }
        if l < 0x80 { return None; }
        (l, 2 + n)
    };
    let end = head.checked_add(len)?;
    Some((tag, b.get(..end)?, b.get(head..end)?))
}

/// The DER of a certificate's issuer and subject names.
pub fn names(cert: &[u8]) -> Option<(&[u8], &[u8])> {
    let (t, _, c) = element(cert)?;
    if t != 0x30 { return None; }
    let (t, _, mut tbs) = element(c)?;
    if t != 0x30 { return None; }
    // [0] version, if there.
    if tbs.first() == Some(&0xa0) { let (_, whole, _) = element(tbs)?; tbs = &tbs[whole.len()..]; }
    let mut fields = Vec::new();
    for _ in 0..5 {
        let (tag, whole, _) = element(tbs)?;
        fields.push((tag, whole));
        tbs = &tbs[whole.len()..];
    }
    // serial, signature algorithm, issuer, validity, subject
    let (issuer, subject) = (fields[2], fields[4]);
    (fields[0].0 == 0x02 && fields[1].0 == 0x30 && issuer.0 == 0x30 && fields[3].0 == 0x30 && subject.0 == 0x30).then_some((issuer.1, subject.1))
}

/// The contents of a certificate's SubjectPublicKeyInfo.
fn key_info(cert: &[u8]) -> Option<&[u8]> {
    let (t, _, c) = element(cert)?;
    if t != 0x30 { return None; }
    let (t, _, mut tbs) = element(c)?;
    if t != 0x30 { return None; }
    if tbs.first() == Some(&0xa0) { let (_, whole, _) = element(tbs)?; tbs = &tbs[whole.len()..]; }
    // serial, signature algorithm, issuer, validity, subject; the key comes next.
    for _ in 0..5 { let (_, whole, _) = element(tbs)?; tbs = &tbs[whole.len()..]; }
    let (t, _, spki) = element(tbs)?;
    (t == 0x30).then_some(spki)
}

/// The bytes of a BIT STRING at the start of `b`, if it has no unused bits.
fn bit_string(b: &[u8]) -> Option<&[u8]> {
    let (t, _, bits) = element(b)?;
    if t != 0x03 || bits.first() != Some(&0) { return None; }
    Some(&bits[1..])
}

/// The public key of a certificate, if it is a P-256 one: the uncompressed point (0x04, x, y).
pub fn p256_key(cert: &[u8]) -> Option<[u8; 65]> {
    /// `SEQUENCE { id-ecPublicKey, prime256v1 }` (RFC 5480).
    const P256: [u8; 21] = [0x30, 0x13, 0x06, 0x07, 0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x02, 0x01, 0x06, 0x08, 0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x03, 0x01, 0x07];
    let key: [u8; 65] = bit_string(key_info(cert)?.strip_prefix(&P256)?)?.try_into().ok()?;
    (key[0] == 0x04).then_some(key)
}

/// The public key of a certificate, if it is an RSA one this system uses (see [`crate::rsa::Key::new`]).
#[cfg(any(test, feature = "rsa"))]
pub fn rsa_key(cert: &[u8]) -> Option<crate::rsa::Key> {
    /// `SEQUENCE { rsaEncryption, NULL }` (RFC 3279).
    const RSA: [u8; 15] = [0x30, 0x0D, 0x06, 0x09, 0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x01, 0x01, 0x05, 0x00];
    let (t, _, key) = element(bit_string(key_info(cert)?.strip_prefix(&RSA)?)?)?;
    let (tn, whole, n) = element(key)?;
    let (te, _, e) = element(&key[whole.len()..])?;
    // Two positive INTEGERs.
    if t != 0x30 || tn != 0x02 || te != 0x02 || n.first()? & 0x80 != 0 || e.first()? & 0x80 != 0 { return None; }
    crate::rsa::Key::new(n, e)
}

fn b64(c: u8) -> Option<u32> {
    Some(match c { b'A'..=b'Z' => c - b'A', b'a'..=b'z' => c - b'a' + 26, b'0'..=b'9' => c - b'0' + 52, b'+' => 62, b'/' => 63, _ => return None } as u32)
}

/// The certificates in a file: DER as it is, or every `CERTIFICATE` block of a PEM file.
pub fn certificates(file: &[u8]) -> Vec<Vec<u8>> {
    if file.first() == Some(&0x30) { return alloc::vec![file.to_vec()]; }
    let Ok(text) = core::str::from_utf8(file) else { return Vec::new() };
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(b) = rest.find("-----BEGIN CERTIFICATE-----") {
        let after = &rest[b + 27..];
        let Some(e) = after.find("-----END CERTIFICATE-----") else { break };
        let (mut der, mut acc, mut bits, mut ok) = (Vec::new(), 0u32, 0u32, true);
        for c in after[..e].bytes().filter(|c| !c.is_ascii_whitespace()) {
            if c == b'=' { break; }
            let Some(v) = b64(c) else { ok = false; break };
            acc = (acc << 6) | v; bits += 6;
            if bits >= 8 { bits -= 8; der.push((acc >> bits) as u8); acc &= (1 << bits) - 1; }
        }
        if ok && names(&der).is_some() { out.push(der); }
        rest = &after[e + 25..];
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    const CA_DER: &[u8] = include_bytes!("../../scripts/testdata/tls/test-ca.der");
    const CA_PEM: &[u8] = include_bytes!("../../scripts/testdata/tls/test-ca.pem");
    const SERVER_PEM: &[u8] = include_bytes!("../../scripts/testdata/tls/server.pem");

    #[test]
    fn issuer_and_subject() {
        let (i, s) = names(CA_DER).unwrap();
        assert_eq!(i, s, "a root names itself");
        let server = &certificates(SERVER_PEM)[0];
        let (si, ss) = names(server).unwrap();
        assert_eq!(si, s, "the server certificate was issued by the test CA");
        assert_ne!(ss, s);
        assert!(ss.windows(19).any(|w| w == b"aurora-test.invalid"));
    }

    #[test]
    fn pem_and_der() {
        assert_eq!(certificates(CA_PEM), alloc::vec![CA_DER.to_vec()]);
        assert_eq!(certificates(CA_DER), alloc::vec![CA_DER.to_vec()]);
        let mut both = CA_PEM.to_vec();
        both.extend_from_slice(b"\nsome words between\n");
        both.extend_from_slice(SERVER_PEM);
        assert_eq!(certificates(&both).len(), 2);
        assert!(certificates(b"no certificates here").is_empty());
        assert!(certificates(b"-----BEGIN CERTIFICATE-----\n!!!!\n-----END CERTIFICATE-----\n").is_empty());
    }

    #[test]
    fn the_key_of_a_certificate() {
        let k = p256_key(CA_DER).unwrap();
        let s = p256_key(&certificates(SERVER_PEM)[0]).unwrap();
        assert!(k[0] == 4 && s[0] == 4 && k != s);
        assert!(CA_DER.windows(65).any(|w| w == k));
        // Another curve in its place is not a P-256 key.
        let at = CA_DER.windows(8).position(|w| w == [0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x03, 0x01, 0x07]).unwrap();
        let mut d = CA_DER.to_vec();
        d[at + 7] = 6;
        assert_eq!(p256_key(&d), None);
        // RSA and P-256 are not taken for one another.
        let r = include_bytes!("../testdata/rsa2048.der");
        assert!(rsa_key(r).is_some() && p256_key(r).is_none() && rsa_key(CA_DER).is_none());
        for n in 0..r.len() { assert_eq!(rsa_key(&r[..n]), None); }
        for i in 0..r.len() { for x in [0, 1, 0x7F, 0x80, 0xFF] { let mut d = r.to_vec(); d[i] = x; let _ = rsa_key(&d); } }
    }

    #[test]
    fn damaged_certificates() {
        for n in 0..CA_DER.len() { let _ = names(&CA_DER[..n]); assert_eq!(p256_key(&CA_DER[..n]), None); }
        let mut x: u32 = 9;
        for i in 0..CA_DER.len() {
            for _ in 0..16 {
                x ^= x << 13; x ^= x >> 17; x ^= x << 5;
                let mut d = CA_DER.to_vec();
                d[i] = x as u8;
                let _ = names(&d);
                let _ = p256_key(&d);
                let _ = certificates(&d);
            }
        }
        // Lengths of more than four bytes, and a non-minimal long form, are refused.
        assert!(element(&[0x30, 0x85, 1, 0, 0, 0, 0]).is_none());
        assert!(element(&[0x30, 0x81, 0x10]).is_none());
    }
}
