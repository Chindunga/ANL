//! The AuroraOS application SDK, system side (roadmap 11.2). An app implements [`App`] and calls [`run`]:
//! the runner opens its window, follows the lifecycle, turns the kernel's messages into input events,
//! keeps the controls ([`appkit::ui`]) drawn, submits only what changed (the ABI 1.21 surface contract),
//! shows the file dialog, and gives the app the system's services through [`Cx`]: the clipboard,
//! notifications, appearance, sound, files and the network. `docs/SDK.md` is the guide.
//!
//! Everything here uses documented calls only (`CALL_SURFACE`, the file calls, `CALL_NET_*`); nothing
//! reaches into the desktop. On a system older than ABI 1.22 the services the system lacks answer
//! `Errno::NoSys` and the rest works (see [`appkit::compat`]).
#![no_std]
extern crate alloc;
use aurora_userland::sysabi;
pub use aurora_userland::sysabi::Errno;
use aurora_userland::*;
use alloc::string::String;
use alloc::collections::VecDeque;
use alloc::vec::Vec;
pub use appkit;
use appkit::compat::Features;
use appkit::dialog::{FileDialog, Mode, Step, CANCEL};
use appkit::event::{Decoder, Event, Key};
use appkit::lifecycle::{Change, Lifecycle, State};
use appkit::theme::Theme;
use appkit::words::Words;
use appkit::ui::{Action, Ui};
use gfx::canvas::Canvas;
use gfx::intl::Locale;
use gfx::scale::Scale;
use gfx::text::{Face, Fonts};

pub use aurora_userland::GrowHeap;
/// `aurora_sdk::entry!(main);`: where the program starts, with `fn main() -> i32` (1.13; before, it came from `aurora_userland`).
pub use aurora_userland::entry;

/// From now on the app reaches the home folder and `more`, to change what is there only with `write`, and its own folders;
/// the rest of `~/Library` and of the computer is closed to it, and so are other programs, drivers and, without `net`, the
/// network (1.13). It can't be undone: for the start of an app that reads what strangers made and needs more than the
/// `sandbox=app` of a package gives it. What the package may do still counts.
pub fn keep_to(app: &str, more: &[&str], write: bool, net: bool) -> Result<(), Errno> {
    let mode = sysabi::UNVEIL_READ | if write { sysabi::UNVEIL_WRITE } else { 0 };
    let own = sysabi::UNVEIL_READ | sysabi::UNVEIL_WRITE;
    let home = home();
    unveil(&home, mode)?;
    for p in more { unveil(p, mode)?; }
    unveil(&alloc::format!("{}/Library", home.trim_end_matches('/')), 0)?;
    unveil(&data_dir(app), own)?;
    unveil(&prefs_dir(app), own)?;
    unveil_lock()?;
    let calls = sysabi::ALLOW_CONSOLE | sysabi::ALLOW_MEMORY | sysabi::ALLOW_FILES | sysabi::ALLOW_IPC | if net { sysabi::ALLOW_NET } else { 0 };
    restrict(calls, false).map(|_| ())
}

/// The app's memory: a heap that grows on demand (mapped as it is used, as far as the system lets one program: a third of
/// what all programs may have together, 16 MiB at least; [`memory_limit`]), so the program image stays small. Put `aurora_sdk::app_heap!();` at the top level of the app.
#[macro_export]
macro_rules! app_heap {
    () => {
        #[global_allocator]
        static SDK_HEAP: $crate::GrowHeap = $crate::GrowHeap::new(512 << 10, usize::MAX);
    };
}

/// Bytes this app may map in all (1.18), its heap included: a third of what all programs may have together, which goes by the
/// computer's memory, and 16 MiB at least (always that before ABI 1.41). What is mapped counts, touched or not. It can become
/// less while the app runs, if an administrator changes what programs may have; what the app has stays then.
pub fn memory_limit() -> usize {
    let pages = if abi_minor() >= 41 { aurora_userland::mem_stat(sysabi::STAT_MAP_LIMIT) } else { sysabi::MMAP_MAX_PAGES };
    pages as usize * 4096
}

static FONT_REGULAR: &[u8] = include_bytes!("../../../assets/fonts/Inter-Regular-sub.ttf");
static FONT_SEMIBOLD: &[u8] = include_bytes!("../../../assets/fonts/Inter-SemiBold-sub.ttf");

/// An SDK app. Only `title`, `size` and `build` are required.
pub trait App {
    /// If the app has it in the person's language ([`App::words`]), that is what the window is called.
    fn title(&self) -> &str;
    /// The app's texts in other languages, for `Ui::tr`, `Ui::tf` and `Ui::menu` (1.20). The language is the one the person has
    /// when the app starts (ABI 1.43); in a running app it stays.
    fn words(&self) -> Words { Words::NONE }
    /// The content's size in pixels (at most 1024 each way).
    fn size(&self) -> (u32, u32);
    /// The least and the most the person may make the window's content, (width, height) each, at most 1024 (1.4,
    /// ABI 1.31). None: its size is fixed.
    fn size_limits(&self) -> Option<((u32, u32), (u32, u32))> { None }
    /// The content has another size now: put the controls where they go (`Ui::set_rect`), or lay them out again with
    /// `Ui::clear` and `build`. Everything is drawn again after it (1.4). It is called too, with the size there was, when another
    /// number of pixels suits the screen (`Ui::scale`, 1.23): pictures made for the screen are made anew then.
    fn resized(&mut self, _ui: &mut Ui, _w: u32, _h: u32) {}
    /// Adds the controls (called once the window exists, and again after a file dialog closes only if the
    /// app calls `cx.rebuild()`).
    fn build(&mut self, ui: &mut Ui);
    /// What the person did with a control. Clipboard keys in text fields are already handled.
    fn action(&mut self, _cx: &mut Cx, _a: Action) {}
    /// Every event, before the controls see it (focus changes included).
    fn event(&mut self, _cx: &mut Cx, _e: &Event) {}
    /// The lifecycle moved (see [`appkit::lifecycle`]): `Running`, `Background`, `Closing`.
    fn lifecycle(&mut self, _cx: &mut Cx, _s: State) {}
    /// The file dialog opened with [`Cx::open_dialog`] closed: the path chosen, or None.
    fn file_chosen(&mut self, _cx: &mut Cx, _tag: u32, _path: Option<String>) {}
    /// Something was done about a notification that has buttons ([`Cx::notify_with`]): `button` (from 0) was pressed, or for
    /// None the notification itself, which brought the window to the front. The notification is gone (1.16).
    fn notice(&mut self, _cx: &mut Cx, _number: u32, _button: Option<usize>) {}
    /// Called about ten times a second while the app runs.
    fn tick(&mut self, _cx: &mut Cx, _now_ms: u64) {}
    /// Work that takes longer, a piece at a time (1.10): called while nothing else is to be done, and at once again as long
    /// as it says that there is more. Keys and clicks count between the pieces, so one should take less than 50 ms.
    fn work(&mut self, _cx: &mut Cx) -> bool { false }
    /// The handle of a channel that brings something for `work` (1.17): it is called as soon as there is something to read, not
    /// only when nothing else happens for a while.
    fn waits(&self) -> Option<u32> { None }
}

