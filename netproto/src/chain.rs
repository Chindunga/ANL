//! Is this server who it says it is? Checks the certificates a TLS server shows against the certificate authorities of
//! the trust store. The path from the server to an authority, with everything that may forbid it (who may issue, for
//! which names, for what use, how far down, until when), is worked out by `rustls-webpki`; the signatures are checked
//! here, with RustCrypto's curves and this crate's RSA.
//!
//! Until 2026-12-25 the TLS library did this. It checked every signature, but not whether the signer was an authority at
//! all: whoever had any certificate under a trusted authority could have made one for every other name.
use crate::{rsa, x509};
use pki_types::{alg_id, AlgorithmIdentifier, CertificateDer, InvalidSignature, ServerName, SignatureVerificationAlgorithm, UnixTime};
use sha2::{Digest, Sha256, Sha384, Sha512};
use webpki::{BorrowedCertRevocationList, CertRevocationList, EndEntityCert, Error, ExpirationPolicy, KeyUsage, RevocationOptionsBuilder, UnknownStatusPolicy};

/// A signature algorithm: the kind of key, the kind of signature, and the check of (key, message, signature).
struct Alg { key: AlgorithmIdentifier, sig: AlgorithmIdentifier, check: fn(&[u8], &[u8], &[u8]) -> bool }
impl core::fmt::Debug for Alg { fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result { f.write_str("Alg") } }
impl SignatureVerificationAlgorithm for Alg {
    fn verify_signature(&self, key: &[u8], message: &[u8], sig: &[u8]) -> Result<(), InvalidSignature> { if (self.check)(key, message, sig) { Ok(()) } else { Err(InvalidSignature) } }
    fn public_key_alg_id(&self) -> AlgorithmIdentifier { self.key }
    fn signature_alg_id(&self) -> AlgorithmIdentifier { self.sig }
}

fn on_p256<H: Digest>(key: &[u8], m: &[u8], sig: &[u8]) -> bool {
    use p256::ecdsa::{signature::hazmat::PrehashVerifier, Signature, VerifyingKey};
    let (Ok(k), Ok(s)) = (VerifyingKey::from_sec1_bytes(key), Signature::from_der(sig)) else { return false };
    k.verify_prehash(&H::digest(m), &s).is_ok()
}
fn on_p384<H: Digest>(key: &[u8], m: &[u8], sig: &[u8]) -> bool {
    use p384::ecdsa::{signature::hazmat::PrehashVerifier, Signature, VerifyingKey};
    let (Ok(k), Ok(s)) = (VerifyingKey::from_sec1_bytes(key), Signature::from_der(sig)) else { return false };
    k.verify_prehash(&H::digest(m), &s).is_ok()
}
fn pkcs1<H: rsa::Named>(key: &[u8], m: &[u8], sig: &[u8]) -> bool { x509::rsa_public(key).is_some_and(|k| k.verify_pkcs1::<H>(&H::digest(m), sig)) }
fn pss<H: Digest>(key: &[u8], m: &[u8], sig: &[u8]) -> bool { x509::rsa_public(key).is_some_and(|k| k.verify_pss::<H>(&H::digest(m), sig)) }
fn on_25519(key: &[u8], m: &[u8], sig: &[u8]) -> bool {
    let (Ok(k), Ok(s)) = (<&[u8; 32]>::try_from(key), <&[u8; 64]>::try_from(sig)) else { return false };
    ed25519_dalek::VerifyingKey::from_bytes(k).is_ok_and(|k| k.verify_strict(m, &ed25519_dalek::Signature::from_bytes(s)).is_ok())
}

const P256_SHA256: Alg = Alg { key: alg_id::ECDSA_P256, sig: alg_id::ECDSA_SHA256, check: on_p256::<Sha256> };
const P384_SHA384: Alg = Alg { key: alg_id::ECDSA_P384, sig: alg_id::ECDSA_SHA384, check: on_p384::<Sha384> };
const ED25519: Alg = Alg { key: alg_id::ED25519, sig: alg_id::ED25519, check: on_25519 };

/// What certificates may be signed with. SHA-1 and RSA keys under 2048 bits are broken and not among them.
static ISSUED: [&dyn SignatureVerificationAlgorithm; 8] = [
    &P256_SHA256, &P384_SHA384, &ED25519,
    &Alg { key: alg_id::ECDSA_P256, sig: alg_id::ECDSA_SHA384, check: on_p256::<Sha384> },
    &Alg { key: alg_id::ECDSA_P384, sig: alg_id::ECDSA_SHA256, check: on_p384::<Sha256> },
    &Alg { key: alg_id::RSA_ENCRYPTION, sig: alg_id::RSA_PKCS1_SHA256, check: pkcs1::<Sha256> },
    &Alg { key: alg_id::RSA_ENCRYPTION, sig: alg_id::RSA_PKCS1_SHA384, check: pkcs1::<Sha384> },
    &Alg { key: alg_id::RSA_ENCRYPTION, sig: alg_id::RSA_PKCS1_SHA512, check: pkcs1::<Sha512> },
];

