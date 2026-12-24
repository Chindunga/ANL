//! Test vectors from the standard, and the station against an access point (authenticator) written here.
use crate::eapol::{self, Key};
use crate::frame::{self, Header, Mac, Security, BROADCAST, ETH_EAPOL, F_FROM_DS, HDR_LEN, T_DATA, T_MGMT};
use crate::keys;
use crate::sae::Sae;
use crate::sta::{Cred, Event, Fresh, State, Sta};
use alloc::vec;
use alloc::vec::Vec;

fn fresh(b: u8) -> Fresh { Fresh { snonce: [b; 32], secret: core::array::from_fn(|i| b.wrapping_add(i as u8).wrapping_mul(37) | 1) } }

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
    /// WPA3-Personal: the password, the exchange in progress, the integrity group key and its packet number.
    sae_pw: Option<Vec<u8>>,
    sae: Option<Sae>,
    igtk: [u8; 16],
    ipn: u64,
}

impl Ap {
    fn new(ssid: &[u8], pass: Option<&[u8]>) -> Ap {
        Ap { bssid: [0x02, 0xA0, 0, 0, 0, 1], ssid: ssid.to_vec(), pmk: pass.map(|p| keys::pmk(p, ssid).unwrap()), anonce: [0x5A; 32], gtk: [0x47; 16], sta: None,
            ptk: None, replay: 1, installed: false, pn: 0, group_pn: 0, seq: 0, got: Vec::new(), sae_pw: None, sae: None, igtk: [0x1D; 16], ipn: 7 }
    }
    fn wpa3(ssid: &[u8], pass: &[u8]) -> Ap {
        let mut ap = Ap::new(ssid, None);
        ap.sae_pw = Some(pass.to_vec());
        ap
    }
    fn secured(&self) -> bool { self.pmk.is_some() || self.sae_pw.is_some() }
    fn ver(&self) -> u16 { if self.sae_pw.is_some() { eapol::KI_VER_AKM } else { eapol::KI_VER_HMAC_SHA1_AES } }
    fn mic(&self, kck: &[u8; 16], f: &[u8]) -> [u8; 16] { if self.sae_pw.is_some() { keys::eapol_mic_cmac(kck, f) } else { keys::eapol_mic(kck, f) } }
    fn rsn(&self) -> Vec<u8> { if self.sae_pw.is_some() { frame::rsn_sae_ccmp() } else { frame::rsn_psk_ccmp() } }
    /// A deauthentication to `da`: plain, protected with the pairwise key (unicast) or with BIP (broadcast).
    fn deauth(&mut self, da: Mac, protect: bool) -> Vec<u8> {
        let d = frame::deauth(da, self.bssid, self.bssid, 77, 2);
        if !protect { return d; }
        if da[0] & 1 == 1 { self.ipn += 1; keys::bip_protect(&self.igtk, 4, self.ipn, &d) }
        else { self.pn += 1; keys::ccmp_encrypt(&self.ptk.as_ref().unwrap().tk, 0, self.pn, &d).unwrap() }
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
        let cap = frame::CAP_ESS | if self.secured() { frame::CAP_PRIVACY } else { 0 };
        v.extend_from_slice(&cap.to_le_bytes());
        frame::put_ie(&mut v, frame::IE_SSID, &self.ssid.clone());
        frame::put_ie(&mut v, frame::IE_DS, &[6]);
        if self.secured() { let r = self.rsn(); frame::put_ie(&mut v, frame::IE_RSN, &r); }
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
        if k.info & eapol::KI_MIC != 0 { let m = self.mic(&self.ptk.as_ref().unwrap().kck, &f); f[eapol::OFF_MIC..eapol::OFF_MIC + 16].copy_from_slice(&m); }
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
            (T_MGMT, frame::ST_AUTH) if h.a1 == self.bssid && self.sae_pw.is_some() => {
                // SAE: answer the station's commit with ours; check its confirm, then send ours.
                let (alg, n, _) = frame::parse_auth(body).unwrap();
                assert_eq!(alg, crate::sae::ALG_SAE);
                self.sta = Some(h.a2);
                if n == 1 {
                    // A new association: the old keys go.
                    self.installed = false;
                    let mut s = Sae::new(self.sae_pw.as_ref().unwrap(), &self.bssid, &h.a2, &[0x6B; 64]).unwrap();
                    s.on_commit(&body[6..]).unwrap();
                    let c = s.commit();
                    self.sae = Some(s);
                    vec![frame::auth_sae(h.a2, self.bssid, self.bssid, 9, 1, 0, &c)]
                } else {
                    let s = self.sae.as_mut().unwrap();
                    if !s.check_confirm(&body[6..]) { return Vec::new(); } // wrong password: silence
                    let c = s.confirm().unwrap();
                    self.pmk = s.pmk().map(|(k, _)| k);
                    vec![frame::auth_sae(h.a2, self.bssid, self.bssid, 10, 2, 0, &c)]
                }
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
                    let m1 = Key { info: self.ver() | eapol::KI_PAIRWISE | eapol::KI_ACK, key_len: 16, replay: self.replay, nonce: self.anonce, rsc: [0; 8], mic: [0; 16], data: Vec::new() };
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
                    let mic = self.mic(&self.ptk.as_ref().unwrap().kck, &eapol::without_mic(payload));
                    assert!(keys::same(&mic, &k.mic), "message 4 MIC");
                    assert_eq!(k.info & 7, self.ver());
                    assert_eq!(k.replay, self.replay);
                    self.installed = true;
                    return Vec::new();
                }
                // Message 2: keys from the station's nonce; its MIC proves the same PMK.
                let ptk = if self.sae_pw.is_some() { keys::ptk_sha256(self.pmk.as_ref().unwrap(), &self.bssid, &h.a2, &self.anonce, &k.nonce) }
                    else { keys::ptk(self.pmk.as_ref().unwrap(), &self.bssid, &h.a2, &self.anonce, &k.nonce) };
                let mic = self.mic(&ptk.kck, &eapol::without_mic(payload));
                if !keys::same(&mic, &k.mic) { return Vec::new(); } // wrong passphrase: no message 3
                assert_eq!(eapol::rsn_ie(&k.data).map(frame::rsn_security), Some(if self.sae_pw.is_some() { Security::Wpa3Sae } else { Security::Wpa2Psk }));
                let mut data = Vec::new();
                let r = self.rsn();
                frame::put_ie(&mut data, frame::IE_RSN, &r);
                data.extend_from_slice(&[0xDD, 22, 0x00, 0x0F, 0xAC, 1, 1, 0]);
                data.extend_from_slice(&self.gtk);
                if self.sae_pw.is_some() {
                    data.extend_from_slice(&[0xDD, 28, 0x00, 0x0F, 0xAC, 9, 4, 0]);
                    data.extend_from_slice(&self.ipn.to_le_bytes()[..6]);
                    data.extend_from_slice(&self.igtk);
                }
                let wrapped = keys::wrap(&ptk.kek, &eapol::pad(data)).unwrap();
                self.ptk = Some(ptk);
                self.replay += 1;
                let m3 = Key { info: self.ver() | eapol::KI_PAIRWISE | eapol::KI_ACK | eapol::KI_MIC | eapol::KI_INSTALL | eapol::KI_SECURE | eapol::KI_ENCRYPTED,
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
    let first = sta.join(b"AuroraNet", Some(b"correct horse battery"), &fresh(0x33), 1000).unwrap();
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
    let Some(Cred::Pmk(pmk)) = sta.credential().cloned() else { panic!("a PMK to remember") };
    assert_eq!(pmk, keys::pmk(b"correct horse battery", b"AuroraNet").unwrap());
    let first = sta.join_with(b"AuroraNet", Cred::Pmk(pmk), &fresh(0x44), 2000).unwrap();
    assert_eq!(Header::parse(&first[0]).unwrap().subtype, frame::ST_DEAUTH); // leaves the current association first
    exchange(&mut sta, &mut ap, first, 2001);
    assert!(sta.take_events().contains(&Event::Connected));
    assert!(sta.join_with(b"AuroraNet", Cred::Open, &fresh(0), 2100).is_err());
    assert!(sta.join_with(b"AuroraNet", Cred::Sae(b"correct horse battery".to_vec()), &fresh(0), 2100).is_err());
    // Leaving sends a deauthentication.
    let bye = sta.leave();
    assert_eq!(Header::parse(&bye[0]).unwrap().subtype, frame::ST_DEAUTH);
    assert_eq!(sta.state, State::Idle);
}

#[test]
fn wrong_passphrase_times_out_without_keys() {
    let mut ap = Ap::new(b"AuroraNet", Some(b"correct horse battery"));
    let mut sta = scanned(&mut ap);
    let first = sta.join(b"AuroraNet", Some(b"wrong passphrase"), &fresh(0x33), 1000).unwrap();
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
    assert!(sta.join(b"Elsewhere", None, &fresh(0), 0).is_err());
    let first = sta.join(b"Cafe", None, &fresh(0), 1000).unwrap();
    exchange(&mut sta, &mut ap, first, 1001);
    assert_eq!(sta.take_events(), vec![Event::Authenticated, Event::Associated(1), Event::Connected]);
    let f = sta.send_eth(&frame::ethernet(BROADCAST, STA, 0x0800, b"hello")).unwrap();
    assert!(Header::parse(&f).unwrap().flags & frame::F_PROTECTED == 0);
    // No answer to authentication: three tries, then a failure.
    let mut quiet = Ap::new(b"Quiet", None);
    let mut sta = scanned(&mut quiet);
    sta.join(b"Quiet", None, &fresh(0), 0).unwrap();
    assert_eq!(sta.tick(300).len(), 1);
    assert_eq!(sta.tick(600).len(), 1);
    sta.tick(900);
    assert!(sta.take_events().contains(&Event::Failed("the access point did not answer authentication")));
}

#[test]
fn cmac_vector() {
    // RFC 4493, example 2.
    let k: [u8; 16] = hex("2b7e151628aed2a6abf7158809cf4f3c").try_into().unwrap();
    assert_eq!(keys::cmac(&k, &[&hex("6bc1bee22e409f96e93d7e117393172a")]).to_vec(), hex("070a16b46b4d4144f79bdd9dd04a287c"));
    assert_eq!(keys::cmac(&k, &[]).to_vec(), hex("bb1d6929e95937287fa37d129b756746"));
}

#[test]
fn sae_both_sides_agree() {
    let (a, b): (Mac, Mac) = ([2, 0, 0, 0, 0, 1], [2, 0, 0, 0, 0, 2]);
    let mut x = Sae::new(b"correct horse battery", &a, &b, &[7; 64]).unwrap();
    let mut y = Sae::new(b"correct horse battery", &b, &a, &[9; 64]).unwrap();
    // The password element is the same from both sides, whatever the order of the addresses.
    assert_eq!(crate::sae::pwe(b"pw", &a, &b), crate::sae::pwe(b"pw", &b, &a));
    let (cx, cy) = (x.commit(), y.commit());
    x.on_commit(&cy).unwrap();
    y.on_commit(&cx).unwrap();
    assert_eq!(x.pmk(), y.pmk());
    let (fx, fy) = (x.confirm().unwrap(), y.confirm().unwrap());
    assert!(y.check_confirm(&fx) && x.check_confirm(&fy));
    // A reflected commit is refused; a wrong password gives confirms that do not check.
    let mut r = Sae::new(b"correct horse battery", &a, &b, &[7; 64]).unwrap();
    assert!(r.on_commit(&cx).is_err());
    let mut w = Sae::new(b"wrong horse battery", &b, &a, &[9; 64]).unwrap();
    let mut x2 = Sae::new(b"correct horse battery", &a, &b, &[7; 64]).unwrap();
    w.on_commit(&x2.commit()).unwrap();
    x2.on_commit(&w.commit()).unwrap();
    assert!(!x2.check_confirm(&w.confirm().unwrap()));
    assert_ne!(x2.pmk(), w.pmk());
    // Out-of-range scalars and points off the curve are refused.
    let mut bad = cy.clone();
    bad[2..34].fill(0);
    assert!(Sae::new(b"pw-long-enough", &a, &b, &[3; 64]).unwrap().on_commit(&bad).is_err());
    let mut off = cy.clone();
    off[97] ^= 1;
    assert!(Sae::new(b"pw-long-enough", &a, &b, &[3; 64]).unwrap().on_commit(&off).is_err());
}

#[test]
fn joins_wpa3_with_protected_management_frames() {
    let mut ap = Ap::wpa3(b"AuroraNet6", b"correct horse battery");
    let mut sta = scanned(&mut ap);
    assert_eq!(sta.seen[0].bss.security, Security::Wpa3Sae);
    assert_eq!(Security::Wpa3Sae.name(), "WPA3-Personal");
    let first = sta.join(b"AuroraNet6", Some(b"correct horse battery"), &fresh(0x55), 1000).unwrap();
    assert_eq!(frame::parse_auth(&first[0][HDR_LEN..]).map(|a| (a.0, a.1)), Some((crate::sae::ALG_SAE, 1)));
    exchange(&mut sta, &mut ap, first, 1001);
    assert_eq!(sta.take_events(), vec![Event::Authenticated, Event::Associated(1), Event::Connected]);
    assert!(ap.installed);
    // What is remembered is the password, not a PMK: SAE gives a fresh PMK each time.
    assert_eq!(sta.credential(), Some(&Cred::Sae(b"correct horse battery".to_vec())));
    let f = sta.send_eth(&frame::ethernet([2, 0, 0, 0, 0, 9], STA, 0x0800, b"over wpa3")).unwrap();
    assert!(ap.hear(&f).is_empty());
    assert_eq!(ap.got, vec![b"over wpa3".to_vec()]);
    let down = ap.data_from_ds(STA, [0x02, 0, 0, 0, 0, 9], 0x0800, b"reply");
    assert!(sta.on_frame(&down, -40, 1100).1.is_some());
    // Forged deauthentications (unprotected, to us or to all) are ignored.
    let forged = ap.deauth(STA, false);
    sta.on_frame(&forged, -40, 1101);
    let forged = ap.deauth(BROADCAST, false);
    sta.on_frame(&forged, -40, 1102);
    assert_eq!(sta.state, State::Connected);
    assert_eq!(sta.dropped, 2);
    // A BIP-protected one to all counts, once (a replay of it would not).
    let real = ap.deauth(BROADCAST, true);
    sta.on_frame(&real, -40, 1103);
    assert_eq!(sta.state, State::Idle);
    assert!(sta.take_events().contains(&Event::Disconnected("the access point ended the connection", 2)));
    // Rejoining with the remembered password; then a protected deauthentication to us counts.
    let first = sta.join_with(b"AuroraNet6", Cred::Sae(b"correct horse battery".to_vec()), &fresh(0x66), 2000).unwrap();
    exchange(&mut sta, &mut ap, first, 2001);
    assert!(sta.take_events().contains(&Event::Connected));
    sta.on_frame(&real, -40, 2002);
    assert_eq!(sta.state, State::Connected, "a replayed protected deauthentication is ignored");
    let real = ap.deauth(STA, true);
    sta.on_frame(&real, -40, 2003);
    assert_eq!(sta.state, State::Idle);
    // Our own leaving goes protected.
    let first = sta.join_with(b"AuroraNet6", Cred::Sae(b"correct horse battery".to_vec()), &fresh(0x77), 3000).unwrap();
    exchange(&mut sta, &mut ap, first, 3001);
    let bye = sta.leave();
    assert!(Header::parse(&bye[0]).unwrap().flags & frame::F_PROTECTED != 0);
    assert!(keys::ccmp_decrypt(&ap.ptk.as_ref().unwrap().tk, &bye[0]).is_some());
    // A PMK does not join a WPA3 network.
    assert!(sta.join_with(b"AuroraNet6", Cred::Pmk([1; 32]), &fresh(0), 4000).is_err());
}

#[test]
fn wpa3_wrong_password_fails_without_keys() {
    let mut ap = Ap::wpa3(b"AuroraNet6", b"correct horse battery");
    let mut sta = scanned(&mut ap);
    let first = sta.join(b"AuroraNet6", Some(b"wrong horse battery"), &fresh(0x55), 1000).unwrap();
    exchange(&mut sta, &mut ap, first, 1001);
    assert!(!ap.installed);
    sta.tick(1001 + 2000);
    assert!(sta.take_events().contains(&Event::Failed("the SAE exchange did not finish (wrong passphrase?)")));
    assert!(sta.credential().is_none());
}

#[test]
fn sae_matches_the_independent_access_point() {
    // The same values from scripts/wifiap.py, whose curve arithmetic and KDF are written apart from this crate.
    use p256::elliptic_curve::sec1::ToEncodedPoint;
    let pwe = crate::sae::pwe(b"correct horse battery", &[0x02, 0xA0, 0xCE, 0, 0, 3], &[0x52, 0x54, 0, 0x12, 0x34, 0x56]).unwrap();
    let e = pwe.to_encoded_point(false);
    assert_eq!(e.x().unwrap().to_vec(), hex("646c0e531b280f4b75ed4f06d52593b0261979a6615b85fd74240625c3b780a6"));
    assert_eq!(e.y().unwrap().to_vec(), hex("3a31103d8d093f9bb4f4a3aeb97c3b7bb74c774a4285827c749c3a7b52e57639"));
    let mut out = [0u8; 64];
    crate::sae::kdf_sha256(&[b'k'; 32], b"SAE KCK and PMK", &[b'c'; 32], &mut out);
    assert_eq!(out.to_vec(), hex("a09aaf131f0224b8a07eabae976e902ad6d4cfa8a8af59d3698de425c5ef586073a9492c9263e6bd894c6f664924f858be6cc89bf85b13f76db5a89ef27ff583"));
}

#[test]
fn sae_confirm_lost_is_sent_again() {
    let mut ap = Ap::wpa3(b"AuroraNet6", b"correct horse battery");
    let mut sta = scanned(&mut ap);
    let first = sta.join(b"AuroraNet6", Some(b"correct horse battery"), &fresh(0x55), 1000).unwrap();
    let ap_commit = ap.hear(&first[0]);
    let lost = sta.on_frame(&ap_commit[0], -40, 1001).0;
    assert_eq!(frame::parse_auth(&lost[0][HDR_LEN..]).map(|a| a.1), Some(2), "our confirm (lost on the way)");
    assert!(sta.tick(1100).is_empty(), "not again before the answer time");
    let again = sta.tick(1001 + crate::sta::ANSWER_MS);
    assert_eq!(frame::parse_auth(&again[0][HDR_LEN..]).map(|a| a.1), Some(2));
    exchange(&mut sta, &mut ap, again, 1300);
    assert!(sta.take_events().contains(&Event::Connected));
}
