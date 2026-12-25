//! Checking RSA signatures: RSASSA-PSS as TLS 1.3 uses it (RFC 8017 §8.1.2, RFC 8446 §4.2.3), with the hash of the
//! message as the mask's hash too and a salt as long as the hash, and PKCS #1 v1.5 as certificates use it. Public values only, so nothing here has to take the
//! same time for every input. The arithmetic is `crypto-bigint`'s.
use alloc::vec::Vec;
use crypto_bigint::modular::{FixedMontyForm, FixedMontyParams};
use crypto_bigint::{Odd, U4096, U64};
use sha2::Digest;

const MAX: usize = 4096 / 8;

/// An RSA public key of 2048 to 4096 bits.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Key { n: U4096, e: u32, bits: u32 }

impl Key {
    /// From the modulus and exponent, big-endian as a certificate holds them. Smaller keys can be broken and larger
    /// ones are not used; an even value, or an exponent of 1, is no RSA key.
    pub fn new(n: &[u8], e: &[u8]) -> Option<Key> {
        let trim = |b: &[u8]| -> Vec<u8> { b.iter().copied().skip_while(|&x| x == 0).collect() };
        let (n, e) = (trim(n), trim(e));
        if n.len() > MAX || e.is_empty() || e.len() > 4 { return None; }
        let e = e.iter().fold(0u32, |a, &b| a << 8 | u32::from(b));
        let n = number(&n)?;
        let bits = n.bit_width_vartime();
        (bits >= 2048 && bool::from(n.is_odd()) && e >= 3 && e % 2 == 1).then_some(Key { n, e, bits })
    }

    /// Is `sig` this key's PSS signature over the message whose hash is `hash` (made with `H`)?
    pub fn verify_pss<H: Digest>(&self, hash: &[u8], sig: &[u8]) -> bool { self.check::<H>(hash, sig).is_some() }

    /// Is `sig` this key's PKCS #1 v1.5 signature over the message whose hash is `hash`? Certificates are signed so;
    /// TLS 1.3 allows it nowhere else. The one block that is right is made and compared, all of it (RFC 8017 §8.2.2).
    pub fn verify_pkcs1<H: Named>(&self, hash: &[u8], sig: &[u8]) -> bool {
        let Some(m) = self.open(sig) else { return false };
        let (len, tail) = (self.bits.div_ceil(8) as usize, H::NAME.len() + hash.len());
        if hash.len() != <H as Digest>::output_size() || len < tail + 11 { return false; }
        let mut want = alloc::vec![0xFFu8; MAX];
        want[..MAX - len + 1].fill(0);
        want[MAX - len + 1] = 1;
        want[MAX - tail - 1] = 0;
        want[MAX - tail..MAX - hash.len()].copy_from_slice(H::NAME);
        want[MAX - hash.len()..].copy_from_slice(hash);
        m.to_be_bytes().as_ref() == &want[..]
    }

    /// The number that was signed.
    fn open(&self, sig: &[u8]) -> Option<U4096> {
        if sig.len() != self.bits.div_ceil(8) as usize { return None; }
        let s = number(sig)?;
        if s >= self.n { return None; }
        let params = FixedMontyParams::new_vartime(Option::<Odd<U4096>>::from(Odd::new(self.n))?);
        Some(FixedMontyForm::new(&s, &params).pow_vartime(&U64::from(self.e)).retrieve())
    }

    fn check<H: Digest>(&self, hash: &[u8], sig: &[u8]) -> Option<()> {
        let hlen = <H as Digest>::output_size();
        if hash.len() != hlen { return None; }
        let m = self.open(sig)?;
        // EMSA-PSS-VERIFY (RFC 8017 §9.1.2) of the message, one bit shorter than the modulus.
        let em_bits = self.bits - 1;
        let em_len = em_bits.div_ceil(8) as usize;
        let wide = m.to_be_bytes();
        let (over, em) = wide.as_ref().split_at(MAX - em_len);
        if over.iter().any(|&b| b != 0) || em_len < 2 * hlen + 2 || *em.last()? != 0xBC { return None; }
        let (masked, rest) = em.split_at(em_len - hlen - 1);
        let h = &rest[..hlen];
        let spare = 8 * em_len as u32 - em_bits;
        if spare > 0 && masked[0] >> (8 - spare) != 0 { return None; }
        let mut db = masked.to_vec();
        for (count, part) in db.chunks_mut(hlen).enumerate() {
            let mask = H::new().chain_update(h).chain_update((count as u32).to_be_bytes()).finalize();
            for (d, m) in part.iter_mut().zip(mask.iter()) { *d ^= m; }
        }
        db[0] &= 0xFF >> spare;
        let (zeros, salt) = db.split_at(db.len() - hlen);
        let (one, zeros) = zeros.split_last()?;
        if *one != 1 || zeros.iter().any(|&b| b != 0) { return None; }
        let again = H::new().chain_update([0u8; 8]).chain_update(hash).chain_update(salt).finalize();
        (again.as_slice() == h).then_some(())
    }
}