/// A notification with buttons (1.16, ABI 1.39), for [`Cx::notify_with`].
#[derive(Clone, Copy, Debug, Default)]
pub struct Notice<'a> {
    /// The app's own number for it, at least 1: another one with the same number takes its place, and [`Cx::take_back`] and
    /// [`App::notice`] name it by it.
    pub number: u32,
    pub title: &'a str,
    pub body: &'a str,
    /// Up to two, of at most 16 characters each. What is mostly wanted comes first.
    pub buttons: &'a [&'a str],
    /// Without the system's sound, for an app that makes one of its own.
    pub quiet: bool,
}

/// The app's view of its window and the system.
pub struct Cx<'a> {
    pub ui: &'a mut Ui,
    pub features: Features,
    surface: u32,
    theme: Theme,
    quit: bool,
    rebuild: bool,
    dialog: Option<(u32, Mode, String)>,
    once: &'a mut Option<Once>,
}

impl Cx<'_> {
    /// The window's surface id (for the lower-level calls in `aurora_userland`).
    pub fn surface(&self) -> u32 { self.surface }
    /// Ends the app after this callback (its window closes).
    pub fn quit(&mut self) { self.quit = true; }
    /// Lays the controls out again (`App::build` on an empty `Ui`).
    pub fn rebuild(&mut self) { self.rebuild = true; }
    pub fn theme(&self) -> Theme { self.theme }
    /// Another title for the window, such as the name of what is open in it (1.4, ABI 1.31).
    pub fn set_title(&mut self, title: &str) -> Result<(), Errno> {
        if !self.features.sizes { return Err(Errno::NoSys); }
        surface_retitle(self.surface, title)
    }
    /// The file that shows in the window, named from the root, or nothing (1.19, ABI 1.42). If the person has their windows opened
    /// again when they sign in, an installed app is started with this path. The app must be able to read the file.
    pub fn set_document(&mut self, path: &str) -> Result<(), Errno> {
        if !self.features.document { return Err(Errno::NoSys); }
        service(sysabi::SURF_DOCUMENT, self.surface, path.as_bytes()).map(|_| ())
    }
    /// A notification: `title` and `body`, shown with the window's title. At most one a second.
    pub fn notify(&mut self, title: &str, body: &str) -> Result<(), Errno> {
        if !self.features.services { return Err(Errno::NoSys); }
        let mut t = String::from(title);
        if !body.is_empty() { t.push('\n'); t.push_str(body); }
        service(sysabi::SURF_NOTIFY, self.surface, t.as_bytes()).map(|_| ())
    }
    /// A notification that something can be done about: [`App::notice`] hears of it. A system before ABI 1.39 shows it without
    /// the buttons (1.16). At most one a second.
    pub fn notify_with(&mut self, n: &Notice) -> Result<(), Errno> {
        if !self.features.notices { return self.notify(n.title, n.body); }
        let one = |t: &str| t.replace('\n', " ");
        let mut t = Vec::with_capacity(160);
        t.extend_from_slice(&n.number.to_le_bytes());
        t.push(if n.quiet { sysabi::SURF_NOTE_QUIET } else { 0 });
        t.extend_from_slice(alloc::format!("{}\n{}", one(n.title), one(n.body)).as_bytes());
        for b in n.buttons { t.push(b'\n'); t.extend_from_slice(one(b).as_bytes()); }
        service(sysabi::SURF_NOTIFY_ACT, self.surface, &t).map(|_| ())
    }
    /// Takes the notification with this number back, if it is still there (1.16).
    pub fn take_back(&mut self, number: u32) -> Result<(), Errno> {
        if !self.features.notices { return Err(Errno::NoSys); }
        let mut t = Vec::from(number.to_le_bytes());
        t.push(0);
        service(sysabi::SURF_NOTIFY_ACT, self.surface, &t).map(|_| ())
    }
    /// Puts text on the clipboard (only while the window has the keyboard focus).
    pub fn copy(&mut self, text: &str) -> Result<(), Errno> {
        if !self.features.services { return Err(Errno::NoSys); }
        service(sysabi::SURF_CLIP_SET, self.surface, text.as_bytes()).map(|_| ())
    }
    /// The clipboard's text (only while the window has the keyboard focus).
    pub fn paste(&mut self) -> Result<String, Errno> {
        if !self.features.services { return Err(Errno::NoSys); }
        service(sysabi::SURF_CLIP_GET, self.surface, &[])
    }
    /// Plays a sound or video file in the system player (the app must be able to read it).
    pub fn play(&mut self, path: &str) -> Result<(), Errno> {
        if !self.features.services { return Err(Errno::NoSys); }
        service(sysabi::SURF_PLAY, self.surface, path.as_bytes()).map(|_| ())
    }
    /// Plays a sound of the app's own once (1.15, ABI 1.38): 48 kHz, 16-bit, left and right in turn, such as
    /// [`sound::bells`] makes. What it played before in this way ends; an empty one does only that. It ends with the app.
    pub fn sound(&mut self, frames: Vec<i16>) -> Result<(), Errno> {
        *self.once = None;
        if !frames.is_empty() {
            let mut out = sound::Stream::new()?;
            out.play(true);
            *self.once = Some(Once { out, frames, given: 0 });
            Once::go_on(self.once);
        }
        Ok(())
    }
    /// Opens the system's print sheet for a file, named from the root (1.12, ABI 1.36). The person chooses the printer there, or
    /// closes it. The app must be able to read the file, and its window must have the keyboard focus.
    pub fn print(&mut self, path: &str) -> Result<(), Errno> {
        if !self.features.print { return Err(Errno::NoSys); }
        service(sysabi::SURF_PRINT, self.surface, path.as_bytes()).map(|_| ())
    }
    /// The path of a file dropped on the window (`Event::Drop`), once per token. The app may then read that
    /// file once (`fs::read`), within a minute, even outside what its permissions reach (ABI 1.23).
    pub fn take_drop(&mut self, token: u32) -> Result<String, Errno> {
        if !self.features.drop { return Err(Errno::NoSys); }
        service(sysabi::SURF_DROP, self.surface, alloc::format!("{}", token).as_bytes())
    }
    /// Gives the system text that the person drags out of the window: while the button is held that was pressed in its
    /// content, and only then. The rest of the press is the system's. The answer is the number an `Event::DropText` has if
    /// the text comes back to this window. What is selected in the controls is dragged without this (1.9, ABI 1.34).
    pub fn drag(&mut self, text: &str) -> Result<u32, Errno> {
        if !self.features.text_drag { return Err(Errno::NoSys); }
        service(sysabi::SURF_DRAG, self.surface, text.as_bytes())?.parse().map_err(|_| Errno::Inval)
    }
    /// The text dropped on the window (`Event::DropText`), once per token; the controls do not get it then (1.9, ABI 1.34).
    pub fn take_text(&mut self, token: u32) -> Result<String, Errno> {
        if !self.features.text_drag { return Err(Errno::NoSys); }
        service(sysabi::SURF_TAKE_TEXT, self.surface, alloc::format!("{}", token).as_bytes())
    }
    /// Asks the system for the current appearance and applies it to the controls.
    pub fn refresh_theme(&mut self) -> Theme {
        if let Some((t, _)) = appearance(self.surface, self.features) { self.theme = t; self.ui.set_theme(t); }
        self.theme
    }
    /// Shows the file dialog in this window, starting in `dir`; the answer comes to `App::file_chosen` with
    /// `tag`.
    pub fn open_dialog(&mut self, tag: u32, mode: Mode, dir: &str) { self.dialog = Some((tag, mode, String::from(dir))); }
}

