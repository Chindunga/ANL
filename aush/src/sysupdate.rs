//! New versions of the system itself: from the server into the slot that is not in use.
//!
//! The boot partition holds two systems, slot A and slot B, and the boot selector starts one of them
//! (docs/BOOT-RECOVERY.md). `updaterd` brings a newer one in pieces, and they go straight into the other slot: that file is
//! as long as all of `/Library/Updates` may be on a small disk. The slot's manifest is taken away first and the new one is put
//! beside it (`vfs::SLOT_NEXT`), so that nothing starts it, however far this got when the power went. A person installs it: that puts the
//! manifest where the selector looks, which then tries the system once and keeps it only if it runs well.
//!
//! Nothing here is believed: the manifest has to be signed by the key that the selector told us it trusts, and what was
//! written has to have the digest it names. The selector checks both again.
use super::*;
use apppkg::updates::{self as u, What};
use aurora_crypto::update::{self, BootInfo, Compat, Header, Other, Slot};
use aurora_gfx::provider::PkgRow;

/// What the system is called in `pkg`.
pub const NAME: &str = "system";
/// Which version lies in the other slot: its generation, and what the list called it.
const VERSION_FILE: &str = "system";
/// The generation of a system that an administrator took back before it was started (`keep_system`): only a person installs it.
const HELD_FILE: &str = "held";

#[derive(Default)]
pub struct State {
    /// What lies in the other slot, once it was looked at.
    stage: Option<Stage>,
    copy: Option<Copying>,
    /// How many volumes there were at the last look: the boot partition may be mounted late.
    mounts: usize,
    /// Whether a person was told how the last start went.
    told: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    /// Nothing that could be started, now or later.
    Free,
    /// A newer system is there, and nobody installed it yet.
    Here(Header),
    /// It starts next.
    Installed(Header),
}

struct Copying { name: String, head: Header, manifest: Vec<u8>, version: u::Version, at: u64, sum: Sha256 }

fn files(s: Slot) -> (&'static str, &'static str) { match s { Slot::A => ("a.efi", "a.man"), Slot::B => ("b.efi", "b.man") } }

/// What this system is, as a manifest has it.
fn mine() -> Compat { Compat { abi_major: 1, abi_minor: sysabi::ABI_MINOR as u16, fs_min: aurafs::OLDEST_VERSION as u16, fs_max: aurafs::VERSION as u16 } }

/// Whether a system with this manifest can follow the one that runs.
fn fits(info: &BootInfo, manifest: &[u8]) -> Result<Header, String> {
    update::verify_header(&info.key, manifest).map_err(|_| "its manifest is not signed by the key this computer trusts")?;
    let h = update::read_header(manifest).map_err(|_| "its manifest cannot be read")?;
    let (had, reach) = info.reach();
    if h.generation <= had { return Err(String::from("this computer had it, or a newer one, already")); }
    if h.generation > reach { return Err(String::from("it is too far ahead of the system that is here; the versions between come first")); }
    if h.size > u::SYSTEM_MAX { return Err(String::from("it is too large")); }
    update::compatible(Some(mine()), h.compat)?;
    Ok(h)
}

impl<D: BlockDevice, H: Host> Session<D, H> {
    /// What the selector said, if new systems can be taken now: not while this one is on trial, because the other slot is
    /// the way back.
    fn slots_open(&mut self) -> Option<BootInfo> { self.host.boot_info().filter(|i| !i.trial && self.fs.slots_free().is_ok()) }

    /// Whether the boot partition may have come or gone, for `updates_changed`.
    pub(crate) fn slots_moved(&mut self) -> bool {
        let n = self.fs.mounts.len();
        core::mem::replace(&mut self.system.mounts, n) != n && self.host.boot_info().is_some()
    }

    fn stage(&mut self) -> Option<(BootInfo, Stage)> {
        let info = self.slots_open()?;
        if let Some(s) = self.system.stage { return Some((info, s)); }
        let (efi, man) = files(info.slot.other());
        let image = self.fs.slot(efi).map_or(0, |f| f.0);
        let mut there = |name: &str| self.fs.slot(name).ok().and_then(|(_, m)| fits(&info, &m).ok()).filter(|h| h.size == image);
        // The selector found something else beside a manifest than it names: that one is of no use.
        let stage = match (there(man).filter(|_| info.other != Other::Damaged), there(vfs::SLOT_NEXT)) { (Some(h), _) => Stage::Installed(h), (_, Some(h)) => Stage::Here(h), _ => Stage::Free };
        if stage == Stage::Free { let _ = self.fs.write_slot(vfs::SLOT_NEXT, None, false); }
        self.system.stage = Some(stage);
        Some((info, stage))
    }

