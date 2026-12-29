//! App bundles, the package manager and per-app permissions.
//!
//! Every installed app is one self-contained folder, `<name>.app`:
//!
//! ```text
//! <name>.app/Contents/manifest    the manifest, verbatim
//!                    /package     the signed package; checked again at every launch
//!                    /receipt     who installed it, when, from where
//!                    /Resources/  files shipped with the app
//! ```
//!
//! Bundles live in `/Applications` (everyone), `~/Applications` (one user),
//! `/opt/aura` (command-line tools) and `/System/Applications` (built in, sealed; [`SEALED`] are bundles too).
//! An app keeps its data apart from the bundle in `~/Library/Application Support/<app>`
//! and `~/Library/Preferences/<app>`. Grant, policy and receipt files are written with
//! the kernel's credentials after an explicit check, so an app can never edit them.
use super::*;
use apppkg::{Avail, Kind, Manifest, Perms};
use aurora_gfx::provider::{AppFace, PermGroup, PermRow, PkgRow};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Scope { User, System, Tool, /** Part of the system, under `/System/Applications`. */ Sealed }

#[derive(Clone, Debug)]
pub struct Bundle { pub path: String, pub scope: Scope, pub m: Manifest }

/// A package file found in a catalog.
#[derive(Clone, Debug)]
pub struct Entry { pub file: String, pub m: Manifest, pub source: String, pub signer: String }

/// A newer version, its package, and a delta to it.
type Newer<'a> = (apppkg::updates::Version, Option<&'a Entry>, Option<&'a (apppkg::delta::Header, String)>);

/// Built-in apps that ship sealed under `/System/Applications`.
pub const BUILT_IN: [&str; 8] = ["Files", "Terminal", "Find", "Settings", "Notes", "Task Manager", "Player", "Software"];

/// Programs of their own that come sealed with the system: the name `run` knows, and what they are called. Each asks
/// for its permissions like an installed app. They are renewed with the system, never installed, changed or removed.
pub const SEALED: [(&str, &str); 3] = [("edit", "Text Editor"), ("pictures", "Pictures"), ("pdfview", "PDF Viewer")];

/// Packages of which the session remembers what they are called and look like.
const FACES: usize = 64;
/// One of them, as it was in this file (inode, size, and when it was made and changed).
pub(crate) struct FaceKept { path: String, stamp: (u32, u64, u64, u64), face: AppFace }

fn lib_dirs(home: &str) -> [String; 3] {
    [format!("{}/Library", home), format!("{}/Library/Application Support", home), format!("{}/Library/Preferences", home)]
}

impl<D: BlockDevice, H: Host> Session<D, H> {
    pub(crate) fn mkdirs(&mut self, c: &Cred, path: &str) -> Result<(), FsError> {
        let mut cur = String::new();
        for part in path.split('/').filter(|p| !p.is_empty()) {
            cur.push('/'); cur.push_str(part);
            if self.fs.stat(c, &cur).is_err() { self.fs.make_dir(c, &cur)?; }
        }
        Ok(())
    }

    /// `~/Applications` and `~/Library/...`, created when first needed.
    pub fn ensure_user_dirs(&mut self) {
        let (c, home) = (self.cred(), self.me.home.clone());
        let _ = self.mkdirs(&c, &format!("{}/Applications", home));
        for d in lib_dirs(&home) { let _ = self.mkdirs(&c, &d); }
    }

    /// Creates an app's own data folders, so it has somewhere to keep settings.
    pub fn ensure_app_data(&mut self, app: &str) {
        self.ensure_user_dirs();
        let (c, home) = (self.cred(), self.me.home.clone());
        let _ = self.mkdirs(&c, &apppkg::support_dir(&home, app));
        let _ = self.mkdirs(&c, &apppkg::prefs_dir(&home, app));
    }

    fn read_bundle(&mut self, c: &Cred, dir: &str, app: &str, scope: Scope) -> Option<Bundle> {
        let path = format!("{}/{}", dir, apppkg::bundle_name(app));
        let file = self.fs.read_file(c, &format!("{}/Contents/package", path)).ok()?;
        let key = self.host.signing_key()?;
        let m = apppkg::open(&key, &file).ok()?.manifest;
        (m.name == app).then_some(Bundle { path, scope, m })
    }

    /// Who signed the catalog package `app`, or the installed one: "AuroraOS" or a certified developer.
    fn bundle_signer(&mut self, b: &Bundle) -> String {
        let c = if b.scope == Scope::User { self.cred() } else { Cred::KERNEL };
        let (Some(key), Ok(file)) = (self.host.signing_key(), self.fs.read_file(&c, &format!("{}/Contents/package", b.path))) else { return String::new() };
        apppkg::open(&key, &file).map(|p| signer_text(&p)).unwrap_or_default()
    }

    fn signed_by(&mut self, app: &str) -> Option<String> {
        let key = self.host.signing_key()?;
        let file = match self.find_bundle(app) {
            Some(b) => { let c = if b.scope == Scope::User { self.cred() } else { Cred::KERNEL }; self.fs.read_file(&c, &format!("{}/Contents/package", b.path)).ok()? }
            None => { let e = self.catalog().into_iter().find(|e| e.m.name == app)?; let c = self.cred(); self.fs.read_file(&c, &e.file).ok()? }
        };
        let p = apppkg::open(&key, &file).ok()?;
        Some(match &p.developer { Some(d) => format!("{} (developer {}, certified by the AuroraOS build key)", d.display(), d.id), None => String::from("AuroraOS build key") })
    }

    /// The program sealed with the system that goes by this name, or is called that.
    fn sealed_bundle(&mut self, app: &str) -> Option<Bundle> {
        let (name, title) = SEALED.iter().find(|(n, t)| *n == app || t.eq_ignore_ascii_case(app))?;
        let path = format!("{}/{}.app", apppkg::SYSTEM_APPS, title);
        let file = self.fs.read_file(&Cred::KERNEL, &format!("{}/Contents/package", path)).ok()?;
        let m = apppkg::open(&self.host.signing_key()?, &file).ok()?.manifest;
        (m.name == *name).then_some(Bundle { path, scope: Scope::Sealed, m })
    }
    fn sealed_bundles(&mut self) -> Vec<Bundle> { SEALED.iter().filter_map(|(n, _)| self.sealed_bundle(n)).collect() }

    /// Starts an app with a window, for `file` if that is not empty. Answers why it did not start.
    pub fn start_app(&mut self, app: &str, file: &str) -> Result<(), String> {
        let args = [app, file];
        let r = self.call(RUN, if file.is_empty() { &args[..1] } else { &args });
        match r.lines.last() {
            Some(l) if l.starts_with(style::OK) => Ok(()),
            Some(l) => Err(style::strip(l).trim_start_matches("run: ").to_string()),
            None => Err(String::from("it did not start")),
        }
    }

