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
    rsa_public(bit_string(key_info(cert)?.strip_prefix(&RSA)?)?)
}

/// An RSA public key as certificates hold it: `SEQUENCE { modulus, exponent }` (RFC 8017 §A.1.1).
#[cfg(any(test, feature = "rsa"))]
pub fn rsa_public(der: &[u8]) -> Option<crate::rsa::Key> {
    let (t, all, key) = element(der)?;
    if all.len() != der.len() { return None; }
    let (tn, whole, n) = element(key)?;
    let (te, _, e) = element(&key[whole.len()..])?;
    // Two positive INTEGERs.
    if t != 0x30 || tn != 0x02 || te != 0x02 || n.first()? & 0x80 != 0 || e.first()? & 0x80 != 0 { return None; }
    crate::rsa::Key::new(n, e)
}

/// From when until when a certificate counts, in Unix seconds.
pub fn validity(cert: &[u8]) -> Option<(u64, u64)> {
    let (_, _, c) = element(cert)?;
    let (_, _, mut tbs) = element(c)?;
    if tbs.first() == Some(&0xa0) { let (_, whole, _) = element(tbs)?; tbs = &tbs[whole.len()..]; }
    // serial, signature algorithm, issuer; the validity comes next.
    for _ in 0..3 { let (_, whole, _) = element(tbs)?; tbs = &tbs[whole.len()..]; }
    let (t, _, both) = element(tbs)?;
    let (_, first, _) = element(both)?;
    (t == 0x30).then_some((time(both)?, time(&both[first.len()..])?))
}

/// `YYMMDDHHMMSSZ` (UTCTime, 1950 to 2049) or `YYYYMMDDHHMMSSZ` (GeneralizedTime): RFC 5280 allows no other forms.
fn time(b: &[u8]) -> Option<u64> {
    let (tag, _, t) = element(b)?;
    let digits = t.strip_suffix(b"Z").filter(|d| d.iter().all(u8::is_ascii_digit))?;
    let two = |i: usize| (digits[i] - b'0') as u64 * 10 + (digits[i + 1] - b'0') as u64;
    let (year, d) = match (tag, digits.len()) { (0x17, 12) => (if two(0) < 50 { 2000 } else { 1900 } + two(0), 2), (0x18, 14) => (two(0) * 100 + two(2), 4), _ => return None };
    let (month, day, h, m, s) = (two(d), two(d + 2), two(d + 4), two(d + 6), two(d + 8));
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || h > 23 || m > 59 || s > 59 || year < 1970 { return None; }
    // Days since 1970-01-01, with the year starting in March.
    let (y, mp) = if month > 2 { (year, month - 3) } else { (year - 1, month + 9) };
    let days = y * 365 + y / 4 - y / 100 + y / 400 + (mp * 153 + 2) / 5 + day - 1 - 719_468;
    Some(days * 86_400 + h * 3_600 + m * 60 + s)
}

fn b64(c: u8) -> Option<u32> {
    Some(match c { b'A'..=b'Z' => c - b'A', b'a'..=b'z' => c - b'a' + 26, b'0'..=b'9' => c - b'0' + 52, b'+' => 62, b'/' => 63, _ => return None } as u32)
}

/// When an authority made this list of certificates it withdrew (a CRL, RFC 5280 §5.1), in Unix seconds; None if it is no such list.
pub fn list_date(list: &[u8]) -> Option<u64> {
    let (t, _, c) = element(list)?;
    let (u, _, mut tbs) = element(c)?;
    if t != 0x30 || u != 0x30 { return None; }
    if tbs.first() == Some(&0x02) { let (_, whole, _) = element(tbs)?; tbs = &tbs[whole.len()..]; }
    // signature algorithm, issuer; the time comes next, where a certificate has two of them in a SEQUENCE.
    for _ in 0..2 { let (t, whole, _) = element(tbs)?; if t != 0x30 { return None; } tbs = &tbs[whole.len()..]; }
    time(tbs)
}

/// The certificates in a file: DER as it is, or every `CERTIFICATE` block of a PEM file.
pub fn certificates(file: &[u8]) -> Vec<Vec<u8>> {
    if file.first() == Some(&0x30) { return alloc::vec![file.to_vec()]; }
    let mut out = blocks(file, "-----BEGIN CERTIFICATE-----", "-----END CERTIFICATE-----");
    out.retain(|c| names(c).is_some());
    out
}

/// What a file in the trust store holds: certificates, and lists of withdrawn ones ([`list_date`] tells them apart).
pub fn trusted(file: &[u8]) -> Vec<Vec<u8>> {
    let mut out = certificates(file);
    if file.first() != Some(&0x30) { out.extend(blocks(file, "-----BEGIN X509 CRL-----", "-----END X509 CRL-----").into_iter().filter(|l| list_date(l).is_some())); }
    out
}

/// The blocks of a PEM file between these lines, as bytes.
fn blocks(file: &[u8], begin: &str, end: &str) -> Vec<Vec<u8>> {
    let Ok(text) = core::str::from_utf8(file) else { return Vec::new() };
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(b) = rest.find(begin) {
        let after = &rest[b + begin.len()..];
        let Some(e) = after.find(end) else { break };
        let (mut der, mut acc, mut bits, mut ok) = (Vec::new(), 0u32, 0u32, true);
        for c in after[..e].bytes().filter(|c| !c.is_ascii_whitespace()) {
            if c == b'=' { break; }
            let Some(v) = b64(c) else { ok = false; break };
            acc = (acc << 6) | v; bits += 6;
            if bits >= 8 { bits -= 8; der.push((acc >> bits) as u8); acc &= (1 << bits) - 1; }
        }
        if ok { out.push(der); }
        rest = &after[e + end.len()..];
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
    fn dates_are_read() {
        assert_eq!(validity(CA_DER), Some((1_797_447_297, 4_130_247_297)));
        let t = |tag: u8, s: &str| time(&[&[tag, s.len() as u8][..], s.as_bytes()].concat());
        for (tag, s, want) in [(0x17, "700101000000Z", 0), (0x17, "000229235959Z", 951_868_799), (0x17, "491231235959Z", 2_524_607_999), (0x18, "20500101000000Z", 2_524_608_000), (0x18, "21000301000000Z", 4_107_542_400)] {
            assert_eq!(t(tag, s), Some(want), "{s}");
        }
        for (tag, s) in [(0x17, "7001010000Z"), (0x17, "700101000000"), (0x17, "701301000000Z"), (0x17, "700100000000Z"), (0x17, "70010100000xZ"), (0x17, "500101000000Z"), (0x18, "2050010100Z"), (0x18, "20500101000000+0100"), (0x04, "700101000000Z")] {
            assert_eq!(t(tag, s), None, "{s}");
        }
    }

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
