//! Files through the kernel's file service, for services the kernel lets use a file of their own (logd's
//! services log, devd's display choices, configd's settings, initd's times of missed jobs), and for agentd's files,
//! which are its person's: open, read whole, write whole or append, read a folder of unit files. Included by those
//! services (`#[path]`), as the runtime library has no allocator.
#![allow(dead_code)] // Not every service uses all of it.
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use aurora_userland::*;

/// A file-service call (see initd): the answer's status line after `ok`, and the data after it.
pub fn file_call(id: u8, args: &[&[u8]], reply: &mut [u8]) -> Result<(String, Vec<u8>), String> {
    let mut req = alloc::vec![id];
    req.extend_from_slice(b"/");
    for a in args { req.push(0); req.extend_from_slice(a); }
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

/// Writes `data` to `path`: replacing it (`w`) or at its end (`a`).
pub fn store(path: &str, mode: &str, data: &[u8], reply: &mut [u8]) -> Result<(), String> {
    let (line, _) = file_call(sysabi::CALL_OPEN, &[path.as_bytes(), mode.as_bytes()], reply)?;
    let id = String::from(line.split(' ').next().unwrap_or(""));
    // Pieces the call service takes in one request (`CALL_REQUEST_MAX`), as aush writes.
    let mut sent = 0;
    for part in data.chunks(sysabi::NET_CHUNK_MAX) {
        let mut req = Vec::with_capacity(id.len() + 1 + part.len());
        req.extend_from_slice(id.as_bytes()); req.push(0); req.extend_from_slice(part);
        // The bytes are the rest of the request after the file's zero byte.
        sent += part.len();
        // The answer is how long the file is now: every byte must have arrived.
        let took = file_call(sysabi::CALL_FWRITE, &[&req], reply).and_then(|(total, _)| if total.parse() == Ok(sent) { Ok(()) } else { Err(String::from("the file service did not take all of it")) });
        if let Err(e) = took { let _ = file_call(sysabi::CALL_CLOSE, &[id.as_bytes(), b"drop"], reply); return Err(e); }
    }
    file_call(sysabi::CALL_CLOSE, &[id.as_bytes()], reply).map(|_| ())
}

/// The whole of `path`.
pub fn load(path: &str, reply: &mut [u8]) -> Result<Vec<u8>, String> { load_most(path, usize::MAX, reply) }

/// The same, refused if it is longer than `most`.
pub fn load_most(path: &str, most: usize, reply: &mut [u8]) -> Result<Vec<u8>, String> {
    let (line, _) = file_call(sysabi::CALL_OPEN, &[path.as_bytes(), b"r"], reply)?;
    let mut w = line.split(' ');
    let id = String::from(w.next().unwrap_or(""));
    let size: usize = w.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    let mut text = Vec::new();
    let mut end = if size > most { Err(String::from("too long")) } else { Ok(()) };
    while end.is_ok() && text.len() < size {
        let (o, l) = (format!("{}", text.len()), format!("{}", (size - text.len()).min(sysabi::FILE_CHUNK_MAX)));
        match file_call(sysabi::CALL_FREAD, &[id.as_bytes(), o.as_bytes(), l.as_bytes()], reply) {
            Ok((_, b)) if !b.is_empty() => text.extend_from_slice(&b),
            Ok(_) => end = Err(String::from("file ended early")),
            Err(e) => end = Err(e),
        }
    }
    let _ = file_call(sysabi::CALL_CLOSE, &[id.as_bytes()], reply);
    end.map(|_| text)
}

/// Longest unit file read.
const UNIT_BYTES_MAX: usize = 16 * 1024;

/// The `.toml` files of `dir`, the first `most` by name, as (file name, text); what is left out goes to `log`. A
/// missing folder is no units.
pub fn units(dir: &str, most: usize, log: &mut dyn FnMut(String)) -> Result<Vec<(String, String)>, String> {
    let mut reply = alloc::vec![0u8; 512 + sysabi::FILE_CHUNK_MAX];
    let mut names: Vec<String> = match file_call(sysabi::CALL_LIST, &[dir.as_bytes()], &mut reply) {
        // Records: kind, sphere, owner, size, name, separated by tabs.
        Ok((_, rows)) => String::from_utf8_lossy(&rows).lines()
            .filter_map(|r| { let f: Vec<&str> = r.split('\t').collect(); (f.len() >= 5 && f[0] == "f").then(|| String::from(f[4])) })
            .filter(|n| n.ends_with(".toml")).collect(),
        Err(e) if e.contains("no such") || e.contains("not found") => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    names.sort();
    if names.len() > most { log(format!("only the first {} unit files in {} are read", most, dir)); names.truncate(most); }
    let mut out = Vec::new();
    for name in names {
        let path = format!("{}/{}", dir, name);
        match load_most(&path, UNIT_BYTES_MAX, &mut reply).and_then(|t| String::from_utf8(t).map_err(|_| String::from("not UTF-8 text"))) {
            Ok(t) => out.push((name, t)),
            Err(e) => log(format!("{}: skipped: {}", path, e)),
        }
    }
    Ok(out)
}
