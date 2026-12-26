//! The backup service: hourly (by default) Time Machine style backups of the system volume onto a disk under
//! `/media`, and browsing and restoring from them. The store format is in `vfs::backup`.
//!
//! Setup is the admin's: `backup to <disk> <passphrase>`. The passphrase opens the store on any machine; this
//! one keeps the store's key in `/etc/aura/backup`, sealed to the admin's escrow key, and opens it when the admin
//! signs in. From then until restart backups run on their own. A private file is read only while its owner's key
//! is unlocked; otherwise its last backed-up version is kept.
use crate::{err, style, Host, Session};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use aurafs::{BlockDevice, Cred, FsError, NodeKind, Sphere};
use aurora_crypto::{hex, sealbox, unhex};
use aurora_gfx::intl::zones::Zone;
use vfs::backup::{self, Item, Store};

pub const CONFIG: &str = "/etc/aura/backup";
/// Never backed up: scratch space, swap, caches, and what every boot reinstalls.
pub const SKIP: &[&str] = &["/tmp", "/var/swap", "/var/cache", "/bin", "/System", "/lost+found"];
const AAD: &[u8] = b"aurora backup key";

/// The service's settings and state.
#[derive(Default)]
pub struct State {
    /// The destination: its volume serial and format, and the store's folder name.
    pub serial: u32,
    pub fs_name: String,
    pub folder: String,
    /// Minutes between backups.
    pub every: u64,
    /// The store's master key, sealed to the admin's escrow key.
    pub sealed: Vec<u8>,
    /// Time of the last finished backup.
    pub last: u64,
    /// The master key once the admin has signed in this boot (zeroed when replaced).
    master: Option<[u8; 32]>,
    pub status: String,
    configured: bool,
}

impl State {
    pub fn configured(&self) -> bool { self.configured }
    pub fn unlocked(&self) -> bool { self.master.is_some() }
    fn set_master(&mut self, k: Option<[u8; 32]>) {
        if let Some(mut old) = self.master.take() { old.iter_mut().for_each(|b| unsafe { core::ptr::write_volatile(b, 0) }); }
        self.master = k;
    }
    fn parse(text: &str) -> Option<State> {
        let mut s = State { every: 60, ..State::default() };
        for l in text.lines() {
            let (k, v) = l.split_once(' ')?;
            match k {
                "volume" => { let (ser, f) = v.split_once(' ')?; s.serial = u32::from_str_radix(ser, 16).ok()?; s.fs_name = f.to_string(); }
                "folder" => s.folder = v.to_string(),
                "every" => s.every = v.parse().ok()?,
                "key" => s.sealed = unhex(v)?,
                "last" => s.last = v.parse().ok()?,
                _ => {}
            }
        }
        if s.folder.is_empty() || s.sealed.is_empty() { return None; }
        s.configured = true;
        Some(s)
    }
    fn text(&self) -> String {
        format!("volume {:08x} {}\nfolder {}\nevery {}\nkey {}\nlast {}\n", self.serial, self.fs_name, self.folder, self.every, hex(&self.sealed), self.last)
    }
}

/// The date and time at `t` (seconds since 1970) where clocks go by `zone`.
pub(crate) fn when(t: u64, zone: Zone) -> String {
    let t = vfs::fat::to_wall(t, zone.offset(t as i64));
    let (y, mo, d) = vfs::fat::civil((t / 86_400) as i64);
    let s = t % 86_400;
    format!("{:04}-{:02}-{:02} {:02}:{:02}", y, mo, d, s / 3600, s % 3600 / 60)
}

fn human(n: u64) -> String {
    if n >= 1 << 20 { format!("{}.{} MiB", n >> 20, (n % (1 << 20)) * 10 >> 20) } else if n >= 1024 { format!("{} KiB", n >> 10) } else { format!("{} B", n) }
}

impl<D: BlockDevice, H: Host> Session<D, H> {
    /// Reads `/etc/aura/backup` (at boot).
    pub fn backup_load(&mut self) {
        let Ok(b) = self.fs.root.read_file(&Cred::KERNEL, CONFIG) else { return };
        if let Some(s) = core::str::from_utf8(&b).ok().and_then(State::parse) { self.backup = s; }
    }

    fn backup_save(&mut self) -> Result<(), FsError> {
        let t = self.backup.text();
        if self.fs.root.stat(&Cred::KERNEL, CONFIG).is_ok() { self.fs.root.write_file(&Cred::KERNEL, CONFIG, t.as_bytes(), false) }
        else { self.fs.root.provision_file(CONFIG, aurafs::ADMIN_UID, Sphere::System, NodeKind::File, t.as_bytes()) }
    }

