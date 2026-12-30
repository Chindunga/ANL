//! The desktop driven from another process: the commands the kernel sends to `desktopd` and what each one
//! reports back (see `abi/deskipc.rs` for how they travel). [`apply`] runs one command on a [`Desktop`];
//! the kernel keeps a mirror of the few fields its event loop looks at (pointer, magnifier, lock state).
use crate::desktop::{App, Desktop, Event, Key, MediaDraw, MediaTick, Redraw};
use crate::gpulayer::{self, Layer};
use crate::provider::{Effect, MediaCtl, Provider};
use crate::text::Fonts;
use crate::wire::{Wire, R, W};
use alloc::string::String;
use alloc::vec::Vec;

pub enum Cmd {
    /// Makes the desktop: screen size in pixels and (if the screen says) in millimetres, the boot log for the Terminal, the clock text.
    Init { w: u32, h: u32, mm: Option<(u32, u32)>, boot_log: Vec<String>, clock: String },
    Event(Event),
    Tick(u64),
    Print(Vec<String>),
    ShellEffects(Vec<Effect>),
    SetClock(String),
    /// The Wi-Fi state for the bar: 0 not connected, 1 to 3 bars of signal while connected.
    NetState(u8),
    /// How loud the machine is, and its battery.
    Machine(crate::provider::Machine),
    /// Something in the folders Files last asked to be told of (`Provider::watch_files`) is not as it was.
    FilesChanged,
    /// The machine goes off or starts again: programs end from now on, and that is not the person's doing.
    Leaving,
    /// How large the primary output's picture is, in millimetres: another monitor, or its driver knows now.
    ScreenSize(Option<(u32, u32)>),
    Lock(String),
    Resume { now_ms: u64, fresh: bool },
    Close(App),
    EnsureOpen(App),
    /// Pointer and magnifier carried over from another session's desktop.
    /// The pointer and the magnifier from the desktop before this one; `chosen`: on the sign-in screen just now.
    Carry { cursor: (i32, i32), zoom: u32, chosen: (bool, bool) },
    IdleReset,
    Render,
    UpdateCursor,
    /// Room for a Player picture of this many pixels at `pic_addr`.
    PicRoom(u64),
    /// One playback step; a new picture (`frame` = width, height) is already at `pic_addr`.
    Media { frame: Option<(u32, u32)>, pos_ms: u64, dur_ms: u64, playing: bool, ended: bool, presented: u64, dropped: u64, levels: Option<Vec<f32>>, error: Option<String>, audio_failed: bool },
    /// A program's surface `id` (`CALL_SURFACE`): a window of `w` x `h` pixels. The outcome's `surface_addr`
    /// says where its pixels go (0: refused). `prog`: the app package it comes from, or nothing.
    SurfaceNew { id: u32, w: u32, h: u32, title: String, prog: String },
    /// The kernel copied new pixels of surface `id` into its buffer.
    SurfaceCommit(u32),
    /// Surface `id` is gone (destroyed, or its program ended).
    SurfaceGone(u32),
    /// Surface `id` is now `w` x `h` (a new generation); the outcome's `surface_addr` is its new buffer.
    SurfaceResize { id: u32, w: u32, h: u32 },
    /// Surface `id` is drawn with more pixels than points (a new generation): so many percent of them, 0 for what suits the
    /// screen. The outcome's `surface_addr` is its new buffer, and the `answer` the percentage it has.
    SurfaceScale { id: u32, percent: u32 },
    /// ABI 1.22 application services for surface `id` (the kernel checked it is the caller's); the outcome's
    /// `answer` is the reply (`ok ...`, or `err <errno> <why>`).
    SurfaceNotify { id: u32, text: String },
    /// With a number and buttons (ABI 1.39).
    SurfaceNotifyAct { id: u32, number: u32, quiet: bool, text: String },
    ClipSet { id: u32, text: String },
    ClipGet(u32),
    Appearance(u32),
    /// Opens a file the kernel checked the caller may read (in the Player for sound and video).
    OpenFile { id: u32, path: String },
    /// ABI 1.36: the print sheet for a file, asked for by the program of surface `id`.
    SurfacePrint { id: u32, path: String },
    /// The program of surface `id` (`prog`, its program name) stopped: `why` (a fault, out of memory, a panic).
    /// Comes before its `SurfaceGone`; the desktop offers to reopen it.
    AppCrashed { id: u32, prog: String, why: String },
    /// ABI 1.30: what is in the window of surface `id`, for the screen reader.
    SurfaceAccess { id: u32, text: String },
    /// ABI 1.35: the menus of surface `id` for the bar; the answer is `ok <number>`.
    SurfaceMenus { id: u32, text: String },
    /// ABI 1.31: the sizes the person may give the window of surface `id` (least w and h, most w and h; 0: it stays as
    /// it is), and a new title for it.
    SurfaceLimits { id: u32, min: (u32, u32), max: (u32, u32) },
    SurfaceTitle { id: u32, title: String },
    /// ABI 1.42: the file that shows in the window of surface `id` (the kernel checked that its program may read it), or none.
    SurfaceDocument { id: u32, path: String },
    /// ABI 1.23: the program of surface `id` takes the file dropped with `token`; the answer is `ok <path>`. With `text` it is
    /// the text dropped with it (ABI 1.34), `ok <text>`.
    DropTake { id: u32, token: u32, text: bool },
    /// ABI 1.34: text dragged out of surface `id`; the answer is `ok <number>`.
    TextDrag { id: u32, text: String },
    /// An extended display `w` x `h` right of the primary output (`side`: 0 right, 1 left, 2 above, 3 below; compositor::Side), or 0 x 0 when it went
    /// away (docs/GRAPHICS.md).
    Extend { w: u32, h: u32, side: u8 },
    /// Every extended output: (width, height, side, beside which: 0 the primary, k the k-th in the list, id,
    /// how far along the edge).
    Outputs(Vec<(u32, u32, u8, u8, u8, i32)>),
    /// What the media decoder found in the file the Player is opening (it reads it after the window is up).
    MediaInfo(crate::provider::MediaInfo),
    /// The display driver can (true) or no longer can compose a lifted window over the desktop (GPU layers).
    GpuLayers(bool),
    /// The picture for the wallpaper (`Provider::backdrop`): at `pic_addr`, or why there is none.
    Backdrop { size: Option<(u32, u32)>, why: String },
    /// The same for a quick look (`Provider::glance`); `of`: how large the picture is in its file.
    Glance { size: Option<(u32, u32)>, of: (u32, u32), why: String },
    /// The small picture that was asked for with `Provider::preview`, or why there is none.
    Preview { size: Option<(u32, u32)>, why: String },
}

