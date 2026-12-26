//! aush - the Aura Shell, running as an ordinary ring-3 process.
//!
//! The shell itself (line reading, tokenizing, resolving call names against the
//! Aura Call List, help, suggestions, `here`/`say`) runs in user mode in its own
//! address space. Calls that touch the file system, accounts, devices or windows
//! are sent to the kernel's system service with the `call` system call, which
//! runs them with this process's credentials and returns the output lines.
//!
//! Request: `[call id][cwd]\0[arg]\0[arg]...`
//! Reply:   `cwd\nuser\nhome\nadmin\0line\nline...`
#![no_std]
#![no_main]
extern crate alloc;

#[path = "../../../aush/src/calls.rs"]
#[allow(dead_code)]
mod calls;
#[path = "../../../aush/src/view.rs"]
#[allow(dead_code)]
mod view;

use alloc::{format, string::String, vec, vec::Vec};
use aurora_userland::*;
use calls::{def, resolve, CallDef, Group, CALLS};

// Grows as needed: archives are worked on here, in chunks, so the heap stays small for ordinary use.
#[global_allocator]
static ALLOC: GrowHeap = GrowHeap::new(256 << 10, 16 << 20);
fn heap_init() {}
entry!(main);

const ACCENT: char = '\u{1}';
const DIM: char = '\u{2}';
const ERR: char = '\u{3}';
const HEAD: char = '\u{5}';
const HELLO: u8 = 0xFF;
const OK: char = '\u{4}';
/// Bytes per byte-stream write request (a request holds at most 8 KiB with its header).
const WRITE_CHUNK: usize = sysabi::NET_CHUNK_MAX;

struct Shell { ballast: Option<(*mut u8, usize)>, cwd: String, user: String, home: String, admin: bool, reply: Vec<u8>, out: String,
    /// The file being written, and how long it is so far.
    writing: (String, u64) }

fn tokenize(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let (mut quoted, mut any) = (false, false);
    for ch in line.chars() {
        match ch {
            '"' => { quoted = !quoted; any = true; }
            c if c.is_whitespace() && !quoted => { if any { out.push(core::mem::take(&mut cur)); any = false; } }
            c => { cur.push(c); any = true; }
        }
    }
    if any { out.push(cur); }
    out
}

impl Shell {
    fn line(&mut self, s: impl AsRef<str>) { self.out.push_str(s.as_ref()); self.out.push('\n'); }
    fn flush(&mut self) { if !self.out.is_empty() { say_all(self.out.as_bytes()); self.out.clear(); } }

    fn pretty(&self, p: &str) -> String {
        if p == self.home { return String::from("~"); }
        match p.strip_prefix(self.home.as_str()).and_then(|r| r.strip_prefix('/')) { Some(r) => format!("~/{}", r), None => String::from(p) }
    }

    /// Sends one call to the kernel and prints what comes back.
    fn kernel(&mut self, id: u8, args: &[&str]) {
        let mut req = Vec::with_capacity(64);
        req.push(id);
        req.extend_from_slice(self.cwd.as_bytes());
        for a in args { req.push(0); req.extend_from_slice(a.as_bytes()); }
        let n = match call_result(&req, &mut self.reply) {
            Ok(n) => n,
            Err(e) => { self.out.push_str("aush: the call failed: "); self.out.push_str(e.text()); self.out.push('\n'); return; }
        };
        let body = String::from_utf8_lossy(&self.reply[..n]).into_owned();
        let (head, lines) = body.split_once('\0').unwrap_or((body.as_str(), ""));
        let mut h = head.split('\n');
        if let (Some(c), Some(u), Some(hm), Some(a)) = (h.next(), h.next(), h.next(), h.next()) {
            self.cwd = String::from(c); self.user = String::from(u); self.home = String::from(hm); self.admin = a == "1";
        }
        if !lines.is_empty() { self.out.push_str(lines); if !lines.ends_with('\n') { self.out.push('\n'); } }
        // There is room for this much of an answer, and the rest of it is lost.
        if n == self.reply.len() { self.line(format!("{}... and more: the answer is longer than can be shown", DIM)); }
    }