    /// What the app `run` would start by this name (or one of the system's, by what it is called) is called, and its icon. A package
    /// is read once: after that it is asked for only whether it is still the same file.
    pub fn app_face(&mut self, app: &str) -> Option<AppFace> {
        if app.is_empty() || app.contains('/') { return None; }
        let sealed = SEALED.iter().find(|(n, t)| *n == app || t.eq_ignore_ascii_case(app)).map(|s| (String::from(apppkg::SYSTEM_APPS), s.1, Scope::Sealed));
        let user = format!("{}/Applications", self.me.home);
        let places = sealed.into_iter().chain([(user, app, Scope::User), (apppkg::APPS.to_string(), app, Scope::System), (apppkg::TOOLS.to_string(), app, Scope::Tool)]);
        for (dir, name, scope) in places.collect::<Vec<_>>() {
            let c = if scope == Scope::User { self.cred() } else { Cred::KERNEL };
            let path = format!("{}/{}/Contents/package", dir, apppkg::bundle_name(name));
            let Ok(st) = self.fs.stat(&c, &path) else { continue };
            let stamp = (st.ino, st.size, st.ctime, st.mtime);
            if let Some(k) = self.faces.iter().find(|k| k.path == path && k.stamp == stamp) { return Some(k.face.clone()); }
            let b = if scope == Scope::Sealed { self.sealed_bundle(app) } else { self.read_bundle(&c, &dir, app, scope) };
            let Some(Bundle { m, .. }) = b else { continue };
            let face = AppFace { title: if m.title.is_empty() { m.name.clone() } else { m.title }, name: m.name, icon: m.icon, opens: m.opens };
            self.faces.retain(|k| k.path != path);
            if self.faces.len() >= FACES { self.faces.remove(0); }
            self.faces.push(FaceKept { path, stamp, face: face.clone() });
            return Some(face);
        }
        None
    }

    /// The app that opens files with this ending, by its manifest's `opens`: one of yours first.
    pub fn opener(&mut self, ending: &str) -> Option<String> {
        // One that was installed for it comes before the system's own.
        let own = self.sealed_bundles();
        self.installed_bundles().into_iter().chain(own).find(|b| b.scope != Scope::Tool && b.m.opens.iter().any(|e| e == ending)).map(|b| b.m.name)
    }

    /// The bundle `run <app>` would start: one of the system's own, then yours, then those for everyone, then tools.
    pub fn find_bundle(&mut self, app: &str) -> Option<Bundle> {
        if app.is_empty() || app.contains('/') { return None; }
        if let Some(b) = self.sealed_bundle(app) { return Some(b); }
        let (c, home) = (self.cred(), self.me.home.clone());
        let user = format!("{}/Applications", home);
        let find = |s: &mut Self| s.read_bundle(&c, &user, app, Scope::User)
            .or_else(|| s.read_bundle(&Cred::KERNEL, apppkg::APPS, app, Scope::System))
            .or_else(|| s.read_bundle(&Cred::KERNEL, apppkg::TOOLS, app, Scope::Tool));
        if let Some(b) = find(self) { return Some(b); }
        // Not there: an install may have been cut off mid-swap. Finish or undo it, then look again.
        let mut notes = self.recover_installs(&user, &c);
        notes.extend(self.recover_installs(apppkg::APPS, &Cred::KERNEL));
        notes.extend(self.recover_installs(apppkg::TOOLS, &Cred::KERNEL));
        if notes.is_empty() { None } else { find(self) }
    }

    /// Every bundle you can run, yours first.
    pub fn installed_bundles(&mut self) -> Vec<Bundle> {
        let mut out = Vec::new();
        let home = self.me.home.clone();
        for (dir, scope) in [(format!("{}/Applications", home), Scope::User), (apppkg::APPS.to_string(), Scope::System), (apppkg::TOOLS.to_string(), Scope::Tool)] {
            let c = if scope == Scope::User { self.cred() } else { Cred::KERNEL };
            self.recover_installs(&dir, &c);
            for l in self.fs.list(&c, &dir).unwrap_or_default() {
                if let Some(app) = l.name.strip_suffix(".app") {
                    if let Some(b) = self.read_bundle(&c, &dir, app, scope) { out.push(b); }
                }
            }
        }
        out
    }

    pub fn app_manifest(&mut self, app: &str) -> Option<Manifest> { self.find_bundle(app).map(|b| b.m) }

    // ---------------------------------------------------------------- grants and policy

    pub fn app_grants(&mut self, uid: u32, app: &str) -> Perms {
        match self.fs.read_file(&Cred::KERNEL, &apppkg::grants_path(uid)) {
            Ok(t) => apppkg::granted(&String::from_utf8_lossy(&t), app),
            Err(_) => Perms::NONE,
        }
    }

    fn set_app_grants(&mut self, uid: u32, app: &str, p: Perms) -> Result<(), FsError> {
        let _ = self.mkdirs(&Cred::KERNEL, apppkg::GRANTS_DIR);
        let path = apppkg::grants_path(uid);
        let old = self.fs.read_file(&Cred::KERNEL, &path).map(|t| String::from_utf8_lossy(&t).into_owned()).unwrap_or_default();
        self.fs.write_file(&Cred::KERNEL, &path, apppkg::set_granted(&old, app, p).as_bytes(), false)
    }

    fn all_grants(&mut self) -> Vec<(String, String)> {
        let l = self.fs.list(&Cred::KERNEL, apppkg::GRANTS_DIR).unwrap_or_default();
        l.into_iter().filter_map(|x| {
            let t = self.fs.read_file(&Cred::KERNEL, &format!("{}/{}", apppkg::GRANTS_DIR, x.name)).ok()?;
            Some((x.name, String::from_utf8_lossy(&t).into_owned()))
        }).collect()
    }

    fn policy_text(&mut self) -> String {
        self.fs.read_file(&Cred::KERNEL, apppkg::POLICY).map(|t| String::from_utf8_lossy(&t).into_owned()).unwrap_or_default()
    }

    /// System-wide (allow, deny) for an app.
    pub fn app_policy(&mut self, app: &str) -> (Perms, Perms) { let t = self.policy_text(); apppkg::policy_of(&t, app) }

    /// What `uid` has allowed after system policy: (effective, blocked).
    pub fn app_access(&mut self, uid: u32, app: &str, declared: u16) -> (Perms, Perms) {
        let user = self.app_grants(uid, app);
        let (allow, deny) = self.app_policy(app);
        (apppkg::effective(Perms(declared), user, allow, deny), deny.and(Perms(declared)))
    }

    pub fn app_effective(&mut self, uid: u32, app: &str, declared: u16) -> Perms { self.app_access(uid, app, declared).0 }

    fn grant_user(&mut self, app: &str, p: Perms, on: bool) -> Result<Perms, String> {
        let m = self.app_manifest(app).ok_or("no such installed app")?;
        if !m.perms.contains(p) { return Err(format!("{} does not ask for {}", m.name, p.list())); }
        let uid = self.me.uid;
        let now = self.app_grants(uid, &m.name).and(m.perms);
        let next = if on { now.or(p) } else { now.without(p) };
        self.set_app_grants(uid, &m.name, next).map_err(|e| e.as_str().to_string())?;
        Ok(next)
    }

    fn set_policy_for(&mut self, app: &str, p: Perms, state: u8) -> Result<(), String> {
        if !self.me.admin { return Err(String::from("only the admin can change system-wide policy")); }
        let (mut allow, mut deny) = self.app_policy(app);
        allow = allow.without(p); deny = deny.without(p);
        match state { 1 => allow = allow.or(p), 2 => deny = deny.or(p), _ => {} }
        let text = apppkg::set_policy(&self.policy_text(), app, allow, deny);
        let _ = self.mkdirs(&Cred::KERNEL, "/etc/aura");
        self.fs.write_file(&Cred::KERNEL, apppkg::POLICY, text.as_bytes(), false).map_err(|e| e.as_str().to_string())
    }

