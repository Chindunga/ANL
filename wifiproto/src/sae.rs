//! SAE (Simultaneous Authentication of Equals, IEEE 802.11-2020 12.4), the authentication of WPA3-Personal, on
//! the NIST P-256 group (group 19) with the password element found by hunting and pecking.
//!
//! Both sides derive a secret point (the PWE) from the password and both MAC addresses, then each sends a commit
//! (a scalar and an element) and a confirm (a MAC over both commits with the key they now share). Neither the
//! password nor anything that lets an eavesdropper test guesses against it crosses the air, and each run gives a
//! fresh PMK. The arithmetic comes from the `p256` crate; nothing here branches on the password except the
//! hunting-and-pecking loop, which always runs all 40 rounds.
use crate::frame::Mac;
use alloc::vec::Vec;
use hmac::{Hmac, Mac as _};
use p256::elliptic_curve::ops::Reduce;
use p256::elliptic_curve::point::{AffineCoordinates, DecompressPoint};
use p256::elliptic_curve::sec1::{FromSec1Point, ToSec1Point};
use p256::elliptic_curve::subtle::Choice;
use p256::elliptic_curve::{Field, PrimeField};
use p256::{AffinePoint, FieldBytes, ProjectivePoint, Scalar, Sec1Point};
use sha2::Sha256;
use zeroize::Zeroize;

type HmacSha256 = Hmac<Sha256>;

/// The finite cyclic group: NIST P-256.
pub const GROUP: u16 = 19;
/// Authentication algorithm number of SAE.
pub const ALG_SAE: u16 = 3;
/// Rounds of hunting and pecking (always all of them).
const ROUNDS: u8 = 40;
/// The prime of P-256, big-endian.
const P: [u8; 32] = [
    0xff, 0xff, 0xff, 0xff, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
];

fn hmac256(key: &[u8], parts: &[&[u8]]) -> [u8; 32] {
    let mut m = <HmacSha256 as hmac::Mac>::new_from_slice(key).expect("any key length");
    for p in parts { m.update(p); }
    m.finalize().into_bytes().into()
}

/// The 802.11 KDF with SHA-256: HMAC(key, i || label || context || bits), i from 1, both 16-bit little-endian,
/// cut to `out.len()` bytes.
pub fn kdf_sha256(key: &[u8], label: &[u8], context: &[u8], out: &mut [u8]) {
    let bits = ((out.len() * 8) as u16).to_le_bytes();
    let mut at = 0;
    let mut i = 1u16;
    while at < out.len() {
        let mut b = hmac256(key, &[&i.to_le_bytes(), label, context, &bits]);
        let n = (out.len() - at).min(32);
        out[at..at + n].copy_from_slice(&b[..n]);
        b.zeroize();
        at += n;
        i += 1;
    }
}

/// The password element: the first of 40 rounds whose derived value is the x of a point on the curve, with the y
/// whose parity matches the seed's last bit.
pub fn pwe(password: &[u8], a: &Mac, b: &Mac) -> Option<AffinePoint> {
    let mut addrs = [0u8; 12];
    let (hi, lo) = if a > b { (a, b) } else { (b, a) };
    addrs[..6].copy_from_slice(hi);
    addrs[6..].copy_from_slice(lo);
    let mut found: Option<AffinePoint> = None;
    for counter in 1..=ROUNDS {
        let mut seed = hmac256(&addrs, &[password, &[counter]]);
        let mut value = [0u8; 32];
        kdf_sha256(&seed, b"SAE Hunting and Pecking", &P, &mut value);
        if value < P {
            let x = FieldBytes::from(value);
            let pt: Option<AffinePoint> = AffinePoint::decompress(&x, Choice::from(seed[31] & 1)).into();
            if found.is_none() { found = pt; }
        }
        seed.zeroize();
        value.zeroize();
    }
    found
}

fn scalar_from(bytes: &[u8; 32]) -> Scalar { <Scalar as Reduce<FieldBytes>>::reduce(&FieldBytes::from(*bytes)) }

fn element_bytes(p: &AffinePoint) -> [u8; 64] {
    let e = p.to_sec1_point(false);
    let mut out = [0u8; 64];
    out[..32].copy_from_slice(e.x().expect("not the identity"));
    out[32..].copy_from_slice(e.y().expect("not the identity"));
    out
}

/// A peer's element (x then y): on the curve, or refused.
pub fn element_from(b: &[u8]) -> Option<AffinePoint> {
    let b: &[u8; 64] = b.try_into().ok()?;
    let (x, y): ([u8; 32], [u8; 32]) = (b[..32].try_into().ok()?, b[32..].try_into().ok()?);
    let e = Sec1Point::from_affine_coordinates(&x.into(), &y.into(), false);
    AffinePoint::from_sec1_point(&e).into()
}

/// A peer's scalar: 1 < s < r, or refused.
pub fn scalar_check(b: &[u8]) -> Option<Scalar> {
    let s: Option<Scalar> = Scalar::from_repr(<[u8; 32]>::try_from(b.get(..32)?).ok()?.into()).into();
    s.filter(|s| !bool::from(s.is_zero()) && *s != Scalar::ONE)
}

