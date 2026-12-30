//! Mandatory access control: sensitivity labels on files and folders, clearances on accounts.
//!
//! A label is the admin-only extended attribute `system.label` (`public`, `internal`, `confidential`,
//! `secret`). A file's level is the highest label on it or any folder above it, so new files take their
//! folder's level and moving a file into a labelled folder raises it. An account's clearance is kept in
//! `/etc/aura/clearance`; the admin's is `secret`. Owners and sharing cannot lift these rules:
//! - nobody reads, lists, changes or searches what lies above their clearance;
//! - a copy, move or archive cannot put contents at a lower level than they came from.

use crate::*;

pub const LABEL: &str = aurafs::LABEL;
pub const CLEARANCE: &str = "/etc/aura/clearance";
pub const LEVELS: [&str; 4] = ["public", "internal", "confidential", "secret"];
pub const TOP: u8 = 3;

/// The level of a path on an AuraFS volume read directly (the kernel's HTTP server, which serves
/// `/public` to anonymous visitors without a session).
pub fn label_on<D: BlockDevice>(fs: &mut AuraFs<D>, path: &str) -> u8 {
    let mut best = 0u8;
    let mut p = String::new();
    let mut check = |p: &str, fs: &mut AuraFs<D>| {
        if let Ok(v) = fs.xattr_get(&Cred::KERNEL, p, LABEL) { if let Some(l) = core::str::from_utf8(&v).ok().and_then(level) { best = best.max(l); } }
    };
    check("/", fs);
    for part in path.split('/').filter(|x| !x.is_empty()) {
        p.push('/');
        p.push_str(part);
        check(&p, fs);
    }
    best
}

fn own_label(i: &vfs::backup::Item) -> u8 {
    i.attrs.xattrs.iter().find(|(k, _)| k == LABEL).and_then(|(_, v)| level(core::str::from_utf8(v).ok()?)).unwrap_or(0)
}
pub fn level(s: &str) -> Option<u8> { LEVELS.iter().position(|l| *l == s).map(|i| i as u8) }
pub fn name(l: u8) -> &'static str { LEVELS.get(l as usize).copied().unwrap_or("secret") }

impl<D: BlockDevice, H: Host> Session<D, H> {
    /// Reads the clearances at boot.
    pub fn mac_load(&mut self) {
        self.clearances.clear();
        let Ok(b) = self.fs.root.read_file(&Cred::KERNEL, CLEARANCE) else { return };
        for l in String::from_utf8_lossy(&b).lines() {
            if let Some((u, v)) = l.split_once(' ') {
                if let (Ok(u), Some(v)) = (u.parse::<u32>(), level(v.trim())) { self.clearances.insert(u, v); }
            }
        }
    }

    fn mac_save(&mut self) -> Result<(), FsError> {
        let t: String = self.clearances.iter().map(|(u, l)| format!("{} {}\n", u, name(*l))).collect();
        if self.fs.root.stat(&Cred::KERNEL, CLEARANCE).is_ok() { self.fs.root.write_file(&Cred::KERNEL, CLEARANCE, t.as_bytes(), false) }
        else { self.fs.root.provision_file(CLEARANCE, aurafs::SYSTEM_UID, Sphere::Private, NodeKind::File, t.as_bytes()) }
    }

    /// The clearance of account `uid`: the admin and the kernel see everything; others default to public.
    pub fn clearance(&self, c: &Cred) -> u8 {
        if c.admin || c.uid == Cred::KERNEL.uid { return TOP; }
        self.clearances.get(&c.uid).copied().unwrap_or(0)
    }

    /// The level of an absolute path: the highest label on it or above it.
    pub fn label_of(&mut self, path: &str) -> u8 {
        let mut best = 0u8;
        let mut p = String::new();
        let mut check = |p: &str, fs: &mut vfs::Vfs<D>| {
            if let Ok(v) = fs.xattr_get(&Cred::KERNEL, p, LABEL) { if let Some(l) = core::str::from_utf8(&v).ok().and_then(level) { best = best.max(l); } }
        };
        check("/", &mut self.fs);
        for part in path.split('/').filter(|x| !x.is_empty()) {
            p.push('/');
            p.push_str(part);
            check(&p, &mut self.fs);
        }
        best
    }

