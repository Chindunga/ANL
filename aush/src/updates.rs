//! New versions from a server: what the system tells the daemon that fetches them (`updaterd`), and what it keeps of what
//! that brings.
//!
//! What was fetched lies in `/Library/Updates`, one of the package catalogs, so `pkg update`, Software and `pkg rollback` treat it like any other package.
//! The daemon is not believed: a file is kept only if the list names it with this digest and the list is signed, and its
//! own signature is good besides. The generation of the last list is kept, so that an older one is noticed.
use super::*;
use apppkg::updates::{self as u, Auto, Facts, Item, List, What};
use apppkg::Avail;
use aurora_gfx::provider::{PkgRow, UpdateNote};

pub const DIR: &str = "/Library/Updates";
/// The accepted list generation, server, digest and last successful check (seconds since 1970).
const STATE: &str = "/Library/Updates/state";
/// What may lie there in all; the disk keeps a tenth free besides.
const ROOM: u64 = 512 << 20;
/// Programs asked for that are still on their way, at most.
const ASKED_MAX: usize = 16;

/// A program somebody asked for that has to come from the server first.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Asked { name: String, uid: u32, system: bool }

#[derive(Default)]
pub struct State {
    /// The list, once it was read from the disk.
    list: Option<Option<List>>,
    list_context: Option<(String, (u16, u8, u8), [u8; 32])>,
    asked: Vec<Asked>,
    /// What is installed, or asked for, changed since `take_changed`.
    pub(crate) changed: bool,
    /// The computer installs by itself now, as an administrator chose; nobody asked for this one.
    acting: bool,
    /// What it could not install, so that it is said once.
    told: Vec<(String, u::Version)>,
}

/// What came of installing without being asked.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Unasked {
    pub notes: Vec<Note>,
    /// For the log, and whether it went well.
    pub lines: Vec<(String, bool)>,
    /// Programs that have a newer version and run now.
    pub busy: Vec<String>,
}

/// What the daemon does now, as the kernel knows it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Doing {
    pub running: bool,
    /// The network is up.
    pub up: bool,
    /// Empty while it rests; then when it asks again, in minutes, and what went wrong last time.
    pub what: String, pub next_min: u64, pub why: String,
}

/// Something a person is told: the title, the text, and whether it is a warning.
pub type Note = (String, String, bool);

/// A catalogue name and version are not an identity. Require the size and exact SHA-256
/// of the signed offer before a cached file can satisfy it.
pub(crate) fn listed_file(list: &List, name: &str, bytes: &[u8]) -> bool {
    let mut candidates = list.items.iter().filter(|i| i.file() == name && i.size == bytes.len() as u64).peekable();
    if candidates.peek().is_none() { return false; }
    let digest = aurora_crypto::sha256(&[bytes]);
    candidates.any(|i| i.sha256 == digest)
}

impl<D: BlockDevice, H: Host> Session<D, H> {
    /// Whether the daemon has to hear anew what is here.
    pub fn updates_changed(&mut self) -> bool { self.slots_moved() | core::mem::take(&mut self.updates.changed) }

    /// (server, generation, when, digest) of the last accepted list.
    fn update_state(&mut self) -> (String, u64, u64, String) {
        let t = self.fs.read_file(&Cred::KERNEL, STATE).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
        let v = |k: &str| t.lines().find_map(|l| l.strip_prefix(k)?.strip_prefix(' ')).unwrap_or("");
        (String::from(v("server")), v("generation").parse().unwrap_or(0), v("checked").parse().unwrap_or(0), String::from(v("digest")))
    }

    /// When the server was asked last with success, in seconds since 1970; 0 if never.
    pub fn updates_checked(&mut self) -> u64 {
        let (server, _, at, _) = self.update_state();
        if self.host.update_server().is_some_and(|s| s == server) { at } else { 0 }
    }

    /// Where new versions come from and how that goes, for Software and `pkg check`.
    pub fn update_note(&mut self) -> Option<UpdateNote> {
        let server = self.host.update_server()?;
        let d = self.host.updates_status();
        let (state, trouble) = if !d.running { (String::from("the update service is not running"), true) }
            else if !d.up { (String::from("waits for the network"), false) }
            else if !d.what.is_empty() { (d.what, false) }
            else if !d.why.is_empty() { (d.why, true) }
            else { (match self.updates_checked() { 0 => String::from("not asked yet"), at => format!("asked {}", ago(self.host.epoch().saturating_sub(at))) }, false) };
        Some(UpdateNote { server: u::host(&server), state, trouble, auto: String::from(self.host.auto_update().name()) })
    }

