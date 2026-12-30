//! The backup service: hourly (by default) Time Machine style backups of the system volume onto a disk under
//! `/media`, and browsing and restoring from them. The store format is in `vfs::backup`.
//!
//! Setup is the admin's: `backup to <disk> <passphrase>`. The passphrase opens the store on any machine; this
//! one keeps the store's key in `/etc/aura/backup`, sealed to the admin's escrow key, and opens it when the admin
//! signs in. From then until restart backups run on their own. A private file is read only while its owner's key
//! is unlocked; otherwise its last backed-up version is kept.
use crate::jobs::Work;
use crate::{err, mac, style, Host, Run, Session};
use alloc::boxed::Box;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use aurafs::{BlockDevice, Cred, FsError, NodeKind, Sphere};
use aurora_crypto::{hex, sealbox, unhex};
use aurora_gfx::intl::zones::Zone;
use aurora_gfx::provider::{BackupDisk, Backups};
use vfs::backup::steps::{Checking, Making, Restoring};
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
    /// When one was last begun, whatever came of it.
    tried: u64,
    /// Whose the last restoring was, and how it ended.
    ended: (u32, String),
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

/// A backup being made, a part of one coming back, and a store being checked. `mount`: the number of the mount that
/// has the store; the same disk that was away in between is another one, for something of it may be lost.
pub(crate) struct Running { store: Store, mount: u32, making: Making }
pub(crate) struct Restore { who: u32, store: Store, mount: u32, restoring: Restoring, all: usize, what: String, to: String }
pub(crate) struct Verify { store: Store, mount: u32, checking: Checking }
/// How work ended: what there is to say, or what is wrong.
type End = Result<Option<String>, Vec<String>>;

