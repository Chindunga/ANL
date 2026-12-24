//! 802.11 frames: the MAC header, the management frames a station sends and reads, information elements, and data
//! frames carrying Ethernet payloads behind an LLC/SNAP header.
use alloc::vec::Vec;

pub type Mac = [u8; 6];
pub const BROADCAST: Mac = [0xFF; 6];

// Frame control, first byte: type (bits 2-3) and subtype (bits 4-7).
pub const T_MGMT: u8 = 0;
pub const T_DATA: u8 = 2;
pub const ST_ASSOC_REQ: u8 = 0;
pub const ST_ASSOC_RESP: u8 = 1;
pub const ST_PROBE_REQ: u8 = 4;
pub const ST_PROBE_RESP: u8 = 5;
pub const ST_BEACON: u8 = 8;
pub const ST_DISASSOC: u8 = 10;
pub const ST_AUTH: u8 = 11;
pub const ST_DEAUTH: u8 = 12;
// Frame control, second byte: flags.
pub const F_TO_DS: u8 = 0x01;
pub const F_FROM_DS: u8 = 0x02;
pub const F_PROTECTED: u8 = 0x40;

/// Capability field bits.
pub const CAP_ESS: u16 = 0x0001;
pub const CAP_PRIVACY: u16 = 0x0010;

/// Information element ids.
pub const IE_SSID: u8 = 0;
pub const IE_RATES: u8 = 1;
pub const IE_DS: u8 = 3;
pub const IE_RSN: u8 = 48;

/// Suite selectors (OUI 00-0F-AC).
pub const SUITE_CCMP: [u8; 4] = [0x00, 0x0F, 0xAC, 4];
pub const SUITE_PSK: [u8; 4] = [0x00, 0x0F, 0xAC, 2];
pub const SUITE_SAE: [u8; 4] = [0x00, 0x0F, 0xAC, 8];
/// Group management cipher of protected management frames: BIP-CMAC-128.
pub const SUITE_BIP: [u8; 4] = [0x00, 0x0F, 0xAC, 6];
/// RSN capabilities: management frame protection capable and required.
pub const RSN_MFPC: u16 = 0x0080;
pub const RSN_MFPR: u16 = 0x0040;

/// LLC/SNAP header in front of an EtherType.
pub const SNAP: [u8; 6] = [0xAA, 0xAA, 0x03, 0x00, 0x00, 0x00];
pub const ETH_EAPOL: u16 = 0x888E;

/// A parsed MAC header (three addresses; four-address frames are not used by a station).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Header {
    pub ty: u8,
    pub subtype: u8,
    pub flags: u8,
    pub a1: Mac,
    pub a2: Mac,
    pub a3: Mac,
    pub seq: u16,
}

pub const HDR_LEN: usize = 24;

fn mac_at(b: &[u8], i: usize) -> Mac { let mut m = [0; 6]; m.copy_from_slice(&b[i..i + 6]); m }

impl Header {
    pub fn parse(b: &[u8]) -> Option<Header> {
        if b.len() < HDR_LEN { return None; }
        let fc = b[0];
        if fc & 0x03 != 0 { return None; } // protocol version 0 only
        let flags = b[1];
        if flags & (F_TO_DS | F_FROM_DS) == F_TO_DS | F_FROM_DS { return None; } // four-address
        Some(Header { ty: (fc >> 2) & 3, subtype: fc >> 4, flags, a1: mac_at(b, 4), a2: mac_at(b, 10), a3: mac_at(b, 16), seq: u16::from_le_bytes([b[22], b[23]]) >> 4 })
    }
    pub fn write(&self, out: &mut Vec<u8>) {
        out.push(self.ty << 2 | self.subtype << 4);
        out.push(self.flags);
        out.extend_from_slice(&[0, 0]); // duration: the radio fills it in
        out.extend_from_slice(&self.a1);
        out.extend_from_slice(&self.a2);
        out.extend_from_slice(&self.a3);
        out.extend_from_slice(&(self.seq << 4).to_le_bytes());
    }
}

/// Information elements, as (id, body) pairs; a truncated element ends the list.
pub fn elements(mut b: &[u8]) -> impl Iterator<Item = (u8, &[u8])> {
    core::iter::from_fn(move || {
        if b.len() < 2 || b.len() < 2 + b[1] as usize { return None; }
        let (id, n) = (b[0], b[1] as usize);
        let body = &b[2..2 + n];
        b = &b[2 + n..];
        Some((id, body))
    })
}

pub fn put_ie(out: &mut Vec<u8>, id: u8, body: &[u8]) { out.push(id); out.push(body.len() as u8); out.extend_from_slice(body); }