    // ---------------------------------------------------------------- install and remove

    fn scope_dir(&self, scope: Scope) -> (String, Cred) {
        match scope {
            Scope::User => (format!("{}/Applications", self.me.home), self.cred()),
            Scope::System => (apppkg::APPS.to_string(), Cred::KERNEL),
            Scope::Tool => (apppkg::TOOLS.to_string(), Cred::KERNEL),
            Scope::Sealed => (apppkg::SYSTEM_APPS.to_string(), Cred::KERNEL),
        }
    }

    /// Finishes or undoes installs in `dir` that a power cut or crash interrupted. A staged bundle that is
    /// complete (it has its receipt, written last) becomes the app if the app is missing; any other staged copy
    /// is dropped. A kept old bundle comes back if the app is missing, and is dropped otherwise. Returns notes.
    pub fn recover_installs(&mut self, dir: &str, c: &Cred) -> Vec<String> {
        let mut notes = Vec::new();
        let names: Vec<String> = self.fs.list(c, dir).unwrap_or_default().into_iter().map(|l| l.name).collect();
        for (suffix, staged) in [(".staged", true), (".old", false)] {
            for n in names.iter().filter(|n| n.starts_with('.') && n.ends_with(suffix)) {
                let bundle_file = &n[1..n.len() - suffix.len()];
                if !bundle_file.ends_with(".app") { continue; }
                let (side, bundle) = (format!("{}/{}", dir, n), format!("{}/{}", dir, bundle_file));
                let missing = self.fs.stat(c, &bundle).is_err();
                let complete = !staged || self.fs.stat(c, &format!("{}/Contents/receipt", side)).is_ok();
                if missing && complete && self.fs.rename(c, &side, &bundle).is_ok() {
                    notes.push(format!("{} {} after an interrupted install", if staged { "finished installing" } else { "restored" }, bundle_file));
                } else {
                    let _ = self.fs.remove_tree(c, &side);
                    notes.push(format!("dropped {} left by an interrupted install", n));
                }
            }
        }
        notes
    }

    /// Verifies `file` and writes its bundle. Returns the manifest and where it went.
    pub fn install_package(&mut self, file: &[u8], system: bool, source: &str) -> Result<(Manifest, Scope), String> {
        self.install_package_opts(file, system, source, false)
    }

    /// Adds a line to the package history (`/var/log/packages.log`), keeping the newest `HISTORY_MAX`.
    pub fn record_history(&mut self, action: &str, what: &str, result: &Result<String, String>) {
        let clock = self.host.clock_text();
        let when = clock.split(" (").next().unwrap_or("").replace('T', " ");
        let line = format!("{}  {}  {}  {}  {}", if when.is_empty() { String::from("-") } else { when }, self.by(), action, what,
            match result { Ok(_) => String::from("ok"), Err(e) => format!("failed: {}", e) });
        let old = self.fs.read_file(&Cred::KERNEL, apppkg::HISTORY).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
        let mut lines: Vec<&str> = old.lines().collect();
        lines.push(&line);
        let start = lines.len().saturating_sub(apppkg::HISTORY_MAX);
        let mut text = lines[start..].join("\n");
        text.push('\n');
        let _ = self.fs.write_file(&Cred::KERNEL, apppkg::HISTORY, text.as_bytes(), false);
    }

    /// The package history, oldest first.
    pub fn history_lines(&mut self) -> Vec<String> {
        let text = self.fs.read_file(&Cred::KERNEL, apppkg::HISTORY).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
        text.lines().map(String::from).collect()
    }

    /// Package and system-update history together, oldest first, for Software > History: the boot
    /// selector's record of trials, confirmations, fall-backs and recoveries (on the read-only boot
    /// partition, when it is mounted) joins the package lines.
    pub fn software_history(&mut self) -> Vec<String> {
        let pkg = self.history_lines();
        let sys = self.fs.boot_history().ok()
            .map(|(_, b)| aurora_gfx::sysui::system_history_lines(&String::from_utf8_lossy(&b)))
            .unwrap_or_default();
        aurora_gfx::sysui::merge_history(pkg, sys)
    }

    /// Today, from the host clock (for certificate end dates).
    pub(crate) fn today(&self) -> Option<apppkg::developer::Date> {
        let t = self.host.clock_text();
        apppkg::developer::parse_date(&t).or_else(|| {
            // "Sunday 29 November 2026, 14:05"
            const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
            let w: Vec<&str> = t.split(|c: char| c == ' ' || c == ',').filter(|x| !x.is_empty()).collect();
            let i = w.iter().position(|x| MONTHS.contains(x))?;
            let m = MONTHS.iter().position(|x| x == &w[i])? as u8 + 1;
            Some((w.get(i + 1)?.parse().ok()?, m, w.get(i.checked_sub(1)?)?.parse().ok()?))
        })
    }

    /// Like `install_package`; `rollback` lets an older version replace the installed one. The package being
    /// replaced (another version) is kept in the new bundle as `Contents/previous`, for `pkg rollback`.
    /// Every attempt, and its result, goes to the package history.
    fn install_package_opts(&mut self, file: &[u8], system: bool, source: &str, rollback: bool) -> Result<(Manifest, Scope), String> {
        let r = self.install_package_inner(file, system, source, rollback);
        let action = match source { "update" => "update", "rollback" => "rollback", _ => "install" };
        let what = match r.as_ref().map(|x| x.0.clone()).ok().or_else(|| apppkg::peek(file).ok()) {
            Some(m) => format!("{} {}", m.name, m.version_text()),
            None => String::from("(unreadable package)"),
        };
        let shown = r.as_ref().map(|_| String::new()).map_err(|e| e.clone());
        self.record_history(action, &what, &shown);
        self.updates.changed |= r.is_ok();
        r
    }

