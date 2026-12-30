//! The boundary between the desktop and the rest of the system. The desktop
//! never touches the file system or the shell directly; the kernel (or a host
//! preview) hands it a `Provider`.
use alloc::string::String;
use alloc::vec::Vec;
use udsp::{Kind, Visibility};

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub name: String, pub folder: bool, pub public: bool,
    /// Plaintext size in bytes (files) and whether it is encrypted at rest.
    pub size: u64, pub encrypted: bool, pub system: bool,
    /// When it was changed last, in seconds since 1970; 0: nobody knows.
    pub changed: u64,
}

/// What a quick look at a file can show.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Glance { /** The beginning of the text it is. */ Text(String), /** A picture: it is being read, and comes with `Cmd::Glance`. */ Picture, /** Nothing but what it is. */ Nothing }

/// An account offered on the sign-in screen.
#[derive(Clone, Debug)]
pub struct Person { pub name: String, pub admin: bool }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SignInMode { SignIn, EnrollAdmin, Blocked }
pub type SetupCode = Secret;
/// A PIN or passphrase: its memory is wiped when it goes.
pub type Secret = zeroize::Zeroizing<String>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Power { Sleep, Restart, ShutDown }

/// What Files asks for with files (`Provider::file_do`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FileDo { Folder, #[default] Copy, Move, Remove, /** Into the person's trash can. */ Trash, /** From there to where it was. */ PutBack }

/// The trash can, in a person's home folder.
pub const TRASH: &str = "~/Library/Trash";

/// How far copying, moving or deleting is: files and bytes done, how many bytes there are if that is known (else 0), and
/// the name of what it is at.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileWork { pub files: usize, pub bytes: u64, pub of: u64, pub at: String }

#[derive(Clone, Debug)]
pub struct Found { pub name: String, pub path: String, pub kind: Kind, pub vis: Visibility }

/// Side effects a shell command asks the desktop to perform.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Effect {
    OpenApp(String),
    OpenFolder(String),
    OpenFile(String),
    Close(String),
    Clear,
    Windows,
    UserChanged,
    /// Show the sign-in screen.
    Lock,
    /// End the session.
    SignOut,
    /// A notification: (title, body, warning?, what can be done about it).
    Notify(String, String, bool, Vec<Act>),
    /// Appearance (`theme`): `mode`, `accent`, `wallpaper` or `picture`, and its value (`desktop::look`).
    Look(String, String),
    /// A visual effect (`shadows`, `blur`, `animations`, `all`) on or off.
    Visual(String, bool),
    /// An accessibility or language setting (`a11y`, `locale`, `keyboard`): key and value.
    Access(String, String),
}

/// A button of a notification, and what it does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Act {
    /// Starts the program again that stopped.
    Reopen(String),
    /// Opens a file, a folder or an app.
    Open(String),
    /// Shows a file or a folder in the one it is in.
    Show(String),
    /// A part of the system: the printers' settings, the programs there are, or what is new for them.
    Printers,
    Software,
    /// Ends the session.
    SignOut,
    /// Tells the program of window `id`, in its own word.
    Tell { id: u32, number: u32, button: u8, label: String },
}
impl Act {
    pub fn label(&self) -> &str {
        use crate::theme::tr;
        match self {
            Act::Reopen(_) => tr("Reopen"), Act::Open(_) => tr("Open"), Act::Show(_) => tr("Show in Files"),
            Act::Printers => crate::theme::msg(crate::intl::Msg::Printers), Act::Software => tr("Software"), Act::SignOut => tr("Sign Out"), Act::Tell { label, .. } => label,
        }
    }
}

#[derive(Default)]
pub struct Run {
    pub lines: Vec<String>, pub effects: Vec<Effect>,
    /// The work it started goes on, under this number; its other lines come when it is done.
    pub later: Option<u32>,
}

/// A disk shown in the Files sidebar.
/// One line of Settings > Status: an area ("Network"), how it is (`level` 0 fine, 1 needs a look, 2 a
/// problem), what it is doing, and what the person can do about it (empty when nothing is needed).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Health { pub area: String, pub level: u8, pub state: String, pub fix: String }

#[derive(Clone, Debug, PartialEq)]
pub struct Vol { pub name: String, pub path: String, pub fs: String, pub read_only: bool, pub shared: bool }

