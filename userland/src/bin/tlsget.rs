//! An HTTPS request over TLS 1.3 or 1.2 (`aurora-tls`), through a network connection of the system service (`CALL_NET_*`).
//!
//! `tlsget <address> <port> <name> [path]`: connects to the address, asks for `name` (SNI) and checks that the
//! server's certificate chain ends at a certificate authority in the system trust store
//! (`/System/Library/Certificates`, DER or PEM files), was not withdrawn as far as a list there says, and names `name`, and is valid now. Prints the answer's
//! status line and the start of its body. Refuses servers it cannot check: there is no way to skip the checks.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;
use aurora_userland::sysabi;
use aurora_userland::*;
use alloc::sync::Arc;
use aurora_tls::{Authority, Client, Refused, Seen, Who};
#[path = "../tls.rs"]
#[allow(dead_code)]
mod tls;
use tls::{Stream, SYS};
entry!(main);
heap!(768 * 1024);

const STORE: &str = "/System/Library/Certificates";

fn main() -> i32 {
    heap_init();
    run_on_stack(512 * 1024, start)
}

extern "C" fn start() -> ! { exit(run()) }

// ---------------------------------------------------------------- the trust store
fn file_call(id: u8, args: &[&str], reply: &mut Vec<u8>) -> Result<(String, Vec<u8>), String> {
    let mut req = alloc::vec![id];
    req.extend_from_slice(b"");
    for a in args { req.push(0); req.extend_from_slice(a.as_bytes()); }
    let n = call_result(&req, reply).map_err(|e| String::from(e.text()))?;
    let body = &reply[..n];
    let z = body.iter().position(|&b| b == 0).ok_or_else(|| String::from("no answer from the file service"))?;
    let rest = &body[z + 1..];
    let nl = rest.iter().position(|&b| b == b'\n').unwrap_or(rest.len());
    let line = String::from_utf8_lossy(&rest[..nl]);
    match line.strip_prefix("ok") {
        Some(ok) => Ok((String::from(ok.trim()), rest[(nl + 1).min(rest.len())..].to_vec())),
        None => Err(String::from(line.trim_start_matches(|c: char| c.is_ascii_digit() || c.is_control()).trim())),
    }
}

fn read_file(path: &str, reply: &mut Vec<u8>) -> Result<Vec<u8>, String> {
    let (line, _) = file_call(sysabi::CALL_OPEN, &[path, "r"], reply)?;
    let mut w = line.split(' ');
    let id = String::from(w.next().unwrap_or(""));
    let size: usize = w.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    let mut data = Vec::new();
    let r = if size > 256 * 1024 { Err(String::from("too big")) } else {
        let mut res = Ok(());
        while data.len() < size {
            let (o, l) = (alloc::format!("{}", data.len()), alloc::format!("{}", (size - data.len()).min(sysabi::FILE_CHUNK_MAX)));
            match file_call(sysabi::CALL_FREAD, &[&id, &o, &l], reply) {
                Ok((_, b)) if !b.is_empty() => data.extend_from_slice(&b),
                Ok(_) => { res = Err(String::from("file ended early")); break; }
                Err(e) => { res = Err(e); break; }
            }
        }
        res
    };
    let _ = file_call(sysabi::CALL_CLOSE, &[&id], reply);
    r.map(|_| data)
}