    /// For the daemon: the newest system that was here, and the last one that can follow it. `None`: none can be taken now.
    pub(crate) fn system_reach(&mut self) -> Option<(u64, u64)> {
        let (info, stage) = self.stage()?;
        let (had, reach) = info.reach();
        match stage { Stage::Free => Some((had, reach)), Stage::Here(h) => Some((h.generation, reach)), Stage::Installed(_) => None }
    }

    /// Takes a piece of a system the list names. Answers what it is once all of it is here.
    pub fn take_system(&mut self, name: &str, at: u64, total: u64, piece: &[u8]) -> Result<Option<String>, String> {
        let r = self.take_piece(name, at, total, piece);
        if r.is_err() && self.system.copy.take().is_some() {
            // What is there of it is of no use to anyone.
            if let Some(info) = self.slots_open() { let _ = self.fs.write_slot(files(info.slot.other()).0, None, false); }
        }
        r
    }

    fn take_piece(&mut self, name: &str, at: u64, total: u64, piece: &[u8]) -> Result<Option<String>, String> {
        self.require_update_revocations()?;
        let (info, stage) = self.stage().ok_or("new systems cannot be taken now")?;
        let (efi, man) = files(info.slot.other());
        let text = |e: FsError| if e == FsError::NoSpace { String::from("there is no room for it on the boot partition") } else { format!("the boot partition: {}", e.as_str()) };
        if at > total || piece.is_empty() || piece.len() as u64 > total - at { return Err(String::from("its pieces do not come in order")); }
        if at == 0 {
            if matches!(stage, Stage::Installed(_)) { return Err(String::from("another one is installed and starts next")); }
            let item = self.update_list().and_then(|l| l.items.iter().find(|i| i.file() == name && i.size == total)).cloned().ok_or("the list does not name this system")?;
            let What::System(s) = item.what else { return Err(String::from("it is no system")) };
            let head = fits(&info, &s.manifest)?;
            if head.size != total { return Err(String::from("it is not as long as its manifest says")); }
            if self.revocation.as_ref().is_some_and(|r| r.images.iter().any(|(d, _)| *d == head.digest)) { return Err(String::from("it was revoked")); }
            // First what could start it, then what it starts.
            for f in [vfs::SLOT_NEXT, man, efi] { self.fs.write_slot(f, None, false).map_err(text)?; }
            self.system.stage = Some(Stage::Free);
            // A little is left for what the selector writes there.
            if self.fs.slots_free().map_err(text)? < total + (256 << 10) { return Err(text(FsError::NoSpace)); }
            self.system.copy = Some(Copying { name: name.into(), head, manifest: s.manifest, version: s.version, at: 0, sum: Sha256::new() });
        }
        let c = self.system.copy.as_mut().filter(|c| c.name == name && c.at == at && c.head.size == total).ok_or("its pieces do not come in order")?;
        c.sum.update(piece);
        c.at += piece.len() as u64;
        self.fs.write_slot(efi, Some(piece), at > 0).map_err(text)?;
        let Some(c) = self.system.copy.take_if(|c| c.at == total) else { return Ok(None) };
        if <[u8; 32]>::from(c.sum.finalize()) != c.head.digest { self.system.copy = None; let _ = self.fs.write_slot(efi, None, false); return Err(String::from("it is not the one its manifest names")); }
        if let Err(e) = self.check_slot_image(efi, &c.head) { let _ = self.fs.write_slot(efi, None, false); return Err(e); }
        self.keep_update(VERSION_FILE, format!("{} {}\n", c.head.generation, u::version_text(c.version)).as_bytes())?;
        self.fs.write_slot(vfs::SLOT_NEXT, Some(&c.manifest), false).map_err(text)?;
        self.system.stage = Some(Stage::Here(c.head));
        self.updates.changed = true;
        Ok(Some(format!("{} {} (generation {}) is here, in slot {:?}", u::SYSTEM_NAME, u::version_text(c.version), c.head.generation, info.slot.other())))
    }