    fn install_package_inner(&mut self, file: &[u8], system: bool, source: &str, rollback: bool) -> Result<(Manifest, Scope), String> {
        let key = self.host.signing_key().ok_or("no signing key on this host")?;
        let pkg = apppkg::open(&key, file).map_err(|e| e.to_string())?;
        if let Some(why) = self.package_revoked(file, &pkg) { return Err(why); }
        if pkg.manifest.name == sysupdate::NAME || SEALED.iter().any(|(n, _)| *n == pkg.manifest.name) { return Err(format!("{} is part of the system and is renewed with it", pkg.manifest.name)); }
        // An ended certificate stops new installs and updates; going back to what was installed is still allowed.
        if let (Some(c), Some(today), false) = (&pkg.developer, self.today(), rollback) {
            if c.expired(today) {
                return Err(format!("the certificate of developer {} ended on {}; ask them for a package under a new certificate",
                    c.id, apppkg::developer::date_text(c.expires.unwrap_or_default())));
            }
        }
        let (m, signer) = (pkg.manifest.clone(), pkg.signer());
        let scope = if m.kind == Kind::Tool { Scope::Tool } else if system { Scope::System } else { Scope::User };
        if scope != Scope::User && !self.may_renew() {
            return Err(String::from(if scope == Scope::Tool { "only the admin can install command-line tools" } else { "only the admin can install for everyone" }));
        }
        let (dir, c) = self.scope_dir(scope);
        if scope == Scope::User { self.ensure_user_dirs(); }
        let old = self.read_bundle(&c, &dir, &m.name, scope).map(|b| b.m);
        if !rollback { apppkg::upgrade_ok(old.as_ref(), &m).map_err(|e| e.to_string())?; }
        // An installed app is only replaced by a package from the same signer.
        if old.is_some() {
            let bytes = self.fs.read_file(&c, &format!("{}/{}/Contents/package", dir, apppkg::bundle_name(&m.name))).unwrap_or_default();
            if let Ok(was) = apppkg::open(&key, &bytes) {
                if was.signer() != signer { return Err(format!("{} is installed from {}; this package is signed by {}", m.name, was.signer(), signer)); }
            }
        }
        let _ = self.mkdirs(&Cred::KERNEL, &dir);
        let bundle = format!("{}/{}", dir, apppkg::bundle_name(&m.name));
        // What to keep for a rollback: the replaced package if it is another version, else what it kept.
        let previous = match &old {
            Some(o) if o.version != m.version => Some(format!("{}/Contents/package", bundle)),
            Some(_) => Some(format!("{}/Contents/previous", bundle)),
            None => None,
        };
        // The new bundle is written beside the old one and swapped in by renames, so a power cut or a failed
        // write leaves the old version or the new one, never neither (`recover_installs` finishes the swap).
        self.recover_installs(&dir, &c);
        let (staged, kept) = side_paths(&dir, &m.name);
        let _ = self.fs.remove_tree(&c, &staged);
        let n = u16::from_le_bytes([file[4], file[5]]) as usize;
        let result = (|| -> Result<(), FsError> {
            self.mkdirs(&c, &format!("{}/Contents/Resources", staged))?;
            self.fs.write_file(&c, &format!("{}/Contents/manifest", staged), &file[6..6 + n], false)?;
            self.fs.write_file(&c, &format!("{}/Contents/package", staged), file, false)?;
            if let Some(p) = previous.as_ref().filter(|p| self.fs.exists(&c, p)) { self.fs.copy(&c, p, &format!("{}/Contents/previous", staged))?; }
            let receipt = format!("name={}\nversion={}\nwhere={:?}\nsource={}\ninstalled-by={}\nat={}\n", m.name, m.version_text(), scope, source, self.by(), self.host.epoch());
            // The receipt is written last: a staged bundle with one is complete.
            self.fs.write_file(&c, &format!("{}/Contents/receipt", staged), receipt.as_bytes(), false)
        })();
        if let Err(e) = result { let _ = self.fs.remove_tree(&c, &staged); return Err(e.as_str().to_string()); }
        let swap = (|| -> Result<(), FsError> {
            if self.fs.stat(&c, &bundle).is_ok() { let _ = self.fs.remove_tree(&c, &kept); self.fs.rename(&c, &bundle, &kept)?; }
            self.fs.rename(&c, &staged, &bundle)
        })();
        if let Err(e) = swap {
            // Put the old version back if it was moved aside.
            if self.fs.stat(&c, &bundle).is_err() && self.fs.stat(&c, &kept).is_ok() { let _ = self.fs.rename(&c, &kept, &bundle); }
            let _ = self.fs.remove_tree(&c, &staged);
            return Err(e.as_str().to_string());
        }
        let _ = self.fs.remove_tree(&c, &kept);
        // A new version keeps only the grants it still asks for; new permissions start denied.
        for (uid, text) in self.all_grants() {
            let kept = apppkg::granted(&text, &m.name).and(m.perms);
            let _ = self.fs.write_file(&Cred::KERNEL, &format!("{}/{}", apppkg::GRANTS_DIR, uid), apppkg::set_granted(&text, &m.name, kept).as_bytes(), false);
        }
        self.index_dirty = true;
        Ok((m, scope))
    }

    pub fn app_install(&mut self, name: &str, a: &[&str], r: &mut Run) {
        let system = a.contains(&"--system");
        let Some(path) = a.iter().find(|x| !x.starts_with("--")) else { self.need(&[], 1, name, r); return; };
        let file = match self.fs.read_file(&self.cred(), &self.abs(path)) { Ok(v) => v, Err(e) => { r.lines.push(err(name, e.as_str())); return; } };
        match self.install_package(&file, system, path) {
            Ok((m, scope)) => {
                r.lines.push(format!("{}installed {} {} as {}.app {} (asks for: {})", style::OK, m.name, m.version_text(), m.name, where_text(scope), m.perms.list()));
                r.lines.push(format!("{}nothing is allowed yet; the app asks when it first needs something, or use `permit {} <permission|all>`", style::DIM, m.name));
            }
            Err(e) => r.lines.push(err(name, e)),
        }
    }

    pub fn app_list(&mut self, r: &mut Run) {
        let uid = self.me.uid;
        r.lines.push(format!("{}Installed apps  -  permissions you have allowed", style::HEAD));
        let own = self.installed_bundles();
        if own.is_empty() { r.lines.push(format!("{}  none installed", style::DIM)); }
        let sealed = self.sealed_bundles();
        for b in own.iter().chain(&sealed) {
            let (eff, blocked) = self.app_access(uid, &b.m.name, b.m.perms.0);
            r.lines.push(format!("  {:<15} {:<8} {}  {}", b.m.name, b.m.version_text(), where_text(b.scope), b.path));
            r.lines.push(format!("  {:<15} {:<8} asks: {}", "", "", b.m.perms.list()));
            r.lines.push(format!("  {:<15} {:<8} allowed: {}{}", "", "", eff.list(), if blocked.0 != 0 { format!("   blocked for everyone: {}", blocked.list()) } else { String::new() }));
        }
        r.lines.push(format!("{}Built in: {}", style::DIM, BUILT_IN.join(", ")));
    }

    pub fn app_permit(&mut self, id: u8, name: &str, a: &[&str], r: &mut Run) {
        let Some(m) = self.app_manifest(a[0]) else { r.lines.push(err(name, "no such installed app")); return; };
        let Some(p) = Perms::parse(a[1]).map(|p| if a[1] == "all" { m.perms } else { p }) else { r.lines.push(err(name, "unknown permission (files.read files.write files.share search system.info processes network desktop all)")); return; };
        match self.grant_user(&m.name, p, id == PERMIT) {
            Ok(next) => r.lines.push(format!("{}{} may now use: {}", style::OK, m.name, next.list())),
            Err(e) => r.lines.push(err(name, e)),
        }
    }

    pub fn app_policy_call(&mut self, name: &str, a: &[&str], r: &mut Run) {
        let Some(m) = self.app_manifest(a[0]) else { r.lines.push(err(name, "no such installed app")); return; };
        let Some(p) = Perms::parse(a[2]).map(|p| if a[2] == "all" { m.perms } else { p }) else { r.lines.push(err(name, "unknown permission")); return; };
        let state = match a[1] { "ask" => 0, "allow" => 1, "block" => 2, _ => { r.lines.push(err(name, "use allow, block or ask")); return; } };
        match self.set_policy_for(&m.name, p, state) {
            Ok(()) => { let (al, de) = self.app_policy(&m.name); r.lines.push(format!("{}{}: allowed for everyone: {}; blocked for everyone: {}", style::OK, m.name, al.list(), de.list())); }
            Err(e) => r.lines.push(err(name, e)),
        }
    }

    /// Installed bundles that need `app`.
    fn needed_by(&mut self, app: &str) -> Vec<String> {
        let all: Vec<(String, Vec<String>)> = self.installed_bundles().into_iter().map(|b| (b.m.name, b.m.requires)).collect();
        apppkg::dependents(app, &all)
    }

