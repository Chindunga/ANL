//! First-boot provisioning: a Linux-style hierarchy (FHS) with Aurora's
//! additions (`/public`, `/apps`) and one administrator on normal media.
use alloc::string::String;
#[cfg(any(test, feature = "test-accounts"))]
use crate::users::{format_users, Account};
#[cfg(any(test, feature = "test-accounts"))]
use alloc::vec;
use crate::apps;
use aurafs::{AuraFs, BlockDevice, NodeKind, Result, Sphere};

pub const USERS: &str = "/etc/aura/users";
pub const PENDING: &str = "aurora-enrollment-v1 ";
const PENDING_RECOVERY: &str = "aurora-enrollment-v2 ";

#[derive(Clone, Copy)]
pub struct PendingEnrollment {
    pub(crate) setup: [u8; 32],
    pub(crate) recovery: Option<[u8; 32]>,
}

impl PendingEnrollment {
    pub fn from_verifiers(setup: [u8; 32], recovery: Option<[u8; 32]>) -> Option<Self> {
        if setup == [0; 32] || recovery.is_some_and(|r| r == [0; 32] || r == setup) { return None; }
        Some(Self { setup, recovery })
    }

    pub(crate) fn parse(body: &str) -> Option<Self> {
        let body = body.strip_suffix('\n')?;
        if let Some(v) = body.strip_prefix(PENDING) {
            return Self::from_verifiers(aurora_crypto::unhex_n::<32>(v)?, None);
        }
        let (s, r) = body.strip_prefix(PENDING_RECOVERY)?.split_once(' ')?;
        Self::from_verifiers(aurora_crypto::unhex_n::<32>(s)?, Some(aurora_crypto::unhex_n::<32>(r)?))
    }

    pub(crate) fn encode(&self) -> String {
        let s = aurora_crypto::hex(&self.setup);
        match self.recovery {
            None => alloc::format!("{}{}\n", PENDING, s),
            Some(r) => alloc::format!("{}{} {}\n", PENDING_RECOVERY, s, aurora_crypto::hex(&r)),
        }
    }
}

#[cfg(any(test, feature = "test-accounts"))]
fn fixture_accounts() -> (alloc::vec::Vec<Account>, alloc::vec::Vec<(u32, [u8; 32])>) {
    let (admin, ak) = Account::create(0, "admin", true, "0000", "/root", None);
    let to = admin.vault.as_ref().and_then(|v| v.admin_public);
    let (alice, a) = Account::create(1000, "alice", false, "1111", "/home/alice", to);
    let (bob, b) = Account::create(1001, "bob", false, "2222", "/home/bob", to);
    (vec![admin, alice, bob], vec![(0, ak), (1000, a), (1001, b)])
}

pub fn populate<D: BlockDevice>(fs: &mut AuraFs<D>, pending: Option<PendingEnrollment>) -> Result<()> {
    populate_with(fs, false)?;
    if let Some(p) = pending {
        fs.provision_file(USERS, aurafs::SYSTEM_UID, Sphere::Private, NodeKind::File, p.encode().as_bytes())?;
        fs.sync()?;
    }
    Ok(())
}

/// Deliberately weak disposable fixtures for multi-user regression testing.
#[cfg(any(test, feature = "test-accounts"))]
pub fn populate_fixture<D: BlockDevice>(fs: &mut AuraFs<D>) -> Result<()> {
    populate_with(fs, true)?;
    let (accounts, keys) = fixture_accounts();
    fs.provision_file(USERS, aurafs::SYSTEM_UID, Sphere::Private, NodeKind::File, format_users(&accounts).as_bytes())?;
    fs.commit()?;
    for (uid, k) in keys { fs.unlock(uid, k); fs.encrypt_owned(uid)?; }
    fs.lock_all();
    Ok(())
}

