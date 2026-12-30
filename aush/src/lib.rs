//! Aura Shell (`aush`): the AuroraOS command interpreter.
//!
//! A `Session` binds one signed-in account to an AuraFS volume and a `Host`
//! (kernel services such as clock and memory). Commands are resolved through
//! the numbered [Aura Call List](calls) and every file operation goes through
//! AuraFS with the caller's credentials, so isolation is never the shell's
//! job alone.
#![no_std]
extern crate alloc;

pub mod apps;
pub mod audit;
pub mod backup;
pub mod calls;
pub mod data;
pub mod files;
pub mod health;
pub mod installed;
pub mod jobs;
pub mod look;
pub mod filework;
pub mod mac;
pub mod mended;
pub mod newdisk;
pub mod pictures;
pub mod printers;
pub mod revoke;
pub mod rounds;
pub mod seed;
pub mod sysupdate;
pub mod updates;
pub mod users;
pub mod view;

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use aurafs::{normalize, AuraFs, BlockDevice, Cred, FsError, NodeKind, Sphere};
use vfs::{Access, Vfs};
use aurora_gfx::provider::{style, AppFace, Effect, FileDo, FileWork, Found, Item, Person, Power, PrinterRow, PrinterSearch, Provider, Run, SignInMode};
use calls::*;

/// The calls a diagnostic report (`diag`) is made of, in order (roadmap §14.2). Each only reads; none prints a
/// secret, a disk serial number or clipboard text. Calls the caller may not make show their refusal.
pub const DIAG_SECTIONS: &[&str] = &[
    "sys", "up", "time", "mem", "cpu", "tasks", "devices", "drivers", "drives health", "volumes", "disk", "services",
    "sessions", "ipc", "net", "power status", "pkg history 20", "look /var/log/crash", "log",
];
use udsp::{Index, Kind, User, Visibility};
use users::{format_users, Account};
use seed::PendingEnrollment;
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

pub struct MemInfo { pub heap_used: u64, pub heap_total: u64, pub phys: u64 }

/// Kernel services the shell may call.
pub trait Host {
    fn uptime_ms(&self) -> u64;
    /// Seconds since 1970 (wall clock), 0 if unknown.
    fn epoch(&self) -> u64 { 0 }
    /// The machine's time zone.
    fn zone(&self) -> aurora_gfx::intl::zones::Zone { aurora_gfx::intl::zones::Zone::fixed(0) }
    fn clock_text(&self) -> String;
    fn mem(&self) -> MemInfo;
    fn sys(&self) -> Vec<(String, String)>;
    fn boot_log(&self) -> Vec<String>;
    fn reboot(&mut self) {}
    /// Sessions running in the background (fast user switching): (uid, user, live processes).
    fn sessions(&self) -> Vec<(u32, String, usize)> { Vec::new() }
    /// What a background session's programs use: (bytes mapped, CPU ms, the CPU share divisor it runs at).
    fn session_usage(&self, _uid: u32) -> (u64, u64, u64) { (0, 0, 1) }
    /// Ends a background session: its processes, desktop and shell. Returns how many processes ended.
    fn end_session(&mut self, _uid: u32) -> Result<usize, String> { Err(String::from("no session runs in the background")) }
    fn trace(&mut self, _line: &str) {}
    /// Hardware report for calls 0x70..0x75 (`devices`, `drives`, `usb`, `net`, `cpu`).
    fn hardware(&mut self, _call: u8, _args: &[&str]) -> Vec<String> { alloc::vec![String::from("no hardware access on this host")] }
    fn usb4(&mut self, _caller: &Cred, _args: &[&str]) -> Vec<String> { alloc::vec![String::from("USB4 connection manager unavailable")] }
    /// Queues `data` for the printer; answers what was queued, or why not.
    fn print(&mut self, _data: &[u8]) -> Result<String, String> { Err(String::from("no printer on this host")) }
    /// `print status`: the printer port and its queue.
    fn printer_status(&mut self) -> Vec<String> { alloc::vec![String::from("no printer on this host")] }
    /// Network printing (the print service, `printd`): hands it a job for the printer at `uri`; answers the job
    /// number.
    fn print_net(&mut self, _uri: &str, _job: &str, _user: &str, _format: &str, _pin: &str, _how: &str, _doc: Document) -> Result<u32, String> { Err(String::from("no print service on this host")) }
    /// The same for the account `uid`, who alone (and administrators) sees the job in the queue. A host whose queue knows no
    /// owners has only `print_net`.
    fn print_net_for(&mut self, _uid: u32, uri: &str, job: &str, user: &str, format: &str, pin: &str, how: &str, doc: Document) -> Result<u32, String> {
        self.print_net(uri, job, user, format, pin, how, doc)
    }
    /// Asks the printer at `uri` what it is (the answer shows in `print_queue`).
    fn print_check(&mut self, _uri: &str, _pin: &str) -> Result<(), String> { Err(String::from("no print service on this host")) }
    /// Looks for printers on the network (what it finds shows in `print_queue`).
    fn print_find(&mut self) -> Result<(), String> { Err(String::from("no print service on this host")) }
    /// Cancels a job still waiting.
    fn print_cancel(&mut self, _job: u32) -> Result<(), String> { Err(String::from("no print service on this host")) }
    /// The print service's jobs and the printers it heard from.
    fn print_queue(&mut self) -> Vec<String> { Vec::new() }
    /// An ordinary caller may see only their own job rows; hosts lacking trusted ownership hide all job rows.
    fn print_queue_for(&mut self, _uid: u32, admin: bool) -> Vec<String> {
        self.print_queue().into_iter().filter(|l| admin || !l.starts_with("  job ")).collect()
    }
    /// Starts recording `secs` seconds from the microphone into `path` (checked for write access, and created if
    /// missing, by the caller's rights). The host writes the WAV file as `caller` when the time is up.
    fn record(&mut self, _caller: &Cred, _path: &str, _secs: u32) -> Result<String, String> { Err(String::from("no microphone on this host")) }
    /// `display`: the screen, the boot-time setting and the modes the firmware offers.
    fn display_status(&mut self) -> Vec<String> { alloc::vec![String::from("no display information on this host")] }
    /// The modes the firmware offers (width, height).
    fn display_modes(&self) -> Vec<(u16, u16)> { Vec::new() }
    /// What a monitor on display output `n` shows (`extend`, `mirror`, `dark`); devd keeps the choice.
    fn display_output(&mut self, _n: u32, _role: &str) -> Result<String, String> { Err(String::from("no display outputs on this host")) }
    /// Where the boot volume is mounted (`/media/...`), if it is.
    fn boot_volume(&self) -> Option<String> { None }
    /// `serial ...` for the second serial port; the caller's rights were checked.
    fn serial(&mut self, _args: &[&str]) -> Vec<String> { alloc::vec![String::from("no second serial port on this host")] }
    fn power_off(&mut self) {}
    /// Requests ACPI S3 sleep with an RTC wake alarm `secs` seconds later.
    fn sleep(&mut self, _secs: u64) -> Result<String, String> { Err(String::from("sleep is not supported on this host")) }
    /// `power check`: every driver with the power contract suspends and resumes, without a sleep.
    fn power_check(&mut self) -> Result<String, String> { Err(String::from("no driver power contract on this host")) }
    /// `power inject ...` (test images): a made-up sensor reading for the power policy, flagged as such.
    /// The keyboard layout: sets it when `name` is given; answers the layout now in use.
    fn keyboard(&mut self, _name: Option<&str>) -> Result<String, String> { Err(String::from("keyboard layouts are not supported on this host")) }
    /// How keys repeat while they are held: 0 not at all, 1 slow, 2 normal, 3 fast.
    fn key_repeat(&mut self, _pace: u8) -> Result<(), String> { Ok(()) }
    /// How loud the machine is, in percent, and whether the sound is off; `None`: nothing here has a volume.
    fn volume(&self) -> Option<(u8, bool)> { None }
    fn set_volume(&mut self, _percent: u8, _muted: bool) {}
    /// The locale the system clock and console use: sets it when `tag` is given; answers its tag.
    fn locale(&mut self, _tag: Option<&str>) -> Result<String, String> { Ok(String::from("en-US")) }
    fn power_inject(&mut self, _args: &[&str]) -> Result<String, String> { Err(String::from("power inject is not supported on this host")) }
    /// The host name, as the system's configuration store (configd) last applied it.
    fn hostname(&self) -> String { String::from("aurora") }
    /// The system's settings as configd last applied them: (key, value).
    fn settings(&self) -> Vec<(String, String)> { Vec::new() }
    /// Asks configd to change a system setting (the caller checked for an admin).
    fn config_set(&mut self, _key: &str, _value: &str) -> Result<String, String> { Err(String::from("no configuration store on this host")) }
    /// `clock`: the time to the second, what set it, and which server is asked for it.
    fn clock_status(&self) -> Vec<String> { Vec::new() }
    /// Sets the clock to `unix` seconds since 1970 for the administrator `who`.
    fn clock_set(&mut self, _unix: u64, _who: &str) -> Result<(), String> { Err(String::from("the clock of this host cannot be set")) }
    /// Asks the server on the network for the time now.
    fn clock_sync(&mut self) -> Result<(), String> { Err(String::from("the clock of this host cannot be set")) }
    /// The server that new versions come from, if an administrator set one; whether the daemon that asks it can work now;
    /// having it asked at once; and what is known, for people.
    fn update_server(&self) -> Option<String> { None }
    fn updates_ready(&mut self) -> Result<(), String> { Err(String::from("this host fetches nothing")) }
    fn updates_check(&mut self) -> Result<(), String> { self.updates_ready() }
    fn updates_status(&self) -> updates::Doing { updates::Doing::default() }
    /// What is installed without anybody asking, and whether a program runs now, whoever started it.
    fn auto_update(&self) -> apppkg::updates::Auto { apppkg::updates::Auto::Off }
    fn runs(&self, _program: &str) -> bool { false }
    /// What the boot selector said of its slots, if it started this system; and which version this is.
    fn boot_info(&self) -> Option<aurora_crypto::update::BootInfo> { None }
    fn version(&self) -> &'static str { "0.0.0" }
    /// Sleep support and history, for `power status`.
    fn power_status(&self) -> Vec<String> { Vec::new() }
    /// What woke the processors and which programs woke, for `power wakes`.
    fn power_wakes(&self, _uid: u32, _admin: bool) -> Vec<String> { Vec::new() }
    /// The power daemon's state, settings, hooks and assertions, for `pmset -g`.
    fn power_report(&self) -> Vec<String> { Vec::new() }
    /// Checks a power setting and passes it to the power daemon; returns the key's canonical name.
    fn power_set(&mut self, _key: &str, _value: u64) -> Result<String, String> { Err(String::from("no power daemon on this host")) }
    /// Starts a user-mode program image; returns its pid.
    /// Starts a program; `args` is its argument and environment block (see `sysabi::SPAWN_ARGS`).
    fn spawn(&mut self, _name: &str, _image: &[u8], _uid: u32, _user: &str, _args: &[u8]) -> Result<u32, String> { Err(String::from("this host cannot run programs")) }
    fn tasks(&self) -> Vec<String> { Vec::new() }
    /// Bytes each process moved through open files and connections: the caller's own, or every one for the admin.
    fn tasks_io(&self, _uid: u32, _admin: bool) -> Vec<String> { Vec::new() }
    /// Supervised system services and their state, for `services`.
    fn services(&self) -> Vec<String> { Vec::new() }
    /// Admin control of the service manager: `start`, `stop` or `restart` a unit, or `reload` initd itself.
    fn service_control(&mut self, _verb: &str, _unit: &str) -> Result<String, String> { Err(String::from("no service manager on this host")) }
    /// Ends `pid` if `uid` owns it (or `admin`).
    fn end(&mut self, _pid: u32, _uid: u32, _admin: bool) -> Result<String, String> { Err(String::from("no such process")) }
    /// Ed25519 public key that signs the programs in /bin (build key).
    fn signing_key(&self) -> Option<[u8; 32]> { None }
    /// Measured boot: the TPM's status line and the measurement log (`event <pcr> <digest> <what>`).
    fn measured_boot(&self) -> (String, Vec<String>) { (String::from("no TPM on this host"), Vec::new()) }
    /// An attestation report for `nonce` (see `scripts/attest-verify.py`).
    fn attest(&mut self, _nonce: &[u8]) -> Result<Vec<String>, String> { Err(String::from("there is no TPM on this host")) }
    /// A new revocation list was installed (already checked); the host enforces it from now on.
    fn revocation_changed(&mut self, _signed: &[u8]) {}
    /// Where the CSPRNG gets its entropy, for `random`.
    fn entropy_source(&self) -> String { String::from("host counter (not a hardware source)") }
}

/// Wrong PINs allowed before sign-in pauses, and how long it pauses.
pub const PIN_TRIES: u32 = 5;
pub const PIN_HOLD_MS: u64 = 30_000;
/// The longest file that a window shows as text.
pub const TEXT_MOST: usize = 1 << 20;
/// What the call `read` answers at most: an answer longer than 64 KiB is cut off. (The Terminal's `read` is the shell
/// program's, which reads the file in parts.)
pub const ANSWER_MOST: usize = 60 << 10;
/// Why files may keep the file key from before when it is changed, and what then.
const KEY_LEFT: &str = "there is no room to write them, or they are damaged; they follow when you next sign in";
/// The longest document that is read whole to be printed: the parallel port takes no longer one. The print service gets longer
/// ones in parts, while the file is held ([`Document::Held`]).
pub const PRINT_MOST: usize = 4 << 20;
/// A document for the print service.
pub enum Document {
    Whole(Vec<u8>),
    /// Whoever takes it gives it back (`Vfs::release`), also if nothing comes of it.
    Held(vfs::Held),
}
impl Document {
    #[allow(clippy::len_without_is_empty)]
    pub fn len(&self) -> u64 { match self { Document::Whole(d) => d.len() as u64, Document::Held(h) => h.size } }
}
/// Files of settings and of programs' logs are not longer than this.
const SMALL_MOST: usize = 256 << 10;

pub const SEARCH_ROOTS: [&str; 8] = ["/home", "/root", "/public", "/tmp", "/System/Applications", "/Applications", "/opt/aura", "/media"];
pub const APPS: [&str; 7] = ["Files", "Terminal", "Find", "Settings", "Notes", "Task Manager", "Software"];

#[allow(dead_code)]
#[path = "../../abi/syscall.rs"]
pub mod sysabi;

pub struct Session<D: BlockDevice, H: Host> {
    /// One tree: the AuraFS root plus every disk under /media.
    pub fs: Vfs<D>,
    pub host: H,
    pub accounts: Vec<Account>,
    pub me: Account,
    pub cwd: String,
    /// Accounts whose sessions keep running in the background (fast user switching): their file keys stay
    /// in memory when someone else signs in. Set by the host.
    pub keep_keys: Vec<u32>,
    /// What the installed apps are called and look like, as far as somebody asked.
    faces: Vec<apps::FaceKept>,
    index: Index,
    index_dirty: bool,
    fails: u32,
    hold_until: u64,
    enrollment: Option<PendingEnrollment>,
    fixtures: bool,
    /// The Terminal runs text commands only. Graphical calls (open, theme, away,
    /// shut) belong to the desktop; diagnostic builds turn this off to script it.
    pub strict_surface: bool,
    /// The backup service (`backup`).
    pub backup: backup::State,
    pub(crate) rounds: rounds::State,
    /// The audit log's writer.
    pub audit: audit::State,
    /// Clearances other than public, by uid (`clearance`).
    pub clearances: alloc::collections::BTreeMap<u32, u8>,
    /// The installed revocation list (`trust revoke`).
    pub revocation: Option<apppkg::Revocation>,
    /// New versions from a server (`updaterd`), of programs and of the system.
    pub updates: updates::State,
    pub system: sysupdate::State,
    /// Long copies, backups and the like that are going on.
    jobs: Vec<jobs::Job>,
    job_no: u32,
    /// What Files is having done.
    filework: Vec<filework::Asked>,
    /// Where the last thing went that Files put into the trash can or back.
    went: String,
    /// A picture of the screen on its way into a file, and the highest label of anything there was to see.
    picture: Option<pictures::Coming>,
    shown: u8,
}

/// Who is at the sign-in screen before anybody has signed in.
pub const NOBODY: u32 = 65534;
fn guest() -> Account { Account { uid: NOBODY, name: "guest".into(), admin: false, pin: String::new(), home: "/public".into(), vault: None } }

/// Daily sleep/wake schedule (`sleep=HH:MM`, `wake=HH:MM`).
pub const POWER_FILE: &str = "/etc/aura/power";
/// Power daemon settings (`pmset`): `key=value` lines.
pub const PMSET_FILE: &str = "/etc/aura/pmset";
/// The display setting, on the boot volume (the kernel reads it before it chooses the screen mode).
pub const DISPLAY_CONF: &str = "/aurora/display.conf";

/// `mode 1920x1080` (the first line that starts with `mode`) to (1920, 1080); `mode auto` and anything else is
/// None. Needs no heap: the kernel calls it before its heap exists.
pub fn parse_display_mode(text: &str) -> Option<(u16, u16)> {
    let line = text.lines().map(str::trim).find(|l| l.starts_with("mode"))?;
    let (w, h) = line.strip_prefix("mode")?.trim().split_once('x')?;
    let (w, h) = (w.trim().parse::<u16>().ok()?, h.trim().parse::<u16>().ok()?);
    ((320..=7680).contains(&w) && (200..=4320).contains(&h)).then_some((w, h))
}
/// `mode firmware`: the one that the firmware has set stays, whatever the screen says it is made for.
pub fn keeps_display_mode(text: &str) -> bool {
    text.lines().map(str::trim).find(|l| l.starts_with("mode")).and_then(|l| l.strip_prefix("mode")).is_some_and(|m| m.trim() == "firmware")
}

/// "HH:MM" -> minutes after midnight.
/// An error line for the byte-stream file service: the errno number, then why.
pub fn err_code(e: sysabi::Errno, why: &str) -> String { format!("{}{} {}", style::ERR, e as i32, why) }

pub fn hhmm(s: &str) -> Option<u32> {
    let (h, m) = s.split_once(':')?;
    let (h, m) = (h.parse::<u32>().ok()?, m.parse::<u32>().ok()?);
    if h < 24 && m < 60 { Some(h * 60 + m) } else { None }
}

/// The saved schedule as (sleep, wake) minutes after midnight.
pub fn read_schedule<D: BlockDevice>(fs: &mut AuraFs<D>) -> Option<(u32, u32)> {
    let b = fs.read_file(&Cred::KERNEL, POWER_FILE).ok()?;
    let t = core::str::from_utf8(&b).ok()?;
    let (mut sl, mut wk) = (None, None);
    for l in t.lines() {
        if let Some(v) = l.strip_prefix("sleep=") { sl = hhmm(v.trim()); }
        if let Some(v) = l.strip_prefix("wake=") { wk = hhmm(v.trim()); }
    }
    Some((sl?, wk?))
}

/// A tag value as text when it is printable, else as hex.
fn show_value(v: &[u8]) -> String {
    match core::str::from_utf8(v) {
        Ok(t) if t.chars().all(|c| !c.is_control()) => t.to_string(),
        _ => v.iter().map(|b| format!("{:02x}", b)).collect(),
    }
}

pub fn human(bytes: u64) -> String {
    if bytes < 1024 { return format!("{} B", bytes); }
    let units = ["KiB", "MiB", "GiB", "TiB"];
    let mut v = bytes as f64 / 1024.0;
    let mut u = 0;
    while v >= 1024.0 && u < units.len() - 1 { v /= 1024.0; u += 1; }
    format!("{}.{} {}", v as u64, ((v - (v as u64) as f64) * 10.0) as u64, units[u])
}

/// Where `unpack` puts what is in the archive `p` when no place is named.
pub(crate) fn unpacked(p: &str) -> String { match p.strip_suffix(".gz") { Some(s) => String::from(s), None => format!("{}.out", p) } }

