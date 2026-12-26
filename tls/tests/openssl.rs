//! The client against OpenSSL's servers: both versions, every cipher and group, all kinds of certificates; servers that are
//! refused; a connection that somebody changes, cuts or talks down on its way.
use aurora_tls::{Authority, Client, Lost, Refused, Seen, System, Who, Wire};
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Duration;

#[derive(Debug)]
struct Host;
impl System for Host {
    fn random(&self, b: &mut [u8]) -> bool { std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(b)).is_ok() }
    /// 2026-12-27: the test certificates are good then.
    fn now(&self) -> u64 { 1_798_400_000 }
}
static HOST: Host = Host;

/// A socket, and somebody on the way who may change what the server says (`spoil`: the place and what to change there), what
/// the client says first, or cut the connection after so many bytes.
#[derive(Default)]
struct Way { s: Option<UnixStream>, came: usize, spoil: Option<(usize, u8)>, cut: Option<usize>, first: Option<fn(&mut Vec<u8>)> }
impl Wire for Way {
    fn read(&mut self, b: &mut [u8]) -> Result<usize, Lost> {
        // Little by little, so that records come in parts.
        let most = b.len().min(1 + self.came % 4001).min(self.cut.map_or(usize::MAX, |c| c.saturating_sub(self.came)));
        if most == 0 { return Ok(0); }
        let n = self.s.as_mut().unwrap().read(&mut b[..most]).map_err(|_| Lost)?;
        if let Some((at, x)) = self.spoil { if (self.came..self.came + n).contains(&at) { b[at - self.came] ^= x; } }
        self.came += n;
        Ok(n)
    }
    fn write(&mut self, b: &[u8]) -> Result<(), Lost> {
        let mut b = b.to_vec();
        if let Some(f) = self.first.take() { f(&mut b); }
        self.s.as_mut().unwrap().write_all(&b).map_err(|_| Lost)
    }
}

