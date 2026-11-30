//! The boundary between the desktop and the rest of the system. The desktop
//! never touches the file system or the shell directly; the kernel (or a host
//! preview) hands it a `Provider`.
use alloc::string::String;
use alloc::vec::Vec;
use udsp::{Kind, Visibility};

#[derive(Clone, Debug)]
pub struct Item {
    pub name: String, pub folder: bool, pub public: bool,
    /// Plaintext size in bytes (files) and whether it is encrypted at rest.
    pub size: u64, pub encrypted: bool, pub system: bool,
}

/// An account offered on the sign-in screen.
#[derive(Clone, Debug)]
pub struct Person { pub name: String, pub admin: bool }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SignInMode { SignIn, EnrollAdmin, Blocked }
pub type SetupCode = zeroize::Zeroizing<String>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Power { Sleep, Restart, ShutDown }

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
    /// A toast: (title, body, warning?).
    Notify(String, String, bool),
    /// Appearance: true = dark.
    Theme(bool),
}

#[derive(Default)]
pub struct Run { pub lines: Vec<String>, pub effects: Vec<Effect> }

/// A disk shown in the Files sidebar.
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

/// Player buttons and keys, handed to the kernel (see `Desktop::media_requests`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaCtl { Toggle, Stop }

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskRow {
    pub pid: u32,
    pub name: String,
    pub owner: String,
    pub state: &'static str,
    pub cpu_ms: u64,
    pub pages: u64,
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

pub trait Provider {
    fn user_name(&self) -> String;
    fn is_admin(&self) -> bool;
    fn home(&self) -> String;
    fn prompt(&self) -> String;
    fn list(&mut self, path: &str) -> Result<Vec<Item>, String>;
    fn read_text(&mut self, path: &str) -> Result<String, String>;
    fn is_dir(&mut self, path: &str) -> Option<bool>;
    fn search(&mut self, q: &str, limit: usize) -> Vec<Found>;
    fn run(&mut self, line: &str) -> Run;
    /// Whether the arguments must be excluded from terminal echo and history.
    fn private_command(&self, _line: &str) -> Option<&'static str> { None }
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
    /// Sleep, restart or shut down from the sign-in screen.
    fn power(&mut self, _a: Power) -> Result<(), String> { Err(String::from("not available here")) }
    /// Opens a WAV, MP3 or AVI file and starts playing it.
    fn media_open(&mut self, _path: &str) -> Result<MediaInfo, String> { Err(String::from("media playback is not available here")) }
    /// Uses the current session's credentials, never an identity supplied by the UI.
    fn task_snapshot(&mut self) -> TaskSnapshot { TaskSnapshot::default() }
    fn task_end(&mut self, _pid: u32) -> Result<(), String> { Err(String::from("Ending processes is not available here")) }
}

/// Terminal line styles, encoded as a leading control character so plain
/// `String`s can carry them across crates.
pub mod style {
    pub const ACCENT: char = '\u{1}';
    pub const DIM: char = '\u{2}';
    pub const ERR: char = '\u{3}';
    pub const OK: char = '\u{4}';
    pub const HEAD: char = '\u{5}';
}