    /// The list in force: from the server that is set, signed, and not past its last day.
    pub fn update_list(&mut self) -> Option<&List> {
        // A cached signature is only valid for the same server, trust key and date.
        let context = (self.host.update_server()?, self.today()?, self.host.signing_key()?);
        if self.updates.list_context.as_ref() != Some(&context) {
            self.updates.list = None;
            self.updates.list_context = Some(context.clone());
        }
        if self.updates.list.is_none() {
            let list = (|| {
                let (from, seen, _, digest) = self.update_state();
                let (server, day, key) = &context;
                if server != &from { return None; }
                let file = self.fs.read_file(&Cred::KERNEL, &format!("{}/{}", DIR, u::LIST_FILE)).ok()?;
                // Legacy records have no digest and must at least match the accepted generation.
                if !digest.is_empty() && digest != aurora_crypto::hex(&aurora_crypto::sha256(&[&file])) { return None; }
                u::open(key, &file, *day).ok().filter(|l| l.generation == seen && l.fresh(*day, seen).is_ok())
            })();
            self.updates.list = Some(list);
        }
        self.updates.list.as_ref().and_then(|l| l.as_ref())
    }

    /// Everything the daemon needs to know.
    pub fn update_facts(&mut self) -> Facts {
        // Another server may be set, or another day have begun.
        self.updates.list = None;
        let server = self.host.update_server().unwrap_or_default();
        let (from, seen, checked, _) = self.update_state();
        let same = from == server;
        let mut have: Vec<(String, u::Version)> = self.installed_bundles().into_iter().map(|b| (b.m.name, b.m.version)).collect();
        have.sort();
        have.dedup();
        // A same-version file with different contents must not suppress the fetch.
        let mut kept = Vec::new();
        if let Some(list) = self.update_list().cloned() {
            let dirs = self.catalog_dirs();
            kept.extend(self.catalog_in_list(&dirs, Some(&list)).into_iter().map(|e| u::package_file(&e.m.name, e.m.version)));
            kept.extend(self.deltas_in_list(&dirs, Some(&list)).into_iter().map(|(h, _)| u::delta_file(&h.name, h.from, h.to)));
        }
        let mut asked: Vec<String> = self.updates.asked.iter().map(|a| a.name.clone()).collect();
        asked.dedup();
        Facts { server, key: self.host.signing_key().unwrap_or_default(), seen: if same { seen } else { 0 }, checked: if same { checked } else { 0 }, revoked: self.revocation.as_ref().map_or(0, |r| r.generation), have, kept, asked, system: self.system_reach() }
    }

    /// The files of the trust store: certificate authorities, and lists of certificates they withdrew.
    pub fn certificate_authorities(&mut self) -> Vec<Vec<u8>> {
        let dir = "/System/Library/Certificates";
        let mut out = Vec::new();
        for l in self.fs.list(&Cred::KERNEL, dir).unwrap_or_default() {
            if let Ok(f) = self.fs.read_file(&Cred::KERNEL, &format!("{}/{}", dir, l.name)) { out.push(f); }
        }
        out
    }

    /// A signed catalog that announces a newer revocation list is not an offer of installable
    /// updates until the revocations it names have been verified and persisted.
    pub(crate) fn require_update_revocations(&mut self) -> Result<(), String> {
        let have = self.revocation.as_ref().map_or(0, |r| r.generation);
        let required = self.update_list().and_then(|l| l.items.iter().filter_map(|i| if let What::Revoked(g) = i.what { Some(g) } else { None }).max()).unwrap_or(0);
        if required > have { return Err(format!("revocation list {} must be installed before other updates", required)); }
        Ok(())
    }

    /// Cached remote files must still satisfy the current offer when used, even when a
    /// user explicitly requests installation. With updates disabled, explicit local use remains possible.
    pub(crate) fn check_remote_file(&mut self, path: &str, name: &str, bytes: &[u8]) -> Result<(), String> {
        if !path.strip_prefix(DIR).is_some_and(|p| p.starts_with('/')) { return Ok(()); }
        self.require_update_revocations()?;
        let needs_list = self.updates.acting || self.host.update_server().is_some();
        match self.update_list() {
            Some(list) if listed_file(list, name, bytes) => Ok(()),
            Some(_) => Err(String::from("the cached file no longer matches the signed update list")),
            None if needs_list => Err(String::from("there is no current signed update list")),
            None => Ok(()),
        }
    }