    /// `read <file>`: shown as it comes, so it may be of any length; what is longer than a person can look at is cut off.
    fn read(&mut self, a: &[&str]) {
        let Some(f) = a.first() else { self.line(format!("{}read: usage: read <file>", ERR)); return };
        let p = self.abs(f);
        let (id, size) = match self.fopen(&p, "r") { Ok(x) => x, Err(e) => { self.line(format!("{}read: {}", ERR, e)); return; } };
        let (mut shown, mut off) = (view::Shown::new(view::SHOW_BYTES, view::SHOW_LINES), 0);
        while off < size {
            match self.fread(&id, off, (size - off).min(sysabi::FILE_CHUNK_MAX)) {
                Ok(d) if !d.is_empty() => { off += d.len(); if !shown.add(&d, &mut self.out) { break; } }
                Ok(_) => { self.line(format!("{}read: file ended early", ERR)); break; }
                Err(e) => { self.line(format!("{}read: {}", ERR, e)); break; }
            }
            self.flush();
        }
        let _ = self.fclose(&id);
        shown.end(size as u64, &mut self.out);
    }


    /// Sends one byte-stream file request; Ok is the answer line and the bytes after it.
    fn file(&mut self, id: u8, args: &[&[u8]]) -> Result<(String, Vec<u8>), String> {
        let mut req = Vec::with_capacity(64);
        req.push(id);
        req.extend_from_slice(self.cwd.as_bytes());
        for a in args { req.push(0); req.extend_from_slice(a); }
        let n = call(&req, &mut self.reply).min(self.reply.len());
        let body = &self.reply[..n];
        let z = body.iter().position(|&b| b == 0).ok_or_else(|| String::from("no answer from the file service"))?;
        let rest = &body[z + 1..];
        let nl = rest.iter().position(|&b| b == b'\n').unwrap_or(rest.len());
        let line = String::from_utf8_lossy(&rest[..nl]).into_owned();
        if let Some(ok) = line.strip_prefix("ok") { return Ok((String::from(ok.trim()), rest[(nl + 1).min(rest.len())..].to_vec())); }
        // An error line: the errno number, then why.
        let why = line.trim_start_matches(ERR).trim_start_matches(|c: char| c.is_ascii_digit()).trim();
        Err(String::from(why))
    }
    fn fopen(&mut self, path: &str, mode: &str) -> Result<(String, usize), String> {
        let (line, _) = self.file(sysabi::CALL_OPEN, &[path.as_bytes(), mode.as_bytes()])?;
        let mut it = line.split(' ');
        let id = String::from(it.next().unwrap_or(""));
        Ok((id, it.next().and_then(|n| n.parse().ok()).unwrap_or(0)))
    }
    fn fread(&mut self, f: &str, off: usize, len: usize) -> Result<Vec<u8>, String> {
        let (o, l) = (format!("{}", off), format!("{}", len));
        self.file(sysabi::CALL_FREAD, &[f.as_bytes(), o.as_bytes(), l.as_bytes()]).map(|x| x.1)
    }
    fn fwrite(&mut self, f: &str, mut data: &[u8]) -> Result<(), String> {
        while !data.is_empty() {
            let n = data.len().min(WRITE_CHUNK);
            let (total, _) = self.file(sysabi::CALL_FWRITE, &[f.as_bytes(), &data[..n]])?;
            // The answer is how long the file is now: every byte must have arrived.
            let now = total.parse::<u64>().unwrap_or(0);
            let was = if self.writing.0 == f { self.writing.1 } else { 0 };
            if now != was + n as u64 { return Err(String::from("the file service did not take all of it")); }
            self.writing = (String::from(f), now);
            data = &data[n..];
        }
        Ok(())
    }
    fn fclose(&mut self, f: &str) -> Result<(), String> { self.file(sysabi::CALL_CLOSE, &[f.as_bytes()]).map(|_| ()) }
    /// Reads a whole open file in chunks, handing each to `each`.
    fn fstream(&mut self, f: &str, from: usize, to: usize, mut each: impl FnMut(&[u8]) -> Result<(), String>) -> Result<(), String> {
        let mut off = from;
        while off < to {
            let chunk = self.fread(f, off, (to - off).min(sysabi::FILE_CHUNK_MAX))?;
            if chunk.is_empty() { return Err(String::from("file ended early")); }
            off += chunk.len();
            each(&chunk)?;
        }
        Ok(())
    }
    fn abs(&self, p: &str) -> String {
        let p = if let Some(r) = p.strip_prefix('~') { format!("{}{}", self.home, r) } else { String::from(p) };
        let joined = if p.starts_with('/') { p } else { format!("{}/{}", self.cwd, p) };
        let mut parts: Vec<&str> = Vec::new();
        for c in joined.split('/') { match c { "" | "." => {} ".." => { parts.pop(); } c => parts.push(c) } }
        format!("/{}", parts.join("/"))
    }