/// What a server may sign the TLS 1.3 handshake with, by the number of the scheme (RFC 8446 §4.2.3).
fn handshake(scheme: u16) -> Option<Alg> {
    Some(match scheme {
        0x0403 => P256_SHA256,
        0x0503 => P384_SHA384,
        0x0807 => ED25519,
        0x0804 => Alg { key: alg_id::RSA_ENCRYPTION, sig: alg_id::RSA_PSS_SHA256, check: pss::<Sha256> },
        0x0805 => Alg { key: alg_id::RSA_ENCRYPTION, sig: alg_id::RSA_PSS_SHA384, check: pss::<Sha384> },
        0x0806 => Alg { key: alg_id::RSA_ENCRYPTION, sig: alg_id::RSA_PSS_SHA512, check: pss::<Sha512> },
        _ => return None,
    })
}

/// Checks the certificates a server showed, its own first, for the name (or address) `host` at the time `now` (Unix
/// seconds). `store` holds the authorities, and lists of certificates they withdrew; the place of the authority that vouches
/// for the server is the answer. A server's own certificate in the store vouches for itself. Otherwise the reason, for people to read ("its certificate …").
pub fn check<S: AsRef<[u8]>>(store: &[S], shown: &[&[u8]], host: &str, now: u64) -> Result<usize, &'static str> {
    let (&own, others) = shown.split_first().ok_or("it showed no certificate")?;
    let name = ServerName::try_from(host).map_err(|_| "that is no name a certificate could be for")?;
    let own_der = CertificateDer::from(own);
    let leaf = EndEntityCert::try_from(&own_der).map_err(|e| if e == Error::UnsupportedCriticalExtension { why(e) } else { "its certificate cannot be read" })?;
    let named = |leaf: &EndEntityCert| leaf.verify_is_valid_for_subject_name(&name).map_err(why);
    if let Some(i) = store.iter().position(|a| a.as_ref() == own) {
        let (from, to) = x509::validity(own).ok_or("its certificate cannot be read")?;
        if now < from { return Err(why(Error::InvalidCertValidity)); }
        if now > to { return Err(EXPIRED); }
        return named(&leaf).map(|()| i);
    }
    let ders: alloc::vec::Vec<CertificateDer> = store.iter().map(|a| CertificateDer::from(a.as_ref())).collect();
    // A file in the store that is no authority counts for nothing, and does not keep the others from counting.
    let (places, anchors): (alloc::vec::Vec<usize>, alloc::vec::Vec<_>) = ders.iter().enumerate().filter_map(|(i, d)| Some((i, webpki::anchor_from_trusted_cert(d).ok()?))).unzip();
    let between: alloc::vec::Vec<CertificateDer> = others.iter().map(|c| CertificateDer::from(*c)).collect();
    let time = UnixTime::since_unix_epoch(core::time::Duration::from_secs(now));
    // The newest list of an authority counts, however old it is: what was withdrawn stays so. An authority without one says nothing.
    let mut lists: alloc::vec::Vec<(u64, CertRevocationList)> = store.iter().filter_map(|a| Some((x509::list_date(a.as_ref())?, BorrowedCertRevocationList::from_der(a.as_ref()).ok()?.into()))).collect();
    lists.sort_by_key(|l| core::cmp::Reverse(l.0));
    let lists: alloc::vec::Vec<&CertRevocationList> = lists.iter().map(|l| &l.1).collect();
    let withdrawn = RevocationOptionsBuilder::new(&lists).ok().map(|b| b.with_status_policy(UnknownStatusPolicy::Allow).with_expiration_policy(ExpirationPolicy::Ignore).build());
    let path = leaf.verify_for_usage(&ISSUED, &anchors, &between, time, KeyUsage::server_auth(), withdrawn, None).map_err(why)?;
    named(&leaf)?;
    anchors.iter().position(|a| core::ptr::eq(a, path.anchor())).map(|i| places[i]).ok_or(UNKNOWN)
}

/// Whether this list of withdrawn certificates can be used. (One that only says what changed since another cannot.)
pub fn list_is_good(list: &[u8]) -> bool { x509::list_date(list).is_some() && BorrowedCertRevocationList::from_der(list).is_ok() }