    /// Called at the admin's sign-in with the escrow secret: opens the store key.
    pub(crate) fn backup_unseal(&mut self, escrow_secret: &[u8; 32]) -> Option<String> {
        if !self.backup.configured || self.backup.master.is_some() { return None; }
        let k: [u8; 32] = sealbox::open(escrow_secret, AAD, &self.backup.sealed)?.try_into().ok()?;
        self.backup.set_master(Some(k));
        Some(String::from("backup key opened; backups run on their own until restart"))
    }

    /// Index of the mount that holds the store.
    pub(crate) fn backup_mount(&self) -> Option<usize> {
        self.fs.mounts.iter().position(|m| m.vol.serial() == self.backup.serial && m.vol.fs_name() == self.backup.fs_name && !m.read_only())
    }

    /// Runs a backup now, then thins old snapshots. Returns a one-line summary.
    fn backup_run(&mut self) -> Result<String, String> {
        let zone = self.host.zone();
        let master = self.backup.master.ok_or("the backup key is closed until the admin signs in")?;
        let i = self.backup_mount().ok_or("the backup disk is not connected")?;
        let now = self.host.epoch();
        let folder = format!("{}/{}", backup::ROOT, self.backup.folder);
        let store = backup::with_key(&folder, &master);
        let vfs::Vfs { root, mounts, .. } = &mut self.fs;
        let vol = &mut *mounts[i].vol;
        let r = store.backup(root, vol, now, SKIP).map_err(|e| format!("backup failed: {}", e.as_str()))?;
        let (gone, dropped) = store.thin(vol, now).unwrap_or((0, 0));
        self.backup.last = r.time;
        let _ = self.backup_save();
        let mut line = format!("backup {}: {} files ({} new, {} unchanged), {} written", when(r.time, zone), r.files, r.new_objects, r.reused, human(r.new_bytes));
        if r.locked_kept + r.locked_missing > 0 { line.push_str(&format!("; {} locked file(s) kept at their last version, {} not yet backed up", r.locked_kept, r.locked_missing)); }
        if r.unreadable > 0 { line.push_str(&format!("; {} unreadable", r.unreadable)); }
        if gone > 0 { line.push_str(&format!("; thinned {} old snapshot(s), {} object(s)", gone, dropped)); }
        self.backup.status = line.clone();
        Ok(line)
    }

    /// The main loop's hook: runs a backup when one is due. Returns what to log.
    pub fn backup_tick(&mut self) -> Option<String> {
        if !self.backup.configured || self.backup.master.is_none() || self.backup.every == 0 { return None; }
        let now = self.host.epoch();
        if now < self.backup.last + self.backup.every * 60 { return None; }
        if self.backup_mount().is_none() { return None; }
        Some(match self.backup_run() { Ok(l) => l, Err(e) => { self.backup.last = now; e } })
    }

    fn open_store(&self) -> Result<(Store, usize), String> {
        let master = self.backup.master.ok_or("the backup key is closed until the admin signs in")?;
        let i = self.backup_mount().ok_or("the backup disk is not connected")?;
        Ok((backup::with_key(&format!("{}/{}", backup::ROOT, self.backup.folder), &master), i))
    }

    /// Picks a snapshot by its number in `backup list` (1 is the oldest) or "latest".
    fn pick(store: &Store, vol: &mut dyn vfs::Volume, which: Option<&str>) -> Result<(usize, u64), String> {
        let times = store.snapshots(vol).map_err(|e| String::from(e.as_str()))?;
        if times.is_empty() { return Err(String::from("no snapshots yet (`backup now`)")); }
        let n = match which { None | Some("latest") => times.len(), Some(x) => x.parse::<usize>().ok().filter(|n| (1..=times.len()).contains(n)).ok_or("no such snapshot (see `backup list`)")? };
        Ok((n, times[n - 1]))
    }

    /// Settings > Backups: the state, the list, a backup now or a restore, for the signed-in person. Setting
    /// up, the schedule and turning backups off stay in the Terminal (they take a passphrase or change policy).
    pub fn backup_view(&mut self, args: &str) -> Vec<String> {
        let a: Vec<&str> = args.split_whitespace().collect();
        let mut out = Vec::new();
        match a.first().copied() {
            None | Some("list" | "now" | "restore") => { let c = self.cred(); self.backup_call(&c, &a, &mut out); }
            _ => out.push(err("backup", "not available here")),
        }
        out
    }