    /// Looks at a file the daemon fetched and keeps it, or says why not. Answers what it is, for the log.
    pub fn take_update(&mut self, name: &str, file: &[u8]) -> Result<String, String> {
        if name == u::LIST_FILE { return self.take_list(file); }
        let sum = aurora_crypto::sha256(&[file]);
        let item = self.update_list().and_then(|l| l.items.iter().find(|i| i.file() == name && i.sha256 == sum && i.size == file.len() as u64)).cloned();
        let item = item.ok_or("the list does not name this file")?;
        if let What::Revoked(g) = item.what {
            let msg = self.install_revocation_from(file, Some(g))?;
            return Ok(format!("{} (the list says {})", msg, g));
        }
        self.require_update_revocations()?;
        match &item.what {
            What::Package(m) => {
                let key = self.host.signing_key().ok_or("no signing key on this host")?;
                let p = apppkg::open(&key, file)?;
                if p.manifest != *m { return Err(String::from("it is not the package the list describes")); }
                if let Some(why) = self.package_revoked(file, &p) { return Err(why); }
                if apps::SEALED.iter().any(|(n, _)| *n == m.name) { return Err(String::from("it is part of the system and is renewed with it")); }
            }
            What::System(_) => return Err(String::from("a system comes in pieces")),
            _ => self.delta_leads(&item, file)?,
        }
        self.make_room(&item)?;
        self.keep_update(name, file)?;
        Ok(format!("{} {} is here", item.name(), u::version_text(item.version())))
    }

    /// Whether a delta makes a good package out of the one that is here.
    fn delta_leads(&mut self, item: &Item, file: &[u8]) -> Result<(), String> {
        let What::Delta { name, from, to } = &item.what else { return Err(String::from("it is no delta")) };
        let key = self.host.signing_key().ok_or("no signing key on this host")?;
        let mut why = String::from("the version it starts from is not here");
        for b in self.installed_bundles().into_iter().filter(|b| b.m.name == *name && b.m.version == *from) {
            let c = if b.scope == apps::Scope::User { self.cred() } else { Cred::KERNEL };
            let Ok(old) = self.fs.read_file(&c, &format!("{}/Contents/package", b.path)) else { continue };
            let made = match apppkg::delta::apply(&old, file) { Ok(v) => v, Err(e) => { why = String::from(e); continue; } };
            let p = apppkg::open(&key, &made)?;
            if p.manifest.name != *name || p.manifest.version != *to { return Err(String::from("it makes another package than the list says")); }
            return match self.package_revoked(&made, &p) { Some(w) => Err(w), None => Ok(()) };
        }
        Err(why)
    }

    fn take_list(&mut self, file: &[u8]) -> Result<String, String> {
        let server = self.host.update_server().ok_or("no server is set")?;
        let day = self.today().ok_or("the date is not known")?;
        let list = u::open(&self.host.signing_key().ok_or("no signing key on this host")?, file, day)?;
        let (from, seen, _, _) = self.update_state();
        list.fresh(day, if from == server { seen } else { 0 })?;
        // Persist the generation floor and exact digest before publishing the signed list.
        // A reset between writes must fail closed and retry, not accept the previous list.
        let digest = aurora_crypto::hex(&aurora_crypto::sha256(&[file]));
        let record = |checked| format!("server {}\ngeneration {}\nchecked {}\ndigest {}\n", server, list.generation, checked, digest);
        self.updates.list = None;
        self.updates.list_context = None;
        self.keep_update("state", record(0).as_bytes())?;
        self.keep_update(u::LIST_FILE, file)?;
        let now = self.host.epoch();
        self.keep_update("state", record(now).as_bytes())?;
        let (g, n) = (list.generation, list.items.iter().filter(|i| matches!(i.what, What::Package(_))).count());
        let systems = match list.items.iter().filter(|i| matches!(i.what, What::System(_))).count() { 0 => String::new(), k => format!(", {} system{}", k, if k == 1 { "" } else { "s" }) };
        self.updates.list_context = self.host.signing_key().map(|key| (server.clone(), day, key));
        self.updates.list = Some(Some(list));
        self.updates.changed = true;
        Ok(format!("list {} from {}, {} package{}{}", g, server, n, if n == 1 { "" } else { "s" }, systems))
    }

    pub(crate) fn keep_update(&mut self, name: &str, file: &[u8]) -> Result<(), String> {
        let path = format!("{}/{}", DIR, name);
        if self.fs.stat(&Cred::KERNEL, &path).is_ok() { self.fs.write_file(&Cred::KERNEL, &path, file, false) }
        else { self.fs.root.provision_file(&path, aurafs::SYSTEM_UID, Sphere::System, NodeKind::File, file) }.map_err(|e| e.as_str().to_string())
    }