/// What the Player shows about an opened media file.
#[derive(Clone, Debug, Default)]
pub struct MediaInfo {
    pub title: String,
    pub video: String,
    pub audio: String,
    pub output: String,
    pub dur_ms: u64,
}

/// What the bar shows of the machine (`Cmd::Machine`): how loud it is, in percent, and whether the sound is off (`None`: nothing
/// here has a volume); what its battery has, in percent, and whether that is being charged (`None`: there is none); the keyboard
/// layouts, the one in use first, and whether Caps Lock is on; and whether it saves power, so that nothing should move by itself.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Machine { pub volume: Option<(u8, bool)>, pub battery: Option<(u8, bool)>, pub keys: intl::layout::Chosen, pub caps: bool, pub saver: bool }

/// Player buttons and keys, handed to the kernel (see `Desktop::media_requests`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaCtl { Toggle, Stop,
    /// To this moment (ms).
    Seek(u64) }

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskRow {
    pub pid: u32,
    pub name: String,
    pub owner: String,
    pub state: &'static str,
    pub cpu_ms: u64,
    pub pages: u64,
    /// Bytes read and written through open files, and moved over network connections.
    pub files: u64,
    pub net: u64,
    pub can_end: bool,
}

#[derive(Default)]
pub struct HardwareSnapshot {
    pub cpu_model: String,
    pub pci_functions: usize,
    pub usb_devices: usize,
    pub audio_ready: bool,
    pub ethernet: Option<(Option<u32>, u64, u64)>,
}

/// A system service, for the Task Manager.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ServiceRow {
    pub name: String,
    /// One word: `running`, `idle` (started when asked for), `failed`, ...
    pub state: String,
    /// The rest of the report: the process, restarts, why it last ended.
    pub note: String,
    /// The person's own, run by their service manager and not the system's.
    pub own: bool,
}

impl ServiceRow {
    /// The rows of the service manager's table: a line for each unit (`name  state (more), more`), then one
    /// about the health of all, which is left out.
    pub fn parse(table: &str) -> Vec<ServiceRow> {
        table.lines().filter_map(|l| {
            let (name, rest) = l.split_once(' ')?;
            let rest = rest.trim_start();
            if name == "health" || rest.is_empty() { return None; }
            let end = rest.find([' ', ',']).unwrap_or(rest.len());
            let note = rest[end..].trim_start_matches([' ', ',']);
            Some(ServiceRow { name: name.into(), state: rest[..end].into(), note: note.into(), own: false })
        }).collect()
    }
    /// It should run and does not.
    pub fn troubled(&self) -> bool { matches!(self.state.as_str(), "failed" | "blocked" | "backoff") }
    /// It runs, or will by itself; the others can be started.
    pub fn up(&self) -> bool { matches!(self.state.as_str(), "running" | "starting" | "backoff" | "waiting" | "idle") }
}

#[derive(Default)]
pub struct TaskSnapshot {
    pub system_cpu: Option<f32>,
    pub ram_used: u64,
    pub ram_total: u64,
    /// Percentage of elapsed time spent servicing physical block requests.
    pub disk_busy: Option<f32>,
    /// Successfully transferred physical block bytes per second (read, write).
    pub disk_rates: Option<(u64, u64)>,
    /// GPU-engine busy time only, never compositor or scanout activity.
    pub gpu_busy: Option<f32>,
    pub hardware: Option<HardwareSnapshot>,
    pub worker_cpu: Option<u8>,
    pub workers: usize,
    pub heap_used: u64,
    pub heap_total: u64,
    pub processes: Vec<TaskRow>,
}

/// Where a row in Settings > Permissions comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PermGroup { BuiltIn, Installed, Process }

/// One app, tool or process in Settings > Permissions. Masks use the `apppkg::Perms` bits.
#[derive(Clone, Debug)]
pub struct PermRow {
    pub name: String, pub title: String, pub group: PermGroup,
    /// "Only you", "Everyone", "Tool", "Built in", "System service", "Running as <user>".
    pub note: String, pub version: String,
    pub declared: u16, pub user: u16, pub allow: u16, pub deny: u16, pub running: u32, pub locked: bool,
    /// The drawing its manifest has (`apppkg::icon`), or "".
    pub icon: String,
}

/// An app somebody can run, as it is shown.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AppFace {
    /// The name of its package, and what it is called.
    pub name: String, pub title: String,
    /// The drawing its manifest has (`apppkg::icon`), or "".
    pub icon: String,
    /// What the names of the files it opens end in, in small letters (its manifest's `opens`).
    pub opens: Vec<String>,
}