/// The system's answer to an application service: the text after `ok `.
fn service(op: u8, id: u32, text: &[u8]) -> Result<String, Errno> {
    let mut req = Vec::with_capacity(6 + text.len());
    req.push(sysabi::CALL_SURFACE); req.push(op);
    req.extend_from_slice(&id.to_le_bytes());
    req.extend_from_slice(text);
    let mut out = alloc::vec![0u8; 256 + sysabi::SURF_CLIP_MAX];
    let got = call_result(&req, &mut out)?.min(out.len());
    let body = &out[..got];
    let z = body.iter().position(|&b| b == 0).ok_or(Errno::Inval)?;
    let line = &body[z + 1..];
    let line = line.strip_prefix(&[3u8][..]).unwrap_or(line);
    let line = line.strip_suffix(b"\n").unwrap_or(line);
    if line == b"ok" { return Ok(String::new()); }
    if let Some(rest) = line.strip_prefix(b"ok ") { return Ok(String::from_utf8_lossy(rest).into_owned()); }
    let num = line.iter().take_while(|b| b.is_ascii_digit()).fold(0u64, |v, b| v * 10 + (b - b'0') as u64);
    Err(Errno::from_ret(num.wrapping_neg()).unwrap_or(Errno::Inval))
}

/// How the person has their desktop: the look, and the language where the system tells it.
fn appearance(id: u32, f: Features) -> Option<(Theme, Option<Locale>)> {
    if !f.services { return None; }
    let s = service(sysabi::SURF_APPEARANCE, id, &[]).ok()?;
    Some((Theme::parse(&s)?, s.trim().trim_start_matches("ok").split_whitespace().nth(4).and_then(gfx::intl::find)))
}

/// The ABI this system offers (minor version).
pub fn abi_minor() -> u32 { syscall(sysabi::SYS_CONSOLE_ABI, 0, 0) as u32 }

/// What the program may do at all (its system-call filter). An app's own permissions (`files.read`,
/// `network`, ...) are checked call by call: a refusal is `Errno::Acces` (see [`denied`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Permissions { pub files: bool, pub network: bool, pub processes: bool, pub messages: bool }
pub fn permissions() -> Permissions {
    let (m, _) = allowed();
    Permissions { files: m & sysabi::ALLOW_FILES != 0, network: m & sysabi::ALLOW_NET != 0, processes: m & sysabi::ALLOW_PROC != 0, messages: m & sysabi::ALLOW_IPC != 0 }
}
/// Whether an error means "not allowed" (by the app's permissions, its path limits or the system).
pub fn denied(e: Errno) -> bool { matches!(e, Errno::Acces | Errno::Perm) }

/// Computing and drawing with shaders of the app's own (1.24, 1.25).
pub mod gpu;
/// PDF documents (1.17): opened by the app, read and drawn by the system in a process of its own.
pub mod pdf;
/// Files, through the file service: the app's permissions and path limits apply.
pub mod fs {
    use super::*;
    use appkit::dialog::{parse_listing, Entry};
    pub use appkit::watch::{Change, What};