    /// Hash bytes actually persisted on the bound boot partition, not just the received stream.
    fn check_slot_image(&mut self, name: &str, head: &Header) -> Result<(), String> {
        let mut sum = Sha256::new();
        self.fs.visit_slot_image(name, head.size, |bytes| { sum.update(bytes); })
            .map_err(|e| format!("the boot image could not be read back: {}", e.as_str()))?;
        if <[u8; 32]>::from(sum.finalize()) != head.digest { return Err(String::from("the stored boot image does not match its signed manifest")); }
        Ok(())
    }

    /// What people call the system of this generation: as it was called when it came, or as the list has it.
    fn system_version(&mut self, generation: u64) -> String {
        let t = self.fs.read_file(&Cred::KERNEL, &format!("{}/{}", updates::DIR, VERSION_FILE)).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
        let v = t.trim().split_once(' ').filter(|(g, _)| g.parse() == Ok(generation)).and_then(|(_, v)| apppkg::parse_version(v));
        v.or_else(|| self.update_list()?.items.iter().find_map(|i| if let What::System(s) = &i.what { (s.generation == generation).then_some(s.version) } else { None })).map_or(format!("no. {}", generation), u::version_text)
    }

    /// Has the system that is here start next.
    pub fn install_system(&mut self) -> Result<String, String> {
        let (info, h) = match self.stage() {
            None => return Err(self.no_slots()),
            Some((_, Stage::Free)) => return Err(String::from("there is no newer system here")),
            Some((_, Stage::Installed(h))) => { let v = self.system_version(h.generation); return Err(format!("{} {} starts at the next restart already", u::SYSTEM_NAME, v)); }
            Some((i, Stage::Here(h))) => (i, h),
        };
        if !self.may_renew() { return Err(String::from("only the admin can renew the system")); }
        self.require_update_revocations()?;
        let (efi, man) = files(info.slot.other());
        let v = self.system_version(h.generation);
        // It may have been revoked, or damaged, since it came.
        let r = self.fs.slot(vfs::SLOT_NEXT).map_err(|e| e.as_str().to_string()).and_then(|(_, m)| if fits(&info, &m)? == h { Ok(m) } else { Err(String::from("its manifest was changed")) });
        let revoked = self.revocation.as_ref().is_some_and(|r| r.images.iter().any(|(d, _)| *d == h.digest));
        let m = match r { Ok(m) if !revoked => m, r => { self.drop_system(); return Err(r.err().unwrap_or(String::from("it was revoked"))); } };
        if let Err(e) = self.check_slot_image(efi, &h) { self.drop_system(); return Err(e); }
        self.fs.write_slot(man, Some(&m), false).map_err(|e| format!("the boot partition: {}", e.as_str()))?;
        let _ = self.fs.write_slot(vfs::SLOT_NEXT, None, false);
        self.system.stage = Some(Stage::Installed(h));
        self.updates.changed = true;
        self.audit(None, &format!("system {} (generation {}) installed in slot {:?}; it starts next, on trial", v, h.generation, info.slot.other()));
        Ok(format!("{} {} starts at the next restart, on trial first: if it does not run well, the computer goes back to {}", u::SYSTEM_NAME, v, self.host.version()))
    }

    /// Takes that back: the system stays where it is, and nothing starts it.
    pub fn keep_system(&mut self) -> Result<String, String> {
        let Some((info, Stage::Installed(h))) = self.stage() else { return Err(String::from("no other system starts at the next restart")) };
        if !self.me.admin { return Err(String::from("only the admin can change which system starts")); }
        let (_, man) = files(info.slot.other());
        let text = |e: FsError| format!("the boot partition: {}", e.as_str());
        let (_, m) = self.fs.slot(man).map_err(text)?;
        if fits(&info, &m)? != h { return Err(String::from("its manifest was changed")); }
        // Record the hold before removing the bootable manifest: a power cut must not undo it.
        self.keep_update(HELD_FILE, format!("{}\n", h.generation).as_bytes())?;
        self.fs.write_slot(vfs::SLOT_NEXT, Some(&m), false).map_err(text)?;
        self.fs.write_slot(man, None, false).map_err(text)?;
        self.system.stage = Some(Stage::Here(h));
        self.updates.changed = true;
        self.audit(None, &format!("system generation {} does not start next any more", h.generation));
        Ok(format!("{} {} stays", u::SYSTEM_NAME, self.host.version()))
    }

