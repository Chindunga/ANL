//! The station: scans, joins one network, then carries Ethernet frames over it, protected with CCMP. Open networks
//! take open-system authentication and association; WPA2-Personal adds the 4-way handshake as supplicant; WPA3-
//! Personal authenticates with SAE instead (the password never crosses the air), and protects management frames:
//! once connected, a deauthentication or disassociation counts only if it is protected (CCMP for ours, BIP for
//! group-addressed ones).
//!
//! It is driven from outside: `on_frame` with each MPDU heard, `tick` with the time, `send_eth` with each frame to
//! send. Every call returns the MPDUs to transmit. What happens is reported as [`Event`]s, which never carry a
//! passphrase or a key.
use crate::eapol::{self, Key};
use crate::frame::{self, Bss, Header, Mac, Security, BROADCAST, ETH_EAPOL, F_FROM_DS, HDR_LEN, T_DATA, T_MGMT};
use crate::keys::{self, Ptk, Replay};
use crate::sae::{self, Sae};
use alloc::vec;
use alloc::vec::Vec;
use zeroize::Zeroize;

/// How long a scan listens after its probe request.
pub const SCAN_MS: u64 = 400;
/// Authentication and association: an answer is awaited this long, and the request sent this many times.
pub const ANSWER_MS: u64 = 250;
pub const TRIES: u8 = 3;
/// The SAE exchange must finish this long after the first commit.
pub const SAE_MS: u64 = 2000;
/// The 4-way handshake must finish this long after association.
pub const HANDSHAKE_MS: u64 = 3000;
/// A network not heard for this long leaves the list.
pub const FORGET_MS: u64 = 30_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Idle,
    Authenticating { tries: u8, at: u64 },
    /// SAE: our commit sent (`confirmed` once we sent our confirm), since `since`.
    Sae { tries: u8, at: u64, since: u64, confirmed: bool },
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

/// What joining a network takes.
#[derive(Clone, PartialEq, Eq)]
pub enum Cred {
    Open,
    /// WPA2-Personal: the PMK (from the passphrase and SSID, or remembered).
    Pmk([u8; 32]),
    /// WPA3-Personal: the password itself (SAE derives a fresh PMK each time).
    Sae(Vec<u8>),
}

impl Drop for Cred {
    fn drop(&mut self) { match self { Cred::Pmk(k) => k.zeroize(), Cred::Sae(p) => p.zeroize(), Cred::Open => {} } }
}

impl core::fmt::Debug for Cred {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result { f.write_str(match self { Cred::Open => "Open", Cred::Pmk(_) => "Pmk(..)", Cred::Sae(_) => "Sae(..)" }) }
}

/// Random bytes a join needs: the handshake's SNonce (public) and, for SAE, 64 secret bytes.
pub struct Fresh { pub snonce: [u8; 32], pub secret: [u8; 64] }