pub fn tokenize(line: &str) -> Vec<String> { words(line).into_iter().map(|w| w.1).collect() }
/// The words of a line, and at which character each begins.
fn words(line: &str) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    let (mut cur, mut from) = (String::new(), 0);
    let (mut quoted, mut any) = (false, false);
    for (i, ch) in line.chars().enumerate() {
        if !any { from = i; }
        match ch {
            '"' => { quoted = !quoted; any = true; }
            c if c.is_whitespace() && !quoted => { if any { out.push((from, core::mem::take(&mut cur))); any = false; } }
            c => { cur.push(c); any = true; }
        }
    }
    if any { out.push((from, cur)); }
    out
}

/// Commands whose arguments hold a PIN, password, passphrase or a WireGuard key: they are kept out of terminal echo,
/// history and the diagnostic trace.
pub fn private_command(line: &str) -> Option<&'static str> {
    let t = tokenize(line);
    let arg = |i: usize| t.get(i).map(String::as_str);
    match resolve(t.first()?)? {
        id @ (BECOME | ENROL | REPIN | UNLOCK) => def(id).map(|c| c.name),
        BACKUP if arg(1) == Some("to") => def(BACKUP).map(|c| c.name),
        // `net wifi join <name> <passphrase>`, and any `net wifi` line that is not one of the forms without a secret:
        // a mistyped join ("net wifi jion X pass", or one whose word was lost) still hides the passphrase.
        NET if arg(1) == Some("wifi") && !matches!((arg(2), t.len()), (None, 2) | (Some("status" | "scan" | "leave" | "known"), 3) | (Some("forget"), 4)) => def(NET).map(|c| c.name),
        VOLUMES if matches!(arg(1), Some("unlock" | "encrypt")) || (arg(1) == Some("keys") && matches!(arg(3), Some("add" | "remove"))) => def(VOLUMES).map(|c| c.name),
        // A WireGuard key written into a file (`add /Library/VPN/wg0.conf PrivateKey = ...`).
        id if t.iter().any(|w| w.starts_with("PrivateKey") || w.starts_with("PresharedKey")) => def(id).map(|c| c.name),
        _ => None,
    }
}

/// Which character of a line that is being typed is the first of its PIN or passphrase: from there on the Terminal shows
/// dots. What follows a passphrase is hidden with it.
pub fn secret_at(line: &str) -> Option<usize> {
    private_command(line)?;
    let w = words(line);
    let arg = |i: usize| w.get(i).map(|w| w.1.as_str());
    let word = match resolve(arg(0)?)? {
        REPIN | UNLOCK => 1,
        BECOME | ENROL => 2,
        // (A mistyped one: the passphrase may stand where the name of the network belongs.)
        NET if arg(2) == Some("join") => 4,
        BACKUP | NET => 3,
        VOLUMES if arg(1) == Some("keys") => 4,
        VOLUMES => 3,
        // `add /Library/VPN/wg0.conf PrivateKey = ...`: all behind that word.
        _ => {
            let (at, len) = ["PrivateKey", "PresharedKey"].iter().filter_map(|k| Some((line.find(k)?, k.len()))).min()?;
            return Some(line[..at + len].chars().count());
        }
    };
    w.get(word).map(|w| w.0)
}

/// The line as the diagnostic trace may show it: a private command keeps only the word that was typed.
pub fn trace_line(line: &str) -> String {
    match private_command(line) {
        Some(_) => format!("{} [arguments hidden]", tokenize(line).first().map(String::as_str).unwrap_or("")),
        None => String::from(line),
    }
}

/// The WireGuard tunnel's configuration (wg-quick style), read by `net vpn up`, in a private folder of the admin's
/// (made by `seed::ensure_layout`): only the admin reads or writes it.
pub const VPN_DIR: &str = "/Library/VPN";
pub const VPN_CONF: &str = "/Library/VPN/wg0.conf";
fn err(cmd: &str, e: impl AsRef<str>) -> String { format!("{}{}: {}", style::ERR, cmd, e.as_ref()) }

impl<D: BlockDevice, H: Host> Session<D, H> {
    #[cfg(any(test, feature = "test-accounts"))]
    pub fn new(fs: AuraFs<D>, host: H, user: &str) -> Self {
        let mut s = Self::new_locked(fs, host);
        s.fixtures = true;
        if let Some(me) = s.accounts.iter().find(|a| a.name == user).cloned() {
            s.cwd = me.home.clone();
            s.me = me;
        }
        s
    }

    pub fn new_locked(mut fs: AuraFs<D>, host: H) -> Self {
        let mut accounts = Vec::new();
        let mut enrollment = None;
        if let (Ok(st), Ok(bytes)) = (fs.stat(&Cred::KERNEL, seed::USERS), fs.read_file(&Cred::KERNEL, seed::USERS)) {
            if let Ok(body) = core::str::from_utf8(&bytes) {
                if let Some(pending) = PendingEnrollment::parse(body) {
                    if st.owner == aurafs::SYSTEM_UID && st.sphere == Sphere::Private && st.kind == NodeKind::File {
                        enrollment = Some(pending);
                    }
                } else {
                    let parsed = users::parse_whole(body);
                    if parsed.is_some() && st.kind == NodeKind::File && st.sphere == Sphere::Private
                        && (st.owner == aurafs::SYSTEM_UID || (st.owner == aurafs::ADMIN_UID
                            && fs.chown(&Cred::KERNEL, seed::USERS, aurafs::SYSTEM_UID).is_ok())) {
                        accounts = parsed.unwrap_or_default();
                    }
                }
            }
        }
        for a in &accounts { if a.vault.is_some() { fs.require_encryption(a.uid); } }
        let me = guest();
        let mut s = Self { fs: Vfs::new(fs), host, accounts, cwd: me.home.clone(), me, keep_keys: Vec::new(), index: Index::new(), index_dirty: true,
            fails: 0, hold_until: 0, enrollment, fixtures: false, strict_surface: true, backup: backup::State::default(), rounds: rounds::State::default(), filework: Vec::new(), went: String::new(), picture: None, shown: 0,
            audit: audit::State::default(), clearances: alloc::collections::BTreeMap::new(), revocation: None, updates: updates::State::default(), system: sysupdate::State::default(), jobs: Vec::new(), job_no: 0, faces: Vec::new() };
        s.backup_load();
        s.mac_load();
        s.revocation_load();
        s.audit_load();
        s
    }

    fn check_hold(&self) -> Result<(), String> {
        let now = self.host.uptime_ms();
        if now < self.hold_until {
            return Err(format!("Too many attempts; try again in {} s", (self.hold_until - now).div_ceil(1000)));
        }
        Ok(())
    }

    fn failed_attempt(&mut self, reason: &str) -> String {
        self.fails += 1;
        if self.fails >= PIN_TRIES {
            self.fails = 0;
            self.hold_until = self.host.uptime_ms().saturating_add(PIN_HOLD_MS);
            return format!("{}; paused for {} s", reason, PIN_HOLD_MS / 1000);
        }
        reason.into()
    }

    fn strong_admin_password(pin: &str) -> bool {
        (15..=64).contains(&pin.len()) && pin.bytes().all(|b| (32..=126).contains(&b))
            && pin.trim() == pin && !pin.bytes().all(|b| b == pin.as_bytes()[0])
    }

    fn code_matches(code: &str, verifier: &[u8; 32]) -> bool {
        code.len() == 32 && code.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            && aurora_crypto::ct_eq(&Sha256::digest(code.as_bytes()), verifier)
    }

    pub fn can_reset_setup_code(&self) -> bool {
        self.accounts.is_empty() && self.enrollment.is_some_and(|p| p.recovery.is_some())
    }

    pub fn reset_setup_code(&mut self, recovery_code: &str) -> Result<Zeroizing<String>, String> {
        let Some(pending) = self.enrollment.filter(|_| self.accounts.is_empty()) else {
            return Err("Setup code reset is not available".into());
        };
        let Some(recovery) = pending.recovery else { return Err("Setup code reset is not available".into()); };
        self.check_hold()?;
        if !Self::code_matches(recovery_code, &recovery) {
            return Err(self.failed_attempt("Incorrect recovery code"));
        }
        let (replacement, next) = loop {
            let entropy = Zeroizing::new(aurora_crypto::rng::bytes::<16>());
            let code = Zeroizing::new(aurora_crypto::hex(entropy.as_ref()));
            let verifier = Sha256::digest(code.as_bytes()).into();
            if verifier != pending.setup {
                if let Some(next) = PendingEnrollment::from_verifiers(verifier, Some(recovery)) { break (code, next); }
            }
        };
        // Never reveal a replacement unless the verifier has been committed.
        // If the write outcome is ambiguous, only remount can re-enable setup.
        self.enrollment = None;
        self.fs.write_file(&Cred::KERNEL, seed::USERS, next.encode().as_bytes(), false)
            .and_then(|_| self.fs.sync())
            .map_err(|_| String::from("Could not save reset; restart and check the disk"))?;
        self.enrollment = Some(next);
        self.fails = 0;
        Ok(replacement)
    }

    pub fn enroll_admin(&mut self, code: &str, password: &str, confirmation: &str) -> Result<(), String> {
        let Some(pending) = self.enrollment.filter(|_| self.accounts.is_empty()) else {
            return Err("Administrator enrollment is not available".into());
        };
        self.check_hold()?;
        if !Self::code_matches(code, &pending.setup) {
            return Err(self.failed_attempt("Incorrect setup code"));
        }
        if !Self::strong_admin_password(password) || password == code
            || pending.recovery.is_some_and(|r| Self::code_matches(password, &r)) {
            return Err("Use a different password of 15 to 64 printable characters".into());
        }
        if password != confirmation { return Err("Passwords do not match".into()); }
        let (admin, mut file_key) = Account::create(0, "admin", true, password, "/root", None);
        zeroize::Zeroize::zeroize(&mut file_key);
        // Replacing the pending record consumes the code in the same journal
        // transaction that writes the only admin account. On ambiguous I/O
        // failure stay locked; only a remount can decide which state survived.
        self.enrollment = None;
        let body = format_users(core::slice::from_ref(&admin));
        self.fs.write_file(&Cred::KERNEL, seed::USERS, body.as_bytes(), false)
            .and_then(|_| self.fs.sync())
            .map_err(|_| String::from("Could not save setup; restart and check the disk"))?;
        let _ = mended::copy_accounts(&mut self.fs.root, &body);
        self.fs.require_encryption(0);
        self.accounts.push(admin);
        self.fails = 0;
        self.index_dirty = true;
        Ok(())
    }

    /// Where a person's accessibility and language choices are kept (one `key value` per line).
    pub const PREFS: &'static str = ".aura-prefs";

    /// Remembers one accessibility or language choice for the signed-in person (best effort: a full or
    /// read-only volume leaves the choice for this session only).
    fn save_pref(&mut self, key: &str, value: &str) {
        let c = self.cred();
        let path = format!("{}/{}", self.me.home.trim_end_matches('/'), Self::PREFS);
        let old = self.fs.read_small(&c, &path, SMALL_MOST).ok().map(|d| String::from_utf8_lossy(&d).into_owned()).unwrap_or_default();
        let mut text: String = old.lines().filter(|l| l.split(' ').next() != Some(key) && !l.trim().is_empty()).take(32)
            .map(|l| format!("{}\n", l)).collect();
        text.push_str(&format!("{} {}\n", key, value));
        let _ = self.fs.write_file(&c, &path, text.as_bytes(), false);
    }

    pub fn cred(&self) -> Cred { Cred { uid: self.me.uid, admin: self.me.admin } }

    /// The longest line an app may log, and the size at which its log moves to `<app>.log.1`.
    pub const APPLOG_LINE_MAX: usize = 240;
    pub const APPLOG_FILE_MAX: usize = 64 * 1024;

    /// A program name fit for a log file name: letters, digits, `-`, `_` and `.`, at most 40, not starting with `.`.
    pub fn applog_name(app: &str) -> Option<String> {
        let ok = !app.is_empty() && app.len() <= 40 && !app.starts_with('.') && app.chars().all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.'));
        ok.then(|| String::from(app))
    }

    /// Where the log of `app` is.
    pub(crate) fn applog_path(&self, app: &str) -> String { format!("{}/Library/Logs/{}.log", self.me.home.trim_end_matches('/'), app) }

    /// Adds one line to `app`'s log in the signed-in person's `~/Library/Logs` (made on first use), as them: the
    /// clock, the uptime in ms, the pid, then the text (control characters dropped, at most `APPLOG_LINE_MAX`).
    /// Beyond `APPLOG_FILE_MAX` the log moves to `<app>.log.1`, replacing the older one.
    pub fn applog_append(&mut self, app: &str, pid: u32, text: &str) -> Result<(), String> {
        self.applog_append_checked(app, pid, text, &mut |_| Ok(()))
    }

    /// Adds an app-log line subject to the caller's mutation guard. Check
    /// the generated destination before creating anything, and the rotated
    /// path before replacing it (including recovery from a corrupt tail).
    pub fn applog_append_checked(&mut self, app: &str, pid: u32, text: &str, check: &mut dyn FnMut(&str) -> Result<(), String>) -> Result<(), String> {
        let app = Self::applog_name(app).ok_or_else(|| String::from("that program name cannot name a log"))?;
        let text: String = text.chars().filter(|ch| !ch.is_control()).take(Self::APPLOG_LINE_MAX).collect();
        if text.trim().is_empty() { return Err(String::from("nothing to log")); }
        let c = self.cred();
        let path = self.applog_path(&app);
        check(&path)?;
        let lib = format!("{}/Library", self.me.home.trim_end_matches('/'));
        let dir = format!("{}/Logs", lib);
        for d in [&lib, &dir] {
            if !self.fs.exists(&c, d) { self.fs.make_dir(&c, d).map_err(|e| String::from(e.as_str()))?; }
        }
        let mut aside = |fs: &mut vfs::Vfs<D>| {
            let old = format!("{}.1", path);
            check(&old)?;
            if fs.exists(&c, &old) { fs.remove(&c, &old).map_err(|e| String::from(e.as_str()))?; }
            fs.rename(&c, &path, &old).map_err(|e| String::from(e.as_str()))
        };
        if self.fs.stat(&c, &path).map_or(0, |s| s.size) >= Self::APPLOG_FILE_MAX as u64 { aside(&mut self.fs)?; }
        let line = format!("{} {} [{}] {}\n", self.host.clock_text(), self.host.uptime_ms(), pid, text);
        // Nothing can be added to one with a damaged end.
        let mut r = self.fs.write_file(&c, &path, line.as_bytes(), true);
        if r == Err(FsError::Corrupt) { aside(&mut self.fs)?; r = self.fs.write_file(&c, &path, line.as_bytes(), true); }
        r.map_err(|e| String::from(e.as_str()))
    }

    /// `applog [line] <text>` (as the shell; `line` lets a text start with `show` or `list`), `applog show <app> [n]` (the newest n lines, 20 by default), `applog list`.
    fn printers(&mut self) -> Vec<printers::Printer> {
        self.fs.read_file(&Cred::KERNEL, printers::FILE).map(|b| printers::parse(&String::from_utf8_lossy(&b))).unwrap_or_default()
    }

    /// What `print` answers in its first line.
    fn print_said(&mut self, a: &[&str]) -> Result<String, String> {
        let c = self.cred();
        let mut out = Vec::new();
        self.print_call(&c, a, &mut out);
        let line = out.first().cloned().unwrap_or_default();
        let text = style::strip(&line);
        if line.starts_with(style::OK) { Ok(text) } else { Err(text.trim_start_matches("print: ").to_string()) }
    }