    /// The system that may be installed without anybody asking: it is here, the list still has it, and nobody took it back.
    pub(crate) fn system_unasked(&mut self, list: &u::List) -> Option<(u64, u::Version)> {
        let (_, Stage::Here(h)) = self.stage()? else { return None };
        let held = self.fs.read_file(&Cred::KERNEL, &format!("{}/{}", updates::DIR, HELD_FILE)).ok();
        if held.is_some_and(|b| String::from_utf8_lossy(&b).trim().parse() == Ok(h.generation)) { return None; }
        list.items.iter().find_map(|i| if let What::System(s) = &i.what { (update::read_header(&s.manifest).ok() == Some(h)).then_some((h.generation, s.version)) } else { None })
    }

    fn drop_system(&mut self) {
        let Some(info) = self.slots_open() else { return };
        let (efi, man) = files(info.slot.other());
        for f in [vfs::SLOT_NEXT, man, efi] { let _ = self.fs.write_slot(f, None, false); }
        self.system.stage = Some(Stage::Free);
        self.updates.changed = true;
    }

    fn no_slots(&mut self) -> String {
        String::from(match self.host.boot_info() {
            None => "this computer starts without the boot selector; its system is renewed from the install medium",
            Some(i) if i.trial => "this system is on trial; others can come after the next restart",
            Some(_) => "the boot partition is not there",
        })
    }

    /// The system in Software and `pkg`: which one runs, and what comes next. `None` where it cannot be renewed from here.
    pub(crate) fn system_row(&mut self) -> Option<PkgRow> {
        let info = self.host.boot_info()?;
        let now = String::from(self.host.version());
        let mut r = PkgRow { name: String::from(NAME), title: String::from(u::SYSTEM_NAME), summary: String::from("The system itself."), version: now.clone(), installed: Some((now.clone(), true)),
            source: self.host.update_server().map_or(String::from("this computer"), |s| u::host(&s)), base: true, ..PkgRow::default() };
        let admin = self.me.admin;
        if info.trial { r.summary = String::from("This version is on trial. If it runs well, it is kept."); return Some(r); }
        match self.stage()?.1 {
            Stage::Free => if let Some(c) = &self.system.copy { r.summary = format!("Version {} is on its way.", u::version_text(c.version)); }
                else if let Other::Refused(g) = info.other { r.summary = format!("Version {} did not run well here, so {} was kept.", self.system_version(g), now); },
            Stage::Here(h) => {
                let v = self.system_version(h.generation);
                r.summary = format!("Version {} is ready{}", v, if admin { "." } else { ". An administrator can install it." });
                if admin { (r.version, r.update) = (v, true); }
            }
            Stage::Installed(h) => {
                r.version = self.system_version(h.generation);
                r.summary = format!("Version {} starts at the next restart.", r.version);
                r.waits = true;
                if admin { r.previous = now; }
            }
        }
        Some(r)
    }

    /// What the last start came to, told once: a new system that is on trial, or one that was not kept.
    pub fn system_news(&mut self) -> Option<updates::Note> {
        let info = self.host.boot_info()?;
        if core::mem::replace(&mut self.system.told, true) { return None; }
        let now = String::from(self.host.version());
        if info.trial { return Some((format!("{} {} runs for the first time", u::SYSTEM_NAME, now), String::from("If it runs well, it is kept. Otherwise the computer goes back to the version before."), false)); }
        let Other::Refused(g) = info.other else { return None };
        info.fell_back.then(|| (format!("{} was not renewed", u::SYSTEM_NAME), format!("Version {} did not run well, so {} was kept.", self.system_version(g), now), true))
    }

    /// The system in `pkg check`.
    pub(crate) fn system_line(&mut self) -> String {
        match self.system_row() {
            Some(r) => format!("{} {}  {}", u::SYSTEM_NAME, self.host.version(), r.summary),
            None => self.no_slots(),
        }
    }
}
