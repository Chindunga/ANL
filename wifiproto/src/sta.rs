//! The station: scans, joins one network (open-system authentication, association, and for WPA2-Personal the
//! 4-way handshake as supplicant), then carries Ethernet frames over it, protected with CCMP.
//!
//! It is driven from outside: `on_frame` with each MPDU heard, `tick` with the time, `send_eth` with each frame to
//! send. Every call returns the MPDUs to transmit. What happens is reported as [`Event`]s, which never carry a
//! passphrase or a key.
use crate::eapol::{self, Key};
use crate::frame::{self, Bss, Header, Mac, Security, BROADCAST, ETH_EAPOL, F_FROM_DS, HDR_LEN, T_DATA, T_MGMT};
use crate::keys::{self, Ptk, Replay};
use alloc::vec;
use alloc::vec::Vec;
use zeroize::Zeroize;

/// How long a scan listens after its probe request.
pub const SCAN_MS: u64 = 400;
/// Authentication and association: an answer is awaited this long, and the request sent this many times.
pub const ANSWER_MS: u64 = 250;
pub const TRIES: u8 = 3;
/// The 4-way handshake must finish this long after association.
pub const HANDSHAKE_MS: u64 = 3000;
/// A network not heard for this long leaves the list.
pub const FORGET_MS: u64 = 30_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Idle,
    Authenticating { tries: u8, at: u64 },
    Associating { tries: u8, at: u64 },
    Handshake { since: u64 },
    Connected,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// A scan ended with this many networks in the list.
    ScanDone(usize),
    Authenticated,
    Associated(u16),
    Connected,
    /// Joining failed: why.
    Failed(&'static str),
    /// A connection ended: why (and the reason code the access point gave, if it gave one).
    Disconnected(&'static str, u16),
}

/// A network heard, and when it was last heard.
#[derive(Clone, Debug)]
pub struct Seen { pub bss: Bss, pub at: u64 }

pub struct Sta {
    pub mac: Mac,
    pub state: State,
    /// Networks heard (one entry per BSSID), strongest first after a scan.
    pub seen: Vec<Seen>,
    scan_until: Option<u64>,
    /// The network being joined or joined.
    pub bss: Option<Bss>,
    pmk: Option<[u8; 32]>,
    snonce: [u8; 32],
    anonce: Option<[u8; 32]>,
    last_replay: Option<u64>,
    ptk: Option<Ptk>,
    gtk: Option<(u8, [u8; 16])>,
    tx_pn: u64,
    rx_pairwise: Replay,
    rx_group: Replay,
    seq: u16,
    pub aid: u16,
    pub events: Vec<Event>,
    /// Data frames sent and received, and frames dropped (failed CCMP check, replayed, unprotected when they must
    /// be protected).
    pub tx_data: u64,
    pub rx_data: u64,
    pub dropped: u64,
}

impl Drop for Sta { fn drop(&mut self) { self.forget_keys(); } }

impl Sta {
    pub fn new(mac: Mac) -> Sta {
        Sta { mac, state: State::Idle, seen: Vec::new(), scan_until: None, bss: None, pmk: None, snonce: [0; 32], anonce: None, last_replay: None,
            ptk: None, gtk: None, tx_pn: 0, rx_pairwise: Replay::default(), rx_group: Replay::default(), seq: 0, aid: 0, events: Vec::new(),
            tx_data: 0, rx_data: 0, dropped: 0 }
    }

    fn seq(&mut self) -> u16 { self.seq = (self.seq + 1) & 0x0FFF; self.seq }

    fn forget_keys(&mut self) {
        if let Some(mut p) = self.pmk.take() { p.zeroize(); }
        if let Some((_, mut g)) = self.gtk.take() { g.zeroize(); }
        self.ptk = None;
        self.snonce.zeroize();
        self.anonce = None;
    }

    fn reset(&mut self) {
        self.forget_keys();
        self.state = State::Idle;
        self.bss = None;
        self.last_replay = None;
        self.tx_pn = 0;
        self.rx_pairwise = Replay::default();
        self.rx_group = Replay::default();
        self.aid = 0;
    }

    pub fn scanning(&self) -> bool { self.scan_until.is_some() }
    pub fn connected(&self) -> Option<&Bss> { (self.state == State::Connected).then_some(self.bss.as_ref()).flatten() }

    /// Starts a scan: a probe request for every network, then listening for `SCAN_MS`.
    pub fn scan(&mut self, now: u64) -> Vec<Vec<u8>> {
        self.seen.retain(|s| now.saturating_sub(s.at) < FORGET_MS);
        self.scan_until = Some(now + SCAN_MS);
        let seq = self.seq();
        vec![frame::probe_request(self.mac, seq, &[])]
    }

    /// Joins the strongest network called `ssid` in the list. WPA2-Personal needs the passphrase; `snonce` is 32
    /// fresh random bytes for the handshake.
    pub fn join(&mut self, ssid: &[u8], passphrase: Option<&[u8]>, snonce: [u8; 32], now: u64) -> Result<Vec<Vec<u8>>, &'static str> {
        let wpa = self.best(ssid).ok_or("no network of that name in range (scan first)")?.security == Security::Wpa2Psk;
        let pmk = if wpa { Some(keys::pmk(passphrase.ok_or("the network needs a passphrase")?, ssid).ok_or("a passphrase has 8 to 63 printable characters")?) } else { None };
        self.join_with(ssid, pmk, snonce, now)
    }

    /// The strongest network called `ssid` in the list.
    pub fn best(&self, ssid: &[u8]) -> Option<&Bss> { self.seen.iter().filter(|s| s.bss.ssid == ssid).max_by_key(|s| s.bss.signal).map(|s| &s.bss) }

    /// The PMK of the network joined or being joined (to remember it); None on an open network.
    pub fn pmk(&self) -> Option<[u8; 32]> { self.pmk }

    /// Joins with a PMK already derived (a remembered network); None for an open network.
    pub fn join_with(&mut self, ssid: &[u8], pmk: Option<[u8; 32]>, snonce: [u8; 32], now: u64) -> Result<Vec<Vec<u8>>, &'static str> {
        let bss = self.best(ssid).cloned().ok_or("no network of that name in range (scan first)")?;
        match (bss.security, pmk.is_some()) {
            (Security::Open, false) | (Security::Wpa2Psk, true) => {}
            (Security::Open, true) => return Err("the network is open now, not WPA2 as remembered"),
            (Security::Wpa2Psk, false) => return Err("the network needs a passphrase"),
            (Security::Unsupported, _) => return Err("the network's security is not supported (only open and WPA2-Personal)"),
        }
        let mut out = self.leave_frames();
        self.reset();
        self.pmk = pmk;
        self.snonce = snonce;
        let seq = self.seq();
        out.push(frame::auth(bss.bssid, self.mac, bss.bssid, seq, 1, 0));
        self.bss = Some(bss);
        self.state = State::Authenticating { tries: 1, at: now };
        Ok(out)
    }

    fn leave_frames(&mut self) -> Vec<Vec<u8>> {
        match (&self.bss, self.state) {
            (Some(b), s) if s != State::Idle => { let (bssid, seq) = (b.bssid, self.seq()); vec![frame::deauth(bssid, self.mac, bssid, seq, 3)] }
            _ => Vec::new(),
        }
    }

    /// Leaves the network (a deauthentication, reason 3: the station is leaving).
    pub fn leave(&mut self) -> Vec<Vec<u8>> {
        let out = self.leave_frames();
        if self.state != State::Idle { self.events.push(Event::Disconnected("left", 3)); }
        self.reset();
        out
    }

    fn fail(&mut self, why: &'static str) -> Vec<Vec<u8>> {
        let out = self.leave_frames();
        self.events.push(Event::Failed(why));
        self.reset();
        out
    }

    /// Timeouts and retries; the end of a scan.
    pub fn tick(&mut self, now: u64) -> Vec<Vec<u8>> {
        if self.scan_until.is_some_and(|t| now >= t) {
            self.scan_until = None;
            self.seen.sort_by_key(|s| core::cmp::Reverse(s.bss.signal));
            self.events.push(Event::ScanDone(self.seen.len()));
        }
        let Some(bssid) = self.bss.as_ref().map(|b| b.bssid) else { return Vec::new() };
        match self.state {
            State::Authenticating { tries, at } if now >= at + ANSWER_MS => {
                if tries >= TRIES { return self.fail("the access point did not answer authentication"); }
                self.state = State::Authenticating { tries: tries + 1, at: now };
                let seq = self.seq();
                vec![frame::auth(bssid, self.mac, bssid, seq, 1, 0)]
            }
            State::Associating { tries, at } if now >= at + ANSWER_MS => {
                if tries >= TRIES { return self.fail("the access point did not answer association"); }
                self.state = State::Associating { tries: tries + 1, at: now };
                vec![self.assoc_request()]
            }
            State::Handshake { since } if now >= since + HANDSHAKE_MS => self.fail("the 4-way handshake did not finish (wrong passphrase?)"),
            _ => Vec::new(),
        }
    }

    fn assoc_request(&mut self) -> Vec<u8> {
        let b = self.bss.as_ref().unwrap();
        let (bssid, ssid, wpa) = (b.bssid, b.ssid.clone(), b.security == Security::Wpa2Psk);
        let seq = self.seq();
        frame::assoc_request(bssid, self.mac, seq, &ssid, wpa.then(frame::rsn_psk_ccmp).as_deref())
    }

    /// One MPDU heard at `signal` dBm. Returns the MPDUs to send, and an Ethernet frame when it carried data for us.
    pub fn on_frame(&mut self, mpdu: &[u8], signal: i8, now: u64) -> (Vec<Vec<u8>>, Option<Vec<u8>>) {
        let Some(h) = Header::parse(mpdu) else { return (Vec::new(), None) };
        if h.a1 != self.mac && h.a1 != BROADCAST && h.a1[0] & 1 == 0 { return (Vec::new(), None); }
        let body = &mpdu[HDR_LEN..];
        let from_bss = self.bss.as_ref().is_some_and(|b| b.bssid == h.a2);
        match (h.ty, h.subtype) {
            (T_MGMT, frame::ST_BEACON) | (T_MGMT, frame::ST_PROBE_RESP) => {
                if let Some(b) = frame::parse_bss(&h, body, signal) {
                    match self.seen.iter_mut().find(|s| s.bss.bssid == b.bssid) {
                        Some(s) => { s.bss = b; s.at = now; }
                        None => self.seen.push(Seen { bss: b, at: now }),
                    }
                }
                (Vec::new(), None)
            }
            (T_MGMT, frame::ST_AUTH) if from_bss && matches!(self.state, State::Authenticating { .. }) => {
                match frame::parse_auth(body) {
                    Some((0, 2, 0)) => {
                        self.events.push(Event::Authenticated);
                        self.state = State::Associating { tries: 1, at: now };
                        (vec![self.assoc_request()], None)
                    }
                    Some((_, _, _)) => (self.fail("the access point refused authentication"), None),
                    None => (Vec::new(), None),
                }
            }
            (T_MGMT, frame::ST_ASSOC_RESP) if from_bss && matches!(self.state, State::Associating { .. }) => {
                match frame::parse_assoc_resp(body) {
                    Some((0, aid)) => {
                        self.aid = aid;
                        self.events.push(Event::Associated(aid));
                        if self.bss.as_ref().is_some_and(|b| b.security == Security::Open) {
                            self.state = State::Connected;
                            self.events.push(Event::Connected);
                        } else {
                            self.state = State::Handshake { since: now };
                        }
                        (Vec::new(), None)
                    }
                    Some(_) => (self.fail("the access point refused association"), None),
                    None => (Vec::new(), None),
                }
            }
            (T_MGMT, frame::ST_DEAUTH) | (T_MGMT, frame::ST_DISASSOC) if from_bss && self.state != State::Idle => {
                let reason = body.get(..2).map_or(0, |r| u16::from_le_bytes([r[0], r[1]]));
                if self.state == State::Connected {
                    self.events.push(Event::Disconnected("the access point ended the connection", reason));
                    self.reset();
                    (Vec::new(), None)
                } else {
                    (self.fail("the access point turned the station away"), None)
                }
            }
            (T_DATA, _) if from_bss && h.flags & F_FROM_DS != 0 => self.data(&h, mpdu, now),
            _ => (Vec::new(), None),
        }
    }

    fn data(&mut self, h: &Header, mpdu: &[u8], now: u64) -> (Vec<Vec<u8>>, Option<Vec<u8>>) {
        let plain;
        let body: &[u8] = if keys::is_protected(h) {
            let Some((keyid, pn)) = keys::ccmp_header(mpdu) else { self.dropped += 1; return (Vec::new(), None) };
            let group = h.a1[0] & 1 == 1;
            let tk = match (group, &self.ptk, &self.gtk) {
                (false, Some(p), _) if keyid == 0 => p.tk,
                (true, _, Some((id, g))) if *id == keyid => *g,
                _ => { self.dropped += 1; return (Vec::new(), None); }
            };
            let Some(p) = keys::ccmp_decrypt(&tk, mpdu) else { self.dropped += 1; return (Vec::new(), None) };
            let fresh = if group { self.rx_group.accept(pn) } else { self.rx_pairwise.accept(pn) };
            if !fresh { self.dropped += 1; return (Vec::new(), None); }
            plain = p;
            &plain[HDR_LEN..]
        } else {
            &mpdu[HDR_LEN..]
        };
        let Some((ethertype, payload)) = frame::parse_snap(body) else { return (Vec::new(), None) };
        if ethertype == ETH_EAPOL { return (self.eapol(payload, now), None); }
        // Data, once connected; unprotected only on an open network.
        let wpa = self.bss.as_ref().is_some_and(|b| b.security == Security::Wpa2Psk);
        if self.state != State::Connected || (wpa && !keys::is_protected(h)) { self.dropped += 1; return (Vec::new(), None); }
        self.rx_data += 1;
        (Vec::new(), Some(frame::ethernet(h.a1, h.a3, ethertype, payload)))
    }

    fn eapol_frame(&mut self, k: &Key) -> Vec<u8> {
        let mut f = k.build();
        if let Some(p) = &self.ptk { let mic = keys::eapol_mic(&p.kck, &f); f[eapol::OFF_MIC..eapol::OFF_MIC + 16].copy_from_slice(&mic); }
        let bssid = self.bss.as_ref().unwrap().bssid;
        let seq = self.seq();
        frame::data_to_ds(bssid, self.mac, bssid, seq, ETH_EAPOL, &f)
    }

    /// Messages 1 and 3 of the 4-way handshake; answers with 2 and 4.
    fn eapol(&mut self, payload: &[u8], now: u64) -> Vec<Vec<u8>> {
        let Some(k) = Key::parse(payload) else { return Vec::new() };
        if !matches!(self.state, State::Handshake { .. }) || k.info & eapol::KI_PAIRWISE == 0 || k.info & eapol::KI_ACK == 0 || k.info & 7 != eapol::KI_VER_HMAC_SHA1_AES { return Vec::new(); }
        if self.last_replay.is_some_and(|r| k.replay <= r) { return Vec::new(); }
        let (Some(pmk), Some(bssid)) = (self.pmk, self.bss.as_ref().map(|b| b.bssid)) else { return Vec::new() };
        if k.info & eapol::KI_MIC == 0 {
            // Message 1: the access point's nonce. Our keys follow from it; message 2 carries our nonce and RSN element.
            self.last_replay = Some(k.replay);
            self.anonce = Some(k.nonce);
            self.ptk = Some(keys::ptk(&pmk, &bssid, &self.mac, &k.nonce, &self.snonce));
            let mut rsn = Vec::new();
            frame::put_ie(&mut rsn, frame::IE_RSN, &frame::rsn_psk_ccmp());
            let m2 = Key { info: eapol::KI_VER_HMAC_SHA1_AES | eapol::KI_PAIRWISE | eapol::KI_MIC, key_len: 0, replay: k.replay, nonce: self.snonce, rsc: [0; 8], mic: [0; 16], data: rsn };
            let _ = now;
            return vec![self.eapol_frame(&m2)];
        }
        // Message 3: same nonce, a MIC made with our KCK, and the group key wrapped with our KEK.
        let Some(ptk) = self.ptk.as_ref() else { return Vec::new() };
        if self.anonce != Some(k.nonce) || k.info & eapol::KI_INSTALL == 0 || k.info & eapol::KI_ENCRYPTED == 0 { return self.fail("message 3 of the handshake did not match message 1"); }
        let mic = keys::eapol_mic(&ptk.kck, &eapol::without_mic(payload));
        if !keys::same(&mic, &k.mic) { return self.fail("the handshake failed its integrity check (wrong passphrase?)"); }
        let Some(mut data) = keys::unwrap(&ptk.kek, &k.data) else { return self.fail("the group key could not be unwrapped") };
        let rsn_ok = eapol::rsn_ie(&data).is_some_and(|r| frame::rsn_security(r) == Security::Wpa2Psk);
        let gtk = eapol::gtk(&data);
        data.zeroize();
        if !rsn_ok { return self.fail("the access point's security changed during the handshake"); }
        let Some(gtk) = gtk else { return self.fail("message 3 carried no group key") };
        self.last_replay = Some(k.replay);
        let m4 = Key { info: eapol::KI_VER_HMAC_SHA1_AES | eapol::KI_PAIRWISE | eapol::KI_MIC | eapol::KI_SECURE, key_len: 0, replay: k.replay, nonce: [0; 32], rsc: [0; 8], mic: [0; 16], data: Vec::new() };
        let out = vec![self.eapol_frame(&m4)];
        // Keys in place: from now on data goes protected.
        self.gtk = Some(gtk);
        self.rx_group = Replay::default();
        self.rx_pairwise = Replay::default();
        self.state = State::Connected;
        self.events.push(Event::Connected);
        out
    }

    /// An Ethernet frame to send over the network: as a data frame to the access point, protected on WPA2.
    pub fn send_eth(&mut self, eth: &[u8]) -> Option<Vec<u8>> {
        if self.state != State::Connected || eth.len() < 14 { return None; }
        let bssid = self.bss.as_ref()?.bssid;
        let da: Mac = eth[..6].try_into().ok()?;
        let ethertype = u16::from_be_bytes([eth[12], eth[13]]);
        let seq = self.seq();
        let f = frame::data_to_ds(bssid, self.mac, da, seq, ethertype, &eth[14..]);
        self.tx_data += 1;
        match &self.ptk {
            Some(p) => { self.tx_pn += 1; keys::ccmp_encrypt(&p.tk, 0, self.tx_pn, &f) }
            None if self.bss.as_ref()?.security == Security::Open => Some(f),
            None => None,
        }
    }

    /// Takes the events reported since the last call.
    pub fn take_events(&mut self) -> Vec<Event> { core::mem::take(&mut self.events) }
}