    fn file_call(id: u8, args: &[&[u8]], reply: &mut [u8]) -> Result<(String, usize, usize), Errno> {
        let mut req = alloc::vec![id];
        for (i, a) in args.iter().enumerate() { if i > 0 { req.push(0); } req.extend_from_slice(a); }
        let n = call_result(&req, reply)?.min(reply.len());
        let body = &reply[..n];
        let z = body.iter().position(|&b| b == 0).ok_or(Errno::Inval)?;
        let mut s = z + 1;
        if body.get(s) == Some(&3) { s += 1; }
        let nl = body[s..].iter().position(|&b| b == b'\n').map_or(n, |e| s + e);
        let line = &body[s..nl];
        if let Some(ok) = line.strip_prefix(b"ok") { return Ok((String::from_utf8_lossy(ok).trim().into(), (nl + 1).min(n), n)); }
        let num = line.iter().take_while(|b| b.is_ascii_digit()).fold(0u64, |v, b| v * 10 + (b - b'0') as u64);
        Err(Errno::from_ret(num.wrapping_neg()).unwrap_or(Errno::Inval))
    }

    /// A file open for reading (1.5). It stays what it was when it was opened, whatever is done to it meanwhile. Of a long
    /// one only what is asked for is read, so it may be longer than would fit in memory. Dropping it closes it.
    pub struct File { id: String, size: u64, reply: Vec<u8> }
    impl File {
        pub fn open(path: &str) -> Result<File, Errno> {
            let mut reply = alloc::vec![0u8; 512 + sysabi::FILE_CHUNK_MAX];
            let (line, _, _) = file_call(sysabi::CALL_OPEN, &[b"", path.as_bytes(), b"r"], &mut reply)?;
            let mut w = line.split(' ');
            let id = String::from(w.next().unwrap_or(""));
            let size = w.next().and_then(|s| s.parse().ok()).ok_or(Errno::Inval)?;
            Ok(File { id, size, reply })
        }
        pub fn size(&self) -> u64 { self.size }
        /// Fills `buf` with the bytes from `off` on, and says how many there were: fewer than asked for only at the end of
        /// the file. `Errno::Pipe`: it can no longer be read (its volume was taken out, or its owner signed out).
        pub fn read_at(&mut self, off: u64, buf: &mut [u8]) -> Result<usize, Errno> {
            let want = self.size.saturating_sub(off).min(buf.len() as u64) as usize;
            let mut done = 0;
            while done < want {
                let (o, l) = (alloc::format!("{}", off + done as u64), alloc::format!("{}", (want - done).min(sysabi::FILE_CHUNK_MAX)));
                let (_, at, end) = file_call(sysabi::CALL_FREAD, &[b"", self.id.as_bytes(), o.as_bytes(), l.as_bytes()], &mut self.reply)?;
                if at >= end || end - at > want - done { return Err(Errno::Pipe); }
                buf[done..done + end - at].copy_from_slice(&self.reply[at..end]);
                done += end - at;
            }
            Ok(done)
        }
    }
    impl Drop for File {
        fn drop(&mut self) { let _ = file_call(sysabi::CALL_CLOSE, &[b"", self.id.as_bytes()], &mut self.reply); }
    }

    /// A whole file (at most `max` bytes).
    pub fn read(path: &str, max: usize) -> Result<Vec<u8>, Errno> {
        let mut f = File::open(path)?;
        if f.size() > max as u64 { return Err(Errno::TooBig); }
        let mut data = alloc::vec![0u8; f.size() as usize];
        f.read_at(0, &mut data)?;
        Ok(data)
    }

    /// A file being written in parts (1.7), so it may be longer than would fit in memory. Nobody sees any of it before
    /// [`Writer::finish`]; dropped without that, or after an error, it leaves everything as it was.
    pub struct Writer { id: String, sent: u64, reply: Vec<u8>, open: bool }
    impl Writer {
        /// Makes the file at `path`, or replaces it.
        pub fn create(path: &str) -> Result<Writer, Errno> { Self::start(path, b"w") }
        /// Adds to the end of the file at `path` (at most 32 MiB at one time). What others add meanwhile stays too.
        pub fn append(path: &str) -> Result<Writer, Errno> { Self::start(path, b"a") }
        fn start(path: &str, mode: &[u8]) -> Result<Writer, Errno> {
            let mut reply = alloc::vec![0u8; 512];
            let (line, _, _) = file_call(sysabi::CALL_OPEN, &[b"", path.as_bytes(), mode], &mut reply)?;
            Ok(Writer { id: String::from(line.split(' ').next().unwrap_or("")), sent: 0, reply, open: true })
        }
        /// How much was written so far.
        pub fn written(&self) -> u64 { self.sent }
        /// The next bytes. After an error it is over: `Errno::NoSpc` when the disk is full, `Errno::Pipe` when the volume was
        /// taken out or its owner signed out.
        pub fn write(&mut self, data: &[u8]) -> Result<(), Errno> {
            if !self.open { return Err(Errno::BadF); }
            for part in data.chunks(sysabi::NET_CHUNK_MAX) {
                let all = self.sent + part.len() as u64;
                // The answer is how long it is now: every byte must have arrived.
                let r = match file_call(sysabi::CALL_FWRITE, &[b"", self.id.as_bytes(), part], &mut self.reply) {
                    Ok((total, _, _)) if total.trim().parse() == Ok(all) => Ok(()),
                    Ok(_) => Err(Errno::Pipe),
                    Err(e) => Err(e),
                };
                if r.is_err() { self.give_up(); return r; }
                self.sent = all;
            }
            Ok(())
        }
        /// It is complete: from now on it is the file.
        pub fn finish(mut self) -> Result<(), Errno> {
            if !self.open { return Err(Errno::BadF); }
            self.open = false;
            file_call(sysabi::CALL_CLOSE, &[b"", self.id.as_bytes()], &mut self.reply).map(|_| ())
        }
        fn give_up(&mut self) {
            if core::mem::take(&mut self.open) { let _ = file_call(sysabi::CALL_CLOSE, &[b"", self.id.as_bytes(), b"drop"], &mut self.reply); }
        }
    }
    impl Drop for Writer {
        fn drop(&mut self) { self.give_up(); }
    }