impl Drop for Fresh { fn drop(&mut self) { self.secret.zeroize(); } }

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
    /// What the network was joined with (to remember it).
    cred: Option<Cred>,
    sae: Option<Sae>,
    snonce: [u8; 32],
    anonce: Option<[u8; 32]>,
    last_replay: Option<u64>,
    ptk: Option<Ptk>,
    gtk: Option<(u8, [u8; 16])>,
    /// Protected management frames (WPA3): the integrity group key (key id, key) and its receive counter.
    igtk: Option<(u16, [u8; 16])>,
    rx_igtk: Replay,
    rx_mgmt: Replay,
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
        Sta { mac, state: State::Idle, seen: Vec::new(), scan_until: None, bss: None, pmk: None, cred: None, sae: None, snonce: [0; 32], anonce: None, last_replay: None,
            ptk: None, gtk: None, igtk: None, rx_igtk: Replay::default(), rx_mgmt: Replay::default(), tx_pn: 0, rx_pairwise: Replay::default(), rx_group: Replay::default(), seq: 0, aid: 0, events: Vec::new(),
            tx_data: 0, rx_data: 0, dropped: 0 }
    }

    fn seq(&mut self) -> u16 { self.seq = (self.seq + 1) & 0x0FFF; self.seq }

    fn forget_keys(&mut self) {
        if let Some(mut p) = self.pmk.take() { p.zeroize(); }
        if let Some((_, mut g)) = self.gtk.take() { g.zeroize(); }
        if let Some((_, mut g)) = self.igtk.take() { g.zeroize(); }
        self.cred = None;
        self.sae = None;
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
        self.rx_igtk = Replay::default();
        self.rx_mgmt = Replay::default();
        self.aid = 0;
    }

    fn security(&self) -> Security { self.bss.as_ref().map_or(Security::Open, |b| b.security) }

    pub fn scanning(&self) -> bool { self.scan_until.is_some() }
    pub fn connected(&self) -> Option<&Bss> { (self.state == State::Connected).then_some(self.bss.as_ref()).flatten() }

    /// Starts a scan: a probe request for every network, then listening for `SCAN_MS`.
    pub fn scan(&mut self, now: u64) -> Vec<Vec<u8>> {
        self.seen.retain(|s| now.saturating_sub(s.at) < FORGET_MS);
        self.scan_until = Some(now + SCAN_MS);
        let seq = self.seq();
        vec![frame::probe_request(self.mac, seq, &[])]
    }

    /// Joins the strongest network called `ssid` in the list. WPA2- and WPA3-Personal need the passphrase.
    pub fn join(&mut self, ssid: &[u8], passphrase: Option<&[u8]>, fresh: &Fresh, now: u64) -> Result<Vec<Vec<u8>>, &'static str> {
        let security = self.best(ssid).ok_or("no network of that name in range (scan first)")?.security;
        let cred = match security {
            Security::Open => Cred::Open,
            Security::Wpa2Psk => Cred::Pmk(keys::pmk(passphrase.ok_or("the network needs a passphrase")?, ssid).ok_or("a passphrase has 8 to 63 printable characters")?),
            Security::Wpa3Sae => {
                let p = passphrase.ok_or("the network needs a passphrase")?;
                if !(8..=63).contains(&p.len()) || p.iter().any(|&c| !(32..=126).contains(&c)) { return Err("a passphrase has 8 to 63 printable characters"); }
                Cred::Sae(p.to_vec())
            }
            Security::Unsupported => return Err("the network's security is not supported (only open, WPA2- and WPA3-Personal)"),
        };
        self.join_with(ssid, cred, fresh, now)
    }

    /// The strongest network called `ssid` in the list.
    pub fn best(&self, ssid: &[u8]) -> Option<&Bss> { self.seen.iter().filter(|s| s.bss.ssid == ssid).max_by_key(|s| s.bss.signal).map(|s| &s.bss) }

    /// What to remember of the network joined or being joined: the PMK of WPA2, the password of WPA3; None on an
    /// open network.
    pub fn credential(&self) -> Option<&Cred> { self.cred.as_ref().filter(|c| **c != Cred::Open) }

    /// Joins with a credential already known (a remembered network, or one `join` made).
    pub fn join_with(&mut self, ssid: &[u8], cred: Cred, fresh: &Fresh, now: u64) -> Result<Vec<Vec<u8>>, &'static str> {
        let bss = self.best(ssid).cloned().ok_or("no network of that name in range (scan first)")?;
        match (bss.security, &cred) {
            (Security::Open, Cred::Open) | (Security::Wpa2Psk, Cred::Pmk(_)) | (Security::Wpa3Sae, Cred::Sae(_)) => {}
            (Security::Open, _) => return Err("the network is open now, not secured as remembered"),
            (Security::Wpa2Psk, Cred::Sae(_)) => return Err("the network is WPA2-Personal now, remembered as WPA3-Personal"),
            (Security::Wpa3Sae, Cred::Pmk(_)) => return Err("the network is WPA3-Personal now: join it again with its passphrase"),
            (Security::Wpa2Psk | Security::Wpa3Sae, Cred::Open) => return Err("the network needs a passphrase"),
            (Security::Unsupported, _) => return Err("the network's security is not supported (only open, WPA2- and WPA3-Personal)"),
        }
        let mut out = self.leave_frames();
        self.reset();
        self.snonce = fresh.snonce;
        let seq = self.seq();
        match &cred {
            Cred::Sae(pw) => {
                let s = Sae::new(pw, &self.mac, &bss.bssid, &fresh.secret).ok_or("the SAE exchange could not start")?;
                out.push(frame::auth_sae(bss.bssid, self.mac, bss.bssid, seq, 1, 0, &s.commit()));
                self.sae = Some(s);
                self.state = State::Sae { tries: 1, at: now, since: now, confirmed: false };
            }
            _ => {
                if let Cred::Pmk(k) = &cred { self.pmk = Some(*k); }
                out.push(frame::auth(bss.bssid, self.mac, bss.bssid, seq, 1, 0));
                self.state = State::Authenticating { tries: 1, at: now };
            }
        }
        self.cred = Some(cred);
        self.bss = Some(bss);
        Ok(out)
    }

    /// Protected management frames are in force: connected to a WPA3 network.
    fn mfp(&self) -> bool { self.state == State::Connected && self.security() == Security::Wpa3Sae }

    fn leave_frames(&mut self) -> Vec<Vec<u8>> {
        let mfp = self.mfp();
        match (&self.bss, self.state) {
            (Some(b), s) if s != State::Idle => {
                let (bssid, seq) = (b.bssid, self.seq());
                let d = frame::deauth(bssid, self.mac, bssid, seq, 3);
                // Under protected management frames our deauthentication goes protected with the pairwise key.
                match (&self.ptk, mfp) {
                    (Some(p), true) => { self.tx_pn += 1; keys::ccmp_encrypt(&p.tk, 0, self.tx_pn, &d).into_iter().collect() }
                    _ => vec![d],
                }
            }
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
            State::Sae { since, .. } if now >= since + SAE_MS => self.fail("the SAE exchange did not finish (wrong passphrase?)"),
            State::Sae { tries, at, since, confirmed: false } if now >= at + ANSWER_MS => {
                if tries >= TRIES { return self.fail("the access point did not answer the SAE commit"); }
                self.state = State::Sae { tries: tries + 1, at: now, since, confirmed: false };
                let seq = self.seq();
                let commit = self.sae.as_ref().map(|s| s.commit()).unwrap_or_default();
                vec![frame::auth_sae(bssid, self.mac, bssid, seq, 1, 0, &commit)]
            }
            // Our confirm may have been lost: send it again (with the next send-confirm count).
            State::Sae { tries, at, since, confirmed: true } if now >= at + ANSWER_MS => {
                if tries >= TRIES { return Vec::new(); } // the overall SAE time limit ends it
                self.state = State::Sae { tries: tries + 1, at: now, since, confirmed: true };
                let seq = self.seq();
                let Some(c) = self.sae.as_mut().and_then(|s| s.confirm()) else { return Vec::new() };
                vec![frame::auth_sae(bssid, self.mac, bssid, seq, 2, 0, &c)]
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
        let (bssid, ssid) = (b.bssid, b.ssid.clone());
        let rsn = match b.security { Security::Wpa2Psk => Some(frame::rsn_psk_ccmp()), Security::Wpa3Sae => Some(frame::rsn_sae_ccmp()), _ => None };
        let seq = self.seq();
        frame::assoc_request(bssid, self.mac, seq, &ssid, rsn.as_deref())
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
            (T_MGMT, frame::ST_AUTH) if from_bss && matches!(self.state, State::Sae { .. }) => (self.sae_frame(body, now), None),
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
                // Under protected management frames only a protected one counts: CCMP with the pairwise key when
                // sent to us, BIP with the integrity group key when sent to all. Others are forgeries to ignore.
                let plain;
                let body: &[u8] = if self.mfp() {
                    let group = h.a1[0] & 1 == 1;
                    match self.check_mgmt(&h, mpdu, group) {
                        Some(p) => { plain = p; &plain[HDR_LEN..] }
                        None => { self.dropped += 1; return (Vec::new(), None); }
                    }
                } else { body };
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

    /// A robust management frame under protected management frames: its plaintext (header and body, MME
    /// dropped for group frames), or None when it does not check or is replayed.
    fn check_mgmt(&mut self, h: &Header, mpdu: &[u8], group: bool) -> Option<Vec<u8>> {
        if group {
            let (id, k) = self.igtk?;
            if h.flags & frame::F_PROTECTED != 0 { return None; }
            let pn = keys::bip_check(&k, id, mpdu)?;
            if !self.rx_igtk.accept(pn) { return None; }
            Some(mpdu[..mpdu.len() - 18].to_vec())
        } else {
            if h.flags & frame::F_PROTECTED == 0 { return None; }
            let (keyid, pn) = keys::ccmp_header(mpdu)?;
            let tk = self.ptk.as_ref()?.tk;
            if keyid != 0 { return None; }
            let p = keys::ccmp_decrypt(&tk, mpdu)?;
            if !self.rx_mgmt.accept(pn) { return None; }
            Some(p)
        }
    }

    /// SAE frames from the access point: its commit (we answer with our confirm), then its confirm (checked; then
    /// association).
    fn sae_frame(&mut self, body: &[u8], now: u64) -> Vec<Vec<u8>> {
        let Some((alg, n, status)) = frame::parse_auth(body) else { return Vec::new() };
        let State::Sae { since, confirmed, .. } = self.state else { return Vec::new() };
        if alg != sae::ALG_SAE { return self.fail("the access point answered with another authentication"); }
        if status != 0 { return self.fail("the access point refused SAE authentication"); }
        let bssid = self.bss.as_ref().unwrap().bssid;
        let fields = &body[6..];
        match (n, confirmed) {
            (1, false) => {
                let Some(s) = self.sae.as_mut() else { return Vec::new() };
                if let Err(e) = s.on_commit(fields) { return self.fail(e); }
                let Some(c) = s.confirm() else { return Vec::new() };
                let seq = self.seq();
                self.state = State::Sae { tries: 1, at: now, since, confirmed: true };
                vec![frame::auth_sae(bssid, self.mac, bssid, seq, 2, 0, &c)]
            }
            (2, true) => {
                let ok = self.sae.as_ref().is_some_and(|s| s.check_confirm(fields));
                if !ok { return self.fail("the SAE confirm did not check (wrong passphrase?)"); }
                self.pmk = self.sae.as_ref().and_then(|s| s.pmk()).map(|(k, _)| k);
                self.sae = None;
                self.events.push(Event::Authenticated);
                self.state = State::Associating { tries: 1, at: now };
                vec![self.assoc_request()]
            }
            _ => Vec::new(),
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
        let wpa = self.security() != Security::Open;
        if self.state != State::Connected || (wpa && !keys::is_protected(h)) { self.dropped += 1; return (Vec::new(), None); }
        self.rx_data += 1;
        (Vec::new(), Some(frame::ethernet(h.a1, h.a3, ethertype, payload)))
    }

    fn eapol_frame(&mut self, k: &Key) -> Vec<u8> {
        let mut f = k.build();
        if let Some(p) = &self.ptk {
            let mic = if self.security() == Security::Wpa3Sae { keys::eapol_mic_cmac(&p.kck, &f) } else { keys::eapol_mic(&p.kck, &f) };
            f[eapol::OFF_MIC..eapol::OFF_MIC + 16].copy_from_slice(&mic);
        }
        let bssid = self.bss.as_ref().unwrap().bssid;
        let seq = self.seq();
        frame::data_to_ds(bssid, self.mac, bssid, seq, ETH_EAPOL, &f)
    }

    /// Messages 1 and 3 of the 4-way handshake; answers with 2 and 4.
    fn eapol(&mut self, payload: &[u8], now: u64) -> Vec<Vec<u8>> {
        let Some(k) = Key::parse(payload) else { return Vec::new() };
        let sae = self.security() == Security::Wpa3Sae;
        let ver = if sae { eapol::KI_VER_AKM } else { eapol::KI_VER_HMAC_SHA1_AES };
        if !matches!(self.state, State::Handshake { .. }) || k.info & eapol::KI_PAIRWISE == 0 || k.info & eapol::KI_ACK == 0 || k.info & 7 != ver { return Vec::new(); }
        if self.last_replay.is_some_and(|r| k.replay <= r) { return Vec::new(); }
        let (Some(pmk), Some(bssid)) = (self.pmk, self.bss.as_ref().map(|b| b.bssid)) else { return Vec::new() };
        if k.info & eapol::KI_MIC == 0 {
            // Message 1: the access point's nonce. Our keys follow from it; message 2 carries our nonce and RSN element.
            self.last_replay = Some(k.replay);
            self.anonce = Some(k.nonce);
            self.ptk = Some(if sae { keys::ptk_sha256(&pmk, &bssid, &self.mac, &k.nonce, &self.snonce) } else { keys::ptk(&pmk, &bssid, &self.mac, &k.nonce, &self.snonce) });
            let mut rsn = Vec::new();
            frame::put_ie(&mut rsn, frame::IE_RSN, &if sae { frame::rsn_sae_ccmp() } else { frame::rsn_psk_ccmp() });
            let m2 = Key { info: ver | eapol::KI_PAIRWISE | eapol::KI_MIC, key_len: 0, replay: k.replay, nonce: self.snonce, rsc: [0; 8], mic: [0; 16], data: rsn };
            let _ = now;
            return vec![self.eapol_frame(&m2)];
        }
        // Message 3: same nonce, a MIC made with our KCK, and the group key wrapped with our KEK.
        let Some(ptk) = self.ptk.as_ref() else { return Vec::new() };
        if self.anonce != Some(k.nonce) || k.info & eapol::KI_INSTALL == 0 || k.info & eapol::KI_ENCRYPTED == 0 { return self.fail("message 3 of the handshake did not match message 1"); }
        let frame_nomic = eapol::without_mic(payload);
        let mic = if sae { keys::eapol_mic_cmac(&ptk.kck, &frame_nomic) } else { keys::eapol_mic(&ptk.kck, &frame_nomic) };
        if !keys::same(&mic, &k.mic) { return self.fail("the handshake failed its integrity check (wrong passphrase?)"); }
        let Some(mut data) = keys::unwrap(&ptk.kek, &k.data) else { return self.fail("the group key could not be unwrapped") };
        let want = if sae { Security::Wpa3Sae } else { Security::Wpa2Psk };
        let rsn_ok = eapol::rsn_ie(&data).is_some_and(|r| frame::rsn_security(r) == want);
        let gtk = eapol::gtk(&data);
        let igtk = eapol::igtk(&data);
        data.zeroize();
        if !rsn_ok { return self.fail("the access point's security changed during the handshake"); }
        let Some(gtk) = gtk else { return self.fail("message 3 carried no group key") };
        if sae && igtk.is_none() { return self.fail("message 3 carried no integrity group key (protected management frames)"); }
        self.last_replay = Some(k.replay);
        let m4 = Key { info: ver | eapol::KI_PAIRWISE | eapol::KI_MIC | eapol::KI_SECURE, key_len: 0, replay: k.replay, nonce: [0; 32], rsc: [0; 8], mic: [0; 16], data: Vec::new() };
        let out = vec![self.eapol_frame(&m4)];
        // Keys in place: from now on data goes protected.
        self.gtk = Some(gtk);
        if let Some((id, ipn, k)) = igtk {
            self.igtk = Some((id, k));
            // Message 3 gives the last packet number used: group management frames must come with a higher one.
            self.rx_igtk = Replay::default();
            self.rx_igtk.accept(ipn);
        }
        self.rx_mgmt = Replay::default();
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
            None if self.security() == Security::Open => Some(f),
            None => None,
        }
    }

    /// Takes the events reported since the last call.
    pub fn take_events(&mut self) -> Vec<Event> { core::mem::take(&mut self.events) }
}