    /// Whether `c` may read (or with `write`, change) `path`. What it is allowed may come on the screen (`pictures`).
    pub fn mac_allows(&mut self, c: &Cred, path: &str, _write: bool) -> bool {
        let l = self.label_of(path);
        let ok = l <= self.clearance(c);
        if ok { self.shown = self.shown.max(l); }
        ok
    }

    /// The same for something the desktop shows a person: a refusal is noted.
    pub(crate) fn cleared(&mut self, c: &Cred, path: &str) -> Result<(), String> {
        if self.mac_allows(c, path, false) { return Ok(()); }
        self.audit_denial(None, &format!("read refused: {} is above this account's clearance", path));
        Err(String::from("above your clearance"))
    }

    /// The check made before every call: None to go on, or why it is refused.
    pub(crate) fn mac_check(&mut self, c: &Cred, id: u8, a: &[&str]) -> Option<String> {
        use apppkg::{Need, Perms};
        let clear = self.clearance(c);
        let files = matches!(apppkg::need(id), Need::Perm(p) if p == Perms::FILES_READ || p == Perms::FILES_WRITE || p == Perms::FILES_SHARE);
        // `tag` reads and changes attributes, which the permission table does not count as file calls.
        if !files && id != crate::calls::TAG && id != crate::calls::ALLOW && id != crate::calls::SHRED && id != crate::calls::INFO { return None; }
        let n = apppkg::file_args(id).max(if matches!(id, crate::calls::TAG | crate::calls::ALLOW | crate::calls::SHRED | crate::calls::INFO) { 1 } else { 0 });
        let mut paths: Vec<String> = (0..n).map(|k| self.abs(a.get(k).copied().unwrap_or("."))).collect();
        // Where the archive goes, and what is unpacked without a place named.
        match (id, a.len()) {
            (crate::calls::PACK, 1..) => { paths.truncate(1); paths.push(format!("{}.gz", paths[0])); }
            (crate::calls::UNPACK, 1) => { paths.truncate(1); paths.push(crate::unpacked(&paths[0])); }
            _ => {}
        }
        let levels: Vec<u8> = paths.iter().map(|p| self.label_of(p)).collect();
        for (p, l) in paths.iter().zip(&levels) {
            if *l > clear { return Some(format!("{} is {}; your clearance is {}", self.pretty(p), name(*l), name(clear))); }
        }
        self.shown = levels.iter().copied().fold(self.shown, u8::max);
        // Contents keep their level: a copy, move, archive or unpacked archive may not land lower than its source.
        if matches!(id, crate::calls::DUP | crate::calls::MOVE | crate::calls::PACK | crate::calls::UNPACK) && levels.len() == 2 { return self.lower(&paths[0], &paths[1]); }
        None
    }
    /// What `from` holds may not go to `to`, which has a lower level: why.
    fn lower(&mut self, from: &str, to: &str) -> Option<String> {
        let (l, t) = (self.label_of(from), self.label_of(to));
        (t < l).then(|| format!("{} is {}; it may not be copied or moved to {}, which is {}", self.pretty(from), name(l), self.pretty(to), name(t)))
    }
    /// Whether `c` may copy one file or folder of many there: why not.
    pub(crate) fn mac_carry(&mut self, c: &Cred, from: &str, to: &str) -> Option<String> {
        let (l, clear) = (self.label_of(from), self.clearance(c));
        if l > clear { return Some(format!("{} is {}; your clearance is {}", self.pretty(from), name(l), name(clear))); }
        self.lower(from, to)
    }
    /// The level of a path in a backup: what it had then, or has now if that is higher.
    pub(crate) fn mac_then(&mut self, snap: &[vfs::backup::Item], path: &str) -> u8 {
        let above = |p: &str| p == "/" || path == p || path.strip_prefix(p).is_some_and(|r| r.starts_with('/'));
        snap.iter().filter(|i| !i.attrs.xattrs.is_empty() && above(&i.path)).map(own_label).max().unwrap_or(0).max(self.label_of(path))
    }
    /// Whether `c` may have a file or folder back from a backup: why not. Everything comes back with the label it had
    /// then, or has now if that is higher; and what had its level from a folder above it gets a label of its own where it
    /// would have a lower one.
    pub(crate) fn mac_restore(&mut self, c: &Cred, snap: &mut [vfs::backup::Item], from: &str, to: &str) -> Option<String> {
        let (then, there, clear) = (self.mac_then(snap, from), self.label_of(to), self.clearance(c));
        if then.max(there) > clear { return Some(format!("{} is {}; your clearance is {}", self.pretty(from), name(then.max(there)), name(clear))); }
        for i in vfs::backup::under(snap, from) {
            let now = self.fs.xattr_get(&Cred::KERNEL, &i.path, LABEL).ok().and_then(|v| level(core::str::from_utf8(&v).ok()?)).unwrap_or(0);
            let now = if i.path == from && there < then { then } else { now };
            if now > own_label(i) {
                i.attrs.xattrs.retain(|(k, _)| k != LABEL);
                i.attrs.xattrs.push((String::from(LABEL), name(now).as_bytes().to_vec()));
            }
        }
        None
    }