    /// `sum <file>...`: SHA-256 of each file, worked out here from the bytes the file service hands over.
    #[inline(never)]
    fn sum(&mut self, a: &[&str]) {
        use sha2::{Digest, Sha256};
        if a.is_empty() { self.line(format!("{}sum: usage: sum <file>...", ERR)); return; }
        for f in a {
            let p = self.abs(f);
            let r = (|| -> Result<String, String> {
                let (id, size) = self.fopen(&p, "r")?;
                let mut h = Sha256::new();
                let res = self.fstream(&id, 0, size, |c| { h.update(c); Ok(()) });
                let _ = self.fclose(&id);
                res?;
                Ok(h.finalize().iter().map(|b| format!("{:02x}", b)).collect())
            })();
            match r { Ok(d) => self.line(format!("{}  {}", d, f)), Err(e) => self.line(format!("{}sum: {}: {}", ERR, f, e)) }
        }
    }

    /// `pack <file>`: gzip (RFC 1952) with DEFLATE by miniz_oxide, streamed in chunks.
    #[inline(never)]
    fn pack(&mut self, a: &[&str]) {
        use miniz_oxide::deflate::core::{compress, create_comp_flags_from_zip_params, CompressorOxide, TDEFLFlush, TDEFLStatus};
        let Some(f) = a.first() else { self.line(format!("{}pack: usage: pack <file>", ERR)); return };
        let p = self.abs(f);
        let dst = format!("{}.gz", p);
        let base = String::from(p.rsplit('/').next().unwrap_or(""));
        let r = (|| -> Result<(usize, usize, u32), String> {
            let (src, size) = self.fopen(&p, "r")?;
            let out = match self.fopen(&dst, "w") { Ok(o) => o.0, Err(e) => { let _ = self.fclose(&src); return Err(e); } };
            let mut head = vec![0x1f, 0x8b, 8, 0x08];
            head.extend_from_slice(&(unix_time() as u32).to_le_bytes());
            head.extend_from_slice(&[0, 3]);
            head.extend(base.bytes().filter(|&b| b != 0));
            head.push(0);
            let mut written = head.len();
            let mut pending = head;
            let mut c = alloc::boxed::Box::new(CompressorOxide::new(create_comp_flags_from_zip_params(6, -15, 0)));
            let mut crc = crc32fast::Hasher::new();
            let mut buf = vec![0u8; 64 * 1024];
            let mut off = 0;
            let res = loop {
                let chunk = if off < size { match self.fread(&src, off, (size - off).min(sysabi::FILE_CHUNK_MAX)) { Ok(c) if !c.is_empty() => c, Ok(_) => break Err(String::from("file ended early")), Err(e) => break Err(e) } } else { Vec::new() };
                off += chunk.len();
                crc.update(&chunk);
                let last = off >= size;
                let mut input = &chunk[..];
                let mut done = false;
                loop {
                    let (st, used, made) = compress(&mut c, input, &mut buf, if last { TDEFLFlush::Finish } else { TDEFLFlush::None });
                    input = &input[used..];
                    pending.extend_from_slice(&buf[..made]);
                    if st == TDEFLStatus::Done { done = true; break; }
                    if (st as i32) < 0 { break; }
                    if input.is_empty() && made < buf.len() { break; }
                }
                if pending.len() >= WRITE_CHUNK * 4 || done {
                    written += pending.len();
                    if let Err(e) = self.fwrite(&out, &pending) { break Err(e); }
                    pending.clear();
                }
                if done { break Ok(()); }
                if last && !done { break Err(String::from("the compressor did not finish")); }
            };
            let _ = self.fclose(&src);
            if let Err(e) = res { let _ = self.file(sysabi::CALL_CLOSE, &[out.as_bytes(), b"drop"]); return Err(e); }
            let crc = crc.finalize();
            let mut tail = crc.to_le_bytes().to_vec();
            tail.extend_from_slice(&(size as u32).to_le_bytes());
            written += tail.len();
            self.fwrite(&out, &tail)?;
            self.fclose(&out)?;
            Ok((size, written, crc))
        })();
        match r {
            Ok((n, gz, crc)) => {
                let pct = if n == 0 { 100 } else { gz * 100 / n };
                self.line(format!("{}{} -> {}  {} -> {} ({}%), DEFLATE by miniz_oxide in ring 3, CRC-32 {:08x}", OK, base, dst.rsplit('/').next().unwrap_or(""), human(n as u64), human(gz as u64), pct, crc));
            }
            Err(e) => self.line(format!("{}pack: {}", ERR, e)),
        }
    }