    /// `backup [to|now|every|off|list|show|restore|verify]`.
    pub fn backup_call(&mut self, c: &Cred, a: &[&str], out: &mut Vec<String>) {
        let name = "backup";
        let admin_only = |out: &mut Vec<String>| out.push(err(name, "only the admin sets up and runs backups"));
        let zone = self.host.zone();
        match a {
            [] => {
                if !self.backup.configured { out.push(String::from("backups are off  -  `backup to <disk> <passphrase>` (admin) starts them")); return; }
                out.push(format!("{}Backups to {} on volume {:08x} ({})", style::HEAD, self.backup.folder, self.backup.serial, self.backup.fs_name));
                out.push(format!("  disk      {}", match self.backup_mount() { Some(i) => format!("connected at {}", self.fs.mounts[i].point()), None => String::from("not connected") }));
                out.push(format!("  every     {} minutes", self.backup.every));
                out.push(format!("  last      {}", if self.backup.last == 0 { String::from("never") } else { when(self.backup.last, zone) }));
                out.push(format!("  key       {}", if self.backup.unlocked() { "open" } else { "closed until the admin signs in" }));
                if !self.backup.status.is_empty() { out.push(format!("  result    {}", self.backup.status)); }
            }
            ["to", disk, pass] => {
                if !c.admin { return admin_only(out); }
                if pass.chars().count() < 8 { out.push(err(name, "give a passphrase of at least 8 characters")); return; }
                let Some(apub) = self.admin_public() else { out.push(err(name, "the admin account has no escrow key yet")); return };
                let Some(i) = self.fs.find_mount(disk.trim_start_matches("/media/")) else { out.push(err(name, "no such disk (see `volumes`)")); return };
                if self.fs.mounts[i].read_only() { out.push(err(name, "that disk is read-only")); return; }
                let folder: String = format!("{}-{:08x}", self.fs.root.label(), self.fs.root.serial() as u32).chars()
                    .map(|ch| if ch.is_ascii_alphanumeric() || ch == '-' { ch } else { '-' }).collect();
                let cost = crate::users::cost();
                let vol = &mut *self.fs.mounts[i].vol;
                let opened = if backup::stores(vol).contains(&folder) { backup::open(vol, &folder, pass.as_bytes()).map(|x| (x.1, false)) }
                    else { backup::create(vol, &folder, pass.as_bytes(), cost).map(|x| (x.1, true)) };
                let (master, made) = match opened {
                    Ok(x) => x,
                    Err(FsError::Denied) => { out.push(err(name, "that disk already holds this machine's backups under another passphrase")); return; }
                    Err(e) => { out.push(err(name, e.as_str())); return; }
                };
                let (serial, fs_name) = (vol.serial(), vol.fs_name().to_string());
                let every = if self.backup.every == 0 { 60 } else { self.backup.every };
                self.backup = State { serial, fs_name, folder, every, sealed: sealbox::seal(&apub, AAD, &master), configured: true, ..State::default() };
                self.backup.set_master(Some(master));
                if let Err(e) = self.backup_save() { out.push(err(name, e.as_str())); return; }
                out.push(format!("{}{} backups on {}; first backup now, then every {} minutes", style::OK, if made { "new" } else { "continuing" }, self.fs.mounts[i].point(), every));
                out.push(String::from("  keep the passphrase: it is the only way to open these backups on another machine"));
                match self.backup_run() { Ok(l) => out.push(format!("{}{}", style::OK, l)), Err(e) => out.push(err(name, e)) }
            }
            ["now"] => {
                if !c.admin { return admin_only(out); }
                if !self.backup.configured { out.push(err(name, "backups are off (`backup to <disk> <passphrase>`)")); return; }
                match self.backup_run() { Ok(l) => out.push(format!("{}{}", style::OK, l)), Err(e) => out.push(err(name, e)) }
            }
            ["every", m] => {
                if !c.admin { return admin_only(out); }
                match m.parse::<u64>() {
                    Ok(v) if (5..=7 * 24 * 60).contains(&v) && self.backup.configured => {
                        self.backup.every = v;
                        let _ = self.backup_save();
                        out.push(format!("{}backups every {} minutes", style::OK, v));
                    }
                    _ => out.push(err(name, "usage: backup every <minutes, 5 to 10080> (after `backup to`)")),
                }
            }
            ["off"] => {
                if !c.admin { return admin_only(out); }
                self.backup.set_master(None);
                self.backup = State::default();
                let _ = self.fs.root.remove(&Cred::KERNEL, CONFIG);
                out.push(format!("{}backups off; the store on the disk is left as it is", style::OK));
            }
            ["list"] => {
                let (store, i) = match self.open_store() { Ok(x) => x, Err(e) => { out.push(err(name, e)); return; } };
                let vol = &mut *self.fs.mounts[i].vol;
                let times = match store.snapshots(vol) { Ok(t) => t, Err(e) => { out.push(err(name, e.as_str())); return; } };
                out.push(format!("{}{:>4}  {:<17} {:>7} {:>10}", style::HEAD, "#", "time", "files", "size"));
                for (n, t) in times.iter().enumerate() {
                    let Ok(items) = store.load(vol, *t) else { out.push(format!("{:>4}  {:<17} damaged", n + 1, when(*t, zone))); continue };
                    let mine: Vec<&Item> = items.iter().filter(|x| !x.dir && (c.admin || x.owner == c.uid || x.sphere == Sphere::Public)).collect();
                    out.push(format!("{:>4}  {:<17} {:>7} {:>10}", n + 1, when(*t, zone), mine.len(), human(mine.iter().map(|x| x.size).sum())));
                }
                if times.is_empty() { out.push(String::from("  no snapshots yet")); }
            }
            ["show", rest @ ..] if rest.len() <= 2 => {
                let (store, i) = match self.open_store() { Ok(x) => x, Err(e) => { out.push(err(name, e)); return; } };
                let vol = &mut *self.fs.mounts[i].vol;
                let (n, t) = match Self::pick(&store, vol, rest.first().copied()) { Ok(x) => x, Err(e) => { out.push(err(name, e)); return; } };
                let dir = aurafs::normalize(&self.cwd, rest.get(1).copied().unwrap_or("."));
                let items = match store.load(vol, t) { Ok(i) => i, Err(e) => { out.push(err(name, e.as_str())); return; } };
                out.push(format!("{}snapshot {} ({}): {}", style::HEAD, n, when(t, zone), dir));
                let mut shown = 0;
                for it in items.iter().filter(|x| x.path.rsplit_once('/').map(|(p, _)| if p.is_empty() { "/" } else { p }) == Some(dir.as_str())) {
                    if !(c.admin || it.owner == c.uid || it.sphere == Sphere::Public) { continue; }
                    let leaf = it.path.rsplit('/').next().unwrap_or("");
                    out.push(if it.dir { format!("  {}/", leaf) } else { format!("  {:<40} {:>10}  {}", leaf, human(it.size), when(it.mtime, zone)) });
                    shown += 1;
                }
                if shown == 0 { out.push(String::from("  nothing you may see here")); }
            }
            ["restore", path, rest @ ..] if rest.len() <= 3 => {
                let (store, i) = match self.open_store() { Ok(x) => x, Err(e) => { out.push(err(name, e)); return; } };
                let (which, to) = match rest {
                    [] => (None, None),
                    [s] => (Some(*s), None),
                    ["to", d] => (None, Some(*d)),
                    [s, "to", d] => (Some(*s), Some(*d)),
                    _ => { out.push(err(name, "usage: backup restore <path> [<snapshot>] [to <new path>]")); return; }
                };
                let src = aurafs::normalize(&self.cwd, path);
                let (n, t) = match Self::pick(&store, &mut *self.fs.mounts[i].vol, which) { Ok(x) => x, Err(e) => { out.push(err(name, e)); return; } };
                let to = match to { Some(d) => aurafs::normalize(&self.cwd, d), None => format!("{} (restored {})", src, when(t, zone).replace(':', ".")) };
                if let Some(m) = self.mac_restore(c, &src, &to) { self.audit_denial(None, &format!("restore refused: {}", m)); out.push(err(name, m)); return; }
                let vfs::Vfs { root, mounts, .. } = &mut self.fs;
                let vol = &mut *mounts[i].vol;
                let items = match store.load(vol, t) { Ok(i) => i, Err(e) => { out.push(err(name, e.as_str())); return; } };
                match store.restore(vol, &items, &src, root, &to, c) {
                    Ok(k) => { self.index_dirty = true; out.push(format!("{}{} file(s) from snapshot {} ({}) restored to {}", style::OK, k, n, when(t, zone), to)); }
                    Err(FsError::NotFound) => out.push(err(name, "that path is not in the snapshot")),
                    Err(FsError::Denied) => out.push(err(name, "you may restore only your own files")),
                    Err(FsError::Exists) => out.push(err(name, format!("{} already exists; give another place with `to`", to))),
                    Err(FsError::Locked) => out.push(err(name, "the owner's files are locked; they must be signed in")),
                    Err(e) => out.push(err(name, e.as_str())),
                }
            }
            ["verify"] => {
                if !c.admin { return admin_only(out); }
                let (store, i) = match self.open_store() { Ok(x) => x, Err(e) => { out.push(err(name, e)); return; } };
                match store.verify(&mut *self.fs.mounts[i].vol) {
                    Ok(p) if p.is_empty() => out.push(format!("{}every snapshot and object opens and matches", style::OK)),
                    Ok(p) => for l in p.iter().take(20) { out.push(err(name, l)); },
                    Err(e) => out.push(err(name, e.as_str())),
                }
            }
            _ => out.push(err(name, "usage: backup [to <disk> <passphrase> | now | every <minutes> | off | list | show [<n>] [folder] | restore <path> [<n>] [to <path>] | verify]")),
        }
    }
}