    pub fn remove_app(&mut self, app: &str) -> Result<String, String> {
        let what = self.find_bundle(app).map_or_else(|| app.to_string(), |b| format!("{} {}", b.m.name, b.m.version_text()));
        let r = self.remove_app_inner(app);
        self.record_history("remove", &what, &r);
        self.updates.changed |= r.is_ok();
        r
    }

    fn remove_app_inner(&mut self, app: &str) -> Result<String, String> {
        if app == sysupdate::NAME { return Err(String::from("the system cannot be removed")); }
        let b = self.find_bundle(app).ok_or("no such installed app")?;
        if b.scope == Scope::Sealed { return Err(format!("{} is part of the system", app)); }
        if b.scope != Scope::User && !self.me.admin { return Err(String::from("only the admin can remove apps installed for everyone")); }
        let users = self.needed_by(app);
        if !users.is_empty() { return Err(format!("{} is needed by {}", app, users.join(", "))); }
        let c = if b.scope == Scope::User { self.cred() } else { Cred::KERNEL };
        self.fs.remove_tree(&c, &b.path).map_err(|e| e.as_str().to_string())?;
        if b.scope == Scope::User {
            let uid = self.me.uid;
            let _ = self.set_app_grants(uid, app, Perms::NONE);
        } else {
            for (uid, text) in self.all_grants() {
                let _ = self.fs.write_file(&Cred::KERNEL, &format!("{}/{}", apppkg::GRANTS_DIR, uid), apppkg::set_granted(&text, app, Perms::NONE).as_bytes(), false);
            }
            let t = apppkg::set_policy(&self.policy_text(), app, Perms::NONE, Perms::NONE);
            let _ = self.fs.write_file(&Cred::KERNEL, apppkg::POLICY, t.as_bytes(), false);
        }
        self.index_dirty = true;
        Ok(format!("removed {} and every permission given to it; its data in ~/Library was kept", app))
    }

    pub fn app_uninstall(&mut self, name: &str, a: &[&str], r: &mut Run) {
        match self.remove_app(a[0]) { Ok(m) => r.lines.push(format!("{}{}", style::OK, m)), Err(e) => r.lines.push(err(name, e)) }
    }

    pub fn services_report(&mut self, r: &mut Run) {
        r.lines.push(format!("{}System services", style::HEAD));
        r.lines.extend(self.host.services());
    }

    /// `services` lists; `services start|stop|restart <unit>` and `services reload` (admin) control initd.
    pub fn services_call(&mut self, name: &str, a: &[&str], r: &mut Run) {
        let (verb, unit) = match a {
            [] => return self.services_report(r),
            ["reload"] => ("reload", ""),
            [v @ ("start" | "stop" | "restart"), u] => (*v, *u),
            // Anyone may look: state, starts, health, limits and the unit's last exits.
            ["status", u] => {
                match self.host.service_control("status", u) {
                    Ok(m) => r.lines.extend(m.lines().map(String::from)),
                    Err(e) => r.lines.push(err(name, e)),
                }
                return;
            }
            _ => { r.lines.push(err(name, "use: services [status <unit> | start|stop|restart <unit> | reload]")); return; }
        };
        if !self.me.admin { r.lines.push(err(name, "only the admin can control services")); return; }
        match self.host.service_control(verb, unit) {
            Ok(m) => r.lines.push(format!("{}{}", style::OK, m)),
            Err(e) => r.lines.push(err(name, e)),
        }
    }

    // ---------------------------------------------------------------- catalogs and `pkg`

    /// The folders with packages: the system's, and those of the disks that are plugged in.
    pub(crate) fn catalog_dirs(&mut self) -> Vec<String> {
        let mut dirs: Vec<String> = apppkg::CATALOGS.iter().map(|s| s.to_string()).collect();
        for l in self.fs.list(&Cred::KERNEL, "/media").unwrap_or_default() { dirs.push(format!("/media/{}/Packages", l.name)); }
        dirs
    }

    /// Verified packages in every catalog: system catalogs and `/media/*/Packages`.
    pub fn catalog(&mut self) -> Vec<Entry> { let dirs = self.catalog_dirs(); self.catalog_in(&dirs) }
    pub(crate) fn catalog_in(&mut self, dirs: &[String]) -> Vec<Entry> { self.catalog_in_list(dirs, None) }
    /// When a server list is supplied, filter by exact signed offer before choosing the newest entry.
    pub(crate) fn catalog_in_list(&mut self, dirs: &[String], list: Option<&apppkg::updates::List>) -> Vec<Entry> {
        let Some(key) = self.host.signing_key() else { return Vec::new() };
        let mut out: Vec<Entry> = Vec::new();
        for d in dirs {
            for l in self.fs.list(&Cred::KERNEL, d).unwrap_or_default() {
                if !l.name.ends_with(".aap") { continue; }
                let file = format!("{}/{}", d, l.name);
                let Ok(bytes) = self.fs.read_file(&Cred::KERNEL, &file) else { continue };
                let Ok(p) = apppkg::open(&key, &bytes) else { continue };
                let signer = signer_text(&p);
                let m = p.manifest;
                if list.is_some_and(|l| !updates::listed_file(l, &apppkg::updates::package_file(&m.name, m.version), &bytes)) { continue; }
                match out.iter_mut().find(|e| e.m.name == m.name) {
                    Some(e) if e.m.version >= m.version => {}
                    Some(e) => *e = Entry { file, m, source: d.clone(), signer },
                    None => out.push(Entry { file, m, source: d.clone(), signer }),
                }
            }
        }
        out.sort_by(|a, b| a.m.name.cmp(&b.m.name));
        out
    }

    pub(crate) fn row_of(m: &Manifest, source: &str, installed: Option<&Bundle>, signer: &str, previous: String) -> PkgRow {
        PkgRow { base: false, waits: false,
            name: m.name.clone(), title: if m.title.is_empty() { m.name.clone() } else { m.title.clone() }, summary: m.summary.clone(),
            version: m.version_text(), tool: m.kind == Kind::Tool, perms: m.perms.0, requires: m.requires.clone(),
            installed: installed.map(|b| (b.m.version_text(), b.scope != Scope::User)),
            update: installed.is_some_and(|b| b.m.version < m.version), source: source.to_string(), signer: signer.to_string(),
            previous, away: 0, coming: false, icon: m.icon.clone(),
        }
    }

    /// Package deltas in the catalogs: (header, file).
    pub(crate) fn deltas(&mut self) -> Vec<(apppkg::delta::Header, String)> { let dirs = self.catalog_dirs(); self.deltas_in(&dirs) }
    pub(crate) fn deltas_in(&mut self, dirs: &[String]) -> Vec<(apppkg::delta::Header, String)> { self.deltas_in_list(dirs, None) }
    pub(crate) fn deltas_in_list(&mut self, dirs: &[String], list: Option<&apppkg::updates::List>) -> Vec<(apppkg::delta::Header, String)> {
        let mut out = Vec::new();
        for d in dirs {
            for l in self.fs.list(&Cred::KERNEL, d).unwrap_or_default() {
                if !l.name.ends_with(".aad") { continue; }
                let file = format!("{}/{}", d, l.name);
                let Ok(bytes) = self.fs.read_file(&Cred::KERNEL, &file) else { continue };
                if let Ok((h, _)) = apppkg::delta::header(&bytes) {
                    if list.is_some_and(|l| !updates::listed_file(l, &apppkg::updates::delta_file(&h.name, h.from, h.to), &bytes)) { continue; }
                    out.push((h, file));
                }
            }
        }
        out
    }

