//! WPA2-Personal keys: PBKDF2 from passphrase and SSID to the PMK, the 802.11 PRF to the pairwise transient key,
//! the EAPOL-Key MIC (HMAC-SHA1-128) and key data unwrap (AES key wrap), and CCMP for data frames.
use crate::frame::{Header, Mac, F_PROTECTED, HDR_LEN, T_DATA};
use aes::Aes128;
use alloc::vec::Vec;
use ccm::aead::{generic_array::GenericArray, AeadInPlace, KeyInit};
use ccm::consts::{U13, U8};
use hmac::{Hmac, Mac as _};
use sha1::Sha1;
use zeroize::Zeroize;

type HmacSha1 = Hmac<Sha1>;
type Ccmp = ccm::Ccm<Aes128, U8, U13>;

/// The PMK of a WPA2-Personal network: PBKDF2-HMAC-SHA1 of the passphrase (8 to 63 characters) and the SSID,
/// 4096 rounds, 32 bytes.
pub fn pmk(passphrase: &[u8], ssid: &[u8]) -> Option<[u8; 32]> {
    if !(8..=63).contains(&passphrase.len()) || passphrase.iter().any(|&c| !(32..=126).contains(&c)) || ssid.is_empty() || ssid.len() > 32 { return None; }
    let mut out = [0u8; 32];
    pbkdf2::pbkdf2::<HmacSha1>(passphrase, ssid, 4096, &mut out).ok()?;
    Some(out)
}

fn hmac_sha1(key: &[u8], parts: &[&[u8]]) -> [u8; 20] {
    let mut m = <HmacSha1 as hmac::Mac>::new_from_slice(key).expect("any key length");
    for p in parts { m.update(p); }
    m.finalize().into_bytes().into()
}

/// The 802.11 PRF: HMAC-SHA1(K, A || 0 || B || i) for i = 0, 1, ..., cut to `out.len()` bytes.
pub fn prf(key: &[u8], label: &[u8], data: &[u8], out: &mut [u8]) {
    let mut i = 0u8;
    let mut at = 0;
    while at < out.len() {
        let block = hmac_sha1(key, &[label, &[0], data, &[i]]);
        let n = (out.len() - at).min(20);
        out[at..at + n].copy_from_slice(&block[..n]);
        at += n;
        i += 1;
    }
}

/// The pairwise transient key: KCK (EAPOL-Key MIC), KEK (key data) and TK (CCMP).
pub struct Ptk { pub kck: [u8; 16], pub kek: [u8; 16], pub tk: [u8; 16] }

impl Drop for Ptk { fn drop(&mut self) { self.kck.zeroize(); self.kek.zeroize(); self.tk.zeroize(); } }

/// PRF-384 of the PMK over both addresses and both nonces, each pair lower first.
pub fn ptk(pmk: &[u8; 32], aa: &Mac, spa: &Mac, anonce: &[u8; 32], snonce: &[u8; 32]) -> Ptk {
    let mut data = [0u8; 76];
    let (lo, hi) = if aa < spa { (aa, spa) } else { (spa, aa) };
    data[..6].copy_from_slice(lo);
    data[6..12].copy_from_slice(hi);
    let (lo, hi) = if anonce < snonce { (anonce, snonce) } else { (snonce, anonce) };
    data[12..44].copy_from_slice(lo);
    data[44..76].copy_from_slice(hi);
    let mut out = [0u8; 48];
    prf(pmk, b"Pairwise key expansion", &data, &mut out);
    let mut p = Ptk { kck: [0; 16], kek: [0; 16], tk: [0; 16] };
    p.kck.copy_from_slice(&out[..16]);
    p.kek.copy_from_slice(&out[16..32]);
    p.tk.copy_from_slice(&out[32..48]);
    out.zeroize();
    p
}

/// The EAPOL-Key MIC (key descriptor version 2): the first 16 bytes of HMAC-SHA1 over the frame, MIC zeroed.
pub fn eapol_mic(kck: &[u8; 16], frame: &[u8]) -> [u8; 16] {
    let h = hmac_sha1(kck, &[frame]);
    let mut m = [0u8; 16];
    m.copy_from_slice(&h[..16]);
    m
}

/// The pairwise transient key of an SAE (WPA3-Personal) association: the SHA-256 KDF over the same addresses and
/// nonces, lower first, 384 bits.
pub fn ptk_sha256(pmk: &[u8; 32], aa: &Mac, spa: &Mac, anonce: &[u8; 32], snonce: &[u8; 32]) -> Ptk {
    let mut data = [0u8; 76];
    let (lo, hi) = if aa < spa { (aa, spa) } else { (spa, aa) };
    data[..6].copy_from_slice(lo);
    data[6..12].copy_from_slice(hi);
    let (lo, hi) = if anonce < snonce { (anonce, snonce) } else { (snonce, anonce) };
    data[12..44].copy_from_slice(lo);
    data[44..76].copy_from_slice(hi);
    let mut out = [0u8; 48];
    crate::sae::kdf_sha256(pmk, b"Pairwise key expansion", &data, &mut out);
    let mut p = Ptk { kck: [0; 16], kek: [0; 16], tk: [0; 16] };
    p.kck.copy_from_slice(&out[..16]);
    p.kek.copy_from_slice(&out[16..32]);
    p.tk.copy_from_slice(&out[32..48]);
    out.zeroize();
    p
}