/// A hash with its name before it as PKCS #1 v1.5 has it: a `DigestInfo` up to the hash itself (RFC 8017 §9.2).
pub trait Named: Digest { const NAME: &'static [u8]; }
impl Named for sha2::Sha256 { const NAME: &'static [u8] = &[0x30, 0x31, 0x30, 0x0D, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x01, 0x05, 0x00, 0x04, 0x20]; }
impl Named for sha2::Sha384 { const NAME: &'static [u8] = &[0x30, 0x41, 0x30, 0x0D, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x02, 0x05, 0x00, 0x04, 0x30]; }
impl Named for sha2::Sha512 { const NAME: &'static [u8] = &[0x30, 0x51, 0x30, 0x0D, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x03, 0x05, 0x00, 0x04, 0x40]; }

fn number(b: &[u8]) -> Option<U4096> {
    let mut wide = [0u8; MAX];
    wide.get_mut(MAX.checked_sub(b.len())?..)?.copy_from_slice(b);
    Some(U4096::from_be_slice(&wide))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::x509::rsa_key;
    use sha2::{Sha256, Sha384, Sha512};

    // Made with OpenSSL: certificates of four keys, and signatures over "what was signed" (testdata/README.md).
    const MSG: &[u8] = b"what was signed";
    const C2048: &[u8] = include_bytes!("../testdata/rsa2048.der");
    const S2048: &[u8] = include_bytes!("../testdata/rsa2048.sig");

    fn good<H: Digest>(cert: &[u8], sig: &[u8]) -> bool { rsa_key(cert).unwrap().verify_pss::<H>(&H::digest(MSG), sig) }

    #[test]
    fn signatures_made_elsewhere() {
        assert!(good::<Sha256>(C2048, S2048));
        // 2049 bits: the encoded message is a byte shorter than the signature.
        assert!(good::<Sha384>(include_bytes!("../testdata/rsa2049.der"), include_bytes!("../testdata/rsa2049.sig")));
        assert!(good::<Sha512>(include_bytes!("../testdata/rsa3072.der"), include_bytes!("../testdata/rsa3072.sig")));
        assert!(good::<Sha256>(include_bytes!("../testdata/rsa4096.der"), include_bytes!("../testdata/rsa4096.sig")));
    }

    #[test]
    fn everything_else_is_refused() {
        let k = rsa_key(C2048).unwrap();
        let h = Sha256::digest(MSG);
        assert!(!k.verify_pss::<Sha256>(&Sha256::digest(b"another message"), S2048));
        assert!(!k.verify_pss::<Sha512>(&Sha512::digest(MSG), S2048), "another hash");
        assert!(!k.verify_pss::<Sha256>(&h[..31], S2048) && !k.verify_pss::<Sha256>(&[], S2048));
        assert!(!good::<Sha256>(include_bytes!("../testdata/rsa4096.der"), S2048), "another key");
        assert!(!k.verify_pss::<Sha256>(&h, include_bytes!("../testdata/rsa2048-pkcs1.sig")), "PKCS #1 v1.5, which TLS 1.3 forbids here");
        assert!(!k.verify_pss::<Sha256>(&h, include_bytes!("../testdata/rsa2048-salt20.sig")), "a salt of another length");
        for i in (0..S2048.len()).step_by(7) { let mut s = S2048.to_vec(); s[i] ^= 1; assert!(!k.verify_pss::<Sha256>(&h, &s), "byte {i}"); }
        for s in [&[][..], &S2048[1..], &[0; 256], &[0xFF; 256], &[S2048, &[0]].concat(), &[&[0], S2048].concat()] { assert!(!k.verify_pss::<Sha256>(&h, s)); }
        // 0 and 1 are their own powers; the signature plus the modulus is the same number again.
        let mut one = [0u8; 256]; one[255] = 1;
        assert!(!k.verify_pss::<Sha256>(&h, &one));
    }

    #[test]
    fn keys_that_are_none() {
        let n = [0xFFu8; 256];
        assert!(Key::new(&n, &[1, 0, 1]).is_some() && Key::new(&[&[0], &n[..]].concat(), &[3]).is_some());
        assert_eq!(Key::new(&n[..255], &[1, 0, 1]), None, "2040 bits");
        assert_eq!(Key::new(&[0xFF; 513], &[1, 0, 1]), None, "4104 bits");
        let mut even = n; even[255] = 0xFE;
        assert_eq!(Key::new(&even, &[1, 0, 1]), None);
        for e in [&[][..], &[0], &[1], &[2], &[1, 0, 0], &[1, 0, 0, 0, 1]] { assert_eq!(Key::new(&n, e), None, "{e:?}"); }
        assert_eq!(Key::new(&[], &[3]), None);
        // Extremes of the arithmetic end, whatever they answer.
        for e in [&[3][..], &[0xFF; 4]] { assert!(!Key::new(&[0xFF; 512], e).unwrap().verify_pss::<Sha256>(&[0; 32], &[0xFE; 512])); }
    }
}