/// A package in the Software app: from a catalog, installed, or both.
#[derive(Clone, Debug, Default)]
pub struct PkgRow {
    pub name: String, pub title: String, pub summary: String, pub version: String, pub tool: bool, pub perms: u16,
    pub requires: Vec<String>,
    /// Installed version and whether it is installed for everyone.
    pub installed: Option<(String, bool)>,
    pub update: bool, pub source: String,
    /// Who signed it: "AuroraOS" or the developer's display name and id.
    pub signer: String,
    /// The earlier version kept with the installed one, which a rollback returns to ("" when none is kept).
    pub previous: String,
    /// Bytes that have to come from the update server before it can be installed (0: it is here), and whether they were
    /// asked for already.
    pub away: u64, pub coming: bool,
    /// It is the system itself; and whether another version of it starts at the next restart (`version`; `previous` is the
    /// one that runs, if this person may keep it).
    pub base: bool, pub waits: bool,
    /// The drawing its manifest has (`apppkg::icon`), or "".
    pub icon: String,
}

/// The update server, for the Software window: which one, what is known of it, and whether something is wrong.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UpdateNote { pub server: String, pub state: String, pub trouble: bool,
    /// What is installed by itself: `off`, `programs` or `all` (the setting `auto-update`).
    pub auto: String }

/// A printer the machine knows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PrinterRow {
    pub name: String,
    pub uri: String,
    /// What it said of itself when it was last asked, or why it did not answer; empty: it was not asked yet.
    pub heard: String,
    /// What it can do (`printproto`'s `Can` as text); empty: not known.
    pub can: String,
    /// It is spoken to encrypted, and an administrator trusts its certificate.
    pub encrypted: bool,
    pub trusted: bool,
    /// The certificate it shows (SHA-256, hex), if that is not the trusted one.
    pub shown: String,
}

/// Printers that are on USB, and what a search for those on the network found.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PrinterSearch {
    pub looking: bool,
    /// One was made since the start.
    pub made: bool,
    /// (name, model, address)
    pub found: Vec<(String, String, String)>,
}

/// Settings > Backups: whether they are on, and how; while they are off, the disks an administrator can choose.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Backups {
    pub on: bool,
    /// What the disk is called; nothing if it is not connected.
    pub disk: String,
    /// Its key is open, so that they go on by themselves.
    pub open: bool,
    /// Minutes from one to the next.
    pub every: u32,
    /// When the last one ended; nothing before the first.
    pub last: String,
    /// What came of the last one that went wrong.
    pub trouble: String,
    pub disks: Vec<BackupDisk>,
}
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BackupDisk {
    /// Its folder in `/media`, and what it is called.
    pub at: String,
    pub name: String,
    pub fs: String,
    pub free: String,
    /// It has backups of this computer, which go on with the passphrase they were made with.
    pub has: bool,
}

/// A held app request waiting for the person at the screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PromptReq { pub app: String, pub perm: u16, pub what: String }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer { Deny, Once, Always }

/// A program asking the person at the screen for admin rights (`CALL_ELEVATE`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ElevateReq { pub program: String, pub pid: u32, pub user: String, pub reason: String }