/// What one command changed, for the kernel's event loop.
#[derive(Default, Debug, PartialEq)]
pub struct Outcome {
    /// 0 nothing, 1 pointer only, 2 everything.
    pub redraw: u8,
    /// The pixels to present after `UpdateCursor`, or after a `Media` step that drew only its own part.
    pub rect: Option<(u32, u32, u32, u32)>,
    /// After `Media`: 0 nothing, 1 `rect`, 2 everything.
    pub media: u8,
    pub cursor: (i32, i32),
    pub zoom: u32,
    /// The factor was chosen on the sign-in screen: it is for whoever signs in.
    pub chosen: (bool, bool),
    /// Top left corner of the part of the screen the magnifier shows.
    pub view: (i32, i32),
    /// It mixes pixels at the edges (else it repeats each one).
    pub smooth: bool,
    pub locked: bool,
    pub last_input: u64,
    /// The status line the test log shows after `Render`.
    pub status: String,
    pub trace: Vec<String>,
    pub media_requests: Vec<MediaCtl>,
    /// After `Render`: the rectangles that changed (x0, y0, x1, y1), at most `damage::MAX_RECTS`; the whole
    /// screen when everything did, or the desktop cannot say; none when it looks as it did.
    pub damage: Vec<(u32, u32, u32, u32)>,
    /// After `SurfaceNew`: the address of the surface's pixel buffer in `desktopd` (0: refused).
    pub surface_addr: u64,
    /// Input for program windows: (surface id, kind, a, b) as in `CALL_SURFACE`.
    pub surface_events: Vec<(u32, u32, u32, u32)>,
    /// When the desktop next needs a `Tick` (ms since boot, `u64::MAX`: nothing scheduled). The kernel ticks
    /// then, or sooner when input or the session's prompts change.
    pub wake: u64,
    /// The reply to an application service command (`SurfaceNotify`, `ClipSet`, `ClipGet`, `Appearance`,
    /// `OpenFile`): `ok ...`, or `err <errno> <why>`.
    pub answer: String,
    /// After `Render`: the GPU layer, if a window is on one, and where its
    /// premultiplied pixels are in `desktopd` (`w` x `h`, packed). A new `seq` means new pixels.
    pub layer: Option<Layer>,
    pub layer_addr: u64,
}

