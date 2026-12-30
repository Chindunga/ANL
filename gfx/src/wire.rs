//! The `Provider` boundary as messages, so the desktop can run in its own process.
//!
//! Every `Provider` method has a call number. A [`Proxy`] implements `Provider` by encoding each call and
//! handing the bytes to a [`Link`]; on the other side [`serve`] decodes the call, runs it on the real
//! provider and encodes the answer. The encoding is a plain length-prefixed byte format with no pointers and
//! no trust in lengths: a malformed message decodes to `None` and is answered as a failed call.
use crate::provider::*;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;
use udsp::{Kind, Visibility};

/// The longest string or list a message may carry (anything longer is refused, not truncated).
pub const MAX_ITEMS: usize = 1 << 20;

#[derive(Default)]
pub struct W(pub Vec<u8>);
pub struct R<'a> { b: &'a [u8], at: usize }

impl W {
    pub fn new() -> Self { W(Vec::new()) }
    pub fn u8(&mut self, v: u8) -> &mut Self { self.0.push(v); self }
    pub fn u32(&mut self, v: u32) -> &mut Self { self.0.extend_from_slice(&v.to_le_bytes()); self }
    pub fn u64(&mut self, v: u64) -> &mut Self { self.0.extend_from_slice(&v.to_le_bytes()); self }
    pub fn put<T: Wire>(&mut self, v: &T) -> &mut Self { v.put(self); self }
}

impl<'a> R<'a> {
    pub fn new(b: &'a [u8]) -> Self { R { b, at: 0 } }
    pub fn bytes(&mut self, n: usize) -> Option<&'a [u8]> {
        let s = self.b.get(self.at..self.at.checked_add(n)?)?;
        self.at += n;
        Some(s)
    }
    pub fn u8(&mut self) -> Option<u8> { self.bytes(1).map(|b| b[0]) }
    pub fn u32(&mut self) -> Option<u32> { self.bytes(4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])) }
    pub fn u64(&mut self) -> Option<u64> { self.bytes(8).and_then(|b| b.try_into().ok()).map(u64::from_le_bytes) }
    pub fn get<T: Wire>(&mut self) -> Option<T> { T::get(self) }
    /// True when every byte was used.
    pub fn done(&self) -> bool { self.at == self.b.len() }
}

pub trait Wire: Sized {
    fn put(&self, w: &mut W);
    fn get(r: &mut R) -> Option<Self>;
}