fn data(n: &str) -> PathBuf { Path::new(env!("CARGO_MANIFEST_DIR")).join("../scripts/testdata/tls").join(n) }
/// `openssl s_server` at a socket of its own, serving `folder` (`-WWW`) or, with none, saying back what it hears, in reverse.
struct Server { child: Child, at: PathBuf }
impl Drop for Server { fn drop(&mut self) { let _ = self.child.kill(); let _ = self.child.wait(); let _ = std::fs::remove_dir_all(self.at.parent().unwrap()); } }
impl Server {
    fn new(cert: &str, more: &[&str]) -> Server {
        static N: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!("aurora-tls-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("long"), long()).unwrap();
        let at = dir.join("s");
        #[allow(clippy::zombie_processes)] // (Without a server the test is over.)
        let child = Command::new("openssl").arg("s_server").arg("-unix").arg(&at).args(["-cert".as_ref(), data(&format!("{cert}.pem")).as_os_str(), "-key".as_ref(), data(&format!("{cert}.key")).as_os_str()])
            .arg("-cert_chain").arg(data(&format!("{cert}.pem"))).args(["-no_ticket", "-quiet"]).args(more)
            .current_dir(&dir).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().expect("these tests need `openssl`");
        for _ in 0..1000 { if at.exists() { return Server { child, at }; } std::thread::sleep(Duration::from_millis(5)); }
        panic!("openssl s_server did not start: {more:?}");
    }
    fn way(&self) -> Way {
        // (The socket's name is there a moment before anybody listens at it.)
        for _ in 0..200 {
            if let Ok(s) = UnixStream::connect(&self.at) { s.set_read_timeout(Some(Duration::from_secs(20))).unwrap(); return Way { s: Some(s), ..Way::default() }; }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("nobody listens");
    }
    fn open(&self, host: &str, who: Who) -> (Result<Client<Way>, Refused>, Seen) { let mut seen = Seen::default(); (Client::open(self.way(), host, who, &HOST, &mut seen), seen) }
}
/// Longer than any record, and never the same.
fn long() -> Vec<u8> { (0..300_000u32).flat_map(|i| i.wrapping_mul(2654435761).to_le_bytes()).collect() }
/// The trust store: two authorities, and the list of the certificates one of them withdrew.
fn store() -> Who { Who::Named(Arc::new(["test-ca.der", "web-ca.crl", "web-ca.der"].map(|n| Authority { der: netproto::x509::trusted(&std::fs::read(data(n)).unwrap()).remove(0), file: n.into() }).into())) }
fn print_of(cert: &str) -> [u8; 32] {
    use sha2::Digest;
    let pem = std::fs::read(data(&format!("{cert}.pem"))).unwrap();
    sha2::Sha256::digest(&netproto::x509::certificates(&pem)[0]).into()
}
/// Reads until the end; what came, and how it ended.
fn rest(c: &mut Client<Way>) -> (Vec<u8>, Result<(), Refused>) {
    let (mut all, mut b) = (Vec::new(), [0u8; 5000]);
    loop { match c.read(&mut b) { Ok(0) => return (all, Ok(())), Ok(n) => all.extend_from_slice(&b[..n]), Err(e) => return (all, Err(e)) } }
}
fn fetch(c: &mut Client<Way>) -> (Vec<u8>, Result<(), Refused>) {
    c.write(b"GET /long HTTP/1.0\r\n\r\n").unwrap();
    let (all, end) = rest(c);
    let at = all.windows(4).position(|w| w == b"\r\n\r\n").map_or(all.len(), |i| i + 4);
    (all[at..].to_vec(), end)
}
const HOSTNAME: &str = "aurora-test.invalid";

/// A name for people, which certificate, what the server is told, and what must have been agreed on.
type Case = (&'static str, &'static [&'static str], &'static str, &'static str);
#[test]
fn both_versions_with_every_cipher() {
    let v3: &[Case] = &[
        ("server", &["-tls1_3", "-ciphersuites", "TLS_AES_128_GCM_SHA256"], "TLS 1.3", "TLS_AES_128_GCM_SHA256"),
        ("web", &["-tls1_3", "-ciphersuites", "TLS_AES_256_GCM_SHA384"], "TLS 1.3", "TLS_AES_256_GCM_SHA384"),
        ("web-rsa", &["-tls1_3", "-ciphersuites", "TLS_CHACHA20_POLY1305_SHA256"], "TLS 1.3", "TLS_CHACHA20_POLY1305_SHA256"),
        ("web-rsa", &["-tls1_3", "-sigalgs", "RSA-PSS+SHA384"], "TLS 1.3", ""),
        ("web-rsa", &["-tls1_3", "-sigalgs", "RSA-PSS+SHA512"], "TLS 1.3", ""),
        // The key exchange the client begins with is another: the server asks for one it knows.
        ("web", &["-tls1_3", "-groups", "P-256"], "TLS 1.3", ""),
        ("web", &["-tls1_3", "-groups", "P-384"], "TLS 1.3", ""),
        ("web", &["-tls1_3", "-groups", "X25519"], "TLS 1.3", ""),
        // Both know both: the newer one.
        ("web", &[], "TLS 1.3", ""),
    ];
    let v2: &[Case] = &[
        ("server", &["-tls1_2", "-cipher", "ECDHE-ECDSA-AES128-GCM-SHA256"], "TLS 1.2", "TLS_ECDHE_ECDSA_WITH_AES_128_GCM_SHA256"),
        ("web", &["-tls1_2", "-cipher", "ECDHE-ECDSA-AES256-GCM-SHA384"], "TLS 1.2", "TLS_ECDHE_ECDSA_WITH_AES_256_GCM_SHA384"),
        ("web", &["-tls1_2", "-cipher", "ECDHE-ECDSA-CHACHA20-POLY1305"], "TLS 1.2", "TLS_ECDHE_ECDSA_WITH_CHACHA20_POLY1305_SHA256"),
        ("web-rsa", &["-tls1_2", "-cipher", "ECDHE-RSA-AES128-GCM-SHA256"], "TLS 1.2", "TLS_ECDHE_RSA_WITH_AES_128_GCM_SHA256"),
        ("web-rsa", &["-tls1_2", "-cipher", "ECDHE-RSA-AES256-GCM-SHA384"], "TLS 1.2", "TLS_ECDHE_RSA_WITH_AES_256_GCM_SHA384"),
        ("web-rsa", &["-tls1_2", "-cipher", "ECDHE-RSA-CHACHA20-POLY1305"], "TLS 1.2", "TLS_ECDHE_RSA_WITH_CHACHA20_POLY1305_SHA256"),
        ("web", &["-tls1_2", "-groups", "P-256"], "TLS 1.2", ""),
        ("web", &["-tls1_2", "-groups", "P-384"], "TLS 1.2", ""),
        // All that a server may sign with then; the hash goes with any curve.
        ("web", &["-tls1_2", "-sigalgs", "ECDSA+SHA384"], "TLS 1.2", ""),
        ("web-rsa", &["-tls1_2", "-sigalgs", "RSA+SHA256"], "TLS 1.2", ""),
        ("web-rsa", &["-tls1_2", "-sigalgs", "RSA+SHA384"], "TLS 1.2", ""),
        ("web-rsa", &["-tls1_2", "-sigalgs", "RSA+SHA512"], "TLS 1.2", ""),
        ("web-rsa", &["-tls1_2", "-sigalgs", "RSA-PSS+SHA256"], "TLS 1.2", ""),
        ("web-rsa", &["-tls1_2", "-sigalgs", "RSA-PSS+SHA512"], "TLS 1.2", ""),
        // One that says no more than 1 KiB at a time.
        ("web", &["-tls1_2", "-max_send_frag", "1024"], "TLS 1.2", ""),
    ];
    let want = long();
    for (cert, how, version, cipher) in v3.iter().chain(v2) {
        let s = Server::new(cert, &[&["-WWW"], *how].concat());
        // By the trust store, by the one certificate that is expected, and without expecting any.
        for (who, file) in [(store(), Some(if *cert == "server" { "test-ca.der" } else { "web-ca.der" })), (Who::Pinned(Some(print_of(cert))), None), (Who::Pinned(None), None)] {
            let (c, seen) = s.open(HOSTNAME, who);
            let mut c = c.unwrap_or_else(|e| panic!("{cert} {how:?}: {e:?}"));
            assert!(seen.proved && seen.why.is_none() && seen.print == Some(print_of(cert)) && seen.file.as_deref() == file, "{cert} {how:?}");
            let (v, said) = c.terms();
            assert!(v == *version && (cipher.is_empty() || said == *cipher), "{cert} {how:?}: {v} {said}");
            let (got, end) = fetch(&mut c);
            assert!(got == want, "{cert} {how:?}: {} of {} bytes", got.len(), want.len());
            assert_eq!(end, Ok(()), "{cert} {how:?}");
            c.close();
        }
    }
}

#[test]
fn servers_that_are_refused() {
    let who = |r: (Result<Client<Way>, Refused>, Seen), what: &str| match r.0 { Err(Refused::Who(w)) => { assert!(w.contains(what), "{w}"); assert!(!r.1.proved && r.1.why == Some(w)); r.1 } Err(e) => panic!("{what}: {e:?}"), Ok(_) => panic!("{what}: reached") };
    for v in ["-tls1_3", "-tls1_2"] {
        let s = Server::new("web", &["-WWW", v]);
        who(s.open("bank.invalid", store()), "another name");
        who(s.open("10.0.2.3", store()), "another name");
        who(s.open("no name", store()), "no name");
        who(s.open(HOSTNAME, Who::Named(Arc::new(Vec::new()))), "no certificate authority");
        // By an address in the certificate it is reached, and so are the names below its own.
        assert!(s.open("10.0.2.2", store()).0.is_ok());
        let seen = who(s.open(HOSTNAME, Who::Pinned(Some([7; 32]))), "not the one trusted");
        assert_eq!(seen.print, Some(print_of("web")));
        who(Server::new("untrusted", &["-WWW", v]).open(HOSTNAME, store()), "no certificate authority");
        who(Server::new("forged", &["-WWW", v]).open("bank.invalid", store()), "no certificate authority");
        who(Server::new("web-gone", &["-WWW", v]).open("gone.aurora-test.invalid", store()), "was withdrawn");
        // A printer's own certificate: for whoever expects this one, whatever its name.
        let s = Server::new("printer-rsa", &["-WWW", v]);
        who(s.open("printer.invalid", store()), "no certificate authority");
        assert!(s.open("10.1.2.3", Who::Pinned(Some(print_of("printer-rsa")))).0.is_ok() && s.open("a printer", Who::Pinned(None)).0.is_ok());
    }
    let tls = |r: (Result<Client<Way>, Refused>, Seen), what: &str| match r.0 { Err(Refused::Tls(w)) => assert!(w.contains(what), "{w}"), Err(e) => panic!("{what}: {e:?}"), Ok(_) => panic!("{what}: reached") };
    // What is too old: a cipher that hides changes, an exchange whose key is the certificate's, version 1.1.
    for how in [&["-tls1_2", "-cipher", "ECDHE-RSA-AES128-SHA256"][..], &["-tls1_2", "-cipher", "AES128-GCM-SHA256"], &["-tls1_1", "-cipher", "ALL:@SECLEVEL=0"]] {
        tls(Server::new("web-rsa", &[&["-WWW"], how].concat()).open(HOSTNAME, store()), "neither TLS 1.3 nor 1.2");
    }
    // It wants to know who asks.
    tls(Server::new("web", &["-WWW", "-Verify", "1", "-tls1_2"]).open(HOSTNAME, store()), "");
    let s = Server::new("web", &["-WWW", "-Verify", "1", "-tls1_3"]);
    let (c, _) = s.open(HOSTNAME, store());
    // (In TLS 1.3 this side is done before the server says so.)
    let r = c.and_then(|mut c| rest(&mut c).1);
    assert!(matches!(&r, Err(Refused::Tls(w)) if w.contains("certificate of this computer")), "{r:?}");
}

#[test]
fn somebody_on_the_way() {
    // The offer of TLS 1.3 taken out of what the client says: the server's answer shows that it knows it.
    let s = Server::new("web", &["-WWW"]);
    let mut w = s.way();
    w.first = Some(|b| { let i = b.windows(4).position(|w| w == [3, 4, 3, 3]).unwrap(); b[i + 1] = 3; });
    match Client::open(w, HOSTNAME, store(), &HOST, &mut Seen::default()) { Err(Refused::Tls(w)) => assert!(w.contains("Downgrade"), "{w}"), Err(e) => panic!("{e:?}"), Ok(_) => panic!("talked down to TLS 1.2") }
    let want = long();
    for v in ["-tls1_3", "-tls1_2"] {
        let s = Server::new("web", &["-WWW", v]);
        // How much the server says until the connection stands, and in all.
        let (c, _) = s.open(HOSTNAME, store());
        let mut c = c.unwrap();
        let shaken = c.wire.came;
        assert_eq!(fetch(&mut c).1, Ok(()));
        let all = c.wire.came;
        // (The server waits for this side to go before it hears the next one.)
        c.close();
        assert!(shaken > 1000 && all > want.len());
        let mut kinds = (0, 0);
        // A changed byte: nowhere does anything come out that the server did not say.
        for at in (0..shaken).step_by(7).chain((shaken..all).step_by(90_001)) {
            let mut w = s.way();
            w.spoil = Some((at, 1 << (at % 8)));
            // (A record that claims to be longer than it is waits for more. The server has nothing more to say, so it must not wait long.)
            w.s.as_ref().unwrap().set_read_timeout(Some(Duration::from_millis(if at < shaken { 300 } else { 2000 }))).unwrap();
            let Ok(mut c) = Client::open(w, HOSTNAME, store(), &HOST, &mut Seen::default()) else { kinds.0 += 1; continue };
            let (got, end) = fetch(&mut c);
            assert!(want.starts_with(&got), "{v}, byte {at}");
            // (What is changed in a record's head may be nothing that counts, as its version in TLS 1.3.)
            if end.is_ok() { assert!(got == want, "{v}, byte {at}"); kinds.1 += 1; }
        }
        assert!(kinds.0 > shaken / 7 - 12 && kinds.1 < 12, "{v}: {kinds:?} of {shaken}");
        // Cut off: never taken for the end.
        for at in (1..shaken).step_by(131).chain((shaken..all - 20).step_by(90_001)) {
            let mut w = s.way();
            w.cut = Some(at);
            match Client::open(w, HOSTNAME, store(), &HOST, &mut Seen::default()) {
                Err(e) => assert_eq!(e, Refused::Cut, "{v}, cut at {at} of {shaken}"),
                Ok(mut c) => { let (got, end) = fetch(&mut c); assert!(want.starts_with(&got) && end == Err(Refused::Cut), "{v}, cut at {at}: {end:?}"); }
            }
        }
    }
}

#[test]
fn much_is_sent_and_the_keys_change_on_the_way() {
    use std::io::BufRead;
    for v in ["-tls1_3", "-tls1_2"] {
        // This server prints what it hears.
        let mut s = Server::new("web-rsa", &[v]);
        let _ = s.child.kill();
        let _ = s.child.wait();
        let at = s.at.with_file_name("t");
        s.child = Command::new("openssl").args(["s_server", v, "-no_ticket", "-unix"]).arg(&at).args(["-cert".as_ref(), data("web-rsa.pem").as_os_str(), "-key".as_ref(), data("web-rsa.key").as_os_str()])
            .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
        s.at = at;
        let mut out = std::io::BufReader::new(s.child.stdout.take().unwrap());
        let mut typed = s.child.stdin.take().unwrap();
        let (c, _) = s.open(HOSTNAME, Who::Pinned(None));
        let mut c = c.unwrap();
        let (say, heard) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut l = String::new();
            while out.read_line(&mut l).is_ok_and(|n| n > 0) { if l.starts_with("line ") && say.send(l.clone()).is_err() { return; } l.clear(); }
        });
        // (It also prints what it does itself, in the middle of a line if it must: so all of a text has to be there before it is told to do anything.)
        let mut lines = String::new();
        let mut until = |last: &str| while !lines.ends_with(last) { lines += &heard.recv_timeout(Duration::from_secs(20)).expect(last); };
        let text: String = (0..20_000).map(|i| format!("line {i} {}\n", "x".repeat(i % 97))).collect();
        c.write(text.as_bytes()).unwrap();
        c.write(b"").unwrap();
        until("\nline 19999 xxxxxxxxxxxxxxxxx\n");
        // The server takes new keys and asks for new ones of this side ("K"), and says something with them.
        for round in 0..3 {
            if v == "-tls1_3" { typed.write_all(b"K\n").unwrap(); std::thread::sleep(Duration::from_millis(100)); }
            typed.write_all(format!("hello {round}\n").as_bytes()).unwrap();
            let mut b = [0u8; 100];
            let mut got = Vec::new();
            while !got.ends_with(b"\n") { let n = c.read(&mut b).unwrap(); assert!(n > 0); got.extend_from_slice(&b[..n]); }
            assert_eq!(got, format!("hello {round}\n").as_bytes(), "{v}");
            c.write(format!("line round {round}\n").as_bytes()).unwrap();
            until(&format!("\nline round {round}\n"));
        }
        let want = text + "line round 0\nline round 1\nline round 2\n";
        assert!(lines == want, "{v}: {} of {} bytes came, other from {:?} on", lines.len(), want.len(), lines.lines().zip(want.lines()).find(|(a, b)| a != b));
        c.close();
    }
}