/// AES-128-CMAC.
pub fn cmac(key: &[u8; 16], parts: &[&[u8]]) -> [u8; 16] {
    let mut m = <cmac::Cmac<Aes128> as cmac::Mac>::new_from_slice(key).expect("16-byte key");
    for p in parts { cmac::Mac::update(&mut m, p); }
    cmac::Mac::finalize(m).into_bytes().into()
}

/// The EAPOL-Key MIC of an SAE association (key descriptor version 0, AKM 8): AES-128-CMAC over the frame, MIC
/// zeroed.
pub fn eapol_mic_cmac(kck: &[u8; 16], frame: &[u8]) -> [u8; 16] { cmac(kck, &[frame]) }

/// Constant-time comparison.
pub fn same(a: &[u8], b: &[u8]) -> bool { a.len() == b.len() && a.iter().zip(b).fold(0u8, |d, (x, y)| d | (x ^ y)) == 0 }

/// RFC 3394 AES key unwrap of EAPOL-Key data (key descriptor version 2).
pub fn unwrap(kek: &[u8; 16], wrapped: &[u8]) -> Option<Vec<u8>> {
    if wrapped.len() < 24 || wrapped.len() % 8 != 0 { return None; }
    let kw = aes_kw::KekAes128::from(*kek);
    let mut out = alloc::vec![0u8; wrapped.len() - 8];
    kw.unwrap(wrapped, &mut out).ok()?;
    Some(out)
}

/// RFC 3394 AES key wrap (the authenticator's side; tests).
pub fn wrap(kek: &[u8; 16], data: &[u8]) -> Option<Vec<u8>> {
    if data.len() < 16 || data.len() % 8 != 0 { return None; }
    let kw = aes_kw::KekAes128::from(*kek);
    let mut out = alloc::vec![0u8; data.len() + 8];
    kw.wrap(data, &mut out).ok()?;
    Some(out)
}

/// CCMP header length (PN and key id) and MIC length.
pub const CCMP_HDR: usize = 8;
pub const CCMP_MIC: usize = 8;

/// The CCM nonce: priority 0 (no QoS), the transmitter address, the packet number high byte first.
fn nonce(a2: &Mac, pn: u64, mgmt: bool) -> [u8; 13] {
    let mut n = [0u8; 13];
    // Protected management frames set the management bit of the nonce flags (802.11w).
    if mgmt { n[0] = 0x10; }
    n[1..7].copy_from_slice(a2);
    n[7..13].copy_from_slice(&pn.to_be_bytes()[2..8]);
    n
}

/// The additional authenticated data of a three-address frame: the frame control with retry, power management
/// and more-data masked and protected set (a data frame's subtype masked too; a management frame keeps its
/// subtype); the addresses; the fragment number alone.
fn aad(mpdu: &[u8]) -> [u8; 22] {
    let mut a = [0u8; 22];
    a[0] = if (mpdu[0] >> 2) & 3 == T_DATA { mpdu[0] & 0x8F } else { mpdu[0] };
    a[1] = (mpdu[1] & !0x38) | F_PROTECTED;
    a[2..20].copy_from_slice(&mpdu[4..22]);
    a[20] = mpdu[22] & 0x0F;
    a
}

/// Protects a data frame (header and plaintext body) with `tk`, packet number `pn` and key id `keyid`.
pub fn ccmp_encrypt(tk: &[u8; 16], keyid: u8, pn: u64, mpdu: &[u8]) -> Option<Vec<u8>> {
    let ty = (mpdu.first()? >> 2) & 3;
    if mpdu.len() < HDR_LEN || (ty != T_DATA && ty != crate::frame::T_MGMT) { return None; }
    let mut out = Vec::with_capacity(mpdu.len() + CCMP_HDR + CCMP_MIC);
    out.extend_from_slice(&mpdu[..HDR_LEN]);
    out[1] |= F_PROTECTED;
    let p = pn.to_le_bytes();
    out.extend_from_slice(&[p[0], p[1], 0, 0x20 | (keyid & 3) << 6, p[2], p[3], p[4], p[5]]);
    let mut body = mpdu[HDR_LEN..].to_vec();
    let a2: Mac = mpdu[10..16].try_into().ok()?;
    let mgmt = ty == crate::frame::T_MGMT;
    let tag = Ccmp::new(GenericArray::from_slice(tk)).encrypt_in_place_detached(GenericArray::from_slice(&nonce(&a2, pn, mgmt)), &aad(&out), &mut body).ok()?;
    out.extend_from_slice(&body);
    out.extend_from_slice(&tag);
    Some(out)
}