    /// `unpack <file.gz> [to]`: one gzip member, CRC-32 and length checked, streamed in chunks. A crafted
    /// archive can at worst end this process; the kernel only moves bytes.
    #[inline(never)]
    fn unpack(&mut self, a: &[&str]) {
        use miniz_oxide::inflate::stream::{inflate, InflateState};
        use miniz_oxide::{DataFormat, MZFlush, MZStatus};
        let Some(f) = a.first() else { self.line(format!("{}unpack: usage: unpack <file.gz> [to]", ERR)); return };
        let p = self.abs(f);
        let dst = match a.get(1) { Some(t) => self.abs(t), None => match p.strip_suffix(".gz") { Some(s) => String::from(s), None => format!("{}.out", p) } };
        let r = (|| -> Result<(usize, Option<String>), String> {
            let (src, size) = self.fopen(&p, "r")?;
            let res = (|| -> Result<(usize, Option<String>), String> {
                let head = self.fread(&src, 0, size.min(sysabi::FILE_CHUNK_MAX))?;
                let g = |i: usize| head.get(i).copied().ok_or_else(|| String::from("truncated"));
                if size < 18 || g(0)? != 0x1f || g(1)? != 0x8b { return Err(String::from("not a gzip file")); }
                if g(2)? != 8 { return Err(String::from("unsupported compression method")); }
                let flg = g(3)?;
                let mut i = 10;
                if flg & 0x04 != 0 { i += 2 + (g(i)? as usize | (g(i + 1)? as usize) << 8); }
                let mut name = None;
                if flg & 0x08 != 0 {
                    let end = head.get(i..).and_then(|h| h.iter().position(|&b| b == 0)).ok_or_else(|| String::from("truncated"))?;
                    name = Some(String::from_utf8_lossy(&head[i..i + end]).into_owned());
                    i += end + 1;
                }
                if flg & 0x10 != 0 { let end = head.get(i..).and_then(|h| h.iter().position(|&b| b == 0)).ok_or_else(|| String::from("truncated"))?; i += end + 1; }
                if flg & 0x02 != 0 { i += 2; }
                if i + 8 > size { return Err(String::from("truncated")); }
                let t = self.fread(&src, size - 8, 8)?;
                if t.len() != 8 { return Err(String::from("truncated")); }
                let crc_want = u32::from_le_bytes([t[0], t[1], t[2], t[3]]);
                let len_want = u32::from_le_bytes([t[4], t[5], t[6], t[7]]) as usize;
                if len_want > sysabi::FILE_BYTES_MAX { return Err(String::from("unpacked size exceeds the 32 MiB limit")); }
                let (out, _) = self.fopen(&dst, "w")?;
                let mut st = InflateState::new_boxed(DataFormat::Raw);
                let mut crc = crc32fast::Hasher::new();
                let mut total = 0usize;
                let mut buf = vec![0u8; 64 * 1024];
                let mut off = i;
                let mut finished = false;
                let body_end = size - 8;
                let res = (|| -> Result<(), String> {
                    while !finished {
                        let chunk = if off < body_end { self.fread(&src, off, (body_end - off).min(sysabi::FILE_CHUNK_MAX))? } else { Vec::new() };
                        if chunk.is_empty() && off < body_end { return Err(String::from("file ended early")); }
                        off += chunk.len();
                        let mut input = &chunk[..];
                        loop {
                            let r = inflate(&mut st, input, &mut buf, if off >= body_end { MZFlush::Finish } else { MZFlush::None });
                            input = &input[r.bytes_consumed..];
                            total += r.bytes_written;
                            if total > len_want || total > sysabi::FILE_BYTES_MAX { return Err(String::from("archive holds more than it says")); }
                            crc.update(&buf[..r.bytes_written]);
                            self.fwrite(&out, &buf[..r.bytes_written])?;
                            match r.status {
                                Ok(MZStatus::StreamEnd) => { finished = true; break; }
                                Ok(_) => {}
                                Err(miniz_oxide::MZError::Buf) if input.is_empty() && off < body_end => break,
                                Err(_) => return Err(String::from("corrupt DEFLATE data")),
                            }
                            if input.is_empty() && r.bytes_written < buf.len() && off < body_end { break; }
                            if input.is_empty() && r.bytes_written == 0 && off >= body_end { return Err(String::from("corrupt DEFLATE data")); }
                        }
                    }
                    if total != len_want || crc.clone().finalize() != crc_want { return Err(String::from("checksum mismatch (CRC-32)")); }
                    Ok(())
                })();
                // A failed unpack stores nothing: the file is closed only when it is whole.
                match res { Ok(()) => self.fclose(&out)?, Err(e) => { let _ = self.file(sysabi::CALL_CLOSE, &[out.as_bytes(), b"drop"]); return Err(e); } }
                Ok((total, name))
            })();
            let _ = self.fclose(&src);
            res
        })();
        match r {
            Ok((n, stored)) => self.line(format!("{}{} -> {}  {} (CRC-32 ok{}), inflated in ring 3", OK, f, dst, human(n as u64), stored.map(|n| format!(", stored name {}", n)).unwrap_or_default())),
            Err(e) => self.line(format!("{}unpack: {}", ERR, e)),
        }
    }