impl Wire for App {
    fn put(&self, w: &mut W) {
        match self { App::Client(slot) => { w.u8(0x80 | slot); } a => { w.u8(App::ALL.iter().position(|b| b == a).unwrap_or(0) as u8); } }
    }
    fn get(r: &mut R) -> Option<Self> {
        let v = r.u8()?;
        if v & 0x80 != 0 { return Some(App::Client(v & 0x7F)); }
        App::ALL.get(v as usize).copied()
    }
}
impl Wire for MediaCtl {
    fn put(&self, w: &mut W) { match self { MediaCtl::Toggle => { w.u8(0); } MediaCtl::Stop => { w.u8(1); } MediaCtl::Seek(ms) => { w.u8(2); ms.put(w); } } }
    fn get(r: &mut R) -> Option<Self> { match r.u8()? { 0 => Some(MediaCtl::Toggle), 1 => Some(MediaCtl::Stop), 2 => Some(MediaCtl::Seek(r.get()?)), _ => None } }
}
impl Wire for char {
    fn put(&self, w: &mut W) { w.u32(*self as u32); }
    fn get(r: &mut R) -> Option<Self> { char::from_u32(r.u32()?) }
}
impl Wire for i8 {
    fn put(&self, w: &mut W) { w.u8(*self as u8); }
    fn get(r: &mut R) -> Option<Self> { r.u8().map(|v| v as i8) }
}
impl Wire for Key {
    fn put(&self, w: &mut W) {
        use Key::*;
        match self {
            Char(c) => { w.u8(0); c.put(w); }
            Backspace => { w.u8(1); } Enter => { w.u8(2); } Escape => { w.u8(3); } Up => { w.u8(4); } Down => { w.u8(5); }
            Left => { w.u8(6); } Right => { w.u8(7); } Tab => { w.u8(8); } BackTab => { w.u8(9); } Home => { w.u8(10); } End => { w.u8(11); }
            PageUp => { w.u8(12); } PageDown => { w.u8(13); } Delete => { w.u8(14); }
            Ctrl(c) => { w.u8(15); c.put(w); }
            ToggleFind => { w.u8(16); } Lock => { w.u8(17); } TaskManager => { w.u8(18); } FocusShelf => { w.u8(19); }
            CycleWindow(b) => { w.u8(20); b.put(w); }
            CloseWindow => { w.u8(21); } MaximizeWindow => { w.u8(22); }
            Zoom(z) => { w.u8(23); z.put(w); }
            Shift(d) => { w.u8(24); w.u8(*d as u8); }
            FocusMenus => { w.u8(25); } ContextMenu => { w.u8(35); }
            Copy => { w.u8(26); }
            SwitchTab(b) => { w.u8(27); b.put(w); }
            Notifications => { w.u8(28); } NextKeyboard => { w.u8(41); }
            Place(d) => { w.u8(29); w.u8(*d as u8); }
            Display(d) => { w.u8(30); w.u8(*d as u8); }
            MoveWindow => { w.u8(31); } SizeWindow => { w.u8(32); }
            Volume(by) => { w.u8(39); by.put(w); } Play => { w.u8(40); }
            Rename => { w.u8(33); } Erase => { w.u8(34); }
            Shot(what) => { w.u8(36); w.u8(*what as u8); }
            Stroke(s) => { w.u8(38); w.u8(s.mods); w.u8(s.key); }
            Desk(to) => { use crate::desktop::desks::To as T; w.u8(37); w.u8(match to { T::Before => 128, T::Next => 129, T::TakeBefore => 130, T::TakeNext => 131, T::Nr(n) => n & 127 }); }
        }
    }
    fn get(r: &mut R) -> Option<Self> {
        use Key::*;
        Some(match r.u8()? {
            0 => Char(r.get()?), 1 => Backspace, 2 => Enter, 3 => Escape, 4 => Up, 5 => Down, 6 => Left, 7 => Right, 8 => Tab, 9 => BackTab,
            10 => Home, 11 => End, 12 => PageUp, 13 => PageDown, 14 => Delete, 15 => Ctrl(r.get()?), 16 => ToggleFind, 17 => Lock,
            18 => TaskManager, 19 => FocusShelf, 20 => CycleWindow(r.get()?), 21 => CloseWindow, 22 => MaximizeWindow, 23 => Zoom(r.get()?),
            t @ (24 | 29 | 30) => {
                use crate::desktop::Way as D;
                let way = *[D::Up, D::Down, D::Left, D::Right, D::Home, D::End, D::PageUp, D::PageDown].get(r.u8()? as usize)?;
                match t { 24 => Shift(way), 29 => Place(way), _ => Display(way) }
            }
            25 => FocusMenus, 35 => ContextMenu, 26 => Copy, 27 => SwitchTab(r.get()?), 28 => Notifications, 41 => NextKeyboard, 31 => MoveWindow, 32 => SizeWindow, 33 => Rename, 34 => Erase,
            37 => { use crate::desktop::desks::To as T; Desk(match r.u8()? { 128 => T::Before, 129 => T::Next, 130 => T::TakeBefore, 131 => T::TakeNext, n if n < 128 => T::Nr(n), _ => return None }) }
            39 => Volume(r.get()?), 40 => Play,
            38 => Stroke(crate::keys::Stroke { mods: r.u8()?, key: r.u8()? }),
            36 => { use crate::desktop::Shot as S; Shot(*[S::Screen, S::Area, S::Window].get(r.u8()? as usize)?) }
            _ => return None,
        })
    }
}
impl Wire for Event {
    fn put(&self, w: &mut W) {
        match self {
            Event::Key(k) => { w.u8(0); k.put(w); }
            Event::Pointer { x, y } => { w.u8(1); x.put(w); y.put(w); }
            Event::Button(b) => { w.u8(2); b.put(w); }
            Event::Wheel(n) => { w.u8(3); n.put(w); }
            Event::Held(k) => { w.u8(4); k.put(w); }
            Event::With { ctrl, shift } => { w.u8(5); ctrl.put(w); shift.put(w); }
            Event::Menu => { w.u8(6); }
        }
    }
    fn get(r: &mut R) -> Option<Self> {
        Some(match r.u8()? { 6 => Event::Menu, 0 => Event::Key(r.get()?), 1 => Event::Pointer { x: r.get()?, y: r.get()? }, 2 => Event::Button(r.get()?), 3 => Event::Wheel(r.get()?), 4 => Event::Held(r.get()?), 5 => Event::With { ctrl: r.get()?, shift: r.get()? }, _ => return None })
    }
}