    /// `print`: files to the parallel port or to a network printer (the print service), and the printer list.
    fn print_call(&mut self, c: &Cred, a: &[&str], out: &mut Vec<String>) {
        let name = "print";
        let list = self.printers();
        match a {
            [] => out.push(err(name, "usage: print <file> [on <printer>|lpt] [copies <n>] [pages 1-3,5] [two-sided] [grey] [paper <size>] | status | printers | find | found | add <name> <address|number found> | default <name> | trust <name> [<fingerprint>] | remove <name> | check <name> | cancel <job>")),
            ["status"] => {
                out.extend(self.host.printer_status());
                // What each printer can do is in `print printers`, in words.
                out.extend(self.host.print_queue_for(c.uid, c.admin).into_iter().filter(|l| !l.starts_with("  can ")));
            }
            ["printers"] => {
                out.push(format!("{}Printers", style::HEAD));
                let q = self.host.print_queue();
                if list.is_empty() { out.push(String::from("  none yet; `print <file>` uses the parallel port (LPT1)")); }
                for (i, p) in list.iter().enumerate() {
                    out.push(format!("  {:<16} {}{}{}", p.name, p.uri, if i == 0 { "   (default)" } else { "" }, if !p.tls() { "" } else if p.pin.is_empty() { "   (not trusted yet)" } else { "   (encrypted)" }));
                    if let Some(about) = printers::heard(&q, &p.uri).1.map(|c| c.about()).filter(|a| !a.is_empty()) { out.push(format!("  {:<16} {}", "", about)); }
                }
            }
            ["find"] => match self.host.print_find() {
                Ok(()) => out.push(format!("{}looking for printers on the network; `print found` lists them in a few seconds", style::OK)),
                Err(e) => out.push(err(name, &e)),
            },
            ["found"] => {
                let q = self.host.print_queue();
                let mut lines: Vec<String> = q.iter().filter(|l| l.starts_with("  found ") || l.starts_with("  looking ")).cloned().collect();
                if lines.is_empty() { lines.push(String::from("  none on USB; `print find` looks for printers on the network")); }
                else if c.admin && !printers::found(&q).is_empty() { lines.push(String::from("  `print add <name> <number>` adds one")); }
                out.push(format!("{}Printers found", style::HEAD));
                out.extend(lines);
            }
            ["add", n, u] => {
                if !c.admin { out.push(err(name, "only an admin adds printers")); return; }
                if !printers::valid_name(n) { out.push(err(name, "a printer name is letters, digits, - _ and ., at most 32 (and not a word print uses)")); return; }
                let found = match u.parse::<usize>() {
                    Err(_) => None,
                    Ok(k) => match printers::found(&self.host.print_queue()).into_iter().find(|f| f.0 == k) {
                        Some(f) => Some(f.1),
                        None => { out.push(err(name, "no printer of that number was found (see print found)")); return; }
                    },
                };
                let u = match printers::address(found.as_deref().unwrap_or(u)) { Ok(u) => u, Err(e) => { out.push(err(name, e)); return; } };
                let mut list = list;
                if list.iter().any(|p| p.name == *n) { out.push(err(name, "a printer of that name is already there (remove it first)")); return; }
                if list.len() >= printers::MAX { out.push(err(name, "the list is full")); return; }
                list.push(printers::Printer { name: String::from(*n), uri: u.clone(), pin: String::new() });
                if let Err(e) = self.fs.write_file(&Cred::KERNEL, printers::FILE, printers::text(&list).as_bytes(), false) { out.push(err(name, e.as_str())); return; }
                self.audit(None, &format!("printer {} added ({})", n, u));
                out.push(format!("{}printer '{}' added: {}{}", style::OK, n, u, if list.len() == 1 { " (the default)" } else { "" }));
                match self.host.print_check(&u, "") {
                    Ok(()) if u.starts_with("ipps://") => out.push(format!("  nothing is printed on it until its certificate is trusted: print trust {}", n)),
                    Ok(()) => out.push(String::from("  asking it what it is: see print status")),
                    Err(e) => out.push(format!("  not checked: {}", e)),
                }
            }
            ["trust", n, typed @ ..] if typed.len() <= 1 => {
                let mut list = list;
                let Some(p) = list.iter_mut().find(|p| p.name == *n) else { out.push(err(name, "no printer of that name (see print printers)")); return; };
                if !p.tls() { out.push(err(name, "only an ipps:// printer has a certificate")); return; }
                let Some(cert) = printers::certificate(&self.host.print_queue(), &p.uri) else {
                    match self.host.print_check(&p.uri, "") {
                        Ok(()) => out.push(err(name, "it has not shown a certificate yet; asking it now, try again in a few seconds")),
                        Err(e) => out.push(err(name, &e)),
                    }
                    return;
                };
                let Some(typed) = typed.first() else {
                    out.push(format!("{}Certificate of '{}'", style::HEAD, n));
                    out.push(format!("  SHA-256 {}", printers::grouped(&cert)));
                    out.push(String::from(if p.pin == cert { "  this is the one trusted" } else if p.pin.is_empty() { "  not trusted yet" } else { "  NOT the one trusted before: it was replaced, or something else answers at its address" }));
                    if p.pin != cert { out.push(format!("  compare it with the printer's own (its settings page or panel), then: print trust {} <its first 16 digits or more>", n)); }
                    return;
                };
                if !c.admin { out.push(err(name, "only an admin trusts a printer")); return; }
                if !printers::confirms(typed, &cert) { out.push(err(name, "that is not the start of the certificate it shows (16 digits or more; see print trust)")); return; }
                p.pin = cert.clone();
                let uri = p.uri.clone();
                if let Err(e) = self.fs.write_file(&Cred::KERNEL, printers::FILE, printers::text(&list).as_bytes(), false) { out.push(err(name, e.as_str())); return; }
                self.audit(None, &format!("printer {} trusted (certificate {})", n, cert));
                out.push(format!("{}printer '{}' is trusted by its certificate; documents go to it encrypted", style::OK, n));
                let _ = self.host.print_check(&uri, &cert);
            }
            ["default", n] => {
                if !c.admin { out.push(err(name, "only an admin chooses the default printer")); return; }
                let mut list = list;
                let Some(at) = list.iter().position(|p| p.name == *n) else { out.push(err(name, "no printer of that name (see print printers)")); return; };
                list[..=at].rotate_right(1);
                if let Err(e) = self.fs.write_file(&Cred::KERNEL, printers::FILE, printers::text(&list).as_bytes(), false) { out.push(err(name, e.as_str())); return; }
                self.audit(None, &format!("printer {} is the default", n));
                out.push(format!("{}printer '{}' is the default", style::OK, n));
            }
            ["remove", n] => {
                if !c.admin { out.push(err(name, "only an admin removes printers")); return; }
                let mut list = list;
                let before = list.len();
                list.retain(|p| p.name != *n);
                if list.len() == before { out.push(err(name, "no printer of that name")); return; }
                if let Err(e) = self.fs.write_file(&Cred::KERNEL, printers::FILE, printers::text(&list).as_bytes(), false) { out.push(err(name, e.as_str())); return; }
                self.audit(None, &format!("printer {} removed", n));
                out.push(format!("{}printer '{}' removed", style::OK, n));
            }
            ["check", n] => match list.iter().find(|p| p.name == *n) {
                None => out.push(err(name, "no printer of that name (see print printers)")),
                Some(p) => match self.host.print_check(&p.uri, &p.pin) { Ok(()) => out.push(format!("{}asking {} what it is: see print status", style::OK, p.uri)), Err(e) => out.push(err(name, &e)) },
            },
            ["cancel", j] => {
                if !c.admin { out.push(err(name, "only an admin cancels jobs")); return; }
                match j.parse::<u32>() {
                    Ok(no) => match self.host.print_cancel(no) { Ok(()) => out.push(format!("{}asked the print service to cancel job {}", style::OK, no)), Err(e) => out.push(err(name, &e)) },
                    Err(_) => out.push(err(name, "a job is a number (see print status)")),
                }
            }
            [f, rest @ ..] => {
                let (on, how) = match printers::job(rest) { Ok(j) => j, Err(e) => { out.push(err(name, e)); return; } };
                let target = match on.as_deref() {
                    None => list.first().cloned(),
                    Some("lpt") => None,
                    Some(p) => match list.iter().find(|x| x.name == p) { Some(x) => Some(x.clone()), None => { out.push(err(name, "no printer of that name (see print printers)")); return; } },
                };
                if target.is_none() && how != Default::default() { out.push(err(name, "the parallel port prints the file as it is: nothing can be chosen")); return; }
                let p = self.abs(f);
                if !self.mac_allows(c, &p, false) { self.audit_denial(None, &format!("print refused: {} is above this account's clearance", p)); out.push(err(name, "above your clearance")); return; }
                let data = match self.fs.read_small(c, &p, PRINT_MOST) {
                    Ok(d) => Document::Whole(d),
                    Err(FsError::TooLarge) if target.is_none() => { out.push(err(name, format!("the document is larger than {}", human(PRINT_MOST as u64)))); return; }
                    Err(FsError::TooLarge) => match self.fs.hold(c, &p) {
                        Ok(h) => Document::Held(h),
                        Err(FsError::Unsupported) => { out.push(err(name, format!("a program has it open, and it is larger than {}: close it there first", human(PRINT_MOST as u64)))); return; }
                        Err(e) => { out.push(err(name, e.as_str())); return; }
                    },
                    Err(e) => { out.push(err(name, e.as_str())); return; }
                };
                match (target, data) {
                    (None, Document::Held(h)) => self.fs.release(h),
                    (None, Document::Whole(data)) => match self.host.print(&data) {
                        Ok(m) => { self.audit(None, &format!("printed {} ({} bytes)", p, data.len())); out.push(format!("{}{}: {}", style::OK, self.pretty(&p), m)); }
                        Err(e) => out.push(err(name, &e)),
                    },
                    (Some(printers::Printer { name: pn, uri: u, pin }), data) => {
                        if u.starts_with("ipps://") && pin.is_empty() { self.unheld(data); out.push(err(name, format!("'{}' is not trusted yet (an admin: print trust {})", pn, pn))); return; }
                        // What it said it can do; one that was not heard yet is asked with the job.
                        if let Some(why) = printers::heard(&self.host.print_queue(), &u).1.and_then(|can| how.refused_by(&can.with(printers::format_of(&p)))) { self.unheld(data); out.push(err(name, format!("'{}' cannot do that: {}", pn, why))); return; }
                        let len = data.len();
                        if len == 0 { out.push(err(name, "the file is empty")); return; }
                        let job = p.rsplit('/').next().unwrap_or("document");
                        let user = self.accounts.iter().find(|a| a.uid == c.uid).map(|a| a.name.clone()).unwrap_or_else(|| format!("uid-{}", c.uid));
                        match self.host.print_net_for(c.uid, &u, job, &user, printers::format_of(job), &pin, &how.text(), data) {
                            Ok(no) => {
                                self.audit(None, &format!("printed {} ({} bytes) on {} as job {}", p, len, pn, no));
                                out.push(format!("{}{}: job {} for '{}' ({} bytes, {}); see print status", style::OK, self.pretty(&p), no, pn, len, printers::format_of(job)));
                            }
                            Err(e) => out.push(err(name, &e)),
                        }
                    }
                }
            }
        }
    }

    /// A document that is not printed after all.
    fn unheld(&mut self, d: Document) { if let Document::Held(h) = d { self.fs.release(h); } }

    fn applog_call(&mut self, a: &[&str], out: &mut Vec<String>) {
        let name = "applog";
        let c = self.cred();
        let dir = format!("{}/Library/Logs", self.me.home.trim_end_matches('/'));
        match a {
            [] => out.push(String::from("usage: applog <text> | show <app> [n] | list")),
            ["list"] => {
                let mut logs: Vec<(String, u64)> = self.fs.list(&c, &dir).unwrap_or_default().into_iter()
                    .filter(|e| e.name.ends_with(".log")).map(|e| (e.name.clone(), e.size)).collect();
                logs.sort();
                out.push(format!("{}Program logs in {}", style::HEAD, dir));
                if logs.is_empty() { out.push(String::from("  none")); }
                for (n, size) in logs { out.push(format!("  {:<32} {} bytes", n.trim_end_matches(".log"), size)); }
            }
            ["show", app, rest @ ..] => {
                let Some(app) = Self::applog_name(app) else { return out.push(err(name, "that program name cannot name a log")) };
                let n = rest.first().and_then(|n| n.parse::<usize>().ok()).unwrap_or(20).clamp(1, 500);
                match self.fs.read_small(&c, &format!("{}/{}.log", dir, app), SMALL_MOST) {
                    Err(FsError::TooLarge) => out.push(err(name, "that log is too long to be one of a program")),
                    Err(_) => out.push(format!("applog: {} has logged nothing", app)),
                    Ok(d) => {
                        let text = String::from_utf8_lossy(&d);
                        let lines: Vec<&str> = text.lines().collect();
                        out.push(format!("{}{} log, newest {} of {} line(s)", style::HEAD, app, n.min(lines.len()), lines.len()));
                        for l in &lines[lines.len().saturating_sub(n)..] { out.push(format!("  {}", l)); }
                    }
                }
            }
            ["line", words @ ..] | words => match self.applog_append("aush", 0, &words.join(" ")) { Ok(()) => out.push(String::from("applog: logged")), Err(e) => out.push(err(name, &e)) },
        }
    }

    /// Call after mounting or ejecting a disk so Find sees the change.
    pub fn mounts_changed(&mut self) { self.index_dirty = true; }

    fn access_text(&self, a: Access) -> String {
        match a { Access::Admin => String::from("admin only"), Access::Everyone => String::from("everyone"), Access::User(u) => format!("{} and admin", self.owner_name(u)) }
    }
    pub fn udsp_user(&self) -> User { User::new(&self.me.name, self.me.admin) }

    /// `volumes unlock|lock|encrypt|keys|rekey|erase`: encrypted disks under /media (admin only).
    fn volume_keys(&mut self, c: &Cred, a: &[&str], r: &mut Run) {
        let name = "volumes";
        let now = self.host.epoch();
        let fail = |r: &mut Run, e: FsError| r.lines.push(err(name, match e {
            FsError::Denied if !c.admin => "only the admin manages encrypted disks",
            FsError::Denied => "wrong passphrase",
            FsError::NotFound => "no such disk (see `volumes`)",
            FsError::Unsupported => "not an encrypted disk",
            FsError::Busy => "a key rotation is already running, or that is the last passphrase",
            FsError::TooLarge => "all 8 passphrase slots are used",
            FsError::InvalidName => "give a passphrase of at least 8 characters",
            e => e.as_str(),
        }));
        let short = |p: &str| p.chars().count() < 8;
        match (a[0], a.len()) {
            ("unlock", 3) => match self.fs.unlock_volume(c, a[1], a[2].as_bytes(), now) {
                Ok(m) => { self.index_dirty = true; r.lines.push(format!("{}{} unlocked and mounted at /media/{} (admin only until you `grant` it)", style::OK, a[1], m)); }
                Err(e) => fail(r, e),
            },
            ("lock", 2) => match self.fs.lock_volume(c, a[1]) {
                Ok(src) => {
                    if self.cwd.starts_with("/media/") { self.cwd = self.me.home.clone(); }
                    self.index_dirty = true;
                    r.lines.push(format!("{}synced and locked; its keys left memory (`volumes unlock {} <passphrase>`)", style::OK, src));
                }
                Err(e) => fail(r, e),
            },
            ("encrypt", 3) | ("encrypt", 4) => {
                if short(a[2]) { return fail(r, FsError::InvalidName); }
                match self.fs.encrypt_volume(c, a[1], a[2].as_bytes(), users::cost(), a.get(3).copied().unwrap_or("Encrypted"), now) {
                    Ok(m) => { self.index_dirty = true; r.lines.push(format!("{}{} is now an encrypted AuraFS disk, mounted at /media/{}", style::OK, a[1], m)); }
                    Err(e) => fail(r, e),
                }
            }
            ("keys", 4) if a[2] == "add" || a[2] == "remove" => {
                if !c.admin { return fail(r, FsError::Denied); }
                if a[2] == "add" && short(a[3]) { return fail(r, FsError::InvalidName); }
                let Some(i) = self.fs.find_mount(a[1]) else { return fail(r, FsError::NotFound) };
                let Some(k) = self.fs.mounts[i].vol.crypto() else { return fail(r, FsError::Unsupported) };
                let res = if a[2] == "add" { k.add_passphrase(a[3].as_bytes(), users::cost()) } else { k.remove_passphrase(a[3].as_bytes()) };
                let n = k.info().slots;
                match res {
                    Ok(slot) => r.lines.push(format!("{}passphrase {} slot {}; {} of 8 slots in use", style::OK, if a[2] == "add" { "added in" } else { "removed from" }, slot, n)),
                    Err(e) => fail(r, e),
                }
            }
            ("rekey", 2) => {
                if !c.admin { return fail(r, FsError::Denied); }
                let Some(i) = self.fs.find_mount(a[1]) else { return fail(r, FsError::NotFound) };
                let Some(k) = self.fs.mounts[i].vol.crypto() else { return fail(r, FsError::Unsupported) };
                match k.rekey() {
                    Ok(()) => r.lines.push(format!("{}rotating the data key of {} blocks; the disk stays in use (`volumes keys {}` shows progress)", style::OK, k.info().blocks, a[1])),
                    Err(e) => fail(r, e),
                }
            }
            ("keys", 2) => {
                if !c.admin { return fail(r, FsError::Denied); }
                let Some(i) = self.fs.find_mount(a[1]) else { return fail(r, FsError::NotFound) };
                let Some(k) = self.fs.mounts[i].vol.crypto() else { return fail(r, FsError::Unsupported) };
                let info = k.info();
                r.lines.push(format!("{}{}", style::HEAD, a[1]));
                r.lines.push(String::from("  cipher    BEAR wide-block (keyed SHA-256 and XChaCha20), block number as tweak"));
                r.lines.push(format!("  slots     {} of 8 passphrases (Argon2id), master key wraps the data key", info.slots));
                r.lines.push(match info.rekey {
                    Some(p) => format!("  rotation  {} of {} blocks re-encrypted ({}%)", p, info.blocks, p * 100 / info.blocks.max(1)),
                    None => format!("  rotation  none running; header generation {}", info.generation),
                });
            }
            ("erase", 2) => match self.fs.erase_volume(c, a[1]) {
                Ok(()) => r.lines.push(format!("{}{}: keys destroyed; its contents can never be read again", style::OK, a[1])),
                Err(e) => fail(r, e),
            },
            _ => r.lines.push(err(name, "usage: volumes [unlock <disk> <passphrase> | lock <name> | encrypt <disk> <passphrase> [label] | keys <name> [add|remove <passphrase>] | rekey <name> | erase <disk>]")),
        }
    }

    /// An account by name, or `#<uid>` for a number.
    fn uid_named(&self, u: &str) -> Option<u32> {
        if let Some(n) = u.strip_prefix('#') { return n.parse().ok(); }
        self.accounts.iter().find(|a| a.name == u).map(|a| a.uid)
    }

    fn owner_name(&self, uid: u32) -> String {
        if uid == aurafs::SYSTEM_UID { return String::from("system"); }
        self.accounts.iter().find(|a| a.uid == uid).map(|a| a.name.clone()).unwrap_or_else(|| format!("#{}", uid))
    }

    /// Expands `~` and resolves relative paths against the current folder.
    pub fn abs(&self, p: &str) -> String {
        if p == "~" { return self.me.home.clone(); }
        if let Some(rest) = p.strip_prefix("~/") { return normalize(&self.me.home, rest); }
        normalize(&self.cwd, p)
    }

    /// Shows home-relative paths as `~/...`.
    pub fn pretty(&self, p: &str) -> String {
        if p == self.me.home { return String::from("~"); }
        match p.strip_prefix(self.me.home.as_str()) {
            Some(r) if r.starts_with('/') => format!("~{}", r),
            _ => p.to_string(),
        }
    }

    pub fn index_len(&mut self) -> usize { self.ensure_index(); self.index.len() }

    fn ensure_index(&mut self) {
        if !self.index_dirty { return; }
        let mut rows: Vec<(String, String, NodeKind, Sphere, u32)> = Vec::new();
        for root in SEARCH_ROOTS {
            let _ = self.fs.walk(&Cred::KERNEL, root, &mut |path, it| {
                rows.push((it.name.clone(), path.to_string(), it.kind, it.sphere, it.owner));
            });
        }
        let mut idx = Index::new();
        for (name, path, kind, sphere, owner) in rows {
            let vis = match sphere {
                Sphere::Private => Visibility::Private(self.owner_name(owner)),
                Sphere::Public => Visibility::Public,
                Sphere::System => Visibility::System,
            };
            // Anything inside a bundle is part of the app, not a file of its own.
            if path.contains(".app/") { continue; }
            let (name, kind) = match kind {
                NodeKind::Dir if name.ends_with(".app") => (name.trim_end_matches(".app").to_string(), Kind::App),
                NodeKind::Dir => (name, Kind::Folder),
                NodeKind::App => (name.trim_end_matches(".app").to_string(), Kind::App),
                _ => (name, Kind::Document),
            };
            idx.add(&name, &path, kind, vis);
        }
        for s in ["Display", "Keyboard", "Users & Privacy", "Network", "Reports & Diagnostics"] {
            idx.add(s, &format!("settings://{}", s), Kind::Setting, Visibility::System);
        }
        self.index = idx;
        self.index_dirty = false;
    }

    fn admin_public(&self) -> Option<[u8; 32]> {
        self.accounts.iter().find(|a| a.admin).and_then(|a| a.vault.as_ref()?.admin_public)
    }

    /// Checks `pin` for account `uid`, upgrades old records, and unlocks that
    /// account's files (and, for the admin, every escrowed key). Other keys
    /// are erased first. Returns status lines.
    /// Checks the admin's PIN or password for an elevation request, without signing anyone in or touching
    /// file keys. Shares the sign-in attempt counter and pause, so it cannot be used to guess faster.
    /// Returns the admin account's uid and name.
    pub fn confirm_admin(&mut self, pin: &str) -> Result<(u32, String), String> {
        self.check_hold()?;
        let Some(acc) = self.accounts.iter().find(|a| a.admin).cloned() else { return Err(String::from("no admin account")) };
        if users::check(&acc, pin).is_none() {
            self.audit_denial(Some(&acc.name), "elevation refused: wrong admin PIN");
            return Err(self.failed_attempt("wrong PIN"));
        }
        if !self.fixtures && (pin == "admin" || pin == "0000") {
            return Err(self.failed_attempt("Public admin password retired; restore on a fresh install"));
        }
        self.fails = 0;
        Ok((acc.uid, acc.name))
    }

    /// Nobody is signed in at the screen any more: what was going on for them ends, and their file key (for the admin also
    /// everybody's that came with it) leaves the memory. Who it was.
    pub fn sign_out(&mut self) -> String {
        let who = core::mem::replace(&mut self.me, guest());
        self.audit(Some(&who.name), "signed out");
        self.end_work_of(who.uid);
        if let Some(p) = self.picture.take() { self.fs.abandon(p.file); }
        // What a background session has on its screen comes back with it.
        if self.keep_keys.is_empty() { self.shown = 0; }
        let _ = self.fs.sync();
        self.lock_keys_except(NOBODY);
        self.went.clear();
        (self.cwd, self.index_dirty) = (self.me.home.clone(), true);
        who.name
    }

    /// Erases every file key in memory except `uid`'s and those of sessions kept in the background.
    pub fn lock_keys_except(&mut self, uid: u32) {
        let keep: Vec<(u32, aurafs::Keys)> = self.keep_keys.iter().chain(core::iter::once(&uid)).filter_map(|u| self.fs.key_of(*u).map(|k| (*u, k))).collect();
        self.fs.lock_all();
        for (u, k) in keep { self.fs.unlock(u, k); }
    }