/// The RSN element a WPA2-Personal station offers and accepts: CCMP for group and pairwise traffic, PSK.
pub fn rsn_psk_ccmp() -> Vec<u8> {
    let mut v = Vec::with_capacity(20);
    v.extend_from_slice(&1u16.to_le_bytes());
    v.extend_from_slice(&SUITE_CCMP);
    v.extend_from_slice(&1u16.to_le_bytes());
    v.extend_from_slice(&SUITE_CCMP);
    v.extend_from_slice(&1u16.to_le_bytes());
    v.extend_from_slice(&SUITE_PSK);
    v.extend_from_slice(&0u16.to_le_bytes());
    v
}

/// The RSN element a WPA3-Personal station offers and accepts: CCMP, SAE, management frame protection required,
/// BIP-CMAC-128 for group-addressed management frames.
pub fn rsn_sae_ccmp() -> Vec<u8> {
    let mut v = Vec::with_capacity(26);
    v.extend_from_slice(&1u16.to_le_bytes());
    v.extend_from_slice(&SUITE_CCMP);
    v.extend_from_slice(&1u16.to_le_bytes());
    v.extend_from_slice(&SUITE_CCMP);
    v.extend_from_slice(&1u16.to_le_bytes());
    v.extend_from_slice(&SUITE_SAE);
    v.extend_from_slice(&(RSN_MFPC | RSN_MFPR).to_le_bytes());
    v.extend_from_slice(&0u16.to_le_bytes()); // no PMKIDs
    v.extend_from_slice(&SUITE_BIP);
    v
}

/// What a network asks of a station.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Security {
    Open,
    /// WPA2-Personal: PSK and CCMP.
    Wpa2Psk,
    /// WPA3-Personal: SAE, CCMP and protected management frames (offered alone, or with PSK in transition mode,
    /// where the station takes SAE).
    Wpa3Sae,
    /// Anything else (WEP, WPA1/TKIP, enterprise, SAE): listed, not joined.
    Unsupported,
}

impl Security {
    pub fn name(self) -> &'static str { match self { Security::Open => "open", Security::Wpa2Psk => "WPA2-Personal", Security::Wpa3Sae => "WPA3-Personal", Security::Unsupported => "unsupported security" } }
}

/// Reads an RSN element: WPA2-PSK with CCMP for both group and pairwise traffic, or something else.
pub fn rsn_security(body: &[u8]) -> Security {
    let rd16 = |i: usize| body.get(i..i + 2).map(|s| u16::from_le_bytes([s[0], s[1]]));
    if rd16(0) != Some(1) || body.get(2..6) != Some(&SUITE_CCMP[..]) { return Security::Unsupported; }
    let Some(np) = rd16(6) else { return Security::Unsupported };
    let mut at = 8;
    let mut ccmp = false;
    for _ in 0..np { if body.get(at..at + 4) == Some(&SUITE_CCMP[..]) { ccmp = true; } at += 4; }
    let Some(na) = rd16(at) else { return Security::Unsupported };
    at += 2;
    let (mut psk, mut sae) = (false, false);
    for _ in 0..na {
        match body.get(at..at + 4) { Some(s) if s == SUITE_PSK => psk = true, Some(s) if s == SUITE_SAE => sae = true, _ => {} }
        at += 4;
    }
    if !ccmp || at > body.len() { return Security::Unsupported; }
    // SAE needs management frame protection (capable at least; this station always uses it).
    let caps = rd16(at).unwrap_or(0);
    if sae && caps & RSN_MFPC != 0 { return Security::Wpa3Sae; }
    // A network that requires protected management frames with PSK alone is not one this station joins.
    if psk && caps & RSN_MFPR == 0 { Security::Wpa2Psk } else { Security::Unsupported }
}

/// A network seen in a beacon or probe response.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bss {
    pub bssid: Mac,
    pub ssid: Vec<u8>,
    pub channel: u8,
    /// Signal strength the medium reported (dBm).
    pub signal: i8,
    pub security: Security,
    pub beacon_ms: u16,
}

/// Reads a beacon or probe response body (after the MAC header).
pub fn parse_bss(h: &Header, body: &[u8], signal: i8) -> Option<Bss> {
    if body.len() < 12 { return None; }
    let interval = u16::from_le_bytes([body[8], body[9]]);
    let cap = u16::from_le_bytes([body[10], body[11]]);
    if cap & CAP_ESS == 0 { return None; }
    let (mut ssid, mut channel, mut rsn) = (None, 0u8, None);
    for (id, v) in elements(&body[12..]) {
        match id {
            IE_SSID if v.len() <= 32 => ssid = Some(v.to_vec()),
            IE_DS if v.len() == 1 => channel = v[0],
            IE_RSN => rsn = Some(rsn_security(v)),
            _ => {}
        }
    }
    let security = match (cap & CAP_PRIVACY != 0, rsn) {
        (false, None) => Security::Open,
        (true, Some(s)) => s,
        _ => Security::Unsupported,
    };
    Some(Bss { bssid: h.a3, ssid: ssid?, channel, signal, security, beacon_ms: interval })
}

fn mgmt(subtype: u8, da: Mac, sa: Mac, bssid: Mac, seq: u16) -> Vec<u8> {
    let mut v = Vec::with_capacity(96);
    Header { ty: T_MGMT, subtype, flags: 0, a1: da, a2: sa, a3: bssid, seq }.write(&mut v);
    v
}