impl Wire for Cmd {
    fn put(&self, w: &mut W) {
        match self {
            Cmd::Init { w: sw, h, mm, boot_log, clock } => { w.u8(0); sw.put(w); h.put(w); mm.put(w); boot_log.put(w); clock.put(w); }
            Cmd::Event(e) => { w.u8(1); e.put(w); }
            Cmd::Tick(t) => { w.u8(2); t.put(w); }
            Cmd::Print(l) => { w.u8(3); l.put(w); }
            Cmd::ShellEffects(e) => { w.u8(4); e.put(w); }
            Cmd::SetClock(c) => { w.u8(5); c.put(w); }
            Cmd::Lock(why) => { w.u8(6); why.put(w); }
            Cmd::Resume { now_ms, fresh } => { w.u8(7); now_ms.put(w); fresh.put(w); }
            Cmd::Close(a) => { w.u8(8); a.put(w); }
            Cmd::EnsureOpen(a) => { w.u8(9); a.put(w); }
            Cmd::Carry { cursor, zoom, chosen } => { w.u8(10); cursor.0.put(w); cursor.1.put(w); zoom.put(w); chosen.put(w); }
            Cmd::IdleReset => { w.u8(11); }
            Cmd::Render => { w.u8(12); }
            Cmd::UpdateCursor => { w.u8(13); }
            Cmd::PicRoom(n) => { w.u8(14); n.put(w); }
            Cmd::Media { frame, pos_ms, dur_ms, playing, ended, presented, dropped, levels, error, audio_failed } => {
                w.u8(15); frame.put(w); pos_ms.put(w); dur_ms.put(w); playing.put(w); ended.put(w); presented.put(w); dropped.put(w);
                levels.put(w); error.put(w); audio_failed.put(w);
            }
            Cmd::SurfaceNew { id, w: sw, h, title, prog } => { w.u8(16); id.put(w); sw.put(w); h.put(w); title.put(w); prog.put(w); }
            Cmd::SurfaceCommit(id) => { w.u8(17); id.put(w); }
            Cmd::SurfaceGone(id) => { w.u8(18); id.put(w); }
            Cmd::SurfaceResize { id, w: sw, h } => { w.u8(19); id.put(w); sw.put(w); h.put(w); }
            Cmd::SurfaceScale { id, percent } => { w.u8(44); id.put(w); percent.put(w); }
            Cmd::SurfaceNotify { id, text } => { w.u8(20); id.put(w); text.put(w); }
            Cmd::ClipSet { id, text } => { w.u8(21); id.put(w); text.put(w); }
            Cmd::ClipGet(id) => { w.u8(22); id.put(w); }
            Cmd::Appearance(id) => { w.u8(23); id.put(w); }
            Cmd::OpenFile { id, path } => { w.u8(24); id.put(w); path.put(w); }
            Cmd::AppCrashed { id, prog, why } => { w.u8(25); id.put(w); prog.put(w); why.put(w); }
            Cmd::DropTake { id, token, text } => { w.u8(26); id.put(w); token.put(w); text.put(w); }
            Cmd::TextDrag { id, text } => { w.u8(35); id.put(w); text.put(w); }
            Cmd::Extend { w: ew, h, side } => { w.u8(27); ew.put(w); h.put(w); w.u8(*side); }
            Cmd::Outputs(list) => { w.u8(29); w.u8(list.len().min(crate::compositor::MAX_EXT) as u8); for o in list.iter().take(crate::compositor::MAX_EXT) { o.0.put(w); o.1.put(w); w.u8(o.2); w.u8(o.3); w.u8(o.4); o.5.put(w); } }
            Cmd::MediaInfo(m) => { w.u8(28); m.put(w); }
            Cmd::Backdrop { size, why } => { w.u8(36); size.put(w); why.put(w); }
            Cmd::Glance { size, of, why } => { w.u8(46); size.put(w); of.put(w); why.put(w); }
            Cmd::Preview { size, why } => { w.u8(47); size.put(w); why.put(w); }
            Cmd::GpuLayers(on) => { w.u8(30); on.put(w); }
            Cmd::NetState(s) => { w.u8(31); w.u8(*s); }
            Cmd::SurfaceNotifyAct { id, number, quiet, text } => { w.u8(41); id.put(w); number.put(w); quiet.put(w); text.put(w); }
            Cmd::Machine(m) => { w.u8(40); m.volume.put(w); m.battery.put(w); m.keys.text().put(w); m.caps.put(w); m.saver.put(w); }
            Cmd::FilesChanged => { w.u8(39); }
            Cmd::SurfaceDocument { id, path } => { w.u8(42); id.put(w); path.put(w); }
            Cmd::Leaving => { w.u8(43); }
            Cmd::ScreenSize(mm) => { w.u8(45); mm.put(w); }
            Cmd::SurfaceAccess { id, text } => { w.u8(32); id.put(w); text.put(w); }
            Cmd::SurfaceMenus { id, text } => { w.u8(37); id.put(w); text.put(w); }
            Cmd::SurfacePrint { id, path } => { w.u8(38); id.put(w); path.put(w); }
            Cmd::SurfaceLimits { id, min, max } => { w.u8(33); id.put(w); min.put(w); max.put(w); }
            Cmd::SurfaceTitle { id, title } => { w.u8(34); id.put(w); title.put(w); }
        }
    }
    fn get(r: &mut R) -> Option<Self> {
        Some(match r.u8()? {
            0 => Cmd::Init { w: r.get()?, h: r.get()?, mm: r.get()?, boot_log: r.get()?, clock: r.get()? },
            1 => Cmd::Event(r.get()?), 2 => Cmd::Tick(r.get()?), 3 => Cmd::Print(r.get()?), 4 => Cmd::ShellEffects(r.get()?),
            5 => Cmd::SetClock(r.get()?), 6 => Cmd::Lock(r.get()?), 7 => Cmd::Resume { now_ms: r.get()?, fresh: r.get()? },
            8 => Cmd::Close(r.get()?), 9 => Cmd::EnsureOpen(r.get()?), 10 => Cmd::Carry { cursor: (r.get()?, r.get()?), zoom: r.get()?, chosen: r.get()? },
            11 => Cmd::IdleReset, 12 => Cmd::Render, 13 => Cmd::UpdateCursor, 14 => Cmd::PicRoom(r.get()?),
            15 => Cmd::Media { frame: r.get()?, pos_ms: r.get()?, dur_ms: r.get()?, playing: r.get()?, ended: r.get()?, presented: r.get()?, dropped: r.get()?,
                levels: r.get()?, error: r.get()?, audio_failed: r.get()? },
            16 => Cmd::SurfaceNew { id: r.get()?, w: r.get()?, h: r.get()?, title: r.get()?, prog: r.get()? },
            17 => Cmd::SurfaceCommit(r.get()?), 18 => Cmd::SurfaceGone(r.get()?),
            19 => Cmd::SurfaceResize { id: r.get()?, w: r.get()?, h: r.get()? },
            44 => Cmd::SurfaceScale { id: r.get()?, percent: r.get()? }, 45 => Cmd::ScreenSize(r.get()?),
            20 => Cmd::SurfaceNotify { id: r.get()?, text: r.get()? },
            41 => Cmd::SurfaceNotifyAct { id: r.get()?, number: r.get()?, quiet: r.get()?, text: r.get()? },
            21 => Cmd::ClipSet { id: r.get()?, text: r.get()? },
            22 => Cmd::ClipGet(r.get()?), 23 => Cmd::Appearance(r.get()?),
            24 => Cmd::OpenFile { id: r.get()?, path: r.get()? },
            25 => Cmd::AppCrashed { id: r.get()?, prog: r.get()?, why: r.get()? },
            26 => Cmd::DropTake { id: r.get()?, token: r.get()?, text: r.get()? }, 35 => Cmd::TextDrag { id: r.get()?, text: r.get()? }, 37 => Cmd::SurfaceMenus { id: r.get()?, text: r.get()? }, 32 => Cmd::SurfaceAccess { id: r.get()?, text: r.get()? },
            33 => Cmd::SurfaceLimits { id: r.get()?, min: r.get()?, max: r.get()? }, 34 => Cmd::SurfaceTitle { id: r.get()?, title: r.get()? },
            27 => Cmd::Extend { w: r.get()?, h: r.get()?, side: r.u8()? },
            29 => {
                let n = r.u8()? as usize;
                if n > crate::compositor::MAX_EXT { return None; }
                let mut list = Vec::with_capacity(n);
                for _ in 0..n { list.push((r.get()?, r.get()?, r.u8()?, r.u8()?, r.u8()?, r.get()?)); }
                Cmd::Outputs(list)
            }
            28 => Cmd::MediaInfo(r.get()?),
            36 => Cmd::Backdrop { size: r.get()?, why: r.get()? }, 46 => Cmd::Glance { size: r.get()?, of: r.get()?, why: r.get()? },
            47 => Cmd::Preview { size: r.get()?, why: r.get()? },
            30 => Cmd::GpuLayers(r.get()?),
            38 => Cmd::SurfacePrint { id: r.get()?, path: r.get()? },
            31 => Cmd::NetState(r.u8()?), 40 => Cmd::Machine(crate::provider::Machine { volume: r.get()?, battery: r.get()?, keys: intl::layout::Chosen::parse(&r.get::<String>()?)?, caps: r.get()?, saver: r.get()? }), 39 => Cmd::FilesChanged,
            42 => Cmd::SurfaceDocument { id: r.get()?, path: r.get()? }, 43 => Cmd::Leaving,
            _ => return None,
        })
    }
}