    /// The way to a newer version of an installed package, if a catalog has one: the version, the whole package, and a delta
    /// from the installed one.
    pub(crate) fn newer<'a>(b: &Bundle, cat: &'a [Entry], deltas: &'a [(apppkg::delta::Header, String)]) -> Option<Newer<'a>> {
        let full = cat.iter().find(|e| e.m.name == b.m.name && e.m.version > b.m.version);
        let delta = deltas.iter().filter(|(h, _)| h.name == b.m.name && h.from == b.m.version && h.to > b.m.version).max_by_key(|(h, _)| h.to);
        full.map(|e| e.m.version).max(delta.map(|(h, _)| h.to)).map(|v| (v, full, delta))
    }

    /// Whether `name` is installed and a catalog has a newer version.
    pub(crate) fn update_waits(&mut self, name: &str) -> bool {
        let (cat, deltas) = (self.catalog(), self.deltas());
        self.installed_bundles().iter().any(|b| b.m.name == name && Self::newer(b, &cat, &deltas).is_some())
    }

    /// Updates installed packages (all you may change, or only `only`) to the newest version in the catalogs.
    /// A delta from the installed version is used when one reaches that version; the package it makes must
    /// still be signed by the build key. Returns one line per package.
    pub fn update_packages(&mut self, only: Option<&str>) -> Result<Vec<String>, String> {
        if only == Some(sysupdate::NAME) { return self.install_system().map(|m| alloc::vec![m]); }
        let cat = self.catalog();
        let deltas = self.deltas();
        let mut lines = Vec::new();
        let mut seen = Vec::new();
        for b in self.installed_bundles() {
            if only.is_some_and(|n| n != b.m.name) || seen.contains(&b.path) { continue; }
            seen.push(b.path.clone());
            let Some((target, full, delta)) = Self::newer(&b, &cat, &deltas) else { continue };
            if b.scope != Scope::User && !self.me.admin {
                lines.push(format!("{} {} can be updated to {}.{}.{} by the admin", b.m.name, b.m.version_text(), target.0, target.1, target.2));
                continue;
            }
            match self.renew(&b, (target, full, delta), true) {
                Ok((now, how)) => lines.push(format!("updated {} {} -> {} {}", b.m.name, b.m.version_text(), now, how)),
                Err(e) => lines.push(format!("{} not updated: {}", b.m.name, e)),
            }
        }
        if only.is_none() && self.system_row().is_some_and(|r| r.update) { lines.push(self.install_system()?); }
        if lines.is_empty() { lines.push(String::from(match only { Some(_) => "it is up to date", None => "everything is up to date" })); }
        Ok(lines)
    }

    /// Brings an installed program to a newer version, from a delta if one leads there. Answers which it is now, and how it
    /// came. What it needs and is not installed is installed first, if `more` may be.
    pub(crate) fn renew(&mut self, b: &Bundle, (target, full, delta): Newer, more: bool) -> Result<(String, String), String> {
        let c = if b.scope == Scope::User { self.cred() } else { Cred::KERNEL };
        let mut how = String::new();
        let mut bytes = None;
        if let Some((h, file)) = delta.filter(|(h, _)| h.to == target) {
            let installed = self.fs.read_file(&c, &format!("{}/Contents/package", b.path)).map_err(|e| e.as_str().to_string())?;
            let d = self.fs.read_file(&Cred::KERNEL, file).map_err(|e| e.as_str().to_string())?;
            // The package a delta makes must be this app, signed by the build key, and the
            // delta itself must match the current offer. A refused delta can fall back to a full package.
            let key = self.host.signing_key().ok_or("no signing key on this host")?;
            let made = self.check_remote_file(file, &apppkg::updates::delta_file(&h.name, h.from, h.to), &d).and_then(|_| {
                apppkg::delta::apply(&installed, &d).and_then(|v| match apppkg::open(&key, &v) {
                    Ok(p) if p.manifest.name == b.m.name && p.manifest.version == h.to => Ok(v),
                    Ok(_) => Err("the delta makes another package than it names"),
                    Err(e) => Err(e),
                }).map_err(String::from)
            });
            match made {
                Ok(v) => { how = format!("from a delta ({} bytes instead of {})", d.len(), h.target_len); bytes = Some(v); }
                Err(e) => how = format!("delta refused ({}); ", e),
            }
        }
        let bytes = match bytes {
            Some(v) => v,
            None => {
                let Some(e) = full.filter(|e| e.m.version == target) else { return Err(format!("{}no full package of {}", how, apppkg::updates::version_text(target))) };
                how.push_str("from the full package");
                let bytes = self.fs.read_file(&Cred::KERNEL, &e.file).map_err(|x| x.as_str().to_string())?;
                self.check_remote_file(&e.file, &apppkg::updates::package_file(&e.m.name, e.m.version), &bytes)?;
                bytes
            }
        };
        // Anything the new version needs that is not installed comes first.
        for r in apppkg::peek(&bytes).map(|m| m.requires).unwrap_or_default() {
            if self.find_bundle(&r).is_some() { continue; }
            if !more { return Err(format!("it needs {}, which is not installed", r)); }
            self.install_from_catalog(&r, b.scope != Scope::User)?;
        }
        let (m, _) = self.install_package_opts(&bytes, b.scope != Scope::User, "update", false)?;
        Ok((m.version_text(), how))
    }

    /// Goes back to the version an update or install replaced (kept in the bundle); doing it again goes forward.
    pub fn rollback_package(&mut self, app: &str) -> Result<String, String> {
        if app == sysupdate::NAME { return self.keep_system(); }
        let b = self.find_bundle(app).ok_or("no such installed app")?;
        if b.scope == Scope::Sealed { return Err(format!("{} is part of the system", app)); }
        if b.scope != Scope::User && !self.me.admin { return Err(String::from("only the admin can change apps installed for everyone")); }
        let c = if b.scope == Scope::User { self.cred() } else { Cred::KERNEL };
        let prev = self.fs.read_file(&c, &format!("{}/Contents/previous", b.path)).map_err(|_| format!("no earlier version of {} is kept", app))?;
        let (m, _) = self.install_package_opts(&prev, b.scope != Scope::User, "rollback", true)?;
        Ok(format!("{} rolled back from {} to {} (`pkg rollback {}` again returns to {})", m.name, b.m.version_text(), m.version_text(), m.name, b.m.version_text()))
    }

    pub fn software_rows(&mut self) -> Vec<PkgRow> {
        let cat = self.catalog();
        let have = self.installed_bundles();
        let prev: Vec<String> = have.iter().map(|b| self.kept_version(b)).collect();
        let kept = |name: &str| have.iter().position(|b| b.m.name == name).map(|i| prev[i].clone()).unwrap_or_default();
        let mut rows: Vec<PkgRow> = cat.iter().map(|e| Self::row_of(&e.m, &e.source, have.iter().find(|b| b.m.name == e.m.name), &e.signer, kept(&e.m.name))).collect();
        for b in &have {
            if rows.iter().any(|r| r.name == b.m.name) { continue; }
            let signer = self.bundle_signer(b);
            rows.push(Self::row_of(&b.m, &b.path, Some(b), &signer, kept(&b.m.name)));
        }
        // A delta alone leads to a newer version too. What that one says of itself is in the update server's list.
        let deltas = self.deltas();
        for b in &have {
            let Some((to, None, _)) = Self::newer(b, &cat, &deltas) else { continue };
            let listed = self.update_list().and_then(|l| l.newest(&b.m.name)).filter(|i| i.version() == to).and_then(|i| if let apppkg::updates::What::Package(m) = &i.what { Some(m.clone()) } else { None });
            let Some(r) = rows.iter_mut().find(|r| r.name == b.m.name) else { continue };
            if let Some(m) = listed { *r = Self::row_of(&m, &r.source, Some(b), &r.signer, r.previous.clone()); }
            (r.version, r.update) = (apppkg::updates::version_text(to), true);
        }
        let more = self.rows_on_server(&rows);
        rows.extend(more);
        rows.extend(self.system_row());
        rows
    }