/// Every certificate in the trust store and every list of withdrawn ones, with the file it came from.
fn trust_store() -> Vec<Authority> {
    let mut reply = alloc::vec![0u8; 512 + sysabi::FILE_CHUNK_MAX];
    let names: Vec<String> = match file_call(sysabi::CALL_LIST, &[STORE], &mut reply) {
        Ok((_, rows)) => String::from_utf8_lossy(&rows).lines()
            .filter_map(|r| { let f: Vec<&str> = r.split('\t').collect(); (f.len() >= 5 && f[0] == "f").then(|| String::from(f[4])) }).collect(),
        Err(e) => { say_all(alloc::format!("tlsget: the trust store {} cannot be read: {}\n", STORE, e).as_bytes()); return Vec::new(); }
    };
    let mut out = Vec::new();
    for n in names.iter().take(256) {
        let path = alloc::format!("{}/{}", STORE, n);
        match read_file(&path, &mut reply) {
            Ok(d) => for c in netproto::x509::trusted(&d) {
                if netproto::x509::list_date(&c).is_some() && !netproto::chain::list_is_good(&c) { say_all(alloc::format!("tlsget: {}: a list of withdrawn certificates that cannot be used\n", path).as_bytes()); }
                out.push(Authority { der: c, file: n.clone() });
            },
            Err(e) => say_all(alloc::format!("tlsget: {}: skipped: {}\n", path, e).as_bytes()),
        }
    }
    out
}

fn run() -> i32 {
    let mut ab = [0u8; 1024];
    let block = args_into(&mut ab);
    let a: Vec<&str> = arg_block(block).0.collect();
    let (Some(addr), Some(port), Some(name)) = (a.first(), a.get(1).and_then(|p| p.parse::<u16>().ok()), a.get(2)) else {
        say("usage: tlsget <address> <port> <name> [path]\n");
        return 2;
    };
    let path = a.get(3).copied().unwrap_or("/");
    let cas = trust_store();
    let lists = cas.iter().filter(|c| netproto::x509::list_date(&c.der).is_some()).count();
    let count = |n: usize, one: &str, more: &str| alloc::format!("{} {}", n, if n == 1 { one } else { more });
    say_all(alloc::format!("tlsget: {}{} in the trust store\n", count(cas.len() - lists, "certificate authority", "certificate authorities"),
        if lists == 0 { String::new() } else { alloc::format!(" and {} of withdrawn certificates", count(lists, "list", "lists")) }).as_bytes());
    let conn = match net_open("tcp", addr, port) {
        Ok(c) => c,
        Err(e) => { say_all(alloc::format!("tlsget: connection to {}:{} not opened: {}\n", addr, port, e.text()).as_bytes()); return 1; }
    };
    let t0 = uptime_ms();
    let mut seen = Seen::default();
    let mut tls = match Client::open(Stream::idle(conn, u64::MAX, 10_000), name, Who::Named(Arc::new(cas)), SYS, &mut seen) {
        Ok(t) => t,
        Err(e) => {
            let why = match e { Refused::Who(w) => String::from(w), Refused::Tls(w) => w, Refused::Lost | Refused::Cut => String::from("the connection ended") };
            say_all(alloc::format!("tlsget: TLS handshake with {} refused: {}\n", name, why).as_bytes());
            let _ = net_close(conn);
            return 1;
        }
    };
    let (version, cipher) = tls.terms();
    say_all(alloc::format!("tlsget: {} with {} ({}) in {} ms; certificate checked against {}\n", version, name, cipher, uptime_ms() - t0, seen.file.as_deref().unwrap_or("")).as_bytes());
    let req = alloc::format!("GET {} HTTP/1.0\r\nHost: {}\r\nUser-Agent: AuroraOS tlsget\r\nConnection: close\r\n\r\n", path, name);
    if tls.write(req.as_bytes()).is_err() { say("tlsget: the request was not sent\n"); return 1; }
    let mut answer = Vec::new();
    let mut buf = [0u8; 2048];
    while answer.len() < 64 * 1024 {
        match tls.read(&mut buf) { Ok(0) => break, Ok(k) => answer.extend_from_slice(&buf[..k]), Err(_) => break }
    }
    let text = String::from_utf8_lossy(&answer);
    let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    say_all(alloc::format!("tlsget: {}\n", head.lines().next().unwrap_or("(no status line)")).as_bytes());
    for l in body.lines().filter(|l| !l.trim().is_empty()).take(8) { say_all(alloc::format!("tlsget: | {}\n", l.trim_end()).as_bytes()); }
    tls.close();
    let _ = net_close(conn);
    0
}