impl Wire for Outcome {
    fn put(&self, w: &mut W) {
        self.redraw.put(w); self.rect.put(w); self.media.put(w); self.cursor.0.put(w); self.cursor.1.put(w); self.zoom.put(w); self.chosen.put(w); self.view.0.put(w); self.view.1.put(w); self.smooth.put(w);
        self.locked.put(w); self.last_input.put(w); self.status.put(w); self.trace.put(w); self.media_requests.put(w); self.damage.put(w);
        self.surface_addr.put(w); self.surface_events.put(w); self.wake.put(w); self.answer.put(w); self.layer.put(w); self.layer_addr.put(w);
    }
    fn get(r: &mut R) -> Option<Self> {
        Some(Outcome { redraw: r.get()?, rect: r.get()?, media: r.get()?, cursor: (r.get()?, r.get()?), zoom: r.get()?, chosen: r.get()?, view: (r.get()?, r.get()?), smooth: r.get()?, locked: r.get()?,
            last_input: r.get()?, status: r.get()?, trace: r.get()?, media_requests: r.get()?, damage: r.get()?,
            surface_addr: r.get()?, surface_events: r.get()?, wake: r.get()?, answer: r.get()?, layer: r.get()?, layer_addr: r.get()? })
    }
}
impl Wire for Layer {
    fn put(&self, w: &mut W) { for v in self.words() { v.put(w); } }
    fn get(r: &mut R) -> Option<Self> {
        let mut v = [0u32; gpulayer::WORDS];
        for v in &mut v { *v = r.get()?; }
        Layer::of(&v)
    }
}
impl Wire for (u32, u32, u32, u32) {
    fn put(&self, w: &mut W) { self.0.put(w); self.1.put(w); self.2.put(w); self.3.put(w); }
    fn get(r: &mut R) -> Option<Self> { Some((r.get()?, r.get()?, r.get()?, r.get()?)) }
}

