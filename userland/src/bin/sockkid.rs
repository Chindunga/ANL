//! Child for `socktest`: gets a pipe's write end as handle 0 and writes a greeting and 20000 patterned bytes
//! through it, then connects to the local socket `socktest.svc`, sends "ping" and checks the answer.
#![no_std]
#![no_main]
use aurora_userland::*;
use aurora_userland::sysabi::*;
entry!(main);
fn main() -> i32 {
    if stream_write_all(0, b"hello through a pipe", 10_000).is_err() { return 10; }
    let mut chunk = [0u8; 1000];
    for k in 0..20 {
        for (i, x) in chunk.iter_mut().enumerate() { *x = ((k * 1000 + i) % 251) as u8; }
        if stream_write_all(0, &chunk, 10_000).is_err() { return 11; }
    }
    let Ok(c) = sock_connect("socktest.svc") else { return 12 };
    if stream_write_all(c, b"ping", 10_000).is_err() { return 13; }
    let mut buf = [0u8; 16];
    let mut n = 0;
    while n < 4 {
        match stream_read(c, &mut buf[n..]) {
            Ok(k) => n += k,
            Err(Errno::Again) => { if chan_wait(&[c], 10_000).is_err() { return 14; } }
            Err(_) => return 15,
        }
    }
    if &buf[..4] != b"pong" { return 16; }
    // The server closes its end: the connection reads Pipe.
    loop {
        match stream_read(c, &mut buf) {
            Err(Errno::Pipe) => break,
            Err(Errno::Again) => { if chan_wait(&[c], 10_000).is_err() { return 17; } }
            _ => return 18,
        }
    }
    0
}