    /// The version of the package kept in an installed bundle for `pkg rollback` ("" when none is kept, or it
    /// cannot be read by this person).
    pub(crate) fn kept_version(&mut self, b: &Bundle) -> String {
        let c = if b.scope == Scope::User { self.cred() } else { Cred::KERNEL };
        self.fs.read_file(&c, &format!("{}/Contents/previous", b.path)).ok()
            .and_then(|p| apppkg::peek(&p).ok()).map(|m| m.version_text()).unwrap_or_default()
    }

    /// Installs `name` from the catalogs with everything it needs, dependencies first.
    pub fn install_from_catalog(&mut self, name: &str, system: bool) -> Result<String, String> {
        let cat = self.catalog();
        let avail: Vec<Avail> = cat.iter().map(|e| Avail { name: e.m.name.clone(), version: e.m.version, requires: e.m.requires.clone() }).collect();
        let have: Vec<String> = self.installed_bundles().into_iter().map(|b| b.m.name).collect();
        let order = apppkg::install_order(name, &avail, &have)?;
        let mut done = Vec::new();
        let mut added: Vec<String> = Vec::new();
        for n in &order {
            let step = (|| -> Result<Manifest, String> {
                let e = cat.iter().find(|e| &e.m.name == n).ok_or_else(|| format!("{} is not available", n))?;
                let bytes = self.fs.read_file(&Cred::KERNEL, &e.file).map_err(|x| x.as_str().to_string())?;
                self.check_remote_file(&e.file, &apppkg::updates::package_file(&e.m.name, e.m.version), &bytes)?;
                Ok(self.install_package(&bytes, system, &e.source)?.0)
            })();
            match step {
                Ok(m) => { done.push(format!("{} {}", m.name, m.version_text())); added.push(m.name); }
                Err(e) => {
                    // All or nothing: what this install added for it is taken out again, newest first, so a failed
                    // install leaves the system as it was.
                    let mut undone = Vec::new();
                    for a in added.iter().rev() {
                        if self.remove_app(a).is_ok() { undone.push(a.clone()); }
                    }
                    let note = if undone.is_empty() { String::new() } else { format!(" (took out again: {})", undone.join(", ")) };
                    return Err(format!("{}: {}{}", n, e, note));
                }
            }
        }
        if done.is_empty() { Ok(format!("{} is already installed", name)) } else { Ok(format!("installed {}", done.join(", "))) }
    }

    /// Everything about a package file, without installing it: what it is, who signed it and under which
    /// certificate, its digest, what it asks for, and whether this system would take it.
    pub fn inspect_package(&mut self, path: &str) -> Result<Vec<String>, String> {
        let p = self.abs(path);
        let file = self.fs.read_file(&self.cred(), &p).map_err(|e| e.as_str().to_string())?;
        let mut out = Vec::new();
        let digest = aurora_crypto::hex(&aurora_crypto::sha256(&[&file]));
        let key = self.host.signing_key().ok_or("no signing key on this host")?;
        let pkg = match apppkg::open(&key, &file) {
            Ok(p) => p,
            Err(e) => {
                out.push(format!("{}{}: not accepted: {}", style::HEAD, path, e));
                if let Ok(m) = apppkg::peek(&file) { out.push(format!("  claims to be {} {}", m.name, m.version_text())); }
                out.push(format!("  sha256      {}", digest));
                return Ok(out);
            }
        };
        let m = pkg.manifest.clone();
        out.push(format!("{}{} {}  ({})", style::HEAD, if m.title.is_empty() { &m.name } else { &m.title }, m.version_text(), if m.kind == Kind::Tool { "command-line tool" } else { "app" }));
        out.push(format!("  name        {}", m.name));
        if !m.summary.is_empty() { out.push(format!("  summary     {}", m.summary)); }
        out.push(format!("  size        {} bytes, program {} bytes", file.len(), pkg.elf.len()));
        out.push(format!("  sha256      {}", digest));
        out.push(format!("  abi         {}", m.abi));
        match &pkg.developer {
            None => out.push(String::from("  signed by   the AuroraOS build key")),
            Some(c) => {
                out.push(format!("  signed by   {} (developer {}), key {}", c.display(), c.id, aurora_crypto::sign::fingerprint(&c.key)));
                out.push(format!("  certificate packages {}-..., at most: {}{}", c.id, if c.perms == Perms::NONE { String::from("none") } else { c.perms.list() },
                    c.expires.map_or(String::from(", no end date"), |d| format!(", until {}", apppkg::developer::date_text(d)))));
            }
        }
        out.push(format!("  asks for    {}", if m.perms == Perms::NONE { String::from("nothing") } else { m.perms.list() }));
        if let Some(h) = &m.hosts { out.push(format!("  connects to {}", apppkg::reach::text(h))); }
        else if m.perms.contains(Perms::NETWORK) { out.push(String::from("  connects to any host")); }
        out.push(format!("  sandbox     {}", m.sandbox.name()));
        out.push(format!("  needs       {}", if m.requires.is_empty() { String::from("nothing") } else { m.requires.join(", ") }));
        // Would this system take it, and as what?
        let mut verdict = match self.package_revoked(&file, &pkg) { Some(why) => format!("refused: {}", why), None => String::new() };
        if verdict.is_empty() {
            if let (Some(c), Some(today)) = (&pkg.developer, self.today()) {
                if c.expired(today) { verdict = String::from("refused: the developer's certificate has ended"); }
            }
        }
        if verdict.is_empty() {
            verdict = match self.find_bundle(&m.name) {
                None => String::from("can be installed"),
                Some(b) => match apppkg::upgrade_ok(Some(&b.m), &m) {
                    Ok(()) if b.m.version == m.version => format!("{} is installed (same version)", b.m.version_text()),
                    Ok(()) => format!("would update {} to {}", b.m.version_text(), m.version_text()),
                    Err(e) => format!("refused: {}", e),
                },
            };
        }
        out.push(format!("  verdict     {}", verdict));
        Ok(out)
    }

    /// Reads a package file for the install sheet. The signature is checked here and again at install.
    pub fn package_info(&mut self, path: &str) -> Result<PkgRow, String> {
        let key = self.host.signing_key().ok_or("no signing key on this host")?;
        let p = self.abs(path);
        let file = self.fs.read_file(&self.cred(), &p).map_err(|e| e.as_str().to_string())?;
        let pkg = apppkg::open(&key, &file).map_err(|e| e.to_string())?;
        let (m, signer) = (pkg.manifest.clone(), signer_text(&pkg));
        let have = self.find_bundle(&m.name);
        Ok(Self::row_of(&m, &p, have.as_ref(), &signer, String::new()))
    }