/// The key id and packet number of a protected data frame.
pub fn ccmp_header(mpdu: &[u8]) -> Option<(u8, u64)> {
    let h = mpdu.get(HDR_LEN..HDR_LEN + CCMP_HDR)?;
    if h[3] & 0x20 == 0 { return None; } // extended IV: always set for CCMP
    Some((h[3] >> 6, u64::from_le_bytes([h[0], h[1], h[4], h[5], h[6], h[7], 0, 0])))
}

/// Checks and decrypts a protected data frame: the header (protected bit cleared) and plaintext body.
pub fn ccmp_decrypt(tk: &[u8; 16], mpdu: &[u8]) -> Option<Vec<u8>> {
    if mpdu.len() < HDR_LEN + CCMP_HDR + CCMP_MIC || mpdu[1] & F_PROTECTED == 0 { return None; }
    let (_, pn) = ccmp_header(mpdu)?;
    let a2: Mac = mpdu[10..16].try_into().ok()?;
    let (body, tag) = mpdu[HDR_LEN + CCMP_HDR..].split_at(mpdu.len() - HDR_LEN - CCMP_HDR - CCMP_MIC);
    let mut plain = body.to_vec();
    let mgmt = (mpdu[0] >> 2) & 3 == crate::frame::T_MGMT;
    Ccmp::new(GenericArray::from_slice(tk)).decrypt_in_place_detached(GenericArray::from_slice(&nonce(&a2, pn, mgmt)), &aad(mpdu), &mut plain, GenericArray::from_slice(tag)).ok()?;
    let mut out = Vec::with_capacity(HDR_LEN + plain.len());
    out.extend_from_slice(&mpdu[..HDR_LEN]);
    out[1] &= !F_PROTECTED;
    out.extend_from_slice(&plain);
    Some(out)
}

/// A receive replay counter: packet numbers must rise.
#[derive(Clone, Copy, Debug, Default)]
pub struct Replay { last: Option<u64>, pub dropped: u64 }

impl Replay {
    pub fn accept(&mut self, pn: u64) -> bool {
        if self.last.is_some_and(|l| pn <= l) { self.dropped += 1; return false; }
        self.last = Some(pn);
        true
    }
}

/// The management MIC element (MME, id 76) of a group-addressed management frame: key id 4 or 5, a 48-bit
/// packet number, and the first 8 bytes of AES-128-CMAC over the masked frame control, the addresses and the body
/// with the MIC zeroed (BIP-CMAC-128). Returns the key id and packet number when the MIC checks with `igtk`.
pub fn bip_check(igtk: &[u8; 16], keyid: u16, mpdu: &[u8]) -> Option<u64> {
    if mpdu.len() < HDR_LEN + 18 { return None; }
    let mme = &mpdu[mpdu.len() - 18..];
    if mme[0] != 76 || mme[1] != 16 || u16::from_le_bytes([mme[2], mme[3]]) != keyid { return None; }
    let pn = u64::from_le_bytes([mme[4], mme[5], mme[6], mme[7], mme[8], mme[9], 0, 0]);
    let mut aad = [0u8; 20];
    aad[0] = mpdu[0];
    aad[1] = mpdu[1] & !0x38;
    aad[2..20].copy_from_slice(&mpdu[4..22]);
    let mut body = mpdu[24..].to_vec();
    let n = body.len();
    body[n - 8..].fill(0);
    let mic = cmac(igtk, &[&aad, &body]);
    same(&mic[..8], &mme[10..18]).then_some(pn)
}

/// Adds the MME to a group-addressed management frame (the access point's side; tests).
pub fn bip_protect(igtk: &[u8; 16], keyid: u16, pn: u64, mpdu: &[u8]) -> Vec<u8> {
    let mut f = mpdu.to_vec();
    f.extend_from_slice(&[76, 16]);
    f.extend_from_slice(&keyid.to_le_bytes());
    f.extend_from_slice(&pn.to_le_bytes()[..6]);
    f.extend_from_slice(&[0; 8]);
    let mut aad = [0u8; 20];
    aad[0] = f[0];
    aad[1] = f[1] & !0x38;
    aad[2..20].copy_from_slice(&f[4..22]);
    let mic = cmac(igtk, &[&aad, &f[24..]]);
    let n = f.len();
    f[n - 8..].copy_from_slice(&mic[..8]);
    f
}

/// True for a data frame header with the protected bit.
pub fn is_protected(h: &Header) -> bool { h.ty == T_DATA && h.flags & F_PROTECTED != 0 }