    /// Drops what `item` replaces: older versions of its program, and deltas to them. Then there has to be room for it.
    fn make_room(&mut self, item: &Item) -> Result<(), String> {
        let mut used = 0;
        for l in self.fs.list(&Cred::KERNEL, DIR).unwrap_or_default() {
            let path = format!("{}/{}", DIR, l.name);
            let old = if l.name.ends_with(".aap") || l.name.ends_with(".aad") {
                match self.fs.read_file(&Cred::KERNEL, &path) {
                    Ok(b) => match (apppkg::peek(&b), apppkg::delta::header(&b)) { (Ok(m), _) => m.name == item.name() && m.version < item.version(), (_, Ok((h, _))) => h.name == item.name() && h.to < item.version(), _ => true },
                    Err(_) => false,
                }
            } else { false };
            if old { let _ = self.fs.remove_tree(&Cred::KERNEL, &path); } else { used += l.size; }
        }
        let (disk, block) = (self.fs.root.usage(), aurafs::BLOCK as u64);
        if used + item.size > ROOM || disk.free_blocks * block < item.size + u64::from(disk.blocks) * block / 10 { return Err(String::from("there is no room for it on the disk")); }
        Ok(())
    }

    // ---------------------------------------------------------------- programs that are only on the server

    /// What can be installed at all, from the catalogs or the server (the catalogs first), and what is installed.
    fn offered(&mut self) -> (Vec<Avail>, Vec<String>) {
        let have = self.installed_names();
        let mut avail: Vec<Avail> = self.catalog().into_iter().map(|e| Avail { name: e.m.name, version: e.m.version, requires: e.m.requires }).collect();
        let here = avail.len();
        for i in self.update_list().map_or(&[][..], |l| &l.items) {
            let What::Package(m) = &i.what else { continue };
            let new = Avail { name: m.name.clone(), version: m.version, requires: m.requires.clone() };
            match avail.iter().position(|a| a.name == m.name) {
                None => avail.push(new),
                Some(k) if k >= here && avail[k].version < m.version => avail[k] = new,
                Some(_) => {}
            }
        }
        (avail, have)
    }

    /// `name`, if the server has what no catalog has, and how much has to be fetched for it. None: the server does not help.
    fn on_server(&mut self, name: &str, (avail, have): &(Vec<Avail>, Vec<String>), here: &[String]) -> Option<(Item, u64)> {
        let order = apppkg::install_order(name, avail, have).ok()?;
        let list = self.update_list()?;
        let bytes = order.iter().filter(|n| !here.contains(n)).map(|n| list.newest(n).map_or(0, |i| i.size)).sum();
        list.newest(name).cloned().map(|i| (i, bytes))
    }

    fn catalog_names(&mut self) -> Vec<String> { self.catalog().into_iter().map(|e| e.m.name).collect() }

    /// Rows for Software of the programs that are on the server only: neither installed nor in a catalog.
    pub(crate) fn rows_on_server(&mut self, here: &[PkgRow]) -> Vec<PkgRow> {
        let Some(server) = self.host.update_server() else { return Vec::new() };
        let me = self.me.uid;
        let mut names: Vec<String> = self.update_list().map(|l| l.items.iter().filter(|i| matches!(i.what, What::Package(_))).map(|i| String::from(i.name())).collect()).unwrap_or_default();
        names.sort();
        names.dedup();
        names.retain(|n| !here.iter().any(|r| r.name == *n));
        if names.is_empty() { return Vec::new(); }
        let (offered, catalog) = (self.offered(), self.catalog_names());
        names.into_iter().filter_map(|n| {
            let (item, away) = self.on_server(&n, &offered, &catalog)?;
            let What::Package(m) = &item.what else { return None };
            let coming = self.updates.asked.iter().any(|a| a.name == n && a.uid == me);
            Some(PkgRow { away, coming, ..Self::row_of(m, &u::host(&server), None, "", String::new()) })
        }).collect()
    }