fn restore_error(e: FsError) -> &'static str {
    match e {
        FsError::NotFound => "that path is not in the snapshot",
        FsError::Denied => "you may restore only your own files to a location you may write",
        FsError::Locked => "the owner's files are locked; they must be signed in",
        e => e.as_str(),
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

    /// A backup of now, to be made in steps; thinning old snapshots is part of it.
    fn backup_begin(&mut self) -> Result<Work, String> {
        if self.jobs.iter().any(|j| matches!(j.work, Work::Backup(_))) { return Err(String::from("a backup is being made already")); }
        let (store, i) = self.open_store()?;
        let now = self.host.epoch();
        self.backup.tried = now;
        // What people have deleted is in the backups from before that.
        let bins: Vec<String> = self.accounts.iter().map(|a| aurora_gfx::apps::expand(aurora_gfx::provider::TRASH, a.home.trim_end_matches('/'))).collect();
        let skip: Vec<&str> = SKIP.iter().copied().chain(bins.iter().map(|b| b.as_str())).collect();
        let vfs::Vfs { root, mounts, .. } = &mut self.fs;
        let mount = mounts[i].number();
        match Making::begin(&store, root, &mut *mounts[i].vol, now, &skip) {
            Ok(making) => Ok(Work::Backup(Box::new(Running { store, mount, making }))),
            Err(e) => { self.backup.status = format!("backup failed: {}", e.as_str()); Err(self.backup.status.clone()) }
        }
    }

    pub(crate) fn backup_step(&mut self, b: &mut Running, stop: Option<&str>, blocked: &mut dyn FnMut(&str) -> Option<String>) -> Option<End> {
        // Raw store writes (including thinning old snapshots) may touch
        // anything on the named destination volume. Check its current mount
        // number, and the configuration record written at completion, before
        // each step. The host regards the entire mounted volume as one lock
        // domain because foreign path aliases are not resolved.
        let conflict = if stop.is_none() {
            self.backup_scope_conflict(CONFIG, blocked).or_else(|| self.fs.mounts.iter().find(|m| m.number() == b.mount)
                .and_then(|m| self.backup_scope_conflict(&m.point(), blocked)))
        } else { None };
        let vfs::Vfs { root, mounts, .. } = &mut self.fs;
        let r = match (stop.or(conflict.as_deref()), mounts.iter_mut().find(|m| m.number() == b.mount)) {
            (Some(why), _) => Err(String::from(why)),
            (_, None) => Err(String::from("the backup disk was taken out")),
            (_, Some(m)) => b.making.step(&b.store, root, &mut *m.vol).map_err(|e| match e {
                FsError::NoSpace => format!("the disk is full: there may be up to {} to store, and older backups do not take up as much", human(b.making.to_come())),
                e => String::from(e.as_str()),
            }),
        };
        if r == Ok(false) { return None; }
        let end = match r {
            Ok(_) => {
                self.backup.last = b.making.report.time;
                let _ = self.backup_save();
                Ok(self.backup_line(&b.making.report))
            }
            Err(why) => {
                b.making.stop(root);
                let retained = if conflict.is_some() && b.making.saved() { "; a snapshot was already saved; inspect the store before retrying" } else { "" };
                Err(format!("backup failed: {}{}", why, retained))
            }
        };
        self.backup.status = end.clone().unwrap_or_else(|e| e);
        Some(end.map(Some).map_err(|e| alloc::vec![e]))
    }

    fn backup_line(&self, r: &backup::Report) -> String {
        let mut line = format!("backup {}: {} files ({} new, {} unchanged), {} written", when(r.time, self.host.zone()), r.files, r.new_objects, r.reused, human(r.new_bytes));
        if r.locked_kept + r.locked_missing > 0 { line.push_str(&format!("; {} locked file(s) kept at their last version, {} not yet backed up", r.locked_kept, r.locked_missing)); }
        if r.unreadable > 0 { line.push_str(&format!("; {} unreadable", r.unreadable)); }
        if r.for_room > 0 { line.push_str(&format!("; the disk was full: the {} oldest snapshot(s) removed", r.for_room)); }
        if r.thinned + r.dropped > 0 { line.push_str(&format!("; thinned {} old snapshot(s), {} object(s)", r.thinned, r.dropped)); }
        line
    }

    /// Check the write scopes of setup, a backup now, a schedule change, or
    /// turning backups off. Used by the host before the first synchronous step.
    /// Browsing, verification, and restore have no backup-store write scope.
    pub fn backup_write_blocked(&self, args: &[&str], blocked: &mut dyn FnMut(&str) -> Option<String>) -> Option<String> {
        let mount = match args {
            ["to", disk, pass] if pass.chars().count() >= 8 => {
                let i = self.fs.find_mount(disk.trim_start_matches("/media/"))?;
                if self.fs.mounts[i].read_only() { return None; }
                Some(i)
            }
            ["now"] if self.backup.configured => Some(self.backup_mount()?),
            ["every", m] if self.backup.configured && m.parse::<u64>().is_ok_and(|v| (5..=7 * 24 * 60).contains(&v)) => None,
            ["off"] => None,
            _ => return None,
        };
        self.backup_scope_conflict(CONFIG, blocked).or_else(|| mount.and_then(|i| self.backup_scope_conflict(&self.fs.mounts[i].point(), blocked)))
    }

    fn backup_scope_conflict(&self, path: &str, blocked: &mut dyn FnMut(&str) -> Option<String>) -> Option<String> {
        blocked(path).or_else(|| {
            (self.fs.writable_mapping_lock_domain(path) || self.fs.cache.is_some_and(|pc| pc.holds_tree(path)))
                .then(|| format!("{} has mapped files", path))
        })
    }

    /// The main loop's hook: begins a backup when one is due. What to log, if it is done already (else `jobs_pass` has it).
    pub fn backup_tick(&mut self) -> Option<String> { self.backup_tick_checked(&mut |_| None) }

    pub fn backup_tick_checked(&mut self, blocked: &mut dyn FnMut(&str) -> Option<String>) -> Option<String> {
        if !self.backup.configured || self.backup.master.is_none() || self.backup.every == 0 { return None; }
        let now = self.host.epoch();
        // (A clock that was set back does not hold them up.)
        let since = |t: u64| t <= now && now < t + self.backup.every * 60;
        if since(self.backup.last) || since(self.backup.tried) || self.backup_mount().is_none() { return None; }
        if let Some(why) = self.backup_write_blocked(&["now"], blocked) {
            // Do not advance tried: retry the next scheduled check after the
            // lock is released rather than skipping a whole backup interval.
            self.backup.status = format!("backup postponed: {}", why);
            return None;
        }
        let mut r = Run::default();
        match self.backup_begin() { Ok(w) => self.job_start("backup", w, &mut r), Err(e) => r.lines.push(e) }
        r.lines.pop().map(|l| style::strip(&l))
    }

    /// How far the backup (`backup`) or this person's restoring is: how many files of how many; or how the last one ended.
    fn backup_work(&self, kind: &str) -> Result<(usize, usize), String> {
        let me = self.me.uid;
        for j in &self.jobs {
            match &j.work {
                Work::Backup(b) if kind == "backup" => return Ok(b.making.progress()),
                Work::Restore(b) if kind == "restore" && b.who == me => return Ok((b.restoring.files as usize, b.all)),
                _ => {}
            }
        }
        Err(match &self.backup.ended { _ if kind == "backup" => self.backup.status.clone(), (who, how) if *who == me => how.clone(), _ => String::new() })
    }
    fn backup_stop(&mut self) { for j in &mut self.jobs { if matches!(j.work, Work::Backup(_)) { j.stop = Some(String::from("backups were set up anew or turned off")); } } }

    pub(crate) fn restore_step(&mut self, b: &mut Restore, stop: Option<&str>, blocked: &mut dyn FnMut(&str) -> Option<String>) -> Option<End> {
        // Lock admission can happen between any two steps (including during
        // cancellation). Never unlink the partial pathname on a conflict.
        let conflict = if !b.restoring.revision_matches(&self.fs.root) {
            Some(String::from("the restore destination changed; retry after inspecting retained files"))
        } else { b.restoring.next_path().and_then(|p| {
            let p = self.abs(p);
            blocked(&p).or_else(|| {
                (self.fs.writable_mapping_tree(&p) || self.fs.cache.is_some_and(|pc| pc.holds(&p)))
                    .then(|| format!("{} is mapped", p))
            })
        }) };
        let vfs::Vfs { root, mounts, .. } = &mut self.fs;
        let r = match (conflict.as_deref().or(stop), mounts.iter_mut().find(|m| m.number() == b.mount)) {
            (Some(why), _) => Err(String::from(why)),
            (_, None) => Err(String::from("the backup disk was taken out")),
            (_, Some(m)) => b.restoring.step(&b.store, &mut *m.vol, root).map_err(|e| String::from(restore_error(e))),
        };
        if r == Ok(false) { return None; }
        self.index_dirty = true;
        let n = b.restoring.files;
        let end = match r {
            Ok(_) => Ok(format!("{} file(s) from {} restored to {}", n, b.what, b.to)),
            Err(mut why) => {
                let retained = if conflict.is_some() { b.restoring.abandon_partial(root) }
                    else { b.restoring.stop(root) };
                if retained { why.push_str("; a partial or replacement file was retained; inspect before retrying"); }
                Err(if n > 0 { format!("{}; {} file(s) are at {}", why, n, b.to) } else { why })
            }
        };
        self.backup.ended = (b.who, end.clone().unwrap_or_else(|e| e));
        Some(end.map(Some).map_err(|e| alloc::vec![e]))
    }

    pub(crate) fn verify_step(&mut self, b: &mut Verify, stop: Option<&str>) -> Option<End> {
        let mount = self.fs.mounts.iter_mut().find(|m| m.number() == b.mount);
        let why = match (stop, mount) {
            (Some(why), _) => String::from(why),
            (_, None) => String::from("the backup disk was taken out"),
            (_, Some(m)) => {
                if !b.checking.step(&b.store, &mut *m.vol) { return None; }
                let wrong = &b.checking.wrong;
                return Some(if wrong.is_empty() { Ok(Some(String::from("every snapshot and object opens and matches"))) } else { Err(wrong.iter().take(20).cloned().collect()) });
            }
        };
        Some(Err(alloc::vec![why]))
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

    /// Preflight scope for the synchronous first restore slice. The explicit
    /// destination is a subtree; the default destination includes a snapshot
    /// date not yet resolved here, so conservatively check its parent.
    pub fn restore_lock_scope(&self, args: &[&str]) -> Option<String> {
        let ["restore", path, rest @ ..] = args else { return None };
        match rest {
            [] | [_] => Some(aurafs::split(&self.abs(path)).0),
            ["to", d] | [_, "to", d] => Some(self.abs(d)),
            _ => None,
        }
    }

    /// Settings > Backups, for the signed-in person: the list, a backup now, a restore, how often, and off. (`backup_ask`
    /// turns them on: a passphrase is no word among others.)
    pub fn backup_view(&mut self, args: &str) -> Vec<String> {
        let a: Vec<&str> = args.split_whitespace().collect();
        match a.first().copied() {
            // How far it is, `<files> <of>`, or `ended` and how.
            Some("work") => match self.backup_work(a.get(1).copied().unwrap_or("backup")) { Ok((n, of)) => alloc::vec![format!("{} {}", n, of)], Err(how) => alloc::vec![String::from("ended"), how] },
            Some("list" | "now" | "restore" | "every" | "off") => self.backup_ask(&a),
            _ => alloc::vec![err("backup", "not available here")],
        }
    }
    /// The same as the call in the Terminal, with its record in the audit log; `started` is said last if it goes on.
    pub fn backup_ask(&mut self, a: &[&str]) -> Vec<String> {
        let mut r = Run::default();
        self.dispatch_audited(crate::calls::BACKUP, "backup", a, &mut r);
        if r.later.is_some() { r.lines.push(String::from("started")); }
        r.lines
    }
    /// Settings > Backups: how they are, and for an administrator the disks they could go to while they are off.
    pub fn backup_state(&mut self) -> Backups {
        let b = &self.backup;
        let mut s = Backups { on: b.configured, every: b.every as u32, open: b.unlocked(), ..Backups::default() };
        if s.on {
            if b.last > 0 { s.last = when(b.last, self.host.zone()); }
            if b.status.starts_with("backup failed") || b.status.starts_with("backup postponed") { s.trouble = b.status.clone(); }
            if let Some(i) = self.backup_mount() { s.disk = self.fs.mounts[i].vol.label(); }
        } else if self.me.admin {
            let folder = self.backup_folder();
            for m in self.fs.mounts.iter_mut().filter(|m| !m.read_only()) {
                let has = backup::stores(&mut *m.vol).contains(&folder);
                let at = String::from(m.point().trim_start_matches("/media/"));
                s.disks.push(BackupDisk { at, name: m.vol.label(), fs: m.vol.fs_name().to_string(), free: human(m.vol.capacity().1), has });
            }
        }
        s
    }
    /// What the folder on the disk is called: after this computer's own.
    fn backup_folder(&self) -> String {
        format!("{}-{:08x}", self.fs.root.label(), self.fs.root.serial() as u32).chars().map(|ch| if ch.is_ascii_alphanumeric() || ch == '-' { ch } else { '-' }).collect()
    }

    /// `backup [to|now|every|off|list|show|restore|verify]`.
    pub fn backup_call(&mut self, c: &Cred, a: &[&str], r: &mut Run) {
        let name = "backup";
        let out = &mut r.lines;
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
                if let Ok((n, of)) = self.backup_work("backup") { out.push(format!("  running   {} of {} files so far", n, of)); }
                if !self.backup.status.is_empty() { out.push(format!("  result    {}", self.backup.status)); }
            }
            ["to", disk, pass] => {
                if !c.admin { return admin_only(out); }
                if pass.chars().count() < 8 { out.push(err(name, "give a passphrase of at least 8 characters")); return; }
                let Some(apub) = self.admin_public() else { out.push(err(name, "the admin account has no escrow key yet")); return };
                let Some(i) = self.fs.find_mount(disk.trim_start_matches("/media/")) else { out.push(err(name, "no such disk (see `volumes`)")); return };
                if self.fs.mounts[i].read_only() { out.push(err(name, "that disk is read-only")); return; }
                let folder = self.backup_folder();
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
                self.backup_stop();
                self.backup = State { serial, fs_name, folder, every, sealed: sealbox::seal(&apub, AAD, &master), configured: true, ..State::default() };
                self.backup.set_master(Some(master));
                if let Err(e) = self.backup_save() { out.push(err(name, e.as_str())); return; }
                out.push(format!("{}{} backups on {}; first backup now, then every {} minutes", style::OK, if made { "new" } else { "continuing" }, self.fs.mounts[i].point(), every));
                out.push(String::from("  keep the passphrase: it is the only way to open these backups on another machine"));
                match self.backup_begin() { Ok(w) => self.job_start(name, w, r), Err(e) => out.push(err(name, e)) }
            }
            ["now"] => {
                if !c.admin { return admin_only(out); }
                if !self.backup.configured { out.push(err(name, "backups are off (`backup to <disk> <passphrase>`)")); return; }
                match self.backup_begin() { Ok(w) => self.job_start(name, w, r), Err(e) => out.push(err(name, e)) }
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
                self.backup_stop();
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
                let (level, clear) = (self.mac_then(&items, &dir), self.clearance(c));
                if level > clear { out.push(err(name, format!("{} is {}; your clearance is {}", dir, mac::name(level), mac::name(clear)))); return; }
                out.push(format!("{}snapshot {} ({}): {}", style::HEAD, n, when(t, zone), dir));
                let mut shown = 0;
                for it in items.iter().filter(|x| x.path != "/" && x.path.rsplit_once('/').map(|(p, _)| if p.is_empty() { "/" } else { p }) == Some(dir.as_str())) {
                    if !(c.admin || it.owner == c.uid || it.sphere == Sphere::Public) || clear < mac::TOP && self.mac_then(&items, &it.path) > clear { continue; }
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
                // The restore engine uses native AuraFS paths, not mounted
                // volumes. Never write a hidden native fallback under /media.
                if to == vfs::MEDIA || to.starts_with("/media/") {
                    out.push(err(name, "restore destination must be on the system volume")); return;
                }
                if apppkg::system_integrity(&to) {
                    out.push(err(name, "/System is sealed by System Integrity")); return;
                }
                let mut items = match store.load(&mut *self.fs.mounts[i].vol, t) { Ok(i) => i, Err(e) => { out.push(err(name, e.as_str())); return; } };
                if let Some(m) = self.mac_restore(c, &mut items, &src, &to) { self.audit_denial(None, &format!("restore refused: {}", m)); out.push(err(name, m)); return; }
                let mount = self.fs.mounts[i].number();
                match Restoring::begin(&items, &src, &mut self.fs.root, &to, c) {
                    Ok(restoring) => {
                        let all = backup::under(&mut items, &src).filter(|i| !i.dir).count();
                        self.job_start(name, Work::Restore(Box::new(Restore { who: c.uid, store, mount, restoring, all, what: format!("snapshot {} ({})", n, when(t, zone)), to })), r);
                    }
                    Err(FsError::Exists) => out.push(err(name, format!("{} already exists; give another place with `to`", to))),
                    Err(e) => out.push(err(name, restore_error(e))),
                }
            }
            ["verify"] => {
                if !c.admin { return admin_only(out); }
                let (store, i) = match self.open_store() { Ok(x) => x, Err(e) => { out.push(err(name, e)); return; } };
                let m = &mut self.fs.mounts[i];
                match Checking::begin(&store, &mut *m.vol) {
                    Ok(checking) => { let mount = m.number(); self.job_start(name, Work::Verify(Box::new(Verify { store, mount, checking })), r); }
                    Err(e) => out.push(err(name, e.as_str())),
                }
            }
            _ => out.push(err(name, "usage: backup [to <disk> <passphrase> | now | every <minutes> | off | list | show [<n>] [folder] | restore <path> [<n>] [to <path>] | verify]")),
        }
    }
}
