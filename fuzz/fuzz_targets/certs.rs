//! The certificates a TLS server shows, checked against the trust store (`netproto::chain`). Nobody can sign for the
//! authorities here (their keys are gone), so whatever is taken has to be what they signed.
//! Input: a byte that picks the name asked for, then certificates, each after its length (two bytes, little-endian). With bit 7 of
//! the first byte the last of them is a list of withdrawn certificates that lies in the trust store.
#![no_main]
use libfuzzer_sys::fuzz_target;
use netproto::{chain, x509};

macro_rules! der { ($n:literal) => { include_bytes!(concat!("../../netproto/testdata/chain/", $n, ".der")) } }
const STORE: [&[u8]; 5] = [der!("root-p256"), der!("root-rsa"), der!("root-p384"), der!("root-ed25519"), der!("own-made")];
/// The good servers, with the name each is good for. 2026-12-23.
const GOOD: [(&str, &[u8]); 8] = [("www.example.com", der!("web-p256")), ("www.example.com", der!("web-rsa")), ("www.example.com", der!("web-p384")), ("www.example.com", der!("web-ed25519")),
    ("10.0.2.2", der!("web-p256")), ("shop.example", der!("shop")), ("a.inside.example", der!("web-inside")), ("nas.example", der!("own-made"))];
const NOW: u64 = 1_798_000_000;

/// What the authority signed of a certificate: all but the signature, which can be written in more than one way.
fn signed(c: &[u8]) -> &[u8] { let n = u16::from_be_bytes([c[6], c[7]]) as usize; &c[4..8 + n] }

fuzz_target!(|data: &[u8]| {
    let Some((&pick, mut b)) = data.split_first() else { return };
    let host = GOOD[pick as usize % GOOD.len()].0;
    let mut shown = Vec::new();
    while b.len() >= 2 && shown.len() < 16 {
        let end = 2 + (u16::from_le_bytes([b[0], b[1]]) as usize).min(b.len() - 2);
        shown.push(&b[2..end]);
        b = &b[end..];
    }
    if let Ok(i) = chain::check(&STORE, &shown, host, NOW) {
        assert!(i < STORE.len());
        assert!(GOOD.iter().any(|(h, c)| *h == host && shown[0].starts_with(&c[..1]) && shown[0].windows(signed(c).len()).any(|w| w == signed(c))), "taken for {host}, and nobody signed it");
    }
    // A list can only take away, and only what its authority says: nobody can say it in the place of these.
    if let (true, Some(list)) = (pick & 0x80 != 0, shown.pop()) {
        let _ = (x509::list_date(list), chain::list_is_good(list), x509::trusted(list));
        let (without, with) = (chain::check(&STORE, &shown, host, NOW), chain::check(&[&STORE[..], &[list]].concat(), &shown, host, NOW));
        // (Anything else there may be a certificate: whoever puts one in the trust store trusts it.)
        assert!(x509::list_date(list).is_none() || with == without || with.is_err_and(|w| !w.contains("was withdrawn")), "{without:?}, and with a list {with:?}");
    }
    for c in &shown {
        let _ = (x509::names(c), x509::validity(c), x509::p256_key(c));
        // A file in the store that is no certificate; and nothing anyone made up proves a key.
        let _ = chain::check(&[c], &shown, host, NOW);
        for scheme in [0x0403, 0x0503, 0x0804, 0x0807] { assert!(!chain::proved(c, scheme, b"what was never signed", &c[c.len().saturating_sub(256)..])); }
    }
});