    /// Installs `name` from the catalogs, or has it fetched from the server first: then it is installed once it is here.
    pub fn install_or_fetch(&mut self, name: &str, system: bool) -> Result<String, String> {
        if name == sysupdate::NAME { return self.install_system(); }
        let why = match self.install_from_catalog(name, system) { Ok(m) => return Ok(m), Err(e) => e };
        // What a catalog has did not go in for a reason of its own.
        if self.can_install(name) { return Err(why); }
        let (offered, catalog) = (self.offered(), self.catalog_names());
        let Some((item, bytes)) = self.on_server(name, &offered, &catalog) else { return Err(why) };
        let tool = matches!(&item.what, What::Package(m) if m.kind == apppkg::Kind::Tool);
        if (system || tool) && !self.me.admin { return Err(String::from(if tool { "only the admin can install command-line tools" } else { "only the admin can install for everyone" })); }
        self.host.updates_ready()?;
        let ask = Asked { name: String::from(name), uid: self.me.uid, system };
        if !self.updates.asked.contains(&ask) {
            if self.updates.asked.len() >= ASKED_MAX { return Err(String::from("too much is being fetched already; try again when some of it is here")); }
            self.updates.asked.push(ask);
        }
        self.updates.changed = true;
        Ok(format!("{} {} is being fetched ({}); it is installed when it is here", name, u::version_text(item.version()), human(bytes)))
    }

    fn installed_names(&mut self) -> Vec<String> { self.installed_bundles().into_iter().map(|b| b.m.name).collect() }

    fn can_install(&mut self, name: &str) -> bool {
        let have = self.installed_names();
        let avail: Vec<Avail> = self.catalog().into_iter().map(|e| Avail { name: e.m.name, version: e.m.version, requires: e.m.requires }).collect();
        apppkg::install_order(name, &avail, &have).is_ok()
    }

    /// The daemon is done for now, and `why` says what went wrong: installs what was asked for and is here, and says what
    /// came of it. What a person asked for who is not there now is only told in the package history.
    pub fn finish_asked(&mut self, why: &str) -> Vec<Note> {
        let mut notes = Vec::new();
        for a in core::mem::take(&mut self.updates.asked) {
            // Left for when they are back: their folder may be locked.
            if a.uid != self.me.uid { if self.accounts.iter().any(|x| x.uid == a.uid) { self.updates.asked.push(a); } continue; }
            let r = if self.can_install(&a.name) { self.install_from_catalog(&a.name, a.system) } else { Err(if why.is_empty() { String::from("the server does not have it any more") } else { String::from(why) }) };
            self.updates.changed = true;
            notes.push(match r { Ok(m) => (String::from("Installed"), m, false), Err(e) => (format!("{} not installed", a.name), e, true) });
        }
        notes
    }

    /// Programs of this person, and of everyone, that a catalog has a newer version of: name and version.
    pub fn updates_waiting(&mut self) -> Vec<(String, String)> {
        self.software_rows().into_iter().filter(|r| r.update).map(|r| (r.title, r.version)).collect()
    }

    /// Who is written down as the one who installs, and whether that may be for everyone.
    pub(crate) fn by(&self) -> &str { if self.updates.acting { "by itself" } else { &self.me.name } }
    pub(crate) fn may_renew(&self) -> bool { self.me.admin || self.updates.acting }

    /// Installs what the server brought without anybody asking, as far as an administrator allowed it: programs for everyone,
    /// and those of whoever is signed in. Only from the server, and only what its list still has: what was withdrawn stays
    /// where it is. A program that runs keeps its version until it does not, one that somebody went back from stays there until
    /// there is a newer one than that, and nothing comes along that is not installed yet.
    pub fn install_unasked(&mut self) -> Unasked {
        let mut out = Unasked::default();
        let what = self.host.auto_update();
        let Some(list) = self.update_list().filter(|_| what != Auto::Off).cloned() else { return out };
        if self.require_update_revocations().is_err() { return out; }
        let dirs = [String::from(DIR)];
        let (cat, deltas) = (self.catalog_in_list(&dirs, Some(&list)), self.deltas_in_list(&dirs, Some(&list)));
        let mut done = Vec::new();
        let mut wrong = Vec::new();
        for b in self.installed_bundles() {
            let Some(way) = Self::newer(&b, &cat, &deltas) else { continue };
            let (to, title) = (way.0, if b.m.title.is_empty() { b.m.name.clone() } else { b.m.title.clone() });
            if !list.items.iter().any(|i| i.name() == b.m.name && i.version() == to) { continue; }
            if apppkg::parse_version(&self.kept_version(&b)).is_some_and(|v| v >= to) { continue; }
            if self.host.runs(&b.m.name) { out.busy.push(b.m.name.clone()); continue; }
            self.updates.acting = true;
            let r = self.renew(&b, way, false);
            self.updates.acting = false;
            match r {
                Ok((now, how)) => { out.lines.push((format!("{} {} -> {} by itself, {}", b.m.name, b.m.version_text(), now, how), true)); done.push(format!("{} {}", title, now)); }
                Err(e) => wrong.push((title, b.m.name.clone(), to, e)),
            }
        }
        if !done.is_empty() { out.notes.push((String::from("Updated"), few(&done), false)); }
        if what == Auto::All {
            if let Some((generation, version)) = self.system_unasked(&list) {
                self.updates.acting = true;
                let r = self.install_system();
                self.updates.acting = false;
                match r {
                    Ok(m) => { out.lines.push((m.clone(), true)); out.notes.push((String::from("Installed"), m, false)); }
                    Err(e) => wrong.push((String::from(u::SYSTEM_NAME), format!("system generation {}", generation), version, e)),
                }
            }
        }
        for (title, name, to, e) in wrong {
            if self.updates.told.contains(&(name.clone(), to)) { continue; }
            out.lines.push((format!("{} {} not installed: {}", name, u::version_text(to), e), false));
            out.notes.push((format!("{} {} not installed", title, u::version_text(to)), e, true));
            self.updates.told.push((name, to));
        }
        out
    }