impl Wire for u8 { fn put(&self, w: &mut W) { w.u8(*self); } fn get(r: &mut R) -> Option<Self> { r.u8() } }
impl Wire for u16 { fn put(&self, w: &mut W) { w.u32(*self as u32); } fn get(r: &mut R) -> Option<Self> { r.u32()?.try_into().ok() } }
impl Wire for u32 { fn put(&self, w: &mut W) { w.u32(*self); } fn get(r: &mut R) -> Option<Self> { r.u32() } }
impl Wire for u64 { fn put(&self, w: &mut W) { w.u64(*self); } fn get(r: &mut R) -> Option<Self> { r.u64() } }
impl Wire for i32 { fn put(&self, w: &mut W) { w.u32(*self as u32); } fn get(r: &mut R) -> Option<Self> { r.u32().map(|v| v as i32) } }
impl Wire for usize { fn put(&self, w: &mut W) { w.u64(*self as u64); } fn get(r: &mut R) -> Option<Self> { r.u64()?.try_into().ok() } }
impl Wire for f32 { fn put(&self, w: &mut W) { w.u32(self.to_bits()); } fn get(r: &mut R) -> Option<Self> { r.u32().map(f32::from_bits) } }
impl Wire for bool {
    fn put(&self, w: &mut W) { w.u8(*self as u8); }
    fn get(r: &mut R) -> Option<Self> { match r.u8()? { 0 => Some(false), 1 => Some(true), _ => None } }
}
impl Wire for String {
    fn put(&self, w: &mut W) { w.u32(self.len() as u32); w.0.extend_from_slice(self.as_bytes()); }
    fn get(r: &mut R) -> Option<Self> {
        let n = r.u32()? as usize;
        if n > MAX_ITEMS { return None; }
        core::str::from_utf8(r.bytes(n)?).ok().map(String::from)
    }
}
impl<T: Wire> Wire for Option<T> {
    fn put(&self, w: &mut W) { match self { None => { w.u8(0); } Some(v) => { w.u8(1); v.put(w); } } }
    fn get(r: &mut R) -> Option<Self> { match r.u8()? { 0 => Some(None), 1 => Some(Some(T::get(r)?)), _ => None } }
}
impl<T: Wire> Wire for Vec<T> {
    fn put(&self, w: &mut W) { w.u32(self.len() as u32); for v in self { v.put(w); } }
    fn get(r: &mut R) -> Option<Self> {
        let n = r.u32()? as usize;
        if n > MAX_ITEMS { return None; }
        let mut out = Vec::new();
        for _ in 0..n { out.push(T::get(r)?); }
        Some(out)
    }
}
impl<T: Wire, E: Wire> Wire for Result<T, E> {
    fn put(&self, w: &mut W) { match self { Ok(v) => { w.u8(0); v.put(w); } Err(e) => { w.u8(1); e.put(w); } } }
    fn get(r: &mut R) -> Option<Self> { match r.u8()? { 0 => Some(Ok(T::get(r)?)), 1 => Some(Err(E::get(r)?)), _ => None } }
}
impl Wire for () { fn put(&self, _: &mut W) {} fn get(_: &mut R) -> Option<Self> { Some(()) } }
impl<A: Wire, B: Wire> Wire for (A, B) {
    fn put(&self, w: &mut W) { self.0.put(w); self.1.put(w); }
    fn get(r: &mut R) -> Option<Self> { Some((A::get(r)?, B::get(r)?)) }
}
impl<A: Wire, B: Wire, C: Wire> Wire for (A, B, C) {
    fn put(&self, w: &mut W) { self.0.put(w); self.1.put(w); self.2.put(w); }
    fn get(r: &mut R) -> Option<Self> { Some((A::get(r)?, B::get(r)?, C::get(r)?)) }
}
impl Wire for Secret {
    fn put(&self, w: &mut W) { String::put(self, w); }
    fn get(r: &mut R) -> Option<Self> { String::get(r).map(zeroize::Zeroizing::new) }
}

/// Fieldwise encoding for plain structs.
macro_rules! record {
    ($t:ident { $($f:ident),* $(,)? }) => {
        impl Wire for $t {
            fn put(&self, w: &mut W) { $( self.$f.put(w); )* }
            fn get(r: &mut R) -> Option<Self> { Some($t { $( $f: r.get()?, )* }) }
        }
    };
}
/// Fieldless enums by position.
macro_rules! choice {
    ($t:ident [ $($v:ident),* $(,)? ]) => {
        impl Wire for $t {
            fn put(&self, w: &mut W) { let all = [$($t::$v),*]; w.u8(all.iter().position(|x| x == self).unwrap_or(0) as u8); }
            fn get(r: &mut R) -> Option<Self> { let all = [$($t::$v),*]; all.get(r.u8()? as usize).copied() }
        }
    };
}

record!(Item { name, folder, public, size, encrypted, system, changed });
record!(Person { name, admin });
record!(FileWork { files, bytes, of, at });
record!(Vol { name, path, fs, read_only, shared });
record!(Health { area, level, state, fix });
record!(MediaInfo { title, video, audio, output, dur_ms });
record!(HardwareSnapshot { cpu_model, pci_functions, usb_devices, audio_ready, ethernet });
record!(TaskSnapshot { system_cpu, ram_used, ram_total, disk_busy, disk_rates, gpu_busy, hardware, worker_cpu, workers, heap_used, heap_total, processes });
record!(ServiceRow { name, state, note, own });
record!(PermRow { name, title, group, note, version, declared, user, allow, deny, running, locked, icon });
record!(AppFace { name, title, icon, opens });
record!(PkgRow { name, title, summary, version, tool, perms, requires, installed, update, source, signer, previous, away, coming, base, waits, icon });
record!(UpdateNote { server, state, trouble, auto });
record!(PrinterRow { name, uri, heard, can, encrypted, trusted, shown });
record!(PrinterSearch { looking, made, found });
record!(Backups { on, disk, open, every, last, trouble, disks });
record!(BackupDisk { at, name, fs, free, has });
record!(PromptReq { app, perm, what });
record!(ElevateReq { program, pid, user, reason });
record!(Run { lines, effects, later });
choice!(SignInMode [SignIn, EnrollAdmin, Blocked]);
choice!(Power [Sleep, Restart, ShutDown]);
choice!(FileDo [Folder, Copy, Move, Remove, Trash, PutBack]);
choice!(PermGroup [BuiltIn, Installed, Process]);
choice!(Answer [Deny, Once, Always]);
choice!(Kind [Folder, Document, App, Setting]);

