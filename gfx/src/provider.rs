//! The boundary between the desktop and the rest of the system. The desktop
//! never touches the file system or the shell directly; the kernel (or a host
//! preview) hands it a `Provider`.
use alloc::string::String;
use alloc::vec::Vec;
use udsp::{Kind, Visibility};

#[derive(Clone, Debug)]
pub struct Item { pub name: String, pub folder: bool, pub public: bool }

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
}

#[derive(Default)]
pub struct Run { pub lines: Vec<String>, pub effects: Vec<Effect> }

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
    /// e.g. "27.4 MiB free on Aurora Disk"
    fn free_text(&mut self) -> String;
    /// e.g. "Private to alice", "Public folder"
    fn sphere_note(&mut self, path: &str) -> String;
    /// Rows for the Settings window: (label, value).
    fn about(&mut self) -> Vec<(String, String)>;
    /// Command names starting with `prefix` (Tab completion).
    fn complete(&self, prefix: &str) -> Vec<String>;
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
