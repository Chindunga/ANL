//! Path limits (ABI 1.8 `unveil`): after the first path is named only the named paths can be reached, through
//! the system service, file mappings, spawn by path and locks; read-only and hidden parts hold; another program
//! cannot be started to get round them; locking ends changes; a child inherits them.
#![no_std]
#![no_main]
use aurora_userland::*;
use aurora_userland::sysabi::*;
entry!(main);
fn ok(what: &str, good: bool) { Line::new().s("veiltest: ").s(what).s(if good { " ok" } else { " BAD" }).say(); }

/// A system-service request: (refused by the path limits, the answer text).
fn request<'a>(id: u8, args: &[&[u8]], out: &'a mut [u8; 512]) -> (bool, &'a [u8]) {
    let mut req = [0u8; 600];
    let mut n = 0;
    req[n] = id; n += 1;
    for a in args { req[n] = 0; n += 1; req[n..n + a.len()].copy_from_slice(a); n += a.len(); }
    let got = call(&req[..n], out).min(out.len());
    let body = &out[..got];
    let text = body.iter().position(|&b| b == 0).map_or(body, |z| &body[z + 1..]);
    (text.windows(13).any(|w| w == b"outside this "), text)
}
fn has(t: &[u8], s: &[u8]) -> bool { t.windows(s.len()).any(|w| w == s) }

/// Paths under this program's data folder (built-in programs may use only that folder).
struct P { b: [u8; 200], n: usize }
impl P {
    fn with(&self, s: &str) -> P { let mut p = P { b: self.b, n: self.n }; p.b[p.n..p.n + s.len()].copy_from_slice(s.as_bytes()); p.n += s.len(); p }
    fn s(&self) -> &str { core::str::from_utf8(&self.b[..self.n]).unwrap_or("") }
    fn b(&self) -> &[u8] { &self.b[..self.n] }
}

const READ: u8 = 0x13;
const NEST: u8 = 0x15;
const PUT: u8 = 0x16;
const DUP: u8 = 0x1A;
const MOVE: u8 = 0x19;
const SEEK: u8 = 0x20;
const RUN: u8 = 0x60;

fn main() -> i32 {
    let mut o = [0u8; 512];
    ok("a process starts without limits", veil() == (0, false, false));
    let n = call(&[0x12], &mut o).min(o.len());
    let home = core::str::from_utf8(&o[..n]).unwrap_or("").split('\n').nth(2).unwrap_or("/home");
    let mut base = P { b: [0; 200], n: 0 };
    base = base.with(home);
    base = base.with("/Library/Application Support/veiltest");
    let (inn, out, hidden) = (base.with("/in"), base.with("/out"), base.with("/in/hidden"));
    for d in [&base, &inn, &out, &hidden] { let _ = request(NEST, &[d.b()], &mut o); }
    let (a, key, outside) = (inn.with("/a.txt"), hidden.with("/key.txt"), base.with("/outside.txt"));
    let _ = request(PUT, &[a.b(), b"inside"], &mut o);
    let _ = request(PUT, &[key.b(), b"hidden"], &mut o);
    let _ = request(PUT, &[outside.b(), b"outside"], &mut o);
    let (no, t) = request(READ, &[outside.b()], &mut o);
    ok("before limits the whole data folder can be read", !no && has(t, b"outside"));
    ok("a relative path is refused", unveil("tmp", UNVEIL_READ) == Err(Errno::Inval));
    ok("a path with .. is refused", unveil("/tmp/veiltest/../x", UNVEIL_READ) == Err(Errno::Inval));
    ok("an unknown mode is refused", unveil("/tmp", 4) == Err(Errno::Inval));
    ok("naming paths", unveil(inn.s(), UNVEIL_READ).is_ok() && unveil(out.with("/").s(), UNVEIL_READ | UNVEIL_WRITE).is_ok()
        && unveil(hidden.s(), 0).is_ok());
    ok("getid reports three paths", veil() == (3, true, false));
    let (no, t) = request(READ, &[a.b()], &mut o);
    ok("a file inside can be read", !no && has(t, b"inside"));
    ok("a file outside cannot be read", request(READ, &[outside.b()], &mut o).0);
    ok("a file in a hidden part cannot be read", request(READ, &[key.b()], &mut o).0);
    ok("a read-only part cannot be written", request(PUT, &[inn.with("/b.txt").b(), b"x"], &mut o).0);
    let (no, t) = request(PUT, &[out.with("/c.txt").b(), b"written"], &mut o);
    ok("a writable part can be written", !no && !has(t, b"call:"));
    ok("a copy out of a read-only part works", !request(DUP, &[a.b(), out.with("/copy.txt").b()], &mut o).0);
    ok("a move out of a read-only part is refused", request(MOVE, &[a.b(), out.with("/moved.txt").b()], &mut o).0);
    ok("search of the whole disk is refused", request(SEEK, &[b"veiltest"], &mut o).0);
    ok("starting another program through the shell is refused", request(RUN, &[b"hello"], &mut o).0);
    ok("a file mapping inside works", mmap_file(a.s(), 4096, false).is_ok());
    ok("a file mapping outside is refused", mmap_file(outside.s(), 4096, false).map(|_| ()) == Err(Errno::Acces));
    ok("a writable shared mapping of a read-only part is refused", mmap_file_shared(a.s(), 4096, true, false).map(|_| ()) == Err(Errno::Acces));
    ok("a spawn by path outside is refused", spawn_path("/bin/hello").map(|_| ()) == Err(Errno::Acces));
    ok("a lock outside is refused", flock(outside.s(), "sh", Some(0)) == Err(Errno::Acces));
    ok("a lock inside works", flock(a.s(), "sh", Some(0)).is_ok() && flock(a.s(), "un", Some(0)).is_ok());
    // A child inherits the limits: it reports through its exit code.
    let code = match spawn("veilkid") { Ok(p) => wait(p).map(|r| r.1).unwrap_or(-1), Err(_) => -1 };
    Line::new().s("veiltest: veilkid ended with code ").i(code).say();
    ok("a child inherits the limits", code == 0);
    ok("the child's narrowing left this process alone", mmap_file(a.s(), 4096, false).is_ok());
    ok("locking", unveil_lock().is_ok() && veil() == (3, true, true));
    ok("nothing can be added once locked", unveil("/", UNVEIL_READ) == Err(Errno::Perm));
    ok("nothing can be changed once locked", unveil(inn.s(), UNVEIL_READ | UNVEIL_WRITE) == Err(Errno::Perm));
    ok("the limits still hold", request(READ, &[outside.b()], &mut o).0);
    say("veiltest: done\n");
    0
}