/// Process states the task list shows (a row carries one of these, by position).
pub const STATES: [&str; 8] = ["Running", "Ready", "Sleeping", "Input", "Waiting", "In call", "Setup", "Ending"];
impl Wire for TaskRow {
    fn put(&self, w: &mut W) {
        self.pid.put(w); self.name.put(w); self.owner.put(w);
        w.u8(STATES.iter().position(|s| *s == self.state).unwrap_or(1) as u8);
        self.cpu_ms.put(w); self.pages.put(w); self.files.put(w); self.net.put(w); self.can_end.put(w);
    }
    fn get(r: &mut R) -> Option<Self> {
        Some(TaskRow { pid: r.get()?, name: r.get()?, owner: r.get()?, state: STATES.get(r.u8()? as usize)?, cpu_ms: r.get()?, pages: r.get()?, files: r.get()?, net: r.get()?, can_end: r.get()? })
    }
}
impl Wire for Glance {
    fn put(&self, w: &mut W) { match self { Glance::Text(t) => { w.u8(0); t.put(w); } Glance::Picture => { w.u8(1); } Glance::Nothing => { w.u8(2); } } }
    fn get(r: &mut R) -> Option<Self> { match r.u8()? { 0 => Some(Glance::Text(r.get()?)), 1 => Some(Glance::Picture), 2 => Some(Glance::Nothing), _ => None } }
}
impl Wire for Visibility {
    fn put(&self, w: &mut W) { match self { Visibility::Private(u) => { w.u8(0); u.put(w); } Visibility::Public => { w.u8(1); } Visibility::System => { w.u8(2); } } }
    fn get(r: &mut R) -> Option<Self> { match r.u8()? { 0 => Some(Visibility::Private(r.get()?)), 1 => Some(Visibility::Public), 2 => Some(Visibility::System), _ => None } }
}
record!(Found { name, path, kind, vis });
/// (A button for a program is made in the desktop itself, and never comes from outside.)
impl Wire for Act {
    fn put(&self, w: &mut W) {
        match self {
            Act::Reopen(s) => { w.u8(0); s.put(w); }
            Act::Open(s) => { w.u8(1); s.put(w); }
            Act::Show(s) => { w.u8(2); s.put(w); }
            Act::Printers => { w.u8(3); }
            Act::Software => { w.u8(4); }
            Act::SignOut => { w.u8(5); }
            Act::Tell { .. } => { w.u8(255); }
        }
    }
    fn get(r: &mut R) -> Option<Act> {
        Some(match r.u8()? { 0 => Act::Reopen(r.get()?), 1 => Act::Open(r.get()?), 2 => Act::Show(r.get()?), 3 => Act::Printers, 4 => Act::Software, 5 => Act::SignOut, _ => return None })
    }
}