/// Whether the holder of the certificate `own` made `sig` over `message` in the handshake.
pub fn proved(own: &[u8], scheme: u16, message: &[u8], sig: &[u8]) -> bool {
    let der = CertificateDer::from(own);
    let (Some(alg), Ok(leaf)) = (handshake(scheme), EndEntityCert::try_from(&der)) else { return false };
    leaf.verify_signature(&alg, message, sig).is_ok()
}

/// The same in TLS 1.2 (RFC 5246 §7.4.3), where the number says the hash but not the curve (RFC 8422 §5.1.1), and RSA may
/// sign as certificates are signed.
pub fn proved_12(own: &[u8], scheme: u16, message: &[u8], sig: &[u8]) -> bool {
    let (curve, rsa) = (|sig, a: fn(&[u8], &[u8], &[u8]) -> bool, b: fn(&[u8], &[u8], &[u8]) -> bool| [Alg { key: alg_id::ECDSA_P256, sig, check: a }, Alg { key: alg_id::ECDSA_P384, sig, check: b }],
        |sig, check| Alg { key: alg_id::RSA_ENCRYPTION, sig, check });
    let der = CertificateDer::from(own);
    let Ok(leaf) = EndEntityCert::try_from(&der) else { return false };
    let any = |a: &[Alg]| a.iter().any(|a| leaf.verify_signature(a, message, sig).is_ok());
    match scheme {
        0x0403 => any(&curve(alg_id::ECDSA_SHA256, on_p256::<Sha256>, on_p384::<Sha256>)),
        0x0503 => any(&curve(alg_id::ECDSA_SHA384, on_p256::<Sha384>, on_p384::<Sha384>)),
        0x0401 => any(&[rsa(alg_id::RSA_PKCS1_SHA256, pkcs1::<Sha256>)]),
        0x0501 => any(&[rsa(alg_id::RSA_PKCS1_SHA384, pkcs1::<Sha384>)]),
        0x0601 => any(&[rsa(alg_id::RSA_PKCS1_SHA512, pkcs1::<Sha512>)]),
        _ => proved(own, scheme, message, sig),
    }
}

const EXPIRED: &str = "its certificate has expired";
const WITHDRAWN: &str = "its certificate, or that of an authority it depends on, was withdrawn";
const UNKNOWN: &str = "no certificate authority in the trust store issued the server's certificate";