    /// A folder's entries from the file service (`CALL_LIST`).
    fn list(&mut self, path: &str) -> Result<Vec<view::Entry>, String> {
        self.file(sysabi::CALL_LIST, &[path.as_bytes()]).map(|(_, b)| view::decode_entries(&b))
    }

    /// `look [folder]`: laid out here from the listing data.
    fn look(&mut self, a: &[&str]) {
        let p = self.abs(a.first().copied().unwrap_or("."));
        match self.list(&p) {
            Ok(items) => for l in view::look(&items) { self.line(l); },
            Err(e) => self.line(format!("{}look: {}", ERR, e)),
        }
    }

    /// `info <path>`: laid out here from `CALL_STAT`.
    fn info(&mut self, a: &[&str]) {
        let Some(f) = a.first() else { self.line(format!("{}info: usage: info <path>", ERR)); return };
        let p = self.abs(f);
        match self.file(sysabi::CALL_STAT, &[p.as_bytes()]) {
            Ok((_, b)) => { let shown = self.pretty(&p); for l in view::info(&shown, &view::decode_facts(&b)) { self.line(l); } }
            Err(e) => self.line(format!("{}info: {}", ERR, e)),
        }
    }

    /// `tree [folder]`: walks the folders here, one listing each, depth first, up to `view::TREE_ROWS` rows.
    fn tree(&mut self, a: &[&str]) {
        let p = self.abs(a.first().copied().unwrap_or("."));
        let top = match self.list(&p) { Ok(t) => t, Err(e) => { self.line(format!("{}tree: {}", ERR, e)); return; } };
        let mut rows: Vec<(usize, String, bool)> = Vec::new();
        // A stack of (depth, folder path, entries still to show), so deep trees need no recursion.
        let mut stack: Vec<(usize, String, alloc::vec::IntoIter<view::Entry>)> = vec![(0, p.clone(), top.into_iter())];
        while let Some((d, dir, it)) = stack.last_mut() {
            if rows.len() >= view::TREE_ROWS { break; }
            let Some(e) = it.next() else { stack.pop(); continue };
            let (d, isdir) = (*d, e.kind == 'd');
            let child = if dir.as_str() == "/" { format!("/{}", e.name) } else { format!("{}/{}", dir, e.name) };
            rows.push((d, e.name, isdir));
            // A folder that cannot be listed shows as a leaf, as the kernel's walk did.
            if isdir && d < 32 { if let Ok(sub) = self.list(&child) { stack.push((d + 1, child, sub.into_iter())); } }
        }
        let shown = self.pretty(&p);
        for l in view::tree(&shown, &rows) { self.line(l); }
    }