/// One side of an SAE exchange.
pub struct Sae {
    pwe: AffinePoint,
    rand: Scalar,
    pub scalar: [u8; 32],
    pub element: [u8; 64],
    peer: Option<([u8; 32], [u8; 64])>,
    kck: [u8; 32],
    pmk: [u8; 32],
    pmkid: [u8; 16],
    /// Our send-confirm counter.
    pub send_confirm: u16,
}

impl Drop for Sae {
    fn drop(&mut self) { self.kck.zeroize(); self.pmk.zeroize(); self.rand = Scalar::ZERO; }
}

impl Sae {
    /// Starts an exchange between `own` and `peer` for `password`. `random` is 64 fresh secret bytes (the private
    /// rand and the mask). None if no password element was found (in practice never) or the random bytes were
    /// unusable.
    pub fn new(password: &[u8], own: &Mac, peer: &Mac, random: &[u8; 64]) -> Option<Sae> {
        if password.is_empty() { return None; }
        let pwe = pwe(password, own, peer)?;
        let rand = scalar_from(random[..32].try_into().unwrap());
        let mask = scalar_from(random[32..].try_into().unwrap());
        let scalar = rand + mask;
        if bool::from(rand.is_zero()) || bool::from(mask.is_zero()) || bool::from(scalar.is_zero()) || scalar == Scalar::ONE { return None; }
        // The element is the inverse of mask * PWE.
        let el = (-(ProjectivePoint::from(pwe) * mask)).to_affine();
        Some(Sae { pwe, rand, scalar: scalar.to_bytes().into(), element: element_bytes(&el), peer: None, kck: [0; 32], pmk: [0; 32], pmkid: [0; 16], send_confirm: 0 })
    }

    /// The commit's fields after the status: group, scalar, element.
    pub fn commit(&self) -> Vec<u8> {
        let mut v = Vec::with_capacity(98);
        v.extend_from_slice(&GROUP.to_le_bytes());
        v.extend_from_slice(&self.scalar);
        v.extend_from_slice(&self.element);
        v
    }

    /// The peer's commit (its fields after the status): checks it and derives the shared keys.
    pub fn on_commit(&mut self, b: &[u8]) -> Result<(), &'static str> {
        if b.len() < 98 || u16::from_le_bytes([b[0], b[1]]) != GROUP { return Err("the access point offered another SAE group"); }
        let s = scalar_check(&b[2..34]).ok_or("the access point's SAE scalar is out of range")?;
        let e = element_from(&b[34..98]).ok_or("the access point's SAE element is not on the curve")?;
        // A reflected commit (our own fields sent back) would let an attacker skip the password.
        if b[2..34] == self.scalar || b[34..98] == self.element { return Err("the access point reflected our SAE commit"); }
        let k = ((ProjectivePoint::from(self.pwe) * s + ProjectivePoint::from(e)) * self.rand).to_affine();
        if bool::from(k.is_identity()) { return Err("the SAE exchange gave no shared secret"); }
        let mut kx: [u8; 32] = k.x().into();
        let mut keyseed = hmac256(&[0u8; 32], &[&kx]);
        let own = scalar_from(&self.scalar);
        let sum: [u8; 32] = (own + s).to_bytes().into();
        let mut out = [0u8; 64];
        kdf_sha256(&keyseed, b"SAE KCK and PMK", &sum, &mut out);
        self.kck.copy_from_slice(&out[..32]);
        self.pmk.copy_from_slice(&out[32..]);
        self.pmkid.copy_from_slice(&sum[..16]);
        out.zeroize(); keyseed.zeroize(); kx.zeroize();
        let mut ps = [0u8; 32]; ps.copy_from_slice(&b[2..34]);
        let mut pe = [0u8; 64]; pe.copy_from_slice(&b[34..98]);
        self.peer = Some((ps, pe));
        Ok(())
    }

    fn confirm_of(&self, send_confirm: u16, first: (&[u8; 32], &[u8; 64]), second: (&[u8; 32], &[u8; 64])) -> [u8; 32] {
        hmac256(&self.kck, &[&send_confirm.to_le_bytes(), first.0, first.1, second.0, second.1])
    }

    /// Our confirm's fields after the status: send-confirm, then the confirm value. Needs the peer's commit.
    pub fn confirm(&mut self) -> Option<Vec<u8>> {
        let (ps, pe) = self.peer?;
        self.send_confirm = self.send_confirm.wrapping_add(1);
        let c = self.confirm_of(self.send_confirm, (&self.scalar, &self.element), (&ps, &pe));
        let mut v = Vec::with_capacity(34);
        v.extend_from_slice(&self.send_confirm.to_le_bytes());
        v.extend_from_slice(&c);
        Some(v)
    }

    /// Checks the peer's confirm (its fields after the status).
    pub fn check_confirm(&self, b: &[u8]) -> bool {
        let Some((ps, pe)) = self.peer else { return false };
        if b.len() < 34 { return false; }
        let want = self.confirm_of(u16::from_le_bytes([b[0], b[1]]), (&ps, &pe), (&self.scalar, &self.element));
        crate::keys::same(&want, &b[2..34])
    }

    /// The PMK and PMKID this exchange gave (after the peer's commit).
    pub fn pmk(&self) -> Option<([u8; 32], [u8; 16])> { self.peer.map(|_| (self.pmk, self.pmkid)) }
}