    pub fn sign_in(&mut self, uid: u32, pin: &str) -> Result<Vec<String>, String> {
        self.check_hold()?;
        let Some(i) = self.accounts.iter().position(|a| a.uid == uid) else { return Err(String::from("no such account")) };
        let acc = self.accounts[i].clone();
        let Some(u) = users::check(&acc, pin) else {
            self.audit_denial(Some(&acc.name), "sign-in refused: wrong PIN");
            return Err(self.failed_attempt("wrong PIN"));
        };
        if acc.admin && !self.fixtures && (pin == "admin" || pin == "0000") {
            return Err(self.failed_attempt("Public admin password retired; restore on a fresh install"));
        }
        self.fails = 0;
        let mut notes = Vec::new();
        let apub = self.admin_public();
        let mut dirty = false;
        let (fk, xs) = match (u.kek, acc.vault.is_some()) {
            (Some(kek), true) => {
                let fk = acc.file_key(&kek).ok_or_else(|| String::from("key vault damaged: the file key failed authentication"))?;
                let xs = if acc.admin { Some(acc.escrow_secret(&kek).ok_or_else(|| String::from("key vault damaged: escrow key failed authentication"))?) } else { None };
                if !acc.admin && acc.vault.as_ref().map(|v| v.escrow.is_none()).unwrap_or(false) {
                    if let Some(p) = apub { self.accounts[i].set_escrow(&p, &fk); dirty = true; notes.push(String::from("file key escrowed to the admin")); }
                }
                (fk, xs)
            }
            _ => {
                let (fk, xs) = self.accounts[i].rekey(pin, None, None, apub);
                dirty = true;
                notes.push(format!("PIN storage upgraded to {} and a file encryption key created", users::scheme(&self.accounts[i])));
                (fk, xs)
            }
        };
        if dirty { self.save_accounts().map_err(|e| String::from(e.as_str()))?; }
        self.lock_keys_except(uid);
        self.fs.unlock(uid, fk);
        let mut moved = self.fs.encrypt_owned(uid).unwrap_or(0);
        if let Some(xs) = xs {
            let others: Vec<Account> = self.accounts.iter().filter(|a| a.uid != uid).cloned().collect();
            let mut n = 0;
            for o in others {
                if let Some(k) = o.escrowed_key(&xs) { self.fs.unlock(o.uid, k); moved += self.fs.encrypt_owned(o.uid).unwrap_or(0); n += 1; }
            }
            notes.push(format!("admin escrow: unlocked {} other account(s)", n));
            if let Some(b) = self.backup_unseal(&xs) { notes.push(b); }
            self.audit_unseal(&xs);
        }
        self.audit(Some(&acc.name), "signed in");
        if moved > 0 { notes.push(format!("encrypted {} file(s) that were still stored as plaintext", moved)); }
        // The file key was being changed when the power went, or not all files could get the new one.
        if let (Some(_), Some(kek)) = (fk.before, u.kek) {
            notes.push(match self.change_keys(i, &kek) {
                Ok((done, 0)) => format!("the change of the file key that was begun is complete: {} more file(s) re-encrypted; the old key opens nothing now", done),
                Ok((_, left)) => format!("{} file(s) still have the file key from before: {}", left, KEY_LEFT),
                Err(e) => format!("the change of the file key is not complete: {}", e.as_str()),
            });
        }
        Ok(notes)
    }

    /// Keeps `keys` as the file key of `accounts[i]`, for the one who has the PIN (`kek`) and for the administrator, in the
    /// list and in its copy. If that fails all is as before.
    fn keep_keys_of(&mut self, i: usize, kek: &[u8; 32], keys: &aurafs::Keys) -> Result<(), FsError> {
        let (saved, to) = (self.accounts[i].clone(), self.admin_public());
        self.accounts[i].set_file_key(kek, keys, to);
        let r = self.save_accounts().and_then(|()| if mended::copied(&mut self.fs.root) { Ok(()) } else { Err(FsError::NoSpace) });
        if r.is_err() { self.accounts[i] = saved; let _ = self.save_accounts(); }
        if self.me.uid == self.accounts[i].uid { self.me = self.accounts[i].clone(); }
        r
    }
    /// Encrypts again what files of `accounts[i]` have the key from before, and forgets that key if all have the new one.
    /// Answers how many it did, and how many are left.
    fn change_keys(&mut self, i: usize, kek: &[u8; 32]) -> Result<(u32, u32), FsError> {
        let uid = self.accounts[i].uid;
        let (done, left) = self.fs.rekey_rest(uid)?;
        if left > 0 { return Ok((done, left)); }
        let now = self.fs.key_of(uid).ok_or(FsError::Locked)?.now;
        self.keep_keys_of(i, kek, &now.into())?;
        self.fs.rekey_end(uid);
        Ok((done, 0))
    }

    fn save_accounts(&mut self) -> Result<(), FsError> {
        let body = format_users(&self.accounts);
        // (Never as a file that takes its folder's rights, should it be gone.)
        mended::put_own(&mut self.fs.root, seed::USERS, body.as_bytes())?;
        // The disk may have no room for the copy; it is made at the next start then.
        let _ = mended::copy_accounts(&mut self.fs.root, &body);
        Ok(())
    }

    /// A person sets the clock, by the wall clock of the system's time zone.
    fn clock_by_hand(&mut self, day: &str, time: &str) -> Result<String, String> {
        let t = moment(day, time, self.host.zone()).ok_or_else(|| format!("{} {} is no date and time; write them as 2026-12-25 17:30 or 2026-12-25 17:30:15", day, time))?;
        let who = self.me.name.clone();
        self.host.clock_set(t, &who).map(|()| format!("set to {} {}", day, time))
    }

    /// Runs one command line.
    pub fn exec(&mut self, line: &str) -> Run {
        let mut r = Run::default();
        let argv = tokenize(line);
        let Some(word) = argv.first() else { return r };
        let Some(id) = resolve(word) else {
            r.lines.push(err(word, "unknown call. Type `calls` to list them."));
            let common = |n: &str| n.bytes().zip(word.bytes()).take_while(|(a, b)| a == b).count();
            let best = CALLS.iter().map(|c| common(c.name)).max().unwrap_or(0);
            let near: Vec<&str> = if best == 0 { Vec::new() } else {
                CALLS.iter().filter(|c| common(c.name) == best).map(|c| c.name).take(3).collect()
            };
            if !near.is_empty() { r.lines.push(format!("{}  did you mean: {}", style::DIM, near.join(", "))); }
            return r;
        };
        let name = def(id).map(|d| d.name).unwrap_or("?");
        let args: Vec<&str> = argv[1..].iter().map(|s| s.as_str()).collect();
        self.dispatch_audited(id, name, &args, &mut r);
        if let Some(n) = r.later.take() { r.lines = self.job_through(n); }
        r
    }

    /// `attest [log | <nonce-hex> [to <file>]]`.
    fn attest_call(&mut self, c: &Cred, a: &[&str], out: &mut Vec<String>) {
        let name = "attest";
        match a {
            [] | ["log"] => {
                let (status, log) = self.host.measured_boot();
                out.push(format!("{}Measured boot  -  {}", style::HEAD, status));
                for p in [9u8, 10] {
                    let n = log.iter().filter(|l| l.split(' ').nth(1) == Some(&p.to_string())).count();
                    out.push(format!("  PCR {:<3} {} measurement(s){}", p, n, if p == 9 { " (kernel, built-in programs, drivers, revocation list)" } else { " (programs started)" }));
                }
                if a == ["log"] {
                    for l in log { let f: Vec<&str> = l.splitn(4, ' ').collect(); if f.len() == 4 { out.push(format!("  {:>2}  {}  {}", f[1], &f[2][..16], f[3])); } }
                } else { out.push(format!("{}  `attest log` lists them; `attest <nonce> to <file>` writes a report for scripts/attest-verify.py", style::DIM)); }
            }
            [nonce, rest @ ..] if rest.is_empty() || (rest.len() == 2 && rest[0] == "to") => {
                let Some(n) = aurora_crypto::unhex(nonce).filter(|n| !n.is_empty() && n.len() <= 32) else { out.push(err(name, "the nonce is 1 to 32 bytes in hex, chosen by the verifier")); return };
                let report = match self.host.attest(&n) { Ok(r) => r, Err(e) => { out.push(err(name, e)); return; } };
                match rest {
                    [] => out.extend(report),
                    [_, file] => {
                        let p = self.abs(file);
                        let body = report.join("\n") + "\n";
                        match self.fs.write_file(c, &p, body.as_bytes(), false) {
                            Ok(()) => { self.index_dirty = true; out.push(format!("{}attestation report ({} lines) written to {}", style::OK, report.len(), self.pretty(&p))); }
                            Err(e) => out.push(err(name, e.as_str())),
                        }
                    }
                    _ => unreachable!(),
                }
            }
            _ => out.push(err(name, "usage: attest [log | <nonce-hex> [to <file>]]")),
        }
    }

    /// `diag [to <file>]`: the sections above as plain text, for a bug report. Shown in the terminal, or written
    /// to a file the caller may write.
    fn diag_call(&mut self, c: &Cred, a: &[&str], out: &mut Vec<String>) {
        let name = "diag";
        let file = match a {
            [] => None,
            ["to", f] => Some(self.abs(f)),
            _ => { out.push(err(name, "usage: diag [to <file>]")); return; }
        };
        let mut report = alloc::vec![
            String::from("AuroraOS diagnostic report"),
            format!("made {} by {}", self.host.clock_text(), self.me.name),
            format!("{} sections: {}", DIAG_SECTIONS.len(), DIAG_SECTIONS.join(", ")),
        ];
        for s in DIAG_SECTIONS {
            report.push(String::new());
            report.push(format!("== {}", s));
            let run = self.exec(s);
            report.extend(run.lines.iter().map(|l| style::strip(l)));
        }
        match file {
            None => out.extend(report),
            Some(p) => {
                let body = report.join("\n") + "\n";
                match self.fs.write_file(c, &p, body.as_bytes(), false) {
                    Ok(()) => { self.index_dirty = true; out.push(format!("{}diagnostic report ({} sections, {} lines) written to {}", style::OK, DIAG_SECTIONS.len(), report.len(), self.pretty(&p))); }
                    Err(e) => out.push(err(name, e.as_str())),
                }
            }
        }
    }

    /// `dispatch`, then a record in the audit log for calls that change who can do what.
    pub(crate) fn dispatch_audited(&mut self, id: u8, name: &str, a: &[&str], r: &mut Run) {
        let who = self.me.name.clone();
        self.dispatch(id, name, a, r);
        let Some(what) = audit::describe(id, a) else { return };
        match r.later { Some(n) => self.job_audit(n, who, what), None => self.audit_done(&who, &what, &r.lines) }
    }
    fn audit_done(&mut self, who: &str, what: &str, lines: &[String]) {
        if lines.iter().any(|l| l.starts_with(style::ERR)) { self.audit_denial(Some(who), &format!("{} (failed)", what)); }
        else { self.audit(Some(who), what); }
    }

    /// Runs one already-resolved call for the system-call path: the user-mode
    /// shell sends the call number and its arguments, the kernel runs it here
    /// with the credentials of the calling process (set in `me` by the kernel).
    pub fn call(&mut self, id: u8, args: &[&str]) -> Run {
        let mut r = Run::default();
        match def(id) {
            Some(d) => self.dispatch_audited(id, d.name, args, &mut r),
            None => r.lines.push(err("call", format!("{:#04x} is not in the call list", id))),
        }
        r
    }

    fn need(&self, args: &[&str], n: usize, name: &str, r: &mut Run) -> bool {
        if args.len() >= n { return true; }
        let usage = CALLS.iter().find(|c| c.name == name).map(|c| c.args).unwrap_or("");
        r.lines.push(err(name, format!("usage: {} {}", name, usage)));
        false
    }