/// The app folders (idempotent, so disks formatted by older builds gain them at boot):
/// `/System/Applications` holds sealed built-in bundles, `/Applications` and `/opt/aura`
/// the installed ones, `/System/Library/Packages` the catalog shipped with the system.
pub fn ensure_layout<D: BlockDevice>(fs: &mut AuraFs<D>) -> Result<()> {
    let k = aurafs::Cred::KERNEL;
    for p in LAYOUT {
        if fs.stat(&k, p).is_err() { fs.provision_dir(p, 0, Sphere::System)?; }
    }
    // WireGuard configurations hold private keys: a private folder of the admin's, so nobody else reads them.
    if fs.stat(&k, crate::VPN_DIR).is_err() { fs.provision_dir(crate::VPN_DIR, 0, Sphere::Private)?; }
    for app in crate::apps::BUILT_IN {
        let mut b = String::from("/System/Applications/"); b.push_str(app); b.push_str(".app");
        for d in [b.clone(), b.clone() + "/Contents"] { if fs.stat(&k, &d).is_err() { fs.provision_dir(&d, 0, Sphere::System)?; } }
        let m = b + "/Contents/manifest";
        if fs.stat(&k, &m).is_err() {
            let mut body = String::from("name="); body.push_str(app); body.push_str("\nkind=builtin\n");
            fs.provision_file(&m, 0, Sphere::System, NodeKind::File, body.as_bytes())?;
        }
    }
    Ok(())
}

/// Whether folder `p` is on every disk from the start.
pub(crate) fn always(p: &str) -> bool { FOLDERS.iter().any(|f| f.0 == p) }

/// Writes a file that comes with the system, which everybody may read. One that is there but not the system's any more (a
/// repair could not tell whose it is) is replaced.
pub fn put_file<D: BlockDevice>(fs: &mut AuraFs<D>, path: &str, data: &[u8]) -> Result<()> {
    let k = aurafs::Cred::KERNEL;
    match fs.stat(&k, path) {
        Ok(n) if n.kind == NodeKind::File && n.sphere == Sphere::System => return fs.write_file(&k, path, data, false),
        Ok(n) if n.kind == NodeKind::File => fs.remove(&k, path)?,
        _ => {}
    }
    fs.provision_file(path, 0, Sphere::System, NodeKind::File, data)
}

/// Puts a program that comes with the system in its bundle, `/System/Applications/<title>.app` (`apps::SEALED`), if it
/// is not there as it should be. Answers whether anything was written.
pub fn seal_app<D: BlockDevice>(fs: &mut AuraFs<D>, title: &str, package: &[u8]) -> Result<bool> {
    let k = aurafs::Cred::KERNEL;
    let mut dir = String::from("/System/Applications/"); dir.push_str(title); dir.push_str(".app");
    for d in [dir.clone(), dir.clone() + "/Contents"] { if fs.stat(&k, &d).is_err() { fs.provision_dir(&d, 0, Sphere::System)?; } }
    let n = if package.len() > 6 { u16::from_le_bytes([package[4], package[5]]) as usize } else { 0 };
    let manifest = package.get(6..6 + n).unwrap_or_default();
    let mut wrote = false;
    for (name, data) in [("/Contents/package", package), ("/Contents/manifest", manifest)] {
        let path = dir.clone() + name;
        if fs.stat(&k, &path).is_ok_and(|n| n.sphere == Sphere::System) && fs.read_file(&k, &path).is_ok_and(|had| had == data) { continue; }
        wrote = true;
        put_file(fs, &path, data)?;
    }
    Ok(wrote)
}

/// The folders of a new disk, all the administrator's.
const FOLDERS: &[(&str, Sphere)] = &[
    ("/bin", Sphere::System), ("/boot", Sphere::System), ("/dev", Sphere::System), ("/etc", Sphere::System), ("/etc/aura", Sphere::System),
    ("/usr", Sphere::System), ("/usr/share", Sphere::System), ("/var", Sphere::System), ("/var/log", Sphere::System),
    ("/home", Sphere::System), ("/root", Sphere::Private), ("/tmp", Sphere::Public), ("/public", Sphere::Public),
];
/// Those that [`ensure_layout`] adds.
const LAYOUT: &[&str] = &["/System", "/System/Applications", "/System/Library", "/System/Library/Packages", "/System/Library/Certificates", "/Library", "/Library/Packages",
    "/Library/Updates", "/Library/LaunchDaemons", "/Applications", "/opt", "/opt/aura"];