impl Wire for Effect {
    fn put(&self, w: &mut W) {
        match self {
            Effect::OpenApp(s) => { w.u8(0); s.put(w); }
            Effect::OpenFolder(s) => { w.u8(1); s.put(w); }
            Effect::OpenFile(s) => { w.u8(2); s.put(w); }
            Effect::Close(s) => { w.u8(3); s.put(w); }
            Effect::Clear => { w.u8(4); }
            Effect::Windows => { w.u8(5); }
            Effect::UserChanged => { w.u8(6); }
            Effect::Lock => { w.u8(7); }
            Effect::SignOut => { w.u8(12); }
            Effect::Notify(a, b, c, d) => { w.u8(8); a.put(w); b.put(w); c.put(w); d.put(w); }
            Effect::Look(k, v) => { w.u8(9); k.put(w); v.put(w); }
            Effect::Visual(n, on) => { w.u8(10); n.put(w); on.put(w); }
            Effect::Access(k, v) => { w.u8(11); k.put(w); v.put(w); }
        }
    }
    fn get(r: &mut R) -> Option<Self> {
        Some(match r.u8()? {
            0 => Effect::OpenApp(r.get()?), 1 => Effect::OpenFolder(r.get()?), 2 => Effect::OpenFile(r.get()?), 3 => Effect::Close(r.get()?),
            4 => Effect::Clear, 5 => Effect::Windows, 6 => Effect::UserChanged, 7 => Effect::Lock, 12 => Effect::SignOut,
            8 => Effect::Notify(r.get()?, r.get()?, r.get()?, r.get()?), 9 => Effect::Look(r.get()?, r.get()?), 10 => Effect::Visual(r.get()?, r.get()?), 11 => Effect::Access(r.get()?, r.get()?),
            _ => return None,
        })
    }
}