    fn dispatch(&mut self, id: u8, name: &str, a: &[&str], r: &mut Run) {
        let c = self.cred();
        let out = &mut r.lines;
        macro_rules! fs_try { ($e:expr) => { match $e { Ok(v) => v, Err(e) => { out.push(err(name, e.as_str())); return; } } }; }
        // System Integrity: the built-in apps folder is sealed, whoever asks, admin included.
        for p in a.iter().take(apppkg::mutated_paths(id)) {
            if apppkg::system_integrity(&self.abs(p)) {
                out.push(err(name, "/System is sealed by System Integrity; nothing can change it while the system runs"));
                return;
            }
        }
        // Mandatory labels: nobody reads above their clearance, and contents never move to a lower level.
        if let Some(m) = self.mac_check(&c, id, a) {
            self.audit_denial(None, &format!("{} refused: {}", name, m));
            out.push(err(name, m));
            return;
        }
        if self.strict_surface && graphical(id) {
            out.push(err(name, format!("this is a desktop action: {}", desktop_hint(id))));
            return;
        }
        match id {
            // Formatted by the Aura Shell program in ring 3 from `CALL_LIST` and `CALL_STAT` (ABI 1.12) and the ABI
            // table it carries; the kernel no longer lays these out.
            SYSCALLS | LOOK | INFO | TREE => out.push(err(name, "is done by the Aura Shell program; programs use CALL_LIST and CALL_STAT")),
            CALLS_ => {
                if let Some(w) = a.first() {
                    match resolve(w).and_then(def) {
                        Some(d) => {
                            out.push(format!("{}{:#04x}  {} {}", style::HEAD, d.id, d.name, d.args));
                            out.push(format!("      {}", d.about));
                            if !d.alias.is_empty() { out.push(format!("{}      also answers to `{}`", style::DIM, d.alias)); }
                        }
                        None => out.push(err(name, "no such call")),
                    }
                    return;
                }
                out.push(format!("{}Aura Call List  -  {} calls", style::HEAD, CALLS.len()));
                for g in Group::ALL {
                    out.push(format!("{}{}", style::DIM, g.title()));
                    let mut v: Vec<&CallDef> = CALLS.iter().filter(|d| Group::of(d.id) == g).collect();
                    v.sort_by_key(|d| d.id);
                    for d in v {
                        let alias = if d.alias.is_empty() { String::from("-") } else { d.alias.to_string() };
                        out.push(format!("  {:#04x}  {:<8}{:<9}{}", d.id, d.name, alias, d.about));
                    }
                }
            }
            GO => {
                let p = self.abs(a.first().copied().unwrap_or("~"));
                let st = fs_try!(self.fs.stat(&c, &p));
                if st.kind != NodeKind::Dir { out.push(err(name, FsError::NotDir.as_str())); return; }
                self.cwd = p;
            }
            HERE => out.push(self.cwd.clone()),
            READ => {
                if !self.need(a, 1, name, r) { return; }
                let out = &mut r.lines;
                let p = self.abs(a[0]);
                let (data, size) = match self.fs.read_first(&c, &p, ANSWER_MOST) { Ok(d) => d, Err(e) => { out.push(err(name, e.as_str())); return; } };
                let (mut shown, mut text) = (view::Shown::new(ANSWER_MOST, view::SHOW_LINES), String::new());
                shown.add(&data, &mut text);
                shown.end(size, &mut text);
                out.extend(text.lines().map(String::from));
            }
            NEW => {
                if !self.need(a, 1, name, r) { return; }
                let out = &mut r.lines;
                let p = self.abs(a[0]);
                match self.fs.touch(&c, &p) { Ok(()) => self.index_dirty = true, Err(e) => out.push(err(name, e.as_str())) }
            }
            NEST => {
                if !self.need(a, 1, name, r) { return; }
                let out = &mut r.lines;
                let p = self.abs(a[0]);
                match self.fs.make_dir(&c, &p) { Ok(()) => self.index_dirty = true, Err(e) => out.push(err(name, e.as_str())) }
            }
            PUT | ADD => {
                if !self.need(a, 2, name, r) { return; }
                let out = &mut r.lines;
                let p = self.abs(a[0]);
                let mut text = a[1..].join(" ");
                text.push('\n');
                match self.fs.write_file(&c, &p, text.as_bytes(), id == ADD) {
                    Ok(()) => { self.index_dirty = true; out.push(format!("{}wrote {} to {}", style::OK, human(text.len() as u64), self.pretty(&p))); }
                    Err(e) => out.push(err(name, e.as_str())),
                }
            }
            DROP => {
                if !self.need(a, 1, name, r) { return; }
                let out = &mut r.lines;
                let p = self.abs(a[0]);
                match a.get(1) {
                    None => match self.fs.remove(&c, &p) {
                        Ok(()) => self.index_dirty = true,
                        Err(FsError::NotEmpty) => out.push(err(name, format!("folder is not empty (`{} {} all` deletes it with all in it)", name, a[0]))),
                        Err(e) => out.push(err(name, e.as_str())),
                    },
                    Some(&"all") if a.len() == 2 => match vfs::Copying::removing(&mut self.fs, &c, &p) {
                        Ok(j) => self.job_start(name, jobs::Work::Copy(j), r),
                        Err(e) => out.push(err(name, e.as_str())),
                    },
                    // More than one name is a mistake (a blank in a name without quotes): nothing goes.
                    Some(_) => { self.need(&[], 1, name, r); }
                }
            }
            MOVE | DUP => {
                if !self.need(a, 2, name, r) { return; }
                let (f, t) = (self.abs(a[0]), self.abs(a[1]));
                match if id == MOVE { self.fs.moving(&c, &f, &t) } else { vfs::Copying::copy(&mut self.fs, &c, &f, &t).map(Some) } {
                    Ok(Some(j)) => self.job_start(name, jobs::Work::Copy(j), r),
                    Ok(None) => self.index_dirty = true,
                    Err(e) => r.lines.push(err(name, e.as_str())),
                }
            }
            SHARE | SEAL => {
                if !self.need(a, 1, name, r) { return; }
                let out = &mut r.lines;
                let p = self.abs(a[0]);
                let s = if id == SHARE { Sphere::Public } else { Sphere::Private };
                match self.fs.set_sphere(&c, &p, s) {
                    Ok(()) => { self.index_dirty = true; out.push(format!("{}{} is now {}", style::OK, self.pretty(&p), s.as_str())); }
                    Err(e) => out.push(err(name, e.as_str())),
                }
            }
            ALLOW => {
                if !self.need(a, 2, name, r) { return; }
                let p = self.abs(a[0]);
                let Some(uid) = self.uid_named(a[1]) else { r.lines.push(err(name, format!("no account named {}", a[1]))); return; };
                let rights = match a.get(2).copied().unwrap_or("read") {
                    "read" | "r" => aurafs::ACL_READ,
                    "write" | "rw" | "w" | "both" => aurafs::ACL_READ | aurafs::ACL_WRITE,
                    "none" | "-" | "off" => 0,
                    x => { r.lines.push(err(name, format!("{}: say read, write or none", x))); return; }
                };
                let who = self.owner_name(uid);
                let out = &mut r.lines;
                match self.fs.set_acl(&c, &p, uid, rights) {
                    Ok(()) if rights == 0 => out.push(format!("{}{} no longer has extra access to {}", style::OK, who, self.pretty(&p))),
                    Ok(()) => out.push(format!("{}{} may now {} {}", style::OK, who, if rights & aurafs::ACL_WRITE != 0 { "read and change" } else { "read" }, self.pretty(&p))),
                    Err(FsError::Denied) => out.push(err(name, "only the owner (or the admin) can change who may use this")),
                    Err(FsError::TooLarge) => out.push(err(name, "at most 32 people per file")),
                    Err(e) => out.push(err(name, e.as_str())),
                }
            }
            TAG => {
                if !self.need(a, 1, name, r) { return; }
                let p = self.abs(a[0]);
                let out = &mut r.lines;
                match (a.get(1), a.get(2)) {
                    (None, _) => match self.fs.attrs(&c, &p) {
                        Ok(at) if at.xattrs.is_empty() => out.push(format!("{}no tags on {}", style::DIM, self.pretty(&p))),
                        Ok(at) => for (k, v) in at.xattrs {
                            out.push(format!("{:<24} {}", k, show_value(&v)));
                        },
                        Err(e) => out.push(err(name, e.as_str())),
                    },
                    (Some(k), None) => match self.fs.xattr_get(&c, &p, k) {
                        Ok(v) => out.push(show_value(&v)),
                        Err(e) => out.push(err(name, e.as_str())),
                    },
                    (Some(k), Some(_)) => {
                        let v = a[2..].join(" ");
                        let value = if v == "-" { None } else { Some(v.as_bytes()) };
                        match self.fs.xattr_set(&c, &p, k, value) {
                            Ok(()) => out.push(format!("{}{} {} on {}", style::OK, k, if value.is_none() { "removed" } else { "set" }, self.pretty(&p))),
                            Err(FsError::InvalidName) => out.push(err(name, "a tag name is 1-64 printable characters, no spaces")),
                            Err(FsError::Denied) if k.starts_with(aurafs::XATTR_SYSTEM) => out.push(err(name, "system. tags are set by the admin")),
                            Err(e) => out.push(err(name, e.as_str())),
                        }
                    }
                }
            }
            QUOTA => {
                let rows: Vec<(u32, u64, Option<u64>)> = match a.first() {
                    None if c.admin => self.fs.quotas().into_iter().map(|(u, used, lim)| (u, used, Some(lim))).collect(),
                    None => { let (u, l) = self.fs.quota(c.uid); alloc::vec![(c.uid, u, l)] }
                    Some(who) => {
                        let Some(uid) = self.uid_named(who) else { r.lines.push(err(name, format!("no account named {}", who))); return; };
                        if let Some(lim) = a.get(1) {
                            let blocks = match *lim { "off" | "none" | "0" => 0, x => match x.parse::<u64>() {
                                Ok(n) => n, Err(_) => { r.lines.push(err(name, "give a number of 4 KiB blocks, or off")); return; } } };
                            if let Err(e) = self.fs.set_quota(&c, uid, blocks) {
                                r.lines.push(err(name, if e == FsError::Denied { "only the admin sets quotas" } else { e.as_str() }));
                                return;
                            }
                        } else if uid != c.uid && !c.admin {
                            r.lines.push(err(name, "you can see your own quota only"));
                            return;
                        }
                        let (u, l) = self.fs.quota(uid);
                        alloc::vec![(uid, u, l)]
                    }
                };
                let out = &mut r.lines;
                if rows.is_empty() { out.push(format!("{}no quotas set", style::DIM)); }
                for (uid, used, lim) in rows {
                    let who = self.owner_name(uid);
                    match lim {
                        Some(l) => out.push(format!("{:<12} {} of {} used ({} of {} blocks)", who, human(used * 4096), human(l * 4096), used, l)),
                        None => out.push(format!("{:<12} {} used, no limit", who, human(used * 4096))),
                    }
                }
            }
            SEEK => {
                if !self.need(a, 1, name, r) { return; }
                let q = a.join(" ");
                self.ensure_index();
                let user = self.udsp_user();
                let found: Vec<(String, String)> = self.index.query(&user, &q, 48).iter().map(|h| {
                    let badge = match &h.entry.vis { Visibility::Private(_) => "private", Visibility::Public => "public", Visibility::System => if h.entry.kind == Kind::App { "app" } else { "system" } };
                    let st = if matches!(h.entry.vis, Visibility::Private(_)) { style::ACCENT.to_string() } else { String::new() };
                    (h.entry.path.clone(), format!("{}{:<8} {}", st, badge, self.pretty(&h.entry.path)))
                }).collect();
                // Results above the caller's clearance are left out, as if they were not there.
                let lines: Vec<String> = found.into_iter().filter(|(p, _)| self.mac_allows(&c, p, false)).map(|x| x.1).take(12).collect();
                let out = &mut r.lines;
                if lines.is_empty() { out.push(format!("{}no results for \"{}\" in places you can access", style::DIM, q)); }
                else { out.push(format!("{}{} results for \"{}\" (your files + public)", style::DIM, lines.len(), q)); out.extend(lines); }
            }
            INDEX => {
                self.index_dirty = true;
                let n = self.index_len();
                r.lines.push(format!("{}search index rebuilt: {} entries across {}", style::OK, n, SEARCH_ROOTS.join(" ")));
            }
            ME => {
                out.push(format!("{}{}", style::HEAD, self.me.name));
                out.push(format!("  uid {}  -  {}  -  home {}", self.me.uid, if self.me.admin { "admin (full access)" } else { "standard (own files + public)" }, self.me.home));
            }
            PEOPLE => {
                for acc in &self.accounts {
                    let me = if acc.uid == self.me.uid { "  <- you" } else { "" };
                    out.push(format!("{}{:>5}  {:<8} {:<6} {}{}", if acc.admin { style::ACCENT.to_string() } else { String::new() }, acc.uid, acc.name, if acc.admin { "admin" } else { "user" }, acc.home, me));
                    if self.me.admin { out.push(format!("{}         PIN: {}", style::DIM, users::scheme(acc))); }
                }
            }
            BECOME => {
                if !self.need(a, 1, name, r) { return; }
                let out = &mut r.lines;
                let Some(acc) = self.accounts.iter().find(|x| x.name == a[0]).cloned() else { out.push(err(name, "no such account")); return; };
                match a.get(1) {
                    Some(pin) => match self.sign_in(acc.uid, pin) {
                        Ok(notes) => { for n in notes { out.push(format!("{}  {}", style::DIM, n)); } }
                        Err(e) if !self.me.admin => { out.push(err(name, e)); return; }
                        Err(_) => { let k = self.fs.key_of(acc.uid); self.lock_keys_except(acc.uid); if let Some(k) = k { self.fs.unlock(acc.uid, k); } }
                    },
                    None if self.me.admin => {
                        // The admin may switch without a PIN, carrying only that
                        // account's escrowed key.
                        let k = self.fs.key_of(acc.uid);
                        self.lock_keys_except(acc.uid);
                        if let Some(k) = k { self.fs.unlock(acc.uid, k); }
                    }
                    None => { out.push(err(name, "a PIN is required")); return; }
                }
                let acc = self.accounts.iter().find(|x| x.uid == acc.uid).cloned().unwrap_or(acc);
                self.me = acc;
                self.cwd = self.me.home.clone();
                let lock = if self.fs.is_unlocked(self.me.uid) { "files unlocked" } else { "files locked" };
                out.push(format!("{}signed in as {} ({})", style::OK, self.me.name, lock));
                r.effects.push(Effect::UserChanged);
                self.index_dirty = true;
            }
            UNLOCK => {
                if !self.need(a, 1, name, r) { return; }
                let out = &mut r.lines;
                match self.sign_in(self.me.uid, a[0]) {
                    Ok(notes) => {
                        for n in notes { out.push(format!("{}  {}", style::DIM, n)); }
                        out.push(format!("{}unlocked: {}'s files are decrypted on read with XChaCha20-Poly1305", style::OK, self.me.name));
                        r.effects.push(Effect::UserChanged);
                    }
                    Err(e) => out.push(err(name, e)),
                }
            }
            LOCK => {
                self.lock_keys_except(u32::MAX);
                out.push(format!("{}locked: file keys erased from memory; `unlock <pin>` to open them again", style::OK));
                r.effects.push(Effect::UserChanged);
            }
            SESSIONS => match a {
                [] => {
                    let list = self.host.sessions();
                    out.push(format!("{}{} session(s) signed in", style::HEAD, list.len() + 1));
                    out.push(format!("  {:<8} at the screen", self.me.name));
                    for (uid, n, procs) in list {
                        let name = self.accounts.iter().find(|a| a.uid == uid).map(|a| a.name.clone()).unwrap_or_else(|| uid.to_string());
                        let _ = n;
                        let (bytes, ms, div) = self.host.session_usage(uid);
                        let share = if div > 1 { format!(", 1/{} CPU share", div) } else { String::new() };
                        out.push(format!("  {:<8} in the background, {} process(es), {} mapped, {} s of CPU{}, files {}", name, procs, human(bytes), ms / 1000, share, if self.fs.is_unlocked(uid) { "unlocked" } else { "locked" }));
                    }
                }
                ["end", who] => {
                    let Some(acc) = self.accounts.iter().find(|x| x.name == *who).cloned() else { out.push(err(name, "no such account")); return; };
                    if acc.uid == self.me.uid { out.push(err(name, "that is your own session; use `away` to lock the screen")); return; }
                    if !self.me.admin { out.push(err(name, "only the admin can end another person's session")); return; }
                    match self.host.end_session(acc.uid) {
                        Ok(n) => {
                            self.fs.lock(acc.uid);
                            self.keep_keys.retain(|u| *u != acc.uid);
                            let msg = format!("ended {}'s session: {} process(es) stopped, file key erased", acc.name, n);
                            self.audit(None, &msg);
                            out.push(format!("{}{}", style::OK, msg));
                        }
                        Err(e) => out.push(err(name, e)),
                    }
                }
                _ => out.push(err(name, "usage: sessions [end <user>]")),
            },
            AWAY => {
                out.push(format!("{}screen locked; your files stay unlocked until you sign out (`leave`) or `lock`", style::OK));
                r.effects.push(Effect::Lock);
            }
            LEAVE => {
                out.push(format!("{}signing out", style::OK));
                r.effects.push(Effect::SignOut);
            }
            THEME => match a.first().copied() {
                None => out.push(String::from("usage: theme light|dark | theme wallpaper <name|file> | theme accent <name|auto> | theme effects shadows|blur|animations|windows|all on|off")),
                Some("effects") => match (a.get(1).copied(), a.get(2).copied()) {
                    (Some(n @ ("shadows" | "blur" | "animations" | "windows" | "all")), Some(v @ ("on" | "off"))) => {
                        out.push(format!("{}effects: {} {}", style::OK, n, v));
                        r.effects.push(Effect::Visual(String::from(n), v == "on"));
                    }
                    _ => out.push(err(name, "usage: theme effects shadows|blur|animations|windows|all on|off")),
                },
                Some(_) => self.theme(a, r),
            },
            KEYS => self.keys(a, r),
            VOLUME => self.volume(a, r),
            A11Y => {
                let (k, v) = match (a.first().copied(), a.get(1).copied()) {
                    (None, _) | (Some("status"), _) => ("status", ""),
                    (Some("tree"), _) => ("tree", ""),
                    (Some(k @ ("reader" | "contrast" | "smooth")), Some(v @ ("on" | "off"))) => (k, v),
                    (Some("text"), Some(v)) => ("text", v),
                    (Some("motion"), Some(v @ ("reduce" | "full"))) => ("motion", v),
                    (Some("repeat"), Some(v)) if aurora_gfx::desktop::REPEATS.contains(&v) => ("repeat", v),
                    (Some("zoom"), Some("off")) => ("zoom", "1"),
                    (Some("zoom"), Some(v)) => ("zoom", v.trim_end_matches('x')),
                    _ => { out.push(err(name, "usage: a11y [status|tree] | a11y reader on|off | a11y text 100..200 | a11y zoom 1..4 | a11y smooth on|off | a11y contrast on|off | a11y motion reduce|full | a11y repeat off|slow|normal|fast")); return; }
                };
                if k == "text" && !v.trim_end_matches('%').parse::<u16>().is_ok_and(|t| (100..=200).contains(&t)) {
                    out.push(err(name, "text size is 100 to 200 (percent)")); return;
                }
                if k == "zoom" && !v.parse::<u32>().is_ok_and(|z| (1..=aurora_gfx::desktop::ZOOM_MAX).contains(&z)) {
                    out.push(err(name, "the magnifier enlarges 1 (off) to 4 times")); return;
                }
                if let (Some(n), "repeat") = (aurora_gfx::desktop::REPEATS.iter().position(|r| *r == v), k) {
                    if let Err(e) = self.host.key_repeat(n as u8) { out.push(err(name, e)); return; }
                }
                if !matches!(k, "status" | "tree") { self.save_pref(k, v.trim_end_matches('%')); }
                r.effects.push(Effect::Access(String::from(k), String::from(v)));
            }
            LOCALE => match a.first().copied() {
                None => {
                    let cur = self.host.locale(None).unwrap_or_default();
                    out.push(format!("{}locale: {}", style::OK, cur));
                    for l in aurora_gfx::intl::LOCALES.iter() {
                        let sample = l.bar_clock(0, 22, 12, 14, 5);
                        out.push(format!("  {} {:<6} {:<22} {}  {}", if l.tag == cur { "*" } else { " " }, l.tag, l.name, l.int(1234567), sample));
                    }
                }
                Some(tag) => match aurora_gfx::intl::find(tag) {
                    None => out.push(err(name, format!("no locale {}; `locale` lists them", tag))),
                    Some(l) => match self.host.locale(Some(l.tag)) {
                        Ok(_) => {
                            self.save_pref("locale", l.tag);
                            let out = &mut r.lines;
                            out.push(format!("{}locale: {} ({})", style::OK, l.name, l.tag));
                            r.effects.push(Effect::Access(String::from("locale"), String::from(l.tag)));
                        }
                        Err(e) => out.push(err(name, e)),
                    },
                },
            },
            CONFIG => match a {
                [] => {
                    let s = self.host.settings();
                    if s.is_empty() { out.push(err(name, "no configuration store on this host")); return; }
                    out.push(format!("{}config: the system's settings (configd is their authority)", style::OK));
                    for (k, v) in s { out.push(format!("  {:<12} {}", k, v)); }
                }
                ["set", k, v] => match self.config_set(k, v) { Ok(m) => out.push(format!("{}config: {}", style::OK, m)), Err(e) => out.push(err(name, e)) },
                ["zones", find @ ..] if find.len() <= 1 => {
                    // `new york` is `New_York` in the list, and people type no underscore.
                    let want = find.first().map_or(String::new(), |f| f.to_lowercase().replace(' ', "_"));
                    let found: Vec<&str> = aurora_gfx::intl::zones::names().filter(|n| n.to_lowercase().contains(&want)).collect();
                    let now = i64::try_from(self.host.epoch()).unwrap_or(0);
                    if found.is_empty() { out.push(err(name, format!("no time zone with {} in its name; UTC+2 or UTC-9:30 work too", want))); return; }
                    out.push(format!("{}{} time zone{}; `config set timezone <name>` takes one", style::OK, found.len(), if found.len() == 1 { "" } else { "s" }));
                    for n in found {
                        let Some(z) = aurora_gfx::intl::zones::find(n) else { continue };
                        let (m, next) = z.at(now);
                        let then = next.map_or(String::new(), |t| format!(", {} from {}", aurora_gfx::intl::tz_text(z.offset(t)), backup::when(t.max(0) as u64, z)));
                        out.push(format!("  {:<30} {}{}", n, aurora_gfx::intl::tz_text(m), then));
                    }
                }
                _ => out.push(String::from("usage: config [set hostname|locale|keyboard|timezone|discoverable|network-time|time-server|update-server|auto-update|file-check|program-memory <value>] | zones [part of a name]")),
            },
            KEYBOARD => match a.first().copied() {
                None => match self.host.keyboard(None) {
                    Ok(cur) => {
                        use aurora_gfx::intl::layout::{Chosen, Layout};
                        out.push(format!("{}keyboard: {}", style::OK, cur));
                        let now = Chosen::parse(&cur).unwrap_or_default();
                        for l in Layout::all() { out.push(format!("  {} {:<7} {}", if l == now.now() { "*" } else if now.has(l) { "+" } else { " " }, l.name(), l.english())); }
                    }
                    Err(e) => out.push(err(name, e)),
                },
                Some(first) => {
                    let chosen = aurora_gfx::intl::layout::Chosen::parse(&a.join(","));
                    let next = first == "next" && a.len() == 1;
                    if !next && chosen.is_none() { out.push(err(name, format!("not one to four layouts: {}; `keyboard` lists them", a.join(" ")))); return; }
                    match self.host.keyboard(Some(&chosen.map_or(String::from("next"), |c| c.text()))) {
                        Ok(now) => {
                            if !next { self.save_pref("keyboard", &now); }
                            let out = &mut r.lines;
                            out.push(format!("{}keyboard: {}", style::OK, now));
                            r.effects.push(Effect::Access(String::from("keyboard"), now));
                        }
                        Err(e) => out.push(err(name, e)),
                    }
                }
            },
            VAULT if a.first() == Some(&"rotate") => {
                if !self.need(a, 2, name, r) { return; }
                let out = &mut r.lines;
                let uid = self.me.uid;
                if let Err(e) = self.sign_in(uid, a[1]) { out.push(err(name, e)); return; }
                let Some(old) = self.fs.key_of(uid) else { out.push(err(name, "this account has no file key")); return; };
                if old.before.is_some() { out.push(err(name, format!("the last change of the file key is not complete: {}", KEY_LEFT))); return; }
                let Some(i) = self.accounts.iter().position(|x| x.uid == uid) else { return };
                let Some(kek) = users::check(&self.accounts[i], a[1]).and_then(|u| u.kek) else { out.push(err(name, "this account has no file key")); return; };
                let new = aurora_crypto::rng::bytes::<32>();
                if let Err(e) = self.fs.rekey_begin(uid, new) { out.push(err(name, format!("{}; nothing changed", e.as_str()))); return; }
                // Both keys are kept before the first file has the new one: from here on the power may go at any time.
                if let Err(e) = self.keep_keys_of(i, &kek, &aurafs::Keys { now: new, before: Some(old.now) }) {
                    self.fs.unlock(uid, old);
                    out.push(err(name, format!("could not save the new key ({}); nothing changed", e.as_str())));
                    return;
                }
                out.push(match self.change_keys(i, &kek) {
                    Ok((files, 0)) => format!("{}new file key: {} file(s) re-encrypted; the old key opens nothing now{}", style::OK, files,
                        if self.accounts[i].vault.as_ref().is_some_and(|v| v.escrow.is_some()) { "; escrow to the admin renewed" } else { "" }),
                    Ok((files, left)) => err(name, format!("new file key: {} file(s) re-encrypted; {} still have the old one: {}", files, left, KEY_LEFT)),
                    Err(e) => err(name, format!("new file key, but not all files have it ({}); it goes on when you next sign in", e.as_str())),
                });
            }
            VAULT => {
                let st = self.fs.crypto_stats();
                let c = users::cost();
                out.push(format!("{}Encryption at rest", style::HEAD));
                out.push(format!("  cipher    XChaCha20-Poly1305, 256-bit key per account, random 192-bit nonce per write"));
                out.push(format!("  binding   each file is authenticated with its inode and owner"));
                out.push(format!("  PINs      Argon2id v1.3, {} MiB, {} passes; HKDF-SHA256 splits verifier and key-encryption key", c.m_kib / 1024, c.t));
                out.push(format!("  files     {} encrypted, {} private still plaintext (encrypted at their owner's next sign-in)", st.encrypted, st.private_plain));
                out.push(format!("  you       {} ({})", self.me.name, if self.fs.is_unlocked(self.me.uid) { "unlocked" } else { "locked: `unlock <pin>`" }));
                match self.admin_public() {
                    Some(p) => out.push(format!("  escrow    X25519 sealed boxes to the admin key {}", aurora_crypto::sign::fingerprint(&p))),
                    None => out.push(String::from("  escrow    admin key not created yet (admin signs in once)")),
                }
                out.push(format!("  unlocked  {} of {} account key(s) in memory", st.unlocked, st.owners));
                out.push(format!("{}  names, sizes and folder structure are not encrypted", style::DIM));
            }
            BACKUP => self.backup_call(&c, a, r),
            LABEL => self.label_call(&c, a, &mut r.lines),
            OWNER => self.owner_call(&c, a, &mut r.lines),
            CLEARANCE => self.clearance_call(&c, a, &mut r.lines),
            AUDIT => self.audit_call(&c, a, &mut r.lines),
            ATTEST => self.attest_call(&c, a, &mut r.lines),
            SHRED => {
                if !self.need(a, 1, name, r) { return; }
                let p = self.abs(a[0]);
                let out = &mut r.lines;
                if self.fs.mount_of(&p).is_some() { out.push(err(name, "only files on the AuraFS system volume can be shredded")); return; }
                match self.fs.root.shred(&c, &p) {
                    Ok(n) => { self.index_dirty = true; out.push(format!("{}{} deleted; {} block(s) overwritten with zeros", style::OK, self.pretty(&p), n)); }
                    Err(e) => out.push(err(name, e.as_str())),
                }
            }
            DISK if a.first() == Some(&"trim") => {
                let out = &mut r.lines;
                if !c.admin { out.push(err(name, "only the admin can trim disks")); return; }
                let say = |out: &mut Vec<String>, what: &str, res: Result<(u64, u64), FsError>| out.push(match res {
                    Ok((b, n)) => format!("{}{}: {} free block(s) in {} range(s) discarded", style::OK, what, b, n),
                    Err(FsError::Unsupported) => format!("{}{}: not trimmed (the drive has no TRIM, or the volume is encrypted or has snapshots)", style::DIM, what),
                    Err(e) => err(name, &format!("{}: {}", what, e.as_str())),
                });
                let res = self.fs.root.trim_free(&c);
                say(out, "/", res);
                for m in self.fs.mounts.iter_mut() {
                    if m.read_only() { continue; }
                    let res = m.vol.trim();
                    if res == Err(FsError::Unsupported) && !m.vol.fs_name().starts_with("AuraFS") { continue; }
                    say(out, &m.point(), res);
                }
            }
            DRIVES if a.first() == Some(&"health") => {
                let out = &mut r.lines;
                let show = |out: &mut Vec<String>, what: &str, h: Option<Vec<String>>| match h {
                    Some(lines) => {
                        let verdict = lines.first().cloned().unwrap_or_default();
                        let bad = verdict.starts_with("FAILING");
                        out.push(format!("{}{}  SMART {}", if bad { style::ERR } else { style::HEAD }, what, verdict));
                        for l in lines.iter().skip(1) { out.push(format!("  {}", l)); }
                    }
                    None => out.push(format!("{}{}  no health report (the drive or its controller gives none)", style::DIM, what)),
                };
                let h = self.fs.root.device_as_it_is().health();
                show(out, "system disk", h);
                for (dev, d) in self.fs.disks.iter_mut() { let h = d.health(); show(out, dev, h); }
            }
            // Files on an older volume have no checksums, and each private one is sealed as one, so every append rewrites it.
            // It is not done unasked because an older system, such as the one in the other boot slot, cannot open the disk then.
            DISK if a.first() == Some(&"upgrade") => self.disk_upgrade(name, r),
            CHECK if a.first() == Some(&"salvage") => match a.get(1) {
                Some(p) => self.check_salvage(name, p, r),
                None => r.lines.push(err(name, "usage: check salvage <file>")),
            },
            CHECK if a.first() == Some(&"files") => self.check_files(name, a.get(1).copied().unwrap_or("/"), r),
            DISK if a.first() == Some(&"scrub") => {
                let out = &mut r.lines;
                match self.fs.root.scrub_free(&c) {
                    Ok(n) => out.push(format!("{}{} free block(s) and the journal overwritten with zeros", style::OK, n)),
                    Err(FsError::Denied) => out.push(err(name, "only the admin can scrub the disk")),
                    Err(e) => out.push(err(name, e.as_str())),
                }
            }
            RANDOM => {
                let n = a.first().and_then(|x| x.parse::<usize>().ok()).unwrap_or(32).clamp(1, 256);
                let mut b = alloc::vec![0u8; n];
                aurora_crypto::rng::fill(&mut b);
                out.push(aurora_crypto::hex(&b));
                let (total, reseeds) = aurora_crypto::rng::stats();
                out.push(format!("{}  ChaCha20 DRBG with fast key erasure; entropy {}; {} bytes served, {} reseeds", style::DIM, self.host.entropy_source(), total, reseeds));
            }
            TRUST if matches!(a.first(), Some(&"revoke") | Some(&"revocations")) => self.revocation_call(&c, a, &mut r.lines),
            TRUST => {
                let Some(pk) = self.host.signing_key() else { out.push(err(name, "no signing key on this host")); return; };
                out.push(format!("{}Program signatures  -  Ed25519, AuroraOS build key {}", style::HEAD, aurora_crypto::sign::fingerprint(&pk)));
                let names: Vec<String> = match a.first() {
                    Some(p) => alloc::vec![p.to_string()],
                    None => fs_try!(self.fs.list(&c, "/bin")).into_iter().map(|l| l.name).collect(),
                };
                for n in names {
                    let path = if n.contains('/') { self.abs(&n) } else { format!("/bin/{}", n) };
                    let prog = path.rsplit('/').next().unwrap_or("").to_string();
                    match self.fs.read_file(&c, &path) {
                        Ok(img) => {
                            let (v, body) = aurora_crypto::sign::verify_program(&pk, &prog, &img);
                            let t = match v {
                                aurora_crypto::sign::Check::Valid if self.revocation.as_ref().and_then(|r| r.image(&aurora_crypto::sha256(&[&img]))).is_some() =>
                                    format!("{}  {:<10} REVOKED  signed, but on the revocation list: will not run", style::ERR, prog),
                                aurora_crypto::sign::Check::Valid => format!("{}  {:<10} valid    {} bytes, SHA-256 {}", style::OK, prog, body.len(), &data::sha256_hex(body)[..16]),
                                aurora_crypto::sign::Check::Invalid => format!("{}  {:<10} INVALID  signature does not match: will not run", style::ERR, prog),
                                aurora_crypto::sign::Check::Unsigned => format!("{}  {:<10} unsigned  will not run", style::ERR, prog),
                            };
                            out.push(t);
                        }
                        Err(e) => out.push(err(name, format!("{}: {}", n, e.as_str()))),
                    }
                }
            }
            ENROL => {
                if !self.need(a, 2, name, r) { return; }
                let out = &mut r.lines;
                if !self.me.admin { out.push(err(name, "only the admin can create accounts")); return; }
                let n = a[0];
                if self.accounts.iter().any(|x| x.name == n) { out.push(err(name, FsError::Exists.as_str())); return; }
                if n.is_empty() || n.len() > 32 || !n.chars().all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit()) { out.push(err(name, "names are 1 to 32 lowercase letters or digits")); return; }
                let minimum = if cfg!(any(test, feature = "test-accounts")) { 4 } else { 8 };
                if !(minimum..=32).contains(&a[1].len()) {
                    out.push(err(name, format!("new passwords must be {} to 32 bytes", minimum))); return;
                }
                let Some(uid) = self.accounts.iter().map(|x| x.uid).max().unwrap_or(999).max(999).checked_add(1)
                    .filter(|v| *v < 65534) else { out.push(err(name, "no available user ID")); return; };
                let home = format!("/home/{}", n);
                if let Err(e) = self.fs.provision_dir(&home, uid, Sphere::Private) { out.push(err(name, e.as_str())); return; }
                // (Without them Files makes each when somebody goes there.)
                let _ = seed::own_folders(&mut self.fs, &home, uid);
                let (acc, fk) = Account::create(uid, n, false, a[1], &home, self.admin_public());
                self.accounts.push(acc);
                self.fs.unlock(uid, fk);
                match self.save_accounts() {
                    Ok(()) => out.push(format!("{}created {} (uid {}) with private home {}; file key wrapped with Argon2id and escrowed to the admin", style::OK, n, uid, home)),
                    Err(e) => out.push(err(name, e.as_str())),
                }
                self.index_dirty = true;
            }
            REPIN => {
                if !self.need(a, 2, name, r) { return; }
                let out = &mut r.lines;
                let minimum = if cfg!(any(test, feature = "test-accounts")) { 4 } else { 8 };
                if self.me.admin && !self.fixtures {
                    if !Self::strong_admin_password(a[1]) { out.push(err(name, "administrator password must be 15 to 64 printable characters")); return; }
                } else if !(minimum..=32).contains(&a[1].len()) {
                    out.push(err(name, format!("new password must be {} to 32 bytes", minimum))); return;
                }
                let uid = self.me.uid;
                // Signing in again verifies the old PIN and loads the keys to re-wrap.
                if let Err(e) = self.sign_in(uid, a[0]) { out.push(err(name, e)); return; }
                let fk = self.fs.key_of(uid);
                let kek = self.accounts.iter().find(|x| x.uid == uid).and_then(|x| users::check(x, a[0])).and_then(|u| u.kek);
                let xs = if self.me.admin { kek.and_then(|k| self.accounts.iter().find(|x| x.uid == uid)?.escrow_secret(&k)) } else { None };
                let apub = self.admin_public();
                let saved = self.accounts.clone();
                if let Some(x) = self.accounts.iter_mut().find(|x| x.uid == uid) { x.rekey(a[1], fk, xs, apub); }
                let r = self.save_accounts();
                if r.is_err() { self.accounts = saved; }
                if let Some(x) = self.accounts.iter().find(|x| x.uid == uid) { self.me = x.clone(); }
                match r {
                    Ok(()) => out.push(format!("{}PIN changed; stored as {}", style::OK, users::scheme(&self.me))),
                    Err(e) => out.push(err(name, e.as_str())),
                }
            }
            #[cfg(not(feature = "formats"))]
            PACK | UNPACK | SUM => out.push(err(name, "runs in the Aura Shell program (the Terminal), not in the system service")),
            #[cfg(feature = "formats")]
            PACK => {
                if !self.need(a, 1, name, r) { return; }
                let out = &mut r.lines;
                macro_rules! t { ($e:expr) => { match $e { Ok(v) => v, Err(e) => { out.push(err(name, e.as_str())); return; } } }; }
                let p = self.abs(a[0]);
                let data = t!(self.fs.read_file(&c, &p));
                let base = p.rsplit('/').next().unwrap_or("");
                let gz = data::gzip(&data, base, self.host.epoch() as u32);
                let dst = format!("{}.gz", p);
                if self.fs.stat(&c, &dst).is_err() { t!(self.fs.touch(&c, &dst)); }
                t!(self.fs.write_file(&c, &dst, &gz, false));
                let pct = if data.is_empty() { 100 } else { gz.len() * 100 / data.len() };
                out.push(format!("{}{} -> {}  {} -> {} ({}%), DEFLATE by miniz_oxide, CRC-32 {:08x}", style::OK, base, dst.rsplit('/').next().unwrap_or(""), human(data.len() as u64), human(gz.len() as u64), pct, crc32fast::hash(&data)));
                self.index_dirty = true;
            }
            #[cfg(feature = "formats")]
            UNPACK => {
                if !self.need(a, 1, name, r) { return; }
                let out = &mut r.lines;
                macro_rules! t { ($e:expr) => { match $e { Ok(v) => v, Err(e) => { out.push(err(name, e.as_str())); return; } } }; }
                let p = self.abs(a[0]);
                let gz = t!(self.fs.read_file(&c, &p));
                let (data, stored) = match data::gunzip(&gz) { Ok(v) => v, Err(e) => { out.push(err(name, e)); return; } };
                let dst = match a.get(1) {
                    Some(t) => self.abs(t),
                    None => unpacked(&p),
                };
                if self.fs.stat(&c, &dst).is_err() { t!(self.fs.touch(&c, &dst)); }
                t!(self.fs.write_file(&c, &dst, &data, false));
                out.push(format!("{}{} -> {}  {} (CRC-32 ok{})", style::OK, a[0], dst, human(data.len() as u64),
                    stored.map(|n| format!(", stored name {}", n)).unwrap_or_default()));
                self.index_dirty = true;
            }
            #[cfg(feature = "formats")]
            SUM => {
                if !self.need(a, 1, name, r) { return; }
                let out = &mut r.lines;
                for f in a {
                    let p = self.abs(f);
                    let mut sum = Sha256::new();
                    match self.fs.each_part(&c, &p, |b| sum.update(b)) {
                        Ok(()) => out.push(format!("{}  {}", users::hex(&sum.finalize()), f)),
                        Err(e) => out.push(err(name, format!("{}: {}", f, e.as_str()))),
                    }
                }
            }
            SYS => {
                for (k, v) in self.host.sys() { out.push(format!("  {:<10}{}", k, v)); }
                out.push(format!("  {:<10}AuraFS v{} \"{}\", mount #{}", "volume", self.fs.root.version(), self.fs.label(), self.fs.mounts()));
                out.push(format!("  {:<10}{}", "uptime", fmt_uptime(self.host.uptime_ms())));
            }
            MEM => {
                let m = self.host.mem();
                out.push(format!("  heap      {} used of {}", human(m.heap_used), human(m.heap_total)));
                out.push(format!("  physical  {} usable", human(m.phys)));
            }
            UP => out.push(format!("up {}", fmt_uptime(self.host.uptime_ms()))),
            TIME => out.push(self.host.clock_text()),
            CLOCK => match a {
                [] | ["status"] => {
                    let v = self.host.clock_status();
                    if v.is_empty() { out.push(format!("  now      {}", self.host.clock_text())); return; }
                    out.push(format!("{}clock (timed is its authority)", style::OK));
                    out.extend(v);
                }
                ["set", ..] | ["sync"] if !self.me.admin => out.push(err(name, "the clock is the system's; setting it needs an admin")),
                ["sync"] => match self.host.clock_sync() { Ok(()) => out.push(format!("{}clock: the server is asked; `clock` says what it answered", style::OK)), Err(e) => out.push(err(name, e)) },
                ["set", day, time] => match self.clock_by_hand(day, time) { Ok(m) => out.push(format!("{}clock: {}", style::OK, m)), Err(e) => out.push(err(name, e)) },
                _ => out.push(String::from("usage: clock [set <year-month-day> <hour:minute[:second]> | sync]")),
            },
            DISK => {
                let u = self.fs.usage();
                let bs = aurafs::BLOCK as u64;
                out.push(format!("{}{}  (AuraFS v{}, serial {:08x})", style::HEAD, self.fs.label(), self.fs.root.version(), self.fs.serial()));
                out.push(format!("  size     {}", human(u.blocks * bs)));
                out.push(format!("  used     {}", human((u.blocks - u.free_blocks) * bs)));
                out.push(format!("  free     {}", human(u.free_blocks * bs)));
                out.push(format!("  inodes   {} of {} free", u.free_inodes, u.inodes));
                out.push(format!("  mounts   {}", self.fs.mounts()));
                out.push(format!("  contents {}", match (self.fs.root.sums_files(), self.fs.root.without_sums()) {
                    (true, 0) => String::from("every file has checksums"),
                    (true, n) => format!("checksums, but for {n} file(s) from before (`disk upgrade`)"),
                    _ => String::from("no checksums (`disk upgrade` adds them)"),
                }));
                out.push(format!("  reading  {}", self.rounds_line()));
                for m in self.fs.visible(&c) {
                    let (t, f) = m.vol.capacity();
                    out.push(format!("{}{}  ({}, {})", style::HEAD, m.vol.label(), m.vol.fs_name(), m.point()));
                    out.push(format!("  size     {}", human(t)));
                    out.push(format!("  used     {}", human(t - f)));
                    out.push(format!("  free     {}", human(f)));
                }
            }
            LOG => out.extend(self.host.boot_log()),
            DIAG => self.diag_call(&c, a, out),
            APPLOG => self.applog_call(a, out),
            // `sync drop`: flush, then empty the system disk's block cache, so the next reads come from the disk (for
            // measurements). Admin only: it slows everyone's next reads.
            SYNC if a.first() == Some(&"drop") => {
                if !c.admin { out.push(err(name, "only the admin drops the cache")); }
                else if let Err(e) = self.fs.sync_all() { out.push(err(name, e.as_str())); }
                else { let n = self.fs.root.device_as_it_is().drop_cache(); out.push(format!("{}synced; {} cached block(s) dropped", style::OK, n)); }
            }
            SYNC => match self.fs.sync_all() {
                Ok(()) => out.push(format!("{}{} synced", style::OK, match self.fs.visible(&c).len() { 0 => String::from("volume"), n => format!("{} volumes", 1 + n) })),
                Err(e) => out.push(err(name, e.as_str())),
            },
            VOLUMES if !a.is_empty() => self.volume_keys(&c, a, r),
            VOLUMES => {
                let u = self.fs.usage();
                let bs = aurafs::BLOCK as u64;
                out.push(format!("{}{:<22}{:<16}{:<8}{:>10}{:>10}  {}", style::HEAD, "mount point", "label", "type", "size", "free", "access"));
                out.push(format!("  {:<20}{:<16}{:<8}{:>10}{:>10}  {}", "/", self.fs.label(), "AuraFS", human(u.blocks * bs), human(u.free_blocks * bs), "per-file spheres"));
                let rows: Vec<(String, String, &'static str, u64, u64, Access, bool, String)> = self.fs.visible(&c).iter()
                    .map(|m| { let (t, f) = m.vol.capacity(); (m.point(), m.vol.label(), m.vol.fs_name(), t, f, m.access, m.read_only(), m.source.clone()) }).collect();
                for (pt, label, fsn, t, f, acc, ro, src) in rows {
                    out.push(format!("  {:<20}{:<16}{:<8}{:>10}{:>10}  {}{}  ({})", pt, label, fsn, human(t), human(f), self.access_text(acc), if ro { ", read-only" } else { "" }, src));
                }
                if self.fs.visible(&c).is_empty() { out.push(String::from("  no other disks mounted  -  see `drives` for what was found")); }
                if c.admin {
                    for (src, _) in &self.fs.locked { out.push(format!("  {:<20}{:<16}{:<8}  locked: `volumes unlock {} <passphrase>`", src, "", "AuraFS encrypted", src)); }
                    for (src, _) in &self.fs.spare { out.push(format!("{}  {:<20}blank  -  `volumes encrypt {} <passphrase> [label]` makes it an encrypted disk", style::DIM, src, src)); }
                }
            }
            EJECT => {
                if !self.need(a, 1, name, r) { return; }
                let out = &mut r.lines;
                match self.fs.eject(&c, a[0]) {
                    Ok(m) => {
                        if self.cwd.starts_with(&m.point()) { self.cwd = self.me.home.clone(); }
                        out.push(format!("{}{} synced and detached from {}  -  safe to remove", style::OK, m.vol.label(), m.point()));
                        self.index_dirty = true;
                    }
                    Err(e) => out.push(err(name, e.as_str())),
                }
            }
            GRANT => {
                if !self.need(a, 2, name, r) { return; }
                let out = &mut r.lines;
                let acc = match a[1] {
                    "everyone" | "public" => Access::Everyone,
                    "admin" => Access::Admin,
                    u => match self.accounts.iter().find(|x| x.name == u) {
                        Some(x) if x.admin => Access::Admin,
                        Some(x) => Access::User(x.uid),
                        None => { out.push(err(name, format!("no account named {}", u))); return; }
                    },
                };
                match self.fs.set_access(&c, a[0], acc) {
                    Ok(()) => {
                        let i = self.fs.find_mount(a[0]).unwrap_or(0);
                        let pt = self.fs.mounts[i].point();
                        out.push(format!("{}{} is now open to {} (remembered for this disk)", style::OK, pt, self.access_text(acc)));
                        self.index_dirty = true;
                    }
                    Err(FsError::Denied) => out.push(err(name, "only the admin can share disks")),
                    Err(e) => out.push(err(name, e.as_str())),
                }
            }
            RESTART => {
                let _ = self.fs.sync_all();
                out.push(format!("{}synced, restarting...", style::OK));
                self.host.reboot();
            }
            WIPE => r.effects.push(Effect::Clear),
            SAY => out.push(a.join(" ")),
            OPEN => {
                if !self.need(a, 1, name, r) { return; }
                let out = &mut r.lines;
                let t = a.join(" ");
                if let Some(app) = APPS.iter().find(|x| x.eq_ignore_ascii_case(&t)) {
                    r.effects.push(Effect::OpenApp(app.to_string()));
                    return;
                }
                if let Some((app, _)) = apps::SEALED.iter().find(|s| s.1.eq_ignore_ascii_case(&t)) { return self.dispatch(RUN, "run", &[*app], r); }
                let p = self.abs(&t);
                match self.fs.stat(&c, &p) {
                    Ok(st) if st.kind == NodeKind::Dir && p.ends_with(".app") => {
                        let n = p.rsplit('/').next().unwrap_or("").trim_end_matches(".app").to_string();
                        if APPS.iter().any(|x| *x == n) || apps::BUILT_IN.contains(&n.as_str()) { r.effects.push(Effect::OpenApp(n)); }
                        else { self.dispatch(RUN, "run", &[&n], r); }
                    }
                    Ok(st) if st.kind == NodeKind::Dir => r.effects.push(Effect::OpenFolder(p)),
                    Ok(_) if p.ends_with(".aap") => r.effects.push(Effect::OpenFile(p)),
                    Ok(st) if st.kind == NodeKind::App => {
                        let n = p.rsplit('/').next().unwrap_or("").trim_end_matches(".app").to_string();
                        r.effects.push(Effect::OpenApp(n));
                    }
                    Ok(_) => r.effects.push(Effect::OpenFile(p)),
                    Err(e) => out.push(err(name, e.as_str())),
                }
            }
            SHUT => {
                if !self.need(a, 1, name, r) { return; }
                let out = &mut r.lines;
                let app = a.join(" ");
                match APPS.iter().find(|x| x.eq_ignore_ascii_case(&app)) {
                    Some(app) => r.effects.push(Effect::Close(app.to_string())),
                    None => out.push(err(name, "no such app")),
                }
            }
            WINS => match *a {
                [] => r.effects.push(Effect::Windows),
                ["reopen", v @ ("on" | "off")] => match self.keep_look("reopen", v) {
                    Ok(()) => r.effects.push(Effect::Look(String::from("reopen"), String::from(v))),
                    Err(e) => r.lines.push(err(name, &e)),
                },
                _ => r.lines.push(err(name, "usage: wins [reopen on|off]")),
            },
            INSTALL | UNINSTALL | PERMIT | REVOKE | POLICY_ if a.len() < match id { PERMIT | REVOKE => 2, POLICY_ => 3, _ => 1 } => { self.need(a, match id { PERMIT | REVOKE => 2, POLICY_ => 3, _ => 1 }, name, r); }
            PKG => self.pkg_call(name, a, r),
            POLICY_ => self.app_policy_call(name, a, r),
            INSTALL => self.app_install(name, a, r),
            PERMIT | REVOKE => self.app_permit(id, name, a, r),
            UNINSTALL => self.app_uninstall(name, a, r),
            APPS_ => self.app_list(r),
            SERVICES => self.services_call(name, a, r),
            RUN => {
                if !self.need(a, 1, name, r) { return; }
                let out = &mut r.lines;
                // An installed app runs from its bundle; anything else from /bin or a path.
                let bundle = self.find_bundle(a[0]);
                let path = match &bundle {
                    Some(b) => format!("{}/Contents/package", b.path),
                    None if a[0].contains('/') => self.abs(a[0]),
                    None => format!("/bin/{}", a[0]),
                };
                // Read with the caller's credentials: you can only run what you may read.
                let image = match self.fs.read_file(&c, &path) { Ok(v) => v, Err(e) => { out.push(err(name, e.as_str())); return; } };
                let mut prog = path.rsplit('/').next().unwrap_or("?").to_string();
                if apppkg::is_package(&image) {
                    // Packages run only from their bundle, where install checked them (and the kernel checks again).
                    let Some(b) = bundle else { out.push(err(name, "app packages must be installed first: install <file>")); return; };
                    prog = b.m.name.clone();
                    self.ensure_app_data(&prog);
                }
                // The words after the name are its arguments; HOME, USER and PWD its environment.
                let mut block = Vec::new();
                for w in &a[1..] { block.extend_from_slice(w.as_bytes()); block.push(0); }
                block.push(0);
                for (k, v) in [("HOME", self.me.home.as_str()), ("USER", self.me.name.as_str()), ("PWD", self.cwd.as_str())] {
                    block.extend_from_slice(k.as_bytes()); block.push(b'='); block.extend_from_slice(v.as_bytes()); block.push(0);
                }
                if block.len() > 4096 { out.push(err(name, "arguments too long (4 KiB at most)")); return; }
                match self.host.spawn(&prog, &image, self.me.uid, &self.me.name, &block) {
                    Ok(pid) => out.push(format!("{}started {} as pid {} ({} bytes, user mode, private address space)", style::OK, prog, pid, image.len())),
                    Err(e) => {
                        if e.contains("refused") {
                            // Say why: unsigned, altered, or revoked (a program, a package version or its developer).
                            let why = if e.contains("revoked") { "is revoked" } else if e.contains("invalid") { "was altered after signing" } else { "is not signed by the AuroraOS build key" };
                            r.effects.push(Effect::Notify(String::from("Untrusted program blocked"), format!("{} {}", prog, why), true, Vec::new()));
                        }
                        r.lines.push(err(name, e));
                    }
                }
            }
            TASKS => {
                let t = match a.first().copied() {
                    None => self.host.tasks(),
                    Some("io") => self.host.tasks_io(self.me.uid, self.me.admin),
                    _ => { out.push(err(name, "usage: tasks [io]")); return; }
                };
                if t.is_empty() { out.push(err(name, "no scheduler on this host")); } else { out.extend(t); }
            }
            END => {
                if !self.need(a, 1, name, r) { return; }
                let out = &mut r.lines;
                match a[0].parse::<u32>() {
                    Ok(pid) => match self.host.end(pid, self.me.uid, self.me.admin) {
                        Ok(m) => out.push(format!("{}{}", style::OK, m)),
                        Err(e) => out.push(err(name, e)),
                    },
                    Err(_) => out.push(err(name, "pid must be a number")),
                }
            }
            PROGS => {
                let l = fs_try!(self.fs.list(&c, "/bin"));
                out.push(format!("{}Programs in /bin  -  start one with `run <name>`", style::HEAD));
                for x in l { out.push(format!("  {:<12}{}", x.name, human(self.fs.stat(&c, &format!("/bin/{}", x.name)).map(|s| s.size).unwrap_or(0)))); }
            }
            NET if a.first() == Some(&"serve") && !self.me.admin => out.push(err(name, "only the admin can open a server port")),
            NET if a.first() == Some(&"junk") && !self.me.admin => out.push(err(name, "only the admin can inject test frames")),
            NET if a.first() == Some(&"dns") && a.get(1) == Some(&"server") && a.len() > 2 && !self.me.admin => out.push(err(name, "only the admin can name the DNS server")),
            NET if matches!(a.first().copied(), Some("static" | "dhcp")) && !self.me.admin => out.push(err(name, "only the admin can configure the network interface")),
            NET if a.first() == Some(&"firewall") && a.len() > 1 && !matches!(a[1], "status" | "conns" | "connections") && !self.me.admin => out.push(err(name, "only the admin can change the firewall")),
            USB4 if a.first() == Some(&"authorize") && !c.admin => out.push(err(name, "only the admin can authorize a USB4 PCIe tunnel")),
            USB4 => out.extend(self.host.usb4(&c, a)),
            PRINT => self.print_call(&c, a, out),
            RECORD => {
                if !self.need(a, 1, name, r) { return; }
                let out = &mut r.lines;
                let secs = match a.get(1).map(|s| s.parse::<u32>()) { None => 5, Some(Ok(n)) if (1..=60).contains(&n) => n, _ => { out.push(err(name, "seconds are 1 to 60")); return; } };
                let p = self.abs(a[0]);
                if !p.ends_with(".wav") { out.push(err(name, "the file name must end in .wav")); return; }
                if apppkg::system_integrity(&p) { out.push(err(name, "/System is sealed by System Integrity")); return; }
                if !self.mac_allows(&c, &p, true) { out.push(err(name, "above your clearance")); return; }
                // Existing recordings must survive failure to start the
                // microphone. Only a newly created placeholder is ours to
                // remove if admission fails in this serialized call.
                let created = match self.fs.prepare_file_write(&c, &p) { Ok(created) => created, Err(e) => { out.push(err(name, e.as_str())); return; } };
                match self.host.record(&c, &p, secs) {
                    Ok(m) => { self.index_dirty = true; self.audit(None, &format!("microphone recording started into {} ({} s)", p, secs)); out.push(format!("{}{}", style::OK, m)); }
                    Err(e) => {
                        let cleanup = if created { self.fs.remove(&c, &p) } else { Ok(()) };
                        match cleanup {
                            Ok(()) => out.push(err(name, &e)),
                            Err(cleanup) => out.push(err(name, format!("{}; the new empty file could not be removed: {}", e, cleanup.as_str()))),
                        }
                    }
                }
            }
            // How large everything is on it: each person's own choice, unlike the rest here.
            DISPLAY if a.first() == Some(&"scale") => {
                let v = a.get(1).map_or(String::new(), |v| v.trim_end_matches('%').to_lowercase());
                if a.len() > 2 || !v.is_empty() && !aurora_gfx::desktop::look::known("scale", &v) { r.lines.push(err(name, "usage: display scale [auto | 100 | 125 | 150 | 175 | 200 | 250 | 300]")); return; }
                if !v.is_empty() { if let Err(e) = self.keep_look("scale", &v) { r.lines.push(err(name, &e)); return; } }
                r.effects.push(Effect::Look(String::from("scale"), v));
            }
            DISPLAY => match a {
                [] | ["status"] => out.extend(self.host.display_status()),
                ["mode", _] if !c.admin => out.push(err(name, "only the admin can change the screen mode")),
                ["mode", m] => {
                    let Some(vol) = self.host.boot_volume() else { out.push(err(name, "the boot volume is not mounted, so the setting cannot be stored")); return };
                    let path = format!("{}{}", vol, DISPLAY_CONF);
                    let mount = vol.trim_start_matches("/media/").to_string();
                    if *m == "auto" {
                        let _ = self.fs.write_boot_setting(&mount, DISPLAY_CONF, None);
                        self.audit(None, "screen mode setting removed");
                        out.push(format!("{}from the next start the screen has the mode it says it is made for, or else the firmware's", style::OK));
                        return;
                    }
                    if *m == "firmware" {
                        match self.fs.write_boot_setting(&mount, DISPLAY_CONF, Some(b"# AuroraOS screen mode, read at start\nmode firmware\n")) {
                            Ok(()) => { self.audit(None, "screen mode left to the firmware"); out.push(format!("{}the mode that the firmware sets stays from the next start (stored in {})", style::OK, path)); }
                            Err(e) => out.push(err(name, e.as_str())),
                        }
                        return;
                    }
                    let Some((w, h)) = parse_display_mode(&format!("mode {}", m)) else { out.push(err(name, "usage: display mode <width>x<height> | auto | firmware")); return };
                    if !self.host.display_modes().contains(&(w, h)) { out.push(err(name, &format!("{}x{} is not offered by the firmware (see `display`)", w, h))); return; }
                    let body = format!("# AuroraOS screen mode, read at start\nmode {}x{}\n", w, h);
                    match self.fs.write_boot_setting(&mount, DISPLAY_CONF, Some(body.as_bytes())) {
                        Ok(()) => { self.audit(None, &format!("screen mode set to {}x{}", w, h)); out.push(format!("{}{}x{} from the next start (stored in {})", style::OK, w, h, path)); }
                        Err(e) => out.push(err(name, e.as_str())),
                    }
                }
                [n, role] if n.parse::<u32>().is_ok() => match self.host.display_output(n.parse().unwrap_or(0), role) {
                    Ok(m) => out.push(format!("{}display: {}", style::OK, m)),
                    Err(e) => out.push(err(name, e)),
                },
                // Beside another extended output: `display 2 right of 1`.
                [n, side, "of", m] if n.parse::<u32>().is_ok() && m.parse::<u32>().is_ok() => match self.host.display_output(n.parse().unwrap_or(0), &format!("{}-of-{}", side, m)) {
                    Ok(m) => out.push(format!("{}display: {}", style::OK, m)),
                    Err(e) => out.push(err(name, e)),
                },
                // Moved along the edge it touches: `display 2 right by 200`, `display 2 above of 1 by -100`.
                [n, side, rest @ .., "by", v] if n.parse::<u32>().is_ok() && v.parse::<i32>().is_ok() && matches!(rest, [] | ["of", _]) => {
                    let of = match rest { [_, m] => format!("-of-{}", m), _ => String::new() };
                    match self.host.display_output(n.parse().unwrap_or(0), &format!("{}{}-by-{}", side, of, v)) {
                        Ok(m) => out.push(format!("{}display: {}", style::OK, m)),
                        Err(e) => out.push(err(name, e)),
                    }
                }
                _ => out.push(err(name, "usage: display [status | scale [auto|100..300] | mode <width>x<height> | mode auto|firmware | <output> extend|left|right|above|below [of <output>] [by <pixels>]|mirror|dark]")),
            },
            SERIAL if !matches!(a.first().copied(), None | Some("status")) && !c.admin => out.push(err(name, "only the admin can use the serial port")),
            SERIAL => out.extend(self.host.serial(a)),
            NET if a.first() == Some(&"vpn") && matches!(a.get(1).copied(), Some("up") | Some("down") | Some("auto")) && !c.admin => out.push(err(name, "only the admin can start or stop the VPN")),
            // The configuration (keys included) goes from the file to netd; it is not typed, shown or logged.
            NET if a == ["vpn", "up"] => match self.fs.read_small(&c, VPN_CONF, SMALL_MOST) {
                Ok(text) => { let t = String::from_utf8_lossy(&text).into_owned(); out.extend(self.host.hardware(id, &["vpn", "up", &t])); }
                Err(e) => out.push(err(name, format!("{}: {}", VPN_CONF, e.as_str()))),
            },
            IPC if a.first() == Some(&"trace") && !c.admin => out.push(err(name, "only the admin can trace IPC")),
            DEVICES | DRIVERS | DRIVES | USB | NET | CPU | IPC => out.extend(self.host.hardware(id, a)),
            POWER => match a.first().copied() {
                None | Some("off") => {
                    let _ = self.fs.sync();
                    if !self.me.admin { out.push(err(name, "only the admin can power off")); return; }
                    out.push(format!("{}synced, powering off...", style::OK));
                    self.host.power_off();
                }
                Some("sleep") => {
                    let secs = match a.get(1).map(|v| v.parse::<u64>()) {
                        None => 30, Some(Ok(v)) if (5..=86_400).contains(&v) => v,
                        _ => { out.push(err(name, "usage: power sleep [seconds 5..86400]  (default 30)")); return; }
                    };
                    let _ = self.fs.sync();
                    match self.host.sleep(secs) {
                        Ok(m) => out.push(format!("{}{}", style::OK, m)),
                        Err(e) => out.push(err(name, e)),
                    }
                }
                Some("schedule") => {
                    match a.get(1).copied() {
                        None => {}
                        Some("off") => {
                            if !self.me.admin { out.push(err(name, "only the admin can change the power schedule")); return; }
                            fs_try!(self.fs.write_file(&Cred::KERNEL, POWER_FILE, b"", false));
                            out.push(format!("{}sleep schedule removed", style::OK));
                            return;
                        }
                        Some("sleep") if a.len() == 5 && a[3] == "wake" => {
                            if !self.me.admin { out.push(err(name, "only the admin can change the power schedule")); return; }
                            let (Some(sl), Some(wk)) = (hhmm(a[2]), hhmm(a[4])) else { out.push(err(name, "times are HH:MM (24 hour)")); return; };
                            if sl == wk { out.push(err(name, "sleep and wake times must differ")); return; }
                            let body = format!("sleep={:02}:{:02}\nwake={:02}:{:02}\n", sl / 60, sl % 60, wk / 60, wk % 60);
                            let r = if self.fs.stat(&Cred::KERNEL, POWER_FILE).is_ok() { self.fs.write_file(&Cred::KERNEL, POWER_FILE, body.as_bytes(), false) }
                                    else { self.fs.provision_file(POWER_FILE, 0, aurafs::Sphere::System, aurafs::NodeKind::File, body.as_bytes()).map(|_| ()) };
                            fs_try!(r);
                            let _ = self.fs.sync();
                        }
                        Some(_) => { out.push(err(name, "usage: power schedule [sleep HH:MM wake HH:MM | off]")); return; }
                    }
                    match read_schedule(&mut self.fs) {
                        Some((sl, wk)) => {
                            out.push(format!("{}Sleep schedule  -  {}", style::HEAD, POWER_FILE));
                            out.push(format!("  sleep  {:02}:{:02} every day", sl / 60, sl % 60));
                            out.push(format!("  wake   {:02}:{:02} (RTC alarm)", wk / 60, wk % 60));
                        }
                        None => out.push(String::from("no sleep schedule  -  set one with `power schedule sleep HH:MM wake HH:MM`")),
                    }
                }
                Some("status") => out.extend(self.host.power_status()),
                Some("wakes") => out.extend(self.host.power_wakes(self.me.uid, self.me.admin)),
                Some("check") => {
                    if !self.me.admin { out.push(err(name, "only the admin can check the drivers' suspend and resume")); return; }
                    match self.host.power_check() { Ok(m) => out.push(format!("{}{}", style::OK, m)), Err(e) => out.push(err(name, e)) }
                }
                Some("inject") => {
                    if !self.me.admin { out.push(err(name, "only the admin can inject power readings")); return; }
                    match self.host.power_inject(&a[1..]) { Ok(m) => out.push(format!("{}{}", style::OK, m)), Err(e) => out.push(err(name, &e)) }
                }
                Some(_) => out.push(err(name, "usage: power [off | sleep [s] | schedule ... | status | check]")),
            },
            PMSET => match a.first().copied() {
                None | Some("-g") => {
                    out.push(format!("{}Power management  -  pmset", style::HEAD));
                    out.extend(self.host.power_report());
                }
                Some("sleepnow") => {
                    let secs = match a.get(1).map(|v| v.parse::<u64>()) {
                        None => 30, Some(Ok(v)) if (5..=86_400).contains(&v) => v,
                        _ => { out.push(err(name, "usage: pmset sleepnow [seconds 5..86400]  (default 30)")); return; }
                    };
                    let _ = self.fs.sync();
                    match self.host.sleep(secs) {
                        Ok(m) => out.push(format!("{}{}", style::OK, m)),
                        Err(e) => out.push(err(name, e)),
                    }
                }
                Some(key) if a.len() == 2 => {
                    if !self.me.admin { out.push(err(name, "only the admin can change power settings")); return; }
                    let Ok(v) = a[1].parse::<u64>() else { out.push(err(name, "the value is a whole number")); return; };
                    let k = match self.host.power_set(key, v) { Ok(k) => k, Err(e) => { out.push(err(name, &e)); return; } };
                    // Stored as `key=value` lines, read by the kernel when it starts powerd.
                    let mut lines: Vec<String> = self.fs.read_file(&Cred::KERNEL, PMSET_FILE).ok()
                        .map(|b| String::from_utf8_lossy(&b).lines().filter(|l| l.split('=').next() != Some(k.as_str())).map(String::from).collect())
                        .unwrap_or_default();
                    lines.push(format!("{}={}", k, v));
                    let body: String = lines.iter().map(|l| format!("{}\n", l)).collect();
                    let r = if self.fs.stat(&Cred::KERNEL, PMSET_FILE).is_ok() { self.fs.write_file(&Cred::KERNEL, PMSET_FILE, body.as_bytes(), false) }
                            else { self.fs.provision_file(PMSET_FILE, 0, aurafs::Sphere::System, aurafs::NodeKind::File, body.as_bytes()).map(|_| ()) };
                    fs_try!(r);
                    let _ = self.fs.sync();
                    out.push(format!("{}{} = {} (powerd told; kept in {})", style::OK, k, v, PMSET_FILE));
                }
                Some(_) => out.push(err(name, "usage: pmset [-g] | pmset sleepnow [s] | pmset <setting> <value>  (admin)")),
            },
            CHECK if a.first() == Some(&"repair") => {
                if !c.admin { out.push(err(name, "only the admin can repair volumes")); return; }
                const SHOWN: usize = 20;
                let (mut full, mut restart) = (false, false);
                let report = |out: &mut Vec<String>, what: String, res: Result<Vec<String>, FsError>| match res {
                    Ok(f) if f.is_empty() => out.push(format!("{}{}: nothing to repair", style::OK, what)),
                    Ok(f) => {
                        out.push(format!("{}{}: {} repair(s)", style::HEAD, what, f.len()));
                        for l in f.iter().take(SHOWN) { out.push(if l.starts_with("NOT REPAIRED") { err(name, l) } else { format!("  {}", l) }); }
                    }
                    Err(FsError::Unsupported) => out.push(format!("{}{}: this format has a check but no repair", style::DIM, what)),
                    Err(e) => out.push(err(name, &format!("{}: {}", what, e.as_str()))),
                };
                let mut res = self.fs.repair_root(&c);
                // What was done names other people's files: all of it is kept where only the administrator reads it.
                if let Ok(lines) = &mut res {
                    let when = format!("{}  check repair", self.host.clock_text());
                    // The accounts are still known here, whatever became of the list on the disk.
                    if !lines.is_empty() && !self.accounts.is_empty() && self.fs.root.read_file(&Cred::KERNEL, seed::USERS).ok().as_deref() != Some(format_users(&self.accounts).as_bytes()) {
                        lines.push(match self.save_accounts() { Ok(()) => format!("{}: it was damaged; written anew", seed::USERS), Err(e) => format!("NOT REPAIRED: {} could not be written ({})", seed::USERS, e.as_str()) });
                    }
                    match mended::settle(&mut self.fs.root, lines, &when, false) {
                        Ok(anew) => {
                            (full, restart) = (lines.len() > SHOWN, anew);
                            if !lines.is_empty() { let n = lines.len(); self.audit(None, &format!("the system disk was repaired: {} line(s) in {}", n, mended::LOG)); }
                        }
                        Err(e) => lines.push(format!("NOT REPAIRED: {} could not be written ({})", mended::LOG, e.as_str())),
                    }
                }
                report(out, String::from("/"), res);
                if full { out.push(format!("  all of it is in {}", mended::LOG)); }
                if restart { out.push(String::from("  files of the system are among them: restart the computer, which writes those anew")); }
                for i in 0..self.fs.mounts.len() {
                    // One that is only read because it is damaged is what this is for.
                    let (read, what, mount) = {
                        let m = &self.fs.mounts[i];
                        if m.ro { continue; }
                        (m.read_only(), format!("{} ({})", m.point(), m.vol.fs_name()), m.name.clone())
                    };
                    let res = self.fs.repair_mount(&c, &mount);
                    if read && matches!(res, Err(FsError::ReadOnly | FsError::Unsupported)) { continue; }
                    report(out, what, res);
                }
                self.fs.changed_unseen();
                self.index_dirty = true;
            }
            CHECK => {
                let rep = fs_try!(self.fs.check());
                let j = self.fs.journal_stats();
                out.push(format!("{}{}  AuraFS v{} check", style::HEAD, self.fs.label(), self.fs.version()));
                out.push(format!("  folders  {}   files {}   blocks in use {}", rep.dirs, rep.files, rep.blocks_used));
                if self.fs.journal_blocks() > 0 {
                    out.push(format!("  journal  {} blocks, sequence {}, {} replays on mount", self.fs.journal_blocks(), self.fs.journal_seq(), self.fs.replays()));
                    out.push(format!("  session  {} transactions, {} blocks journaled", j.transactions, j.blocks));
                } else {
                    out.push(String::from("  journal  none (v1 volume)"));
                }
                if rep.errors.is_empty() { out.push(format!("{}clean: no errors", style::OK)); }
                // They name files of others, which are not to be seen in their folders either.
                if !c.admin && !rep.errors.is_empty() { out.push(err(name, format!("{} problem(s); only the admin sees where, and can repair them (`check repair`)", rep.errors.len()))); }
                else { for e in rep.errors.iter().take(12) { out.push(err(name, e.as_str())); } }
                for i in 0..self.fs.mounts.len() {
                    if !self.fs.mounts[i].access.allows(&c) { continue; }
                    let m = &mut self.fs.mounts[i];
                    out.push(format!("{}{}  {} check ({})", style::HEAD, m.vol.label(), m.vol.fs_name(), m.point()));
                    match m.vol.check() {
                        Ok(p) if p.is_empty() => out.push(format!("{}clean: no errors", style::OK)),
                        Ok(p) => for e in p.iter().take(12) { out.push(err(name, e.as_str())); },
                        Err(e) => out.push(err(name, e.as_str())),
                    }
                }
            }
            _ => out.push(err(name, "call has no handler")),
        }
    }
}

