//! The clock's daemon: what time it is, from a server on the network or from an administrator, outside the kernel.
//!
//! initd starts it; the kernel gives it its own account and leaves it the console, memory, messages and network
//! connections. While the kernel names a server, it is asked with NTP (`netproto::ntp`): two answers that agree are
//! enough, and then not again for an hour or more. Without a server nothing here ever runs. The protocol with the
//! kernel is in `abi/timeipc.rs`.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::string::String;
use aurora_userland::sysabi::{self as s, Errno};
use aurora_userland::timeipc::*;
use aurora_userland::*;
use netproto::ntp::{self, Bad, Pace, Sample};
heap!(64 * 1024);
entry!(main);

/// How long an answer is waited for, and how long after a question the next one of the same round goes out at the earliest.
const ANSWER_MS: u64 = 2_000;
const BETWEEN_MS: u64 = 1_000;
/// Two rounds are at least this far apart, whoever wants one.
const REST_MS: u64 = 15_000;

/// Why a round found no time.
enum Why { Net(Errno), NoAnswer, Unsure, Said(Bad) }

impl Why {
    fn text(&self) -> &'static str {
        match self {
            Why::Net(Errno::NoEnt) => "its name has no address",
            Why::Net(e) => e.text(),
            Why::NoAnswer => "it does not answer",
            Why::Unsure => "its answers do not agree",
            Why::Said(b) => b.text(),
        }
    }
}

/// One question and its answer. A packet that answers another question is passed over.
fn ask(c: NetConn) -> Result<Sample, Why> {
    let mut nonce = [0u8; 8];
    random(&mut nonce).map_err(Why::Net)?;
    let sent = uptime_ms();
    net_send(c, &ntp::question(&nonce)).map_err(Why::Net)?;
    let mut buf = [0u8; 512];
    loop {
        let left = (sent + ANSWER_MS).saturating_sub(uptime_ms());
        if left == 0 { return Err(Why::NoAnswer); }
        let mut r = [NetReady { conn: c, read: false, write: false, gone: false }];
        if net_wait(&[c], true, false, left as u32, &mut r).map_err(Why::Net)? == 0 { continue; }
        let got = uptime_ms();
        let (n, state) = net_recv(c, &mut buf).map_err(Why::Net)?;
        if n == 0 { if state == NetState::Closed { return Err(Why::NoAnswer); } sleep(10); continue; }
        match ntp::answer(&buf[..n], &nonce, sent, got) { Ok(s) => return Ok(s), Err(Bad::NotOurs) => {} Err(b) => return Err(Why::Said(b)) }
    }
}

/// Asks `server` until two answers agree.
fn round(server: &str) -> Result<Sample, Why> {
    let (host, port) = ntp::server(server).ok_or(Why::Net(Errno::Inval))?;
    let c = net_open("udp", host, port).map_err(Why::Net)?;
    let (mut got, mut n, mut why) = ([Sample { start_ms: 0, error_ms: 0 }; ntp::ASKED], 0, Why::Unsure);
    for i in 0..ntp::ASKED {
        if i > 0 { sleep(BETWEEN_MS); }
        match ask(c) {
            Ok(s) => { got[n] = s; n += 1; }
            // It said that it does not want to be asked: once is enough.
            Err(w @ Why::Said(Bad::TooOften | Bad::Refused)) => { why = w; n = 0; break; }
            Err(w) => if n == 0 { why = w; },
        }
        if ntp::best(&got[..n]).is_some() { break; }
    }
    let _ = net_close(c);
    ntp::best(&got[..n]).ok_or(if n > 1 { Why::Unsure } else { why })
}

fn main() -> i32 {
    let _ = restrict(s::ALLOW_CONSOLE | s::ALLOW_MEMORY | s::ALLOW_IPC | s::ALLOW_FILES | s::ALLOW_NET, true);
    heap_init();
    let mut b = [0u8; 4 + s::MSG_MAX];
    let mut server = String::new();
    let mut generation = 0u64;
    // When the server is asked next, when it was asked last, and what it said of the machine's start.
    let (mut due, mut last, mut start) = (0u64, None::<u64>, None::<u64>);
    let mut pace = Pace::new();
    loop {
        let now = uptime_ms();
        let wait = if server.is_empty() { s::MSG_FOREVER } else { due.saturating_sub(now) };
        if wait > 0 {
            // Only the kernel is listened to: its messages come from no process.
            let Ok((0, n)) = msg_recv_wait(&mut b, wait) else { continue };
            let soon = last.map_or(0, |t| t + REST_MS);
            match &b[4..4 + n] {
                [MSG_SERVER, rest @ ..] if rest.len() >= 8 => {
                    let gen = u64::from_le_bytes(rest[..8].try_into().unwrap());
                    let name = core::str::from_utf8(&rest[8..]).unwrap_or("");
                    if gen == 0 { continue; }
                    if gen != generation || name != server {
                        generation = gen;
                        server = String::from(name); pace = Pace::new(); start = None; due = soon;
                    } else { due = soon; }
                }
                // The machine's count stood still if it slept: nothing to judge the clock's pace by.
                [MSG_ASK] => { due = due.min(soon); start = None; }
                [MSG_SET, t @ ..] if t.len() == 16 => {
                    let n = |i: usize| t[i..i + 8].iter().rev().fold(0u64, |v, b| v << 8 | u64::from(*b));
                    // A person sets the clock to the second.
                    if let Some(at) = n(0).checked_mul(1000).and_then(|ms| ms.checked_sub(n(8))) { Line::new().s(LINE_SET).u(0).s(" ").u(at).s(" 1000 ").s(BY_HAND).say(); }
                }
                _ => {}
            }
            continue;
        }
        let mut any = [0u8; 1];
        let _ = random(&mut any);
        let found = round(&server);
        let now = uptime_ms();
        last = Some(now);
        let (wait, why) = match found {
            Ok(f) => {
                Line::new().s(LINE_SET).u(generation).s(" ").u(f.start_ms).s(" ").u(f.error_ms).s(" ").s(&server).say();
                let off = start.replace(f.start_ms).map(|was| was.abs_diff(f.start_ms));
                (pace.found(off, any[0]), "")
            }
            Err(w) => (pace.failed(if let Why::Said(b) = &w { Some(*b) } else { None }, any[0]), w.text()),
        };
        due = now + wait;
        Line::new().s(LINE_WAIT).u(generation).s(" ").u(wait).s(if why.is_empty() { "" } else { " " }).s(why).say();
    }
}
