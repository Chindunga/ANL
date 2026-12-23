//! Test vectors from the standard, and the station against an access point (authenticator) written here.
use crate::eapol::{self, Key};
use crate::frame::{self, Header, Mac, Security, BROADCAST, ETH_EAPOL, F_FROM_DS, HDR_LEN, T_DATA, T_MGMT};
use crate::keys;
use crate::sta::{Event, State, Sta};
use alloc::vec;
use alloc::vec::Vec;

fn hex(s: &str) -> Vec<u8> { (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect() }

#[test]
fn psk_vectors() {
    // IEEE 802.11 Annex J.4.
    assert_eq!(keys::pmk(b"password", b"IEEE").unwrap().to_vec(), hex("f42c6fc52df0ebef9ebb4b90b38a5f902e83fe1b135a70e23aed762e9710a12e"));
    assert_eq!(keys::pmk(b"ThisIsAPassword", b"ThisIsASSID").unwrap().to_vec(), hex("0dc0d6eb90555ed6419756b9a15ec3e3209b63df707dd508d14581f8982721af"));
    assert!(keys::pmk(b"short", b"IEEE").is_none());
    assert!(keys::pmk(&[b'a'; 64], b"IEEE").is_none());
}

#[test]
fn prf_vector() {
    // IEEE 802.11 Annex J.3 (PRF-512).
    let mut out = [0u8; 64];
    keys::prf(&[0x0b; 20], b"prefix", b"Hi There", &mut out);
    assert_eq!(out.to_vec(), hex("bcd4c650b30b9684951829e0d75f9d54b862175ed9f00606e17d8da35402ffee75df78c3d31e0f889f012120c0862beb67753e7439ae242edb8373698356cf5a"));
}

#[test]
fn key_wrap_vector() {
    // RFC 3394 4.1.
    let kek: [u8; 16] = hex("000102030405060708090A0B0C0D0E0F").try_into().unwrap();
    let w = keys::wrap(&kek, &hex("00112233445566778899AABBCCDDEEFF")).unwrap();
    assert_eq!(w, hex("1FA68B0A8112B447AEF34BD8FB5A7B829D3E862371D2CFE5"));
    assert_eq!(keys::unwrap(&kek, &w).unwrap(), hex("00112233445566778899AABBCCDDEEFF"));
    let mut bad = w.clone();
    bad[3] ^= 1;
    assert!(keys::unwrap(&kek, &bad).is_none());
}

#[test]
fn ccmp_vector() {
    // IEEE 802.11 Annex J.6.4: the header, plaintext, packet number and key give this ciphertext and MIC.
    let tk: [u8; 16] = hex("c97c1f67ce371185514a8a19f2bdd52f").try_into().unwrap();
    let mut mpdu = hex("0848c32c0fd2e128a57c5030f1844408abaea5b8fcba8033");
    mpdu.extend_from_slice(&hex("f8ba1a55d02f85ae967bb62fb6cda8eb7e78a050"));
    let pn = 0xB503_9776_E70C;
    let c = keys::ccmp_encrypt(&tk, 0, pn, &mpdu).unwrap();
    assert_eq!(&c[HDR_LEN + 8..], &hex("f3d0a2fe9a3dbf2342a643e43246e80c3c04d0197845ce0b16f97623")[..]);
    assert_eq!(keys::ccmp_header(&c), Some((0, pn)));
    let p = keys::ccmp_decrypt(&tk, &c).unwrap();
    assert_eq!(&p[HDR_LEN..], &mpdu[HDR_LEN..]);
    let mut bad = c.clone();
    bad[HDR_LEN + 9] ^= 0x80;
    assert!(keys::ccmp_decrypt(&tk, &bad).is_none());
}

#[test]
fn elements_and_rsn() {
    let rsn = frame::rsn_psk_ccmp();
    assert_eq!(frame::rsn_security(&rsn), Security::Wpa2Psk);
    let mut tkip = rsn.clone();
    tkip[5] = 2; // group cipher TKIP
    assert_eq!(frame::rsn_security(&tkip), Security::Unsupported);
    assert_eq!(frame::rsn_security(&rsn[..10]), Security::Unsupported);
    let mut ies = Vec::new();
    frame::put_ie(&mut ies, 0, b"net");
    ies.extend_from_slice(&[3, 9, 1]); // truncated: ends the list
    let v: Vec<_> = frame::elements(&ies).collect();
    assert_eq!(v, vec![(0u8, &b"net"[..])]);
    assert_eq!(eapol::pad(vec![1, 2, 3]).len(), 16);
    assert_eq!(eapol::pad(vec![0; 24]).len(), 24);
}

/// An access point: beacons, answers probes, authentication and association, runs the 4-way handshake as
/// authenticator, and carries data both ways (pairwise and group keys).
struct Ap {
    bssid: Mac,
    ssid: Vec<u8>,
    pmk: Option<[u8; 32]>,
    anonce: [u8; 32],
    gtk: [u8; 16],
    sta: Option<Mac>,
    ptk: Option<keys::Ptk>,
    replay: u64,
    installed: bool,
    pn: u64,
    group_pn: u64,
    seq: u16,
    got: Vec<Vec<u8>>,
}

impl Ap {
    fn new(ssid: &[u8], pass: Option<&[u8]>) -> Ap {
        Ap { bssid: [0x02, 0xA0, 0, 0, 0, 1], ssid: ssid.to_vec(), pmk: pass.map(|p| keys::pmk(p, ssid).unwrap()), anonce: [0x5A; 32], gtk: [0x47; 16], sta: None,
            ptk: None, replay: 1, installed: false, pn: 0, group_pn: 0, seq: 0, got: Vec::new() }
    }
    fn hdr(&mut self, ty: u8, subtype: u8, flags: u8, a1: Mac, a3: Mac) -> Vec<u8> {
        self.seq += 1;
        let mut v = Vec::new();
        Header { ty, subtype, flags, a1, a2: self.bssid, a3, seq: self.seq }.write(&mut v);
        v
    }
    fn beacon(&mut self) -> Vec<u8> {
        let mut v = self.hdr(T_MGMT, frame::ST_BEACON, 0, BROADCAST, self.bssid);
        v.extend_from_slice(&[0; 8]);
        v.extend_from_slice(&100u16.to_le_bytes());
        let cap = frame::CAP_ESS | if self.pmk.is_some() { frame::CAP_PRIVACY } else { 0 };
        v.extend_from_slice(&cap.to_le_bytes());
        frame::put_ie(&mut v, frame::IE_SSID, &self.ssid.clone());
        frame::put_ie(&mut v, frame::IE_DS, &[6]);
        if self.pmk.is_some() { frame::put_ie(&mut v, frame::IE_RSN, &frame::rsn_psk_ccmp()); }
        v
    }
    fn data_from_ds(&mut self, da: Mac, sa: Mac, ethertype: u16, payload: &[u8]) -> Vec<u8> {
        let mut v = self.hdr(T_DATA, 0, F_FROM_DS, da, sa);
        v.extend_from_slice(&frame::SNAP);
        v.extend_from_slice(&ethertype.to_be_bytes());
        v.extend_from_slice(payload);
        if !self.installed { return v; }
        if da[0] & 1 == 1 { self.group_pn += 1; keys::ccmp_encrypt(&self.gtk, 1, self.group_pn, &v).unwrap() } else { self.pn += 1; keys::ccmp_encrypt(&self.ptk.as_ref().unwrap().tk, 0, self.pn, &v).unwrap() }
    }
    fn eapol(&mut self, k: Key) -> Vec<u8> {
        let mut f = k.build();
        if k.info & eapol::KI_MIC != 0 { let m = keys::eapol_mic(&self.ptk.as_ref().unwrap().kck, &f); f[eapol::OFF_MIC..eapol::OFF_MIC + 16].copy_from_slice(&m); }
        let sta = self.sta.unwrap();
        self.data_from_ds(sta, self.bssid, ETH_EAPOL, &f)
    }
    /// One frame from the station; the frames the access point sends back.
    fn hear(&mut self, mpdu: &[u8]) -> Vec<Vec<u8>> {
        let h = Header::parse(mpdu).unwrap();
        let body = &mpdu[HDR_LEN..];
        match (h.ty, h.subtype) {
            (T_MGMT, frame::ST_PROBE_REQ) => {
                let mut b = self.beacon();
                b[0] = frame::ST_PROBE_RESP << 4;
                b[4..10].copy_from_slice(&h.a2);
                vec![b]
            }
            (T_MGMT, frame::ST_AUTH) if h.a1 == self.bssid => {
                self.sta = Some(h.a2);
                vec![frame::auth(h.a2, self.bssid, self.bssid, 9, 2, 0)]
            }
            (T_MGMT, frame::ST_ASSOC_REQ) if Some(h.a2) == self.sta => {
                let mut r = self.hdr(T_MGMT, frame::ST_ASSOC_RESP, 0, h.a2, self.bssid);
                r.extend_from_slice(&[0x11, 0, 0, 0, 0x01, 0xC0]); // capability, status 0, AID 1
                let mut out = vec![r];
                if self.pmk.is_some() {
                    let m1 = Key { info: eapol::KI_VER_HMAC_SHA1_AES | eapol::KI_PAIRWISE | eapol::KI_ACK, key_len: 16, replay: self.replay, nonce: self.anonce, rsc: [0; 8], mic: [0; 16], data: Vec::new() };
                    out.push(self.eapol(m1));
                }
                out
            }
            (T_DATA, _) if Some(h.a2) == self.sta => {
                let plain;
                let body = if keys::is_protected(&h) { plain = keys::ccmp_decrypt(&self.ptk.as_ref().unwrap().tk, mpdu).expect("protected data decrypts"); &plain[HDR_LEN..] } else { body };
                let (et, payload) = frame::parse_snap(body).unwrap();
                if et != ETH_EAPOL { self.got.push(payload.to_vec()); return Vec::new(); }
                let k = Key::parse(payload).unwrap();
                if k.data.is_empty() {
                    // Message 4.
                    let mic = keys::eapol_mic(&self.ptk.as_ref().unwrap().kck, &eapol::without_mic(payload));
                    assert!(keys::same(&mic, &k.mic), "message 4 MIC");
                    assert_eq!(k.replay, self.replay);
                    self.installed = true;
                    return Vec::new();
                }
                // Message 2: keys from the station's nonce; its MIC proves the same PMK.
                let ptk = keys::ptk(self.pmk.as_ref().unwrap(), &self.bssid, &h.a2, &self.anonce, &k.nonce);
                let mic = keys::eapol_mic(&ptk.kck, &eapol::without_mic(payload));
                if !keys::same(&mic, &k.mic) { return Vec::new(); } // wrong passphrase: no message 3
                let mut data = Vec::new();
                frame::put_ie(&mut data, frame::IE_RSN, &frame::rsn_psk_ccmp());
                data.extend_from_slice(&[0xDD, 22, 0x00, 0x0F, 0xAC, 1, 1, 0]);
                data.extend_from_slice(&self.gtk);
                let wrapped = keys::wrap(&ptk.kek, &eapol::pad(data)).unwrap();
                self.ptk = Some(ptk);
                self.replay += 1;
                let m3 = Key { info: eapol::KI_VER_HMAC_SHA1_AES | eapol::KI_PAIRWISE | eapol::KI_ACK | eapol::KI_MIC | eapol::KI_INSTALL | eapol::KI_SECURE | eapol::KI_ENCRYPTED,
                    key_len: 16, replay: self.replay, nonce: self.anonce, rsc: [0; 8], mic: [0; 16], data: wrapped };
                vec![self.eapol(m3)]
            }
            _ => Vec::new(),
        }
    }
}

const STA: Mac = [0x52, 0x54, 0, 0x12, 0x34, 0x56];

/// Frames go back and forth until both sides are quiet; returns what the station received as Ethernet.
fn exchange(sta: &mut Sta, ap: &mut Ap, first: Vec<Vec<u8>>, now: u64) -> Vec<Vec<u8>> {
    let mut to_ap = first;
    let mut eth = Vec::new();
    for _ in 0..20 {
        let mut to_sta = Vec::new();
        for f in to_ap.drain(..) { to_sta.extend(ap.hear(&f)); }
        if to_sta.is_empty() { break; }
        for f in to_sta { let (out, e) = sta.on_frame(&f, -40, now); to_ap.extend(out); eth.extend(e); }
    }
    eth
}

fn scanned(ap: &mut Ap) -> Sta {
    let mut sta = Sta::new(STA);
    let probe = sta.scan(0);
    let resp = ap.hear(&probe[0]);
    for f in resp { sta.on_frame(&f, -45, 10); }
    let b = ap.beacon();
    sta.on_frame(&b, -50, 20);
    sta.tick(1000);
    assert_eq!(sta.take_events(), vec![Event::ScanDone(1)]);
    assert_eq!(sta.seen[0].bss.ssid, ap.ssid);
    sta
}

#[test]
fn joins_wpa2_and_carries_data_both_ways() {
    let mut ap = Ap::new(b"AuroraNet", Some(b"correct horse battery"));
    let mut sta = scanned(&mut ap);
    assert_eq!(sta.seen[0].bss.security, Security::Wpa2Psk);
    assert_eq!(sta.seen[0].bss.channel, 6);
    let first = sta.join(b"AuroraNet", Some(b"correct horse battery"), [0x33; 32], 1000).unwrap();
    exchange(&mut sta, &mut ap, first, 1001);
    assert_eq!(sta.take_events(), vec![Event::Authenticated, Event::Associated(1), Event::Connected]);
    assert!(ap.installed);
    // Station to network: protected, and the access point reads it.
    let eth = frame::ethernet([0x02, 0xA0, 0, 0, 0, 1], STA, 0x0800, b"ip packet out");
    let f = sta.send_eth(&eth).unwrap();
    assert!(Header::parse(&f).unwrap().flags & frame::F_PROTECTED != 0);
    assert!(ap.hear(&f).is_empty());
    assert_eq!(ap.got, vec![b"ip packet out".to_vec()]);
    // Network to station, pairwise and group.
    let down = ap.data_from_ds(STA, [0x02, 0, 0, 0, 0, 9], 0x0800, b"reply");
    let (_, e) = sta.on_frame(&down, -40, 1100);
    assert_eq!(e.unwrap(), frame::ethernet(STA, [0x02, 0, 0, 0, 0, 9], 0x0800, b"reply"));
    let bcast = ap.data_from_ds(BROADCAST, [0x02, 0, 0, 0, 0, 9], 0x0806, b"arp who-has");
    assert!(sta.on_frame(&bcast, -40, 1101).1.is_some());
    // A replayed frame is dropped, as is one whose MIC fails, and an unprotected one.
    assert!(sta.on_frame(&down, -40, 1102).1.is_none());
    let mut forged = ap.data_from_ds(STA, [0x02, 0, 0, 0, 0, 9], 0x0800, b"forged");
    let n = forged.len();
    forged[n - 3] ^= 1;
    assert!(sta.on_frame(&forged, -40, 1103).1.is_none());
    ap.installed = false;
    let plain = ap.data_from_ds(STA, [0x02, 0, 0, 0, 0, 9], 0x0800, b"plain");
    assert!(sta.on_frame(&plain, -40, 1104).1.is_none());
    assert_eq!(sta.dropped, 3);
    // A remembered network: joining again with the PMK alone.
    let pmk = sta.pmk().unwrap();
    assert_eq!(pmk, keys::pmk(b"correct horse battery", b"AuroraNet").unwrap());
    let first = sta.join_with(b"AuroraNet", Some(pmk), [0x44; 32], 2000).unwrap();
    assert_eq!(Header::parse(&first[0]).unwrap().subtype, frame::ST_DEAUTH); // leaves the current association first
    exchange(&mut sta, &mut ap, first, 2001);
    assert!(sta.take_events().contains(&Event::Connected));
    assert!(sta.join_with(b"AuroraNet", None, [0; 32], 2100).is_err());
    // Leaving sends a deauthentication.
    let bye = sta.leave();
    assert_eq!(Header::parse(&bye[0]).unwrap().subtype, frame::ST_DEAUTH);
    assert_eq!(sta.state, State::Idle);
}

#[test]
fn wrong_passphrase_times_out_without_keys() {
    let mut ap = Ap::new(b"AuroraNet", Some(b"correct horse battery"));
    let mut sta = scanned(&mut ap);
    let first = sta.join(b"AuroraNet", Some(b"wrong passphrase"), [0x33; 32], 1000).unwrap();
    exchange(&mut sta, &mut ap, first, 1001);
    assert!(!ap.installed);
    assert!(sta.tick(1001 + 2000).is_empty());
    let out = sta.tick(1001 + 3000);
    assert_eq!(Header::parse(&out[0]).unwrap().subtype, frame::ST_DEAUTH);
    let ev = sta.take_events();
    assert_eq!(ev.last(), Some(&Event::Failed("the 4-way handshake did not finish (wrong passphrase?)")));
    assert!(sta.send_eth(&frame::ethernet(BROADCAST, STA, 0x0800, b"x")).is_none());
}

#[test]
fn open_network_and_refusals() {
    let mut ap = Ap::new(b"Cafe", None);
    let mut sta = scanned(&mut ap);
    assert_eq!(sta.seen[0].bss.security, Security::Open);
    assert!(sta.join(b"Elsewhere", None, [0; 32], 0).is_err());
    let first = sta.join(b"Cafe", None, [0; 32], 1000).unwrap();
    exchange(&mut sta, &mut ap, first, 1001);
    assert_eq!(sta.take_events(), vec![Event::Authenticated, Event::Associated(1), Event::Connected]);
    let f = sta.send_eth(&frame::ethernet(BROADCAST, STA, 0x0800, b"hello")).unwrap();
    assert!(Header::parse(&f).unwrap().flags & frame::F_PROTECTED == 0);
    // No answer to authentication: three tries, then a failure.
    let mut quiet = Ap::new(b"Quiet", None);
    let mut sta = scanned(&mut quiet);
    sta.join(b"Quiet", None, [0; 32], 0).unwrap();
    assert_eq!(sta.tick(300).len(), 1);
    assert_eq!(sta.tick(600).len(), 1);
    sta.tick(900);
    assert!(sta.take_events().contains(&Event::Failed("the access point did not answer authentication")));
}