fn why(e: Error) -> &'static str {
    match e {
        // A server that calls itself an authority made its certificate itself.
        Error::UnknownIssuer | Error::CaUsedAsEndEntity => UNKNOWN,
        Error::UnsupportedCriticalExtension => "its certificate has a condition this system does not know",
        Error::CertExpired { .. } => EXPIRED,
        Error::CertRevoked => WITHDRAWN,
        Error::InvalidCrlSignatureForPublicKey | Error::IssuerNotCrlSigner | Error::UnsupportedCrlSignatureAlgorithmContext(_) | Error::UnsupportedCrlSignatureAlgorithmForPublicKeyContext(_) =>
            "the trust store has a list of withdrawn certificates that is not from the authority it names",
        Error::CertNotValidYet { .. } | Error::InvalidCertValidity => "its certificate is not valid yet, or this computer's clock is behind",
        Error::CertNotValidForName(_) | Error::MalformedDnsIdentifier => "its certificate is for another name",
        Error::EndEntityUsedAsCa | Error::PathLenConstraintViolated => "its certificate was issued by somebody who is no certificate authority",
        Error::NameConstraintViolation => "its certificate is from an authority that may not vouch for this name",
        Error::RequiredEkuNotFoundContext(_) => "its certificate is not one for servers",
        Error::UnsupportedSignatureAlgorithmContext(_) | Error::UnsupportedSignatureAlgorithmForPublicKeyContext(_) => "its certificate is signed in a way this system does not check",
        Error::InvalidSignatureForPublicKey => "its certificate was changed, or is not from the authority it names",
        _ => "its certificate is not good",
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use alloc::vec::Vec;

    /// Files made by `testdata/chain/make.py`.
    fn file(n: &str) -> Vec<u8> { std::fs::read(alloc::format!("{}/testdata/chain/{}", env!("CARGO_MANIFEST_DIR"), n)).unwrap() }
    fn der(n: &str) -> Vec<u8> { file(&alloc::format!("{n}.der")) }
    /// 2026-12-23.
    const NOW: u64 = 1_798_000_000;
    const ROOTS: [&str; 4] = ["root-p256", "root-rsa", "root-p384", "root-ed25519"];
    fn see(shown: &[&str], host: &str) -> Result<&'static str, &'static str> { at(shown, host, NOW) }
    fn at(shown: &[&str], host: &str, now: u64) -> Result<&'static str, &'static str> {
        let (store, shown): (Vec<_>, Vec<_>) = (ROOTS.iter().map(|n| der(n)).collect(), shown.iter().map(|n| der(n)).collect());
        check(&store, &shown.iter().map(|d| &d[..]).collect::<Vec<_>>(), host, now).map(|i| ROOTS[i])
    }

    #[test]
    fn withdrawn_certificates() {
        // Files made by `testdata/withdrawn/make.py`.
        let file = |n: &str| std::fs::read(alloc::format!("{}/testdata/withdrawn/{}", env!("CARGO_MANIFEST_DIR"), n)).unwrap();
        let see = |lists: &[&str], who: &str, mid: &str| {
            let store: Vec<Vec<u8>> = core::iter::once("root.der").chain(lists.iter().copied()).flat_map(|n| x509::trusted(&file(n))).collect();
            assert_eq!(store.len(), 1 + lists.len());
            let shown = [file(&alloc::format!("{who}.der")), file(&alloc::format!("{mid}.der"))];
            check(&store, &[&shown[0], &shown[1]], &alloc::format!("{}.example", if who == "same-number" { "same" } else { who }), NOW)
        };
        // Without a list, nobody says anything.
        assert_eq!((see(&[], "good", "mid"), see(&[], "bad", "mid")), (Ok(0), Ok(0)));
        // The newest list counts, in whatever order they are, though its time is over.
        for lists in [&["mid-bad.pem"][..], &["mid-none.crl", "mid-bad.pem"], &["mid-bad.pem", "mid-none.crl"]] {
            assert_eq!((see(lists, "good", "mid"), see(lists, "bad", "mid")), (Ok(0), Err(WITHDRAWN)), "{lists:?}");
        }
        assert_eq!(see(&["mid-none.crl"], "bad", "mid"), Ok(0));
        // It says nothing of another authority's certificate with the same number.
        assert_eq!(see(&["mid-bad.pem"], "same-number", "other"), Ok(0));
        // An authority that was withdrawn takes all of its certificates with it, and no others.
        assert_eq!((see(&["root-mid.crl"], "good", "mid"), see(&["root-mid.crl"], "same-number", "other")), (Err(WITHDRAWN), Ok(0)));
        // A list in the root's name that is not from it, and one that cannot be used by itself.
        assert!(see(&["forged.crl"], "good", "mid").unwrap_err().contains("not from the authority it names"));
        assert_eq!(see(&["mid-changes.crl"], "good", "mid"), Ok(0));
        assert!(!list_is_good(&file("mid-changes.crl")) && list_is_good(&file("root-mid.crl")) && !list_is_good(&file("root.der")));
        assert_eq!((x509::list_date(&file("root.der")), x509::list_date(&file("mid-none.crl"))), (None, Some(1_769_904_000)));
        assert!(x509::certificates(&file("mid-bad.pem")).is_empty());
        // Cut anywhere, it is no list.
        let l = file("root-mid.crl");
        for n in 0..l.len() { assert!(!list_is_good(&l[..n])); }
    }

    #[test]
    fn servers_as_the_web_has_them() {
        // An RSA authority, a P-384 one under it, a P-256 server: by name, by a wildcard, by address.
        for host in ["www.example.com", "WWW.Example.com", "shop.example.org", "10.0.2.2"] { assert_eq!(see(&["web-p256", "mid-p384"], host), Ok("root-rsa"), "{host}"); }
        for (host, why) in [("example.org", "another name"), ("a.b.example.org", "another name"), ("example.com", "another name"), ("10.0.2.3", "another name"), ("", "no name"), ("a b", "no name")] {
            assert!(see(&["web-p256", "mid-p384"], host).unwrap_err().contains(why), "{host}");
        }
        assert_eq!(see(&["web-rsa", "mid-rsa"], "www.example.com"), Ok("root-rsa"));
        assert_eq!(see(&["web-p384"], "www.example.com"), Ok("root-p384"));
        assert_eq!(see(&["web-ed25519"], "www.example.com"), Ok("root-ed25519"));
        // In any order, with the authority itself, and with some that have nothing to do with it.
        assert_eq!(see(&["web-p256", "root-rsa", "mid-rsa", "shop", "mid-p384"], "www.example.com"), Ok("root-rsa"));
        // One in the middle missing.
        assert_eq!(see(&["web-p256"], "www.example.com"), Err(UNKNOWN));
        assert_eq!(see(&[], "www.example.com"), Err("it showed no certificate"));
    }

    #[test]
    fn who_is_no_authority_cannot_vouch_for_anybody() {
        assert_eq!(see(&["shop"], "shop.example"), Ok("root-p256"));
        for (shown, by) in [(["forged", "shop"], "a server's certificate"), (["forged-quiet", "quiet"], "one that does not say whether it is an authority")] {
            assert!(see(&shown, "www.example.com").unwrap_err().contains("no certificate authority"), "{by}");
        }
        // The one in the middle may issue for servers only.
        assert!(see(&["web-below", "below", "mid-p384"], "www.example.com").is_err());
        // An authority for one company's names.
        assert_eq!(see(&["web-inside", "own"], "a.inside.example"), Ok("root-p256"));
        assert!(see(&["web-outside", "own"], "www.example.com").unwrap_err().contains("may not vouch"));
    }

    #[test]
    fn a_certificate_with_one_thing_wrong_is_refused() {
        for (shown, why) in [(&["web-client"][..], "not one for servers"), (&["web-old"], "expired"), (&["web-mid-old", "mid-old"], "expired"), (&["web-only-cn"], "another name"), (&["web-strange"], "a condition")] {
            let r = see(shown, "www.example.com");
            assert!(r.is_err_and(|e| e.contains(why)), "{shown:?}: {r:?}");
        }
        assert_eq!(at(&["web-old"], "www.example.com", 1_770_000_000), Ok("root-p256"), "in its time");
        assert!(at(&["shop"], "shop.example", 1_600_000_000).unwrap_err().contains("clock"));
        // One bit of it changed.
        let (store, mut c) = ([der("root-p256")], der("shop"));
        for at in [60, c.len() / 2, c.len() - 3] {
            c[at] ^= 1;
            assert!(check(&store, &[&c], "shop.example", NOW).is_err(), "byte {at}");
            c[at] ^= 1;
        }
        assert_eq!(check(&store, &[&c], "shop.example", NOW), Ok(0));
        // Junk beside the authority does no harm, and is none itself.
        let store = [alloc::vec![0x30, 0x03, 1, 2, 3], Vec::new(), der("root-p256")];
        assert_eq!(check(&store, &[&c], "shop.example", NOW), Ok(2));
        assert!(check(&store[..2], &[&c], "shop.example", NOW).is_err());
        assert!(check(&store[..1], &[&store[0]], "shop.example", NOW).is_err());
    }

    #[test]
    fn a_servers_own_certificate_in_the_store_counts() {
        let own = der("own-made");
        assert_eq!(check(&[der("root-rsa"), own.clone()], &[&own], "nas.example", NOW), Ok(1));
        assert!(check(&[&own], &[&own], "www.example.com", NOW).unwrap_err().contains("another name"));
        assert!(check(&[&own], &[&own], "nas.example", 1_600_000_000).unwrap_err().contains("clock"));
        assert_eq!(check(&[&own], &[&own], "nas.example", 5_000_000_000), Err(EXPIRED));
        assert_eq!(check(&[der("root-rsa")], &[&own], "nas.example", NOW), Err(UNKNOWN));
    }

    #[test]
    fn the_handshake_proves_who_has_the_key() {
        let mut said = [0x20u8; 64].to_vec();
        said.extend_from_slice(b"TLS 1.3, server CertificateVerify\x00");
        said.extend(0..32);
        let good = [("web-p256", "web-p256", 0x0403), ("web-p384", "web-p384", 0x0503), ("web-ed25519", "web-ed25519", 0x0807), ("web-rsa", "web-rsa-pss256", 0x0804), ("web-rsa", "web-rsa-pss384", 0x0805), ("web-rsa", "web-rsa-pss512", 0x0806)];
        for (c, s, scheme) in good {
            let (cert, mut sig) = (der(c), file(&alloc::format!("{s}.sig")));
            for other in [0x0403, 0x0503, 0x0807, 0x0804, 0x0805, 0x0806, 0x0401, 0x0201, 0] { assert_eq!(proved(&cert, other, &said, &sig), other == scheme, "{s} as {other:#06x}"); }
            assert!(!proved(&der("shop"), scheme, &said, &sig), "somebody else's certificate");
            assert!(!proved(&cert, scheme, &said[1..], &sig));
            let at = sig.len() / 2;
            sig[at] ^= 1;
            assert!(!proved(&cert, scheme, &said, &sig));
            assert!(!proved(&cert, scheme, &said, &[]));
        }
        // PKCS #1 v1.5 is for certificates; TLS 1.3 forbids it in the handshake.
        for scheme in [0x0401, 0x0804] { assert!(!proved(&der("web-rsa"), scheme, &said, &file("web-rsa-pkcs1.sig"))); }
    }
}
