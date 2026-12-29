//! Writes seeds for the `deskipc` target into the folder given: an outcome, a session call and commands, each
//! after its selector byte (0 outcome, 1 call, 2 command).
use aurora_gfx::remote::{Cmd, Outcome};
use aurora_gfx::wire::{Wire, W};
fn main() {
    let dir = std::path::PathBuf::from(std::env::args().nth(1).expect("usage: deskipc_seed <dir>"));
    let save = |name: &str, sel: u8, f: &dyn Fn(&mut W)| {
        let mut w = W::new();
        f(&mut w);
        let mut v = vec![sel];
        v.extend_from_slice(&w.0);
        std::fs::write(dir.join(name), v).expect("write");
    };
    let o = Outcome { redraw: 2, rect: Some((1, 2, 3, 4)), status: "s".into(), trace: vec!["t".into()],
        damage: vec![(0, 0, 10, 10)], surface_events: vec![(1, 1, 97, 0)], wake: 1000, ..Outcome::default() };
    save("outcome", 0, &|w| o.put(w));
    save("cmd-tick", 2, &|w| Cmd::Tick(5).put(w));
    save("cmd-surface", 2, &|w| Cmd::SurfaceNew { id: 3, w: 32, h: 32, title: "x".into(), prog: "p".into() }.put(w));
    save("cmd-print", 2, &|w| Cmd::Print(vec!["line".into()]).put(w));
    // A session call: its number, then its arguments (`wire.rs`); 0 is the first call.
    for n in 0..8u8 { std::fs::write(dir.join(format!("call-{n}")), [1, n, 0, 0, 0, 0]).expect("write"); }
}
