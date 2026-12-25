//! WireGuard input from the network and from configuration files (a hostile peer or a forged packet must not crash
//! netd): packets to a tunnel that has sent its handshake initiation (responses, cookies, data, and initiations of the
//! peer's own), the `wg` configuration parser and base64 keys. The first byte of each packet may patch in the tunnel's
//! own sender index, or a valid `mac1` for an initiation, so those checks pass and the deeper paths are tried.
#![no_main]
use libfuzzer_sys::fuzz_target;
use wgproto::{Config, Fresh, Tunnel};

fuzz_target!(|data: &[u8]| {
    let cfg = Config { private: [1; 32], peer_public: wgproto::public_key(&[2; 32]), psk: [0; 32], keepalive_s: 25 };
    let mut t = Tunnel::new(cfg, 0x1000);
    let init = t.initiate(10, (1_700_000_000, 0), Fresh { ephemeral: [3; 32], index: 0x1234 });
    let ours = if init.len() >= 8 { [init[4], init[5], init[6], init[7]] } else { [0; 4] };
    let mut now = 11;
    let mine = wgproto::public_key(&[1; 32]);
    for chunk in data.split(|&b| b == 0xFF).take(16) {
        let mut pkt = chunk.to_vec();
        if pkt.len() > 12 && pkt[0] & 1 == 1 {
            // A handshake response (type 2) and transport data (type 4) name the receiver at different offsets.
            pkt[8..12].copy_from_slice(&ours);
            if pkt.len() > 8 { pkt[4..8].copy_from_slice(&ours); }
        }
        if pkt.first().is_some_and(|b| b & 3 == 1) && pkt.len() >= 20 {
            // An initiation (type 1) of the right size whose first authenticator holds.
            pkt.resize(wgproto::INIT_LEN, 0);
            pkt[..4].copy_from_slice(&[wgproto::MSG_INIT, 0, 0, 0]);
            let mac = wgproto::mac1(&mine, &pkt[..116]);
            pkt[116..132].copy_from_slice(&mac);
            now += 30;
        }
        let _ = t.receive(&pkt, now, || Fresh { ephemeral: [5; 32], index: 0x9ABC });
        let _ = t.tick(now, (1_700_000_000 + now, 0), || Fresh { ephemeral: [4; 32], index: 0x5678 });
        now += 3;
    }
    if let Ok(text) = core::str::from_utf8(data) {
        let _ = wgproto::packet(data);
        if let Ok(c) = wgproto::parse_conf(text) {
            assert!(!c.allowed.is_empty() && !c.addresses.is_empty() && c.endpoint.1 != 0);
            for a in &c.dns { let _ = wgproto::through(a, &c.allowed, &c.addresses); }
        }
        let _ = wgproto::key_from_base64(text);
    }
});
