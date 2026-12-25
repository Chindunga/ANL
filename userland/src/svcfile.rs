//! Files through the kernel's file service, for services the kernel lets use a file of their own (logd's
//! services log, devd's display choices): open, read whole, write whole or append. Included by those
//! services (`#[path]`), as the runtime library has no allocator.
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
    for part in data.chunks(sysabi::NET_CHUNK_MAX) {
        let mut req = Vec::with_capacity(id.len() + 1 + part.len());
        req.extend_from_slice(id.as_bytes()); req.push(0); req.extend_from_slice(part);
        // The bytes are the rest of the request after the file's zero byte.
        if let Err(e) = file_call(sysabi::CALL_FWRITE, &[&req], reply) { let _ = file_call(sysabi::CALL_CLOSE, &[id.as_bytes(), b"drop"], reply); return Err(e); }
    }
    file_call(sysabi::CALL_CLOSE, &[id.as_bytes()], reply).map(|_| ())
}

/// The whole of `path`.
pub fn load(path: &str, reply: &mut [u8]) -> Result<Vec<u8>, String> {
    let (line, _) = file_call(sysabi::CALL_OPEN, &[path.as_bytes(), b"r"], reply)?;
    let mut w = line.split(' ');
    let id = String::from(w.next().unwrap_or(""));
    let size: usize = w.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    let mut text = Vec::new();
    while text.len() < size {
        let (o, l) = (format!("{}", text.len()), format!("{}", (size - text.len()).min(sysabi::FILE_CHUNK_MAX)));
        match file_call(sysabi::CALL_FREAD, &[id.as_bytes(), o.as_bytes(), l.as_bytes()], reply) {
            Ok((_, b)) if !b.is_empty() => text.extend_from_slice(&b),
            _ => break,
        }
    }
    let _ = file_call(sysabi::CALL_CLOSE, &[id.as_bytes()], reply);
    Ok(text)
}