/// Seconds since 1970 for a date and a time as people type them (`2026-12-25 17:30`), by the clocks of `zone`.
fn moment(day: &str, time: &str, zone: aurora_gfx::intl::zones::Zone) -> Option<u64> {
    let num = |t: &str| (1..=4).contains(&t.len()).then(|| t.bytes().all(|b| b.is_ascii_digit()).then(|| t.parse::<u32>().ok()).flatten()).flatten();
    let (mut d, mut t) = (day.split('-'), time.split(':'));
    let (year, month, date) = (num(d.next()?)?, num(d.next()?)?, num(d.next()?)?);
    let (hour, minute, second) = (num(t.next()?)?, num(t.next()?)?, t.next().map_or(Some(0), num)?);
    if d.next().is_some() || t.next().is_some() { return None; }
    zone.moment(year as i32, month, date, hour, minute, second).and_then(|t| u64::try_from(t).ok())
}

pub fn fmt_uptime(ms: u64) -> String {
    let s = ms / 1000;
    if s < 60 { format!("{}.{}s", s, (ms % 1000) / 100) } else if s < 3600 { format!("{}m {}s", s / 60, s % 60) } else { format!("{}h {}m", s / 3600, (s / 60) % 60) }
}

impl<D: BlockDevice, H: Host> Provider for Session<D, H> {
    fn private_command(&self, line: &str) -> Option<&'static str> { private_command(line) }
    fn secret_at(&self, line: &str) -> Option<usize> { secret_at(line) }
    fn perm_rows(&mut self) -> Vec<aurora_gfx::provider::PermRow> { self.permission_rows() }
    fn set_user_perm(&mut self, app: &str, perm: u16, on: bool) -> Result<(), String> { self.set_user_permission(app, perm, on) }
    fn set_system_perm(&mut self, app: &str, perm: u16, state: u8) -> Result<(), String> { self.set_system_permission(app, perm, state) }
    fn pkg_rows(&mut self) -> Vec<aurora_gfx::provider::PkgRow> { self.software_rows() }
    fn pkg_history(&mut self) -> Vec<String> { self.software_history() }
    fn update_note(&mut self) -> Option<aurora_gfx::provider::UpdateNote> { Session::update_note(self) }
    fn updates_check(&mut self) -> Result<(), String> { self.host.updates_check() }
    fn backup(&mut self, args: &str) -> Vec<String> { self.backup_view(args) }
    fn backup_state(&mut self) -> aurora_gfx::provider::Backups { Session::backup_state(self) }
    fn backup_on(&mut self, disk: &str, pass: &str) -> Vec<String> { self.backup_ask(&["to", disk, pass]) }
    fn file_do(&mut self, what: FileDo, path: &str, to: &str) -> Result<bool, String> { Session::file_do(self, what, path, to) }
    fn file_work(&mut self) -> Result<Option<FileWork>, String> { Session::file_work(self) }
    fn file_stop(&mut self) { Session::file_stop(self) }
    fn file_went(&self) -> String { Session::file_went(self) }
    fn picture_part(&mut self, at: u32, data: &[u8], last: bool) -> Result<String, String> { Session::picture_part(self, at, data, last) }
    fn keep(&mut self, key: &str, value: &str) -> Result<(), String> { self.keep_look(key, value) }
    fn keep_windows(&mut self, list: &str) -> Result<(), String> { Session::keep_windows(self, list) }
    fn config(&mut self) -> Vec<(String, String)> {
        let mut v = self.host.settings();
        if !v.is_empty() { v.push((String::from("now"), format!("{}", self.host.epoch()))); }
        v
    }
    /// Also what `config set` does.
    fn config_set(&mut self, key: &str, value: &str) -> Result<String, String> {
        if !self.me.admin { return Err(String::from("changing the system's settings needs an admin")); }
        // The time is no setting that is kept: timed is asked for it.
        if key == "clock" { return value.split_once(' ').map_or(Err(String::from("no date and time")), |(day, time)| self.clock_by_hand(day, time)); }
        self.host.config_set(key, value)
    }
    fn pkg_install(&mut self, name: &str, system: bool) -> Result<String, String> {
        if !self.update_waits(name) { return self.install_or_fetch(name, system); }
        let t = self.update_packages(Some(name))?.join("; ");
        if t.starts_with("updated ") { Ok(t) } else { Err(t) }
    }
    fn pkg_install_file(&mut self, path: &str, system: bool) -> Result<String, String> {
        let p = self.abs(path);
        let file = self.fs.read_file(&self.cred(), &p).map_err(|e| e.as_str().to_string())?;
        self.install_package(&file, system, &p).map(|(m, _)| format!("installed {} {}", m.name, m.version_text()))
    }
    fn pkg_remove(&mut self, name: &str) -> Result<String, String> { self.remove_app(name) }
    fn pkg_rollback(&mut self, name: &str) -> Result<String, String> { self.rollback_package(name) }
    fn start_app(&mut self, app: &str, file: &str) -> Result<(), String> { Session::start_app(self, app, file) }
    fn opener(&mut self, ending: &str) -> Option<String> { Session::opener(self, ending) }
    fn app_face(&mut self, app: &str) -> Option<AppFace> { Session::app_face(self, app) }
    fn package_at(&mut self, path: &str) -> Result<aurora_gfx::provider::PkgRow, String> { self.package_info(path) }
    fn user_name(&self) -> String { self.me.name.clone() }
    fn is_admin(&self) -> bool { self.me.admin }
    fn home(&self) -> String { self.me.home.clone() }
    fn prompt(&self) -> String { format!("{}@{} {} $ ", self.me.name, self.host.hostname(), self.pretty(&self.cwd)) }