/// A decoded argument as the provider method takes it (`String` as `&str`).
pub trait Owned { type Arg<'a> where Self: 'a; fn arg(&self) -> Self::Arg<'_>; }
impl Owned for String { type Arg<'a> = &'a str; fn arg(&self) -> &str { self } }
/// (These are wiped when they have been answered.)
impl Owned for Secret { type Arg<'a> = &'a str; fn arg(&self) -> &str { self } }
impl Owned for Option<Secret> { type Arg<'a> = Option<&'a str>; fn arg(&self) -> Option<&str> { self.as_ref().map(|s| s.as_str()) } }
impl Owned for Option<String> { type Arg<'a> = Option<&'a str>; fn arg(&self) -> Option<&str> { self.as_deref() } }
/// An argument as the proxy method receives it, encoded as its owned form.
pub trait PutArg { fn put_arg(&self, w: &mut W); }
impl Owned for Vec<u8> { type Arg<'a> = &'a [u8]; fn arg(&self) -> &[u8] { self } }
impl PutArg for &str { fn put_arg(&self, w: &mut W) { w.u32(self.len() as u32); w.0.extend_from_slice(self.as_bytes()); } }
impl Owned for Vec<String> { type Arg<'a> = &'a [String]; fn arg(&self) -> &[String] { self } }
impl PutArg for &[String] { fn put_arg(&self, w: &mut W) { w.u32(self.len() as u32); for s in *self { s.put(w); } } }
impl PutArg for &[u8] { fn put_arg(&self, w: &mut W) { w.u32(self.len() as u32); w.0.extend_from_slice(self); } }
impl PutArg for Option<&str> { fn put_arg(&self, w: &mut W) { match self { None => { w.u8(0); } Some(s) => { w.u8(1); s.put_arg(w); } } } }
macro_rules! plain_arg {
    ($($t:ty),*) => { $(
        impl Owned for $t { type Arg<'a> = $t; fn arg(&self) -> $t { *self } }
        impl PutArg for $t { fn put_arg(&self, w: &mut W) { self.put(w); } }
    )* };
}
plain_arg!(u8, u16, u32, usize, bool, Answer, Power, FileDo);

/// Carries one encoded call to the provider and brings back the encoded answer.
pub trait Link { fn ask(&mut self, req: &[u8]) -> Vec<u8>; }

/// Defines the call numbers, the proxy methods and the server dispatch from one list, so the three cannot
/// disagree. `mut` methods take `&mut self`, `ref` methods `&self`.
macro_rules! calls {
    ($( $n:literal $kind:ident $name:ident ( $( $a:ident : $at:ty => $ot:ty ),* ) -> $ret:ty ; )*) => {
        /// Call numbers, for logs and tests.
        pub const CALLS: &[(u8, &str)] = &[ $( ($n, stringify!($name)), )* ];

        /// Runs one encoded call on `p` and encodes the answer. None if the call was malformed.
        pub fn serve<P: Provider + ?Sized>(p: &mut P, req: &[u8]) -> Option<Vec<u8>> {
            let mut r = R::new(req);
            let id = r.u8()?;
            let mut w = W::new();
            match id {
                $( $n => {
                    $( let $a: $ot = r.get()?; )*
                    if !r.done() { return None; }
                    let out: $ret = p.$name( $( Owned::arg(&$a) ),* );
                    out.put(&mut w);
                } )*
                _ => return None,
            }
            Some(w.0)
        }

        impl<L: Link> Provider for Proxy<L> {
            $( calls!(@method $kind $n $name ( $( $a : $at => $ot ),* ) -> $ret); )*
            fn private_command(&self, line: &str) -> Option<&'static str> {
                self.private_command_name(line).map(|n| PRIVATE.iter().copied().find(|p| *p == n).unwrap_or("command"))
            }
        }
    };
    (@method mut $n:literal $name:ident ( $( $a:ident : $at:ty => $ot:ty ),* ) -> $ret:ty) => {
        fn $name(&mut self $(, $a: $at)*) -> $ret {
            let mut w = W(Vec::with_capacity(ASKED)); w.u8($n); $( calls!(@put w $a $at); )*
            self.call(w)
        }
    };
    (@method ref $n:literal $name:ident ( $( $a:ident : $at:ty => $ot:ty ),* ) -> $ret:ty) => {
        fn $name(&self $(, $a: $at)*) -> $ret {
            let mut w = W(Vec::with_capacity(ASKED)); w.u8($n); $( calls!(@put w $a $at); )*
            self.call(w)
        }
    };
    (@put $w:ident $a:ident $t:ty) => { PutArg::put_arg(&$a, &mut $w); };
}

/// What was asked is not left in memory.
pub fn wipe(b: &mut [u8]) { zeroize::Zeroize::zeroize(b); }

/// Room for what most calls ask. A PIN or passphrase in one is not left behind by a buffer that had to grow.
const ASKED: usize = 512;

/// A `Provider` on the far side of a [`Link`]. A call whose answer does not decode gets the answer
/// `fallback` makes (an error, an empty list).
pub struct Proxy<L: Link> { link: RefCell<L>, pub failures: core::cell::Cell<u32> }

impl<L: Link> Proxy<L> {
    pub fn new(link: L) -> Self { Proxy { link: RefCell::new(link), failures: core::cell::Cell::new(0) } }
    pub fn link(&mut self) -> &mut L { self.link.get_mut() }
    fn call<T: Wire + Fallback>(&self, mut req: W) -> T {
        let b = self.link.borrow_mut().ask(&req.0);
        wipe(&mut req.0);
        let mut r = R::new(&b);
        match T::get(&mut r) { Some(v) if r.done() => v, _ => { self.failures.set(self.failures.get() + 1); T::fallback() } }
    }
}

/// What a call answers when the other side did not answer in a form that decodes.
pub trait Fallback { fn fallback() -> Self; }
impl<T> Fallback for Vec<T> { fn fallback() -> Self { Vec::new() } }
impl<T> Fallback for Option<T> { fn fallback() -> Self { None } }
impl<T> Fallback for Result<T, String> { fn fallback() -> Self { Err(String::from("the system service did not answer")) } }
impl Fallback for String { fn fallback() -> Self { String::new() } }
impl Fallback for bool { fn fallback() -> Self { false } }
impl Fallback for usize { fn fallback() -> Self { 0 } }
impl Fallback for () { fn fallback() -> Self {} }
impl Fallback for Run { fn fallback() -> Self { Run { lines: alloc::vec![String::from("\u{3}the system service did not answer")], effects: Vec::new(), later: None } } }
impl Fallback for SignInMode { fn fallback() -> Self { SignInMode::Blocked } }
impl Fallback for Backups { fn fallback() -> Self { Backups::default() } }
impl Fallback for PrinterSearch { fn fallback() -> Self { PrinterSearch::default() } }
impl Fallback for TaskSnapshot { fn fallback() -> Self { TaskSnapshot::default() } }

calls! {
    1 mut perm_rows() -> Vec<PermRow>;
    2 mut set_user_perm(app: &str => String, perm: u16 => u16, on: bool => bool) -> Result<(), String>;
    3 mut set_system_perm(app: &str => String, perm: u16 => u16, state: u8 => u8) -> Result<(), String>;
    4 mut pkg_rows() -> Vec<PkgRow>;
    5 mut pkg_install(name: &str => String, system: bool => bool) -> Result<String, String>;
    6 mut pkg_install_file(path: &str => String, system: bool => bool) -> Result<String, String>;
    7 mut pkg_remove(name: &str => String) -> Result<String, String>;
    8 mut package_at(path: &str => String) -> Result<PkgRow, String>;
    9 mut pending_prompt() -> Option<PromptReq>;
    10 mut answer_prompt(a: Answer => Answer) -> ();
    11 mut pending_elevation() -> Option<ElevateReq>;
    12 mut answer_elevation(pin: Option<&str> => Option<Secret>) -> Result<(), String>;
    13 ref user_name() -> String;
    14 ref is_admin() -> bool;
    15 ref home() -> String;
    16 ref prompt() -> String;
    17 mut list(path: &str => String) -> Result<Vec<Item>, String>;
    18 mut read_text(path: &str => String) -> Result<String, String>;
    19 mut is_dir(path: &str => String) -> Option<bool>;
    20 mut search(q: &str => String, limit: usize => usize) -> Vec<Found>;
    21 mut run(line: &str => String) -> Run;
    22 mut interrupt() -> usize;
    23 mut free_text() -> String;
    24 mut free_text_at(path: &str => String) -> String;
    25 mut volumes() -> Vec<Vol>;
    26 mut sphere_note(path: &str => String) -> String;
    27 mut about() -> Vec<(String, String)>;
    28 ref complete(prefix: &str => String) -> Vec<String>;
    29 ref accounts() -> Vec<Person>;
    30 ref sign_in_mode() -> SignInMode;
    31 ref can_reset_setup_code() -> bool;
    32 mut reset_setup_code(recovery_code: &str => Secret) -> Result<SetupCode, String>;
    33 mut enroll_admin(code: &str => Secret, password: &str => Secret, confirmation: &str => Secret) -> Result<(), String>;
    34 mut sign_in(user: &str => String, pin: &str => Secret) -> Result<(), String>;
    35 ref switching() -> bool;
    36 mut power(a: Power => Power) -> Result<(), String>;
    37 mut media_open(path: &str => String) -> Result<MediaInfo, String>;
    38 mut task_snapshot() -> TaskSnapshot;
    39 mut task_end(pid: u32 => u32) -> Result<(), String>;
    40 ref private_command_name(line: &str => String) -> Option<String>;
    41 mut job_control(stop: bool => bool) -> usize;
    42 mut health() -> Vec<Health>;
    43 mut pkg_history() -> Vec<String>;
    44 mut backup(args: &str => String) -> Vec<String>;
    45 mut pkg_rollback(name: &str => String) -> Result<String, String>;
    46 mut wifi_networks() -> Vec<String>;
    47 mut wifi_join(ssid: &str => String, pass: &str => Secret) -> Result<String, String>;
    48 mut wifi_leave() -> bool;
    49 mut wifi_known() -> Vec<String>;
    50 mut wifi_forget(ssid: &str => String) -> Result<String, String>;
    51 mut wifi_status() -> String;
    52 mut printers() -> Vec<PrinterRow>;
    53 mut print_file(path: &str => String, printer: &str => String, how: &str => String) -> Result<String, String>;
    54 mut services() -> Vec<ServiceRow>;
    55 mut service_control(verb: &str => String, name: &str => String, own: bool => bool) -> Result<String, String>;
    56 mut service_detail(name: &str => String, own: bool => bool) -> Vec<String>;
    57 mut start_app(app: &str => String, file: &str => String) -> Result<(), String>;
    58 mut config() -> Vec<(String, String)>;
    59 mut config_set(key: &str => String, value: &str => String) -> Result<String, String>;
    60 mut update_note() -> Option<UpdateNote>;
    61 mut updates_check() -> Result<(), String>;
    62 mut file_do(what: FileDo => FileDo, path: &str => String, to: &str => String) -> Result<bool, String>;
    63 mut file_work() -> Result<Option<FileWork>, String>;
    64 mut file_stop() -> ();
    65 ref secret_at(line: &str => String) -> Option<usize>;
    66 ref file_went() -> String;
    67 mut picture_part(at: u32 => u32, data: &[u8] => Vec<u8>, last: bool => bool) -> Result<String, String>;
    68 mut backdrop(path: &str => String, w: u32 => u32, h: u32 => u32) -> Result<(), String>;
    69 mut keep(key: &str => String, value: &str => String) -> Result<(), String>;
    70 mut printers_found() -> PrinterSearch;
    71 mut printer_do(what: &str => String) -> Result<String, String>;
    72 mut opener(ending: &str => String) -> Option<String>;
    73 mut watch_files(shown: &str => String, counted: &[String] => Vec<String>) -> ();
    74 mut set_volume(percent: u8 => u8, muted: bool => bool) -> ();
    75 mut keep_windows(list: &str => String) -> Result<(), String>;
    76 mut next_keyboard() -> ();
    77 mut app_face(app: &str => String) -> Option<AppFace>;
    78 mut sign_out() -> Result<(), String>;
    79 mut glance(path: &str => String, w: u32 => u32, h: u32 => u32) -> Result<Glance, String>;
    80 mut preview(path: &str => String, w: u32 => u32, h: u32 => u32) -> Result<(), String>;
    81 mut backup_state() -> Backups;
    82 mut backup_on(disk: &str => String, pass: &str => Secret) -> Vec<String>;
}

/// The command words whose arguments the Terminal never echoes or keeps (PINs, passphrases). A private
/// command the far side names that is not in this list is still private, shown as "command".
pub const PRIVATE: [&str; 6] = ["become", "enrol", "repin", "unlock", "backup", "volumes"];

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    struct Mock { calls: u32 }
    impl Provider for Mock {
        fn user_name(&self) -> String { "alice".into() }
        fn is_admin(&self) -> bool { true }
        fn home(&self) -> String { "/home/alice".into() }
        fn prompt(&self) -> String { "alice@aurora ~ $".into() }
        fn list(&mut self, path: &str) -> Result<Vec<Item>, String> {
            self.calls += 1;
            if path == "/nope" { return Err("no such folder".into()); }
            Ok(vec![Item { name: "a.txt".into(), folder: false, public: true, size: 12, encrypted: false, system: false, changed: 5 }])
        }
        fn read_text(&mut self, _: &str) -> Result<String, String> { Ok("hi".into()) }
        fn is_dir(&mut self, p: &str) -> Option<bool> { Some(p == "/") }
        fn search(&mut self, q: &str, n: usize) -> Vec<Found> { vec![Found { name: q.into(), path: "/x".into(), kind: Kind::Document, vis: Visibility::Private("alice".into()) }; n.min(2)] }
        fn run(&mut self, line: &str) -> Run { Run { lines: vec![line.into()], effects: vec![Effect::Notify("t".into(), "b".into(), true, vec![Act::Show("/a".into()), Act::Software, Act::SignOut]), Effect::Look("mode".into(), "dark".into())], later: None } }
        fn free_text(&mut self) -> String { "27 MiB free".into() }
        fn sphere_note(&mut self, _: &str) -> String { "Private".into() }
        fn about(&mut self) -> Vec<(String, String)> { vec![("CPU".into(), "x86".into())] }
        fn complete(&self, p: &str) -> Vec<String> { vec![format!("{}k", p)] }
        fn private_command(&self, l: &str) -> Option<&'static str> { l.starts_with("become").then_some("become") }
        fn sign_in(&mut self, u: &str, pin: &str) -> Result<(), String> { if u == "alice" && pin == "1234" { Ok(()) } else { Err("wrong PIN".into()) } }
        fn backup_state(&mut self) -> Backups {
            let disk = BackupDisk { at: "vault".into(), name: "Vault".into(), fs: "exFAT".into(), free: "3 GiB".into(), has: true };
            Backups { on: true, disk: "Vault".into(), open: true, every: 60, last: "2026-12-30 05:10".into(), trouble: "t".into(), disks: vec![disk] }
        }
        fn backup_on(&mut self, disk: &str, pass: &str) -> Vec<String> { vec![format!("{disk}: {}", pass.len())] }
        fn answer_elevation(&mut self, pin: Option<&str>) -> Result<(), String> { if pin.is_some() { Ok(()) } else { Err("refused".into()) } }
        fn task_snapshot(&mut self) -> TaskSnapshot {
            TaskSnapshot { system_cpu: Some(0.5), ram_used: 7, processes: vec![TaskRow { pid: 3, name: "aush".into(), owner: "alice".into(), state: "Sleeping", cpu_ms: 10, pages: 4, files: 9, net: 1 << 40, can_end: false }], ..TaskSnapshot::default() }
        }
    }
    use alloc::format;