    fn help(&mut self, a: &[&str]) {
        if let Some(w) = a.first() {
            match resolve(w).and_then(def) {
                Some(d) => {
                    self.line(format!("{}{:#04x}  {} {}", HEAD, d.id, d.name, d.args));
                    self.line(format!("      {}", d.about));
                    if !d.alias.is_empty() { self.line(format!("{}      also answers to `{}`", DIM, d.alias)); }
                }
                None => self.line(format!("{}calls: no such call", ERR)),
            }
            return;
        }
        self.line(format!("{}Aura Call List  -  {} calls", HEAD, CALLS.len()));
        for g in Group::ALL {
            self.line(format!("{}{}", DIM, g.title()));
            let mut v: Vec<&CallDef> = CALLS.iter().filter(|d| Group::of(d.id) == g).collect();
            v.sort_by_key(|d| d.id);
            for d in v {
                let alias = if d.alias.is_empty() { "-" } else { d.alias };
                self.line(format!("  {:#04x}  {:<8}{:<9}{}", d.id, d.name, alias, d.about));
            }
        }
    }

    /// Diagnostic for the reclaim tests: `memprobe <MiB>` makes this shell hold that much incompressible
    /// memory; `memprobe check` reports how much of it the system took while the shell waited at the
    /// prompt (blocked in a console read) and verifies every sampled word came back unchanged.
    fn memprobe(&mut self, args: &[&str]) {
        fn word(seed: u64, pg: usize, w: usize) -> u64 { let mut x = seed ^ ((pg as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15)) ^ (w as u64).wrapping_mul(0xC2B2_AE3D_27D4_EB4F); x ^= x >> 29; x = x.wrapping_mul(0xBF58_476D_1CE4_E5B9); x ^ (x >> 32) }
        let seed = pid() as u64;
        match args.first().copied() {
            Some("check") => {
                let Some((p, n)) = self.ballast else { self.line("memprobe: nothing held"); return };
                let swapped = mem_stat(sysabi::STAT_SWAPPED);
                let mut bad = 0u64;
                for pg in 0..n { for w in (0..512usize).step_by(41) { if unsafe { (p.add(pg * 4096 + w * 8) as *const u64).read_unaligned() } != word(seed, pg, w) { bad += 1; } } }
                self.line(format!("memprobe: {} of {} pages were taken while the shell waited in a console read, {} mismatches {}", swapped, n, bad, if swapped > 0 && bad == 0 { "ok" } else { "BAD" }));
            }
            Some(m) => {
                let Ok(mib) = m.parse::<usize>() else { self.line("memprobe: <MiB> or check"); return };
                if self.ballast.is_some() || mib == 0 || mib > 16 { self.line("memprobe: already holding memory, or size not 1 to 16 MiB"); return; }
                let n = mib * 256;
                let Ok(p) = mmap_anon(n * 4096, true, false) else { self.line("memprobe: map failed"); return };
                for pg in 0..n { for w in 0..512usize { unsafe { (p.add(pg * 4096 + w * 8) as *mut u64).write_unaligned(word(seed, pg, w)); } } }
                self.ballast = Some((p, n));
                self.line(format!("memprobe: holding {} pages", n));
            }
            None => self.line("memprobe: <MiB> or check"),
        }
    }