    fn list(&mut self, path: &str) -> Result<Vec<Item>, String> {
        let c = self.cred();
        let p = self.abs(path);
        if !self.mac_allows(&c, &p, false) { return Err(String::from("above your clearance")); }
        self.fs.list(&c, &p).map_err(|e| e.as_str().to_string()).map(|v| v.into_iter().map(|l| Item {
            folder: l.kind == NodeKind::Dir, public: l.sphere == Sphere::Public,
            encrypted: l.sphere == Sphere::Private && l.kind != NodeKind::Dir, system: l.sphere == Sphere::System,
            size: l.size, name: l.name, changed: l.mtime,
        }).collect())
    }

    fn accounts(&self) -> Vec<Person> {
        // Standard users first (in uid order), the admin last, as on the sign-in screen.
        let mut v: Vec<&Account> = self.accounts.iter().filter(|a| a.uid != aurafs::SYSTEM_UID).collect();
        v.sort_by_key(|a| (a.admin, a.uid));
        v.into_iter().map(|a| Person { name: a.name.clone(), admin: a.admin }).collect()
    }

    fn sign_in_mode(&self) -> SignInMode {
        if self.enrollment.is_some() { SignInMode::EnrollAdmin }
        else if self.accounts.is_empty() { SignInMode::Blocked }
        else { SignInMode::SignIn }
    }