pub trait Provider {
    /// The desktop is at work on a command elsewhere (`desktopd`) and has no question: time to serve others.
    fn between(&mut self) {}
    fn perm_rows(&mut self) -> Vec<PermRow> { Vec::new() }
    /// Allow or take back a permission for the signed-in user.
    fn set_user_perm(&mut self, _app: &str, _perm: u16, _on: bool) -> Result<(), String> { Err(String::from("not supported")) }
    /// Admin: system-wide policy for every user: 0 ask each user, 1 allow for everyone, 2 block for everyone.
    fn set_system_perm(&mut self, _app: &str, _perm: u16, _state: u8) -> Result<(), String> { Err(String::from("not supported")) }
    fn pkg_rows(&mut self) -> Vec<PkgRow> { Vec::new() }
    /// The package history, oldest first, as `pkg history` prints it (without styling).
    fn pkg_history(&mut self) -> Vec<String> { Vec::new() }
    /// The update server, if one is set.
    fn update_note(&mut self) -> Option<UpdateNote> { None }
    /// Has the update server asked now.
    fn updates_check(&mut self) -> Result<(), String> { Err(String::from("not supported")) }
    fn pkg_install(&mut self, _name: &str, _system: bool) -> Result<String, String> { Err(String::from("not supported")) }
    fn pkg_install_file(&mut self, _path: &str, _system: bool) -> Result<String, String> { Err(String::from("not supported")) }
    fn pkg_remove(&mut self, _name: &str) -> Result<String, String> { Err(String::from("not supported")) }
    /// Wi-Fi networks heard, strongest first: "ssid<TAB>signal dBm<TAB>secure 0|1<TAB>connected 0|1<TAB>remembered 0|1".
    /// Scans first, so it may take half a second.
    fn wifi_networks(&mut self) -> Vec<String> { Vec::new() }
    /// Joins a network; an empty passphrase for an open or remembered one. Answers the status line.
    fn wifi_join(&mut self, _ssid: &str, _pass: &str) -> Result<String, String> { Err(String::from("no Wi-Fi")) }
    /// Leaves the network in use; false if none.
    fn wifi_leave(&mut self) -> bool { false }
    /// Remembered networks, most recent first: "ssid<TAB>WPA2-Personal|WPA3-Personal|open".
    fn wifi_known(&mut self) -> Vec<String> { Vec::new() }
    /// Forgets a remembered network (leaving it if in use). Answers what was done.
    fn wifi_forget(&mut self, _ssid: &str) -> Result<String, String> { Err(String::from("no Wi-Fi")) }
    /// One line: the network in use and how ("Connected to ..."), or "Not connected".
    fn wifi_status(&mut self) -> String { String::from("Wi-Fi is not available") }
    /// The printers files can go to, the default first.
    fn printers(&mut self) -> Vec<PrinterRow> { Vec::new() }
    fn printers_found(&mut self) -> PrinterSearch { PrinterSearch::default() }
    /// What `print` does with printers: `find`, `add <name> <address>`, `default|remove|check <name>`, `trust <name> <fingerprint>`.
    /// Answers what was done.
    fn printer_do(&mut self, _what: &str) -> Result<String, String> { Err(String::from("no print service")) }
    /// Prints a file, read with the person's rights, on the printer of that name, as `how` says (`printproto`'s `Options` as
    /// text). Answers what was done.
    fn print_file(&mut self, _path: &str, _printer: &str, _how: &str) -> Result<String, String> { Err(String::from("no print service")) }
    /// Goes back to the version kept with the installed one (`pkg rollback`).
    fn pkg_rollback(&mut self, _name: &str) -> Result<String, String> { Err(String::from("not supported")) }
    /// Reads a package file for the install sheet (signature is checked again at install).
    fn package_at(&mut self, _path: &str) -> Result<PkgRow, String> { Err(String::from("not a package")) }
    fn pending_prompt(&mut self) -> Option<PromptReq> { None }
    fn answer_prompt(&mut self, _a: Answer) {}
    fn pending_elevation(&mut self) -> Option<ElevateReq> { None }
    /// `Some(pin)` allows with the admin's PIN or password; `None` refuses. An error (a wrong PIN) keeps the
    /// request waiting unless the provider gave up on it, in which case `pending_elevation` no longer shows it.
    fn answer_elevation(&mut self, _pin: Option<&str>) -> Result<(), String> { Ok(()) }

