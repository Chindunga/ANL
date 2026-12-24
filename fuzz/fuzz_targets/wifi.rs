//! 802.11 frames from the air: anyone in range can send them. The input is a row of frames for one station:
//! a byte that says what to do (join, tick, or which frame type), a length, and the body. The harness writes the
//! header, so that a frame is from the access point the station knows and the body is what gets tested; some
//! frames are taken as they are. Then the parsers of the handshake's inner parts, which need the key otherwise.
#![no_main]
use libfuzzer_sys::fuzz_target;
use std::sync::OnceLock;
use wifiproto::{eapol, frame, keys, sta};

const AP: [u8; 6] = [2, 0, 0, 0, 0, 0xA0];
const ME: [u8; 6] = [2, 0, 0, 0, 0, 1];
const PASS: &[u8] = b"fuzzing the air";

fn head(ty: u8, subtype: u8, flags: u8, to: [u8; 6]) -> Vec<u8> {
    let mut v = Vec::new();
    frame::Header { ty, subtype, flags, a1: to, a2: AP, a3: AP, seq: 1 }.write(&mut v);
    v
}
/// A beacon of a network named "f".
fn beacon(rsn: Option<Vec<u8>>) -> Vec<u8> {
    let mut v = head(0, 8, 0, [0xFF; 6]);
    v.extend_from_slice(&[0; 8]);
    v.extend_from_slice(&[100, 0, if rsn.is_some() { 0x11 } else { 1 }, 0]);
    frame::put_ie(&mut v, 0, b"f");
    if let Some(r) = rsn { v.extend_from_slice(&r); }
    v
}

fuzz_target!(|data: &[u8]| {
    static PMK: OnceLock<[u8; 32]> = OnceLock::new();
    let Some((&mode, mut b)) = data.split_first() else { return };
    let mut s = sta::Sta::new(ME);
    let mut now = 1000;
    let _ = s.scan(now);
    let (rsn, cred) = match mode % 3 {
        0 => (None, sta::Cred::Open),
        1 => (Some(frame::rsn_psk_ccmp()), sta::Cred::Pmk(*PMK.get_or_init(|| keys::pmk(PASS, b"f").unwrap()))),
        _ => (Some(frame::rsn_sae_ccmp()), sta::Cred::Sae(PASS.to_vec())),
    };
    let _ = s.on_frame(&beacon(rsn), -40, now);
    let _ = s.join_with(b"f", cred, &sta::Fresh { snonce: [7; 32], secret: [9; 64] }, now);
    let mut n = 0;
    while b.len() >= 2 && n < 32 {
        n += 1;
        let (what, len) = (b[0], (b[1] as usize * 2).min(b.len() - 2));
        let body = &b[2..2 + len];
        b = &b[2 + len..];
        now += 10;
        let f = match what % 8 {
            0 => body.to_vec(),
            1 => { let _ = s.tick(now + what as u64 * 20); continue; }
            2 => [head(0, 11, 0, ME), body.to_vec()].concat(),              // authentication (SAE too)
            3 => [head(0, 1, 0, ME), body.to_vec()].concat(),               // association response
            4 => [head(0, if what & 8 != 0 { 12 } else { 10 }, what & 0x40, ME), body.to_vec()].concat(),
            5 => {                                                          // data: EAPOL
                let mut v = head(2, 0, 2, ME);
                v.extend_from_slice(&frame::SNAP);
                v.extend_from_slice(&frame::ETH_EAPOL.to_be_bytes());
                v.extend_from_slice(body);
                v
            }
            6 => [head(2, (what >> 3) & 8, 2 | what & 0x40, if what & 0x80 != 0 { [0xFF; 6] } else { ME }), body.to_vec()].concat(),
            _ => [head(0, if what & 8 != 0 { 5 } else { 8 }, 0, ME), body.to_vec()].concat(), // probe response, beacon
        };
        let _ = s.on_frame(&f, -50, now);
        let _ = s.send_eth(body);
        let _ = s.take_events();
    }
    if let Some(k) = eapol::Key::parse(data) { let _ = k.build(); }
    let _ = (eapol::gtk(data), eapol::igtk(data), eapol::rsn_ie(data), eapol::without_mic(data));
    let _ = (keys::unwrap(&[1; 16], data), keys::ccmp_decrypt(&[1; 16], data), keys::bip_check(&[1; 16], 4, data));
});