    /// `pkg check`: has the server asked now, and says what is known.
    pub(crate) fn check_call(&mut self, name: &str, r: &mut Run) {
        let asked = self.host.updates_check();
        r.lines.push(format!("{}Updates", style::HEAD));
        r.lines.push(format!("  server   {}", self.host.update_server().as_deref().unwrap_or("none")));
        if let Some(n) = self.update_note() {
            r.lines.push(format!("  state    {}", n.state));
            let d = self.host.updates_status();
            if asked.is_err() && d.running && d.what.is_empty() && d.next_min > 0 { r.lines.push(format!("  next     in {} min", d.next_min)); }
        }
        let line = self.system_line();
        r.lines.push(format!("  system   {}", line));
        r.lines.push(format!("  install  {}", match self.host.auto_update() {
            Auto::Off => "when somebody asks for it",
            Auto::Programs => "programs by themselves, while nobody uses them",
            Auto::All => "all by itself: programs while nobody uses them, the system at the next restart",
        }));
        match asked { Ok(()) => r.lines.push(format!("{}the server is asked; what is new for this computer is fetched, and `pkg update` installs it", style::OK)), Err(e) => r.lines.push(err(name, e)) }
    }

    /// Installs a revocation list if it is signed and newer than the one in force.
    pub(crate) fn install_revocation(&mut self, signed: &[u8]) -> Result<String, String> { self.install_revocation_from(signed, None) }

    fn install_revocation_from(&mut self, signed: &[u8], expected: Option<u64>) -> Result<String, String> {
        let r = self.open_revocation(signed)?;
        if expected.is_some_and(|g| g != r.generation) { return Err(String::from("the revocation generation does not match the signed update list")); }
        if let Some(old) = &self.revocation {
            if r.generation <= old.generation { return Err(format!("this list is generation {}; generation {} is installed, and lists only move forward", r.generation, old.generation)); }
        }
        let file = revoke::FILE;
        if self.fs.root.stat(&Cred::KERNEL, file).is_ok() { self.fs.root.write_file(&Cred::KERNEL, file, signed, false) }
        else { self.fs.root.provision_file(file, aurafs::SYSTEM_UID, Sphere::System, NodeKind::File, signed) }.map_err(|e| e.as_str().to_string())?;
        self.fs.root.sync().map_err(|e| e.as_str().to_string())?;
        self.host.revocation_changed(signed);
        let msg = format!("revocation list generation {} installed: {} image(s), {} package rule(s), {} developer(s)", r.generation, r.images.len(), r.packages.len(), r.developers.len());
        self.revocation = Some(r);
        self.updates.changed = true;
        self.audit(None, &msg);
        Ok(msg)
    }
}

/// The first of them, and how many more there are.
fn few(all: &[String]) -> String {
    const NAMED: usize = 4;
    let mut t = all[..all.len().min(NAMED)].join(", ");
    if all.len() > NAMED { t.push_str(&format!(" and {} more", all.len() - NAMED)); }
    t
}

/// How long ago something was, in words.
fn ago(s: u64) -> String {
    match s { 0..60 => String::from("just now"), 60..5400 => format!("{} min ago", s / 60), 5400..172_800 => format!("{} hours ago", (s + 1800) / 3600), _ => format!("{} days ago", s / 86_400) }
}
