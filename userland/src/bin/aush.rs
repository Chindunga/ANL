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

use alloc::{format, string::String, vec, vec::Vec};
use aurora_userland::*;
use calls::{def, resolve, CallDef, Group, CALLS};

heap!(256 * 1024);
entry!(main);

const ACCENT: char = '\u{1}';
const DIM: char = '\u{2}';
const ERR: char = '\u{3}';
const HEAD: char = '\u{5}';
const HELLO: u8 = 0xFF;

struct Shell { cwd: String, user: String, home: String, admin: bool, reply: Vec<u8>, out: String }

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
        let n = call(&req, &mut self.reply);
        let body = String::from_utf8_lossy(&self.reply[..n]).into_owned();
        let (head, lines) = body.split_once('\0').unwrap_or((body.as_str(), ""));
        let mut h = head.split('\n');
        if let (Some(c), Some(u), Some(hm), Some(a)) = (h.next(), h.next(), h.next(), h.next()) {
            self.cwd = String::from(c); self.user = String::from(u); self.home = String::from(hm); self.admin = a == "1";
        }
        if !lines.is_empty() { self.out.push_str(lines); if !lines.ends_with('\n') { self.out.push('\n'); } }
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

    fn run(&mut self, text: &str) {
        let argv = tokenize(text);
        let Some(word) = argv.first() else { return };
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
            _ => self.kernel(id, &args),
        }
    }
}

fn main() -> i32 {
    heap_init();
    let mut sh = Shell { cwd: String::from("/"), user: String::new(), home: String::from("/"), admin: false, reply: vec![0u8; 64 * 1024], out: String::new() };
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