    /// Replaces (or makes) a file; readers never see half of it.
    pub fn write(path: &str, data: &[u8]) -> Result<(), Errno> {
        let mut w = Writer::create(path)?;
        w.write(data)?;
        w.finish()
    }

    /// Whether there is something at `path` (1.4). What may not be seen is not there.
    pub fn exists(path: &str) -> bool {
        let mut reply = alloc::vec![0u8; 1024];
        file_call(sysabi::CALL_STAT, &[b"", path.as_bytes()], &mut reply).is_ok()
    }

    /// Deletes a file or an empty folder (1.4).
    pub fn remove(path: &str) -> Result<(), Errno> {
        let mut req = alloc::vec![DROP, 0];
        req.extend_from_slice(path.as_bytes());
        let mut reply = [0u8; 512];
        let n = call_result(&req, &mut reply)?.min(reply.len());
        // The shell's call: it says nothing when it is done, and why when it is not.
        let at = reply[..n].iter().position(|&b| b == 0).map_or(n, |z| z + 1);
        if reply[at..n].iter().all(|b| b.is_ascii_whitespace()) { Ok(()) } else if exists(path) { Err(Errno::Acces) } else { Err(Errno::NoEnt) }
    }
    /// The shell's `drop` and `nest` (docs/SYSCALLS.md).
    const DROP: u8 = 0x18;
    const NEST: u8 = 0x15;

    /// Makes a folder, in one that is there (1.13). `Errno::Exist`: there is something of that name.
    pub fn make_folder(path: &str) -> Result<(), Errno> {
        if exists(path) { return Err(Errno::Exist); }
        let mut req = alloc::vec![NEST, 0];
        req.extend_from_slice(path.as_bytes());
        call_result(&req, &mut [0u8; 512])?;
        if exists(path) { Ok(()) } else { Err(Errno::Acces) }
    }

    /// Watches a file, or a folder and what is in it, for changes made by anybody (1.14). It tells of them when asked, for example
    /// ten times a second in `App::tick`; nothing waits. Several changes in a row to one file are common: a program that wants to
    /// read it should wait a moment for the last. What the app may not read it hears nothing of. (Files on other disks: since ABI 1.37.)
    pub struct Watch { here: u32, there: u32, notices: appkit::watch::Notices, notice: Vec<u8>, asked: bool }
    impl Watch {
        /// It must be there. `Errno::Again`: the app has 16 watches already, or the system no room for one more.
        pub fn new(path: &str) -> Result<Watch, Errno> {
            let (here, there) = chan_create()?;
            let w = Watch { here, there, notices: Default::default(), notice: alloc::vec![0; 4096], asked: false };
            fs_watch(path, there, false)?;
            Ok(w)
        }
        /// The next change, or None if there was no other so far.
        pub fn next(&mut self) -> Option<Change> {
            loop {
                if let Some(c) = self.notices.rest(false) { return Some(c); }
                match chan_read(self.here, &mut self.notice, &mut []) {
                    Ok((n, _)) => { self.asked = false; if let Some(c) = self.notices.take(&self.notice[..n]) { return Some(c); } }
                    // The other half of a move may be on its way: it is taken for missing the next time.
                    Err(_) => return self.notices.rest(core::mem::replace(&mut self.asked, true)),
                }
            }
        }
    }
    impl Drop for Watch {
        fn drop(&mut self) { let _ = (fs_unwatch(self.there), handle_close(self.there), handle_close(self.here)); }
    }

    /// A folder's entries.
    pub fn list(path: &str) -> Result<Vec<Entry>, Errno> {
        let mut reply = alloc::vec![0u8; 512 + sysabi::FILE_CHUNK_MAX];
        let (_, at, end) = file_call(sysabi::CALL_LIST, &[b"", path.as_bytes()], &mut reply)?;
        Ok(parse_listing(&String::from_utf8_lossy(&reply[at..end])))
    }
}

/// The network, as in the rest of `aurora_userland` (an app needs the `network` permission).
pub mod net { pub use aurora_userland::{net_accept, net_close, net_listen, net_open, net_recv, net_recv_from, net_send, net_send_placed, net_wait, NetConn, NetPeer, NetReady, NetState, NET_SEND_ROOM}; }

/// The clock (1.6), which needs no permission.
pub mod time {
    pub use appkit::time::{days_in_month, DateTime};
    /// Milliseconds since the computer was started, to measure how long something takes (1.24). Nobody can set this clock.
    pub fn uptime_ms() -> u64 { aurora_userland::uptime_ms() }
    /// The time zones of the world: `zones::find("Asia/Tokyo")`, `zones::names()`, and how far one is ahead of UTC at a moment (1.13).
    pub use gfx::intl::zones;
    /// Seconds since 1970, UTC. None on a machine without a clock.
    pub fn unix() -> Option<i64> { let t = aurora_userland::unix_time(); (t > 1_000_000_000 && !aurora_userland::sysabi::is_error(t)).then_some(t as i64) }
    /// Minutes the machine's clock is ahead of UTC (its time zone); 0 while that is not known, as before ABI 1.32.
    pub fn zone() -> i64 { aurora_userland::zone_minutes().unwrap_or(0) }
    /// The date and the time as the bar shows them.
    pub fn now() -> Option<DateTime> { unix().map(|t| DateTime::new(t, zone())) }
}

/// Sound of the app's own (1.15, ABI 1.38), which needs no permission. For a short one there is `Cx::sound`.
///
/// It is 48 kHz, 16-bit, left and right in turn. How loud it is, the person says for all programs together; and it is quieter
/// while the screen reader speaks. What an app plays while somebody else is at the screen stands still until its person is back.
pub mod sound {
    use super::*;
    pub use appkit::sound::{bells, Note, RATE};