    /// `label <path> [<level> | -]`: shows a path's level, or (admin) sets or removes its label.
    pub fn label_call(&mut self, c: &Cred, a: &[&str], out: &mut Vec<String>) {
        let n = "label";
        let Some(p) = a.first().map(|p| self.abs(p)) else { out.push(err(n, "usage: label <path> [public|internal|confidential|secret|-]")); return };
        if self.fs.stat(c, &p).is_err() { out.push(err(n, "no such file or folder")); return; }
        match a.get(1) {
            None => {
                let own = self.fs.xattr_get(&Cred::KERNEL, &p, LABEL).ok().map(|v| String::from_utf8_lossy(&v).into_owned());
                let l = self.label_of(&p);
                out.push(format!("{}  {}{}", self.pretty(&p), name(l), match own { Some(o) => format!(" (labelled {})", o), None if l > 0 => String::from(" (from a folder above)"), None => String::new() }));
            }
            Some(v) => {
                if !c.admin { out.push(err(n, "only the admin sets labels")); return; }
                let value = if *v == "-" { None } else { match level(v) { Some(_) => Some(v.as_bytes()), None => { out.push(err(n, "a level is public, internal, confidential or secret")); return; } } };
                match self.fs.xattr_set(&Cred::KERNEL, &p, LABEL, value) {
                    Ok(()) => {
                        let msg = match value { Some(_) => format!("{} labelled {}", self.pretty(&p), v), None => format!("{} unlabelled", self.pretty(&p)) };
                        self.audit(None, &msg);
                        out.push(format!("{}{}", style::OK, msg));
                    }
                    Err(e) => out.push(err(n, e.as_str())),
                }
            }
        }
    }

    /// `clearance [<user> [<level>]]`: shows clearances, or (admin) sets one.
    pub fn clearance_call(&mut self, c: &Cred, a: &[&str], out: &mut Vec<String>) {
        let n = "clearance";
        match a {
            [] => {
                let rows: Vec<(String, u8)> = self.accounts.iter().filter(|x| c.admin || x.uid == c.uid)
                    .map(|x| (x.name.clone(), self.clearance(&Cred { uid: x.uid, admin: x.admin }))).collect();
                for (u, l) in rows { out.push(format!("{:<12} {}", u, name(l))); }
            }
            [user] | [user, _] => {
                let Some(acc) = self.accounts.iter().find(|x| x.name == *user).cloned() else { out.push(err(n, "no such account")); return };
                let Some(v) = a.get(1) else { out.push(format!("{:<12} {}", acc.name, name(self.clearance(&Cred { uid: acc.uid, admin: acc.admin })))); return };
                if !c.admin { out.push(err(n, "only the admin sets clearances")); return; }
                if acc.admin { out.push(err(n, "the admin is always cleared for everything")); return; }
                let Some(l) = level(v) else { out.push(err(n, "a level is public, internal, confidential or secret")); return };
                if l == 0 { self.clearances.remove(&acc.uid); } else { self.clearances.insert(acc.uid, l); }
                if let Err(e) = self.mac_save() { out.push(err(n, e.as_str())); return; }
                let msg = format!("{} cleared for {}", acc.name, name(l));
                self.audit(None, &msg);
                out.push(format!("{}{}", style::OK, msg));
            }
            _ => out.push(err(n, "usage: clearance [<user> [public|internal|confidential|secret]]")),
        }
    }
}