    fn enroll_admin(&mut self, code: &str, password: &str, confirmation: &str) -> Result<(), String> {
        Session::enroll_admin(self, code, password, confirmation)
    }
    fn can_reset_setup_code(&self) -> bool { Session::can_reset_setup_code(self) }
    fn reset_setup_code(&mut self, recovery_code: &str) -> Result<Zeroizing<String>, String> {
        Session::reset_setup_code(self, recovery_code)
    }

    fn sign_in(&mut self, user: &str, pin: &str) -> Result<(), String> {
        let Some(acc) = self.accounts.iter().find(|a| a.name == user).cloned() else { return Err(String::from("no such account")) };
        let notes = self.sign_in(acc.uid, pin)?;
        for n in notes { self.host.trace(&format!("lock: {}", n)); }
        self.me = self.accounts.iter().find(|a| a.uid == acc.uid).cloned().unwrap_or(acc);
        self.cwd = self.me.home.clone();
        self.index_dirty = true;
        Ok(())
    }

    fn power(&mut self, a: Power) -> Result<(), String> {
        let _ = self.fs.sync();
        match a {
            // Sleep from the sign-in screen: the RTC alarm wakes the machine after an hour at most.
            Power::Sleep => self.host.sleep(3600).map(|_| ()),
            Power::Restart => { self.host.reboot(); Ok(()) }
            Power::ShutDown => { self.host.power_off(); Ok(()) }
        }
    }

    fn read_text(&mut self, path: &str) -> Result<String, String> {
        let c = self.cred();
        let p = self.abs(path);
        self.cleared(&c, &p)?;
        let text = self.fs.read_small(&c, &p, TEXT_MOST).map(|b| String::from_utf8_lossy(&b).into_owned());
        match text {
            Ok(t) if t.len() <= TEXT_MOST => Ok(t),
            // What is no text gets longer by being made one.
            Ok(_) => Err(String::from("it is not a text")),
            Err(FsError::TooLarge) => Err(format!("it is longer than {}, the most that is shown", human(TEXT_MOST as u64))),
            Err(e) => Err(e.as_str().to_string()),
        }
    }

    fn glance(&mut self, path: &str, _w: u32, _h: u32) -> Result<aurora_gfx::provider::Glance, String> { self.look_at(path) }
    /// (Nobody asked for this one in particular: what is marked for some people only does not show by itself.)
    fn preview(&mut self, path: &str, _w: u32, _h: u32) -> Result<(), String> { if path.is_empty() { return Ok(()); } let p = self.abs(path); self.wallpaper_file(&p).map(|_| ()) }

    fn printers(&mut self) -> Vec<PrinterRow> {
        let q = self.host.print_queue();
        let mut v: Vec<PrinterRow> = Session::printers(self).into_iter().map(|p| {
            let (heard, can) = printers::heard(&q, &p.uri);
            let shown = printers::certificate(&q, &p.uri).filter(|c| *c != p.pin).unwrap_or_default();
            PrinterRow { encrypted: p.tls(), trusted: !p.pin.is_empty(), shown, can: can.map(|c| c.text()).unwrap_or_default(), heard, name: p.name, uri: p.uri }
        }).collect();
        if self.host.printer_status().len() > 1 { v.push(PrinterRow { name: String::from("lpt"), uri: String::from("parallel port (LPT1)"), ..Default::default() }); }
        v
    }

    fn printers_found(&mut self) -> PrinterSearch {
        let q = self.host.print_queue();
        PrinterSearch {
            looking: q.iter().any(|l| l.starts_with("  looking ")),
            made: q.iter().any(|l| l.starts_with("  found ")),
            found: printers::found_rows(&q),
        }
    }

    fn printer_do(&mut self, what: &str) -> Result<String, String> {
        let a: Vec<&str> = what.split_whitespace().collect();
        if !matches!(a.first(), Some(&("find" | "add" | "default" | "trust" | "remove" | "check"))) { return Err(String::from("not something done with printers")); }
        self.print_said(&a)
    }

    fn print_file(&mut self, path: &str, printer: &str, how: &str) -> Result<String, String> {
        let how = printproto::options::Options::parse(how).ok_or("what was chosen does not read")?;
        // An absolute path is never one of the words `print` takes itself.
        let p = self.abs(path);
        let words = how.words();
        let mut a = alloc::vec![p.as_str(), "on", printer];
        a.extend(words.iter().map(|w| w.as_str()));
        self.print_said(&a)
    }

    fn is_dir(&mut self, path: &str) -> Option<bool> {
        let c = self.cred();
        let p = self.abs(path);
        self.fs.stat(&c, &p).ok().map(|s| s.kind == NodeKind::Dir)
    }

    fn search(&mut self, q: &str, limit: usize) -> Vec<Found> {
        self.ensure_index();
        let u = self.udsp_user();
        let c = self.cred();
        let all: Vec<Found> = self.index.query(&u, q, limit * 4).into_iter().map(|h| Found {
            name: h.entry.name.clone(), path: h.entry.path.clone(), kind: h.entry.kind, vis: h.entry.vis.clone(),
        }).collect();
        // What was deleted is not looked for.
        let bin = format!("{}/", self.trash());
        all.into_iter().filter(|f| !f.path.starts_with(&bin) && self.mac_allows(&c, &f.path, false)).take(limit).collect()
    }

    fn run(&mut self, line: &str) -> Run {
        let p = self.prompt();
        self.host.trace(&format!("cmd: {}{}", p, trace_line(line)));
        let r = self.exec(line);
        for l in &r.lines {
            let clean: String = l.chars().filter(|c| *c as u32 >= 0x20).collect();
            self.host.trace(&format!("out: {}", clean));
        }
        r
    }

    fn free_text_at(&mut self, path: &str) -> String {
        let p = self.abs(path);
        match self.fs.mount_of(&p) {
            Some(m) => { let (_, f) = m.vol.capacity(); format!("{} free on {}", human(f), m.vol.label()) }
            None => self.free_text(),
        }
    }

    fn volumes(&mut self) -> Vec<aurora_gfx::provider::Vol> {
        let c = self.cred();
        let mut v = alloc::vec![aurora_gfx::provider::Vol { name: self.fs.label(), path: String::from("/"), fs: String::from("AuraFS"), read_only: false, shared: false }];
        for m in self.fs.visible(&c) {
            v.push(aurora_gfx::provider::Vol { name: m.vol.label(), path: m.point(), fs: String::from(m.vol.fs_name()), read_only: m.read_only(), shared: m.access == Access::Everyone });
        }
        v
    }

    fn free_text(&mut self) -> String {
        let u = self.fs.usage();
        format!("{} free on {}", human(u.free_blocks * aurafs::BLOCK as u64), self.fs.label())
    }

    fn sphere_note(&mut self, path: &str) -> String {
        let c = self.cred();
        let p = self.abs(path);
        if let Some(m) = self.fs.mount_of(&p) {
            let ro = if m.read_only() { ", read-only" } else { "" };
            let who = match m.access { Access::Everyone => String::from("Public"), Access::User(u) => format!("Private to {}", self.owner_name(u)), Access::Admin => String::from("Private to admin") };
            return format!("{}  ·  {} disk{}", who, m.vol.fs_name(), ro);
        }
        match self.fs.stat(&c, &p) {
            Ok(s) => match s.sphere {
                Sphere::Private => format!("Private to {}", self.owner_name(s.owner)),
                Sphere::Public => String::from("Public  ·  readable by everyone"),
                Sphere::System => String::from("System  ·  read-only"),
            },
            Err(e) => e.as_str().to_string(),
        }
    }

    fn health(&mut self) -> Vec<aurora_gfx::provider::Health> { self.health_rows() }

    fn about(&mut self) -> Vec<(String, String)> {
        let mut v = self.host.sys();
        let u = self.fs.usage();
        let bs = aurafs::BLOCK as u64;
        v.push((String::from("Volume"), format!("{} (AuraFS v{}), mount #{}", self.fs.label(), self.fs.root.version(), self.fs.mounts())));
        v.push((String::from("Storage"), format!("{} free of {}", human(u.free_blocks * bs), human(u.blocks * bs))));
        let m = self.host.mem();
        v.push((String::from("Memory"), format!("{} heap in use, {} usable", human(m.heap_used), human(m.phys))));
        v.push((String::from("Signed in"), format!("{} ({})", self.me.name, if self.me.admin { "admin" } else { "standard" })));
        v.push((String::from("Accounts"), format!("{} on this machine, 1 admin", self.accounts.len())));
        v.push((String::from("Uptime"), fmt_uptime(self.host.uptime_ms())));
        v
    }

    fn complete(&self, prefix: &str) -> Vec<String> {
        CALLS.iter().filter(|c| c.name.starts_with(prefix)).map(|c| c.name.to_string()).collect()
    }
}

#[cfg(test)]
mod tests;

// The updater IPC ABI is also compiled by the kernel and userland; run its pure validators on the host.
#[cfg(test)]
#[path = "../../abi/updateipc.rs"]
#[allow(dead_code)]
mod updateipc_validation_tests;