    /// A stream of sound that the app fills as it is played. An app can have two at a time (`Cx::sound` is one).
    pub struct Stream(aurora_userland::sound::Stream);
    impl Stream {
        /// `Errno::Again`: the app has two already, or all the system can play at once are taken.
        pub fn new() -> Result<Stream, Errno> {
            if !Features::for_abi(abi_minor()).sound { return Err(Errno::NoSys); }
            aurora_userland::sound::Stream::open(aurora_userland::soundipc::PLAIN).map(Stream)
        }
        /// Starts it, or stops it where it is.
        pub fn play(&mut self, on: bool) { self.0.play(on); }
        pub fn playing(&self) -> bool { self.0.playing() }
        /// Gives it frames to play after those it has. Returns how many it took: it holds up to 2.7 seconds.
        pub fn write(&mut self, frames: &[i16]) -> usize { self.0.write(frames) }
        /// How many frames it would take now.
        pub fn room(&self) -> usize { self.0.room() as usize }
        /// How many of the frames were heard so far. This is the time to go by for whatever is shown with the sound: it is right
        /// to 20 ms. On a computer without a sound card it stays 0.
        pub fn heard(&self) -> u64 { self.0.clock().0 }
        /// How many frames it was given, or, after [`Stream::forget`], the place where it goes on.
        pub fn written(&self) -> u64 { self.0.written() }
        /// Drops what was not heard yet.
        pub fn forget(&mut self) { self.0.drop_rest(); }
        /// Whether there is a sound card. None: not known yet, a moment after the stream was made.
        pub fn heard_here(&self) -> Option<bool> { self.0.here() }
    }
}
/// A sound that is played once: what there is no room for in the stream follows, and then the stream ends.
struct Once { out: sound::Stream, frames: Vec<i16>, given: usize }
impl Once {
    fn go_on(this: &mut Option<Once>) {
        let Some(o) = this else { return };
        o.given += o.out.write(&o.frames[o.given * 2..]);
        let over = o.given * 2 >= o.frames.len() / 2 * 2 && o.out.heard() >= o.out.written();
        if over || o.out.heard_here() == Some(false) { *this = None; }
    }
}

/// The app's own log (`~/Library/Logs/<app>.log`; `applog show <app>` in the Terminal reads it back).
/// [`log::Line`] writes to the system's log instead, for whoever builds the app (1.13).
pub mod log { pub use aurora_userland::{applog as line, Line, APPLOG_LINE_MAX}; }

/// The home folder of the person running the app.
pub fn home() -> String {
    let mut out = [0u8; 512];
    // Every call's answer starts with the current folder, the account name and its home; the empty probe
    // (0xFF) needs no permission.
    let n = call(&[0xFF], &mut out).min(out.len());
    let head = &out[..out[..n].iter().position(|&b| b == 0).unwrap_or(n)];
    String::from_utf8_lossy(head).lines().nth(2).map_or_else(|| String::from("/"), String::from)
}

/// The words the app was started with: `run <app> <words>` in the Terminal, or the file it is to open (1.4).
pub fn args() -> Vec<String> {
    let mut buf = alloc::vec![0u8; 4096];
    let words = arg_block(args_into(&mut buf)).0.map(String::from).collect();
    words
}
/// The folder the app was started from (1.4).
pub fn started_in() -> String {
    let mut buf = alloc::vec![0u8; 4096];
    let dir = arg_block(args_into(&mut buf)).1.filter_map(|e| e.strip_prefix("PWD=")).next().map(String::from);
    dir.unwrap_or_else(home)
}

/// The app's own data folder (`~/Library/Application Support/<app>`, made on first use). It is always open
/// to the app, whatever permissions it holds; everything else needs `files.read` or `files.write` in its
/// manifest. `app` is the app's name (its manifest's `name`, or the program's name).
pub fn data_dir(app: &str) -> String { alloc::format!("{}/Library/Application Support/{}", home().trim_end_matches('/'), app) }
/// The app's own settings folder (`~/Library/Preferences/<app>`), open to it in the same way.
pub fn prefs_dir(app: &str) -> String { alloc::format!("{}/Library/Preferences/{}", home().trim_end_matches('/'), app) }

/// `least`: it has fewer pixels than suit the screen, as there was no memory for more.
struct Win { id: u32, generation: u32, cv: Canvas, least: bool }

impl Win {
    /// The picture of a window of `w` x `h` points whose buffer is of this generation and has `was` percent; with as many pixels as
    /// suit the screen, unless they take more than a quarter of the memory the app can have. `anew`: that may be another number now.
    fn new(id: u32, (w, h): (u32, u32), generation: u32, was: Scale, anew: bool, f: Features, bg: u32) -> Win {
        let mut win = Win { id, generation, cv: Canvas::new(0, 0, 0), least: false };
        let mut scale = was;
        let set = |win: &mut Win, scale: &mut Scale, percent: u32| {
            let Ok(s) = surface_scale(id, percent) else { return false };
            // (One that is not known here can't be drawn; there is none.)
            let Some(is) = Scale::from_percent(s.percent) else { return false };
            (win.generation, *scale) = (s.generation, is);
            true
        };
        if f.fine && anew { set(&mut win, &mut scale, 0); }
        let bytes = |s: Scale| s.px(w as usize) * s.px(h as usize) * 4;
        while scale > Scale::ONE && bytes(scale) > memory_limit() / 4 {
            let Some(less) = Scale::PERCENT.into_iter().rev().find(|p| *p < scale.percent()) else { break };
            win.least = true;
            if !set(&mut win, &mut scale, less) { break; }
        }
        win.cv = Canvas::of_points(w as usize, h as usize, scale, bg);
        win
    }
}