    fn user_name(&self) -> String;
    fn is_admin(&self) -> bool;
    fn home(&self) -> String;
    fn prompt(&self) -> String;
    fn list(&mut self, path: &str) -> Result<Vec<Item>, String>;
    fn read_text(&mut self, path: &str) -> Result<String, String>;
    /// Starts an app that comes with the system, for a file if `file` is not empty; its window opens by itself.
    fn start_app(&mut self, _app: &str, _file: &str) -> Result<(), String> { Err(String::from("not supported")) }
    /// The installed app that says it opens files with this ending.
    fn opener(&mut self, _ending: &str) -> Option<String> { None }
    /// The app this person can run by the name of its package, or that is called that. (Asked often: it need not read it anew.)
    fn app_face(&mut self, _app: &str) -> Option<AppFace> { None }
    /// Files shows `shown`, and says how much is in the folders `counted` and in each folder of `shown`. The desktop is told
    /// once ([`crate::remote::Cmd::FilesChanged`]) when something of that changed since this call.
    fn watch_files(&mut self, _shown: &str, _counted: &[String]) {}
    fn is_dir(&mut self, path: &str) -> Option<bool>;
    fn search(&mut self, q: &str, limit: usize) -> Vec<Found>;
    fn run(&mut self, line: &str) -> Run;
    /// Whether the arguments must be excluded from terminal echo and history.
    fn private_command(&self, _line: &str) -> Option<&'static str> { None }
    /// Which character of a line that is being typed is the first of a PIN or passphrase: from there on it shows as dots.
    fn secret_at(&self, _line: &str) -> Option<usize> { None }
    /// `private_command` as an owned name, for the desktop's message boundary (`wire`).
    fn private_command_name(&self, line: &str) -> Option<String> { self.private_command(line).map(String::from) }
    /// Ctrl+C in the Terminal: sends an interrupt to the programs started from it that still run; returns how many.
    fn interrupt(&mut self) -> usize { 0 }
    /// Job control in the Terminal: Ctrl+Z stops the programs started from it (`stop`), `fg` and `bg` continue
    /// them; returns how many.
    fn job_control(&mut self, _stop: bool) -> usize { 0 }
    /// Settings > Status: how the network, storage, updates and backups are doing, each with what to do about a
    /// problem (empty when the host has nothing to say).
    fn health(&mut self) -> Vec<Health> { Vec::new() }
    /// Settings > Backups: `backup` with these arguments (`list`, `now`, `restore ...`, `every ...` or `off`), answered at
    /// once, as the signed-in person; the output lines as the Terminal would show them.
    fn backup(&mut self, _args: &str) -> Vec<String> { Vec::new() }
    fn backup_state(&mut self) -> Backups { Backups::default() }
    /// Turns them on, to the disk at `disk`, and begins the first; the answer is as that of `backup`.
    fn backup_on(&mut self, _disk: &str, _pass: &str) -> Vec<String> { Vec::new() }
    /// What Files asks for: a new folder at `path`, `path` copied or moved to `to` (which is not there yet), or `path`
    /// deleted with all in it. True: it goes on, and `file_work` tells how far it is; one at a time.
    fn file_do(&mut self, _what: FileDo, _path: &str, _to: &str) -> Result<bool, String> { Err(String::from("not available here")) }
    /// None: it is done. An error is said once.
    fn file_work(&mut self) -> Result<Option<FileWork>, String> { Ok(None) }
    /// Ends it; nothing half copied stays.
    fn file_stop(&mut self) {}
    /// Where the last thing went that `file_do` put into the trash can, or back.
    fn file_went(&self) -> String { String::new() }
    /// The next bytes of a picture of the screen, which go to `at` in a new file in the person's Pictures; with the
    /// `last` it is there, and this answers its path. `at` 0 gives up one that was not finished, and with no bytes that
    /// is all.
    fn picture_part(&mut self, _at: u32, _data: &[u8], _last: bool) -> Result<String, String> { Err(String::from("not available here")) }
    /// Settings > Region: `hostname`, `locale` and `timezone` as the system has them, and `now`, in seconds since 1970.
    fn config(&mut self) -> Vec<(String, String)> { Vec::new() }
    /// Asks the settings service to change one of them. What it takes shows in [`Provider::config`] a moment later.
    fn config_set(&mut self, _key: &str, _value: &str) -> Result<String, String> { Err(String::from("The system's settings cannot be changed here")) }
    /// e.g. "27.4 MiB free on Aurora Disk"
    fn free_text(&mut self) -> String;
    /// Free space on the disk holding `path` (defaults to the root disk).
    fn free_text_at(&mut self, _path: &str) -> String { self.free_text() }
    /// Every disk the signed-in user may open; the root disk comes first.
    fn volumes(&mut self) -> Vec<Vol> {
        alloc::vec![Vol { name: String::from("Aurora Disk"), path: String::from("/"), fs: String::from("AuraFS"), read_only: false, shared: false }]
    }
    /// e.g. "Private to alice", "Public folder"
    fn sphere_note(&mut self, path: &str) -> String;
    /// Rows for the Settings window: (label, value).
    fn about(&mut self) -> Vec<(String, String)>;
    /// Command names starting with `prefix` (Tab completion).
    fn complete(&self, prefix: &str) -> Vec<String>;
    /// Accounts for the sign-in screen.
    fn accounts(&self) -> Vec<Person> { Vec::new() }
    fn sign_in_mode(&self) -> SignInMode { SignInMode::SignIn }
    fn can_reset_setup_code(&self) -> bool { false }
    fn reset_setup_code(&mut self, _recovery_code: &str) -> Result<SetupCode, String> {
        Err(String::from("Setup code reset is not available"))
    }
    /// Trusted local setup only. No shell, network, or user-mode service calls this.
    fn enroll_admin(&mut self, _code: &str, _password: &str, _confirmation: &str) -> Result<(), String> {
        Err(String::from("Administrator enrollment is not available"))
    }
    /// Checks a PIN and makes `user` the session user (unlocking their files).
    fn sign_in(&mut self, _user: &str, _pin: &str) -> Result<(), String> { Err(String::from("sign-in is not available")) }
    /// True right after `sign_in` when the host keeps the previous person's session running and gives the new
    /// person a desktop of their own (fast user switching): the desktop that took the PIN stays locked.
    fn switching(&self) -> bool { false }
    /// Sleep, restart or shut down from the sign-in screen.
    fn power(&mut self, _a: Power) -> Result<(), String> { Err(String::from("not available here")) }
    /// Ends the session of who is at the (locked) screen: soon after, their programs have ended and their files are locked.
    fn sign_out(&mut self) -> Result<(), String> { Err(String::from("not available here")) }
    /// Has a picture of the person's read for the wallpaper, covering `w` x `h` pixels: it comes with `Cmd::Backdrop`.
    fn backdrop(&mut self, _path: &str, _w: u32, _h: u32) -> Result<(), String> { Err(String::from("pictures cannot be read here")) }
    /// What is in a file, for a quick look: of a picture all of it, in at most `w` x `h` pixels. Only the last one asked for
    /// comes; without a path none does.
    fn glance(&mut self, _path: &str, _w: u32, _h: u32) -> Result<Glance, String> { Ok(Glance::Nothing) }
    /// Has a picture in the folder that shows read in at most `w` x `h` pixels, for its card: it comes with `Cmd::Preview`. As
    /// with `glance` only the last one asked for does. A file whose picture is not for everybody who is near has none.
    fn preview(&mut self, _path: &str, _w: u32, _h: u32) -> Result<(), String> { Err(String::from("pictures cannot be read here")) }
    /// Remembers how the person wants the desktop to look (the keys and values of `Effect::Look`).
    fn keep(&mut self, _key: &str, _value: &str) -> Result<(), String> { Err(String::from("not available here")) }
    /// Remembers which windows the person has open (`desktop::again`); empty: it is forgotten.
    fn keep_windows(&mut self, _list: &str) -> Result<(), String> { Err(String::from("not available here")) }
    /// Sets how loud the machine is: 0 to 100 percent, and whether the sound is off.
    fn set_volume(&mut self, _percent: u8, _muted: bool) {}
    /// The next of the keyboard layouts is in use from now on.
    fn next_keyboard(&mut self) {}
    /// Opens a WAV, MP3 or AVI file and starts playing it.
    fn media_open(&mut self, _path: &str) -> Result<MediaInfo, String> { Err(String::from("media playback is not available here")) }
    /// Uses the current session's credentials, never an identity supplied by the UI.
    fn task_snapshot(&mut self) -> TaskSnapshot { TaskSnapshot::default() }
    fn task_end(&mut self, _pid: u32) -> Result<(), String> { Err(String::from("Ending processes is not available here")) }
    /// The person's own services and those of the system, as their service managers last reported them.
    fn services(&mut self) -> Vec<ServiceRow> { Vec::new() }
    /// `start`, `stop` or `restart` for one of them: a system service for an administrator, one of their `own` for anyone.
    fn service_control(&mut self, _verb: &str, _name: &str, _own: bool) -> Result<String, String> { Err(String::from("Controlling services is not available here")) }
    /// What is known about one: its state, limits and last exits.
    fn service_detail(&mut self, _name: &str, _own: bool) -> Vec<String> { Vec::new() }
}

/// Terminal line styles, encoded as a leading control character so plain
/// `String`s can carry them across crates.
pub mod style {
    pub const ACCENT: char = '\u{1}';
    pub const DIM: char = '\u{2}';
    pub const ERR: char = '\u{3}';
    pub const OK: char = '\u{4}';
    pub const HEAD: char = '\u{5}';
    /// The text without its style marks.
    pub fn strip(s: &str) -> alloc::string::String { s.chars().filter(|c| !('\u{1}'..='\u{5}').contains(c)).collect() }
}
