//! What an update server, or whoever answers in its place, sends: web addresses and the places it sends the asker on to,
//! HTTP answers cut anywhere, and the list of updates itself, looked at both before its signature (`open`) and as if that
//! were good. And the facts the kernel writes for `updaterd`, which have to come out of it as they went in.
#![no_main]
use apppkg::updates::{self, Facts, List, What};
use libfuzzer_sys::fuzz_target;
#[path = "../../abi/updateipc.rs"]
#[allow(dead_code)]
mod updateipc;
use netproto::http::{Body, Head, Url};

/// The code, the file's bytes, and whether they were all there, from an answer that arrives in pieces of `step`.
fn hear(data: &[u8], step: usize) -> Option<(u16, Vec<u8>, bool)> {
    let (mut early, mut on) = (Vec::new(), None::<(u16, Body)>);
    let (mut out, mut done) = (Vec::new(), false);
    for p in data.chunks(step) {
        let rest;
        let (body, p) = match on.as_mut() {
            Some((_, b)) => (b, p),
            None => {
                early.extend_from_slice(p);
                let Some((h, at)) = Head::read(&early).ok()? else { continue };
                assert!(h.total.is_none_or(|t| h.from <= t) && (h.code == 206 || h.from == 0), "{h:?}");
                rest = early[at..].to_vec();
                (&mut on.insert((h.code, h.body())).1, &rest[..])
            }
        };
        done = body.take(p, &mut |d| out.extend_from_slice(d)).ok()?;
        if done { break; }
    }
    let (code, body) = on?;
    Some((code, out, done || body.closed()))
}

fuzz_target!(|data: &[u8]| {
    let Some((&pick, data)) = data.split_first() else { return };
    let n = |off: usize| data.get(off..off + 8).and_then(|b| b.try_into().ok()).map(u64::from_le_bytes).unwrap_or(0);
    let (from, total, len) = (n(0), n(8), n(16));
    let system = pick & 1 != 0;
    if updateipc::valid_offer_extent(system, from, total, len, updates::FILE_MAX, updates::SYSTEM_MAX) {
        assert!(len > 0 && from.checked_add(len).is_some_and(|end| end <= total));
        assert!(if system { total <= updates::SYSTEM_MAX } else { from == 0 && total == len && len <= updates::FILE_MAX });
    }
    if let Ok(name) = core::str::from_utf8(data) {
        if updateipc::valid_offer_name(name) { assert!(!name.contains('/') && !name.contains(char::is_whitespace)); }
    }
    match pick % 4 {
        0 => {
            let Ok(t) = core::str::from_utf8(data) else { return };
            let (a, b) = t.split_once('\n').unwrap_or((t, ""));
            let Some(u) = Url::parse(a) else { return };
            assert_eq!(Url::parse(&u.text()).as_ref(), Some(&u), "{a:?}");
            if let Some(to) = u.follow(b) {
                assert!(to.https || !u.https, "{a:?} sends on to {b:?} without TLS");
                assert_eq!(Url::parse(&to.text()).as_ref(), Some(&to), "{b:?}");
            }
            assert!(!updates::path_ok(b) || Url::parse(&u.beside(b).text()).is_some_and(|x| (x.host, x.port) == (u.host.clone(), u.port)), "{b:?} beside {a:?}");
        }
        1 => {
            // The network may cut an answer anywhere: what comes of it is the same.
            let whole = hear(data, data.len().max(1));
            for step in [1, 7, 1000] { assert_eq!(hear(data, step), whole, "in pieces of {step}"); }
        }
        2 => {
            let _ = updates::open(&[7; 32], data, (2026, 12, 25));
            let Ok(l) = List::parse(data) else { return };
            let _ = (l.fresh((2026, 12, 25), 3), l.fresh((1, 1, 1), 0));
            let have: Vec<_> = l.items.iter().take(40).filter(|i| !matches!(i.what, What::Revoked(_))).map(|i| (String::from(i.name()), (0, 0, 0))).collect();
            let asked = l.items.iter().skip(40).map(|i| String::from(i.name())).collect();
            let mut f = Facts { have, asked, system: Some((0, u64::MAX)), ..Facts::default() };
            // What is wanted is fetched once and then no longer wanted.
            let mut rounds = 0;
            loop {
                let w: Vec<_> = l.wanted(&f).into_iter().filter(|i| !matches!(i.what, What::Revoked(_))).map(|i| i.file()).collect();
                if w.is_empty() { break; }
                for (k, n) in w.iter().enumerate() { assert!(!w[..k].contains(n) && !f.kept.contains(n), "{n} twice"); }
                f.kept.extend(w);
                rounds += 1;
                assert!(rounds <= l.items.len() + 1, "never done");
            }
        }
        _ => {
            let Some(f) = core::str::from_utf8(data).ok().and_then(Facts::parse) else { return };
            assert_eq!(Facts::parse(&f.text()), Some(f));
        }
    }
});