/// What the screen reader was told last, and whether something was drawn since `at` (ms since boot).
struct Told { text: String, at: u64, stale: bool }
/// Least time between two descriptions of a window. A label that changes with every frame needs no more.
const TELL_GAP_MS: u64 = 50;

impl Told {
    fn tell(&mut self, id: u32, ui: &Ui, now: u64) {
        if !self.stale || now < self.at + TELL_GAP_MS { return; }
        (self.stale, self.at) = (false, now);
        let text = ui.access_text();
        if text == self.text { return; }
        // Refused or not, the same again would get the same answer.
        let _ = service(sysabi::SURF_ACCESS, id, text.as_bytes());
        self.text = text;
    }
}

fn submit(win: &mut Win, rects: &[(u16, u16, u16, u16)], f: Features) -> bool {
    if rects.is_empty() { return true; }
    let rects = if rects.len() > sysabi::SURF_RECTS_MAX { &[][..] } else { rects };
    if f.surface_contract {
        match surface_submit(win.id, win.generation, &win.cv.px, win.cv.pw as u32, rects) {
            Ok(_) => true,
            Err(Errno::Again) => {
                // The window was given another size elsewhere: draw it all at the size it has now.
                if let Ok(d) = surface_describe(win.id) { win.generation = d.generation; }
                false
            }
            Err(_) => false,
        }
    } else { surface_commit(win.id, &win.cv.px, rects).is_ok() }
}

