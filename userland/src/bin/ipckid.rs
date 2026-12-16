//! Child for `ipctest`: gets its parent's channel end as handle 0 and the stage to end in as the first message.
//! Each stage leaves something half done when the process ends, so the parent can check what it then sees.
#![no_std]
#![no_main]
use aurora_userland::*;
use aurora_userland::sysabi::*;
entry!(main);
fn main() -> i32 {
    let mut buf = [0u8; 128];
    let mut hs = [0u32; 4];
    if chan_wait(&[0], 10_000) != Ok(0) { return 10; }
    let Ok((n, _)) = chan_read(0, &mut buf, &mut hs) else { return 11 };
    let text = core::str::from_utf8(&buf[..n]).unwrap_or("");
    let (stage, rest) = text.split_once(' ').unwrap_or((text, ""));
    match stage {
        // Messages queued for the parent, unread when this process ends.
        "queue" => { for m in [&b"m1"[..], b"m2", b"m3"] { if chan_write(0, m, &[]).is_err() { return 12; } } 0 }
        // A handle on its way here, never read: ends with it queued.
        "hold" => { let _ = chan_wait(&[0], 10_000); 0 }
        // Blocked in a wait when the parent ends this process.
        "wait" => { let _ = chan_write(0, b"waiting", &[]); let _ = chan_wait(&[0], 60_000); 13 }
        // A signal for the parent while it waits.
        "signal" => { sleep(300); let p = rest.parse::<u32>().unwrap_or(0); if send_signal(p, SIGUSR1).is_err() { return 14; } 0 }
        // A connection to the parent's listener, never accepted, with bytes in it.
        "connect" => match sock_connect(rest) { Ok(c) => { let _ = stream_write(c, b"hi"); 0 } Err(_) => 15 },
        // The write end of a pipe, sent through handle 0: bytes, then the end.
        "pipe" => {
            if chan_wait(&[0], 10_000) != Ok(0) { return 16; }
            let Ok((_, 1)) = chan_read(0, &mut buf, &mut hs) else { return 17 };
            let data = [0x5au8; 1000];
            if stream_write_all(hs[0], &data, 5000).is_err() { return 18; }
            0
        }
        _ => 19,
    }
}