/// The folders that the system needs as they are here, whoever uses the machine: whose is known, the administrator's, and
/// who may see them.
pub fn folders() -> impl Iterator<Item = (String, Sphere)> {
    let own = apps::BUILT_IN.iter().flat_map(|a| [alloc::format!("/System/Applications/{a}.app"), alloc::format!("/System/Applications/{a}.app/Contents")]);
    FOLDERS.iter().map(|&(p, s)| (String::from(p), s)).chain(LAYOUT.iter().map(|&p| (String::from(p), Sphere::System)))
        .chain([(String::from(crate::VPN_DIR), Sphere::Private)]).chain(own.map(|p| (p, Sphere::System)))
}

fn populate_with<D: BlockDevice>(fs: &mut AuraFs<D>, fixtures: bool) -> Result<()> {
    use NodeKind::*;
    use Sphere::*;
    const A: u32 = 1000;
    const B: u32 = 1001;
    for (p, o, s) in FOLDERS.iter().map(|&(p, s)| (p, 0, s)).chain([
        ("/public/Reports", 0, Public), ("/public/Team", 0, Public),
        ("/home/alice", A, Private), ("/home/alice/Documents", A, Private), ("/home/alice/Downloads", A, Private),
        ("/home/alice/Pictures", A, Private), ("/home/alice/Projects", A, Private), ("/home/alice/Projects/aurora-os", A, Private),
        ("/home/bob", B, Private), ("/home/bob/Pictures", B, Private),
    ]) {
        if o == 0 || fixtures { fs.provision_dir(p, o, s)?; }
    }
    let files: &[(&str, u32, Sphere, &str)] = &[
        ("/etc/hostname", 0, System, "aurora\n"),
        ("/etc/os-release", 0, System, "NAME=AuroraOS\nVERSION=0.9.0 (Lumen)\nID=aurora\nFS=aurafs\n"),
        ("/etc/motd", 0, System, "Welcome to AuroraOS. Type `calls` to list every command.\n"),
        ("/home/alice/notes.md", A, Private, "# Notes\n\n- Ship AuraFS persistence test\n- Window manager: drag, focus, close\n- Shell: numbered call list\n\nRemember: Public files are readable by everyone; your home is yours alone.\n"),
        ("/home/alice/todo.txt", A, Private, "1. review Q3 report draft\n2. share roadmap with the team\n3. back up Pictures\n"),
        ("/home/alice/budget.csv", A, Private, "item,amount\nhardware,1200\nhosting,90\ncoffee,45\n"),
        ("/home/alice/private.txt", A, Private, "Only alice (and the admin) can read this.\n"),
        ("/home/alice/Documents/report.txt", A, Private, "Quarterly report\n\nRevenue grew in every region. Details in the Q3 draft.\n"),
        ("/home/alice/Documents/Q3 report draft.md", A, Private, "# Q3 report (draft)\n\nSummary, numbers and next steps.\n"),
        ("/home/alice/Projects/aurora-os/README.md", A, Private, "AuroraOS: Rust microkernel desktop.\n"),
        ("/home/bob/report-final.txt", B, Private, "Bob's final report. Private to bob.\n"),
        ("/home/bob/diary.txt", B, Private, "Dear diary, nobody else can read this.\n"),
        ("/root/audit report.txt", 0, Private, "Admin audit: all homes isolated, one admin account.\n"),
        ("/public/welcome.txt", 0, Public, "Welcome to the Public folder.\nEveryone can read files here; each person edits only their own.\n"),
        ("/public/Reports/Annual report 2026.md", 0, Public, "# Annual report 2026\n\nPublished for every account on this machine.\n"),
        ("/public/Team/roadmap.md", 0, Public, "# Roadmap\n\n1. AuraFS on disk  (done)\n2. Mouse + windows  (done)\n3. Scheduler and user mode\n4. Networking\n"),
    ];
    for (p, o, s, body) in files {
        if fixtures || (*o == 0 && *s != Private) { fs.provision_file(p, *o, *s, File, body.as_bytes())?; }
    }
    ensure_layout(fs)?;
    fs.provision_file("/var/log/boot.log", 0, System, File, b"")?;
    fs.commit()
}