/// Runs an app until it quits or its window is closed. Returns the program's exit status.
pub fn run<A: App>(app: &mut A) -> i32 {
    let features = Features::for_abi(abi_minor());
    if !features.runnable() { say("sdk: this system has no app windows\n"); return 1; }
    let (mut w, mut h) = app.size();
    let id = match surface_create(w, h, app.title()) {
        Ok(id) => id,
        Err(e) => { Line::new().s("sdk: no window: ").s(e.text()).say(); return 1; }
    };
    let mut life = Lifecycle::new();
    let (theme, language) = appearance(id, features).unwrap_or_default();
    let mut fonts = Fonts::new(FONT_REGULAR, FONT_SEMIBOLD, FONT_REGULAR);
    for f in [Face::Regular, Face::Mono] { fonts.add_more(f, include_bytes!("../../../assets/fonts/Inter-Regular-more.ttf")); }
    fonts.add_more(Face::Semibold, include_bytes!("../../../assets/fonts/Inter-SemiBold-more.ttf"));
    fonts.add_fallback(gfx::text::Script::Arabic, include_bytes!("../../../assets/fonts/NotoSansArabic-sub.ttf"));
    fonts.add_fallback(gfx::text::Script::Hebrew, include_bytes!("../../../assets/fonts/NotoSansHebrew-sub.ttf"));
    let mut win = Win::new(id, (w, h), 1, Scale::ONE, true, features, theme.palette().bg);
    let mut ui = Ui::new(w, h, theme);
    ui.set_scale(win.cv.scale().percent());
    ui.drag_texts(features.text_drag);
    ui.menus_on_bar(features.menus);
    if let Some(l) = language {
        ui.set_language(&l, app.words());
        let own = ui.tr(app.title());
        if own != app.title() && features.sizes { let _ = surface_retitle(id, own); }
    }
    app.build(&mut ui);
    if let Some((least, most)) = app.size_limits().filter(|_| features.sizes) {
        if let Err(e) = surface_limits(id, least, most) { Line::new().s("sdk: size limits: ").s(e.text()).say(); }
    }
    let mut decoder = Decoder::new();
    // The app's own controls while a file dialog has the window.
    let mut parked: Option<(Ui, FileDialog, u32)> = None;
    let mut once = None::<Once>;
    let mut cx_state = (theme, false, false, None::<(u32, Mode, String)>);
    // While a file dialog has the window, the app still has its own controls.
    macro_rules! cx { () => { Cx { ui: if let Some(p) = parked.as_mut() { &mut p.0 } else { &mut ui }, features, surface: id, theme: cx_state.0, quit: false, rebuild: false, dialog: None, once: &mut once } } }
    macro_rules! after { ($cx:expr) => {{ let mut c = $cx; cx_state = (c.theme, c.quit, c.rebuild, c.dialog.take()); }} }
    life.apply(Change::Shown);
    { let mut c = cx!(); app.lifecycle(&mut c, State::Running); after!(c); }
    let mut msg = [0u8; 64];
    let mut last_tick = 0u64;
    // The number of the text that was dragged out of this window last.
    let mut dragged = None;
    let mut told = Told { text: String::new(), at: 0, stale: false };
    // The menus the bar has of this window, and the number the system gave them.
    let mut bar = (String::new(), 0u32);
    loop {
        // What the app asked for in its last callback.
        if cx_state.2 && parked.is_none() { ui.clear(); app.build(&mut ui); cx_state.2 = false; }
        if let Some((tag, mode, dir)) = cx_state.3.take() {
            if parked.is_none() {
                let mut dui = Ui::new(w, h, ui.theme);
                dui.set_scale(ui.scale());
                dui.drag_texts(features.text_drag);
                dui.set_language(ui.language(), app.words());
                let mut dlg = FileDialog::new(mode, &dir);
                dlg.build(&mut dui, w, h);
                dlg.show(&dir, fs::list(&dir).map_err(|e| String::from(e.text())), &mut dui);
                parked = Some((core::mem::replace(&mut ui, dui), dlg, tag));
            }
        }
        if cx_state.1 {
            let _ = surface_destroy(id);
            life.apply(Change::Close);
            let mut c = cx!(); app.lifecycle(&mut c, State::Closing); drop(c);
            life.apply(Change::End);
            return 0;
        }
        if features.menus {
            let text = parked.as_ref().map_or_else(|| ui.bar_text(false), |p| p.0.bar_text(true));
            if text != bar.0 {
                if let Some(n) = service(sysabi::SURF_MENUS, id, text.as_bytes()).ok().and_then(|n| n.parse().ok()) { bar.1 = n; }
                bar.0 = text;
            }
        }
        if ui.needs_draw() {
            let rects = ui.draw(&mut win.cv, &mut fonts, sysabi::SURF_RECTS_MAX);
            if !submit(&mut win, &rects, features) { ui.invalidate_all(); }
            told.stale = features.access;
        }
        let now = uptime_ms();
        told.tell(id, &ui, now);
        if now >= last_tick + 100 {
            last_tick = now;
            Once::go_on(&mut once);
            let mut c = cx!(); app.tick(&mut c, now); after!(c);
            continue;
        }
        let more = { let mut c = cx!(); let more = app.work(&mut c); after!(c); more };
        // What it made is shown, and what it asked for done, before it waits.
        let ms = if more || ui.needs_draw() || cx_state.1 || cx_state.2 || cx_state.3.is_some() { 0 } else { 100 };
        let more = app.waits().filter(|_| ms > 0);
        if let Some(h) = more { let _ = chan_wait(&[sysabi::WAIT_MAILBOX, h], ms); }
        let Ok((from, n)) = msg_recv_wait(&mut msg, if more.is_some() { 0 } else { ms }) else { continue };
        let Some((sid, kind, a, b)) = surface_event(&msg[4..4 + n]).filter(|_| from == 0) else { continue };
        if sid != id { continue; }
        for e in decoder.decode(kind, a, b) {
            match e {
                Event::Closed => {
                    life.apply(Change::Close);
                    let mut c = cx!(); app.lifecycle(&mut c, State::Closing); drop(c);
                    life.apply(Change::End);
                    return 0;
                }
                Event::Focus(on) => {
                    let mut c = cx!();
                    // The person may have changed the look while another window had the focus.
                    if on { c.refresh_theme(); }
                    if let Some(s) = life.apply(Change::Focus(on)) { app.lifecycle(&mut c, s); }
                    app.event(&mut c, &e);
                    after!(c);
                    continue;
                }
                Event::Size { w: nw, h: nh } => {
                    // Not taken: the desktop gives the window its size back.
                    let Ok(generation) = surface_resize(id, nw, nh) else { continue };
                    (w, h) = (nw, nh);
                    // Room for the new picture before it is asked for.
                    let (scale, anew) = (win.cv.scale(), win.least);
                    win.cv = Canvas::new(0, 0, 0);
                    win = Win::new(id, (w, h), generation, scale, anew, features, ui.theme.palette().bg);
                    let own = match parked.as_mut() { Some((own, dlg, _)) => { dlg.fit(&mut ui, w, h); own } None => &mut ui };
                    own.resize(w, h);
                    own.set_scale(win.cv.scale().percent());
                    app.resized(own, w, h);
                    if let Some(p) = parked.as_ref() { ui.set_scale(p.0.scale()); }
                    continue;
                }
                Event::Fine(_) => {
                    let (scale, generation) = (win.cv.scale(), win.generation);
                    win.cv = Canvas::new(0, 0, 0);
                    win = Win::new(id, (w, h), generation, scale, true, features, ui.theme.palette().bg);
                    ui.invalidate_all();
                    ui.set_scale(win.cv.scale().percent());
                    let own = match parked.as_mut() { Some(p) => &mut p.0, None => &mut ui };
                    own.set_scale(win.cv.scale().percent());
                    app.resized(own, w, h);
                    continue;
                }
                Event::Notice { number, button } => { let mut c = cx!(); app.notice(&mut c, number, button); after!(c); continue; }
                // Chosen in menus that have changed since, or behind a file dialog.
                Event::BarMenu { of, .. } if of != bar.1 || parked.is_some() => continue,
                _ => {}
            }
            ui.time(uptime_ms());
            ui.presses(decoder.presses());
            // Keys and clicks in a file dialog are the dialog's.
            if parked.is_none() || matches!(e, Event::Drop { .. } | Event::Presented { .. }) { let mut c = cx!(); app.event(&mut c, &e); after!(c); }
            let mut acts = VecDeque::from(ui.event(&e));
            if let Event::DropText { token, x, y } = e {
                // The app may have taken it.
                let got = { let mut c = cx!(); c.take_text(token) };
                if let Some(f) = got.ok().and_then(|t| ui.drop_text(x, y, &t, dragged == Some(token))) { acts.push_back(Action::Edited(f)); }
            }
            if parked.is_some() && acts.is_empty() && e == Event::Key(Key::Escape) { acts.push_back(Action::Pressed(CANCEL)); }
            // What the clipboard did not take is not cut.
            let mut uncut = false;
            while let Some(act) = acts.pop_front() {
                if matches!(act, Action::Edited(id) if core::mem::take(&mut uncut) && ui.undo(id)) { continue; }
                // The standard clipboard keys of text fields. A paste changes the text like any other key.
                match &act {
                    Action::Copy(t) => { let mut c = cx!(); uncut = c.copy(t).is_err(); }
                    Action::Drag(t) => { let mut c = cx!(); dragged = c.drag(t).ok(); }
                    Action::Paste(f) => { let got = { let mut c = cx!(); c.paste() }; if got.is_ok_and(|t| ui.insert(*f, &t)) { acts.push_front(Action::Edited(*f)); } }
                    _ => {}
                }
                if let Some((_, dlg, tag)) = parked.as_mut() {
                    let tag = *tag;
                    match dlg.act(&act, &ui) {
                        Step::Stay => {}
                        Step::List(dir) => { let l = fs::list(&dir).map_err(|e| String::from(e.text())); dlg.show(&dir, l, &mut ui); }
                        step => {
                            let (mut own, _, _) = parked.take().unwrap();
                            own.invalidate_all();
                            ui = own;
                            let path = if let Step::Chosen(p) = step { Some(p) } else { None };
                            let mut c = cx!(); app.file_chosen(&mut c, tag, path); after!(c);
                            break;
                        }
                    }
                } else {
                    let mut c = cx!(); app.action(&mut c, act); after!(c);
                }
            }
        }
    }
}