    /// The far side, run in the same process for the test.
    struct Loop(Mock);
    impl Link for Loop { fn ask(&mut self, req: &[u8]) -> Vec<u8> { serve(&mut self.0, req).unwrap_or_default() } }

    #[test]
    fn every_call_crosses_and_comes_back() {
        let mut p = Proxy::new(Loop(Mock { calls: 0 }));
        assert_eq!(p.user_name(), "alice");
        assert!(p.is_admin());
        assert_eq!(p.list("/").unwrap()[0].name, "a.txt");
        assert_eq!(p.list("/nope").unwrap_err(), "no such folder");
        assert_eq!(p.is_dir("/"), Some(true));
        let f = p.search("q", 5);
        assert_eq!(f.len(), 2);
        assert_eq!(f[0].vis, Visibility::Private("alice".into()));
        let r = p.run("look");
        assert_eq!(r.lines, vec![String::from("look")]);
        assert_eq!(r.effects[0], Effect::Notify("t".into(), "b".into(), true, vec![Act::Show("/a".into()), Act::Software, Act::SignOut]));
        assert_eq!(p.complete("loo"), vec![String::from("look")]);
        assert!(p.sign_in("alice", "1234").is_ok() && p.sign_in("alice", "0").is_err());
        assert!(p.answer_elevation(Some("0000")).is_ok() && p.answer_elevation(None).is_err());
        let b = p.backup_state();
        assert_eq!(b, Mock { calls: 0 }.backup_state());
        assert_eq!(p.backup_on("vault", "correct horse"), ["vault: 13"]);
        let t = p.task_snapshot();
        assert_eq!((t.system_cpu, t.ram_used, t.processes[0].state), (Some(0.5), 7, "Sleeping"));
        assert_eq!(p.volumes()[0].path, "/");
        assert_eq!(p.sign_in_mode(), SignInMode::SignIn);
        assert_eq!(p.link().0.calls, 2);
        assert_eq!(p.private_command("become bob 1234"), Some("become"));
        assert_eq!(p.private_command("look"), None);
        assert_eq!(p.failures.get(), 0);
    }

    #[test]
    fn malformed_messages_are_refused_not_trusted() {
        let mut m = Mock { calls: 0 };
        assert!(serve(&mut m, &[]).is_none());
        assert!(serve(&mut m, &[200]).is_none());
        // A string length past the end of the message.
        assert!(serve(&mut m, &[17, 0xff, 0xff, 0xff, 0x7f]).is_none());
        // Trailing bytes after the arguments.
        let mut w = W::new(); w.u8(17); String::from("/").put(&mut w); w.u8(9);
        assert!(serve(&mut m, &w.0).is_none());
        assert_eq!(m.calls, 0);
        // A reply that does not decode becomes the call's fallback.
        struct Bad;
        impl Link for Bad { fn ask(&mut self, _: &[u8]) -> Vec<u8> { vec![1, 2, 3] } }
        let mut p = Proxy::new(Bad);
        assert!(p.list("/").is_err());
        assert_eq!(p.sign_in_mode(), SignInMode::Blocked);
        assert_eq!(p.failures.get(), 2);
    }

    #[test]
    fn call_numbers_are_unique() {
        let mut ids: Vec<u8> = CALLS.iter().map(|c| c.0).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), CALLS.len());
    }
}