fn redraw_code(r: Redraw) -> u8 { match r { Redraw::None => 0, Redraw::Cursor => 1, Redraw::Full => 2 } }
fn rect32(r: (usize, usize, usize, usize)) -> (u32, u32, u32, u32) { (r.0 as u32, r.1 as u32, r.2 as u32, r.3 as u32) }

/// Runs one command on the desktop. `pic` is the Player picture buffer (for `Media`). `Init` and `PicRoom`
/// are handled by the caller ([`make`], its own buffer) and change nothing here.
pub fn apply(d: &mut Desktop, cmd: Cmd, p: &mut dyn Provider, pic: &[u32]) -> Outcome {
    let mut o = Outcome::default();
    let redraw = match cmd {
        Cmd::Init { .. } | Cmd::PicRoom(_) => Redraw::None,
        // (The kernel counts in pixels.)
        Cmd::Event(Event::Pointer { x, y }) => d.pointer_at_px(x, y, p),
        Cmd::Event(e) => d.handle(e, p),
        Cmd::Tick(t) => d.tick(t, p),
        Cmd::Print(l) => d.print(&l),
        Cmd::ShellEffects(e) => d.shell_effects(e, p),
        Cmd::SetClock(c) => { d.set_clock(c); Redraw::None }
        Cmd::Lock(why) => { d.lock(&why, p); Redraw::Full }
        Cmd::Resume { now_ms, fresh } => { d.resume(p, now_ms, fresh); Redraw::Full }
        Cmd::Close(a) => { d.close(a); Redraw::Full }
        Cmd::EnsureOpen(a) => { d.ensure_open(a, p); Redraw::Full }
        Cmd::Carry { cursor, zoom, chosen } => { d.carry(cursor, zoom, chosen); Redraw::None }
        Cmd::IdleReset => { d.idle_ms = 0; Redraw::None }
        Cmd::Render => {
            d.render();
            o.damage = d.take_damage_px().into_iter().map(rect32).collect();
            o.status = d.status();
            if let Some((g, px)) = d.layer() { o.layer = Some(g); o.layer_addr = px.as_ptr() as u64; }
            Redraw::None
        }
        Cmd::UpdateCursor => { o.rect = Some(rect32(d.update_cursor())); Redraw::None }
        Cmd::SurfaceNew { id, w, h, title, prog } => {
            // (Whose it is, before it shows.)
            d.meet(&prog, p);
            o.surface_addr = d.surface_from(&prog, id, w as usize, h as usize, &title).unwrap_or(0);
            Redraw::Full
        }
        Cmd::SurfaceCommit(id) => d.surface_commit(id),
        Cmd::SurfaceGone(id) => { d.surface_gone(id); Redraw::Full }
        Cmd::SurfaceResize { id, w, h } => { o.surface_addr = d.surface_resize(id, w as usize, h as usize).unwrap_or(0); Redraw::Full }
        Cmd::SurfaceScale { id, percent } => {
            if let Some((addr, percent)) = d.surface_scale(id, percent) { (o.surface_addr, o.answer) = (addr, alloc::format!("{percent}")); }
            Redraw::Full
        }
        Cmd::SurfaceNotify { id, text } => { o.answer = d.surface_notify(id, &text); Redraw::None }
        Cmd::SurfaceNotifyAct { id, number, quiet, text } => { o.answer = d.surface_notify_act(id, number, quiet, &text); Redraw::Full }
        Cmd::ClipSet { id, text } => { o.answer = d.clip_set(id, text); Redraw::None }
        Cmd::ClipGet(id) => { o.answer = d.clip_get(id); Redraw::None }
        Cmd::Appearance(id) => { o.answer = d.appearance(id); Redraw::None }
        Cmd::SurfaceAccess { id, text } => { let (a, r) = d.surface_access(id, &text); o.answer = a; r }
        Cmd::SurfaceMenus { id, text } => { let (a, r) = d.surface_menus(id, &text); o.answer = a; r }
        Cmd::SurfaceLimits { id, min, max } => { o.answer = d.surface_limits(id, min, max); Redraw::None }
        Cmd::SurfaceTitle { id, title } => { let (a, r) = d.surface_title(id, &title); o.answer = a; r }
        Cmd::SurfaceDocument { id, path } => { o.answer = d.surface_document(id, &path); Redraw::None }
        Cmd::Leaving => { d.leaving(p); Redraw::None }
        Cmd::ScreenSize(mm) => d.set_screen_size(millimetres(mm)),
        Cmd::OpenFile { id, path } => { let (a, r) = d.surface_open(id, &path, p); o.answer = a; r }
        Cmd::SurfacePrint { id, path } => { let (a, r) = d.surface_print(id, &path, p); o.answer = a; r }
        Cmd::AppCrashed { id, prog, why } => { d.app_crashed(id, &prog, &why); Redraw::Full }
        Cmd::DropTake { id, token, text } => { o.answer = d.surface_drop(id, token, text); Redraw::None }
        Cmd::TextDrag { id, text } => { let (a, r) = d.surface_drag(id, text); o.answer = a; r }
        Cmd::Extend { w, h, side } => { d.set_extended(w as usize, h as usize, crate::compositor::Side::from_u8(side)); Redraw::Full }
        Cmd::Outputs(list) => {
            let outs: Vec<crate::desktop::Out> = list.iter().map(|o| crate::desktop::Out { w: o.0 as usize, h: o.1 as usize, side: crate::compositor::Side::from_u8(o.2), of: o.3, id: o.4, along: o.5.clamp(-9999, 9999) as i16 }).collect();
            if let Err(e) = d.set_outputs(&outs) { d.trace.push(alloc::format!("wm: display layout refused: {}", e)); }
            Redraw::Full
        }
        Cmd::MediaInfo(m) => { d.media_info(m); Redraw::Full }
        Cmd::Backdrop { size, why } => {
            let got = match size { Some((w, h)) => pic.get(..w as usize * h as usize).map(|px| (px, w as usize, h as usize)).ok_or(why), None => Err(why) };
            d.backdrop(got, p)
        }
        Cmd::Glance { size, of, why } => {
            let got = match size { Some((w, h)) => pic.get(..w as usize * h as usize).map(|px| (px, w as usize, h as usize)).ok_or(why), None => Err(why) };
            d.glanced(got, of)
        }
        Cmd::Preview { size, why } => {
            let got = match size { Some((w, h)) => pic.get(..w as usize * h as usize).map(|px| (px, w as usize, h as usize)).ok_or(why), None => Err(why) };
            d.previewed(got, p)
        }
        Cmd::GpuLayers(on) => { d.layers_ok = on; Redraw::Full }
        Cmd::NetState(s) => { d.set_net(s); Redraw::None }
        Cmd::Machine(m) => { d.set_machine(m); Redraw::None }
        Cmd::FilesChanged => { d.files_changed(); Redraw::None }
        Cmd::Media { frame, pos_ms, dur_ms, playing, ended, presented, dropped, levels, error, audio_failed } => {
            let px = frame.and_then(|(w, h)| { let n = w as usize * h as usize; (n <= pic.len()).then(|| (&pic[..n], w as usize, h as usize)) });
            let t = MediaTick { frame: px, pos_ms, dur_ms, playing, ended, presented, dropped, levels: levels.as_deref(), error: error.as_deref(), audio_failed };
            match d.media_tick_px(t) {
                MediaDraw::None => {}
                MediaDraw::Rect(x0, y0, x1, y1) => { o.media = 1; o.rect = Some(rect32((x0, y0, x1, y1))); }
                MediaDraw::Full => o.media = 2,
            }
            Redraw::None
        }
    };
    o.redraw = redraw_code(redraw);
    o.cursor = d.cursor_px();
    o.zoom = d.zoom;
    o.chosen = (d.zoom_chosen(), d.volume_chosen());
    o.view = d.view();
    o.smooth = d.access.smooth;
    o.locked = d.locked.is_some();
    o.last_input = d.last_input();
    o.trace = core::mem::take(&mut d.trace);
    o.media_requests = core::mem::take(&mut d.media_requests);
    d.focus_events();
    debug_assert!(d.surface_events.iter().all(|e| crate::sysabi::surf_ev_of_desktop(e.1)), "a kind of event the kernel does not pass on");
    o.surface_events = core::mem::take(&mut d.surface_events).into_iter().map(|(id, k, a, b)| (id, k as u32, a as u32, b as u32)).collect();
    o.wake = d.next_wake();
    o
}