    pub fn pkg_call(&mut self, name: &str, a: &[&str], r: &mut Run) {
        let system = a.contains(&"--system");
        let args: Vec<&str> = a.iter().copied().filter(|x| !x.starts_with("--")).collect();
        match args.first().copied() {
            Some("list") | None => {
                r.lines.push(format!("{}Packages  -  catalogs: {}, /media/*/Packages", style::HEAD, apppkg::CATALOGS.join(", ")));
                for p in self.software_rows() { r.lines.push(pkg_line(&p)); }
            }
            Some("search") => {
                let q = args.get(1).map(|s| s.to_lowercase()).unwrap_or_default();
                for p in self.software_rows().iter().filter(|p| p.name.contains(&q) || p.title.to_lowercase().contains(&q) || p.summary.to_lowercase().contains(&q)) { r.lines.push(pkg_line(p)); }
            }
            Some("info") => {
                let Some(n) = args.get(1) else { self.need(&[], 1, name, r); return };
                match self.software_rows().into_iter().find(|p| p.name == *n) {
                    Some(p) => {
                        r.lines.push(format!("{}{} {}  ({})", style::HEAD, p.title, p.version, if p.tool { "command-line tool" } else { "app" }));
                        r.lines.push(format!("  {}", p.summary));
                        r.lines.push(format!("  asks for:   {}", Perms(p.perms).list()));
                        r.lines.push(format!("  needs:      {}", if p.requires.is_empty() { String::from("nothing") } else { p.requires.join(", ") }));
                        r.lines.push(format!("  from:       {}", if p.away > 0 { format!("{}, {} to fetch", p.source, human(p.away)) } else { p.source.clone() }));
                        if let Some(by) = self.signed_by(n) { r.lines.push(format!("  signed by:  {}", by)); }
                        r.lines.push(format!("  installed:  {}", p.installed.map_or(String::from("no"), |(v, s)| format!("{} {}", v, if s { "for everyone" } else { "for you" }))));
                    }
                    None => r.lines.push(err(name, "no such package")),
                }
            }
            Some("install") => {
                let Some(n) = args.get(1) else { self.need(&[], 1, name, r); return };
                match self.install_or_fetch(n, system) { Ok(m) => r.lines.push(format!("{}{}", style::OK, m)), Err(e) => r.lines.push(err(name, e)) }
            }
            Some("remove") => {
                let Some(n) = args.get(1) else { self.need(&[], 1, name, r); return };
                match self.remove_app(n) { Ok(m) => r.lines.push(format!("{}{}", style::OK, m)), Err(e) => r.lines.push(err(name, e)) }
            }
            Some("update") => match self.update_packages(args.get(1).copied()) {
                Ok(v) => for l in v { r.lines.push(format!("{}{}", style::OK, l)); },
                Err(e) => r.lines.push(err(name, e)),
            },
            Some("check") => self.check_call(name, r),
            Some("rollback") => {
                let Some(n) = args.get(1) else { self.need(&[], 1, name, r); return };
                match self.rollback_package(n) { Ok(m) => r.lines.push(format!("{}{}", style::OK, m)), Err(e) => r.lines.push(err(name, e)) }
            }
            Some("inspect") => {
                let Some(f) = args.get(1) else { self.need(&[], 1, name, r); return };
                match self.inspect_package(f) { Ok(v) => r.lines.extend(v), Err(e) => r.lines.push(err(name, e)) }
            }
            Some("history") => {
                let n = args.get(1).and_then(|v| v.parse::<usize>().ok()).unwrap_or(20).clamp(1, apppkg::HISTORY_MAX);
                let text = self.fs.read_file(&Cred::KERNEL, apppkg::HISTORY).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
                let lines: Vec<&str> = text.lines().collect();
                r.lines.push(format!("{}Package history  -  {} entr{} in {}", style::HEAD, lines.len(), if lines.len() == 1 { "y" } else { "ies" }, apppkg::HISTORY));
                for l in &lines[lines.len().saturating_sub(n)..] { r.lines.push(format!("  {}", l)); }
            }
            Some(_) => r.lines.push(err(name, "use list, search, info, inspect, install, remove, check, update, rollback or history")),
        }
    }

    // ---------------------------------------------------------------- Settings > Permissions

    pub fn permission_rows(&mut self) -> Vec<PermRow> {
        let uid = self.me.uid;
        let mut rows: Vec<PermRow> = BUILT_IN.iter().map(|n| PermRow {
            name: n.to_string(), title: n.to_string(), group: PermGroup::BuiltIn, note: String::from("Built in, sealed"), version: String::new(),
            declared: 0, user: 0, allow: 0, deny: 0, running: 0, locked: true, icon: String::new(),
        }).collect();
        let mut all = self.sealed_bundles();
        all.extend(self.installed_bundles());
        for b in all {
            let (allow, deny) = self.app_policy(&b.m.name);
            let user = self.app_grants(uid, &b.m.name).and(b.m.perms);
            rows.push(PermRow {
                name: b.m.name.clone(), title: if b.m.title.is_empty() { b.m.name.clone() } else { b.m.title.clone() }, group: PermGroup::Installed,
                note: String::from(match b.scope { Scope::User => "Only you", Scope::System => "Everyone", Scope::Tool => "Tool, everyone", Scope::Sealed => "Part of the system" }),
                version: b.m.version_text(), declared: b.m.perms.0, user: user.0, allow: allow.0, deny: deny.0, running: 0, locked: false, icon: b.m.icon.clone(),
            });
        }
        rows
    }

    pub fn set_user_permission(&mut self, app: &str, perm: u16, on: bool) -> Result<(), String> { self.grant_user(app, Perms(perm), on).map(|_| ()) }
    pub fn set_system_permission(&mut self, app: &str, perm: u16, state: u8) -> Result<(), String> { self.set_policy_for(app, Perms(perm), state) }
}

/// Who signed a package, for the Software sheet: "AuroraOS", or "Acme Software (developer acme)".
fn signer_text(p: &apppkg::Package) -> String {
    p.developer.as_ref().map_or_else(|| String::from("AuroraOS"), |c| format!("{} (developer {})", c.display(), c.id))
}

fn where_text(s: Scope) -> &'static str {
    match s { Scope::User => "for you (~/Applications)", Scope::System => "for everyone (/Applications)", Scope::Tool => "as a tool (/opt/aura)", Scope::Sealed => "part of the system" }
}

fn pkg_line(p: &PkgRow) -> String {
    let state = match &p.installed { Some((v, s)) => format!("installed {} {}{}", v, if *s { "for everyone" } else { "for you" }, if p.update { ", update available" } else { "" }), None if p.coming => String::from("on its way from the server"), None if p.away > 0 => format!("on the server, {}", human(p.away)), None => String::from("not installed") };
    format!("  {:<15} {:<8} {:<5} {}  [{}]", p.name, p.version, if p.tool { "tool" } else { "app" }, p.summary, state)
}

/// Where an install writes the new bundle (`staged`) and keeps the replaced one (`kept`) for a moment: hidden
/// names in the same folder, not ending in `.app`, so nothing lists them as apps.
fn side_paths(dir: &str, app: &str) -> (String, String) {
    let b = apppkg::bundle_name(app);
    (format!("{}/.{}.staged", dir, b), format!("{}/.{}.old", dir, b))
}
