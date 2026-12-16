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
    fn damaged_certificates() {
        for n in 0..CA_DER.len() { let _ = names(&CA_DER[..n]); }
        let mut x: u32 = 9;
        for i in 0..CA_DER.len() {
            for _ in 0..16 {
                x ^= x << 13; x ^= x >> 17; x ^= x << 5;
                let mut d = CA_DER.to_vec();
                d[i] = x as u8;
                let _ = names(&d);
                let _ = certificates(&d);
            }
        }
        // Lengths of more than four bytes, and a non-minimal long form, are refused.
        assert!(element(&[0x30, 0x85, 1, 0, 0, 0, 0]).is_none());
        assert!(element(&[0x30, 0x81, 0x10]).is_none());
    }
}