fn millimetres(mm: Option<(u32, u32)>) -> Option<(u16, u16)> { mm.and_then(|(w, h)| Some((w.try_into().ok()?, h.try_into().ok()?))) }

/// Makes the desktop for an `Init` command.
pub fn make(cmd: &Cmd, fonts: Fonts, p: &mut dyn Provider) -> Option<Desktop> {
    match cmd {
        Cmd::Init { w, h, mm, boot_log, clock } => {
            let (w, h) = (*w as usize, *h as usize);
            // The size that suits the screen, until a person signs in who chose another.
            let mut d = Desktop::on_screen_of(w, h, None, fonts, p, boot_log.clone(), clock.clone());
            d.set_screen_size(millimetres(*mm));
            Some(d)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn commands_and_outcomes_survive_the_trip() {
        let cmds = vec![
            Cmd::ScreenSize(Some((597, 336))), Cmd::ScreenSize(None), Cmd::Init { w: 1280, h: 800, mm: Some((303, 190)), boot_log: vec!["[ ok ] boot".into()], clock: "Tue 10:00".into() },
            Cmd::Event(Event::Key(Key::Char('é'))), Cmd::Event(Event::Key(Key::Zoom(-1))), Cmd::Event(Event::Held(Key::Volume(-1))), Cmd::Event(Event::Key(Key::Play)),
            Cmd::Machine(crate::provider::Machine { volume: Some((60, true)), battery: Some((9, false)), keys: intl::layout::Chosen::parse("he,us").unwrap(), caps: true, saver: true }), Cmd::Machine(Default::default()), Cmd::Event(Event::Pointer { x: -3, y: 9 }),
            Cmd::Event(Event::Button(true)), Cmd::Event(Event::With { ctrl: true, shift: false }), Cmd::Event(Event::Menu), Cmd::Event(Event::Key(Key::ContextMenu)), Cmd::Event(Event::Key(Key::Shot(crate::desktop::Shot::Window))), Cmd::Event(Event::Key(Key::Desk(crate::desktop::desks::To::Nr(3)))), Cmd::Event(Event::Key(Key::Desk(crate::desktop::desks::To::TakeNext))), Cmd::Event(Event::Key(Key::Erase)), Cmd::Event(Event::Held(Key::Stroke(crate::keys::Stroke { mods: 12, key: b'E' }))), Cmd::Event(Event::Wheel(-2)), Cmd::Tick(5), Cmd::Print(vec!["a".into()]), Cmd::ShellEffects(vec![Effect::Lock]),
            Cmd::Resume { now_ms: 7, fresh: true }, Cmd::Close(App::Player), Cmd::Carry { cursor: (1, 2), zoom: 3, chosen: (false, true) }, Cmd::Render,
            Cmd::Media { frame: Some((2, 2)), pos_ms: 9, dur_ms: 90, playing: true, ended: false, presented: 1, dropped: 0, levels: Some(vec![0.5]), error: None, audio_failed: false },
            Cmd::SurfaceNew { id: 3, w: 320, h: 200, title: "demo".into(), prog: "text-editor".into() }, Cmd::SurfaceDocument { id: 3, path: "/home/alice/letter.txt".into() }, Cmd::Leaving, Cmd::SurfaceCommit(3), Cmd::SurfaceScale { id: 3, percent: 150 }, Cmd::SurfaceResize { id: 3, w: 64, h: 48 }, Cmd::SurfaceGone(3), Cmd::Close(App::Client(2)), Cmd::Extend { w: 1024, h: 768, side: 0 }, Cmd::Extend { w: 800, h: 600, side: 1 }, Cmd::Extend { w: 640, h: 480, side: 3 }, Cmd::Extend { w: 0, h: 0, side: 0 }, Cmd::Outputs(alloc::vec![(1024, 768, 1, 0, 1, 0), (800, 600, 2, 1, 2, -200)]), Cmd::Outputs(Vec::new()), Cmd::MediaInfo(crate::provider::MediaInfo { title: "song.mp3".into(), video: String::new(), audio: "MP3".into(), output: "HD Audio, line out".into(), dur_ms: 5000 }), Cmd::GpuLayers(true), Cmd::GpuLayers(false), Cmd::NetState(0), Cmd::NetState(3),
            Cmd::SurfaceNotify { id: 3, text: "Saved\nnotes.txt".into() }, Cmd::SurfaceNotifyAct { id: 3, number: 7, quiet: true, text: "Timer\n0:10 is over\nStop".into() }, Cmd::ClipSet { id: 3, text: "a\nb".into() }, Cmd::ClipGet(3),
            Cmd::Appearance(3), Cmd::OpenFile { id: 3, path: "/public/chime.wav".into() }, Cmd::SurfacePrint { id: 3, path: "/home/alice/letter.txt".into() },
            Cmd::Backdrop { size: Some((2, 2)), why: String::new() }, Cmd::Backdrop { size: None, why: "the file is gone".into() },
            Cmd::Glance { size: Some((2, 2)), of: (4000, 3000), why: String::new() }, Cmd::Glance { size: None, of: (0, 0), why: "it is damaged".into() },
            Cmd::Preview { size: Some((2, 2)), why: String::new() }, Cmd::Preview { size: None, why: "it is damaged".into() },
            Cmd::AppCrashed { id: 3, prog: "demo".into(), why: "a page fault".into() }, Cmd::DropTake { id: 3, token: 2, text: false }, Cmd::DropTake { id: 3, token: 3, text: true }, Cmd::TextDrag { id: 3, text: "a\nb".into() },
            Cmd::SurfaceLimits { id: 3, min: (200, 100), max: (1024, 768) }, Cmd::SurfaceTitle { id: 3, title: "letter.txt".into() },
            Cmd::SurfaceMenus { id: 3, text: "=File\n1\tNew\tCtrl+N\n".into() }, Cmd::SurfaceAccess { id: 3, text: "0 button 1 0 0 9 9 0 0\tOK\t\n".into() }, Cmd::Event(Event::Key(Key::Left.with_shift(true))), Cmd::Event(Event::Key(Key::PageDown.with_shift(true))),
        ];
        for c in cmds {
            let mut w = W::new(); c.put(&mut w);
            let mut r = R::new(&w.0);
            let back = Cmd::get(&mut r).expect("decodes");
            assert!(r.done());
            let mut w2 = W::new(); back.put(&mut w2);
            assert_eq!(w.0, w2.0);
        }
        let o = Outcome { redraw: 2, rect: Some((1, 2, 3, 4)), media: 1, cursor: (5, -6), zoom: 2, chosen: (true, false), view: (40, -1), smooth: true, locked: true, last_input: 77,
            status: "s".into(), trace: vec!["t".into()], media_requests: vec![MediaCtl::Stop, MediaCtl::Seek(7)], damage: vec![(0, 0, 8, 8), (9, 9, 10, 10)],
            surface_addr: 0x1000, surface_events: vec![(3, 1, 'q' as u32, 0), (3, 3, 5, (-1i32) as u32)], wake: 12345, answer: "ok 1".into(), layer: Some(Layer { seq: 3, w: 600, h: 500, parts: [gpulayer::Part { from: (0, 0, 600, 480), to: (-40, 70, 300, 240), opacity: 99 }, Default::default()] }), layer_addr: 0x2000 };
        let mut w = W::new(); o.put(&mut w);
        assert_eq!(Outcome::get(&mut R::new(&w.0)), Some(o));
        assert!(Cmd::get(&mut R::new(&[99])).is_none());
    }
}