    fn run(&mut self, text: &str) {
        let argv = tokenize(text);
        let Some(word) = argv.first() else { return };
        if word == "memprobe" { let a: Vec<&str> = argv[1..].iter().map(|s| s.as_str()).collect(); self.memprobe(&a); return; }
        let args: Vec<&str> = argv[1..].iter().map(|s| s.as_str()).collect();
        let Some(id) = resolve(word) else {
            self.line(format!("{}{}: unknown call. Type `calls` to list them.", ERR, word));
            let common = |n: &str| n.bytes().zip(word.bytes()).take_while(|(a, b)| a == b).count();
            let best = CALLS.iter().map(|c| common(c.name)).max().unwrap_or(0);
            if best > 0 {
                let near: Vec<&str> = CALLS.iter().filter(|c| common(c.name) == best).map(|c| c.name).take(3).collect();
                self.line(format!("{}  did you mean: {}", DIM, near.join(", ")));
            }
            return;
        };
        match id {
            calls::CALLS_ => self.help(&args),
            calls::HERE => { let p = self.pretty(&self.cwd); let c = self.cwd.clone(); self.line(format!("{}{}", ACCENT, p)); if p != c { self.line(format!("{}  {}", DIM, c)); } }
            calls::SAY => { let t = args.join(" "); self.line(t); }
            calls::READ => self.read(&args),
            calls::SUM => self.sum(&args),
            calls::PACK => self.pack(&args),
            calls::UNPACK => self.unpack(&args),
            calls::LOOK => self.look(&args),
            calls::INFO => self.info(&args),
            calls::TREE => self.tree(&args),
            calls::SYSCALLS => match view::syscalls(args.first().copied()) {
                Some(l) => for x in l { self.line(x); },
                None => self.line(format!("{}syscalls: classes: process, time, memory, ipc, console, service, driver", ERR)),
            },
            _ => self.kernel(id, &args),
        }
    }
}


use view::human;

fn main() -> i32 {
    // Archives (`pack`, `unpack`) need more stack than the 64 KiB every process starts with.
    run_on_stack(1 << 20, shell)
}

extern "C" fn shell() -> ! {
    heap_init();
    let mut sh = Shell { ballast: None, cwd: String::from("/"), user: String::new(), home: String::from("/"), admin: false, reply: vec![0u8; 64 * 1024], out: String::new(), writing: (String::new(), 0) };
    sh.kernel(HELLO, &[]);
    sh.line(format!("{}Aura Shell is running in user mode: pid {}, ring 3, CPU {}, signed in as {}", DIM, pid(), cpu(), sh.user));
    sh.flush();
    let mut buf = [0u8; 1024];
    loop {
        let n = read_line(&mut buf);
        let text = String::from_utf8_lossy(&buf[..n]).into_owned();
        sh.run(&text);
        sh.flush();
    }
}