/// Basic rates a station offers (1, 2, 5.5, 11, 6, 12, 24 Mb/s; the first four basic).
const RATES: [u8; 8] = [0x82, 0x84, 0x8B, 0x96, 0x0C, 0x18, 0x30, 0x48];

/// A probe request for every network (wildcard SSID) or for one.
pub fn probe_request(sa: Mac, seq: u16, ssid: &[u8]) -> Vec<u8> {
    let mut v = mgmt(ST_PROBE_REQ, BROADCAST, sa, BROADCAST, seq);
    put_ie(&mut v, IE_SSID, ssid);
    put_ie(&mut v, IE_RATES, &RATES);
    v
}

/// Open-system authentication, transaction `n`.
pub fn auth(da: Mac, sa: Mac, bssid: Mac, seq: u16, n: u16, status: u16) -> Vec<u8> {
    let mut v = mgmt(ST_AUTH, da, sa, bssid, seq);
    v.extend_from_slice(&0u16.to_le_bytes());
    v.extend_from_slice(&n.to_le_bytes());
    v.extend_from_slice(&status.to_le_bytes());
    v
}

/// An SAE authentication frame: algorithm 3, transaction 1 (commit) or 2 (confirm), status, then `fields`.
pub fn auth_sae(da: Mac, sa: Mac, bssid: Mac, seq: u16, n: u16, status: u16, fields: &[u8]) -> Vec<u8> {
    let mut v = mgmt(ST_AUTH, da, sa, bssid, seq);
    v.extend_from_slice(&crate::sae::ALG_SAE.to_le_bytes());
    v.extend_from_slice(&n.to_le_bytes());
    v.extend_from_slice(&status.to_le_bytes());
    v.extend_from_slice(fields);
    v
}

/// (algorithm, transaction, status) of an authentication frame body.
pub fn parse_auth(body: &[u8]) -> Option<(u16, u16, u16)> {
    if body.len() < 6 { return None; }
    let r = |i: usize| u16::from_le_bytes([body[i], body[i + 1]]);
    Some((r(0), r(2), r(4)))
}

/// An association request: the network's SSID, our rates, and our RSN element for WPA2.
pub fn assoc_request(bssid: Mac, sa: Mac, seq: u16, ssid: &[u8], rsn: Option<&[u8]>) -> Vec<u8> {
    let mut v = mgmt(ST_ASSOC_REQ, bssid, sa, bssid, seq);
    let cap = CAP_ESS | if rsn.is_some() { CAP_PRIVACY } else { 0 };
    v.extend_from_slice(&cap.to_le_bytes());
    v.extend_from_slice(&10u16.to_le_bytes()); // listen interval, in beacons
    put_ie(&mut v, IE_SSID, ssid);
    put_ie(&mut v, IE_RATES, &RATES);
    if let Some(r) = rsn { put_ie(&mut v, IE_RSN, r); }
    v
}

/// (status, association id) of an association response body.
pub fn parse_assoc_resp(body: &[u8]) -> Option<(u16, u16)> {
    if body.len() < 6 { return None; }
    Some((u16::from_le_bytes([body[2], body[3]]), u16::from_le_bytes([body[4], body[5]]) & 0x3FFF))
}

/// A deauthentication with `reason`.
pub fn deauth(da: Mac, sa: Mac, bssid: Mac, seq: u16, reason: u16) -> Vec<u8> {
    let mut v = mgmt(ST_DEAUTH, da, sa, bssid, seq);
    v.extend_from_slice(&reason.to_le_bytes());
    v
}

/// A data frame from a station to its access point (to the distribution system): `payload` of `ethertype`, for
/// `da`, behind an LLC/SNAP header. Not yet protected.
pub fn data_to_ds(bssid: Mac, sa: Mac, da: Mac, seq: u16, ethertype: u16, payload: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(HDR_LEN + 8 + payload.len() + 16);
    Header { ty: T_DATA, subtype: 0, flags: F_TO_DS, a1: bssid, a2: sa, a3: da, seq }.write(&mut v);
    v.extend_from_slice(&SNAP);
    v.extend_from_slice(&ethertype.to_be_bytes());
    v.extend_from_slice(payload);
    v
}

/// (ethertype, payload) behind an LLC/SNAP header.
pub fn parse_snap(body: &[u8]) -> Option<(u16, &[u8])> {
    if body.len() < 8 || body[..6] != SNAP { return None; }
    Some((u16::from_be_bytes([body[6], body[7]]), &body[8..]))
}

/// An Ethernet frame (destination, source, EtherType, payload).
pub fn ethernet(da: Mac, sa: Mac, ethertype: u16, payload: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(14 + payload.len());
    v.extend_from_slice(&da);
    v.extend_from_slice(&sa);
    v.extend_from_slice(&ethertype.to_be_bytes());
    v.extend_from_slice(payload);
    v
}
