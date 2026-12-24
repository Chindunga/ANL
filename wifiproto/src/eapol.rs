//! EAPOL-Key frames (IEEE 802.1X, RSN key descriptor) of the 4-way handshake, and the key data elements a station
//! reads from message 3.
use alloc::vec::Vec;

/// Key information bits.
pub const KI_VER_HMAC_SHA1_AES: u16 = 2;
/// Key descriptor version 0: the AKM defines the MIC and key wrap (SAE: AES-128-CMAC and AES key wrap).
pub const KI_VER_AKM: u16 = 0;
pub const KI_PAIRWISE: u16 = 1 << 3;
pub const KI_INSTALL: u16 = 1 << 6;
pub const KI_ACK: u16 = 1 << 7;
pub const KI_MIC: u16 = 1 << 8;
pub const KI_SECURE: u16 = 1 << 9;
pub const KI_ENCRYPTED: u16 = 1 << 12;

const DESC_RSN: u8 = 2;
/// Offsets in the frame (from the EAPOL header).
pub const OFF_MIC: usize = 81;
pub const FIXED: usize = 99;

/// One EAPOL-Key frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Key {
    pub info: u16,
    pub key_len: u16,
    pub replay: u64,
    pub nonce: [u8; 32],
    pub rsc: [u8; 8],
    pub mic: [u8; 16],
    pub data: Vec<u8>,
}

impl Key {
    pub fn parse(b: &[u8]) -> Option<Key> {
        if b.len() < FIXED || b[1] != 3 || b[4] != DESC_RSN { return None; }
        let body_len = u16::from_be_bytes([b[2], b[3]]) as usize;
        if 4 + body_len > b.len() || body_len < FIXED - 4 { return None; }
        let data_len = u16::from_be_bytes([b[97], b[98]]) as usize;
        if FIXED + data_len > 4 + body_len { return None; }
        let mut k = Key { info: u16::from_be_bytes([b[5], b[6]]), key_len: u16::from_be_bytes([b[7], b[8]]), replay: u64::from_be_bytes(b[9..17].try_into().ok()?),
            nonce: [0; 32], rsc: [0; 8], mic: [0; 16], data: b[FIXED..FIXED + data_len].to_vec() };
        k.nonce.copy_from_slice(&b[17..49]);
        k.rsc.copy_from_slice(&b[65..73]);
        k.mic.copy_from_slice(&b[81..97]);
        Some(k)
    }

    /// The frame, MIC as stored (zero it before computing one).
    pub fn build(&self) -> Vec<u8> {
        let mut v = Vec::with_capacity(FIXED + self.data.len());
        v.push(2); // 802.1X-2004
        v.push(3); // EAPOL-Key
        v.extend_from_slice(&((FIXED - 4 + self.data.len()) as u16).to_be_bytes());
        v.push(DESC_RSN);
        v.extend_from_slice(&self.info.to_be_bytes());
        v.extend_from_slice(&self.key_len.to_be_bytes());
        v.extend_from_slice(&self.replay.to_be_bytes());
        v.extend_from_slice(&self.nonce);
        v.extend_from_slice(&[0; 16]); // key IV
        v.extend_from_slice(&self.rsc);
        v.extend_from_slice(&[0; 8]);
        v.extend_from_slice(&self.mic);
        v.extend_from_slice(&(self.data.len() as u16).to_be_bytes());
        v.extend_from_slice(&self.data);
        v
    }
}

/// The frame with its MIC field zeroed, as the MIC is computed over it.
pub fn without_mic(frame: &[u8]) -> Vec<u8> {
    let mut v = frame.to_vec();
    if v.len() >= OFF_MIC + 16 { v[OFF_MIC..OFF_MIC + 16].fill(0); }
    v
}

/// The group key in message 3's key data: (key id, key) from the GTK key data element (OUI 00-0F-AC, type 1).
pub fn gtk(data: &[u8]) -> Option<(u8, [u8; 16])> {
    let mut at = 0;
    while at + 2 <= data.len() {
        let (id, n) = (data[at], data[at + 1] as usize);
        if id == 0xDD && n == 0 { break; } // padding
        let body = data.get(at + 2..at + 2 + n)?;
        if id == 0xDD && n >= 6 + 16 && body[..4] == [0x00, 0x0F, 0xAC, 1] {
            let mut k = [0u8; 16];
            k.copy_from_slice(&body[6..22]);
            return Some((body[4] & 3, k));
        }
        at += 2 + n;
    }
    None
}

/// The integrity group key in message 3's key data (protected management frames): (key id, IPN, IGTK) from the
/// IGTK key data element (OUI 00-0F-AC, type 9).
pub fn igtk(data: &[u8]) -> Option<(u16, u64, [u8; 16])> {
    let mut at = 0;
    while at + 2 <= data.len() {
        let (id, n) = (data[at], data[at + 1] as usize);
        if id == 0xDD && n == 0 { break; }
        let body = data.get(at + 2..at + 2 + n)?;
        if id == 0xDD && n >= 4 + 2 + 6 + 16 && body[..4] == [0x00, 0x0F, 0xAC, 9] {
            let keyid = u16::from_le_bytes([body[4], body[5]]);
            let ipn = u64::from_le_bytes([body[6], body[7], body[8], body[9], body[10], body[11], 0, 0]);
            let mut k = [0u8; 16];
            k.copy_from_slice(&body[12..28]);
            return Some((keyid, ipn, k));
        }
        at += 2 + n;
    }
    None
}

/// The RSN element in key data (message 3 repeats the access point's, which must match its beacon's).
pub fn rsn_ie(data: &[u8]) -> Option<&[u8]> {
    crate::frame::elements(data).find(|(id, _)| *id == crate::frame::IE_RSN).map(|(_, b)| b)
}

/// Key data padded for AES key wrap: 0xDD then zeros, to a multiple of 8 and at least 16 bytes.
pub fn pad(mut d: Vec<u8>) -> Vec<u8> {
    if d.len() < 16 || d.len() % 8 != 0 {
        d.push(0xDD);
        while d.len() < 16 || d.len() % 8 != 0 { d.push(0); }
    }
    d
}
