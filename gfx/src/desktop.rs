//! The Aurora desktop and window manager: focus, placement, stacking, decorations and the built-in apps.
//!
//! Composition is the compositor's (`compositor.rs`): this module renders each window's body into a private
//! surface (again only when its content changes), keeps its shadow map, and hands the compositor a scene
//! (wallpaper, windows bottom to top, then the shelf and bar it draws itself). Overlays (Find panel, prompts,
//! toasts) and the pointer are drawn onto the compositor's frame. Moving the pointer only restores and redraws
//! the pixels under the sprite, so the kernel can present a tiny dirty rectangle.
use crate::sysui::{self, SoftState};
use crate::apps::{self, FilesState, NotesState, PlayerState, SettingsState, TermState, PROMPT};
use crate::canvas::{sd_rrect, Blurred, Canvas, Color};
use crate::scale::Scale;
use crate::compositor::{clamp_to_parts, desk_region, Compositor, Fold, Part, Scene, Side, WinLayer, MAX_EXT};
use crate::damage::Region;
use crate::chrome::{self, BarInfo, FindView, ShelfItem, Sprite};
use crate::lock::{self, LockState, Toast};
use crate::wifimenu::{self, Menu as WifiMenu};
use crate::filelist::{self, By, View};
use crate::filesheet::Ask;
use crate::printsheet::{self, At, Sheet as PrintSheet};
use crate::provider::SignInMode;
use crate::provider::{Act, PermGroup, PromptReq, Answer, Effect, Found, MediaCtl, Provider, TRASH};
use crate::task_manager::{self, Layout as TaskLayout, View as TaskView};
use crate::text::Fonts;
use crate::icons;
/// Cycles for the render breakdown (`Desktop::render_cycles`).
fn tsc() -> u64 { unsafe { core::arch::x86_64::_rdtsc() } }
use crate::centre::{self, Centre};
use crate::theme::*;
use crate::sysabi::{SURF_EV_SCALE, Errno, SURF_CLIP_MAX, SURF_EV_CLICK, SURF_EV_CLOSED, SURF_EV_FOCUS, SURF_EV_KEY, SURF_EV_POINTER, SURF_EV_SCROLL, SURF_EV_SPECIAL, SURF_PTR_COUNT, SURF_PTR_DOWN, SURF_PTR_MOVE, SURF_PTR_OVER, SURF_PTR_UP, SURF_KEY_BACKSPACE, SURF_KEY_DOWN, SURF_KEY_ENTER,
    SURF_KEY_ESCAPE, SURF_KEY_LEFT, SURF_KEY_RIGHT, SURF_KEY_TAB, SURF_KEY_UP, SURF_KEY_BACKTAB, SURF_KEY_HOME, SURF_KEY_END, SURF_KEY_DELETE, SURF_KEY_CTRL, SURF_KEY_PAGE_UP, SURF_KEY_PAGE_DOWN, SURF_MOD_SHIFT, SURF_EV_DROP, SURF_EV_SIZE, SURF_SIZE_WAIT_MS, SURF_DROPS_MAX, SURF_MAX, SURF_MAX_SIDE, SURF_TITLE_MAX};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use udsp::Kind;
use dragged::{Dragged, DraggedText, DRAG_START};

pub mod again;
mod aside;
mod controls;
pub mod desks;
mod dragged;
mod filework;
pub mod look;
mod menus;
mod motion;
mod fade;
pub(crate) mod glance;
pub mod previews;
mod notices;
pub mod ownkeys;
mod printers;
pub mod place;
mod region;
mod select;
mod shelf;
mod shelfdrag;
mod shelfslide;
pub use shelf::Do;
mod shoot;
mod sound;
mod typing;
mod zoom;

/// Most the screen magnifier enlarges.
pub const ZOOM_MAX: u32 = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Char(char), Backspace, Enter, Escape, Up, Down, Left, Right, Tab, BackTab, Home, End, PageUp, PageDown,
    /// Forward delete, and Ctrl with a letter (lower case).
    Delete, Ctrl(char),
    ToggleFind, Lock, TaskManager, FocusShelf, /** Super+F10: the menus on the bar. */ FocusMenus,
    /// The Menu key, or Shift+F10: the menu for what is chosen in the window.
    ContextMenu,
    /// Ctrl+Shift+C: copy, also in the Terminal, where Ctrl+C ends a program. Ctrl+C anywhere else.
    Copy, CycleWindow(bool), CloseWindow, MaximizeWindow,
    /// Ctrl+Tab: the next tab of the window; with Shift the one before.
    SwitchTab(bool),
    /// Super with an arrow: the window fills a half or a quarter of its display (left, right), or goes back (down).
    Place(Way),
    /// Super+Shift with an arrow: the window goes to the display on that side.
    Display(Way),
    /// Alt+F7, Alt+F8: the arrow keys move the window, or size it.
    MoveWindow, SizeWindow,
    /// F2: another name for what is chosen.
    Rename,
    /// Shift+Delete: in Files, for good. Anywhere else it is Delete.
    Erase,
    /// Super+N: the notification centre.
    Notifications,
    /// Super+Shift+Space: the next of the person's keyboard layouts.
    NextKeyboard,
    /// Super+= (1), Super+- (-1), Super+0 (0): screen magnifier in, out, off.
    Zoom(i8),
    /// Shift with a key that moves: programs select text with it, everything else takes it as the key alone.
    Shift(Way),
    /// The keyboard's own keys for the sound: louder (1), quieter (-1), off and on (0); and play or pause.
    Volume(i8), Play,
    /// Super+Ctrl with Left or Right, with Shift too, or Super with 1 to 4: another desktop.
    Desk(desks::To),
    /// Print, or Super+Shift with 3, 4 or 5: a picture of the screen goes to Pictures.
    Shot(Shot),
    /// A press for the desktop, before it is known what it does (`keys.rs`): the kernel sends no other of the keys above that need
    /// Super, Alt or a function key.
    Stroke(crate::keys::Stroke),
}

/// What a picture is taken of: a whole display, an area that is chosen then, or the window in front.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shot { Screen, Area, Window }

/// The keys that move.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Way { Up, Down, Left, Right, Home, End, PageUp, PageDown }

impl Key {
    /// The key in a line of text: in one from the `right`, Left goes on and Right goes back.
    pub fn read(self, right: bool) -> Key { match self { Key::Left if right => Key::Right, Key::Right if right => Key::Left, k => k } }
    /// The key when Shift is held with it: another for those that move and for Ctrl+C, any other as it is.
    pub fn with_shift(self, shift: bool) -> Key {
        if !shift { return self; }
        Key::Shift(match self {
            Key::Up => Way::Up, Key::Down => Way::Down, Key::Left => Way::Left, Key::Right => Way::Right,
            Key::Home => Way::Home, Key::End => Way::End, Key::PageUp => Way::PageUp, Key::PageDown => Way::PageDown,
            Key::Ctrl('c') => return Key::Copy,
            Key::Place(way) => return Key::Display(way),
            Key::MaximizeWindow => return Key::Display(Way::Up),
            Key::Desk(desks::To::Before) => return Key::Desk(desks::To::TakeBefore),
            Key::Desk(desks::To::Next) => return Key::Desk(desks::To::TakeNext),
            Key::Delete => return Key::Erase,
            _ => return self,
        })
    }
    /// The key without Shift, and whether Shift was held.
    fn plain(self) -> (Key, bool) {
        if self == Key::Erase { return (Key::Delete, true); }
        let Key::Shift(w) = self else { return (self, false) };
        (match w {
            Way::Up => Key::Up, Way::Down => Key::Down, Way::Left => Key::Left, Way::Right => Key::Right,
            Way::Home => Key::Home, Way::End => Key::End, Way::PageUp => Key::PageUp, Way::PageDown => Key::PageDown,
        }, true)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event { Key(Key), Pointer { x: i32, y: i32 }, Button(bool),
    /** Ctrl or Shift is held at the press that comes next. */ With { ctrl: bool, shift: bool }, /** The other button was pressed: the menu for what is under the pointer. */ Menu, /** The wheel turned: so many steps down, or up for less than 0. */ Wheel(i32),
    /// A key that is held down types again. What moves or types goes on; nothing is pressed or answered twice by it.
    Held(Key) }

/// How keys repeat while they are held (`a11y repeat`); the kernel knows them by number.
pub const REPEATS: [&str; 4] = ["off", "slow", "normal", "fast"];

/// The app that changes text files, as `run` knows it.
const EDITOR: &str = "edit";
/// The app that shows them, by the name `run` knows.
const PICTURES: &str = "pictures";
/// The folder everybody shares.
const PUBLIC: &str = "/public";

/// Whether Files opens this in Pictures (`pictures::is_picture` is what that reads).
pub fn is_picture(path: &str) -> bool { path.rsplit_once('.').is_some_and(|(_, e)| ["png", "jpg", "jpeg", "bmp"].iter().any(|p| e.eq_ignore_ascii_case(p))) }
/// What an app may say that it opens: how a file's name ends, in small letters. Plain text stays with Notes.
fn ending(path: &str) -> Option<String> {
    let e = path.rsplit('/').next()?.rsplit_once('.').filter(|(n, _)| !n.is_empty())?.1.to_ascii_lowercase();
    (e != "txt").then_some(e)
}
/// How long after an app's last new picture Notes reads its document again.
const NOTES_WAIT_MS: u64 = 700;
/// How often Files scrolls on while a box is drawn beyond what shows of the folder.
const BAND_MS: u64 = 50;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
/// `Client(slot)`: a window of another program, showing its surface (see [`Desktop::surface_new`]).
pub enum App { Terminal, Files, Notes, Settings, Player, TaskManager, Software, Client(u8) }

impl App {
    pub const ALL: [App; 7] = [App::Terminal, App::Files, App::Notes, App::Settings, App::Player, App::TaskManager, App::Software];
    pub fn icon(&self) -> icons::AppIcon {
        match self {
            App::Terminal => icons::AppIcon::Terminal, App::Files => icons::AppIcon::Files, App::Notes => icons::AppIcon::Notes,
            App::Settings => icons::AppIcon::Settings, App::Player => icons::AppIcon::Player,
            App::TaskManager => icons::AppIcon::TaskManager, App::Software => icons::AppIcon::Software,
            App::Client(_) => icons::AppIcon::Program,
        }
    }
    pub fn name(&self) -> &'static str {
        match self { App::Terminal => "Terminal", App::Files => "Files", App::Notes => "Notes", App::Settings => "Settings", App::Player => "Player", App::TaskManager => "Task Manager", App::Software => "Software", App::Client(_) => "App" }
    }
    pub fn from_name(s: &str) -> Option<App> {
        Self::ALL.into_iter().find(|a| a.name().eq_ignore_ascii_case(s))
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect { pub x: f32, pub y: f32, pub w: f32, pub h: f32 }

impl Rect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self { Self { x, y, w, h } }
    pub fn contains(&self, x: f32, y: f32) -> bool { x >= self.x && y >= self.y && x < self.x + self.w && y < self.y + self.h }
    /// What it covers with a shadow `dy` below it (`Canvas::shadow` of the same `blur`), for damage.
    pub fn with_shadow(self, dy: f32, blur: f32) -> Self {
        let far = blur * 1.5;
        let (up, down) = ((far - dy).max(0.0), (far + dy).max(0.0));
        Self { x: self.x - far, y: self.y - up, w: self.w + 2.0 * far, h: self.h + up + down }
    }
    /// (Also left of and above the primary display, where places are negative: a cast alone would round those towards it.)
    pub fn snap(self) -> Self { let r = |v: f32| { let i = (v + 0.5) as i32 as f32; if i > v + 0.5 { i - 1.0 } else { i } }; Self { x: r(self.x), y: r(self.y), w: r(self.w), h: r(self.h) } }
}

const SH_M: usize = 52; // shadow margin
const SH_OFF: usize = 14; // shadow vertical offset

pub struct Win {
    pub app: App,
    pub r: Rect,
    /// What it was made to fill, and where it was before.
    pub placed: Option<(Rect, place::Spot)>,
    /// It does not show: it is minimised, or on another desktop.
    pub min: bool,
    /// Which desktop it is on, and while that is another one, whether it is minimised there.
    pub desk: u8,
    min_there: bool,
    body: Option<Canvas>,
    mask: Vec<u8>,
    shadow: Vec<u8>,
    shadow_key: (usize, usize, bool),
    dirty: bool,
    /// Only the content changed: before the next frame the body is drawn again and compared with what it was, and
    /// only the pixels that differ are damaged (`settle_bodies`).
    diff: bool,
    /// It was drawn as the window in front.
    front: bool,
    /// Counts redraws of the body (a lifted window's layer is painted again when it changes).
    gen: u32,
    /// Which of its controls the keyboard is on.
    at: controls::At,
}

impl Win {
    /// The window's pixels as last drawn (None before its first frame).
    pub fn body(&self) -> Option<&Canvas> { self.body.as_ref() }
}

impl Win {
    fn new(app: App, r: Rect) -> Self {
        Self { app, r, placed: None, min: false, desk: 0, min_there: false, body: None, mask: Vec::new(), shadow: Vec::new(), shadow_key: (0, 0, false), dirty: true, diff: false, front: false, gen: 0, at: controls::At::default() }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Redraw { None, Cursor, Full }

/// A window lifted onto a GPU layer while it is dragged (docs/GRAPHICS.md, GPU composition stage 3). The desktop
/// layer is composed without it; the display driver blends `px` (premultiplied B8G8R8A8: the window, its shadow and
/// the pointer) over it at (`x`, `y`). Moving the window then changes only the layer's place: nothing under it is
/// composed, copied or sent again.
pub struct Lift {
    pub app: App,
    pub px: Vec<u32>,
    pub w: usize,
    pub h: usize,
    pub x: i32,
    pub y: i32,
    /// Changes each time `px` is painted again (the kernel copies the pixels only then).
    pub seq: u32,
    /// The pointer's place in the layer, and the body's redraw count, when it was painted.
    ptr: (i32, i32),
    gen: u32,
    /// Moves since it was lifted, and how many times its pixels were painted.
    moves: u32,
    paints: u32,
}

/// The title a program gives its window, fit to show.
fn clean_title(t: &str) -> String {
    let t: String = t.chars().filter(|c| !c.is_control()).take(SURF_TITLE_MAX).collect();
    if t.trim().is_empty() { String::from(tr("Untitled")) } else { t }
}

/// Another program's window: its title, and the pixels of its surface as last committed. `px` never moves
/// (the kernel copies commits straight into it).
struct Client { slot: u8, id: u32, title: String, w: usize, h: usize, px: Vec<u32>, commits: u64,
    /// How many pixels of `px` make a point of `w` and `h`, and whether the program asked for that and so hears of another scale
    /// (`SURF_SCALE`).
    scale: Scale,
    scaled: bool,
    /// What its program says is in it (`SURF_ACCESS`), in the window's content.
    access: Vec<crate::a11y::Node>,
    /// The least and the most the person may make it (`SURF_LIMITS`); none: its size is fixed.
    limits: Option<((usize, usize), (usize, usize))>,
    /// The size its program was asked for (`SURF_EV_SIZE`) and has not taken yet, and when it was asked.
    asked: Option<(usize, usize, u64)>,
    /// Sizes it was asked for before that, while the person went on making the window larger or smaller: it may still answer them.
    overdue: Vec<(usize, usize)>,
    /// The last of them if the window did not wait any longer: what it was to be, and where it is since then. A slow program's
    /// answer still puts it there.
    late: Option<((usize, usize), Rect, Option<(Rect, place::Spot)>, Rect)>,
    /// The app package it comes from (none: a program that is started another way), and the file that shows in it
    /// (`SURF_DOCUMENT`).
    prog: String,
    doc: String,
    /// It was open when its person was here last: the size it had then, and what it filled (`again.rs`).
    again: Option<(Rect, Option<place::Spot>)>,
    /// Its own menus for the bar (`SURF_MENUS`), and how often they changed.
    menus: Vec<crate::progmenu::ProgMenu>,
    menus_n: u32 }

/// One step of playback, from the kernel to the Player window.
pub struct MediaTick<'a> {
    /// A new picture (pixels, width, height), if one became due.
    pub frame: Option<(&'a [u32], usize, usize)>,
    pub pos_ms: u64,
    pub dur_ms: u64,
    pub playing: bool,
    pub ended: bool,
    pub presented: u64,
    pub dropped: u64,
    pub levels: Option<&'a [f32]>,
    pub error: Option<&'a str>,
    pub audio_failed: bool,
}

/// How the kernel should present a Player update.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaDraw { None, Rect(usize, usize, usize, usize), Full }

/// How far the arrow keys take the Player.
const PLAYER_STEP_MS: u64 = 10_000;

/// The refusal of an application service: `err <errno> <why>`.
fn err(e: Errno, why: &str) -> String { format!("err {} {}", e as i32, why) }

/// File types the Player opens.
pub fn is_media(path: &str) -> bool {
    let l = path.to_ascii_lowercase();
    matches!(l.rsplit_once('.').map(|(_, ext)| ext),
        Some("wav" | "mp3" | "mp2" | "avi" | "jpg" | "jpeg" | "bmp" | "png" | "gif" |
            "webp" | "tif" | "tiff" | "mp4" | "m4v" | "m4a" | "mov" | "avif" |
            "heif" | "heic" | "mkv" | "webm" | "ogg" | "ogv" | "oga" | "opus" |
            "flac" | "aac" | "aiff" | "aif" | "asf" | "wmv" | "wma" | "mpg" |
            "mpeg" | "h264" | "h265" | "hevc" | "ivf"))
}

fn smooth(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// The shadow's margin in pixels.
pub(crate) fn shadow_margin(s: Scale) -> usize { s.near(SH_M as i32) as usize }
/// Two-layer soft shadow (ambient + contact) as an alpha map, of a body `w` x `h` pixels large.
pub(crate) fn shadow_map(w: usize, h: usize, focused: bool, s: Scale) -> Vec<u8> {
    let k = s.times();
    let m = shadow_margin(s);
    let (aw, ah) = (w + 2 * m, h + 2 * m + s.near(SH_OFF as i32) as usize);
    let mut out = vec![0u8; aw * ah];
    let (fw, fh) = (w as f32 / k, h as f32 / k);
    let big = if focused { 0.55 } else { 0.36 };
    let r = s.after(WIN_R as i32) as usize;
    for y in 0..ah {
        for x in 0..aw {
            if x >= m + r && x < m + w - r && y >= m + r && y < m + h - r { continue; }
            let (px, py) = ((x as f32 - m as f32 + 0.5) / k, (y as f32 - m as f32 + 0.5) / k);
            let d1 = sd_rrect(px, py, 0.0, SH_OFF as f32, fw, fh, WIN_R);
            let t1 = 1.0 - smooth(-34.0 * 0.4, 34.0 * 1.5, d1);
            let d2 = sd_rrect(px, py, 0.0, 2.0, fw, fh, WIN_R);
            let t2 = 1.0 - smooth(-4.0 * 0.4, 4.0 * 1.5, d2);
            let a = 1.0 - (1.0 - big * t1 * t1) * (1.0 - 0.25 * t2 * t2);
            out[y * aw + x] = (a * 255.0) as u8;
        }
    }
    out
}

/// The round corners of a body `w` x `h` pixels large.
pub(crate) fn corner_mask(w: usize, h: usize, s: Scale) -> Vec<u8> {
    let mut m = vec![255u8; w * h];
    let radius = WIN_R * s.times();
    let r = libm::ceilf(radius) as usize + 1;
    for y in 0..h {
        if y >= r && y + r < h { continue; }
        for x in 0..w {
            if x >= r && x + r < w { continue; }
            let cov = (0.5 - sd_rrect(x as f32 + 0.5, y as f32 + 0.5, 0.0, 0.0, w as f32, h as f32, radius)).clamp(0.0, 1.0);
            m[y * w + x] = (cov * 255.0) as u8;
        }
    }
    m
}

const EDGE: f32 = 6.0;
const CORNER: f32 = 16.0;
const MIN_W: f32 = 380.0;
const MIN_H: f32 = 260.0;
/// The least a program's window may be made, whatever it says: its title bar has three buttons.
const CLIENT_MIN: (u32, u32) = (160, 60);

/// An extended output: its size, and where it stands: on `side` of output `of` (0 the primary, k the k-th
/// extended one, which must come earlier in the list). `id` names the output across changes (the kernel's
/// driver output; 0 when unnamed, and then its place in the list does), so windows on it go where it goes.
/// `along` moves it along the edge it touches: down (right of or left of the other) or right (above or below it);
/// negative the other way. It keeps touching (`EDGE_TOUCH`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Out { pub w: usize, pub h: usize, pub side: Side, pub of: u8, pub id: u8, pub along: i16 }

/// How much of the edge two outputs share at the least, so the pointer always finds the way across.
const EDGE_TOUCH: i32 = 64;

/// Where `outs` stand beside a primary `w` x `h` output: each one's desktop rectangle, touching the output it is
/// placed beside, and its canvas column (side by side right of the primary, in list order). Err names the first
/// output that refers to a later one or would overlap another.
pub fn place_outputs(w: usize, h: usize, outs: &[Out]) -> Result<Vec<Part>, String> {
    let mut rects: Vec<(i32, i32, i32, i32)> = vec![(0, 0, w as i32, h as i32)];
    let mut parts = Vec::new();
    let mut cx = w as i32;
    for (k, o) in outs.iter().enumerate() {
        let n = k + 1;
        let Some(&(bx, by, bw, bh)) = rects.get(o.of as usize) else { return Err(format!("output {} cannot stand beside output {}, which comes later", n, o.of)) };
        let (ow, oh) = (o.w as i32, o.h as i32);
        let slide = |other: i32, own: i32| (o.along as i32).clamp((EDGE_TOUCH - own).min(0), (other - EDGE_TOUCH).max(0));
        let (ex, ey) = match o.side {
            Side::Right => (bx + bw, by + slide(bh, oh)), Side::Left => (bx - ow, by + slide(bh, oh)),
            Side::Above => (bx + slide(bw, ow), by - oh), Side::Below => (bx + slide(bw, ow), by + bh),
        };
        if let Some(i) = rects.iter().position(|r| ex < r.0 + r.2 && r.0 < ex + ow && ey < r.1 + r.3 && r.1 < ey + oh) {
            return Err(format!("output {} {} {} would overlap {}", n, o.side.words(), if o.of == 0 { String::from("the primary") } else { format!("output {}", o.of) },
                if i == 0 { String::from("the primary") } else { format!("output {}", i) }));
        }
        rects.push((ex, ey, ow, oh));
        parts.push(Part { ex, ey, w: ow, h: oh, cx });
        cx += ow;
    }
    Ok(parts)
}

pub struct Desktop {
    prof: [u64; 4],
    /// The window bodies the last `render` drew again, for the same note.
    redrawn: Vec<String>,
    /// The primary output in points: everything here counts in them.
    pub w: usize,
    pub h: usize,
    /// How many pixels make a point, and the primary output in pixels.
    scale: Scale,
    screen: (usize, usize),
    /// How large its picture is in millimetres, if the screen says.
    screen_mm: Option<(u16, u16)>,
    /// The extended outputs as they were set, in pixels.
    outs_px: Vec<Out>,
    /// How many pixels the pointer is from the corner of its point.
    fine: (i32, i32),
    pub fonts: Fonts,
    wall: Canvas,
    wall_kind: usize,
    /// The picture that comes as the wallpaper, and whether it is to be kept once it is there.
    own_asked: Option<(String, bool)>,
    /// Which file `wall` shows when it is a picture of the person's.
    own_shown: String,
    again: again::Again,
    /// Extended outputs (docs/GRAPHICS.md), as asked, and where they stand: their desktop rectangles and canvas
    /// columns. `w` and `h` stay the primary's, which the bar, the Dock and centred sheets use, while the
    /// compositor, the pointer and window moves span every output.
    outs: Vec<Out>,
    parts: Vec<Part>,
    /// The wallpaper across both outputs while one is extended (the primary's part is `wall`).
    wall_full: Option<Canvas>,
    /// Surfaces, damage and composition.
    pub comp: Compositor,
    /// Windows of other programs (their surfaces), and input for them not yet handed out: (surface id, kind,
    /// a, b) as in `CALL_SURFACE`.
    clients: Vec<Client>,
    /// The program windows of people who were here before `become`.
    aside: Vec<aside::Aside>,
    /// How many pixels all of their pictures together may have: this process has only so much memory.
    pub client_room: usize,
    pub surface_events: Vec<(u32, u8, i32, i32)>,
    /// The program window that last had the keyboard focus (told with `SURF_EV_FOCUS`), and the one a button
    /// press began in (it gets the moves and the release).
    focus_client: Option<u32>,
    press_client: Option<(u32, u8)>,
    /// The clipboard (ABI 1.22): text put by the focused program window, which window put it and when. It is
    /// emptied when the screen locks and after `CLIP_TTL_MS`.
    clipboard: String,
    clip_from: String,
    clip_at: u64,
    /// Notification history, Do Not Disturb and the panel (roadmap 11.3).
    pub centre: Centre,
    /// The Wi-Fi state on the bar's signal icon: 0 not connected, 1 to 3 bars.
    net: u8,
    /// What the battery has in percent, and whether it is being charged; None without one.
    battery: Option<(u8, bool)>,
    /// How loud it is, its panel and its note (`desktop/sound.rs`).
    sound: sound::Sound,
    net_spring: icons::StatusSpring,
    motion: motion::Motion,
    fades: fade::Fades,
    net_since: u64,
    /// The Wi-Fi menu, while open (from the signal icon on the bar).
    pub wifi: Option<WifiMenu>,
    /// The bar's menus: where each is now, the open one, and the line the list of keys is on while it shows.
    bar_menus: Vec<(usize, Rect, String)>,
    pub menu: Option<crate::menubar::Menu>,
    key_list: Option<ownkeys::KeyList>,
    /// The keys the person chose themselves.
    own_keys: crate::keys::Own,
    /// The window being moved or sized with the arrow keys.
    placing: Option<place::Placing>,
    /// The desktop that shows, and until when its name does.
    desk: u8,
    desk_told: Option<u64>,
    /// Pictures of the screen, asked for and on their way to a file.
    shots: shoot::Shots,
    /// The print sheet, while open (Ctrl+P in Files and Notes). It takes every event until it goes.
    pub sheet: Option<PrintSheet>,
    /// What Files asks (a name, or whether to delete), while it does. It takes every event too.
    pub asking: Option<crate::filesheet::Sheet>,
    /// A quick look at what is chosen in Files.
    glance: Option<glance::Look>,
    /// What was copied or cut in Files. The clipboard has text or this.
    carried: Option<filework::Carried>,
    /// The Alt+Tab overlay: windows in order, the one coming forward, and when it goes.
    switcher: Option<(Vec<App>, usize, u64)>,
    /// What is held in Files, or of a text, and may be a drag; and the label beside the pointer while it is one.
    text_drag: Option<DraggedText>,
    label: Option<dragged::Label>,
    file_drag: Option<Dragged>,
    /// What Files did, the last at the end, and what of it was taken back; and what the work begun next is of the two.
    did: Vec<filework::Did>,
    undone: Vec<filework::Did>,
    turning: apps::Turn,
    /// Ctrl and Shift at the press that is being handled, and at the one that comes next.
    with: (bool, bool),
    with_next: (bool, bool),
    /// The scroll bar whose handle is held, and how far below its top.
    bar_drag: Option<(App, f32)>,
    /// The Player's place is held by the pointer.
    time_drag: bool,
    /// Files dropped on program windows and not yet taken (ABI 1.23): (surface id, token, path).
    drops: Vec<dragged::Drop>,
    next_drop: u32,
    pub wins: Vec<Win>,
    pub accent: Color,
    pub clock: String,
    pub term: TermState,
    pub files: FilesState,
    pub notes: NotesState,
    /// The document in Notes is open in the editor too: when to read it again.
    notes_edited: Option<u64>,
    pub settings: SettingsState,
    pub soft: SoftState,
    /// Held app request being asked about, and which button has keyboard focus.
    pub prompt: Option<(PromptReq, usize)>,
    /// A program asking for admin rights; shown over everything but the lock screen.
    pub elevate: Option<sysui::ElevState>,
    pub player: PlayerState,
    tasks: task_manager::State,
    /// Player buttons pressed since the kernel last looked.
    pub media_requests: Vec<MediaCtl>,
    pub find_open: bool,
    pub query: String,
    pub sel: usize,
    pub hits: Vec<Found>,
    pub user: String,
    pub admin: bool,
    pub home: String,
    pub cursor: (i32, i32),
    /// Screen magnifier factor, 1 (off) to `ZOOM_MAX`; the kernel applies it when it presents the screen, from
    /// [`Desktop::view`] on.
    pub zoom: u32,
    /// Chosen with the keys and not yet among the person's preferences.
    zoom_unsaved: bool,
    /// A key was pressed last, not the pointer used: the magnifier shows where the keyboard is, at `view_at`.
    keys_lead: bool,
    view_at: Option<(i32, i32)>,
    sprite: Sprite,
    saved: Vec<u32>,
    saved_at: Option<(i32, i32)>,
    drag: Option<(App, f32, f32)>,
    /// GPU layers: the display driver can compose a lifted window over the desktop (the kernel says so).
    pub layers_ok: bool,
    lift: Option<Lift>,
    lift_seq: u32,
    /// (app, edges bitmask L=1 R=2 B=4, rect at press, press x, press y)
    resize: Option<(App, u8, Rect, f32, f32)>,
    button: bool,
    /// What has the keyboard on the shelf, and what the pointer is on there.
    shelf_focus: Option<ShelfItem>,
    shelf_over: Option<ShelfItem>,
    shelf: shelf::Shelf,
    /// The icons of the apps among Find's hits.
    hit_signs: Vec<crate::icons::Sign>,
    keyboard_window: bool,
    backdrop: Option<Blurred>,
    /// Human-readable events for the kernel's serial log.
    pub trace: Vec<String>,
    /// Sign-in screen (Some while the screen is locked).
    pub locked: Option<LockState>,
    lock_bg: Option<Canvas>,
    pub toast: Option<Toast>,
    /// How far right of its place it was drawn last.
    toast_at: f32,
    /// How many notifications there were: each has its own number.
    noted: u64,
    /// The shelf as it was drawn last.
    shelf_drawn: Option<shelf::Drawn>,
    /// The window that had the keyboard's outline around it then.
    outline_drawn: Option<Rect>,
    /// What the reader's caption said when it was drawn last (empty: it did not show).
    caption_drawn: String,
    /// Settings chosen in a window or with a key that the shell has yet to carry out: what they answer is not for the Terminal.
    asked_quietly: Vec<(String, String)>,
    pub dark: bool,
    now: u64,
    /// When the event being handled came, in milliseconds: `now` stands still between ticks.
    pub input_ms: u64,
    /// The last press: when, where, and how often in a row the button was pressed there.
    pressed: (u64, i32, i32, u8),
    /// Text is being selected in the Terminal: whole words or lines from the second and third press on, and what the
    /// first press took.
    term_drag: Option<(u8, apps::TermPos, apps::TermPos)>,
    last_input: u64,
    /// Shift was held with the key being handled (one that moves).
    shift: bool,
    /// Lock after this long without input (0 = never).
    pub idle_ms: u64,
    /// Visual effects, each of which can be turned off (`effects` in the shell).
    pub fx: Fx,
    /// Accessibility settings (Settings > Accessibility, `a11y` in the shell).
    pub access: Access,
    /// The language and formats the desktop uses (`locale` in the shell).
    pub locale: intl::Locale,
    typing: typing::Typing,
    /// What the screen reader said last (it speaks again only when this changes).
    announced: String,
    /// The windows, dialogs and the tab it said the keyboard is in, and the messages there.
    announced_way: Vec<String>, announced_said: Vec<String>,
    /// The outline around the control the keyboard is on: its window, and where in it.
    ring: Option<(App, Rect)>,
    /// The screen reader's caption strip (empty when the reader is off).
    pub caption: String,
    /// The notification the reader said last.
    announced_note: String,
    /// The Unicode input method: the hex digits typed so far (None: not composing), and its caption.
    ime: Option<String>,
    ime_caption: String,
}

/// Accessibility settings. They last for the session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Access {
    /// The screen reader: announces the focused element (caption strip and `reader:` log lines).
    pub reader: bool,
    /// Text size in percent (100..=200).
    pub text: u16,
    pub contrast: bool,
    pub reduce_motion: bool,
    /// How keys repeat while they are held: an index of `REPEATS`.
    pub repeat: usize,
    /// The magnifier mixes pixels at the edges, instead of repeating each one.
    pub smooth: bool,
}
impl Default for Access { fn default() -> Self { Access { reader: false, text: 100, contrast: false, reduce_motion: false, repeat: 2, smooth: true } } }
impl Access {
    pub fn describe(&self) -> String {
        let s = |on: bool| if on { "on" } else { "off" };
        format!("screen reader {}, text {}%, high contrast {}, reduce motion {}, magnifier {} edges, key repeat {}", s(self.reader), self.text, s(self.contrast), s(self.reduce_motion), if self.smooth { "smooth" } else { "sharp" }, REPEATS[self.repeat.min(3)])
    }
}

/// Text sizes offered (percent).
pub const TEXT_SIZES: [u16; 5] = [100, 115, 130, 150, 200];

/// The desktop's visual effects. Off, each one costs nothing: no shadow maps, no blur passes, no animation
/// frames.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fx {
    pub shadows: bool,
    pub blur: bool,
    pub animations: bool,
    /// Windows that open, close and go to the shelf do it with a movement; None: where the computer is fast enough.
    pub windows: Option<bool>,
}
impl Default for Fx { fn default() -> Self { Fx { shadows: true, blur: true, animations: true, windows: None } } }
impl Fx {
    pub fn describe(&self) -> String {
        let s = |on: bool| if on { "on" } else { "off" };
        format!("shadows {}, blur {}, animations {}{}", s(self.shadows), s(self.blur), s(self.animations), self.windows.map_or("", |on| if on { ", windows on" } else { ", windows off" }))
    }
}

/// How long a toast takes to slide in (and out).
pub const ANIM_MS: u64 = 200;
const TOAST_SPRING_MS: u64 = 520;
/// Animation frames are asked for this often (the kernel paces presentation to the display).
pub const FRAME_MS: u64 = 16;
/// `next_wake` when nothing is scheduled.
pub const NEVER: u64 = u64::MAX;
/// Why the screen of a desktop is locked that takes the place of one that failed ([`Desktop::lock`]).
pub const FAILED: &str = "desktop restarted";

pub const IDLE_LOCK_MS: u64 = 5 * 60 * 1000;
/// The clipboard is emptied this long after it was last set.
pub const CLIP_TTL_MS: u64 = 10 * 60 * 1000;
/// How often an open Software window looks at what the update server brought.
const SOFT_LOOK_MS: u64 = 1_000;
/// Sizes a slow program may still answer, at most.
const OVERDUE_MAX: usize = 8;
/// How often a backup or a restore that goes on is asked how far it is.
const BACKUP_LOOK_MS: u64 = 400;

impl Desktop {
    /// With a pixel for every point.
    pub fn new(w: usize, h: usize, fonts: Fonts, p: &mut dyn Provider, boot_log: Vec<String>, clock: String) -> Self {
        Self::on_screen_of(w, h, Some(Scale::ONE), fonts, p, boot_log, clock)
    }

    /// For a screen of `pw` x `ph` pixels, `scale` of them to a point (none: what suits the screen).
    pub fn on_screen_of(pw: usize, ph: usize, scale: Option<Scale>, fonts: Fonts, p: &mut dyn Provider, boot_log: Vec<String>, clock: String) -> Self {
        let wish = scale;
        let scale = scale.unwrap_or(Scale::for_screen(pw, ph, None)).fitting(pw, ph, &[]);
        let (w, h) = (scale.points(pw), scale.points(ph));
        let wall = chrome::wallpaper(pw, ph, scale);
        let accent = chrome::accent_from(&wall);
        let sprite = chrome::cursor_sprite(accent, scale);
        let saved = vec![0u32; sprite.w * sprite.h];
        let home = p.home();
        let mut d = Self {
            prof: [0; 4], net_spring: icons::StatusSpring::new(0.0), net_since: 0, motion: motion::Motion::new(w, h), fades: Default::default(), redrawn: Vec::new(), w, h, scale, screen: (pw, ph), screen_mm: None, outs_px: Vec::new(), fine: (0, 0), fonts, comp: Compositor::of_pixels(pw, ph, scale), clients: Vec::new(), aside: Vec::new(), client_room: 48 << 20, surface_events: Vec::new(), did: Vec::new(), undone: Vec::new(), turning: apps::Turn::New, bar_menus: Vec::new(), menu: None, key_list: None, own_keys: Default::default(), placing: None, desk: 0, desk_told: None, shots: shoot::Shots::default(), focus_client: None, press_client: None, clipboard: String::new(), clip_from: String::new(), clip_at: 0, centre: Centre::default(), net: 0, wifi: None, sheet: None, asking: None, glance: None, carried: None, switcher: None, file_drag: None, text_drag: None, label: None, with: (false, false), with_next: (false, false), bar_drag: None, time_drag: false, drops: Vec::new(), next_drop: 0, wall, wins: Vec::new(), wall_kind: 0, outs: Vec::new(), parts: Vec::new(), wall_full: None, accent, clock,
            term: TermState::new(boot_log, p.prompt()),
            files: FilesState::at(home.clone()),
            notes: NotesState::default(),
            notes_edited: None,
            settings: SettingsState { look: sysui::LookState { scale: wish, ..Default::default() }, ..SettingsState::default() }, soft: SoftState::default(), prompt: None, elevate: None,
            battery: None, sound: Default::default(),
            player: PlayerState::default(), tasks: task_manager::State::default(), media_requests: Vec::new(),
            find_open: false, query: String::new(), sel: 0, hits: Vec::new(),
            user: p.user_name(), admin: p.is_admin(), home,
            cursor: (w as i32 / 2, h as i32 / 2), zoom: 1, zoom_unsaved: false, keys_lead: false, view_at: None, sprite, saved, saved_at: None, drag: None, layers_ok: false, lift: None, lift_seq: 0, resize: None, button: false,
            backdrop: None, trace: Vec::new(), shelf_focus: None, shelf_over: None, shelf: Default::default(), hit_signs: Vec::new(), keyboard_window: false,
            locked: None, lock_bg: None, toast: None, toast_at: 0.0, noted: 0, shelf_drawn: None, outline_drawn: None, caption_drawn: String::new(), asked_quietly: Vec::new(), own_asked: None, own_shown: String::new(), again: Default::default(), dark: false, now: 0, input_ms: 0, pressed: (0, 0, 0, 0), term_drag: None, last_input: 0, shift: false, idle_ms: IDLE_LOCK_MS, fx: Fx::default(),
            access: Access::default(), locale: intl::find("en-GB").unwrap_or(intl::DEFAULT), typing: typing::Typing::default(), announced: String::new(), announced_way: Vec::new(), announced_said: Vec::new(), ring: None, caption: String::new(), announced_note: String::new(), ime: None, ime_caption: String::new(),
        };
        d.term.push(format!("{}Aura Shell ready. Type `calls` to list every command.", crate::provider::style::DIM));
        let home = d.home.clone();
        d.navigate(&home, p);
        for app in [App::Terminal, App::Files] { let r = d.default_rect(app); d.wins.push(Win::new(app, r)); }
        crate::theme::set_locale(&d.locale);
        d.refresh_access_rows();
        if scale != Scale::ONE { let said = d.scale_said(); d.trace.push(format!("display: {}", said)); }
        d
    }

    /// Where a window opens: on the screen with all of it, also on a small one.
    fn default_rect(&self, app: App) -> Rect {
        let r = match app {
            App::Terminal => Rect::new(40.0, 64.0, 600.0, 430.0),
            App::Files => Rect::new(470.0, 150.0, 770.0, 486.0),
            App::Notes => Rect::new(330.0, 96.0, 560.0, 480.0),
            App::Settings => Rect::new(380.0, 84.0, 860.0, 548.0),
            App::Software => Rect::new(330.0, 90.0, 640.0, 520.0),
            App::Player => Rect::new(300.0, 70.0, 680.0, 540.0),
            App::Client(slot) => {
                let (cw, ch) = self.clients.iter().find(|c| c.slot == slot).map_or((320, 200), |c| (c.w, c.h));
                let (w, h) = (cw as f32, ch as f32 + TITLE_H);
                let x = ((self.w as f32 - w) * 0.5 + slot as f32 * 28.0).clamp(0.0, (self.w as f32 - w).max(0.0));
                let y = (BAR_H + 40.0 + slot as f32 * 28.0).min((self.h as f32 - h - SHELF_H).max(BAR_H));
                return Rect::new(x, y, w, h).snap();
            }
            App::TaskManager => {
                let w = 836.0_f32.min(self.w as f32 - 2.0 * WINDOW_MARGIN);
                let h = 580.0_f32.min(self.h as f32 - BAR_H - SHELF_H - 48.0);
                return Rect::new((self.w as f32 - w) * 0.5, BAR_H + 23.0, w, h).snap();
            }
        };
        self.whole(r, 0)
    }

    /// Prints lines from outside the shell (process output) into Terminal.
    pub fn print(&mut self, lines: &[String]) -> Redraw {
        if lines.is_empty() { return Redraw::None; }
        for l in lines { self.term.push(l.clone()); }
        self.term.scroll = 0;
        self.mark_content(App::Terminal);
        Redraw::Full
    }

    /// Applies what a call made by the user-mode shell asked the desktop to do,
    /// and refreshes the Terminal prompt (folder or user may have changed).
    pub fn shell_effects(&mut self, effects: Vec<Effect>, p: &mut dyn Provider) -> Redraw {
        let changed = !effects.is_empty() || self.term.prompt != p.prompt();
        let only_prompt = effects.is_empty();
        for e in effects { self.apply(e, p); }
        self.meet_all(p);
        self.term.prompt = p.prompt();
        if self.announce() { self.dirty_all(); return Redraw::Full; }
        if !changed { return Redraw::None; }
        // Effects can do anything (lock, open windows, show a note); a new prompt changes only Terminal.
        if only_prompt { self.mark_content(App::Terminal); } else { self.mark(App::Terminal); }
        Redraw::Full
    }

    /// The Wi-Fi state (0 not connected, 1 to 3 bars) changes only the bar's signal icon.
    pub fn set_net(&mut self, s: u8) {
        let s = s.min(3);
        if s == self.net { return; }
        self.trace.push(format!("bar: wifi {}", if s == 0 { String::from("not connected") } else { format!("connected, {s} bar(s)") }));
        self.net_since = self.now;
        self.net = s;
        if !self.fx.animations || self.access.reduce_motion { self.net_spring = icons::StatusSpring::new(s as f32); }
        let (x, y, w, h) = chrome::bar_signal(self.w as f32, self.battery.is_some());
        self.dirty_region(self.on_screen(Rect::new(x, y, w, h)));
    }

    /// The clock text changes only the bar.
    pub fn set_clock(&mut self, c: String) {
        if c == self.clock { return; }
        self.clock = c;
        self.dirty_region(Region::new(0, 0, self.w as u32, BAR_H as u32));
    }

    pub fn focused(&self) -> Option<App> { self.wins.iter().rev().find(|w| !w.min).map(|w| w.app) }

    fn idx(&self, app: App) -> Option<usize> { self.wins.iter().position(|w| w.app == app) }

    /// The app's state changed. A window already on the screen at its size is drawn again and only what changed
    /// in it is damaged (see `mark_content`); anything else (no window yet, minimised, a new size) recomposes all.
    #[track_caller]
    fn mark(&mut self, app: App) {
        let shown = self.idx(app).is_some_and(|i| {
            let w = &self.wins[i];
            !w.min && w.body.as_ref().is_some_and(|b| (b.w, b.h) == (w.r.w as usize, w.r.h as usize))
        });
        if shown { self.mark_content(app); return; }
        match self.idx(app) {
            // Minimised: nothing on screen changes; the body is drawn again when it shows.
            Some(i) if self.wins[i].min => self.wins[i].dirty = true,
            // Not drawn yet (a new window, whose opening damaged its place): its place.
            Some(i) if self.wins[i].body.is_none() => { self.wins[i].dirty = true; self.dirty_region(self.win_extent(i)); }
            // A body of another size: the window was resized somewhere that may not have said where it was, so
            // the whole screen.
            Some(i) => { self.wins[i].dirty = true; self.dirty_all(); }
            None => {}
        }
    }

    /// A window's rectangle with its shadow (and focus outline) around it.
    fn win_extent(&self, i: usize) -> Region {
        let r = self.wins[i].r;
        let m = SH_M as i32;
        desk_region(self.comp.fold, r.x as i32 - m, r.y as i32 - m, (r.x + r.w) as i32 + m, (r.y + r.h) as i32 + m + SH_OFF as i32)
    }

    /// Only the content of `app`'s window changed (not its place, size or stacking): the damage is the part of
    /// the window whose pixels change, found when the body is drawn again (`settle_bodies`).
    fn mark_content(&mut self, app: App) {
        match self.idx(app) {
            Some(i) if !self.wins[i].min => {
                self.wins[i].dirty = true;
                self.wins[i].diff = true;
                self.comp.recompose_later();
            }
            _ => self.mark(app),
        }
    }

    /// The window that has the keyboard, by its place.
    fn front(&self) -> Option<usize> { self.wins.iter().rposition(|w| !w.min) }
    /// A window that came to the front, or went behind another one, looks different there.
    fn settle_front(&mut self) {
        let front = self.front();
        for i in 0..self.wins.len() {
            let w = &self.wins[i];
            if !w.min && w.body.is_some() && w.front != (front == Some(i)) { self.mark_content(w.app); }
        }
    }

    /// Draws the bodies marked by `mark_content` and damages what changed in each: the bounds of the differing
    /// pixels, or the whole window if it had no body of that size yet.
    fn settle_bodies(&mut self) {
        let mut any = false;
        self.redrawn.clear();
        for i in 0..self.wins.len() {
            if !self.wins[i].diff { continue; }
            self.wins[i].diff = false;
            if self.wins[i].min { continue; }
            any = true;
            let t0 = tsc();
            let r = self.wins[i].r;
            let (bw, bh) = (r.w as usize, r.h as usize);
            let old = self.wins[i].body.as_ref().filter(|b| (b.w, b.h) == (bw, bh)).map(|b| b.px.clone());
            self.render_body(i);
            let t1 = tsc();
            let body = self.wins[i].body.as_ref().unwrap();
            let had = old.is_some();
            if let Some((cw, ch)) = self.comp.body_changed(old.as_deref(), body, r.x as i32, r.y as i32) {
                // The first content change, and each one of a program's window (they are few, and tests check them).
                if had && (self.comp.body_diffs == 1 || matches!(self.wins[i].app, App::Client(_))) {
                    self.trace.push(format!("compose: {} body changed in {}x{} of {}x{}", self.wins[i].app.name(), cw, ch, bw, bh));
                }
            }
            if self.redrawn.len() < 6 { self.redrawn.push(format!("{} {}+{}", self.wins[i].app.name(), (t1 - t0) / 1_000_000, (tsc() - t1) / 1_000_000)); }
        }
        // Nothing changed anywhere and nothing else asked for composition: the frame stays as it is.
        if any { self.comp.drop_compose_if_undamaged(); }
    }

    /// Something changed whose extent is not tracked: recompose, and present the whole screen.
    #[track_caller]
    fn dirty_all(&mut self) { self.comp.recompose_all(); }

    /// A change confined to `r`: recompose, and present only `r`.
    fn dirty_region(&mut self, r: Region) { self.comp.recompose(r); }
    /// Presents a rectangle of the screen again (an overlay drawn over the composed picture changed there).
    fn present_rect(&mut self, r: Rect) {
        self.comp.present(self.on_screen(r));
    }
    /// The same for something that may be on any output, or on several.
    fn present_anywhere(&mut self, r: Rect) { self.comp.present(self.anywhere(r)); }
    fn anywhere(&self, r: Rect) -> Region {
        let (x0, y0, x1, y1) = (r.x as i32, r.y as i32, libm::ceilf(r.x + r.w) as i32, libm::ceilf(r.y + r.h) as i32);
        desk_region(self.comp.fold, x0.max(self.bounds().0), y0.max(self.bounds().1), x1, y1.max(0))
    }
    /// The Find panel with its shadow.
    fn find_extent(w: f32) -> Rect {
        let (px, py, pw, ph) = chrome::find_rect(w, chrome::FIND_ROWS);
        Rect::new(px - 64.0, py - 48.0, pw + 128.0, ph + 128.0)
    }
    /// What lies over the windows (the bar, the shelf, panels, questions, the sign-in screen) is laid out from the left and,
    /// where the language runs from the right, drawn from there on the primary output: how wide that is, or 0.
    fn over(&self) -> usize { if self.locale.rtl { self.w } else { 0 } }
    /// Where a point of the screen is for what lies over the windows.
    fn over_x(&self, x: f32) -> f32 { if self.locale.rtl { other_side(self.w as f32, x) } else { x } }
    fn over_at(&self) -> (f32, f32) { (self.over_x(self.cursor.0 as f32), self.cursor.1 as f32) }
    /// And the other way: where on the screen something of it is.
    fn over_place(&self, r: Rect) -> Rect { if self.locale.rtl { Rect::new(self.w as f32 - r.x - r.w, r.y, r.w, r.h) } else { r } }
    /// The same for what it tells the screen reader.
    fn over_node(&self, mut n: crate::a11y::Node) -> crate::a11y::Node {
        if self.locale.rtl {
            n.bounds = self.over_place(n.bounds);
            n.children = core::mem::take(&mut n.children).into_iter().map(|c| self.over_node(c)).collect();
        }
        n
    }
    /// An arrow key in it: Left goes on where it runs from the right.
    fn over_key(&self, k: Key) -> Key { k.read(self.locale.rtl) }
    /// The pixels of the primary output that `r`, a part of what lies over the windows, touches.
    fn on_screen(&self, r: Rect) -> Region { self.pixels(self.over_place(r)) }
    /// The pixels of the primary output in `r`.
    fn pixels(&self, r: Rect) -> Region {
        Region::from_i32(r.x.max(0.0) as i32, r.y.max(0.0) as i32, (libm::ceilf(r.x + r.w) as i32).min(self.w as i32), (libm::ceilf(r.y + r.h) as i32).min(self.h as i32))
    }

    /// Opens (with a fresh scan) or closes the Wi-Fi menu.
    fn set_wifi(&mut self, open: bool, p: &mut dyn Provider) {
        if open == self.wifi.is_some() { return; }
        let ext = wifimenu::panel_extent(self.w as f32);
        self.present_rect(ext);
        if open {
            if self.centre.open { self.set_centre(false); }
            self.set_sound(false);
            let m = WifiMenu::new(&p.wifi_networks());
            self.trace.push(format!("wifi menu: open, {} network(s){}", m.nets.len(), m.connected().map(|i| format!(", connected to '{}'", m.nets[i].ssid)).unwrap_or_default()));
            self.wifi = Some(m);
        } else {
            self.wifi = None;
            self.trace.push(String::from("wifi menu: closed"));
        }
        self.present_rect(ext);
    }

    /// The list again (after a join or leave), with a line under it.
    fn wifi_refresh(&mut self, msg: String, p: &mut dyn Provider) {
        let mut m = WifiMenu::new(&p.wifi_networks());
        m.msg = msg;
        // What the menu just learned shows on the bar at once (the kernel's own check comes every few seconds).
        self.set_net(m.nets.iter().find(|n| n.connected).map_or(0, |n| n.bars()));
        self.wifi = Some(m);
        self.present_rect(wifimenu::panel_extent(self.w as f32));
    }

    fn wifi_disconnect(&mut self, p: &mut dyn Provider) {
        let was = p.wifi_leave();
        self.trace.push(format!("wifi menu: disconnect ({})", if was { "left the network" } else { "was not connected" }));
        self.wifi_refresh(String::from(tr("Disconnected")), p);
    }

    /// A click on network `i`: joins it, or asks for its passphrase first (WPA2, not remembered).
    fn wifi_pick(&mut self, i: usize, p: &mut dyn Provider) {
        let Some(m) = self.wifi.as_mut() else { return };
        let Some(n) = m.nets.get(i).cloned() else { return };
        if n.connected { return; }
        if n.secure && !n.known && m.asking != Some(i) {
            m.asking = Some(i);
            m.clear_pass();
            m.msg = String::from(tr("Type the passphrase, then press Enter"));
            self.trace.push(format!("wifi menu: asking for the passphrase of '{}'", n.ssid));
            self.present_rect(wifimenu::panel_extent(self.w as f32));
            return;
        }
        let pass = core::mem::take(&mut m.pass);
        m.asking = None;
        let r = p.wifi_join(&n.ssid, &pass);
        let mut bytes = pass.into_bytes();
        bytes.iter_mut().for_each(|b| *b = 0);
        match r {
            Ok(_) => { self.trace.push(format!("wifi menu: joined '{}'", n.ssid)); self.wifi_refresh(format!("Connected to {}", n.ssid), p); }
            Err(e) => { self.trace.push(format!("wifi menu: could not join '{}': {}", n.ssid, e)); self.wifi_refresh(e, p); }
        }
    }

    /// Keys while the menu is open: the passphrase field takes text; Escape steps back.
    fn wifi_key(&mut self, k: Key, p: &mut dyn Provider) -> Redraw {
        let Some(m) = self.wifi.as_mut() else { return Redraw::None };
        let ext = wifimenu::panel_extent(self.w as f32);
        match (k, m.asking) {
            (Key::Escape, Some(_)) => { m.asking = None; m.clear_pass(); m.msg.clear(); }
            (Key::Escape, None) => { self.set_wifi(false, p); return Redraw::Full; }
            (Key::Enter, Some(i)) => { self.wifi_pick(i, p); return Redraw::Full; }
            (Key::Char(c), Some(_)) => { if m.pass.chars().count() < 63 && !c.is_control() { m.pass.push(c); } }
            (Key::Backspace, Some(_)) => { m.pass.pop(); }
            (Key::Up, None) => { m.sel = m.sel.saturating_sub(1); }
            (Key::Down, None) => { m.sel = (m.sel + 1).min(m.stops().saturating_sub(1)); }
            (Key::Enter, None) if m.sel == m.nets.len() && m.connected().is_some() => { self.wifi_disconnect(p); return Redraw::Full; }
            (Key::Enter, None) => { let i = m.sel; self.wifi_pick(i, p); return Redraw::Full; }
            (_, Some(_)) => return Redraw::None,
            _ => return Redraw::None,
        }
        self.present_rect(ext);
        Redraw::Full
    }

    /// Ctrl+P or the Print button: the sheet for the file chosen in Files, or the one open in Notes.
    fn open_sheet(&mut self, p: &mut dyn Provider) -> Redraw {
        let path = match self.focused() {
            Some(App::Files) => self.files.printable().map(|i| Self::join(&self.files.path, &i.name)),
            Some(App::Notes) if !self.notes.path.is_empty() => Some(self.notes.path.clone()),
            _ => None,
        };
        path.map_or(Redraw::None, |path| self.sheet_for(&path, p))
    }

    fn sheet_for(&mut self, path: &str, p: &mut dyn Provider) -> Redraw {
        if self.wifi.is_some() { self.set_wifi(false, p); }
        self.set_sound(false);
        if self.centre.open { self.set_centre(false); }
        let s = PrintSheet::new(path, p.printers());
        self.trace.push(format!("print sheet: open for {}, {} printer(s)", s.name(), s.printers.len()));
        self.sheet = Some(s);
        self.present_rect(printsheet::extent(self.w as f32, self.h as f32));
        Redraw::Full
    }

    fn close_sheet(&mut self) -> Redraw {
        if self.sheet.take().is_some() {
            self.trace.push(String::from("print sheet: closed"));
            self.present_rect(printsheet::extent(self.w as f32, self.h as f32));
        }
        Redraw::Full
    }

    /// A printer that has not said what it can do is asked; the sheet shows it when it has.
    fn sheet_tick(&mut self, now: u64, p: &mut dyn Provider) -> bool {
        let Some(s) = self.sheet.as_mut() else { return false };
        if !s.asks() || now < s.look { return false; }
        s.look = now + 300;
        let name = s.chosen().map(|r| r.name.clone()).unwrap_or_default();
        match &s.asked {
            Some((n, at)) if *n == name => if now > at + 12_000 { return false; },
            _ => { let _ = p.printer_do(&format!("check {}", name)); s.asked = Some((name, now)); return false; }
        }
        if !s.reread(p.printers()) { return false; }
        self.trace.push(format!("print sheet: {} can: {}", s.chosen().map_or("", |r| r.name.as_str()), s.can().map_or(String::from("nothing it said"), |c| c.text())));
        self.present_rect(printsheet::extent(self.w as f32, self.h as f32));
        true
    }

    /// Hands the file to the chosen printer; a refusal stays in the sheet.
    fn sheet_print(&mut self, p: &mut dyn Provider) -> Redraw {
        let Some(s) = self.sheet.as_mut() else { return Redraw::None };
        let Some(printer) = s.chosen().map(|r| r.name.clone()) else { return Redraw::None };
        let result = s.options().map_err(String::from).and_then(|o| { let how = o.text(); p.print_file(&s.path, &printer, &how).map(|_| how) });
        match result {
            Ok(how) => {
                let name = String::from(s.name());
                self.trace.push(format!("print sheet: {} sent to '{}'{}{}", name, printer, if how.is_empty() { "" } else { ": " }, how));
                self.close_sheet();
                self.news("Printing", &intl::news::on(&crate::theme::locale(), &name, &printer), false, Vec::new());
            }
            Err(e) => {
                self.trace.push(format!("print sheet: refused: {}", e));
                s.msg = e;
                self.present_rect(printsheet::extent(self.w as f32, self.h as f32));
            }
        }
        Redraw::Full
    }

    /// While the sheet is up it takes every event; nothing reaches the windows behind it.
    fn sheet_event(&mut self, ev: Event, p: &mut dyn Provider) -> Redraw {
        let (w, h) = (self.w as f32, self.h as f32);
        match ev {
            Event::Pointer { x, y } => { self.cursor = self.onto_outputs(x, y); return Redraw::Cursor; }
            Event::Button(down) => {
                if down == self.button { return Redraw::None; }
                self.button = down;
                if !down { return Redraw::None; }
                let (x, y) = self.over_at();
                let Some(s) = self.sheet.as_mut() else { return Redraw::None };
                match printsheet::hit(w, h, s, x, y) {
                    Some(printsheet::Hit::Row(i)) => { s.choose(i); s.at = printsheet::At::Printers; }
                    Some(printsheet::Hit::Cell(at, by)) => {
                        if !s.has(at) { return Redraw::None; }
                        s.at = at;
                        s.turn(at, by);
                    }
                    Some(printsheet::Hit::Print) => return self.sheet_print(p),
                    Some(printsheet::Hit::Panel) => return Redraw::None,
                    Some(printsheet::Hit::Cancel) | None => return self.close_sheet(),
                }
            }
            Event::Held(_) | Event::With { .. } | Event::Menu => return Redraw::None,
            Event::Wheel(n) => { let Some(s) = self.sheet.as_mut() else { return Redraw::None }; s.step(n.clamp(-100, 100) as isize); }
            Event::Key(Key::Lock) => { self.lock("Super+L", p); return Redraw::Full; }
            Event::Key(k) => {
                let k = self.over_key(k);
                let Some(s) = self.sheet.as_mut() else { return Redraw::None };
                match k {
                    Key::Escape => return self.close_sheet(),
                    Key::Enter if s.at == At::Cancel => return self.close_sheet(),
                    Key::Enter => return self.sheet_print(p),
                    Key::Tab => s.go(false),
                    Key::BackTab => s.go(true),
                    _ => match (s.at, k) {
                        (At::Printers, Key::Up) => s.step(-1),
                        (At::Printers, Key::Down) => s.step(1),
                        (At::Printers, Key::Home) => s.choose(0),
                        (At::Printers, Key::End) => s.choose(usize::MAX),
                        (At::Cancel, Key::Char(' ')) => return self.close_sheet(),
                        (At::Print, Key::Char(' ')) => return self.sheet_print(p),
                        (At::Pages, Key::Char(c)) => if !s.letter(c) { return Redraw::None; },
                        (At::Pages, Key::Backspace) => { s.pages.pop(); s.msg.clear(); }
                        // Up is more copies, and the next of the others.
                        (at, Key::Up | Key::Right | Key::Char(' ')) => if !s.turn(at, 1) { return Redraw::None; },
                        (at, Key::Down | Key::Left) => if !s.turn(at, -1) { return Redraw::None; },
                        _ => return Redraw::None,
                    },
                }
            }
        }
        self.present_rect(printsheet::extent(w, h));
        Redraw::Full
    }

    /// The switcher's area for its current windows (nothing when it is hidden).
    fn switcher_extent(&self) -> Option<Rect> {
        self.switcher.as_ref().map(|(o, _, _)| centre::switcher_extent(self.w as f32, self.h as f32, o.len()))
    }
    fn hide_switcher(&mut self) {
        if let Some(r) = self.switcher_extent() { self.present_rect(r); }
        self.switcher = None;
    }

    /// Desktop commands typed in the Terminal: the notification centre and the clipboard. None: not one of them.
    fn desktop_command(&mut self, line: &str, p: &mut dyn Provider) -> Option<Vec<String>> {
        let w: Vec<&str> = line.split_whitespace().collect();
        let dim = crate::provider::style::DIM;
        match w.as_slice() {
            ["notifications"] => Some(self.centre.lines()),
            ["notifications", "clear"] => { self.centre.clear(); if self.centre.open { self.present_rect(centre::panel_extent(self.w as f32)); } Some(vec![String::from("notifications cleared")]) }
            ["notifications", "dnd", v @ ("on" | "off")] => { self.set_dnd(*v == "on"); Some(vec![format!("do not disturb {} (warnings still show)", v)]) }
            ["notifications", "open"] => { self.set_centre(true); Some(Vec::new()) }
            ["notifications", "sound", v @ ("on" | "off")] => { self.set_bell(*v == "on", p); Some(vec![format!("a sound with notifications: {}", v)]) }
            ["notifications", "press", n] => Some(self.notices_press(n, "1", p).err().map(String::from).into_iter().collect()),
            ["notifications", "press", n, b] => Some(self.notices_press(n, b, p).err().map(String::from).into_iter().collect()),
            ["notifications", "reopen"] => match self.centre.latest_reopen().map(|i| self.centre.notes[i].key) {
                Some(key) => { self.do_about(key, Some(0), p); Some(Vec::new()) }
                None => Some(vec![format!("{}nothing to reopen", dim)]),
            },
            ["notifications", ..] => Some(vec![String::from("usage: notifications [clear | dnd on|off | sound on|off | open | press <n> [<button>] | reopen]")]),
            ["clipboard"] => Some(vec![if self.clipboard.is_empty() { format!("clipboard: empty  {}(emptied on lock and after {} min)", dim, CLIP_TTL_MS / 60_000) } else {
                // How much and from where, never what: it is the person's.
                let age = self.now.saturating_sub(self.clip_at) / 1000;
                format!("clipboard: {} character(s) from \"{}\", {} s ago  {}(emptied on lock and after {} min)", self.clipboard.chars().count(), self.clip_from, age, dim, CLIP_TTL_MS / 60_000)
            }]),
            ["clipboard", "clear"] => { self.clipboard.clear(); self.trace.push(String::from("clipboard: emptied (by request)")); Some(vec![String::from("clipboard emptied")]) }
            ["clipboard", ..] => Some(vec![String::from("usage: clipboard [clear]")]),
            _ => None,
        }
    }

    /// After an entry point: a full redraw that recorded no damage of its own changed something untracked
    /// (an overlay, the lock screen, the Find panel), so the whole screen is damaged.
    fn settle(&mut self, marks: u32, r: Redraw) -> Redraw {
        self.comp.settle(marks, r == Redraw::Full);
        r
    }

    /// What changed since the last call: rectangles to present, or the whole screen; none when the last frame looks like the one before.
    pub fn take_damage(&mut self) -> Vec<Region> { self.comp.take_damage() }
    /// The frame to present.
    pub fn back(&self) -> &Canvas { &self.comp.back }

    /// Width of the canvas: the primary output and, right of it, every extended one.
    pub fn total_w(&self) -> usize { self.w + self.parts.iter().map(|p| p.w as usize).sum::<usize>() }

    /// The desktop's bounds: the box around every output, (x0, y0, x1, y1).
    pub fn bounds(&self) -> (i32, i32, i32, i32) {
        self.parts.iter().fold((0, 0, self.w as i32, self.h as i32), |b, p| (b.0.min(p.ex), b.1.min(p.ey), b.2.max(p.ex + p.w), b.3.max(p.ey + p.h)))
    }

    /// Desktop x the pointer and windows may reach: from `.0` up to (not including) `.1`.
    pub fn x_range(&self) -> (i32, i32) { let b = self.bounds(); (b.0, b.2) }

    /// A desktop point moved onto the nearest output.
    pub fn onto_outputs(&self, x: i32, y: i32) -> (i32, i32) { clamp_to_parts(x, y, self.w as i32, self.h as i32, &self.parts) }

    /// Where the first extended output stands.
    pub fn extended_side(&self) -> Side { self.outs.first().map_or(Side::Right, |o| o.side) }
    /// Whether the first extended output is left of the primary one.
    pub fn extended_left(&self) -> bool { self.extended_side() == Side::Left }

    /// Size of the first extended output (0 x 0: none).
    pub fn extended(&self) -> (usize, usize) { self.outs.first().map_or((0, 0), |o| (o.w, o.h)) }
    /// The extended outputs, as set.
    pub fn outputs(&self) -> &[Out] { &self.outs }
    /// Their desktop rectangles and canvas columns.
    pub fn output_parts(&self) -> &[Part] { &self.parts }

    /// Adds an extended output `w2` x `h2` on `side` of the primary one, or (0 x 0) takes them away.
    pub fn set_extended(&mut self, w2: usize, h2: usize, side: Side) {
        let outs: &[Out] = if w2 == 0 || h2 == 0 { &[] } else { &[Out { w: w2, h: h2, side, of: 0, id: 0, along: 0 }] };
        let _ = self.set_outputs(outs);
    }

    /// The scale with these extended outputs (in pixels): the one that was chosen, or what suits the screen, or the largest below
    /// it with which each of them begins and ends where a point does.
    fn scale_for(&self, outs: &[Out]) -> Scale {
        let (pw, ph) = self.screen;
        self.settings.look.scale.unwrap_or(Scale::for_screen(pw, ph, self.screen_mm)).fitting(pw, ph, &Self::edges(self.screen, outs))
    }
    /// How large the picture of the primary output is, in millimetres (none: it does not say). The scale that suits it may be another one.
    pub fn set_screen_size(&mut self, mm: Option<(u16, u16)>) -> Redraw {
        if self.screen_mm == mm { return Redraw::None; }
        self.screen_mm = mm;
        self.scale_again()
    }
    /// The pixels where an output ends and another begins.
    fn edges((pw, ph): (usize, usize), outs: &[Out]) -> Vec<usize> {
        let mut edges = Vec::new();
        if !outs.is_empty() { edges.extend([pw, ph]); }
        for o in outs { edges.extend([o.w, o.h, usize::from(o.along.unsigned_abs())]); }
        edges
    }
    /// The scales the screen has room for.
    pub fn scales(&self) -> Vec<Scale> {
        let (pw, ph) = self.screen;
        let edges = Self::edges(self.screen, &self.outs_px);
        Scale::PERCENT.iter().filter_map(|&p| Scale::from_percent(p)).filter(|s| s.fitting(pw, ph, &edges) == *s).collect()
    }
    /// How large everything is, for the log and the Terminal.
    pub(crate) fn scale_said(&self) -> String {
        let how = match self.settings.look.scale { None => String::from(" (automatic)"), Some(s) if s != self.scale => format!(" (no room for {}%)", s.percent()), _ => String::new() };
        format!("scale {}%{}, {}x{} points on {}x{} pixels", self.scale.percent(), how, self.w, self.h, self.screen.0, self.screen.1)
    }
    pub fn scale(&self) -> Scale { self.scale }
    /// Another scale, in percent, or (none) the one that suits the screen. The windows keep their sizes in points, as far as the
    /// screen has room for them.
    pub fn set_scale(&mut self, percent: Option<u32>) -> Redraw {
        self.settings.look.scale = percent.and_then(Scale::from_percent);
        self.scale_again()
    }
    fn scale_again(&mut self) -> Redraw {
        let was = self.scale;
        let outs = self.outs_px.clone();
        // (These outputs were placed before; in other points they still are.)
        let _ = self.set_outputs(&outs);
        self.trace.push(format!("display: {}", self.scale_said()));
        if self.scale == was { Redraw::None } else { Redraw::Full }
    }
    /// Everything that was drawn is drawn again, with other pixels.
    fn rescale(&mut self, s: Scale) {
        self.settle_motion_now();
        self.fades.cut();
        let (pw, ph) = self.screen;
        (self.scale, self.w, self.h) = (s, s.points(pw), s.points(ph));
        let wall = core::mem::replace(&mut self.wall, Canvas::new(0, 0, 0));
        self.wall = if self.wall_kind == OWN_WALL { wall.with_scale(s) } else { drop(wall); chrome::wallpaper_kind(self.wall_kind, pw, ph, s) };
        for c in self.clients.iter().filter(|c| c.scaled) { self.surface_events.push((c.id, SURF_EV_SCALE, s.percent() as i32, 0)); }
        self.settings.look.thumbs.clear();
        if self.wall_kind == OWN_WALL { self.settings.look.own_thumb = Some(self.thumb(&self.wall)); }
        self.sprite = chrome::cursor_sprite(self.accent, s);
        self.saved = vec![0; self.sprite.w * self.sprite.h];
        (self.lock_bg, self.backdrop, self.lift, self.drag, self.resize, self.view_at) = (None, None, None, None, None, None);
        self.shots.no_pick();
        let (w, h) = (self.w as f32, self.h as f32);
        for win in self.wins.iter_mut() {
            (win.body, win.mask, win.shadow, win.shadow_key, win.dirty) = (None, Vec::new(), Vec::new(), (0, 0, false), true);
            // (A program says itself how large its window is.)
            if !matches!(win.app, App::Client(_)) { (win.r.w, win.r.h) = (win.r.w.min(w - 16.0), win.r.h.min(h - BAR_H - 16.0)); }
        }
    }

    /// Sets the extended outputs (at most `MAX_EXT`; their sizes are in pixels), each on a side of the primary or of an earlier one. The
    /// compositor and the wallpaper grow to hold them; windows on an output that moves move with it, windows
    /// left where no output is any more come back onto one, and so does the pointer. A layout in which an
    /// output would overlap another, or stand beside one that comes later, is refused (nothing changes).
    pub fn set_outputs(&mut self, outs: &[Out]) -> Result<(), String> {
        let px: Vec<Out> = outs.iter().filter(|o| o.w > 0 && o.h > 0).map(|o| Out { h: o.h.min(self.screen.1), ..*o }).collect();
        if px.len() > MAX_EXT { return Err(format!("at most {} extended outputs", MAX_EXT)); }
        let s = self.scale_for(&px);
        let outs: Vec<Out> = px.iter().map(|o| Out { w: s.points(o.w), h: s.points(o.h), along: s.point(i32::from(o.along)) as i16, ..*o }).collect();
        let parts = place_outputs(s.points(self.screen.0), s.points(self.screen.1), &outs)?;
        let (other, had) = (s != self.scale, !self.parts.is_empty());
        if outs == self.outs && !other { return Ok(()); }
        self.outs_px = px;
        let pointer = self.cursor_px();
        let whole: Vec<bool> = self.wins.iter().map(|w| { let a = self.room(w.r).1; w.r.x >= a.x && w.r.y >= a.y && w.r.x + w.r.w <= a.x + a.w && w.r.y + w.r.h <= a.y + a.h }).collect();
        if other { self.rescale(s); }
        // Windows on an extended output stay on it when it moves: they keep their place relative to its origin.
        let before: Vec<(f32, f32)> = self.wins.iter().map(|w| (w.r.x, w.r.y)).collect();
        let (w, h) = (self.w as i32, self.h as i32);
        for win in self.wins.iter_mut() {
            let (cx, cy) = ((win.r.x + win.r.w / 2.0) as i32, (win.r.y + 12.0) as i32);
            if cx >= 0 && cx < w && cy >= 0 && cy < h { continue; }
            if let Some(k) = self.parts.iter().position(|p| p.reaches(cx, cy, cx + 1, cy + 1)) {
                let id = self.outs.get(k).map_or(0, |o| o.id);
                let to = if id == 0 { Some(k) } else { outs.iter().position(|o| o.id == id) };
                if let Some(n) = to.and_then(|t| parts.get(t)) {
                    win.r.x += (n.ex - self.parts[k].ex) as f32;
                    win.r.y += (n.ey - self.parts[k].ey) as f32;
                }
            }
        }
        self.outs = outs;
        self.parts = parts;
        // A menu may have been open there.
        self.menu = None;
        let verify = self.comp.verify;
        let wide = self.screen.0 + self.outs_px.iter().map(|o| o.w).sum::<usize>();
        self.comp = Compositor::of_pixels(wide, self.screen.1, s);
        self.comp.verify = verify;
        self.comp.fold = Fold::of(w, h, &self.parts).filter(|f| !f.flat());
        self.make_wall_full();
        self.apply_fx();
        self.windows_onto_screens();
        // With everything larger there is less room: all of a window is there again, if it was.
        if other {
            for i in 0..self.wins.len() {
                let r = self.wins[i].r;
                if whole.get(i) != Some(&true) { continue; }
                let to = self.whole(r, self.room(r).0);
                self.wins[i].r = if matches!(self.wins[i].app, App::Client(_)) { Rect::new(to.x, to.y, r.w, r.h) } else { to };
            }
        }
        if self.parts.is_empty() {
            if had { self.trace.push(format!("wm: extended display gone; desktop is {}x{}", self.w, self.h)); }
        } else {
            let (x0, y0, x1, y1) = self.bounds();
            let (bw, bh) = ((x1 - x0) as usize, (y1 - y0) as usize);
            let o = self.outs[0];
            let (w2, h2) = (o.w, o.h);
            if self.outs.len() == 1 && o.along == 0 {
                match o.side {
                    Side::Left => self.trace.push(format!("wm: desktop extended to {}x{} (second output {}x{} left of the primary, x={}..0)", bw, bh, w2, h2, -(w2 as i32))),
                    Side::Right => self.trace.push(format!("wm: desktop extended to {}x{} (second output {}x{} at x={})", bw, bh, w2, h2, self.w)),
                    Side::Above => self.trace.push(format!("wm: desktop extended to {}x{} (second output {}x{} above the primary, y={}..0)", bw, bh, w2, h2, -(h2 as i32))),
                    Side::Below => self.trace.push(format!("wm: desktop extended to {}x{} (second output {}x{} below the primary, y={}..{})", bw, bh, w2, h2, self.h, self.h + h2)),
                }
            } else {
                let list: Vec<String> = self.outs.iter().zip(&self.parts).map(|(o, p)| format!("{}x{} {} {} at {},{}", o.w, o.h, o.side.words(),
                    if o.of == 0 { String::from("the primary") } else { format!("output {}", o.of) }, p.ex, p.ey)).collect();
                self.trace.push(format!("wm: desktop extended to {}x{} ({} extended output{}: {})", bw, bh, self.outs.len(), if self.outs.len() == 1 { "" } else { "s" }, list.join("; ")));
            }
        }
        if other { self.cursor = self.cursor_from_px(pointer.0, pointer.1); }
        let at = self.onto_outputs(self.cursor.0, self.cursor.1);
        if at != self.cursor { (self.cursor, self.fine) = (at, (0, 0)); }
        for win in self.wins.iter_mut() { win.placed = None; }
        // Windows moved to stay on an output (logged as a move by the user is).
        for (i, (x0, y0)) in before.into_iter().enumerate() {
            let r = self.wins[i].r;
            if (r.x, r.y) != (x0, y0) { self.trace.push(format!("wm: moved {} to {},{}", self.wins[i].app.name(), r.x as i32, r.y as i32)); }
        }
        self.saved_at = None;
        self.comp.recompose_all();
        Ok(())
    }

    /// Windows that are nowhere to be seen, or cannot be reached with the pointer, come back onto a screen.
    fn windows_onto_screens(&mut self) {
        let (w, h) = (self.w as i32, self.h as i32);
        if self.parts.is_empty() {
            let (wf, hf) = (self.w as f32, self.h as f32);
            for win in self.wins.iter_mut() {
                if win.r.x + 80.0 > wf { win.r.x = (wf - win.r.w).max(0.0); }
                if win.r.x + win.r.w < 80.0 { win.r.x = 0.0; }
                if win.r.y < BAR_H + 4.0 { win.r.y = BAR_H + 4.0; }
                if win.r.y + 60.0 > hf { win.r.y = (hf - win.r.h).max(BAR_H + 4.0); }
            }
        } else {
            let (x0, _, x1, y1) = self.bounds();
            let top = self.top_limit();
            for win in self.wins.iter_mut() {
                if win.r.x + 80.0 > x1 as f32 { win.r.x = (x1 as f32 - win.r.w).max(x0 as f32); }
                if win.r.x + win.r.w < x0 as f32 + 80.0 { win.r.x = x0 as f32; }
                if win.r.y < top { win.r.y = top; }
                if win.r.y + 60.0 > y1 as f32 { win.r.y = (y1 as f32 - win.r.h).max(top); }
            }
            // A window whose title bar is on no output (the gaps of an L-shaped desktop) goes onto the nearest one.
            let parts = self.parts.clone();
            for win in self.wins.iter_mut() {
                let (cx, cy) = ((win.r.x + win.r.w / 2.0) as i32, (win.r.y + 12.0) as i32);
                let (nx, ny) = clamp_to_parts(cx, cy, w, h, &parts);
                win.r.x += (nx - cx) as f32;
                win.r.y += (ny - cy) as f32;
            }
        }
    }

    /// Test images: check composition and damage (see `compositor.rs`).
    pub fn set_verify(&mut self, on: bool) { self.comp.verify = on; }

    /// A new window for another program's surface `id` of `w` x `h` pixels. Returns the address of its pixel
    /// buffer (which the kernel copies commits into), or None past the limits.
    pub fn surface_new(&mut self, id: u32, w: usize, h: usize, title: &str) -> Option<u64> { self.surface_from("", id, w, h, title) }

    /// The same for a program of the app package `prog`, which can be started again by that name.
    pub fn surface_from(&mut self, prog: &str, id: u32, w: usize, h: usize, title: &str) -> Option<u64> {
        if self.all_clients().count() >= SURF_MAX || w == 0 || h == 0 || w > SURF_MAX_SIDE as usize || h > SURF_MAX_SIDE as usize { return None; }
        if self.all_clients().any(|c| c.id == id) { return None; }
        let slot = (0..SURF_MAX as u8).find(|s| !self.all_clients().any(|c| c.slot == *s))?;
        let title = clean_title(title);
        let px = self.client_pixels(None, w * h, 0x00F4_F4F4)?;
        let addr = px.as_ptr() as u64;
        self.clients.push(Client { slot, id, title: title.clone(), w, h, px, commits: 0, scale: Scale::ONE, scaled: false, access: Vec::new(), limits: None, asked: None, overdue: Vec::new(), late: None, prog: String::from(prog), doc: String::new(), again: None, menus: Vec::new(), menus_n: 0 });
        let app = App::Client(slot);
        let r = self.default_rect(app);
        let before = self.wins.iter().rposition(|w| !w.min);
        self.wins.push(Win { desk: self.desk, ..Win::new(app, r) });
        self.trace.push(format!("wm: open app window \"{}\" {}x{} at {},{} (surface {})", title, w, h, r.x, r.y + TITLE_H, id));
        // The new window with its shadow, the shadow of the window that had the focus, and the bar.
        self.dirty_region(self.win_extent(self.wins.len() - 1));
        if let Some(b) = before { self.dirty_region(self.win_extent(b)); }
        self.dirty_region(Region::new(0, 0, self.w as u32, BAR_H as u32));
        self.move_window(motion::Way::Open, self.wins.len() - 1);
        self.again_opened(app, prog);
        self.shelf_started(prog);
        Some(addr)
    }

    /// A picture of `n` pixels for a program's window (in place of the one that `id` has), if there is room for it.
    fn client_pixels(&self, id: Option<u32>, n: usize, c: Color) -> Option<Vec<u32>> {
        let others: usize = self.all_clients().filter(|c| Some(c.id) != id).map(|c| c.px.len()).sum();
        if others + n > self.client_room { return None; }
        let mut px = Vec::new();
        px.try_reserve_exact(n).ok()?;
        px.resize(n, c);
        Some(px)
    }

    /// Surface `id` is drawn with so many percent of the pixels it has points across (0: as suits the screen) from now on, a new
    /// generation: the address of its new buffer, and the percentage it has. That is less than what was asked for where the screen
    /// has no such small pixels, or there is no memory for them. None: no such surface, or a scale there is not (nothing changes).
    pub fn surface_scale(&mut self, id: u32, percent: u32) -> Option<(u64, u32)> {
        let want = if percent == 0 { self.scale } else { Scale::from_percent(percent)?.min(self.scale) };
        let k = self.clients.iter().position(|c| c.id == id)?;
        self.clients[k].scaled = true;
        let (w, h, was) = (self.clients[k].w, self.clients[k].h, self.clients[k].scale);
        for s in Scale::PERCENT.iter().rev().filter_map(|&p| Scale::from_percent(p)).filter(|s| *s <= want) {
            if s == was { break; }
            let (pw, ph) = (s.px(w), s.px(h));
            let Some(px) = self.client_pixels(Some(id), pw * ph, 0) else { continue };
            let c = &mut self.clients[k];
            // What the window shows until the program draws it again.
            let mut cv = Canvas::new(0, 0, 0);
            cv.px = px;
            cv.sized(pw, ph);
            cv.stretch(&c.px, (was.px(w), was.px(h)), (0, 0, pw, ph), None);
            (c.px, c.scale) = (cv.px, s);
            break;
        }
        let c = &self.clients[k];
        let (addr, slot, percent) = (c.px.as_ptr() as u64, c.slot, c.scale.percent());
        self.mark(App::Client(slot));
        Some((addr, percent))
    }

    /// Surface `id` has new pixels in its buffer: its window is drawn again, and only what changed is damaged.
    pub fn surface_commit(&mut self, id: u32) -> Redraw {
        let Some(c) = self.clients.iter_mut().find(|c| c.id == id) else { return Redraw::None };
        c.commits += 1;
        let (slot, n, title) = (c.slot, c.commits, c.title.clone());
        self.notes_may_change();
        if n == 1 { self.trace.push(format!("surface: \"{}\" first commit", title)); }
        self.mark(App::Client(slot));
        Redraw::Full
    }

    /// Surface `id` takes a new size (a new generation, see `surfspec`): a cleared buffer of `w` x `h` pixels,
    /// whose address is returned, and its window follows, keeping its place. None: no such surface, or a size
    /// out of range (nothing changes).
    pub fn surface_resize(&mut self, id: u32, w: usize, h: usize) -> Option<u64> {
        if !crate::surfspec::size_ok(w as u32, h as u32) { return None; }
        let blank = self.pal().surface & 0x00FF_FFFF;
        let s = self.clients.iter().find(|c| c.id == id)?.scale;
        let mut px = self.client_pixels(Some(id), s.px(w) * s.px(h), blank)?;
        let c = self.clients.iter_mut().find(|c| c.id == id)?;
        // What the window shows until the program draws it again.
        let (pw, was) = (s.px(w), s.px(c.w));
        let cols = pw.min(was);
        for y in 0..s.px(h.min(c.h)) { px[y * pw..y * pw + cols].copy_from_slice(&c.px[y * was..y * was + cols]); }
        // An answer to an older question says nothing about the last one, which it gets to next: its time begins anew.
        let old = c.overdue.iter().position(|&s| s == (w, h));
        if let Some(k) = old { c.overdue.drain(..=k); if let Some(a) = &mut c.asked { a.2 = self.now; } }
        let asked = old.is_some() || c.asked.take().is_some_and(|(aw, ah, _)| (aw, ah) == (w, h));
        let late = c.late.take().filter(|l| l.0 == (w, h));
        c.w = w; c.h = h;
        c.px = px;
        let (addr, slot, title) = (c.px.as_ptr() as u64, c.slot, c.title.clone());
        let app = App::Client(slot);
        if asked || self.resize.is_some_and(|r| r.0 == app) {
            // As the person wanted: the window stays as it is. It may have gone on to another size meanwhile.
            if let Some(i) = self.idx(app) { self.wins[i].dirty = true; self.dirty_region(self.win_extent(i)); }
            self.ask_size(slot);
            return Some(addr);
        }
        if let Some(i) = self.idx(app) {
            let before = self.win_extent(i);
            let r = self.wins[i].r;
            (self.wins[i].r, self.wins[i].placed) = match late {
                // The answer to what the person wanted, after all. If they moved it since, it stays where it is.
                Some((_, there, placed, back)) if back == r => (there, placed),
                _ => (Rect::new(r.x, r.y, w as f32, h as f32 + TITLE_H).snap(), None),
            };
            // The old and the new extent are damaged; the body is drawn again at its new size.
            self.dirty_region(before);
            self.dirty_region(self.win_extent(i));
            self.wins[i].dirty = true;
        }
        self.trace.push(format!("wm: app window \"{}\" resized to {}x{} (surface {})", title, w, h, id));
        Some(addr)
    }

    /// The least and the most the person may make the content of surface `id` (ABI 1.31); all 0: its size is fixed.
    pub fn surface_limits(&mut self, id: u32, min: (u32, u32), max: (u32, u32)) -> String {
        let Some(c) = self.clients.iter_mut().find(|c| c.id == id) else { return err(Errno::NoEnt, "no such surface") };
        let of = |(w, h): (u32, u32)| (w as usize, h as usize);
        c.limits = if (min, max) == ((0, 0), (0, 0)) { None } else {
            let ok = crate::surfspec::size_ok(min.0, min.1) && crate::surfspec::size_ok(max.0, max.1) && min.0 <= max.0 && min.1 <= max.1;
            if !ok { return err(Errno::Inval, "the least size, then the most, 1 to 1024 pixels a side"); }
            // Room for the title bar's buttons.
            Some((of((min.0.max(CLIENT_MIN.0).min(max.0), min.1.max(CLIENT_MIN.1).min(max.1))), of(max)))
        };
        self.again_sized(id);
        String::from("ok")
    }

    /// The file that shows in the window of surface `id`, or none (ABI 1.42).
    pub fn surface_document(&mut self, id: u32, path: &str) -> String {
        let Some(c) = self.clients.iter_mut().find(|c| c.id == id) else { return err(Errno::NoEnt, "no such surface") };
        c.doc = String::from(path);
        String::from("ok")
    }

    /// A new title for the window of surface `id` (ABI 1.31).
    pub fn surface_title(&mut self, id: u32, title: &str) -> (String, Redraw) {
        let Some(c) = self.clients.iter_mut().find(|c| c.id == id) else { return (err(Errno::NoEnt, "no such surface"), Redraw::None) };
        let title = clean_title(title);
        if c.title == title { return (String::from("ok"), Redraw::None); }
        c.title = title;
        let slot = c.slot;
        self.mark(App::Client(slot));
        // The bar shows the name of the window in front.
        self.dirty_region(Region::new(0, 0, self.w as u32, BAR_H as u32));
        if self.announce() { self.dirty_all(); }
        (String::from("ok"), Redraw::Full)
    }

    /// The least and the most a window may be made, title bar included. None: its size is fixed.
    fn size_range(&self, app: App) -> Option<((f32, f32), (f32, f32))> {
        if app == App::Settings { return Some((sysui::SETTINGS_LEAST, (f32::MAX, f32::MAX))); }
        let App::Client(slot) = app else { return Some(((MIN_W, MIN_H), (f32::MAX, f32::MAX))) };
        let ((w0, h0), (w1, h1)) = self.clients.iter().find(|c| c.slot == slot)?.limits?;
        Some(((w0 as f32, h0 as f32 + TITLE_H), (w1 as f32, h1 as f32 + TITLE_H)))
    }

    /// Asks a program to fill its window, whose size the person changed: one size at a time, the last one when the
    /// one before it was answered.
    fn ask_size(&mut self, slot: u8) {
        let Some(i) = self.idx(App::Client(slot)) else { return };
        let (w, h) = (self.wins[i].r.w as usize, (self.wins[i].r.h - TITLE_H) as usize);
        let now = self.now;
        let Some(c) = self.clients.iter_mut().find(|c| c.slot == slot) else { return };
        if c.asked.is_some() || (w, h) == (c.w, c.h) { return; }
        (c.asked, c.late) = (Some((w, h, now)), None);
        self.surface_events.push((c.id, SURF_EV_SIZE, (w | h << 16) as i32, 0));
    }

    /// Programs that did not take the size they were asked for: their windows go back to the size they have. True
    /// if one did.
    fn unanswered_sizes(&mut self) -> bool {
        let now = self.now;
        let late: Vec<(u8, usize, usize, (usize, usize))> = self.clients.iter_mut().filter_map(|c| {
            let a = c.asked.take_if(|a| now >= a.2 + SURF_SIZE_WAIT_MS)?;
            Some((c.slot, c.w, c.h, (a.0, a.1)))
        }).collect();
        for &(slot, w, h, a) in &late {
            let app = App::Client(slot);
            if self.resize.is_some_and(|r| r.0 == app) {
                // It is slow, and the pointer is somewhere else by now.
                if let Some(c) = self.clients.iter_mut().find(|c| c.slot == slot) { if c.overdue.len() < OVERDUE_MAX { c.overdue.push(a); } }
                self.ask_size(slot);
                continue;
            }
            if let Some(c) = self.clients.iter_mut().find(|c| c.slot == slot) { c.overdue.clear(); }
            let Some(i) = self.idx(app) else { continue };
            self.trace.push(format!("wm: app window {} stays {}x{} (its program took no other size)", slot, w, h));
            let before = self.win_extent(i);
            let r = self.wins[i].r;
            let back = Rect::new(r.x, r.y, w as f32, h as f32 + TITLE_H).snap();
            self.wins[i].r = back;
            let placed = self.wins[i].placed.take();
            if let Some(c) = self.clients.iter_mut().find(|c| c.slot == slot) { c.late = Some((a, r, placed, back)); }
            self.wins[i].dirty = true;
            self.dirty_region(before);
            self.dirty_region(self.win_extent(i));
        }
        !late.is_empty()
    }

    /// The program window with the keyboard focus (none while the screen is locked).
    pub fn focused_client(&self) -> Option<u32> {
        if self.locked.is_some() { return None; }
        let Some(App::Client(slot)) = self.focused() else { return None };
        self.clients.iter().find(|c| c.slot == slot).map(|c| c.id)
    }

    /// Tells program windows that took or lost the keyboard focus (`SURF_EV_FOCUS`); run after each command.
    pub fn focus_events(&mut self) {
        let now = self.focused_client();
        if now == self.focus_client { return; }
        if let Some(old) = self.focus_client.filter(|o| self.clients.iter().any(|c| c.id == *o)) { self.surface_events.push((old, SURF_EV_FOCUS, 0, 0)); }
        if let Some(new) = now { self.surface_events.push((new, SURF_EV_FOCUS, 1, 0)); }
        self.focus_client = now;
    }

    /// Where the pointer is in the content of program window `slot` (may lie outside it).
    fn client_point(&self, slot: u8) -> Option<(i32, i32)> {
        let r = self.wins[self.idx(App::Client(slot))?].r;
        Some((self.cursor.0 - r.x as i32, self.cursor.1 - (r.y + TITLE_H) as i32))
    }

    fn pointer_event(&mut self, id: u32, phase: i32, (x, y): (i32, i32)) {
        let a = (x.clamp(0, u16::MAX as i32) as u32 | (y.clamp(0, u16::MAX as i32) as u32) << 16) as i32;
        let b = phase | if self.button && phase <= SURF_PTR_MOVE { 1 << 8 } else { 0 } | if phase == SURF_PTR_DOWN { i32::from(self.pressed.3) << SURF_PTR_COUNT } else { 0 };
        // Moves not yet handed out are merged: the program learns where the pointer is now.
        if phase == SURF_PTR_MOVE || phase == SURF_PTR_OVER {
            if let Some(last) = self.surface_events.last_mut().filter(|e| e.0 == id && e.1 == SURF_EV_POINTER && e.3 & 0xFF == phase) { last.2 = a; return; }
        }
        self.surface_events.push((id, SURF_EV_POINTER, a, b));
    }

    /// What the title bar of `app`'s window says.
    fn window_title(&self, app: App) -> String {
        match app { App::Client(slot) => self.clients.iter().find(|c| c.slot == slot).map(|c| c.title.clone()).unwrap_or_default(), a => String::from(crate::theme::tr(a.name())) }
    }
    fn client_title(&self, id: u32) -> Option<String> { self.clients.iter().find(|c| c.id == id).map(|c| c.title.clone()) }

    /// Puts text on the clipboard for the focused program window `id` (ABI 1.22).
    pub fn clip_set(&mut self, id: u32, text: String) -> String {
        if self.focused_client() != Some(id) { return err(Errno::Acces, "only the window with the keyboard focus may use the clipboard"); }
        if text.len() > SURF_CLIP_MAX { return err(Errno::Inval, "too much text for the clipboard"); }
        // The text itself is never logged: it is the person's.
        self.trace.push(format!("clipboard: {} character(s) from surface {}", text.chars().count(), id));
        let n = text.chars().count();
        self.drop_carried();
        self.clipboard = text;
        self.clip_from = self.client_title(id).unwrap_or_default();
        self.clip_at = self.now;
        format!("ok {}", n)
    }

    /// The clipboard's text, for the focused program window `id` (ABI 1.22).
    pub fn clip_get(&mut self, id: u32) -> String {
        if self.focused_client() != Some(id) { return err(Errno::Acces, "only the window with the keyboard focus may use the clipboard"); }
        self.trace.push(format!("clipboard: read by surface {} ({} character(s))", id, self.clipboard.chars().count()));
        format!("ok {}", self.clipboard)
    }

    /// What a program window should follow (ABI 1.22): dark, accent, animations, magnifier zoom, and the language (ABI 1.43).
    pub fn appearance(&self, id: u32) -> String {
        if self.client_title(id).is_none() { return err(Errno::NoEnt, "no such surface"); }
        format!("ok {} {:#08x} {} {} {}", (self.dark || self.access.contrast) as u8, self.accent & 0x00FF_FFFF, self.fx.animations as u8, self.zoom.max(1) * 100, self.locale.tag)
    }

    /// What is in the window of surface `id`, as its program describes it for the screen reader (ABI 1.30).
    pub fn surface_access(&mut self, id: u32, text: &str) -> (String, Redraw) {
        let Some(c) = self.clients.iter_mut().find(|c| c.id == id) else { return (err(Errno::NoEnt, "no such surface"), Redraw::None) };
        let Some(nodes) = crate::a11y::decode(text, c.w, c.h) else { return (err(Errno::Inval, "not a description of controls"), Redraw::None) };
        c.access = nodes;
        let r = if self.announce() { self.dirty_all(); Redraw::Full } else { Redraw::None };
        (String::from("ok"), r)
    }

    /// Plays a sound or video file for the program of surface `id` (ABI 1.22); the kernel checked that the
    /// program may read it.
    pub fn surface_open(&mut self, id: u32, path: &str, p: &mut dyn Provider) -> (String, Redraw) {
        let Some(win) = self.client_title(id) else { return (err(Errno::NoEnt, "no such surface"), Redraw::None) };
        if !is_media(path) { return (err(Errno::Inval, "not a sound or video file"), Redraw::None); }
        self.trace.push(format!("player: app window \"{}\" plays {}", win, path));
        self.open_media(path, p);
        (String::from("ok"), Redraw::Full)
    }

    /// Whether a question or the print sheet has the keys.
    fn asked(&self) -> bool { self.elevate.is_some() || self.prompt.is_some() || self.sheet.is_some() || self.asking.is_some() }

    /// The print sheet for a file, asked for by the program of surface `id` (ABI 1.36). The kernel checked that the program may
    /// read it. Only the program in front may ask, and not over something else that asks.
    pub fn surface_print(&mut self, id: u32, path: &str, p: &mut dyn Provider) -> (String, Redraw) {
        if self.focused_client() != Some(id) { return (err(Errno::Acces, "only the window with the keyboard focus may ask for the print sheet"), Redraw::None); }
        if self.asked() || self.find_open { return (err(Errno::Again, "something else asks the person"), Redraw::None); }
        (String::from("ok"), self.sheet_for(path, p))
    }

    /// Surface `id` is gone (its program destroyed it or ended): its window closes.
    pub fn surface_gone(&mut self, id: u32) {
        let Some(k) = self.clients.iter().position(|c| c.id == id) else { return self.aside_gone(id) };
        let c = self.clients.remove(k);
        self.drops_of_gone(id);
        self.notices_of_gone(id);
        self.notes_may_change();
        self.trace.push(format!("wm: app window \"{}\" gone (surface {}, {} commits)", c.title, c.id, c.commits));
        if let Some(i) = self.idx(App::Client(c.slot)) { self.remove_window(i); }
    }

    /// The program of surface `id` stopped (its window closes with `surface_gone` next): a warning, kept in the
    /// notification centre with a button that starts the program again.
    pub fn app_crashed(&mut self, id: u32, prog: &str, why: &str) {
        let title = self.client_title(id).unwrap_or_else(|| String::from(prog));
        self.trace.push(format!("crash: {} ({}); reopen offered", prog, why));
        self.notify_with(&tf("{} quit unexpectedly", &[&title]), why, true, vec![Act::Reopen(String::from(prog))]);
    }

    /// Brings window `i` to the top. What changes: that window and its shadow (now the focused one), the
    /// shadow of the window that had the focus, and the bar (the focused app's name).
    fn raise(&mut self, i: usize) {
        let before = self.wins.iter().rposition(|w| !w.min);
        let w = self.wins.remove(i);
        self.trace.push(format!("wm: focus {}", w.app.name()));
        self.wins.push(w);
        if self.wins[self.wins.len() - 1].min { self.dirty_all(); return; }
        let top = self.wins.len() - 1;
        self.dirty_region(self.win_extent(top));
        if let Some(b) = before { let b = if b == i { top } else if b > i { b - 1 } else { b }; self.dirty_region(self.win_extent(b)); }
        self.dirty_region(Region::new(0, 0, self.w as u32, BAR_H as u32));
    }

    pub fn ensure_open(&mut self, app: App, p: &mut dyn Provider) {
        if app == App::Files && self.files.stale.is_some() && self.locked.is_none() { self.files_fresh(p); }
        if app == App::Settings { self.settings.rows = p.about(); self.refresh_perms(p, None); self.mark(App::Settings); }
        if app == App::Software {
            if self.idx(app).is_none() { self.soft = SoftState::default(); }
            self.soft_read(p);
            self.mark(App::Software);
        }
        if app == App::TaskManager {
            if self.locked.is_some() { return; }
            if self.now >= self.tasks.next_sample { self.tasks.sample(p.task_snapshot(), self.now); }
            self.mark(App::TaskManager);
        }
        match self.idx(app) {
            Some(i) => {
                if self.wins[i].desk != self.desk { self.go_desk(self.wins[i].desk, false); }
                let Some(i) = self.idx(app) else { return };
                let was_min = self.wins[i].min;
                // (The window that has the focus until now: `raise` can't tell it once this one is back.)
                if let (true, Some(b)) = (was_min, self.wins.iter().rposition(|w| !w.min)) { self.dirty_region(self.win_extent(b)); }
                self.wins[i].min = false;
                self.raise(i);
                if was_min {
                    self.dirty_shelf();
                    self.move_window(motion::Way::Up, self.wins.len() - 1);
                }
            }
            None => {
                // What changes: the new window's place, the window that loses the focus (its shadow), the bar
                // (the focused app's name) and the shelf (what is open).
                let before = self.wins.iter().rposition(|w| !w.min);
                let r = self.default_rect(app);
                self.wins.push(Win { desk: self.desk, ..Win::new(app, r) });
                self.trace.push(format!("wm: open {}", app.name()));
                let top = self.wins.len() - 1;
                self.dirty_region(self.win_extent(top));
                if let Some(b) = before { self.dirty_region(self.win_extent(b)); }
                self.dirty_region(Region::new(0, 0, self.w as u32, BAR_H as u32));
                self.dirty_shelf();
                self.move_window(motion::Way::Open, top);
            }
        }
    }

    /// The window with the outline of the keyboard around it: the one in front, after a key chose it.
    fn outline(&self) -> Option<Rect> {
        if !self.keyboard_window || self.shelf_focus.is_some() || self.find_open { return None; }
        self.wins.iter().rfind(|w| !w.min).filter(|w| self.motion.coming() != Some(w.app)).map(|w| w.r)
    }
    /// The shelf, its shadow and the name over it, as wide as the screen: what is on it changes how wide it is.
    fn dirty_shelf(&mut self) {
        let sy = chrome::shelf_top(self.h as f32);
        self.dirty_region(Region::from_i32(0, sy as i32 - 48, self.w as i32, self.h as i32));
    }

    /// Takes window `i` off the screen onto the shelf: where it was, the window that gets the focus, the bar and
    /// the shelf change.
    fn minimise(&mut self, i: usize) {
        let gone = self.win_extent(i);
        self.move_window(motion::Way::Down, i);
        self.wins[i].min = true;
        self.trace.push(format!("wm: minimise {}", self.wins[i].app.name()));
        self.dirty_region(gone);
        if let Some(top) = self.wins.iter().rposition(|w| !w.min) { self.dirty_region(self.win_extent(top)); }
        self.dirty_region(Region::new(0, 0, self.w as u32, BAR_H as u32));
        self.dirty_shelf();
        // Under the others: the last one is the one in front.
        let w = self.wins.remove(i);
        self.wins.insert(0, w);
    }

    pub fn close(&mut self, app: App) {
        // A program's window: the program is told; its surface is gone.
        if let App::Client(slot) = app {
            if let Some(k) = self.clients.iter().position(|c| c.slot == slot) {
                let c = self.clients.remove(k);
                self.surface_events.push((c.id, SURF_EV_CLOSED, 0, 0));
                self.trace.push(format!("wm: closed app window \"{}\" (surface {})", c.title, c.id));
            }
        }
        if app == App::Player && self.idx(app).is_some() { self.media_requests.push(MediaCtl::Stop); self.player.playing = false; self.time_drag = false; }
        if app == App::TaskManager { self.tasks = task_manager::State::default(); }
        if app == App::Software { self.soft.sel = None; self.soft.file = None; }
        if let Some(i) = self.idx(app) {
            self.trace.push(format!("wm: close {}", app.name()));
            self.remove_window(i);
        }
    }

    /// Takes window `i` away. What changes: where it was (with its shadow), the window that gets the focus (its
    /// shadow), the bar (the focused app's name) and the shelf (which apps run).
    fn remove_window(&mut self, i: usize) {
        let gone = self.win_extent(i);
        let was_min = self.wins[i].min;
        self.move_window(motion::Way::Close, i);
        self.wins.remove(i);
        if !was_min { self.dirty_region(gone); }
        if let Some(top) = self.wins.iter().rposition(|w| !w.min) { self.dirty_region(self.win_extent(top)); }
        self.dirty_region(Region::new(0, 0, self.w as u32, BAR_H as u32));
        self.dirty_shelf();
    }

    pub fn navigate(&mut self, path: &str, p: &mut dyn Provider) {
        self.make_place(path, p);
        self.files.path = path.to_string();
        self.files_read(p);
        self.files.choose(None);
        self.files.band = None;
        self.files.scroll = 0.0;
        self.trace.push(format!("files: {} ({} items{})", path, self.files.items.len(),
            if self.files.error.is_some() { ", denied" } else { "" }));
        self.mark(App::Files);
    }

    /// Makes one of the folders for a person's own things, if it is missing.
    fn make_place(&self, path: &str, p: &mut dyn Provider) {
        // (A home that cannot be asked, on a disk that is gone, is left alone. What goes wrong is said by whoever goes there.)
        if apps::own_place(path, &self.home) && p.is_dir(path).is_none() && p.is_dir(&self.home) == Some(true) { let _ = p.file_do(crate::provider::FileDo::Folder, path, ""); }
    }

    /// Reads the folder that shows, and how much is in those beside it.
    fn files_read(&mut self, p: &mut dyn Provider) {
        let (path, home) = (self.files.path.clone(), self.home.clone());
        self.files.devices = p.volumes();
        let rh = self.wins.iter().find(|w| w.app == App::Files).map(|w| w.r.h).unwrap_or(486.0);
        let counted: Vec<String> = apps::rail_rows(&self.files.devices, rh).iter().map(|r| apps::expand(&r.path, &home)).collect();
        // From here on it hears of changes: one that is made while this reads is not missed.
        p.watch_files(&path, &counted);
        (self.files.stale, self.files.read_at) = (None, self.now);
        let trash = apps::expand(TRASH, &home);
        match p.list(&path) {
            Ok(items) => { self.files.items = items; self.files.error = None; }
            Err(e) => {
                self.files.items.clear();
                // The trash can is made when the first thing goes there.
                self.files.error = (path != trash || p.is_dir(&path).is_some()).then_some(e);
            }
        }
        self.files.sub = self.files.items.iter().map(|it| if it.folder { p.list(&Self::join(&path, &it.name)).ok().map(|v| v.len()) } else { None }).collect();
        self.files.sort();
        // (What is not known is left as it was, or the days are those in Greenwich.)
        for (key, value) in p.config() {
            match key.as_str() { "now" => self.files.now = value.parse().unwrap_or(0), "timezone" => self.files.zone = value, _ => {} }
        }
        self.files.rail_counts = counted.iter().map(|c| p.list(c).ok().map(|v| v.len()).or(((*c == trash || apps::own_place(c, &home)) && p.is_dir(c).is_none()).then_some(0))).collect();
        self.files.free = p.free_text_at(&path);
        self.files.note = p.sphere_note(&path);
    }

    pub fn open_file(&mut self, path: &str, p: &mut dyn Provider) {
        if path.ends_with(".aap") { self.open_package(path, p); return; }
        if is_picture(path) { self.start_app(PICTURES, path, p); return; }
        if is_media(path) { self.open_media(path, p); return; }
        if let Some(app) = ending(path).and_then(|e| p.opener(&e)) { self.start_app(&app, path, p); return; }
        self.open_notes(path, p);
    }

    fn open_notes(&mut self, path: &str, p: &mut dyn Provider) {
        self.notes.path = path.to_string();
        self.notes.text = match p.read_text(path) { Ok(t) => t, Err(e) => tf("Cannot open this document: {}", &[&e]) };
        self.notes.note = p.sphere_note(path);
        (self.notes.scroll, self.notes.line) = (0, 0);
        self.trace.push(format!("event: open {}", path));
        self.mark(App::Notes);
        self.ensure_open(App::Notes, p);
    }

    /// Opens a sound or video file in the Player (the kernel starts playback).
    pub fn open_media(&mut self, path: &str, p: &mut dyn Provider) {
        let title = path.rsplit('/').next().unwrap_or(path).to_string();
        self.player = PlayerState { path: path.to_string(), title, ..PlayerState::default() };
        match p.media_open(path) {
            Ok(m) => {
                // The decoder may still be reading the file: then `media_info` brings the details later.
                let opening = m.dur_ms == 0 && m.output.is_empty();
                self.player.video_info = m.video; self.player.audio_info = m.audio;
                self.player.output = m.output; self.player.dur_ms = m.dur_ms; self.player.playing = true;
                if opening { self.trace.push(format!("player: opening {}", path)); } else { self.trace.push(format!("player: open {} ({} ms)", path, m.dur_ms)); }
            }
            Err(e) => { self.trace.push(format!("player: cannot open {}: {}", path, e)); self.player.error = Some(e); }
        }
        self.mark(App::Player);
        self.ensure_open(App::Player, p);
    }

    /// What the decoder found in the file being opened: the Player shows it in place of "Opening".
    pub fn media_info(&mut self, m: crate::provider::MediaInfo) {
        if self.idx(App::Player).is_none() { return; }
        self.player.video_info = m.video; self.player.audio_info = m.audio;
        self.player.output = m.output; self.player.dur_ms = m.dur_ms;
        self.trace.push(format!("player: open {} ({} ms)", self.player.path, m.dur_ms));
        self.mark(App::Player);
    }

    /// Applies a playback step. Draws only the Player window when it is on
    /// top and nothing covers it; otherwise asks for a full frame.
    pub fn media_tick(&mut self, t: MediaTick) -> MediaDraw {
        let Some(i) = self.idx(App::Player) else { return MediaDraw::None };
        let pl = &mut self.player;
        if let Some(error) = t.error {
            if pl.error.as_deref() != Some(error) {
                pl.error = Some(error.to_string());
                pl.playing = false;
                self.mark(App::Player);
                return MediaDraw::Full;
            }
        }
        let mut pic = false;
        if let Some((px, w, h)) = t.frame {
            pl.frame.clear(); pl.frame.extend_from_slice(px); pl.fw = w; pl.fh = h; pic = true;
        }
        if let Some(l) = t.levels { pl.levels.clear(); pl.levels.extend_from_slice(l); pic = true; }
        // Where the person takes it, until it is there (or went elsewhere: a film goes on from certain pictures only).
        let was = pl.at();
        pl.pos_ms = t.pos_ms;
        if !self.time_drag && pl.aim.is_some_and(|(to, until)| until == u64::MAX || self.now >= until || to.abs_diff(t.pos_ms) < 300) { pl.aim = None; }
        let ctl = was / 1000 != pl.at() / 1000 || pl.dur_ms / 1000 != t.dur_ms / 1000 || pl.playing != t.playing || pl.ended != t.ended
            || pl.dropped != t.dropped || pl.audio_failed != t.audio_failed;
        pl.audio_failed = t.audio_failed;
        // (Known once it is open: `media_info` brought it.)
        if pl.dur_ms != 0 { pl.dur_ms = t.dur_ms; }
        pl.playing = t.playing; pl.ended = t.ended; pl.presented = t.presented; pl.dropped = t.dropped;
        if !(pic || ctl) { return MediaDraw::None; }
        if self.wins[i].min { self.wins[i].dirty = true; return MediaDraw::None; }
        let top = i + 1 == self.wins.len();
        if !top || self.covered() || self.under_chrome(self.wins[i].r) || self.outline() != self.outline_drawn || self.comp.needs_compose() || self.motion.on() || self.fades.on() || self.drag.is_some() || self.resize.is_some()
            || self.comp.fold.is_some_and(|f| { let r = self.wins[i].r; f.reaches_ext(r.x as i32, r.y as i32, (r.x + r.w) as i32, (r.y + r.h) as i32) }) {
            // (A window on an extended output left of, above or below the primary one is composed whole: the
            // quick copy assumes the canvas point is the desktop point.)
            self.mark(App::Player);
            return MediaDraw::Full;
        }
        // Draw only what changed into the window's body: the stage when a
        // picture is due, the controls when the time or state changed.
        let (bw, bh) = (self.wins[i].r.w as usize, self.wins[i].r.h as usize);
        let fresh = self.wins[i].body.as_ref().map(|b| (b.w, b.h)) == Some((bw, bh)) && !self.wins[i].dirty;
        if !fresh && self.outline_drawn.is_some() { self.mark(App::Player); return MediaDraw::Full; }
        let (mut r0, mut r1) = (f32::MAX, 0f32);
        if !fresh {
            self.render_body(i);
            r0 = TITLE_H; r1 = bh as f32 - WIN_R - 1.0;
        } else {
            let Desktop { wins, fonts, player, accent, .. } = self;
            let cv = wins[i].body.as_mut().unwrap();
            if pic {
                apps::player_picture(cv, fonts, player, *accent);
                let (_, sy, _, sh) = apps::player_stage(bw as f32, bh as f32);
                r0 = r0.min(sy); r1 = r1.max(sy + sh);
            }
            if ctl {
                apps::player_controls(cv, fonts, player, *accent);
                let (c0, c1) = apps::player_controls_rows(bh as f32);
                r0 = r0.min(c0); r1 = r1.max(c1);
            }
        }
        let win = &self.wins[i];
        let body = win.body.as_ref().unwrap();
        let (wx, wy) = (win.r.x as i32, win.r.y as i32);
        let bw = body.w as i32;
        let (r0, r1) = (r0 as i32, r1 as i32);
        let (cw, scale) = (self.comp.w, self.scale);
        // Beside the outline of the keyboard, which is drawn over the window's edge: nothing changes there.
        let edge = if self.outline_drawn.is_some() && fresh { 5 } else { 1 };
        let x0 = (wx + edge).max(0); let x1 = (wx + bw - edge).min(cw as i32);
        let y0 = (wy + r0).max(0); let y1 = (wy + r1).min(self.h as i32);
        if x0 >= x1 || y0 >= y1 { return MediaDraw::None; }
        {
            let under = &mut self.comp.under;
            let (ox, oy) = (scale.first(wx), scale.first(wy));
            let p = under.touched((x0 as usize, y0 as usize, x1 as usize, y1 as usize));
            // (A pixel that is half the window's edge has the outline drawn over it: that one stays.)
            let (inner0, inner1) = (scale.after(x0), if x1 == cw as i32 { under.pw as i32 } else { scale.first(x1) });
            let (px0, py0) = ((p.0 as i32).max(ox).max(inner0), (p.1 as i32).max(oy));
            let (px1, py1) = ((p.2 as i32).min(ox + body.pw as i32).min(inner1), (p.3 as i32).min(oy + body.ph as i32));
            let n = (px1 - px0).max(0) as usize;
            for y in py0..py1 {
                let src = (y - oy) as usize * body.pw + (px0 - ox) as usize;
                let dst = y as usize * under.pw + px0 as usize;
                under.px[dst..dst + n].copy_from_slice(&body.px[src..src + n]);
            }
        }
        let pointer = self.saved_at;
        self.restore_cursor();
        let (mut x0, mut y0, mut x1, mut y1) = (x0 as usize, y0 as usize, x1 as usize, y1 as usize);
        self.comp.back.copy_rect_from(&self.comp.under, x0, y0, x1, y1);
        // A toast over the picture is drawn again on top (from a clean background).
        if self.toast.is_some() {
            let e = self.toast_extent();
            let (ax0, ay0, ax1, ay1) = (e.x0 as usize, e.y0 as usize, e.x1 as usize, e.y1 as usize);
            if ax0 < x1 && x0 < ax1 && ay0 < y1 && y0 < ay1 {
                self.comp.back.copy_rect_from(&self.comp.under, ax0, ay0, ax1, ay1);
                let over = self.over();
                self.comp.back.turn(over);
                self.draw_toast();
                self.comp.back.turn(0);
                x0 = x0.min(ax0); y0 = y0.min(ay0); x1 = x1.max(ax1); y1 = y1.max(ay1);
            }
        }
        self.draw_cursor();
        // The pointer moved, and no frame showed it yet: from where it was to where it is.
        if let (Some(a), Some(b)) = (pointer, self.saved_at) {
            if a != b {
                let r = self.sprite_from(a, b);
                x0 = x0.min(r.x0 as usize); y0 = y0.min(r.y0 as usize); x1 = x1.max((r.x1 as usize).min(self.comp.back.w)); y1 = y1.max((r.y1 as usize).min(self.h));
            }
        }
        MediaDraw::Rect(x0, y0, x1, y1)
    }

    fn join(dir: &str, name: &str) -> String {
        if dir == "/" { format!("/{}", name) } else { format!("{}/{}", dir, name) }
    }

    fn open_item(&mut self, i: usize, p: &mut dyn Provider) {
        let Some(it) = self.files.items.get(i).cloned() else { return };
        let path = Self::join(&self.files.path, &it.name);
        if it.folder && it.name.ends_with(".app") { self.launch_bundle(&path, p); }
        else if it.folder { self.navigate(&path, p); } else { self.open_file(&path, p); }
    }

    /// Starts an app bundle: a built-in window, or an installed program run through the shell.
    fn launch_bundle(&mut self, path: &str, p: &mut dyn Provider) {
        let file = path.rsplit('/').next().unwrap_or(path);
        let name = file.strip_suffix(".app").unwrap_or(file).to_string();
        self.trace.push(format!("event: open {}", path));
        if let Some(a) = App::from_name(&name) { self.ensure_open(a, p); return; }
        // An app that comes with the system needs no Terminal.
        if path.strip_suffix(&file).is_some_and(|d| d.trim_end_matches('/') == apppkg::SYSTEM_APPS) { self.start_app(&name, "", p); return; }
        self.term.set_input(format!("run {}", name));
        self.ensure_open(App::Terminal, p);
        self.run_command(p);
    }

    /// Starts an app that comes with the system, for `file` unless that is empty.
    fn start_app(&mut self, name: &str, file: &str, p: &mut dyn Provider) -> bool {
        let r = p.start_app(name, file);
        self.trace.push(format!("event: start {}: {}", name, r.as_ref().map_or_else(|e| e.as_str(), |_| "ok")));
        match &r {
            Ok(()) => self.shelf_starts(name, p),
            Err(e) => self.news(&format!("{} did not start", name), e, true, Vec::new()),
        }
        r.is_ok()
    }

    /// Ctrl+E or the Edit button: the document in Notes, in the Text Editor. Notes follows what is saved.
    fn edit_notes(&mut self, p: &mut dyn Provider) -> Redraw {
        if self.notes.path.is_empty() { return Redraw::None; }
        let path = self.notes.path.clone();
        if self.start_app(EDITOR, &path, p) { self.notes_edited = Some(NEVER); }
        Redraw::Full
    }
    /// Another program showed something new, or went: if the document in Notes is being edited, it is read again soon.
    fn notes_may_change(&mut self) { if let Some(at) = &mut self.notes_edited { *at = self.now + NOTES_WAIT_MS; } }
    fn reread_notes(&mut self, p: &mut dyn Provider) -> Redraw {
        if self.idx(App::Notes).is_none() || self.clients.is_empty() { self.notes_edited = None; } else { self.notes_edited = Some(NEVER); }
        match p.read_text(&self.notes.path) {
            Ok(t) if t != self.notes.text => {
                self.notes.text = t;
                self.trace.push(String::from("notes: read again"));
                self.mark(App::Notes);
                Redraw::Full
            }
            _ => Redraw::None,
        }
    }

    /// Reads a package file and shows the install sheet in Software.
    fn open_package(&mut self, path: &str, p: &mut dyn Provider) {
        self.trace.push(format!("event: open {}", path));
        self.ensure_open(App::Software, p);
        match p.package_at(path) {
            Ok(row) => { self.soft.file = Some((path.to_string(), row)); self.soft.sel = None; self.soft.msg.clear(); }
            Err(e) => { self.soft.msg = e; self.soft.ok = false; }
        }
        self.mark(App::Software);
    }

    fn refresh_perms(&mut self, p: &mut dyn Provider, keep: Option<String>) {
        let name = keep.or_else(|| self.settings.perms.rows.get(self.settings.perms.sel).map(|r| r.name.clone()));
        let rows = p.perm_rows();
        let ps = &mut self.settings.perms;
        ps.sel = name.and_then(|n| rows.iter().position(|r| r.name == n)).unwrap_or(0);
        ps.rows = rows;
    }

    /// Opens or closes the Find panel. What changes: the panel (at its tallest, with its shadow), the bar's Find
    /// pill, the shelf's Find item and the focused window's keyboard outline (hidden while Find is open).
    fn set_find(&mut self, open: bool, p: &mut dyn Provider) {
        self.find_open = open;
        self.find_damage();
        self.query.clear();
        self.refresh_hits(p);
        self.trace.push(format!("find: {}", if open { "open" } else { "closed" }));
    }

    /// What opening or closing Find changes: the panel, the bar (its pill), the shelf (it hides the shelf's
    /// label) and the focused window (its outline goes while Find has the keys).
    fn find_damage(&mut self) {
        self.present_rect(Self::find_extent(self.w as f32));
        self.dirty_region(Region::new(0, 0, self.w as u32, BAR_H as u32));
        self.dirty_shelf();
        if let Some(top) = self.wins.iter().rposition(|w| !w.min) { self.dirty_region(self.win_extent(top)); }
    }

    fn refresh_hits(&mut self, p: &mut dyn Provider) {
        self.hits = p.search(&self.query, chrome::FIND_ROWS);
        self.sel = 0;
        self.hit_signs(p);
    }

    fn activate_find(&mut self, p: &mut dyn Provider) {
        let Some(h) = self.hits.get(self.sel).cloned() else { return };
        self.find_open = false;
        self.find_damage();
        match h.kind {
            Kind::App => match App::from_name(&h.name) {
                Some(a) => { self.trace.push(format!("event: open {}", h.path)); self.ensure_open(a, p) }
                None if h.path.ends_with(".app") => self.launch_bundle(&h.path, p),
                None => self.set_find(true, p),
            },
            Kind::Folder => { self.trace.push(format!("event: open {}", h.path)); self.navigate(&h.path, p); self.ensure_open(App::Files, p); }
            Kind::Document => self.open_file(&h.path, p),
            Kind::Setting => { self.trace.push(format!("event: open {}", h.path)); self.ensure_open(App::Settings, p) }
        }
    }

    fn apply(&mut self, e: Effect, p: &mut dyn Provider) {
        match e {
            Effect::OpenApp(n) => {
                if n == "Find" { self.set_find(true, p); }
                else if let Some(a) = App::from_name(&n) {
                    if a == App::Notes && self.notes.path.is_empty() { let path = Self::join(&self.home, "notes.md"); self.open_file(&path, p); }
                    else { self.ensure_open(a, p); }
                }
            }
            Effect::OpenFolder(path) => { self.navigate(&path, p); self.ensure_open(App::Files, p); }
            Effect::OpenFile(path) => self.open_file(&path, p),
            Effect::Close(n) => { if let Some(a) = App::from_name(&n) { self.close(a); } else if n == "Find" { self.find_open = false; } }
            Effect::Clear => self.term.clear(),
            Effect::Windows => {
                let rows: Vec<String> = self.wins.iter().rev().enumerate().map(|(z, w)| format!("  {:<9} {:>4}x{:<4} at {:>4},{:<4} {}",
                    w.app.name(), w.r.w as i32, w.r.h as i32, w.r.x as i32, w.r.y as i32,
                    if w.desk != self.desk { crate::desktop::desks::NAMES[w.desk as usize] } else if w.min { "minimised" } else if z == 0 { "focused" } else { "" })).collect();
                self.term.push(format!("{}{} windows (top first)", crate::provider::style::DIM, rows.len()));
                for r in rows { self.term.push(r); }
            }
            // `become` in the Terminal: what was typed after the command is the same person's, so it stays.
            Effect::UserChanged => { let typed = self.term.take_input(); self.user_changed(p); self.term.set_input(typed); self.hide_secret(p); }
            Effect::Lock => self.lock("away", p),
            Effect::SignOut => self.sign_out(p),
            Effect::Notify(t, b, warn, acts) => self.news(&t, &b, warn, acts),
            Effect::Look(k, v) => for l in self.look_command(&k, &v, p) { self.term.push(l); },
            Effect::Visual(n, on) => { self.set_effect(&n, on); }
            Effect::Access(k, v) => {
                let lines = self.access_command(&k, &v);
                match self.asked_quietly.iter().position(|a| (&a.0, &a.1) == (&k, &v)) {
                    // Chosen in Settings or with a key, and done by the shell: the Terminal is somebody's work.
                    Some(i) => { self.asked_quietly.remove(i); self.log_quiet(lines); }
                    None => for l in lines { self.term.push(l); }
                }
            }
        }
    }

    /// Shows this desktop again for its own person after they signed in on another desktop's lock screen.
    pub fn resume(&mut self, p: &mut dyn Provider, now_ms: u64, fresh: bool) {
        self.dirty_all();
        self.fades.cut();
        self.locked = None;
        self.shelf_focus = None;
        self.trace.push(format!("lock: signed in as {}", p.user_name()));
        self.trace.push(format!("session: {} {}", if fresh { "started" } else { "resumed" }, p.user_name()));
        self.user_changed(p);
        self.now = now_ms;
        self.again_start(p);
        self.hint(&tf("Welcome back, {}", &[&p.user_name()]), if fresh { tr("Signed in  ·  your private files are unlocked") } else { tr("Your session kept running while you were away") });
        self.last_input = now_ms;
    }

    fn user_changed(&mut self, p: &mut dyn Provider) {
        self.shelf_focus = None;
        self.keyboard_window = false;
        let was = core::mem::replace(&mut self.user, p.user_name());
        let same = was == self.user;
        self.admin = p.is_admin();
        self.home = p.home();
        let home = self.home.clone();
        self.navigate(&home, p);
        if !same {
            self.files_forget();
            self.look_forget();
            self.shots_forget(false, p);
            self.close(App::TaskManager);
            self.close(App::Player);
            self.close(App::Software);
            self.prompt = None;
            self.player = PlayerState::default();
            // Another person: what the last one copied and was told is theirs.
            self.centre = Centre::default();
            self.clipboard.clear();
            self.drop_carried();
            self.files.work = None;
            self.drops.clear();
            self.term.clear();
            self.term.set_input(String::new());
            self.term.history.clear();
            self.term.hist_pos = 0;
            self.find_open = false;
            self.query.clear();
            self.hits.clear();
            self.sel = 0;
            self.toast = None;
            self.backdrop = None;
            for win in &mut self.wins { win.body = None; }
            self.notes = NotesState::default();
            self.close(App::Notes);
            self.swap_programs(&was);
        } else if !self.notes.path.is_empty() {
            let np = self.notes.path.clone();
            self.notes.text = match p.read_text(&np) { Ok(t) => t, Err(e) => tf("Cannot open this document: {}", &[&e]) };
        }
        self.settings.rows = p.about();
        self.refresh_perms(p, None);
        self.load_prefs(p, !same);
        self.term.prompt = p.prompt();
        for w in &mut self.wins { w.dirty = true; }
        self.dirty_all();
        self.trace.push(format!("session: user {}", self.user));
    }

    pub fn pal(&self) -> Pal { if self.access.contrast { crate::theme::CONTRAST } else if self.dark { DARK } else { LIGHT } }

    /// Turns one effect (`shadows`, `blur`, `animations`, `windows`, or `all`) on or off. Everything is drawn again.
    pub fn set_effect(&mut self, name: &str, on: bool) -> bool {
        match name {
            "shadows" => self.fx.shadows = on,
            "blur" => self.fx.blur = on,
            "animations" => self.fx.animations = on,
            "windows" => self.fx.windows = Some(on),
            "all" => self.fx = Fx { shadows: on, blur: on, animations: on, windows: None },
            _ => return false,
        }
        self.apply_fx();
        for w in &mut self.wins { w.dirty = true; }
        self.lock_bg = None;
        self.backdrop = None;
        self.dirty_all();
        self.trace.push(format!("effects: {}", self.fx.describe()));
        true
    }

    /// Hands the effect switches to the canvases that draw glass and shadows.
    fn apply_fx(&mut self) {
        let (flat, plain) = (!self.fx.blur || self.access.contrast, !self.fx.shadows || self.access.contrast);
        for cv in [&mut self.comp.under, &mut self.comp.back, &mut self.wall].into_iter().chain(self.wall_full.as_mut()) { (cv.flat, cv.no_shadows, cv.strong) = (flat, plain, self.access.contrast); }
    }

    /// When the desktop next needs a tick (ms since boot; [`NEVER`] when nothing is scheduled): an animation
    /// frame, a toast going, the idle lock, a Task Manager sample, a sign-in to run. Input, programs and the
    /// session's prompts reach it without one (the kernel ticks when those change).
    pub fn next_wake(&mut self) -> u64 {
        let mut at = self.again_due().unwrap_or(NEVER);
        let mut soon = |t: u64| at = at.min(t);
        if !self.net_spring.settled(self.net as f32) { soon(self.now.saturating_add(FRAME_MS)); }
        if let Some(t) = &self.toast {
            if t.since == 0 { soon(0); }
            else if self.toast_animating() { soon(self.now + FRAME_MS); }
            else if self.fx.animations && !self.access.reduce_motion { soon(t.until.saturating_sub(TOAST_SPRING_MS)); }
            else { soon(t.until); }
        }
        if let Some(t) = self.motion_wake() { soon(t); }
        if let Some(t) = self.fade_wake() { soon(t); }
        if let Some(t) = self.glance_wake() { soon(t); }
        if let Some(t) = self.shelf_wake() { soon(t); }
        if let Some(s) = &self.switcher { soon(s.2); }
        if let Some(t) = self.desk_told { soon(t); }
        if let Some(t) = self.typing.told { soon(t); }
        if let Some(t) = self.sound_due() { soon(t); }
        for a in self.clients.iter().filter_map(|c| c.asked) { soon(a.2 + SURF_SIZE_WAIT_MS); }
        if let Some(at) = self.notes_edited { soon(at); }
        if let Some(a) = &self.settings.region.asked { soon(a.3); }
        if let Some(n) = self.settings.region.net { soon(n.1); }
        if self.settings.backups.work.is_some() { soon(self.settings.backups.look); }
        if let Some(k) = &self.files.work { soon(k.look); }
        if let Some(at) = self.files_due() { soon(at); }
        if self.shots.busy() { soon(0); }
        if self.band_pull() != 0.0 { soon(self.now + BAND_MS); }
        if !self.clipboard.is_empty() { soon(self.clip_at.saturating_add(CLIP_TTL_MS)); }
        if let Some(l) = &self.locked {
            if l.pending && l.shown { soon(0); }
            if l.issued.is_some() { soon(l.issued_until); }
        } else {
            if self.idle_ms > 0 { soon(self.last_input.saturating_add(self.idle_ms)); }
            if self.idx(App::TaskManager).is_some_and(|i| !self.wins[i].min) {
                soon(self.tasks.next_sample);
                if self.tasks.view == TaskView::Windows { soon(self.tasks.next_preview); }
            }
        }
        at
    }

    /// Shows the sign-in screen. File keys are kept; signing in checks the
    /// PIN again (and re-derives the keys).
    /// Sign Out in the menu: asks when that closes something.
    fn sign_out_asked(&mut self, p: &mut dyn Provider) {
        if self.all_clients().next().is_none() && self.idx(App::Player).is_none() { return self.sign_out(p); }
        self.notify_with(tr("Sign out?"), tr("The programs that you have open are closed."), false, vec![Act::SignOut]);
    }
    /// Ends the session: the screen is locked, the programs hear that their windows are closed, and the host does the rest. It
    /// shows a new desktop then, so nothing of this one needs to be forgotten.
    fn sign_out(&mut self, p: &mut dyn Provider) {
        if self.locked.is_some() { return; }
        self.lock("signing out", p);
        for app in self.clients.iter().map(|c| App::Client(c.slot)).collect::<Vec<_>>() { self.close(app); }
        self.aside_closed();
        self.close(App::Player);
        if let (Err(e), Some(l)) = (p.sign_out(), self.locked.as_mut()) { (l.msg, l.err) = (e, true); }
    }

    pub fn lock(&mut self, why: &str, p: &mut dyn Provider) {
        self.keep_volume(p);
        if why == FAILED { self.again_never(); }
        self.again_keep(p);
        self.dirty_all();
        self.shelf_focus = None;
        self.keyboard_window = false;
        let people = p.accounts();
        let me = p.user_name();
        let sel = people.iter().position(|x| x.name == me).unwrap_or(0);
        self.close(App::TaskManager);
        self.settle_motion_now();
        self.fades.cut();
        self.find_open = false;
        self.drag = None;
        self.resize = None;
        self.locked = Some(LockState { mode: p.sign_in_mode(), step: 0, code: lock::secret_field(), password: lock::secret_field(),
            may_reset: p.can_reset_setup_code(), resetting: false, issued: None, issued_until: 0,
            people, sel, pin: lock::secret_field(), msg: String::new(), err: false, pending: false, shown: false, button: None });
        if self.lock_bg.is_none() { self.lock_bg = Some(self.lock_backdrop()); }
        self.trace.push(format!("lock: screen locked ({})", why));
        if !self.clipboard.is_empty() {
            self.clipboard.clear();
            self.trace.push(String::from("clipboard: emptied (screen locked)"));
        }
        self.drop_carried();
        (self.centre.open, self.centre.at) = (false, None);
        // The menu goes, and a passphrase being typed with it.
        self.wifi = None;
        self.sound_away(true);
        self.menu = None;
        self.key_list = None;
        self.placing = None;
        (self.desk_told, self.typing.told) = (None, None);
        self.shots_forget(true, p);
        self.sheet = None;
        self.asking = None;
        self.glance_close(p);
        self.switcher = None;
        (self.file_drag, self.files.over, self.files.band) = (None, None, None);
        self.shelf_gives_up();
        self.shelf_passed_by();
        (self.text_drag, self.label) = (None, None);
        // As `notify_with` has it: whoever is at the screen now reads warnings only.
        self.toast.take_if(|t| !t.warn);
        // (Nor can they do anything about one from there.)
        if let Some(t) = self.toast.as_mut() { t.acts.clear(); }
    }

    /// Time passes: runs a pending sign-in, expires toasts, locks when idle.
    /// When the last keyboard or pointer input arrived (ms since boot).
    pub fn last_input(&self) -> u64 { self.last_input }

    pub fn tick(&mut self, now_ms: u64, p: &mut dyn Provider) -> Redraw {
        let m = self.comp.marks();
        let r = self.tick_inner(now_ms, p);
        // A sign-in finished or a notification arrived in this tick: the reader hears of it too.
        let r = if self.announce() { self.dirty_all(); Redraw::Full } else { r };
        self.settle(m, r)
    }

    fn tick_inner(&mut self, now_ms: u64, p: &mut dyn Provider) -> Redraw {
        self.now = now_ms;
        let mut r = Redraw::None;
        if !self.net_spring.settled(self.net as f32) {
            let elapsed = now_ms.saturating_sub(self.net_since);
            self.net_since = now_ms;
            self.net_spring.advance(self.net as f32, elapsed, self.fx.animations && !self.access.reduce_motion);
            let (x, y, w, h) = chrome::bar_signal(self.w as f32, self.battery.is_some());
            self.dirty_region(self.on_screen(Rect::new(x, y, w, h)));
            r = Redraw::Full;
        }
        if self.notes_edited.is_some_and(|at| now_ms >= at) { r = self.reread_notes(p); }
        if self.region_tick(now_ms, p) { r = Redraw::Full; }
        if self.soft_tick(now_ms, p) { r = Redraw::Full; }
        if self.backup_tick(now_ms, p) { r = Redraw::Full; }
        if self.printers_tick(now_ms, p) { r = Redraw::Full; }
        if self.sheet_tick(now_ms, p) { r = Redraw::Full; }
        if self.files_tick(now_ms, p) { r = Redraw::Full; }
        if self.files_due().is_some_and(|at| now_ms >= at) && self.files_fresh(p) { r = Redraw::Full; }
        if self.shots_tick(p) { r = Redraw::Full; }
        if self.again_tick(p) { r = Redraw::Full; }
        if self.band_tick() { r = Redraw::Full; }
        if self.motion_tick() { r = Redraw::Full; }
        if self.glance_follow(p) { r = Redraw::Full; }
        self.previews_tick(p);
        if self.fade_tick() { r = Redraw::Full; }
        if self.shelf_tick(p) { r = Redraw::Full; }
        if let Some(l) = self.locked.as_mut() {
            if l.issued.is_some() && now_ms >= l.issued_until {
                l.toggle_reset();
                r = Redraw::Full;
            }
        }
        if self.locked.as_ref().map_or(false, |l| l.pending && l.shown) {
            let l = self.locked.as_mut().unwrap();
            if l.mode == SignInMode::EnrollAdmin {
                if l.resetting {
                    let result = p.reset_setup_code(&l.pin);
                    l.reset_fields();
                    l.pending = false;
                    l.shown = false;
                    l.mode = p.sign_in_mode();
                    l.may_reset = p.can_reset_setup_code();
                    l.resetting = l.may_reset && result.is_err();
                    match result {
                        Ok(code) => {
                            l.issued = Some(code);
                            l.issued_until = now_ms.saturating_add(60_000);
                            l.msg.clear();
                            l.err = false;
                        }
                        Err(e) => { l.msg = e; l.err = true; }
                    }
                    return Redraw::Full;
                }
                let result = p.enroll_admin(&l.code, &l.password, &l.pin);
                l.reset_fields();
                l.pending = false;
                l.shown = false;
                l.mode = p.sign_in_mode();
                l.may_reset = p.can_reset_setup_code();
                match result {
                    Ok(()) => {
                        l.people = p.accounts();
                        l.sel = 0;
                        l.msg = String::from(tr("Administrator created. Sign in with your new password."));
                        l.err = false;
                    }
                    Err(e) => { l.msg = e; l.err = true; }
                }
                return Redraw::Full;
            }
            let pin = core::mem::replace(&mut l.pin, lock::secret_field());
            let name = l.people.get(l.sel).map(|x| x.name.clone()).unwrap_or_default();
            l.pending = false;
            match p.sign_in(&name, &pin) {
                Ok(()) if p.switching() => {
                    // Another person's session: this desktop stays as it was, locked, and the host shows theirs.
                    let l = self.locked.as_mut().unwrap();
                    l.msg.clear();
                    l.err = false;
                    self.trace.push(format!("lock: switching to {}", name));
                }
                Ok(()) => {
                    self.locked = None;
                    self.trace.push(format!("lock: signed in as {}", name));
                    self.user_changed(p);
                    self.again_start(p);
                    self.hint(&tf("Welcome back, {}", &[&name]), tr("Signed in  ·  your private files are unlocked"));
                    self.last_input = now_ms;
                }
                Err(e) => {
                    let l = self.locked.as_mut().unwrap();
                    // (The field asks for a password, so that is what was wrong. It may be a PIN.)
                    l.msg = e.replace("PIN", "password");
                    l.err = true;
                    self.trace.push(format!("lock: sign-in failed: {}", e));
                }
            }
            r = Redraw::Full;
        }
        if self.locked.is_none() {
            let now = p.pending_elevation();
            if now.as_ref() != self.elevate.as_ref().map(|e| &e.req) {
                match now {
                    Some(req) => { self.meet(&req.program, p); self.trace.push(format!("elevate: show {} pid {}", req.program, req.pid)); self.elevate = Some(sysui::ElevState { req, pin: lock::secret_field(), msg: String::new() }); }
                    None => { self.trace.push(String::from("elevate: closed")); self.elevate = None; }
                }
                self.dirty_all();
                r = Redraw::Full;
            }
        }
        if self.locked.is_none() && self.prompt.is_none() && self.elevate.is_none() {
            if let Some(req) = p.pending_prompt() {
                self.meet(&req.app, p);
                self.trace.push(format!("prompt: show {} {}", req.app, Self::perm_name(req.perm)));
                self.prompt = Some((req, 0));
                self.dirty_all();
                r = Redraw::Full;
            }
        }
        if self.toast_tick() { r = Redraw::Full; }
        if self.unanswered_sizes() { r = Redraw::Full; }
        if self.switcher.as_ref().is_some_and(|s| now_ms >= s.2) { self.hide_switcher(); r = Redraw::Full; }
        if self.desk_tick() | self.typing_tick() | self.sound_tick(p) { r = Redraw::Full; }
        if !self.clipboard.is_empty() && now_ms >= self.clip_at.saturating_add(CLIP_TTL_MS) {
            self.clipboard.clear();
            self.trace.push(format!("clipboard: emptied ({} min old)", CLIP_TTL_MS / 60_000));
        }
        // Also when this tick came too late to be a part of the slide: the toast may be drawn halfway.
        if self.toast_animating() || self.toast_at != self.toast_dx() { self.toast_damage(); r = Redraw::Full; }
        if self.locked.is_none() && self.idle_ms > 0 && now_ms.saturating_sub(self.last_input) >= self.idle_ms {
            self.lock("idle", p);
            r = Redraw::Full;
        }
        if self.locked.is_none() && self.idx(App::TaskManager).is_some_and(|i| !self.wins[i].min) {
            if now_ms >= self.tasks.next_sample {
                self.tasks.sample(p.task_snapshot(), now_ms);
                if self.tasks.view == TaskView::Services { self.task_services(p); }
                self.mark_content(App::TaskManager);
                r = Redraw::Full;
            }
            if self.tasks.view == TaskView::Windows && now_ms >= self.tasks.next_preview {
                self.tasks.next_preview = now_ms.saturating_add(task_manager::PREVIEW_MS);
                self.mark_content(App::TaskManager);
                r = Redraw::Full;
            }
        }
        if let Some(t) = self.toast.as_mut().filter(|t| t.since == 0) {
            // A toast shown since the last tick starts its time now (and slides in from here).
            t.since = now_ms.max(1);
            t.until = t.since + t.stays();
            self.toast_damage();
            r = Redraw::Full;
        }
        r
    }

    fn lock_press(&mut self, p: &mut dyn Provider) -> Redraw {
        let (x, y) = self.over_at();
        let sign = self.typing_sign();
        let Some(l) = self.locked.as_mut() else { return Redraw::None };
        if l.pending { return Redraw::None; }
        if l.reset_link().is_some() && (x - self.w as f32 * 0.5).abs() <= 125.0
            && (y - (self.h as f32 * 0.5 + 69.0)).abs() <= 13.0 {
            l.toggle_reset();
            return Redraw::Full;
        }
        let g = lock::layout(self.w as f32, self.h as f32, l.people.len(), l.sel);
        let near = |cx: f32, cy: f32, r: f32| (x - cx) * (x - cx) + (y - cy) * (y - cy) <= r * r;
        if sign.is_some_and(|r| r.contains(x, y)) { return self.turn_keyboard(p); }
        for (i, (ax, ay, r)) in g.avatars.iter().enumerate() {
            if near(*ax, *ay, r + 6.0) {
                if i != l.sel { l.sel = i; l.reset_fields(); l.msg.clear(); l.err = false; self.trace.push(format!("lock: user {}", l.people[i].name)); }
                return Redraw::Full;
            }
        }
        if near(g.arrow.0, g.arrow.1, g.arrow.2 + 4.0) && !l.pin.is_empty() { l.submit(); return Redraw::Full; }
        for (bx, by, a) in g.power {
            if near(bx, by, 26.0) {
                if l.issued.is_some() { l.toggle_reset(); }
                self.lock_power(a, p);
                return Redraw::Full;
            }
        }
        Redraw::None
    }

    fn lock_power(&mut self, a: crate::provider::Power, p: &mut dyn Provider) {
        self.trace.push(format!("lock: power {:?}", a));
        if let (Err(e), Some(l)) = (p.power(a), self.locked.as_mut()) { l.msg = e; l.err = true; }
    }

    fn lock_key(&mut self, k: Key, p: &mut dyn Provider) -> Redraw {
        let k = self.over_key(k);
        let power = lock::layout(self.w as f32, self.h as f32, 1, 0).power;
        let Some(l) = self.locked.as_mut() else { return Redraw::None };
        if l.pending { return Redraw::None; }
        // The power buttons: Down or Tab goes to them, and typing goes back to the field.
        let tab = l.mode != SignInMode::EnrollAdmin || l.reset_link().is_none();
        l.button = match (l.button, k) {
            (None, Key::Down) => Some(0),
            (None, Key::Tab) if tab => Some(0),
            (None, Key::BackTab) if tab => Some(power.len() - 1),
            (Some(i), Key::Right | Key::Tab) if i + 1 < power.len() => Some(i + 1),
            (Some(i), Key::Right) => Some(i),
            (Some(i), Key::Left) => Some(i.saturating_sub(1)),
            (Some(i), Key::BackTab) if i > 0 => Some(i - 1),
            (Some(i), Key::Enter | Key::Char(' ')) => { self.lock_power(power[i].2, p); return Redraw::Full; }
            (Some(_), Key::Tab | Key::BackTab | Key::Up | Key::Escape) => None,
            (_, k) => { l.button = None; return self.lock_field_key(k); }
        };
        Redraw::Full
    }

    /// A key in the field of the sign-in screen.
    fn lock_field_key(&mut self, k: Key) -> Redraw {
        let Some(l) = self.locked.as_mut() else { return Redraw::None };
        if l.mode == SignInMode::Blocked { return Redraw::None; }
        if l.issued.is_some() {
            return match k {
                Key::Enter | Key::Escape => { l.toggle_reset(); Redraw::Full }
                _ => Redraw::None,
            };
        }
        match k {
            Key::Char(c) if !c.is_control() => { if l.pin.len() + c.len_utf8() <= 64 { l.pin.push(c); } l.err = false; }
            Key::Backspace => { l.pin.pop(); }
            Key::Escape if l.resetting => l.toggle_reset(),
            Key::Escape => { l.reset_fields(); l.msg.clear(); l.err = false; }
            Key::Tab | Key::BackTab if l.mode == SignInMode::EnrollAdmin && l.reset_link().is_some() => l.toggle_reset(),
            Key::Enter => l.submit(),
            Key::Left | Key::Right if l.mode == SignInMode::SignIn => {
                let n = l.people.len().max(1);
                l.sel = if k == Key::Left { (l.sel + n - 1) % n } else { (l.sel + 1) % n };
                l.reset_fields(); l.msg.clear(); l.err = false;
                let who = l.people.get(l.sel).map(|x| x.name.clone()).unwrap_or_default();
                self.trace.push(format!("lock: user {}", who));
            }
            _ => return Redraw::None,
        }
        Redraw::Full
    }

    /// A PIN or passphrase on the command line shows as dots while it is typed. (The first word is none, whatever it is.)
    fn hide_secret(&mut self, p: &dyn Provider) {
        let t = &mut self.term;
        t.secret = if t.input.contains(char::is_whitespace) { p.secret_at(&t.input) } else { None };
    }

    fn run_command(&mut self, p: &mut dyn Provider) {
        let line = self.term.take_input();
        let private = p.private_command(&line);
        let shown = if let Some(command) = private { format!("{}{}{} [arguments hidden]", PROMPT, self.term.prompt, command) }
            else { format!("{}{}{}", PROMPT, self.term.prompt, line) };
        self.term.push(shown);
        if private.is_none() && !line.trim().is_empty() && self.term.history.last() != Some(&line) { self.term.history.push(line.clone()); }
        self.term.hist_pos = self.term.history.len();
        // Job control belongs to the Terminal: its stopped programs go on (in the background either way).
        if matches!(line.trim(), "fg" | "bg") {
            let n = p.job_control(false);
            self.term.push(format!("{}{}", crate::provider::style::DIM, if n == 0 { String::from("no stopped programs") } else { format!("continued {} program{}", n, if n == 1 { "" } else { "s" }) }));
            self.term.scroll = 0;
            self.mark(App::Terminal);
            return;
        }
        if let Some(out) = self.desktop_command(&line, p) {
            // Desktop commands answer in the Terminal; the log gets the command and the same lines (none carries
            // clipboard text), as for the shell's commands.
            self.trace.push(format!("cmd: {}{}", self.term.prompt, line));
            for l in out { self.trace.push(format!("desk: {}", l.chars().filter(|c| *c as u32 >= 0x20).collect::<String>())); self.term.push(l); }
            self.term.scroll = 0;
            self.mark(App::Terminal);
            return;
        }
        let r = p.run(&line);
        for l in r.lines { self.term.push(l); }
        for e in r.effects { self.apply(e, p); }
        // (It may have installed something, or removed it.)
        self.meet_all(p);
        self.term.prompt = p.prompt();
        self.term.scroll = 0;
        self.mark(App::Terminal);
    }

    fn complete(&mut self, p: &mut dyn Provider) {
        if self.term.input.contains(' ') { return; }
        let pre = self.term.input.clone();
        let m = p.complete(&pre);
        if m.len() == 1 { self.term.set_input(format!("{} ", m[0])); }
        else if m.len() > 1 {
            self.term.push(format!("{}{}{}", PROMPT, self.term.prompt, pre));
            self.term.push(format!("{}{}", crate::provider::style::DIM, m.join("  ")));
        }
    }

    // ------------------------------------------------------------ events

    pub fn handle(&mut self, ev: Event, p: &mut dyn Provider) -> Redraw {
        let m = self.comp.marks();
        let r = self.handle_inner(ev, p);
        if !matches!(ev, Event::Pointer { .. }) { self.again_used(); }
        let r = if self.announce() && r == Redraw::None { Redraw::Full } else { r };
        self.settle(m, r)
    }

    /// Whether a key that is held down does more than its first press: what moves the keyboard's place, and what types, in
    /// text. A held Enter, Space or letter does not press a button again, confirm the question it raised, or run a command
    /// many times. In a program's window it is the same, as far as the program says what has the keyboard.
    fn goes_on(&self, k: Key) -> bool {
        match k {
            Key::Up | Key::Down | Key::Left | Key::Right | Key::Home | Key::End | Key::PageUp | Key::PageDown | Key::Shift(_) | Key::Tab | Key::BackTab | Key::CycleWindow(_) => true,
            Key::Volume(by) => by != 0,
            Key::Char(_) | Key::Backspace | Key::Delete | Key::Erase | Key::Enter | Key::Ctrl(_) => {
                let program = matches!(self.keyboard_app(), Some(App::Client(_)));
                let types = !matches!(k, Key::Enter | Key::Ctrl(_));
                self.a11y_tree().focused().is_some_and(|n| match n.role {
                    crate::a11y::Role::TextField => types || program,
                    // A program that says nothing about its window.
                    crate::a11y::Role::Window => program,
                    _ => false,
                })
            }
            _ => false,
        }
    }

    fn handle_inner(&mut self, ev: Event, p: &mut dyn Provider) -> Redraw {
        let ev = match ev {
            Event::Key(Key::Stroke(s)) | Event::Held(Key::Stroke(s)) => match self.stroke(s, matches!(ev, Event::Held(_)), p) { Ok(e) => e, Err(r) => { self.last_input = self.now; self.led_by(true); return r; } },
            e => e,
        };
        let ev = match ev { Event::Held(k) if !self.goes_on(k) => return Redraw::None, Event::Held(k) => Event::Key(k), e => e };
        self.last_input = self.now;
        match ev {
            Event::With { ctrl, shift } => { self.with_next = (ctrl, shift); return Redraw::None; }
            Event::Button(true) => self.with = core::mem::take(&mut self.with_next),
            _ => {}
        }
        let ev = match ev { Event::Key(k) => { let (k, shift) = k.plain(); self.shift = shift; Event::Key(if k == Key::Copy && self.focused() != Some(App::Terminal) { Key::Ctrl('c') } else { k }) } e => e };
        // The magnifier works everywhere, the lock screen and prompts included.
        if let Event::Key(Key::Zoom(d)) = ev { return self.zoom_key(d, p); }
        // So do the keys for the sound.
        if let Event::Key(Key::Volume(by)) = ev { return self.volume_key(by, p); }
        if ev == Event::Key(Key::Play) { return self.play_key(); }
        if ev == Event::Key(Key::NextKeyboard) { return self.turn_keyboard(p); }
        self.led_by(matches!(ev, Event::Key(_)));
        self.keep_zoom(p);
        if self.locked.is_some() {
            return match ev {
                Event::Pointer { x, y } => { self.cursor = self.onto_outputs(x, y); Redraw::Cursor }
                Event::Button(down) => {
                    if down == self.button { return Redraw::None; }
                    self.button = down;
                    if down { self.lock_press(p) } else { Redraw::None }
                }
                Event::Key(k) => self.lock_key(k, p),
                Event::Wheel(_) | Event::Held(_) | Event::With { .. } | Event::Menu => Redraw::None,
            };
        }
        if let Event::Key(Key::Shot(what)) = ev { return self.shoot(what); }
        if let Some(r) = self.pick_event(ev) { return r; }
        // Escape ends a drag, and so do the other button and a question on the screen.
        let asked = self.asked();
        if (asked || matches!(ev, Event::Menu | Event::Key(Key::Escape))) && self.drag_ends() && !asked { self.trace.push(String::from("drag: given up")); return Redraw::Full; }
        if self.elevate.is_some() { return self.elevate_event(ev, p); }
        if self.prompt.is_some() { return self.prompt_event(ev, p); }
        if self.sheet.is_some() { return self.sheet_event(ev, p); }
        if self.asking.is_some() { return self.asking_event(ev, p); }
        if let Some(r) = self.keys_event(ev, p) { return r; }
        if let Some(r) = self.glance_event(ev, p) { return r; }
        if let Some(r) = self.menu_event(ev, p) { return r; }
        match ev {
            Event::Pointer { x, y } => {
                self.cursor = self.onto_outputs(x, y);
                if let Some((app, grab)) = self.bar_drag.filter(|_| self.button) { return self.bar_moved(app, grab); }
                if self.time_drag && self.button { return self.time_moved(); }
                if self.sound.held && self.button { return self.sound_moved(p); }
                if self.term_drag.is_some() && self.button { return self.term_select(); }
                if self.files.band.is_some() && self.button { return self.band_moved(); }
                // A drag that began in a program window's content goes on being that window's.
                if let Some((id, slot)) = self.press_client.filter(|_| self.button) {
                    if let Some(pt) = self.client_point(slot) { self.pointer_event(id, SURF_PTR_MOVE, pt); }
                    return Redraw::Cursor;
                }
                if self.shelf.held.is_some() && self.button { return self.shelf_carry(); }
                if self.file_drag.is_some() && self.button { return self.file_moved(); }
                if self.text_drag.is_some() && self.button { return self.text_moved(); }
                if let Some((app, edges, r0, px, py)) = self.resize {
                    if let Some(i) = self.idx(app) {
                        let (dx, dy) = (self.cursor.0 as f32 - px, self.cursor.1 as f32 - py);
                        let mut r = r0;
                        let b = self.bounds();
                        let (least, most) = self.size_range(app).unwrap_or(((r0.w, r0.h), (r0.w, r0.h)));
                        if edges & 2 != 0 { r.w = (r0.w + dx).clamp(least.0, (b.2 as f32 - r0.x).min(most.0).max(least.0)); }
                        if edges & 1 != 0 { let w = (r0.w - dx).clamp(least.0, (r0.x + r0.w).min(most.0).max(least.0)); r.x = r0.x + r0.w - w; r.w = w; }
                        if edges & 4 != 0 { r.h = (r0.h + dy).clamp(least.1, (b.3 as f32 - r0.y).min(most.1).max(least.1)); }
                        let (r, cur) = (r.snap(), self.wins[i].r);
                        if (r.x, r.y, r.w, r.h) != (cur.x, cur.y, cur.w, cur.h) {
                            self.wins[i].r = r; self.wins[i].placed = None; self.wins[i].dirty = true;
                            let f = self.comp.fold;
                            self.dirty_region(win_extent(f, cur));
                            self.dirty_region(win_extent(f, r));
                            if let App::Client(slot) = app { self.ask_size(slot); }
                            return Redraw::Full;
                        }
                    }
                    return Redraw::Cursor;
                }
                if let Some((app, ox, oy)) = self.drag {
                    let lifted = self.lift.as_ref().is_some_and(|l| l.app == app);
                    if let Some(i) = self.idx(app) {
                        let (lo, _, hi, bottom) = self.bounds();
                        let (nx, ny) = self.within(self.cursor.0 as f32 - ox, self.cursor.1 as f32 - oy, self.wins[i].r.w, (lo, hi, bottom));
                        let wr = &mut self.wins[i].r;
                        if nx != wr.x || ny != wr.y {
                            let old = *wr;
                            wr.x = nx; wr.y = ny;
                            let new = *wr;
                            self.wins[i].placed = None;
                            // On a GPU layer a move changes only the layer's place (`update_lift`).
                            if lifted { self.comp.layer_moved(); return Redraw::Full; }
                            // A move changes only where the window, its shadow and its outline were and are.
                            let f = self.comp.fold;
                            self.dirty_region(win_extent(f, old));
                            self.dirty_region(win_extent(f, new));
                            return Redraw::Full;
                        }
                    }
                    // The pointer is drawn in the layer: it moved within it, so the layer is painted again.
                    if lifted { self.comp.layer_moved(); return Redraw::Full; }
                }
                if self.button { Redraw::Cursor } else { self.shelf_hover() }
            }
            Event::Button(down) => {
                if down == self.button { return Redraw::None; }
                self.button = down;
                // (Let go of while the screen was locked, say: that went nowhere.)
                if down { (self.time_drag, self.sound.held) = (false, false); }
                if !down {
                    if core::mem::take(&mut self.sound.held) { return Redraw::None; }
                    if self.bar_drag.take().is_some() { return Redraw::None; }
                    if core::mem::take(&mut self.time_drag) { if let Some((to, _)) = self.player.aim { self.player_to(to); } return Redraw::Full; }
                    if self.term_drag.take().is_some() { self.term_selected(); return Redraw::None; }
                    if let Some(b) = self.files.band.take() { return if b.moved { self.files_chose(); Redraw::Full } else { Redraw::None }; }
                    if let Some((id, slot)) = self.press_client.take() {
                        if let Some(pt) = self.client_point(slot) { self.pointer_event(id, SURF_PTR_UP, pt); }
                    }
                }
                if down {
                    // One that something else ended (a question on the screen) is over.
                    self.drag_ends();
                    self.stop_placing(true);
                    self.count_press();
                    let had_keyboard_focus = self.shelf_focus.take().is_some() || self.keyboard_window;
                    self.keyboard_window = false;
                    let result = self.press(p);
                    if had_keyboard_focus { self.dirty_all(); return Redraw::Full; }
                    return result;
                }
                if let Some(r) = self.shelf_release(p) { return r; }
                if self.text_drag.is_some() { return self.drop_text(p); }
                if let Some(d) = self.file_drag.take() {
                    if self.files.over.take().is_some() { self.mark_content(App::Files); }
                    if d.moved { self.drop_file(d.path, p); return Redraw::Full; }
                    // A click on what was chosen already: of several it chooses that one, and one alone it opens.
                    if d.again && self.files.items.get(d.item).is_some_and(|i| Self::join(&self.files.path, &i.name) == d.path) {
                        if self.files.more.is_empty() { self.open_item(d.item, p); } else { self.files.choose(Some(d.item)); self.mark_content(App::Files); }
                        return Redraw::Full;
                    }
                }
                if let Some((app, _, _, _, _)) = self.resize.take() {
                    if let Some(i) = self.idx(app) {
                        let r = self.wins[i].r;
                        self.trace.push(format!("wm: resized {} to {}x{}", app.name(), r.w as i32, r.h as i32));
                    }
                }
                if let Some((app, _, _)) = self.drag.take() {
                    if let Some(i) = self.idx(app) {
                        let r = self.wins[i].r;
                        self.trace.push(format!("wm: moved {} to {},{}", app.name(), r.x as i32, r.y as i32));
                    }
                    // The window goes back into the desktop now, not with the next frame something else asks for.
                    if self.lift.is_some() { return Redraw::Full; }
                }
                Redraw::None
            }
            Event::Key(k) => self.key(k, p),
            Event::Wheel(n) => self.wheel(n, p),
            Event::Menu => self.menu_here(),
            Event::Held(_) | Event::With { .. } => Redraw::None, // it became a key above
        }
    }

    // ------------------------------------------------------------ scrolling

    /// What scrolls in window `i`: its bar's track in the window, how much there is, how much shows, and from where.
    /// Pixels in Files, pages in the Task Manager, rows or lines elsewhere.
    fn scrolls(&mut self, i: usize) -> Option<(Rect, f32, f32, f32)> {
        let (app, r) = (self.wins[i].app, self.wins[i].r);
        let none = Rect::new(0.0, 0.0, 0.0, 0.0);
        Some(match app {
            App::Files => { let g = apps::files_layout(&self.files, r.w, r.h, self.files.scroll); (g.track(r.w), g.height, g.view, g.scroll) }
            App::Terminal => {
                let (total, rows) = apps::term_extent(&mut self.fonts, &self.term, r.w, r.h);
                (apps::term_track(r.w, r.h), total as f32, rows as f32, total.saturating_sub(rows + self.term.scroll) as f32)
            }
            App::Notes => { let (total, last) = apps::notes_extent(&mut self.fonts, &self.notes, r.w, r.h); (apps::notes_track(r.w, r.h), total as f32, (total - last) as f32, self.notes.scroll.min(last) as f32) }
            // These say themselves that there is more above or below.
            App::Software if self.soft.sel.is_none() => {
                let (n, shown) = if self.soft.tab == sysui::SOFT_HISTORY { (self.soft.history.len(), sysui::soft_history_capacity(r.h)) } else { (self.soft.visible().len(), self.soft.capacity(r.h)) };
                (none, n as f32, shown as f32, self.soft.top as f32)
            }
            App::TaskManager => {
                let l = TaskLayout::new(r.w, r.h, self.tasks.view.rows());
                if let Some(d) = &self.tasks.detail { return Some((none, d.len() as f32, l.detail_lines() as f32, self.tasks.detail_top as f32)); }
                let pages = self.tasks.count(self.wins.len()).div_ceil(l.capacity);
                (none, pages as f32, 1.0, self.tasks.page as f32)
            }
            App::Settings if self.settings.page == crate::region::PAGE => (none, self.settings.region.shown.len() as f32, crate::region::capacity(sysui::settings_page(r).h) as f32, self.settings.region.top as f32),
            App::Settings if self.settings.page == 1 => (none, self.settings.perms.rows.len() as f32, sysui::perm_capacity(sysui::settings_page(r).h) as f32, self.settings.perms.top as f32),
            _ => return None,
        })
    }

    /// Scrolls window `i` to `at`, as far as there is something. Whether it moved.
    fn scroll_to(&mut self, i: usize, at: f32) -> bool {
        let Some((_, total, shown, was)) = self.scrolls(i) else { return false };
        let at = at.clamp(0.0, (total - shown).max(0.0));
        let app = self.wins[i].app;
        match app {
            App::Files => self.files.scroll = at,
            App::Terminal => self.term.scroll = (total - shown - at).max(0.0) as usize,
            App::Notes => self.notes.scroll = at as usize,
            App::Software => self.soft.top = at as usize,
            App::Settings if self.settings.page == crate::region::PAGE => self.settings.region.top = at as usize,
            App::Settings => self.settings.perms.top = at as usize,
            App::TaskManager if self.tasks.detail.is_some() => self.tasks.detail_top = at as usize,
            App::TaskManager => if at != was { let l = TaskLayout::new(self.wins[i].r.w, self.wins[i].r.h, self.tasks.view.rows()); self.task_page(&l, total as usize * l.capacity, at > was); },
            _ => return false,
        }
        if at == was { return false; }
        self.mark_content(app);
        true
    }

    /// The wheel turned by `n` steps, down for more than 0: what is under the pointer scrolls, in front or not.
    fn wheel(&mut self, n: i32, p: &mut dyn Provider) -> Redraw {
        let n = n.clamp(-100, 100);
        let (x, y) = self.over_at();
        let w = self.w as f32;
        if self.centre.open && centre::panel_rect(w).contains(x, y) {
            if !self.centre.scroll(n as isize) { return Redraw::None; }
            self.present_rect(centre::panel_extent(w));
            return Redraw::Full;
        }
        if let Some(r) = self.sound_wheel(n, x, y, p) { return r; }
        if self.find_open || self.switcher.is_some() || self.wifi.as_ref().is_some_and(|m| wifimenu::panel_rect(w, m).contains(x, y)) { return Redraw::None; }
        let x = self.cursor.0 as f32;
        let Some(i) = (0..self.wins.len()).rev().find(|&i| !self.wins[i].min && self.wins[i].r.contains(x, y)) else { return Redraw::None };
        if let App::Client(slot) = self.wins[i].app {
            let (Some(c), Some((cx, cy))) = (self.clients.iter().find(|c| c.slot == slot), self.client_point(slot)) else { return Redraw::None };
            if cx < 0 || cy < 0 || cx as usize >= c.w || cy as usize >= c.h { return Redraw::None; }
            let (id, at) = (c.id, cx | cy << 16);
            // Steps not yet handed out are added up.
            match self.surface_events.last_mut().filter(|e| e.0 == id && e.1 == SURF_EV_SCROLL && e.2 == at) {
                Some(last) => last.3 += n,
                None => self.surface_events.push((id, SURF_EV_SCROLL, at, n)),
            }
            return Redraw::None;
        }
        let step = match self.wins[i].app { App::Files => 2.0 * apps::ROW_H, App::Terminal | App::Notes => 3.0, _ => 1.0 };
        let Some((_, _, _, at)) = self.scrolls(i) else { return Redraw::None };
        if self.scroll_to(i, at + n as f32 * step) { Redraw::Full } else { Redraw::None }
    }

    /// A press at (`lx`, `ly`) in window `i`: on its scroll bar the handle is taken, or a page turned beside it.
    fn bar_press(&mut self, i: usize, lx: f32, ly: f32) -> bool {
        let Some((track, total, shown, at)) = self.scrolls(i) else { return false };
        let Some(handle) = apps::bar_handle(track, total, shown, at) else { return false };
        // A little more than what is drawn, up to where the window's edge is taken to resize it.
        if lx < track.x - 4.0 || ly < track.y || ly >= track.y + track.h { return false; }
        // The Terminal's shows, and works, only while older lines are looked at.
        let app = self.wins[i].app;
        if app == App::Terminal && self.term.scroll == 0 { return false; }
        if ly >= handle.y && ly < handle.y + handle.h { self.bar_drag = Some((app, ly - handle.y)); }
        else { self.scroll_to(i, if ly < handle.y { at - shown * 0.9 } else { at + shown * 0.9 }); }
        true
    }

    /// The pointer moved with the handle of `app`'s scroll bar held `grab` below its top.
    fn bar_moved(&mut self, app: App, grab: f32) -> Redraw {
        let Some(i) = self.idx(app) else { return Redraw::Cursor };
        let ly = self.cursor.1 as f32 - self.wins[i].r.y;
        let Some((track, total, shown, at)) = self.scrolls(i) else { return Redraw::Cursor };
        let Some(handle) = apps::bar_handle(track, total, shown, at) else { return Redraw::Cursor };
        let free = (track.h - handle.h).max(1.0);
        let to = ((ly - grab - track.y) / free).clamp(0.0, 1.0) * (total - shown);
        if self.scroll_to(i, if app == App::Files { to as i32 as f32 } else { (to + 0.5) as i32 as f32 }) { Redraw::Full } else { Redraw::Cursor }
    }

    fn press(&mut self, p: &mut dyn Provider) -> Redraw {
        let (x, y) = self.over_at();
        let wf = self.w as f32;
        let batt = self.battery.is_some();
        let inside = |r: (f32, f32, f32, f32)| x >= r.0 && y >= r.1 && x < r.0 + r.2 && y < r.1 + r.3;
        if self.find_open {
            let fr = chrome::find_rect(wf, self.hits.len());
            if inside(fr) {
                for i in 0..self.hits.len() {
                    let ry = chrome::find_row_y(wf, i);
                    if y >= ry && y < ry + 48.0 { self.sel = i; self.activate_find(p); return Redraw::Full; }
                }
                return Redraw::None;
            }
            if !inside(chrome::bar_find_pill(wf, batt)) { self.set_find(false, p); return Redraw::Full; }
        }
        if self.switcher.is_some() { self.hide_switcher(); }
        if self.centre.open {
            if centre::panel_rect(wf).contains(x, y) { self.centre_click(x, y, p); return Redraw::Full; }
            if !centre::clock_rect(wf).contains(x, y) { self.set_centre(false); return Redraw::Full; }
        }
        if let Some(m) = self.wifi.as_ref() {
            if wifimenu::panel_rect(wf, m).contains(x, y) {
                match wifimenu::hit(wf, m, x, y) {
                    Some(wifimenu::Hit::Net(i)) => self.wifi_pick(i, p),
                    Some(wifimenu::Hit::Disconnect) => self.wifi_disconnect(p),
                    _ => {}
                }
                return Redraw::Full;
            }
            if !wifimenu::icon_rect(wf, batt).contains(x, y) { self.set_wifi(false, p); return Redraw::Full; }
        }
        if self.sound.open {
            if let Some(r) = self.sound_press(x, y, p) { return r; }
            if !inside(chrome::bar_speaker(wf, batt)) { self.set_sound(false); return Redraw::Full; }
        }
        if self.toast_press(x, y, p) { return Redraw::Full; }
        // Bar (on the primary output; an extended output above it has none).
        if y >= 0.0 && y < BAR_H && x >= 0.0 && x < wf {
            if centre::clock_rect(wf).contains(x, y) { let o = !self.centre.open; self.set_centre(o); return Redraw::Full; }
            if inside(chrome::bar_avatar(wf)) { self.lock("bar", p); return Redraw::Full; }
            if inside(chrome::bar_speaker(wf, batt)) { let o = !self.sound.open; self.set_sound(o); return Redraw::Full; }
            if wifimenu::icon_rect(wf, batt).contains(x, y) { let o = self.wifi.is_none(); self.set_wifi(o, p); return Redraw::Full; }
            if inside(chrome::bar_find_pill(wf, batt)) { let o = !self.find_open; self.set_find(o, p); return Redraw::Full; }
            if self.desks_used().is_some() { if let Some(n) = chrome::bar_desk_at(wf, batt, x) { self.go_desk(n, false); return Redraw::Full; } }
            if self.typing_sign().is_some_and(|r| r.contains(x, y)) { return self.turn_keyboard(p); }
            if let Some(t) = self.menu_under(x, y) {
                self.open_menu(t, false, p);
                if let Some(m) = &mut self.menu { m.held = true; }
                return Redraw::Full;
            }
            if inside(chrome::bar_mark()) { self.ensure_open(App::Settings, p); return Redraw::Full; }
            return Redraw::None;
        }
        // Shelf.
        let place = self.shelf_place();
        if place.contains(x, y) {
            let Some(it) = place.at(x) else { return Redraw::None };
            return self.shelf_press(it);
        }
        // Windows, top-most first.
        let x = self.cursor.0 as f32;
        for i in (0..self.wins.len()).rev() {
            if self.wins[i].min || !self.wins[i].r.contains(x, y) { continue; }
            let top = self.wins.len() - 1;
            let raised = i != top;
            if raised { self.raise(i); }
            // Starting a drag or a resize changes nothing on screen by itself.
            let held = if raised { Redraw::Full } else { Redraw::None };
            let (app, r) = (self.wins[top].app, self.wins[top].r);
            let (dx, dy) = (x - r.x, y - r.y);
            let (lx, ly) = self.point_in(app, r, x, y);
            // Resize grips: left/right/bottom edges and the bottom corners.
            let mut edges = 0u8;
            if dx < EDGE { edges |= 1; }
            if dx >= r.w - EDGE { edges |= 2; }
            if ly >= r.h - EDGE { edges |= 4; }
            if ly >= r.h - CORNER && dx < CORNER { edges |= 1 | 4; }
            if ly >= r.h - CORNER && dx >= r.w - CORNER { edges |= 2 | 4; }
            if self.size_range(app).is_none() { edges = 0; }
            if edges != 0 && ly >= TITLE_H {
                self.resize = Some((app, edges, r, x, y));
                self.trace.push(format!("wm: resize {}", app.name()));
                return held;
            }
            if ly < TITLE_H {
                let right = r.w - 8.0;
                let hit = |cx: f32| (lx - cx).abs() <= 12.0 && (ly - TITLE_H * 0.5).abs() <= 12.0;
                if hit(right - 16.0) { self.close(app); return Redraw::Full; }
                if hit(right - 44.0) { self.toggle_max(top); return Redraw::Full; }
                if hit(right - 72.0) { self.minimise(top); return Redraw::Full; }
                if let Some(r) = self.title_press(top, lx, ly, p) { return r; }
                self.drag = Some((app, dx, dy));
                self.trace.push(format!("wm: drag {}", app.name()));
                return held;
            }
            if let App::Client(slot) = app {
                if let Some(c) = self.clients.iter().find(|c| c.slot == slot) {
                    let (cx, cy) = (lx as i32, (ly - TITLE_H) as i32);
                    if cx >= 0 && cy >= 0 && (cx as usize) < c.w && (cy as usize) < c.h {
                        let id = c.id;
                        // The press first: a program that reads it knows to take the click that follows as
                        // the same press (programs of ABI 1.15 to 1.21 read only the click).
                        self.press_client = Some((id, slot));
                        self.pointer_event(id, SURF_PTR_DOWN, (cx, cy));
                        self.surface_events.push((id, SURF_EV_CLICK, cx, cy));
                    }
                }
                return Redraw::Full;
            }
            if self.bar_press(top, lx, ly) { return Redraw::Full; }
            // What is pressed may take the keyboard after this.
            self.control_reset(app);
            if app == App::Terminal { self.term_press(lx, ly, r); }
            if app == App::Files {
                // A press on something may become a drag (onto a program window, a folder or a place).
                self.file_drag = self.files_click(lx, ly, r.w, r.h, true, p)
                    .map(|(item, again)| Dragged { path: Self::join(&self.files.path, &self.files.items[item].name), item, x: self.cursor.0, y: self.cursor.1, moved: false, again });
            }
            if app != App::Files { self.body_press(app, lx, ly, r, p); }
            return Redraw::Full;
        }
        Redraw::None
    }

    /// A press on a control in the title bar of window `i`, at a point of the window (close, minimise and maximise are
    /// the window's). None: there is none.
    fn title_press(&mut self, i: usize, lx: f32, ly: f32, p: &mut dyn Provider) -> Option<Redraw> {
        let (app, r) = (self.wins[i].app, self.wins[i].r);
        if app == App::Files && apps::up_button().contains(lx, ly) && self.files.path != "/" {
            let up = aurafs_parent(&self.files.path);
            self.navigate(&up, p);
            return Some(Redraw::Full);
        }
        if let Some(k) = filelist::view_buttons(r.w).filter(|_| app == App::Files).and_then(|b| b.iter().position(|b| b.contains(lx, ly))) {
            self.files_view(filelist::View { how: filelist::How::ALL[k], ..self.files.view }, p);
            return Some(Redraw::Full);
        }
        let room = if app == App::Files { filelist::view_room(r.w) } else { 0.0 };
        let prints = match app { App::Files => self.files.printable().is_some(), App::Notes => !self.notes.path.is_empty(), _ => false };
        if prints && printsheet::title_button(r.w - room).contains(lx, ly) { return Some(self.open_sheet(p)); }
        if app == App::Notes && !self.notes.path.is_empty() && printsheet::edit_button(r.w).contains(lx, ly) { return Some(self.edit_notes(p)); }
        if app == App::Files {
            self.lay_out();
            let last = self.files.trail.len().saturating_sub(1);
            if let Some(path) = self.files.trail.iter().take(last).find(|c| c.rect().contains(lx, ly)).map(|c| c.path.clone()) {
                self.navigate(&path, p);
                return Some(Redraw::Full);
            }
        }
        None
    }

    /// Where a key takes the screen reader in a text of `n` lines, of which `fit` show. It goes through all of them, also
    /// when they all show and there is nothing to scroll.
    fn read_line(k: Key, at: usize, n: usize, fit: usize) -> usize {
        match k { Key::Up => at.saturating_sub(1), Key::Down => at + 1, Key::PageUp => at.saturating_sub(fit), Key::PageDown => at + fit, Key::Home => 0, _ => n }.min(n.saturating_sub(1))
    }

    /// A press in one of the system's windows, under its title bar.
    fn body_press(&mut self, app: App, lx: f32, ly: f32, r: Rect, p: &mut dyn Provider) {
        match app {
            App::Files => { self.files_click(lx, ly, r.w, r.h, false, p); }
            App::TaskManager => self.task_click(lx, ly, r, p),
            App::Settings => self.settings_click(lx, ly, r, p),
            App::Software => self.soft_click(lx, ly, r, p),
            App::Player => {
                let (bx, by) = apps::player_button(r.w, r.h);
                if (lx - bx) * (lx - bx) + (ly - by) * (ly - by) <= 24.0 * 24.0 { self.media_requests.push(MediaCtl::Toggle); self.trace.push(String::from("player: toggle")); }
                if self.player.seekable() && apps::player_bar(r.w, r.h).contains(lx, ly) {
                    // It is there once the button is up.
                    self.player.aim = Some((apps::player_moment(r.w, r.h, lx, self.player.dur_ms), u64::MAX));
                    self.time_drag = true;
                    self.mark(App::Player);
                }
            }
            _ => {}
        }
    }

    /// The pointer moved with the Player's place.
    fn time_moved(&mut self) -> Redraw {
        let Some(i) = self.idx(App::Player) else { self.time_drag = false; return Redraw::Cursor };
        let r = self.wins[i].r;
        let to = apps::player_moment(r.w, r.h, self.cursor.0 as f32 - r.x, self.player.dur_ms);
        if self.player.aim.is_some_and(|a| a.0 == to) { return Redraw::Cursor; }
        self.player.aim = Some((to, u64::MAX));
        self.mark(App::Player);
        Redraw::Full
    }
    /// Takes the Player to a moment.
    fn player_to(&mut self, ms: u64) {
        self.player.aim = Some((ms, self.now + 600));
        self.media_requests.push(MediaCtl::Seek(ms));
        self.trace.push(format!("player: go to {} ms", ms));
        self.mark(App::Player);
    }

    /// `held`: with the pointer, whose button is down now. Then the item that may be dragged, and whether it was chosen before.
    fn files_click(&mut self, lx: f32, ly: f32, w: f32, h: f32, held: bool, p: &mut dyn Provider) -> Option<(usize, bool)> {
        if self.files.work.is_some() && apps::files_stop(w, h).contains(lx, ly) { self.files_stop(p); return None; }
        if lx < RAIL_W {
            let (sx, sy, sw, sh) = apps::RAIL_SEARCH;
            if lx >= sx && ly >= sy && lx < sx + sw && ly < sy + sh { self.set_find(true, p); self.dirty_all(); return None; }
            for r in apps::rail_rows(&self.files.devices, h) {
                if r.rect().contains(lx, ly) { let t = apps::expand(&r.path, &self.home); self.navigate(&t, p); return None; }
            }
            return None;
        }
        let g = apps::files_layout(&self.files, w, h, self.files.scroll);
        if let Some(i) = g.at(lx, ly) {
            let (ctrl, shift) = if held { self.with } else { (false, false) };
            if ctrl || shift {
                if ctrl { self.files.toggle(i); } else { self.files.extend(i, &g.slots); }
                self.files_chose();
                return None;
            }
            if held && self.files.is_chosen(i) { return Some((i, true)); }
            if self.files.sel == Some(i) && self.files.more.is_empty() { self.open_item(i, p); return None; }
            self.files.choose(Some(i));
            self.files_chose();
            return Some((i, false));
        }
        self.lay_out();
        if let Some(by) = self.files.heads.iter().find(|h| h.1.contains(lx, ly)).map(|h| h.0) { self.files_view(self.files.view.sorted(by), p); return None; }
        // Beside the items: none is chosen any more, unless Ctrl or Shift is held, and a box may be drawn from here.
        let more = held && (self.with.0 || self.with.1);
        if self.files.sel.is_some() && !more { self.files.choose(None); self.mark_content(App::Files); }
        if held && ly > g.top && ly < g.top + g.view {
            let at = (lx, ly + g.scroll);
            self.files.band = Some(apps::Band { from: at, to: at, was: self.files.chosen(), moved: false });
        }
        None
    }
    /// Something else is chosen in Files now.
    fn files_chose(&mut self) {
        let n = self.files.chosen().len();
        if n > 1 { self.trace.push(format!("files: {n} chosen")); }
        else if let Some(i) = self.files.sel { self.trace.push(format!("files: select {}", self.files.items[i].name)); }
        self.mark_content(App::Files);
    }

    fn key(&mut self, k: Key, p: &mut dyn Provider) -> Redraw {
        if k == Key::Lock { self.lock("Super+L", p); return Redraw::Full; }
        if let Some(r) = self.placing_key(k) { return r; }
        if self.wifi.is_some() { let r = self.wifi_key(k, p); if r != Redraw::None || self.wifi.as_ref().is_some_and(|m| m.asking.is_some()) { return r; } }
        if let Some(r) = self.sound_panel_key(k, p) { return r; }
        if let Some(r) = self.centre_key(k, p) { return r; }
        // Unicode input method for the text fields (Terminal, Find): Ctrl+U, a hex code, Space or Enter.
        let text_field = self.find_open || (self.shelf_focus.is_none() && self.focused() == Some(App::Terminal));
        let k = match self.ime_key(k, text_field) { Some(k) => k, None => return Redraw::Full };
        if k == Key::FocusShelf {
            if self.find_open { self.set_find(false, p); }
            let first = self.shelf_place().items().first().map(|i| i.0).filter(|_| self.shelf_focus.is_none());
            self.set_shelf_focus(first);
            return Redraw::Full;
        }
        if k == Key::FocusMenus {
            if let Some(first) = self.bar_menus.first().map(|m| m.0) { self.open_menu(first, true, p); }
            return Redraw::Full;
        }
        if k == Key::ContextMenu { return self.menu_key(); }
        if k == Key::Notifications {
            if self.shelf_focus.is_some() { self.set_shelf_focus(None); }
            if self.find_open { self.set_find(false, p); }
            self.centre_keys();
            return Redraw::Full;
        }
        if k == Key::TaskManager {
            if self.shelf_focus.is_some() { self.set_shelf_focus(None); }
            if self.find_open { self.set_find(false, p); }
            self.ensure_open(App::TaskManager, p);
            return Redraw::Full;
        }
        if k == Key::ToggleFind {
            if self.shelf_focus.is_some() { self.set_shelf_focus(None); }
            let o = !self.find_open;
            self.set_find(o, p);
            return Redraw::Full;
        }
        if let Key::CycleWindow(reverse) = k {
            if self.find_open { self.set_find(false, p); }
            if self.shelf_focus.is_some() { self.set_shelf_focus(None); }
            // The built-in apps in their shelf order, then program windows in the order they opened.
            let mut order: Vec<App> = App::ALL.to_vec();
            order.extend(self.clients.iter().map(|c| App::Client(c.slot)));
            let active = self.focused().and_then(|app| order.iter().position(|&a| a == app));
            let len = order.len();
            let start = active.unwrap_or(if reverse { 0 } else { len - 1 });
            let mut chosen = None;
            for step in 1..=len {
                let slot = if reverse { (start + len - step) % len } else { (start + step) % len };
                if let Some(i) = self.idx(order[slot]).filter(|&i| !self.wins[i].min) {
                    self.keyboard_window = true;
                    chosen = Some(order[slot]);
                    self.raise(i);
                    break;
                }
            }
            // The switcher shows every open window in the same order, the one now in front highlighted.
            let open: Vec<App> = order.into_iter().filter(|&a| self.idx(a).is_some_and(|i| !self.wins[i].min)).collect();
            if let Some(r) = self.switcher_extent() { self.present_rect(r); }
            if open.len() > 1 {
                let sel = chosen.and_then(|a| open.iter().position(|&o| o == a)).unwrap_or(0);
                self.trace.push(format!("switcher: {} window(s), {} in front", open.len(), chosen.map(|a| a.name()).unwrap_or("-")));
                self.switcher = Some((open, sel, self.now + centre::SWITCHER_MS));
                if let Some(r) = self.switcher_extent() { self.present_rect(r); }
            } else { self.switcher = None; }
            return Redraw::Full;
        }
        if let Some(on) = self.shelf_focus { return self.shelf_key(on, k, p); }
        if self.find_open {
            match k {
                Key::Escape => { self.set_find(false, p); return Redraw::Full; }
                Key::Enter => { self.activate_find(p); return Redraw::Full; }
                Key::Char(c) => { if self.query.len() < 36 { self.query.push(c); self.refresh_hits(p); } }
                Key::Backspace => { self.query.pop(); self.refresh_hits(p); }
                Key::Up => self.sel = self.sel.saturating_sub(1),
                Key::Down => { if self.sel + 1 < self.hits.len() { self.sel += 1; } }
                _ => return Redraw::None,
            }
            // Typing and moving the selection change only the panel (at its tallest, with its shadow: blur 40
            // reaches 60 px, offset 18 down).
            self.present_rect(Self::find_extent(self.w as f32));
            return Redraw::Full;
        }
        match k {
            Key::Place(way) => return self.place_key(way),
            Key::Display(way) => return self.display_key(way),
            Key::Desk(to) => return self.desk_key(to, p),
            Key::MoveWindow | Key::SizeWindow => return self.start_placing(k == Key::SizeWindow),
            _ => {}
        }
        if matches!(k, Key::CloseWindow | Key::MaximizeWindow) {
            let Some(app) = self.focused() else { return Redraw::None; };
            self.keyboard_window = true;
            if k == Key::CloseWindow { self.close(app); }
            else if let Some(i) = self.idx(app) { self.toggle_max(i); }
            return Redraw::Full;
        }
        if let Some(App::Client(slot)) = self.focused() {
            let Some(id) = self.clients.iter().find(|c| c.slot == slot).map(|c| c.id) else { return Redraw::None };
            let ev = match k {
                Key::Char(c) => (SURF_EV_KEY, c as i32),
                Key::Enter => (SURF_EV_SPECIAL, SURF_KEY_ENTER), Key::Backspace => (SURF_EV_SPECIAL, SURF_KEY_BACKSPACE),
                Key::Escape => (SURF_EV_SPECIAL, SURF_KEY_ESCAPE), Key::Up => (SURF_EV_SPECIAL, SURF_KEY_UP),
                Key::Down => (SURF_EV_SPECIAL, SURF_KEY_DOWN), Key::Left => (SURF_EV_SPECIAL, SURF_KEY_LEFT),
                Key::Right => (SURF_EV_SPECIAL, SURF_KEY_RIGHT), Key::Tab => (SURF_EV_SPECIAL, SURF_KEY_TAB),
                Key::BackTab => (SURF_EV_SPECIAL, SURF_KEY_BACKTAB), Key::Home => (SURF_EV_SPECIAL, SURF_KEY_HOME),
                Key::End => (SURF_EV_SPECIAL, SURF_KEY_END), Key::Delete => (SURF_EV_SPECIAL, SURF_KEY_DELETE),
                Key::PageUp => (SURF_EV_SPECIAL, SURF_KEY_PAGE_UP), Key::PageDown => (SURF_EV_SPECIAL, SURF_KEY_PAGE_DOWN),
                Key::Ctrl(c) if c.is_ascii_graphic() => (SURF_EV_SPECIAL, SURF_KEY_CTRL | c.to_ascii_lowercase() as i32),
                _ => return Redraw::None,
            };
            self.surface_events.push((id, ev.0, ev.1, if self.shift { SURF_MOD_SHIFT } else { 0 }));
            return Redraw::None;
        }
        if k == Key::Ctrl('p') && matches!(self.focused(), Some(App::Files | App::Notes)) { return self.open_sheet(p); }
        if k == Key::Ctrl('e') && self.focused() == Some(App::Notes) { return self.edit_notes(p); }
        if k == Key::Ctrl('e') && self.focused() == Some(App::Files) {
            let Some(path) = self.files_text() else { return Redraw::None };
            self.start_app(EDITOR, &path, p);
            return Redraw::Full;
        }
        self.lay_out();
        // Where the window runs from the right, Left goes on and Right goes back (but not between the numbers of a date).
        let k = if self.focused().is_some_and(|a| self.turns(a)) && !(self.focused() == Some(App::Settings) && self.region_dates()) { k.read(true) } else { k };
        if let Some(r) = self.control_key(k, p) { return r; }
        match self.focused() {
            Some(App::TaskManager) => self.task_key(k, p),
            Some(App::Settings) => self.settings_key(k, p),
            Some(App::Software) => self.soft_key(k, p),
            Some(App::Terminal) => {
                if matches!(k, Key::PageUp | Key::PageDown) {
                    let i = self.wins.len() - 1;
                    let at = self.scrolls(i).map_or(0.0, |s| s.3);
                    return if self.scroll_to(i, if k == Key::PageUp { at - 10.0 } else { at + 10.0 }) { Redraw::Full } else { Redraw::None };
                }
                if let Some(r) = self.term_select_key(k) { return r; }
                let t = &mut self.term;
                match k {
                    Key::Enter => { self.run_command(p); return Redraw::Full; }
                    Key::Up => { if t.hist_pos > 0 { t.hist_pos -= 1; let h = t.history[t.hist_pos].clone(); t.set_input(h); } }
                    Key::Down => {
                        if t.hist_pos + 1 < t.history.len() { t.hist_pos += 1; let h = t.history[t.hist_pos].clone(); t.set_input(h); }
                        else { t.hist_pos = t.history.len(); t.set_input(String::new()); }
                    }
                    Key::Tab | Key::BackTab => self.complete(p),
                    // Ctrl+C: drop the typed line and interrupt the programs started from the Terminal.
                    Key::Ctrl('c') => {
                        t.push(format!("{}{}{}^C", PROMPT, t.prompt, t.shown_input()));
                        t.take_input();
                        let n = p.interrupt();
                        if n > 0 { self.term.push(format!("{}interrupt sent to {} program{}", crate::provider::style::DIM, n, if n == 1 { "" } else { "s" })); }
                        self.trace.push(format!("term: ctrl-c, {} interrupted", n));
                        self.term.scroll = 0;
                    }
                    // Ctrl+Z: stop the programs started from the Terminal (`fg` or `bg` continues them).
                    Key::Ctrl('z') => {
                        t.push(format!("{}{}{}^Z", PROMPT, t.prompt, t.shown_input()));
                        let n = p.job_control(true);
                        if n > 0 { self.term.push(format!("{}stopped {} program{}; fg continues", crate::provider::style::DIM, n, if n == 1 { "" } else { "s" })); }
                        self.trace.push(format!("term: ctrl-z, {} stopped", n));
                        self.term.scroll = 0;
                    }
                    // Ctrl+L: clear the screen (the scrollback goes too).
                    Key::Ctrl('l') => t.clear(),
                    // Ctrl+V: the clipboard's first line onto the command line (the Terminal has the focus).
                    Key::Ctrl('v') => {
                        let text = core::mem::take(&mut self.clipboard);
                        let n = self.term_type(&text, p);
                        self.clipboard = text;
                        self.trace.push(format!("clipboard: pasted into Terminal ({} character(s))", n));
                    }
                    k => {
                        if !t.edit(k) { return Redraw::None; }
                        if matches!(k, Key::Char(_)) { t.scroll = 0; }
                    }
                }
                self.hide_secret(p);
                self.mark_content(App::Terminal);
                Redraw::Full
            }
            Some(App::Files) => {
                let r = self.wins.last().map(|w| w.r).unwrap_or(Rect::new(0.0, 0.0, 770.0, 486.0));
                let g = apps::files_layout(&self.files, r.w, r.h, self.files.scroll);
                let n = g.slots.len();
                let pos = self.files.sel.and_then(|i| g.slots.iter().position(|s| s.item == i));
                let cols = g.cols;
                let next = match (k, pos) {
                    (Key::Right | Key::Down | Key::Left | Key::Up, None) if n > 0 => Some(0),
                    (Key::Right, Some(i)) => Some((i + 1).min(n.saturating_sub(1))),
                    (Key::Left, Some(i)) => Some(i.saturating_sub(1)),
                    (Key::Down, Some(i)) => Some(if i < g.cards {
                        // Below the last full row of folders the last folder comes first, then the files.
                        if i + cols < g.cards { i + cols } else if i / cols < (g.cards - 1) / cols { g.cards - 1 } else if g.cards < n { g.cards } else { i }
                    } else { (i + 1).min(n - 1) }),
                    (Key::Up, Some(i)) => Some(if i < g.cards { if i >= cols { i - cols } else { i } } else if i == g.cards && g.cards > 0 { ((g.cards - 1) / cols) * cols } else { i.saturating_sub(1) }),
                    (Key::Enter, Some(i)) => { let it = g.slots[i].item; self.open_item(it, p); return Redraw::Full; }
                    (Key::Backspace, _) => { let up = aurafs_parent(&self.files.path); self.navigate(&up, p); return Redraw::Full; }
                    (Key::Home, _) if n > 0 => Some(0),
                    (Key::End, _) if n > 0 => Some(n - 1),
                    (Key::PageUp | Key::PageDown, _) => {
                        let page = g.view - 40.0;
                        let i = self.wins.len() - 1;
                        return if self.scroll_to(i, g.scroll + if k == Key::PageDown { page } else { -page }) { Redraw::Full } else { Redraw::None };
                    }
                    (Key::Ctrl('c' | 'x') | Key::Copy, _) => return self.files_carry(k == Key::Ctrl('x')),
                    (Key::Ctrl('v'), _) => return self.files_paste(p),
                    (Key::Ctrl('n'), _) => return self.file_ask(Ask::Folder, p),
                    (Key::Rename, _) => return self.file_ask(Ask::Rename, p),
                    (Key::Delete, _) => return self.file_delete(self.shift, p),
                    (Key::Ctrl('z'), _) => return self.files_turn(apps::Turn::Undo, p),
                    (Key::Ctrl('y'), _) => return self.files_turn(apps::Turn::Redo, p),
                    (Key::Ctrl('a'), _) => { self.files.choose_all(); self.files_chose(); return Redraw::Full; }
                    (Key::Char(' '), _) => return self.glance_turn(p),
                    // The next one that begins with this letter.
                    (Key::Char(c), pos) if n > 0 => {
                        let low = |c: char| c.to_lowercase().next();
                        let from = pos.map_or(0, |i| i + 1);
                        let Some(i) = (0..n).map(|d| (from + d) % n).find(|&i| self.files.items[g.slots[i].item].name.chars().next().and_then(low) == low(c)) else { return Redraw::None };
                        self.trace.push(format!("files: select {}", self.files.items[g.slots[i].item].name));
                        Some(i)
                    }
                    (Key::Escape, Some(_)) => None,
                    (Key::Escape, None) => { self.close(App::Files); return Redraw::Full; }
                    _ => return Redraw::None,
                };
                let item = next.map(|i| g.slots[i].item);
                match item { Some(i) if self.shift => { self.files.extend(i, &g.slots); self.files_chose(); } _ => self.files.choose(item) }
                if let Some(i) = next { self.files.scroll = g.reveal(i); }
                self.mark_content(App::Files);
                Redraw::Full
            }
            Some(App::Player) => {
                match k {
                    Key::Char(' ') | Key::Enter => { self.media_requests.push(MediaCtl::Toggle); self.trace.push(String::from("player: toggle")); }
                    Key::Escape => self.close(App::Player),
                    Key::Left | Key::Right | Key::Home if self.player.seekable() => {
                        let at = self.player.at();
                        self.player_to(match k { Key::Left => at.saturating_sub(PLAYER_STEP_MS), Key::Right => (at + PLAYER_STEP_MS).min(self.player.dur_ms), _ => 0 });
                    }
                    _ => return Redraw::None,
                }
                Redraw::Full
            }
            Some(App::Notes) => {
                if k == Key::Escape { self.close(App::Notes); return Redraw::Full; }
                let i = self.wins.len() - 1;
                let Some((_, total, shown, at)) = self.scrolls(i) else { return Redraw::None };
                let page = (shown - 1.0).max(1.0);
                if self.access.reader && matches!(k, Key::Up | Key::Down | Key::PageUp | Key::PageDown | Key::Home | Key::End) {
                    self.notes.line = Self::read_line(k, self.notes.line, self.notes.text.lines().count(), page as usize);
                    self.scroll_to(i, self.notes.line as f32);
                    self.mark_content(App::Notes);
                    return Redraw::Full;
                }
                let to = match k {
                    Key::Down => at + 1.0, Key::Up => at - 1.0, Key::PageDown => at + page, Key::PageUp => at - page,
                    Key::Home => 0.0, Key::End => total,
                    _ => return Redraw::None,
                };
                if self.scroll_to(i, to) { Redraw::Full } else { Redraw::None }
            }
            _ => Redraw::None,
        }
    }

    // ------------------------------------------------------------ permissions and software

    fn perm_name(bits: u16) -> &'static str {
        apppkg::Perms::NAMES.iter().find(|(_, p)| p.0 == bits).map(|(n, _)| *n).unwrap_or("access")
    }

    fn prompt_answer(&mut self, a: Answer, p: &mut dyn Provider) -> Redraw {
        let Some((req, _)) = self.prompt.take() else { return Redraw::None };
        let word = match a { Answer::Deny => "deny", Answer::Once => "once", Answer::Always => "always" };
        self.trace.push(format!("prompt: answered {} {} {}", req.app, Self::perm_name(req.perm), word));
        p.answer_prompt(a);
        if a == Answer::Always { self.refresh_perms(p, None); self.mark(App::Settings); }
        for w in &mut self.wins { w.dirty = true; }
        self.dirty_all();
        Redraw::Full
    }

    fn elevate_answer(&mut self, allow: bool, p: &mut dyn Provider) -> Redraw {
        let Some(e) = self.elevate.as_mut() else { return Redraw::None };
        let pin = core::mem::replace(&mut e.pin, lock::secret_field());
        let (program, req) = (e.req.program.clone(), e.req.clone());
        let r = p.answer_elevation(if allow { Some(&pin) } else { None });
        drop(pin);
        match r {
            Ok(()) => { self.trace.push(format!("elevate: {} {}", if allow { "allowed" } else { "refused" }, program)); self.elevate = None; }
            Err(why) => {
                self.trace.push(format!("elevate: not allowed: {}", why));
                if p.pending_elevation().as_ref() == Some(&req) { if let Some(e) = self.elevate.as_mut() { e.msg = why; } } else { self.elevate = None; }
            }
        }
        for w in &mut self.wins { w.dirty = true; }
        self.dirty_all();
        Redraw::Full
    }

    /// The admin rights prompt takes every event while it is up.
    fn elevate_event(&mut self, ev: Event, p: &mut dyn Provider) -> Redraw {
        match ev {
            Event::Pointer { x, y } => { self.cursor = self.onto_outputs(x, y); Redraw::Cursor }
            Event::Button(down) => {
                if down == self.button { return Redraw::None; }
                self.button = down;
                if !down { return Redraw::None; }
                let l = sysui::elevation_layout(self.w as f32, self.h as f32, self.fonts.scale);
                let (x, y) = self.over_at();
                if l.cancel.contains(x, y) { self.elevate_answer(false, p) }
                else if l.allow.contains(x, y) { self.elevate_answer(true, p) }
                else { Redraw::None }
            }
            Event::Wheel(_) | Event::Held(_) | Event::With { .. } | Event::Menu => Redraw::None,
            Event::Key(k) => {
                let Some(e) = self.elevate.as_mut() else { return Redraw::None };
                match k {
                    Key::Escape => return self.elevate_answer(false, p),
                    Key::Enter => return self.elevate_answer(true, p),
                    Key::Backspace => { e.pin.pop(); }
                    Key::Char(c) if !c.is_control() => { if e.pin.len() + c.len_utf8() <= 64 { e.pin.push(c); } e.msg.clear(); }
                    _ => return Redraw::None,
                }
                Redraw::Full
            }
        }
    }

    /// While a prompt is up it takes every event; nothing reaches the windows behind it.
    fn prompt_event(&mut self, ev: Event, p: &mut dyn Provider) -> Redraw {
        match ev {
            Event::Pointer { x, y } => { self.cursor = self.onto_outputs(x, y); Redraw::Cursor }
            Event::Button(down) => {
                if down == self.button { return Redraw::None; }
                self.button = down;
                if !down { return Redraw::None; }
                let l = sysui::prompt_layout(self.w as f32, self.h as f32, self.fonts.scale);
                let (x, y) = self.over_at();
                if l.deny.contains(x, y) { self.prompt_answer(Answer::Deny, p) }
                else if l.once.contains(x, y) { self.prompt_answer(Answer::Once, p) }
                else if l.always.contains(x, y) { self.prompt_answer(Answer::Always, p) }
                else { Redraw::None }
            }
            Event::Wheel(_) | Event::Held(_) | Event::With { .. } | Event::Menu => Redraw::None,
            Event::Key(k) => {
                let k = self.over_key(k);
                let Some((_, f)) = self.prompt.as_mut() else { return Redraw::None };
                match k {
                    Key::Escape => return self.prompt_answer(Answer::Deny, p),
                    Key::Left | Key::Up | Key::BackTab => *f = (*f + 2) % 3,
                    Key::Right | Key::Down | Key::Tab => *f = (*f + 1) % 3,
                    Key::Enter | Key::Char(' ') => {
                        let a = [Answer::Deny, Answer::Once, Answer::Always][*f];
                        return self.prompt_answer(a, p);
                    }
                    _ => return Redraw::None,
                }
                Redraw::Full
            }
        }
    }

    /// Settings > Backups asks the backup service again each time it is shown.
    fn refresh_backups(&mut self, p: &mut dyn Provider) {
        let plain = |r: Vec<String>| -> Vec<String> { r.iter().map(|l| crate::provider::style::strip(l)).collect() };
        let status = plain(p.backup(""));
        let list = plain(p.backup("list"));
        let b = &mut self.settings.backups;
        b.status = status;
        b.snaps = sysui::BackupsState::parse_list(&list);
        b.sel = b.sel.min(b.snaps.len().saturating_sub(1));
        if b.work.is_some() { b.look = 0; }
        else { b.msg = if b.snaps.is_empty() { list.iter().find(|l| l.contains("error") || l.contains("closed") || l.contains("not connected") || l.contains("off")).map(|l| String::from(l.trim_start_matches("backup: "))).unwrap_or_default() } else { String::new() };
        b.msg_ok = false; }
        self.trace.push(format!("backups: {} snapshot(s) shown", b.snaps.len()));
        self.mark_content(App::Settings);
    }

    fn backup_now(&mut self, p: &mut dyn Provider) {
        if !self.admin { self.settings.backups.msg = String::from(tr("Only the admin runs backups.")); self.settings.backups.msg_ok = false; self.mark_content(App::Settings); return; }
        self.backup_do("now", sysui::BackupWork::Backup, p);
    }

    /// Asks the backup service for work. It goes on while the desktop does, which looks now and then how far it is.
    fn backup_do(&mut self, ask: &str, work: sysui::BackupWork, p: &mut dyn Provider) {
        if self.settings.backups.work.is_some() { return; }
        let lines: Vec<String> = p.backup(ask).iter().map(|l| crate::provider::style::strip(l)).collect();
        if lines.last().is_some_and(|l| l == "started") {
            let b = &mut self.settings.backups;
            (b.msg, b.msg_ok, b.look) = (String::from(if work == sysui::BackupWork::Backup { tr("Backing up…") } else { tr("Restoring…") }), true, self.now + BACKUP_LOOK_MS);
            b.work = Some(work);
            self.mark_content(App::Settings);
        } else { self.backup_done(work, lines.join(" "), p); }
    }

    fn backup_tick(&mut self, now: u64, p: &mut dyn Provider) -> bool {
        let b = &mut self.settings.backups;
        if b.work.is_none() || now < b.look { return false; }
        b.look = now + BACKUP_LOOK_MS;
        let back = b.work == Some(sysui::BackupWork::Backup);
        let l = p.backup(if back { "work backup" } else { "work restore" });
        let msg = match l.first().and_then(|l| l.split_once(' ')) {
            Some((n, of)) if back => tf("Backing up: {} of {} files so far", &[&n, &of]),
            Some((n, of)) => tf("Restoring: {} of {} files", &[&n, &of]),
            None => {
                let work = b.work.take().unwrap();
                self.backup_done(work, l.get(1).cloned().unwrap_or_default(), p);
                return true;
            }
        };
        if msg == b.msg { return false; }
        b.msg = msg;
        self.mark_content(App::Settings);
        true
    }

    /// It has ended: how, in the words of the service.
    fn backup_done(&mut self, work: sysui::BackupWork, text: String, p: &mut dyn Provider) {
        let ok = match work {
            sysui::BackupWork::Backup => {
                self.refresh_backups(p);
                let ok = text.contains(" files (") && !text.contains("failed");
                self.trace.push(format!("backups: back up now: {}", if ok { "done" } else { "failed" }));
                ok
            }
            sysui::BackupWork::Restore { from, to } => {
                let ok = text.contains("restored to");
                self.trace.push(format!("backups: restore home from snapshot {}: {}", from, if ok { "done" } else { "failed" }));
                // Shown at once to whoever still looks at this page.
                if ok && self.locked.is_none() && self.settings.page == 5 && self.focused() == Some(App::Settings) { self.navigate(&to, p); self.ensure_open(App::Files, p); }
                ok
            }
        };
        self.settings.backups.msg = text;
        self.settings.backups.msg_ok = ok;
        self.mark_content(App::Settings);
    }

    /// Restores the signed-in person's home folder from the selected snapshot into a new folder inside it, then
    /// shows that folder in Files. Nothing is overwritten.
    fn backup_restore_home(&mut self, p: &mut dyn Provider) {
        let Some(sn) = self.settings.backups.snaps.get(self.settings.backups.sel).cloned() else { return };
        let stamp: String = sn.when.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else if c == ':' { '.' } else { '-' }).collect();
        let to = Self::join(&self.home, &format!("Restored-{}", stamp));
        self.backup_do(&format!("restore {} {} to {}", self.home, sn.n, to), sysui::BackupWork::Restore { from: sn.n, to }, p);
    }

    /// Settings > Wi-Fi asks the kernel again each time it is shown and after each action.
    fn refresh_wifi_page(&mut self, p: &mut dyn Provider) {
        let s = &mut self.settings.wifi;
        s.status = p.wifi_status();
        s.known = p.wifi_known().iter().filter_map(|l| l.split_once('\t').map(|(a, b)| (String::from(a), String::from(b)))).collect();
        s.sel = s.sel.min(s.known.len().saturating_sub(1));
        self.trace.push(format!("wifi page: {}; {} remembered", if s.status.starts_with("Connected") { "connected" } else { "not connected" }, s.known.len()));
    }

    fn wifi_page_disconnect(&mut self, p: &mut dyn Provider) {
        let left = p.wifi_leave();
        self.trace.push(format!("wifi page: disconnect ({})", if left { "left the network" } else { "not connected" }));
        if left { self.set_net(0); }
        self.refresh_wifi_page(p);
        self.settings.wifi.msg = String::from(if left { tr("Disconnected. Remembered networks are not joined again until the next join.") } else { tr("Not connected.") });
        self.settings.wifi.msg_ok = left;
        self.mark_content(App::Settings);
    }

    fn wifi_page_forget(&mut self, p: &mut dyn Provider) {
        let Some((name, _)) = self.settings.wifi.known.get(self.settings.wifi.sel).cloned() else { return };
        let r = p.wifi_forget(&name);
        self.trace.push(format!("wifi page: forget '{}': {}", name, if r.is_ok() { "done" } else { "failed" }));
        self.refresh_wifi_page(p);
        let (text, ok) = match r { Ok(t) => (t, true), Err(e) => (e, false) };
        self.settings.wifi.msg = text;
        self.settings.wifi.msg_ok = ok;
        if !self.settings.wifi.status.starts_with("Connected") { self.set_net(0); }
        self.mark_content(App::Settings);
    }

    /// Settings > Status asks the system again each time it is shown.
    fn refresh_health(&mut self, p: &mut dyn Provider) {
        self.settings.health = p.health();
        for h in &self.settings.health {
            self.trace.push(format!("status: {} {}: {}", h.area, ["ok", "look", "problem"][h.level.min(2) as usize], h.state));
        }
    }

    fn settings_page(&mut self, i: usize, p: &mut dyn Provider) {
        self.settings.page = i;
        match i {
            1 => self.refresh_perms(p, None),
            3 => self.refresh_health(p),
            5 => self.refresh_backups(p),
            6 => self.refresh_wifi_page(p),
            crate::region::PAGE => self.open_region(p),
            crate::printers::PAGE => self.open_printers(p),
            _ => {}
        }
        self.trace.push(format!("settings: page {}", sysui::SETTINGS_PAGES[i]));
        self.mark_content(App::Settings);
    }

    /// How high the page is.
    fn settings_height(&self) -> f32 { sysui::settings_page(self.idx(App::Settings).map_or(Rect::new(0.0, 0.0, 860.0, 548.0), |i| self.wins[i].r)).h }

    fn settings_click(&mut self, lx: f32, ly: f32, r: Rect, p: &mut dyn Provider) {
        for i in 0..sysui::SETTINGS_PAGES.len() {
            if sysui::settings_tab(r.w, i).contains(lx, ly) {
                self.settings_page(i, p);
                return;
            }
        }
        // The rest is on the page, which counts from its own corner.
        let page = sysui::settings_page(r);
        let (lx, ly, r) = (lx - (page.x - r.x), ly - (page.y - r.y), page);
        if lx < 0.0 { return; }
        if self.settings.page == 2 { self.look_click(lx, ly, r.w, p); return; }
        if self.settings.page == crate::region::PAGE { self.region_click(lx, ly, r, p); return; }
        if self.settings.page == crate::printers::PAGE { self.printers_click(lx, ly, r, p); return; }
        if self.settings.page == 6 {
            let (disc, forget) = sysui::wifi_buttons(r.w);
            if disc.contains(lx, ly) { self.wifi_page_disconnect(p); return; }
            if forget.contains(lx, ly) { self.wifi_page_forget(p); return; }
            let first = self.settings.wifi.sel.saturating_sub(sysui::wifi_capacity(r.h).saturating_sub(1));
            for slot in 0..sysui::wifi_capacity(r.h) {
                let i = first + slot;
                if i < self.settings.wifi.known.len() && sysui::wifi_row_rect(r.w, slot).contains(lx, ly) {
                    self.settings.wifi.sel = i;
                    self.trace.push(format!("wifi page: chose '{}'", self.settings.wifi.known[i].0));
                    self.mark_content(App::Settings);
                    return;
                }
            }
            return;
        }
        if self.settings.page == 5 {
            let (now, restore) = sysui::backup_buttons(r.w);
            if now.contains(lx, ly) { self.backup_now(p); return; }
            if restore.contains(lx, ly) { self.backup_restore_home(p); return; }
            let first = self.settings.backups.sel.saturating_sub(sysui::snap_capacity(r.h).saturating_sub(1));
            for slot in 0..sysui::snap_capacity(r.h) {
                let i = first + slot;
                if i < self.settings.backups.snaps.len() && sysui::snap_row_rect(r.w, slot).contains(lx, ly) {
                    self.settings.backups.sel = i;
                    self.trace.push(format!("backups: snapshot {}", self.settings.backups.snaps[i].n));
                    self.mark_content(App::Settings);
                    return;
                }
            }
            return;
        }
        if self.settings.page == 4 {
            for i in 0..self.settings.access.len() {
                if sysui::access_row_rect(r.w, i).contains(lx, ly) { self.settings.access_sel = i; self.access_change(i, 1, p); return; }
            }
            return;
        }
        if self.settings.page != 1 { return; }
        let (w, h) = (r.w, r.h);
        for slot in 0..sysui::perm_capacity(h) {
            if sysui::perm_row_rect(w, h, slot).contains(lx, ly) {
                let i = self.settings.perms.top + slot;
                if i < self.settings.perms.rows.len() {
                    self.settings.perms.sel = i;
                    self.settings.perms.msg.clear();
                    self.trace.push(format!("settings: permissions of {}", self.settings.perms.rows[i].name));
                    self.mark_content(App::Settings);
                }
                return;
            }
        }
        let Some(row) = self.settings.perms.rows.get(self.settings.perms.sel).cloned() else { return };
        if row.locked || row.group != PermGroup::Installed { return; }
        for (k, perm) in sysui::PERMS.iter().filter(|q| row.declared & q.0 != 0).enumerate() {
            let result = if sysui::perm_toggle_rect(w, h, k).contains(lx, ly) {
                let on = row.user & perm.0 == 0;
                self.trace.push(format!("permission: {} {} {}", row.name, Self::perm_name(perm.0), if on { "on" } else { "off" }));
                p.set_user_perm(&row.name, perm.0, on)
            } else if self.admin && sysui::perm_chip_rect(w, h, k).contains(lx, ly) {
                let cur = if row.deny & perm.0 != 0 { 2 } else if row.allow & perm.0 != 0 { 1 } else { 0 };
                let next = (cur + 1) % 3;
                self.trace.push(format!("permission: {} {} everyone {}", row.name, Self::perm_name(perm.0), ["ask", "allow", "block"][next as usize]));
                p.set_system_perm(&row.name, perm.0, next)
            } else { continue };
            self.refresh_perms(p, Some(row.name.clone()));
            self.settings.perms.msg = match result { Ok(()) => String::new(), Err(e) => e };
            self.mark_content(App::Settings);
            return;
        }
    }

    fn restyle_sprite(&mut self) {
        self.sprite = chrome::cursor_sprite(self.accent, self.scale);
    }

    fn settings_key(&mut self, k: Key, p: &mut dyn Provider) -> Redraw {
        if self.settings.page == crate::region::PAGE {
            let at = self.wins.last().and_then(|w| w.at.id).unwrap_or(controls::MAIN);
            let r = self.region_key(at, k, p);
            if r != Redraw::None || k != Key::Escape { return r; }
        }
        if self.settings.page == crate::printers::PAGE {
            let at = self.wins.last().and_then(|w| w.at.id).unwrap_or(controls::MAIN);
            let r = self.printers_key(at, k, p);
            if r != Redraw::None || k != Key::Escape { return r; }
        }
        if k == Key::Escape { self.close(App::Settings); return Redraw::Full; }
        if self.settings.page == 2 { return self.look_key(k, p); }
        if self.settings.page == 6 {
            let n = self.settings.wifi.known.len();
            let s = &mut self.settings.wifi;
            match k {
                Key::Up => s.sel = s.sel.saturating_sub(1),
                Key::Down => s.sel = (s.sel + 1).min(n.saturating_sub(1)),
                Key::Home => s.sel = 0,
                Key::End => s.sel = n.saturating_sub(1),
                Key::Delete | Key::Backspace => { self.wifi_page_forget(p); return Redraw::Full; }
                _ => return Redraw::None,
            }
            self.mark_content(App::Settings);
            return Redraw::Full;
        }
        if self.settings.page == 5 {
            let b = &mut self.settings.backups;
            let n = b.snaps.len();
            match k {
                Key::Up => b.sel = b.sel.saturating_sub(1),
                Key::Down => b.sel = (b.sel + 1).min(n.saturating_sub(1)),
                Key::Home => b.sel = 0,
                Key::End => b.sel = n.saturating_sub(1),
                Key::Enter => { self.backup_restore_home(p); return Redraw::Full; }
                _ => return Redraw::None,
            }
            self.mark_content(App::Settings);
            return Redraw::Full;
        }
        if self.settings.page == 4 {
            let n = self.settings.access.len();
            match k {
                Key::Up => self.settings.access_sel = self.settings.access_sel.saturating_sub(1),
                Key::Down => self.settings.access_sel = (self.settings.access_sel + 1).min(n.saturating_sub(1)),
                Key::Home => self.settings.access_sel = 0,
                Key::End => self.settings.access_sel = n.saturating_sub(1),
                Key::Right | Key::Enter | Key::Char(' ') => { let i = self.settings.access_sel; self.access_change(i, 1, p); }
                Key::Left => { let i = self.settings.access_sel; self.access_change(i, -1, p); }
                _ => return Redraw::None,
            }
            self.mark_content(App::Settings);
            return Redraw::Full;
        }
        if self.settings.page != 1 { return Redraw::None; }
        let h = self.settings_height();
        let cap = sysui::perm_capacity(h);
        let ps = &mut self.settings.perms;
        let n = ps.rows.len();
        if n == 0 { return Redraw::None; }
        ps.sel = match k {
            Key::Up => ps.sel.saturating_sub(1),
            Key::Down => (ps.sel + 1).min(n - 1),
            Key::PageUp => ps.sel.saturating_sub(cap),
            Key::PageDown => (ps.sel + cap).min(n - 1),
            Key::Home => 0,
            Key::End => n - 1,
            _ => return Redraw::None,
        };
        if ps.sel < ps.top { ps.top = ps.sel; }
        if ps.sel >= ps.top + cap { ps.top = ps.sel + 1 - cap; }
        ps.msg.clear();
        self.mark_content(App::Settings);
        Redraw::Full
    }

    /// Rebuilds the rows of Settings > Accessibility from the current settings.
    fn refresh_access_rows(&mut self) {
        let a = self.access;
        let m = |x: intl::Msg| String::from(intl::msg(&self.locale, x));
        use intl::Msg::*;
        self.settings.access = alloc::vec![
            (m(ScreenReader), String::new(), Some(a.reader)),
            (m(TextSize), format!("{}%", a.text), None),
            (m(Magnifier), if self.zoom > 1 { format!("{}x", self.zoom) } else { String::from(intl::msg(&self.locale, Off)) }, None),
            (m(HighContrast), String::new(), Some(a.contrast)),
            (m(ReduceMotion), String::new(), Some(a.reduce_motion)),
            (m(LanguageFormats), String::from(self.locale.name), None),
            (m(KeyboardLayout), String::from(self.typing.keys.now().label()), None),
            (m(KeyRepeat), m([Off, Slow, Normal, Fast][a.repeat.min(3)]), None),
        ];
    }

    /// Changes row `i` of Settings > Accessibility by one step (`dir` 1 or -1).
    fn access_change(&mut self, i: usize, dir: i32, p: &mut dyn Provider) {
        let a = self.access;
        // Through the shell, which remembers the choice for this person (`~/.aura-prefs`).
        let lines = match i {
            0 => { self.run_quiet(if a.reader { "a11y reader off" } else { "a11y reader on" }, p); Vec::new() }
            1 => {
                let at = TEXT_SIZES.iter().position(|&t| t == a.text).unwrap_or(0) as i32;
                let next = TEXT_SIZES[(at + dir).clamp(0, TEXT_SIZES.len() as i32 - 1) as usize];
                if next != a.text { self.run_quiet(&format!("a11y text {}", next), p); }
                Vec::new()
            }
            2 => { let z = self.zoom.saturating_add_signed(dir).clamp(1, ZOOM_MAX); if z != self.zoom { self.run_quiet(&format!("a11y zoom {}", z), p); } Vec::new() }
            3 => { self.run_quiet(if a.contrast { "a11y contrast off" } else { "a11y contrast on" }, p); Vec::new() }
            4 => { self.run_quiet(if a.reduce_motion { "a11y motion full" } else { "a11y motion reduce" }, p); Vec::new() }
            7 => { let n = a.repeat.saturating_add_signed(dir as isize).min(REPEATS.len() - 1); if n != a.repeat { self.run_quiet(&format!("a11y repeat {}", REPEATS[n]), p); } Vec::new() }
            5 => { self.next_locale(dir, p); Vec::new() }
            _ => {
                // There are many: they are chosen from the list in Region.
                self.settings_page(crate::region::PAGE, p);
                self.region_keyboards(true);
                self.region_focus(controls::SEARCH, true);
                Vec::new()
            }
        };
        for l in lines { self.trace.push(l); }
        self.mark(App::Settings);
    }

    /// The language after or before (`dir` 1 or -1) the one in use, from Settings.
    fn next_locale(&mut self, dir: i32, p: &mut dyn Provider) {
        let n = intl::LOCALES.len() as i32;
        let next = intl::LOCALES[(self.locale.index() as i32 + dir).rem_euclid(n) as usize].tag;
        self.run_quiet(&format!("locale {}", next), p);
    }

    /// Runs a shell command for a Settings control and applies its effects (its output is not shown).
    fn run_quiet(&mut self, line: &str, p: &mut dyn Provider) {
        let r = p.run(line);
        if r.effects.is_empty() && r.lines.is_empty() {
            // The shell is a program of its own, and does it later: `apply` hears of it then.
            let mut words = line.split(' ').filter(|w| *w != "a11y").map(String::from);
            if self.asked_quietly.len() == 16 { self.asked_quietly.remove(0); }
            if let (Some(k), Some(v)) = (words.next(), words.next()) { self.asked_quietly.push((k, v)); }
        }
        for e in r.effects {
            match e {
                // From a Settings control: what it says goes to the log, not the Terminal.
                Effect::Access(k, v) => { let lines = self.access_command(&k, &v); self.log_quiet(lines); }
                e => self.apply(e, p),
            }
        }
        self.log_quiet(r.lines);
    }
    fn log_quiet(&mut self, lines: Vec<String>) { for l in lines { self.trace.push(format!("settings: {}", crate::provider::style::strip(&l))); } }

    /// `a11y`, `locale` and `keyboard` from the shell, and Settings > Accessibility: applies one setting and
    /// answers with lines for the terminal.
    pub fn access_command(&mut self, key: &str, value: &str) -> Vec<String> {
        let ok = crate::provider::style::OK;
        let mut out = Vec::new();
        match (key, value) {
            ("status", _) => {
                out.push(format!("{}accessibility: {}", ok, self.access.describe()));
                out.push(format!("  language     {} ({})", self.locale.name, self.locale.tag));
                out.push(format!("  keyboard     {}", self.typing.keys.text()));
                out.push(format!("  magnifier    {}x, {} edges", self.zoom, if self.access.smooth { "smooth" } else { "sharp" }));
            }
            ("tree", _) => {
                let t = self.a11y_tree();
                for l in t.lines() { out.push(format!("  {}", l)); self.trace.push(format!("a11y: {}", l)); }
            }
            ("reader", v @ ("on" | "off")) => {
                self.access.reader = v == "on";
                self.announced.clear();
                self.announced_way.clear();
                self.announced_said.clear();
                let said = intl::msg(&self.locale, if self.access.reader { intl::Msg::ReaderOn } else { intl::Msg::ReaderOff });
                self.trace.push(format!("reader: {}", said));
                self.caption = if self.access.reader { String::from(said) } else { String::new() };
                out.push(format!("{}screen reader {}", ok, v));
            }
            ("text", v) => match v.trim_end_matches('%').parse::<u16>() {
                Ok(t) if (100..=200).contains(&t) => {
                    self.access.text = t;
                    self.fonts.set_scale(t as f32 / 100.0);
                    self.restyle_windows();
                    out.push(format!("{}text size {}%", ok, t));
                }
                _ => out.push(String::from("a11y: text size is 100 to 200 (percent)")),
            },
            ("zoom", v) => match v.trim_end_matches('x').parse::<u32>() {
                Ok(z) if (1..=ZOOM_MAX).contains(&z) => {
                    self.set_zoom(z);
                    out.push(if z == 1 { format!("{}magnifier off", ok) } else { format!("{}magnifier {}x", ok, z) });
                }
                _ => out.push(format!("a11y: the magnifier enlarges 1 (off) to {} times", ZOOM_MAX)),
            },
            ("smooth", v @ ("on" | "off")) => {
                self.access.smooth = v == "on";
                out.push(format!("{}magnifier: {} edges", ok, if v == "on" { "smooth" } else { "sharp" }));
            }
            ("contrast", v @ ("on" | "off")) => {
                self.access.contrast = v == "on";
                if self.access.contrast { self.accent = crate::theme::CONTRAST_ACCENT; self.restyle_sprite(); }
                else { let (w, a) = (self.settings.look.wall, self.settings.look.accent); self.set_look(w, a); }
                self.apply_fx();
                self.lock_bg = None;
                self.backdrop = None;
                self.restyle_windows();
                out.push(format!("{}high contrast {}", ok, v));
            }
            ("motion", v @ ("reduce" | "full")) => {
                self.access.reduce_motion = v == "reduce";
                self.fx.animations = !self.access.reduce_motion;
                out.push(format!("{}motion {} (animations {})", ok, v, if self.fx.animations { "on" } else { "off" }));
            }
            ("repeat", v) if REPEATS.contains(&v) => {
                self.access.repeat = REPEATS.iter().position(|r| *r == v).unwrap_or(2);
                out.push(format!("{}keys repeat while they are held: {}", ok, v));
            }
            ("locale", tag) => match intl::find(tag) {
                Some(l) => {
                    self.locale = l;
                    crate::theme::set_locale(&l);
                    self.restyle_windows();
                    out.push(format!("{}language and formats: {} ({}){}", ok, l.name, l.tag, if l.rtl { ", right to left" } else { "" }));
                }
                None => out.push(format!("locale: no locale {}", tag)),
            },
            ("keyboard", t) => if let Some(c) = intl::layout::Chosen::parse(t) { self.set_typing(c, self.typing.caps); },
            _ => out.push(String::from("usage: a11y [status|tree] | a11y reader on|off | a11y text 100..200 | a11y zoom 1..4 | a11y smooth on|off | a11y contrast on|off | a11y motion reduce|full | a11y repeat off|slow|normal|fast")),
        }
        if key != "status" && key != "tree" {
            self.trace.push(format!("a11y: {}", self.access.describe()));
            self.refresh_access_rows();
            self.dirty_all();
            self.mark(App::Settings);
        }
        out
    }

    /// The signed-in person's accessibility and language choices (`~/.aura-prefs`, written by the shell's
    /// `a11y`, `locale` and `keyboard`). Another person starts from the defaults and their own choices.
    fn load_prefs(&mut self, p: &mut dyn Provider, other_person: bool) {
        let path = format!("{}/.aura-prefs", self.home.trim_end_matches('/'));
        let text = p.read_text(&path).unwrap_or_default();
        if text.is_empty() && !other_person {
            // The sound card is the machine's: it is as the person at the screen before had it, though this desktop is new.
            if !self.volume_chosen() { self.volume_kept("100", p); }
            return;
        }
        let mut want: Vec<(&str, String)> = alloc::vec![("reader", String::from("off")), ("text", String::from("100")), ("contrast", String::from("off")),
            ("motion", String::from("full")), ("zoom", String::from("1")), ("smooth", String::from("on")), ("repeat", String::from("normal")), ("locale", String::from("en-GB")), ("keyboard", String::from("us")),
            ("shelf", String::from(shelf::FIRST)), ("volume", String::from("100")), ("bell", String::from("on")), ("reopen", String::from("off")), ("files", filelist::View::default().text()), ("scale", String::from("auto")),
            // (`picture` is where the person's own wallpaper is: before `wallpaper`, which may ask for it.)
            ("picture", String::new()), ("wallpaper", crate::theme::WALLPAPERS[0].to_lowercase()), ("accent", String::from("auto")), ("mode", String::from("light")), ("keys", String::new())];
        let mut saved = 0;
        for l in text.lines().take(32) {
            let Some((k, v)) = l.split_once(' ') else { continue };
            let ok = match k {
                "reader" | "contrast" | "smooth" => matches!(v, "on" | "off"),
                "motion" => matches!(v, "reduce" | "full"),
                "repeat" => REPEATS.contains(&v),
                "text" => v.parse::<u16>().is_ok_and(|t| (100..=200).contains(&t)),
                "zoom" => v.parse::<u32>().is_ok_and(|z| (1..=ZOOM_MAX).contains(&z)),
                "locale" => intl::find(v).is_some(),
                "keyboard" => intl::layout::Chosen::parse(v).is_some(),
                k => look::known(k, v),
            };
            if let (true, Some(w)) = (ok, want.iter_mut().find(|w| w.0 == k)) { w.1 = String::from(v); saved += 1; }
        }
        let a = self.access;
        let on = |b: bool| if b { "on" } else { "off" };
        for (k, v) in want {
            // Chosen on the sign-in screen just now, it is for whoever signed in.
            if k == "zoom" && self.zoom_unsaved || k == "volume" && self.volume_chosen() { continue; }
            let now = match k {
                "zoom" => format!("{}", self.zoom),
                "repeat" => String::from(REPEATS[a.repeat.min(3)]),
                "reader" => String::from(on(a.reader)), "contrast" => String::from(on(a.contrast)), "smooth" => String::from(on(a.smooth)),
                "motion" => String::from(if a.reduce_motion { "reduce" } else { "full" }), "text" => format!("{}", a.text),
                "locale" => String::from(self.locale.tag), "keyboard" => self.typing.keys.text(), k => self.look_now(k),
            };
            // (Written by hand, it may leave out what goes with it.)
            let v = if k == "keyboard" { intl::layout::Chosen::parse(&v).map_or(v, |c| c.text()) } else { v };
            if now == v { continue; }
            match k {
                "locale" | "keyboard" => self.run_quiet(&format!("{} {}", k, v), p),
                "keys" => self.set_own_keys(&v),
                "picture" | "wallpaper" | "accent" | "mode" | "shelf" | "volume" | "bell" | "reopen" | "files" | "scale" => { let _ = self.look_command(k, &v, p); }
                _ => { let _ = self.access_command(k, &v); }
            }
        }
        self.trace.push(format!("a11y: {} saved preference(s) for {}", saved, self.user));
    }

    /// Every window drawn again (after a palette, text size or language change).
    fn restyle_windows(&mut self) {
        let apps: Vec<App> = self.wins.iter().map(|w| w.app).collect();
        for w in &mut self.wins { w.dirty = true; }
        for a in apps { self.mark(a); }
    }

    /// The accessibility tree of what is on the screen now (see `a11y.rs`).
    /// The window that has the keyboard, if nothing in front of the windows has it.
    fn keyboard_app(&self) -> Option<App> {
        let other = self.locked.is_some() || self.sheet.is_some() || self.asking.is_some() || self.menu.is_some() || self.key_list.is_some() || self.glance.is_some() || self.wifi.is_some()
            || self.find_open || self.shelf_focus.is_some() || self.prompt.is_some() || self.elevate.is_some() || self.switcher.is_some() || self.centre.at.is_some();
        self.focused().filter(|_| !other)
    }

    /// The line of the Terminal that selecting with the keyboard came to.
    fn term_line(&self) -> Option<u64> {
        self.term.sel.filter(|_| self.shift).and_then(|(a, b)| self.term.span().map(|_| if b < a { b.0 } else { b.0.saturating_sub(1) }))
    }

    pub fn a11y_tree(&self) -> crate::a11y::Node {
        use crate::a11y::{secret_value, Live, Node, Role, CHECKED, FOCUSED, MINIMIZED, OWN_NAME, OWN_VALUE, SELECTED, UNCHECKED};
        let l = self.locale;
        let (wf, hf) = (self.w as f32, self.h as f32);
        let full = Rect::new(0.0, 0.0, wf, hf);
        let mut root = Node::new(Role::Desktop, "AuroraOS", full);
        if let Some(ls) = &self.locked {
            let mut d = Node::new(Role::Dialog, intl::msg(&l, intl::Msg::SignIn), full);
            let geo = lock::layout(wf, hf, ls.people.len(), ls.sel);
            let pin = Rect::new(geo.pill.0, geo.pill.1, geo.pill.2, geo.pill.3);
            let mut people = Node::new(Role::List, tr("People"), full);
            let n = ls.people.len();
            for (i, person) in ls.people.iter().enumerate() {
                people = people.child(Node::new(Role::ListItem, person.name.clone(), geo.avatars.get(i).map_or(full, |a| Rect::new(a.0 - a.2, a.1 - a.2, 2.0 * a.2, 2.0 * a.2))).pos(i, n).states(if i == ls.sel { SELECTED } else { 0 }));
            }
            d = d.child(people);
            let (field, _) = ls.field();
            if ls.mode != SignInMode::Blocked { d = d.child(Node::new(Role::TextField, field, pin).value(secret_value(ls.pin.chars().count())).states(if ls.button.is_none() { FOCUSED } else { 0 })); }
            for (i, (x, y, a)) in geo.power.iter().enumerate() {
                d = d.child(Node::new(Role::Button, lock::power_name(*a), Rect::new(x - 24.0, y - 24.0, 48.0, 48.0)).pos(i, geo.power.len()).states(if ls.button == Some(i) { FOCUSED } else { 0 }));
            }
            // The code to write down is for the eyes: it is not said, and not logged.
            if !ls.msg.is_empty() { d = d.child(Node::new(Role::Status, crate::theme::told(&ls.msg), full).live(Live::Said)); }
            else if self.typing.caps { d = d.child(Node::new(Role::Status, tr("Caps Lock is on."), full).live(Live::Said)); }
            return self.typing_node().into_iter().chain(self.sound_told()).chain(self.typing_told()).fold(root.child(self.over_node(d)), |r, n| r.child(self.over_node(n)));
        }
        if let Some(s) = self.sheet.as_ref().filter(|_| self.prompt.is_none() && self.elevate.is_none()) {
            return root.child(self.over_node(s.node(wf, hf)));
        }
        if let Some(d) = self.asking_node().or_else(|| self.glance_node()).filter(|_| self.prompt.is_none() && self.elevate.is_none()) { return root.child(self.over_node(d)); }
        if let Some(m) = self.menu_node().filter(|_| self.prompt.is_none() && self.elevate.is_none()) { return root.child(m); }
        if let Some(n) = self.sound_node().filter(|_| self.prompt.is_none() && self.elevate.is_none()) { return root.child(self.over_node(n)); }
        // The Wi-Fi menu has the keys while open: its rows, or its passphrase field (how many characters, never which).
        if let Some(m) = &self.wifi {
            let panel = crate::wifimenu::panel_rect(wf, m);
            let mut d = Node::new(Role::Dialog, "Wi-Fi", panel);
            let mut list = Node::new(Role::List, tr("Networks"), panel);
            let k = m.nets.len();
            for (i, n) in m.nets.iter().enumerate() {
                let v = format!("{}{}", if n.secure { "secure" } else { "open" }, if n.connected { ", connected" } else if n.known { ", saved" } else { "" });
                list = list.child(Node::new(Role::ListItem, n.ssid.clone(), crate::wifimenu::row_rect(wf, m, i)).value(v).pos(i, k).states(if m.asking.is_none() && i == m.sel { SELECTED | FOCUSED } else { 0 }));
            }
            if k == 0 { list = list.states(FOCUSED).value("no networks in range"); }
            d = d.child(list);
            if m.connected().is_some() {
                let r = crate::wifimenu::row_rect(wf, m, k.max(1) + m.asking.is_some() as usize);
                d = d.child(Node::new(Role::Button, tr("Disconnect"), r).states(if m.asking.is_none() && m.sel == k { FOCUSED } else { 0 }));
            }
            if let Some(i) = m.asking {
                let name = tf("Passphrase for {}", &[&(m.nets.get(i).map_or("", |n| n.ssid.as_str()))]);
                // Its field is the row below the networks.
                d = d.child(Node::new(Role::TextField, name, crate::wifimenu::row_rect(wf, m, k.max(1))).value(secret_value(m.pass.chars().count())).states(FOCUSED));
            }
            if !m.msg.is_empty() { d = d.child(Node::new(Role::Status, crate::theme::told(&m.msg), panel).live(Live::Said)); }
            return root.child(self.over_node(d));
        }
        let bar = self.bar_menus.iter().fold(Node::new(Role::MenuBar, tr("Bar"), Rect::new(0.0, 0.0, wf, BAR_H)), |b, (_, r, name)| b.child(Node::new(Role::Menu, name.as_str(), *r)));
        root = root.child(self.over_node(self.bar_nodes(bar.child(Node::new(Role::Status, tr("Clock"), Rect::new(0.0, 0.0, wf, BAR_H)).value(self.clock.clone())))));
        root = root.child(self.over_node(self.shelf_node(Rect::new(0.0, hf - SHELF_H - 12.0, wf, SHELF_H))));
        let front = self.keyboard_app();
        for (i, w) in self.wins.iter().enumerate().rev() {
            let name = match w.app { App::Client(slot) => self.clients.iter().find(|c| c.slot == slot).map(|c| c.title.clone()).unwrap_or_default(), a => String::from(crate::theme::tr(a.name())) };
            let focused = front == Some(w.app);
            let mut win = Node::new(Role::Window, name, w.r).states(if w.min { MINIMIZED } else { 0 });
            match w.app {
                App::Terminal => {
                    // The command line can hold a PIN (`become alice 1111`): its length only.
                    // The caret is tracked as a position, never as the characters around it.
                    let (len, at) = (self.term.input_len(), self.term.caret());
                    let v = if at < len { tf("{}, caret at {}", &[&secret_value(len), &at]) } else { secret_value(len) };
                    // While lines are selected with the keyboard, the one it came to is read; it is not logged.
                    let line = self.term_line().filter(|_| focused);
                    win = win.child(Node::new(Role::TextField, tr("Command line"), w.r).value(v).states(if focused && line.is_none() { FOCUSED } else { 0 }));
                    if let Some(n) = line {
                        let text = self.term.line(n);
                        win = win.child(Node::new(Role::Label, if text.is_empty() { "\u{2026}" } else { text }, w.r).states(FOCUSED | SELECTED | crate::a11y::OWN_NAME));
                    }
                }
                App::Client(slot) => {
                    // As its program describes it, moved to where the window is. Only the front window has the keyboard.
                    fn place(n: &mut Node, x: f32, y: f32, focused: bool) {
                        (n.bounds.x, n.bounds.y) = (n.bounds.x + x, n.bounds.y + y);
                        if !focused { n.states &= !FOCUSED; }
                        for c in &mut n.children { place(c, x, y, focused); }
                    }
                    for n in self.clients.iter().find(|c| c.slot == slot).map_or(&[][..], |c| &c.access) {
                        let mut n = n.clone();
                        place(&mut n, w.r.x, w.r.y + TITLE_H, focused);
                        win = win.child(n);
                    }
                }
                _ => win.children = self.control_nodes(i, focused),
            }
            if focused && win.count_focused() == 0 { win = win.states(FOCUSED); }
            root = root.child(win);
        }
        if self.centre.open {
            let c = &self.centre;
            let st = |i: usize| if c.at == Some(i) { FOCUSED } else { 0 };
            let mut d = Node::new(Role::Dialog, tr("Notifications"), centre::panel_rect(wf))
                .child(Node::new(Role::CheckBox, tr("Do Not Disturb"), centre::dnd_rect(wf)).states(st(0) | if c.dnd { CHECKED } else { UNCHECKED }))
                .child(Node::new(Role::Button, tr("Clear"), centre::clear_rect(wf)).states(st(1)));
            for (i, n) in c.notes.iter().enumerate() {
                let at = i + centre::CONTROLS;
                // What Enter does, of what can be done.
                let enter = n.acts.get(if c.at == Some(at) { c.pick } else { 0 }).map_or(String::new(), |a| tr("Enter: {}").replace("{}", a.label()));
                let other = if n.acts.len() > 1 && c.at == Some(at) { tr("Left and right: the other button") } else { "" };
                let value = [n.body.as_str(), n.at.as_str(), &enter, other].into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join(", ");
                let r = centre::control_rect(wf, c, at);
                let mut row = Node::new(Role::ListItem, n.title.clone(), r).value(value).pos(i, c.notes.len()).states(st(at));
                let labels = n.labels();
                for (k, l) in labels.iter().enumerate() { row = row.child(Node::new(Role::Button, *l, centre::button_rect(r, &labels, k))); }
                d = d.child(row);
            }
            root = root.child(self.over_node(d));
        }
        if let Some((open, sel, _)) = &self.switcher {
            let r = centre::switcher_rect(wf, hf, open.len());
            let list = open.iter().enumerate().fold(Node::new(Role::List, tr("Open windows"), r), |l, (i, a)| {
                let (name, own) = match a { App::Client(slot) => (self.clients.iter().find(|c| c.slot == *slot).map(|c| c.title.clone()).unwrap_or_default(), OWN_NAME), a => (String::from(crate::theme::tr(a.name())), 0) };
                l.child(Node::new(Role::ListItem, name, r).pos(i, open.len()).states(own | if i == *sel { SELECTED | FOCUSED } else { 0 }))
            });
            root = root.child(self.over_node(list));
        }
        if self.find_open {
            let (x, y, pw, _) = chrome::find_rect(wf, self.hits.len());
            let mut f = Node::new(Role::Search, intl::msg(&l, intl::Msg::Find), Rect::new(x, y, pw, 60.0)).value(self.query.clone()).states(if self.hits.is_empty() { FOCUSED } else { 0 });
            let k = self.hits.len();
            for (i, h) in self.hits.iter().enumerate() {
                f = f.child(Node::new(Role::ListItem, h.name.clone(), Rect::new(x, chrome::find_row_y(wf, i), pw, 48.0)).pos(i, k).states(if i == self.sel { SELECTED | FOCUSED } else { 0 }));
            }
            root = root.child(self.over_node(f));
        }
        if let Some((req, f)) = &self.prompt {
            let g = sysui::prompt_layout(wf, hf, self.fonts.scale);
            let mut d = Node::new(Role::Dialog, tf("{} asks for {}", &[&crate::theme::said(&req.app), &tr(apppkg::Perms(req.perm).title())]), g.card).value(said(&req.what)).states(OWN_VALUE);
            for (i, (name, r)) in sysui::PROMPT_BUTTONS.iter().zip([g.deny, g.once, g.always]).enumerate() { d = d.child(Node::new(Role::Button, tr(name), r).pos(i, 3).states(if i == *f { FOCUSED } else { 0 })); }
            root = root.child(self.over_node(d));
        }
        if let Some(e) = &self.elevate {
            let g = sysui::elevation_layout(wf, hf, self.fonts.scale);
            let mut d = Node::new(Role::Dialog, tf("{} needs administrator rights", &[&e.req.program]), g.card).value(e.req.reason.clone()).states(OWN_VALUE)
                .child(Node::new(Role::TextField, tr("Admin PIN or password"), g.field).value(secret_value(e.pin.chars().count())).states(FOCUSED))
                .child(Node::new(Role::Button, tr("Don't allow"), g.cancel)).child(Node::new(Role::Button, tr("Allow"), g.allow));
            if !e.msg.is_empty() { d = d.child(Node::new(Role::Status, crate::theme::told(&e.msg), g.card).live(Live::Said)); }
            root = root.child(self.over_node(d));
        }
        if let Some(t) = &self.toast {
            let (r, labels) = (lock::toast_rect(wf, t), t.labels());
            let shown = Node::new(Role::Status, t.title.clone(), full).value(t.body.clone());
            root = root.child(self.over_node(labels.iter().enumerate().fold(shown, |n, (k, l)| n.child(Node::new(Role::Button, *l, centre::button_rect(r, &labels, k))))));
        }
        let root = self.placing_nodes().into_iter().chain(self.desk_node()).chain(self.typing_told()).chain(self.sound_told()).fold(root, |r, n| r.child(self.over_node(n)));
        self.pick_nodes().into_iter().fold(root, |r, n| r.child(n))
    }

    /// The Unicode input method. Returns the key to handle (a composed character, or `k` untouched), or None
    /// while a code is being typed (or was cancelled).
    fn ime_key(&mut self, k: Key, text_field: bool) -> Option<Key> {
        if self.ime.is_none() {
            if text_field && k == Key::Ctrl('u') { self.ime = Some(String::new()); self.trace.push(String::from("ime: unicode input")); self.caption_ime(); return None; }
            return Some(k);
        }
        let code = self.ime.as_mut().unwrap();
        match k {
            Key::Char(c) if c.is_ascii_hexdigit() && code.len() < 6 => { code.push(c.to_ascii_uppercase()); self.caption_ime(); None }
            Key::Backspace => { code.pop(); self.caption_ime(); None }
            Key::Char(' ') | Key::Enter => {
                let code = self.ime.take().unwrap();
                let ch = u32::from_str_radix(&code, 16).ok().and_then(char::from_u32).filter(|c| !c.is_control());
                match ch {
                    Some(c) => { self.trace.push(format!("ime: U+{} typed", code)); Some(Key::Char(c)) }
                    None => { self.trace.push(format!("ime: U+{} is not a character", code)); None }
                }
            }
            _ => { self.ime = None; self.trace.push(String::from("ime: cancelled")); None }
        }
    }

    fn caption_ime(&mut self) {
        if let Some(c) = &self.ime { self.ime_caption = format!("U+{}", c); }
        self.dirty_all();
    }

    /// The screen reader: says the focused element when it changes. True when the caption changed.
    fn announce(&mut self) -> bool {
        if !self.access.reader { return false; }
        // A new notification is said once, whatever has the focus (a live region).
        let note = self.toast.as_ref().map(|t| format!("{}: {}", t.title, t.body)).unwrap_or_default();
        if !note.is_empty() && note != self.announced_note {
            self.announced_note = note.clone();
            self.trace.push(format!("reader: {}", note));
            self.caption = note;
            return true;
        }
        if note.is_empty() { self.announced_note.clear(); }
        self.lay_out();
        let t = self.a11y_tree();
        // What was heard before is not said again; menus and Find are not a place of their own.
        let way: Vec<(String, String)> = t.way().iter().map(|n| (n.announce(&self.locale), if n.role == crate::a11y::Role::Window && self.program_in_front() { String::from(n.role.spoken(&self.locale)) } else { n.announce_logged(&self.locale) })).collect();
        let messages: Vec<String> = t.messages().iter().map(|n| n.announce_message()).collect();
        let (said, logged, same) = t.focused().map(|n| (n.announce(&self.locale), n.announce_logged(&self.locale), n.announce_same(&self.locale))).unwrap_or_default();
        let mut all: Vec<(String, String)> = Vec::new();
        if !way.is_empty() {
            all.extend(way.iter().filter(|w| !self.announced_way.contains(&w.0)).cloned());
            self.announced_way = way.into_iter().map(|w| w.0).collect();
        }
        all.extend(messages.iter().filter(|m| !self.announced_said.contains(m)).map(|m| (m.clone(), m.clone())));
        self.announced_said = messages;
        if !said.is_empty() && same != self.announced {
            all.push((said, logged));
            self.announced = same;
        }
        if all.is_empty() { return false; }
        for (said, logged) in &all { self.trace.push(if said == logged { format!("reader: {}", said) } else { format!("reader: {}{}{}", logged, crate::a11y::UNLOGGED, said) }); }
        self.caption = all.into_iter().map(|a| a.0).collect::<Vec<_>>().join(". ");
        true
    }

    /// What the reader and the keyboard need to know of text that is laid out as it is drawn.
    fn lay_out(&mut self) {
        if let Some(r) = self.idx(App::Files).map(|i| self.wins[i].r) {
            let s = &self.files;
            let end = apps::trail_end(r.w, s.printable().is_some());
            let trail = apps::trail(&mut self.fonts, &s.path, &self.home, &s.devices, end);
            // (Headings that scrolled away are nowhere.)
            let g = apps::files_layout(s, r.w, r.h, s.scroll);
            let y = g.heads_y().filter(|y| *y >= TITLE_H && *y + 24.0 < TITLE_H + g.view);
            let heads = y.map_or(Vec::new(), |y| filelist::columns(&mut self.fonts, s, r.w - RAIL_W - 40.0).heads(RAIL_W + 20.0, y, 22.0));
            (self.files.trail, self.files.heads) = (trail, heads);
        }
        let w = self.idx(App::Software).map(|i| self.wins[i].r.w);
        self.soft.about = match (w, self.soft.detail().cloned()) { (Some(w), Some(d)) => sysui::sheet_about(&mut self.fonts, &d, w), _ => Vec::new() };
    }

    /// The window in front is a program's: its title may be the name of what the person has open, which is not logged.
    fn program_in_front(&self) -> bool { matches!(self.focused(), Some(App::Client(_))) }

    fn soft_done(&mut self, result: Result<String, String>, p: &mut dyn Provider) {
        match result {
            Ok(m) => { self.trace.push(format!("software: {}", m)); self.soft.msg = m; self.soft.ok = true; }
            Err(e) => { self.trace.push(format!("software: failed: {}", e)); self.soft.msg = e; self.soft.ok = false; }
        }
        self.soft.sel = None;
        self.soft.file = None;
        self.soft_read(p);
        self.refresh_perms(p, None);
        self.mark(App::Software);
        self.mark(App::Settings);
        self.dirty_all();
    }

    fn soft_go(&mut self, p: &mut dyn Provider) {
        let Some(d) = self.soft.detail().cloned() else { return };
        if d.coming || sysui::sheet_action(&d).is_empty() { return; }
        if d.waits {
            if let Err(e) = p.power(crate::provider::Power::Restart) { self.soft_done(Err(e), p); }
            return;
        }
        let file = self.soft.file.as_ref().map(|(path, _)| path.clone());
        let system = d.tool || (self.admin && self.soft.system) || d.installed.as_ref().is_some_and(|(_, s)| *s);
        let result = match (&d.installed, d.update) {
            (Some(_), false) => p.pkg_remove(&d.name),
            _ => match file { Some(path) => p.pkg_install_file(&path, system), None => p.pkg_install(&d.name, system) },
        };
        self.soft_done(result, p);
    }

    fn soft_click(&mut self, lx: f32, ly: f32, r: Rect, p: &mut dyn Provider) {
        let (w, h) = (r.w, r.h);
        if let Some(d) = self.soft.detail().cloned() {
            if sysui::soft_back(w).contains(lx, ly) || sysui::soft_cancel(w, h).contains(lx, ly) {
                self.soft.sel = None; self.soft.file = None; self.soft.msg.clear();
                self.mark_content(App::Software);
            } else if sysui::soft_go(w, h).contains(lx, ly) { self.soft_go(p); }
            else if d.installed.is_some() && !d.previous.is_empty() && sysui::soft_rollback(h).contains(lx, ly) {
                let result = p.pkg_rollback(&d.name);
                self.soft_done(result, p);
            }
            else if sysui::opens(&d) && sysui::soft_open(h).contains(lx, ly) {
                let path = format!("{}/{}.app", if d.installed.as_ref().is_some_and(|(_, s)| *s) { String::from("/Applications") } else { format!("{}/Applications", self.home) }, d.title);
                self.launch_bundle(&path, p);
            } else if self.admin && !d.tool && !d.base && (d.installed.is_none() || d.update) {
                for i in 0..2 {
                    if sysui::soft_scope(i, h).contains(lx, ly) { self.soft.system = i == 1; self.mark_content(App::Software); }
                }
            }
            return;
        }
        for i in 0..sysui::SOFT_TABS.len() {
            if sysui::soft_tab(i).contains(lx, ly) { self.soft_tab(i, p); return; }
        }
        if self.soft.tab != sysui::SOFT_HISTORY {
            if sysui::soft_sort(w).contains(lx, ly) {
                self.soft.sort = if self.soft.sort == sysui::SORT_NAME { sysui::SORT_UPDATES } else { sysui::SORT_NAME };
                (self.soft.top, self.soft.at) = (0, 0);
                self.trace.push(format!("software: sorted {}", sysui::SORT_LABELS[self.soft.sort as usize].to_lowercase()));
                self.mark_content(App::Software);
                return;
            }
            // The field takes what is typed whenever a list shows; a click on it clears it.
            if sysui::soft_search(w).contains(lx, ly) {
                if !self.soft.query.is_empty() { self.soft.query.clear(); (self.soft.top, self.soft.at) = (0, 0); self.trace.push(String::from("software: search cleared")); self.mark_content(App::Software); }
                return;
            }
            if self.soft.tab == 1 && self.soft.server.is_some() && sysui::soft_check(h).contains(lx, ly) {
                match p.updates_check() {
                    Ok(()) => { self.trace.push(String::from("software: the update server is asked")); self.soft.msg.clear(); }
                    Err(e) => { self.trace.push(format!("software: not asked: {}", e)); self.soft.msg = e; self.soft.ok = false; }
                }
                self.soft.look = self.now;
                self.mark_content(App::Software);
                return;
            }
            if let Some(k) = self.soft.auto().filter(|_| self.soft.tab == 1 && self.admin && sysui::soft_auto(w, h).is_some_and(|r| r.contains(lx, ly))) {
                let next = sysui::AUTO[(k + 1) % sysui::AUTO.len()].0;
                match p.config_set("auto-update", next) {
                    // The note says so once the settings service has it (`soft_tick`).
                    Ok(_) => { self.trace.push(format!("software: automatic updates {} asked for", next)); self.soft.msg.clear(); }
                    Err(e) => { self.soft.msg = e; self.soft.ok = false; }
                }
                self.soft.look = self.now;
                self.mark_content(App::Software);
                return;
            }
            if self.soft.tab == 1 && self.soft.updates() > 0 && sysui::soft_update_all(w, h).contains(lx, ly) { self.soft_update_all(p); return; }
        }
        let names: Vec<String> = self.soft.visible().iter().map(|r| r.name.clone()).collect();
        for slot in 0..self.soft.capacity(h) {
            if sysui::soft_row_rect(w, slot).contains(lx, ly) {
                if let Some(n) = names.get(self.soft.top + slot) { self.soft.at = self.soft.top + slot; self.soft_open(n.clone()); }
                return;
            }
        }
    }

    /// Updates every installed package a catalog has a newer version of, each where it is installed (for
    /// everyone or for this person); says how many were updated and which failed. The system itself comes last: it says
    /// what is left to do.
    fn soft_update_all(&mut self, p: &mut dyn Provider) {
        let todo: Vec<(String, bool)> = self.soft.rows.iter().filter(|r| r.update && !r.base).filter_map(|r| r.installed.as_ref().map(|(_, sys)| (r.name.clone(), *sys || r.tool))).collect();
        let (mut done, mut failed) = (Vec::new(), Vec::new());
        for (name, system) in &todo {
            match p.pkg_install(name, *system) { Ok(_) => done.push(name.clone()), Err(e) => failed.push(format!("{} ({})", name, e)) }
        }
        let base = self.soft.rows.iter().find(|r| r.update && r.base).map(|r| p.pkg_install(&r.name, true));
        let result = if todo.is_empty() { base.unwrap_or(Ok(String::new())) }
            else if let Some(Err(e)) = base { Err(format!("updated {} of {} apps; AuroraOS: {}", done.len(), todo.len(), e)) }
            else if let (true, Some(Ok(m))) = (failed.is_empty(), &base) { Ok(format!("updated {} app{}. {}", done.len(), if done.len() == 1 { "" } else { "s" }, m)) }
            else if failed.is_empty() { Ok(format!("updated {} app{}: {}", done.len(), if done.len() == 1 { "" } else { "s" }, done.join(", "))) }
            else { Err(format!("updated {} of {}; failed: {}", done.len(), todo.len(), failed.join("; "))) };
        self.soft_done(result, p);
    }

    /// Shows a package's sheet.
    fn soft_open(&mut self, name: String) {
        self.trace.push(format!("software: details {}", name));
        self.soft.sel = Some(name);
        self.soft.msg.clear();
        self.control_reset(App::Software);
        self.mark_content(App::Software);
    }

    /// The search text changed: the list starts again at the top.
    fn soft_search(&mut self) {
        (self.soft.top, self.soft.at) = (0, 0);
        let n = self.soft.visible().len();
        if self.soft.query.is_empty() { self.trace.push(String::from("software: search cleared")); }
        else { self.trace.push(format!("software: search \"{}\", {} shown", self.soft.query, n)); }
    }

    /// Switches the Software tab; the History tab reads the package history afresh.
    fn soft_tab(&mut self, i: usize, p: &mut dyn Provider) {
        self.soft.tab = i;
        (self.soft.top, self.soft.at) = (0, 0);
        self.soft.msg.clear();
        if i == sysui::SOFT_HISTORY {
            let lines = p.pkg_history();
            self.soft.history = sysui::parse_history(&lines);
            let failed = self.soft.history.iter().filter(|e| e[4] != "ok").count();
            self.trace.push(format!("software: history, {} entr{}, {} failed", self.soft.history.len(), if self.soft.history.len() == 1 { "y" } else { "ies" }, failed));
        } else {
            // What was installed, updated or rolled back elsewhere (the Terminal) since the lists were read.
            self.soft_read(p);
        }
        self.mark_content(App::Software);
    }

    /// Reads the lists, and what is known of the update server, afresh.
    fn soft_read(&mut self, p: &mut dyn Provider) {
        self.soft.rows = p.pkg_rows();
        self.meet_all(p);
        self.soft.server = p.update_note();
        self.soft.look = self.now + SOFT_LOOK_MS;
    }

    /// While Software is open and an update server is set: what it brought shows by itself.
    fn soft_tick(&mut self, now: u64, p: &mut dyn Provider) -> bool {
        if now < self.soft.look || self.locked.is_some() || !self.idx(App::Software).is_some_and(|i| !self.wins[i].min) { return false; }
        self.soft.look = now + SOFT_LOOK_MS;
        let note = p.update_note();
        if note == self.soft.server { return false; }
        if let Some(n) = &note { self.trace.push(format!("software: {}, {}, automatic {}", n.server, n.state, n.auto)); }
        self.soft.server = note;
        self.soft.rows = p.pkg_rows();
        self.meet_all(p);
        self.soft.at = self.soft.at.min(self.soft.visible().len().saturating_sub(1));
        self.mark_content(App::Software);
        true
    }

    fn soft_key(&mut self, k: Key, p: &mut dyn Provider) -> Redraw {
        if self.soft.detail().is_some() {
            match k {
                Key::Escape => { self.soft.sel = None; self.soft.file = None; }
                Key::Enter => self.soft_go(p),
                _ => return Redraw::None,
            }
        } else {
            match k {
                Key::Down | Key::Up | Key::PageUp | Key::PageDown | Key::Home | Key::End => {
                    let i = self.wins.len() - 1;
                    let Some((_, n, fit, top)) = self.scrolls(i).map(|s| (s.0, s.1 as usize, s.2 as usize, s.3 as usize)) else { return Redraw::None };
                    let at = self.soft.at;
                    self.soft.at = match k { Key::Down => at + 1, Key::Up => at.saturating_sub(1), Key::PageDown => at + fit, Key::PageUp => at.saturating_sub(fit), Key::Home => 0, _ => n }.min(n.saturating_sub(1));
                    self.soft_focus(false);
                    if self.soft.at < top { self.soft.top = self.soft.at; }
                    if self.soft.at >= top + fit { self.soft.top = self.soft.at + 1 - fit; }
                }
                Key::Enter => {
                    let Some(name) = self.soft.visible().get(self.soft.at).map(|r| r.name.clone()) else { return Redraw::None };
                    self.soft_open(name);
                }
                // Typing searches Browse and Installed.
                Key::Char(c) if self.soft.tab != sysui::SOFT_HISTORY && !c.is_control() && self.soft.query.chars().count() < sysui::SOFT_QUERY_MAX => { self.soft.query.push(c); self.soft_search(); self.soft_focus(true); }
                Key::Backspace if !self.soft.query.is_empty() => { self.soft.query.pop(); self.soft_search(); self.soft_focus(true); }
                Key::Escape if !self.soft.query.is_empty() => { self.soft.query.clear(); self.soft_search(); }
                Key::Escape => self.close(App::Software),
                _ => return Redraw::None,
            }
        }
        self.mark(App::Software);
        Redraw::Full
    }

    // Keep ordering independent of focus so a periodic repaint cannot move a target under the pointer: programs' windows as they opened.
    fn task_windows(&self) -> Vec<App> {
        [App::Files, App::Terminal, App::Notes, App::Settings, App::Player, App::Software].into_iter()
            .filter(|&app| self.idx(app).is_some()).chain(self.clients.iter().map(|c| App::Client(c.slot))).collect()
    }

    fn task_page(&mut self, layout: &TaskLayout, count: usize, next: bool) {
        let page = layout.page(self.tasks.page, count);
        self.tasks.page = layout.page(if next { page + 1 } else { page.saturating_sub(1) }, count);
        self.tasks.window = self.tasks.page * layout.capacity;
        self.tasks.unselect();
    }

    /// The services as they are now, and what is known about the one whose details show.
    fn task_services(&mut self, p: &mut dyn Provider) {
        self.tasks.admin = p.is_admin();
        self.tasks.serve(p.services());
        if self.tasks.detail.is_some() {
            if let Some((name, own)) = self.tasks.service.clone() { self.tasks.detail = Some(p.service_detail(&name, own)); }
        }
    }

    /// Starts the selected service at once; stops or restarts it when asked a second time.
    fn task_service(&mut self, verb: &'static str, p: &mut dyn Provider) {
        let Some((name, own)) = self.tasks.chosen().filter(|c| c.1).map(|(r, _)| (r.name.clone(), r.own)) else { return; };
        if verb != "start" && self.tasks.asked != Some(verb) {
            self.tasks.asked = Some(verb);
            self.tasks.message = tf(if verb == "stop" { "Stop {}? Confirm to proceed." } else { "Restart {}? Confirm to proceed." }, &[&name]);
            self.trace.push(format!("tasks: confirm {} {}", verb, name));
            return;
        }
        self.tasks.asked = None;
        self.trace.push(format!("tasks: {} {}", verb, name));
        let doing = match verb { "stop" => "Stopping {}", "start" => "Starting {}", _ => "Restarting {}" };
        self.tasks.message = match p.service_control(verb, &name, own) { Ok(_) => tf(doing, &[&name]), Err(e) => e };
    }

    /// Shows what is known about the selected service in place of the list, or the list again.
    fn task_detail(&mut self, p: &mut dyn Provider) {
        (self.tasks.detail_top, self.tasks.detail_line) = (0, 0);
        if self.tasks.detail.take().is_some() { self.trace.push(String::from("tasks: back to the services")); return; }
        let Some((name, own)) = self.tasks.service.clone() else { return; };
        let lines = p.service_detail(&name, own);
        self.trace.push(format!("tasks: details of {} ({} lines)", name, lines.len()));
        self.tasks.detail = Some(lines);
    }

    /// What the button under a list does.
    fn task_act(&mut self, p: &mut dyn Provider) {
        if self.tasks.view == TaskView::Services { self.task_service("restart", p); } else { self.task_end(p); }
    }

    fn task_end(&mut self, p: &mut dyn Provider) {
        let Some(pid) = self.tasks.selected else { return; };
        if !self.tasks.snapshot.processes.iter().any(|r| r.pid == pid && r.can_end) { return; }
        if self.tasks.confirm != Some(pid) {
            self.tasks.confirm = Some(pid);
            self.tasks.message = tf("End PID {}? Confirm to proceed.", &[&pid]);
            self.trace.push(format!("tasks: confirm pid {}", pid));
        } else {
            self.tasks.confirm = None;
            self.tasks.message = match p.task_end(pid) {
                Ok(()) => { self.trace.push(format!("tasks: ended pid {}", pid)); format!("Ended process {}", pid) }
                Err(e) => e,
            };
            self.tasks.snapshot = p.task_snapshot();
            self.tasks.selected = None;
        }
    }

    fn task_select_window(&mut self, app: App, p: &mut dyn Provider) {
        let restored = self.idx(app).is_some_and(|i| self.wins[i].min);
        self.trace.push(format!("tasks: {} {}", if restored { "restore" } else { "switch" }, app.name()));
        self.ensure_open(app, p);
    }

    fn task_tab(&mut self, view: TaskView, p: &mut dyn Provider) {
        self.tasks.tab(view);
        if view == TaskView::Processes {
            self.tasks.snapshot = p.task_snapshot();
            self.trace.push(format!("tasks: processes ({} visible)", self.tasks.snapshot.processes.len()));
        } else if view == TaskView::Services {
            self.task_services(p);
            self.trace.push(format!("tasks: services ({} listed)", self.tasks.services.len()));
        } else {
            self.trace.push(String::from(if view == TaskView::Windows { "tasks: windows" } else { "tasks: performance" }));
        }
    }

    fn task_click(&mut self, x: f32, y: f32, r: Rect, p: &mut dyn Provider) {
        let view = self.tasks.view;
        let rows = view.rows();
        let l = TaskLayout::new(r.w, r.h, rows);
        if let Some(tab) = TaskView::ALL.into_iter().find(|&tab| l.tabs(tab).contains(x, y)) {
            self.task_tab(tab, p);
        } else if view != TaskView::Performance {
            let apps = self.task_windows();
            let count = self.tasks.count(apps.len());
            let start = l.page(self.tasks.page, count) * l.capacity;
            if count > l.capacity && self.tasks.detail.is_none() && (l.page_button(false).contains(x, y) || l.page_button(true).contains(x, y)) {
                self.task_page(&l, count, l.page_button(true).contains(x, y));
            } else if rows {
                if view == TaskView::Services && l.action(1).contains(x, y) {
                    let up = self.tasks.asked == Some("stop") || self.tasks.chosen().is_some_and(|c| c.0.up());
                    self.task_service(if up { "stop" } else { "start" }, p);
                }
                else if view == TaskView::Services && l.action(2).contains(x, y) { self.task_detail(p); }
                else if (if view == TaskView::Services { l.action(0) } else { l.end() }).contains(x, y) { self.task_act(p); }
                else if self.tasks.detail.is_some() {}
                else if let Some(i) = (0..l.capacity).find(|&i| l.row(i).contains(x, y)) {
                    self.tasks.select(start + i);
                }
            } else if let Some(app) = apps.into_iter().skip(start).take(l.capacity).enumerate()
                .find_map(|(i, app)| l.card(i).contains(x, y).then_some(app)) {
                self.task_select_window(app, p);
            }
        }
        self.mark(App::TaskManager);
    }

    fn task_key(&mut self, k: Key, p: &mut dyn Provider) -> Redraw {
        let Some(i) = self.idx(App::TaskManager) else { return Redraw::None; };
        let r = self.wins[i].r;
        let view = self.tasks.view;
        let rows = view.rows();
        let l = TaskLayout::new(r.w, r.h, rows);
        let apps = self.task_windows();
        let s = &self.tasks;
        let count = s.count(apps.len());
        let start = l.page(s.page, count) * l.capacity;
        match k {
            Key::Escape if s.confirm.is_some() || s.asked.is_some() => { self.tasks.confirm = None; self.tasks.asked = None; self.tasks.message.clear(); }
            Key::Escape | Key::Char(' ') if s.detail.is_some() => self.task_detail(p),
            Key::Char(' ') if view == TaskView::Services => self.task_detail(p),
            Key::Char('s' | 'S') if view == TaskView::Services => self.task_service(if s.chosen().is_some_and(|c| c.0.up()) { "stop" } else { "start" }, p),
            Key::Up | Key::Down | Key::PageUp | Key::PageDown | Key::Home | Key::End if s.detail.is_some() => {
                let (n, fit) = (s.detail.as_ref().map_or(0, Vec::len), l.detail_lines());
                let most = n.saturating_sub(fit);
                let at = s.detail_top.min(most);
                if self.access.reader {
                    self.tasks.detail_line = Self::read_line(k, s.detail_line, n, fit);
                    self.tasks.detail_top = self.tasks.detail_line.min(most);
                    self.mark(App::TaskManager);
                    return Redraw::Full;
                }
                self.tasks.detail_top = match k { Key::Up => at.saturating_sub(1), Key::Down => at + 1, Key::PageUp => at.saturating_sub(fit), Key::PageDown => at + fit, Key::Home => 0, _ => most }.min(most);
            }
            Key::Escape => self.close(App::TaskManager),
            _ if view == TaskView::Performance => return Redraw::None,
            Key::PageUp | Key::PageDown => self.task_page(&l, count, k == Key::PageDown),
            Key::Enter if rows => self.task_act(p),
            Key::Enter => {
                if let Some(&app) = apps.get(s.window.max(start).min(start + l.capacity - 1)) { self.task_select_window(app, p); }
            }
            Key::Left | Key::Right | Key::Up | Key::Down if count > 0 => {
                let offset = if !rows && matches!(k, Key::Up | Key::Down) { l.cols } else { 1 };
                let cur = if rows { s.position() }
                    else { Some(s.window.max(start).min(count - 1)) };
                let next = cur.map_or(start, |n| if matches!(k, Key::Left | Key::Up) { n.saturating_sub(offset) }
                    else { (n + offset).min(count - 1) });
                self.tasks.page = next / l.capacity;
                if rows { self.tasks.select(next); } else { self.tasks.window = next; }
            }
            _ => return Redraw::None,
        }
        self.mark(App::TaskManager);
        Redraw::Full
    }

    // ------------------------------------------------------------ render

    pub fn status(&self) -> String {
        let wins: Vec<&str> = self.wins.iter().filter(|w| !w.min).map(|w| w.app.name()).collect();
        format!("find={} query=\"{}\" sel={} focus={} wins={} user={} cursor={},{} locked={} theme={}",
            self.find_open, self.query, self.sel, self.focused().map(|a| a.name()).unwrap_or("-"),
            wins.join(","), self.user, self.cursor.0, self.cursor.1, self.locked.is_some(), if self.dark { "dark" } else { "light" }) + &if self.zoom > 1 { { let (x, y) = self.view(); format!(" zoom={} view={},{}", self.zoom, x, y) } } else { String::new() }
            + &if self.fx != Fx::default() { format!(" fx={}", self.fx.describe().replace(", ", ",").replace(' ', ":")) } else { String::new() }
    }

    /// Whether what is in `app`'s window runs from the right, as the language does. A terminal is written from the left in every
    /// language, a film and its place go the same way everywhere, and a program lays out its own window: of theirs the title bar turns.
    fn turns(&self, app: App) -> bool { self.locale.rtl && matches!(app, App::Files | App::Notes | App::Settings | App::Software | App::TaskManager) }
    /// A point of the screen in the window of `app` at `r`, as what is drawn there counts.
    fn point_in(&self, app: App, r: Rect, x: f32, y: f32) -> (f32, f32) {
        let (lx, ly) = (x - r.x, y - r.y);
        (if self.locale.rtl && (ly < TITLE_H || self.turns(app)) { other_side(r.w, lx) } else { lx }, ly)
    }
    /// Where on the screen the control of `app`'s window is that its drawing has at `b`.
    pub fn control_place(&self, app: App, b: Rect) -> Option<Rect> {
        let r = self.wins[self.idx(app)?].r;
        let b = self.place_in(app, r, b);
        Some(Rect::new(r.x + b.x, r.y + b.y, b.w, b.h))
    }
    /// Where on the window's own picture something at `b` is, as what is drawn there counts.
    fn place_in(&self, app: App, r: Rect, b: Rect) -> Rect {
        if self.locale.rtl && (b.y < TITLE_H || self.turns(app)) { Rect::new(r.w - b.x - b.w, b.y, b.w, b.h) } else { b }
    }

    fn render_body(&mut self, i: usize) {
        if self.wins[i].app == App::Settings && self.settings.page == 2 { self.ensure_thumbs(); }
        let (turned, scale, strong) = (self.locale.rtl, self.scale, self.access.contrast);
        let pal = self.pal();
        let front = self.front() == Some(i);
        // (These two are dark in every look.)
        let away = (!front).then_some(if matches!(self.wins[i].app, App::Terminal | App::Player) { ON_GLASS } else { pal.ink });
        let ring = self.ring.filter(|r| r.0 == self.wins[i].app).map(|r| r.1);
        if self.wins[i].app == App::TaskManager {
            let apps: Vec<_> = self.task_windows().into_iter().map(|a| (a, self.sign_of(a), self.window_title(a))).collect();
            let Desktop { wins, fonts, term, tasks, accent, .. } = self;
            let (low, rest) = wins.split_at_mut(i);
            let (win, high) = rest.split_first_mut().unwrap();
            let (bw, bh) = (win.r.w as usize, win.r.h as usize);
            if win.body.as_ref().map(|b| (b.w, b.h)) != Some((bw, bh)) {
                win.body = Some(Canvas::of_points(bw, bh, scale, 0));
                win.mask = corner_mask(scale.px(bw), scale.px(bh), scale);
            }
            let here = self.desk;
            let previews: Vec<_> = apps.into_iter().filter(|_| tasks.view == TaskView::Windows).filter_map(|(app, sign, name)| {
                let w = low.iter().chain(high.iter()).find(|w| w.app == app)?;
                let input_hidden = app == App::Terminal && !term.input.is_empty();
                Some(task_manager::Preview { sign, name, pixels: if input_hidden { None } else { w.body.as_ref() }, away: if w.desk != here { Some(desks::NAMES[w.desk as usize]) } else if w.min { Some(tr("Minimized")) } else { None }, input_hidden })
            }).collect();
            let cv = win.body.as_mut().unwrap();
            (cv.strong, cv.away, win.front) = (strong, away, front);
            cv.px.fill(0);
            cv.turned(if turned { bw } else { 0 }, |cv| task_manager::render(cv, fonts, tasks, &previews, &pal, *accent));
            if let Some(r) = ring { Self::focus_outline(cv, r, 10.0); }
            win.dirty = false;
            win.gen = win.gen.wrapping_add(1);
            return;
        }
        let sign = self.sign_of(self.wins[i].app);
        let Desktop { wins, fonts, term, files, notes, settings, soft, player, user, admin, home, accent, .. } = self;
        let win = &mut wins[i];
        let (bw, bh) = (win.r.w as usize, win.r.h as usize);
        if win.body.as_ref().map(|b| (b.w, b.h)) != Some((bw, bh)) {
            win.body = Some(Canvas::of_points(bw, bh, scale, 0));
            win.mask = corner_mask(scale.px(bw), scale.px(bh), scale);
        }
        let cv = win.body.as_mut().unwrap();
        // From a clear canvas: the frame's anti-aliased edges are blended, and over the previous drawing they
        // would come out a little different each time (and the whole edge would count as changed).
        cv.px.fill(0);
        (cv.strong, cv.away, win.front) = (strong, away, front);
        cv.turn(if turned { bw } else { 0 });
        match win.app {
            App::Terminal => apps::terminal(cv, fonts, term, *accent),
            App::Files => apps::files(cv, fonts, files, user, *admin, home, *accent, &pal),
            App::Notes => apps::notes(cv, fonts, notes, user, *accent, &pal),
            App::Settings => apps::settings(cv, fonts, settings, *admin, *accent, &pal),
            App::Software => sysui::software(cv, fonts, soft, *admin, *accent, &pal),
            App::Player => apps::player(cv, fonts, player, *accent),
            App::TaskManager => unreachable!("separate compositor pass"),
            App::Client(slot) => {
                if let Some(c) = self.clients.iter().find(|c| c.slot == slot) { apps::client(cv, fonts, &sign, &c.title, &c.px, (c.w, c.h), c.scale, &pal); }
            }
        }
        cv.turn(0);
        // A program's pixels are shown as it drew them.
        if !matches!(win.app, App::Client(_)) && cv.quiet().is_none() { chrome::wash(cv, icons::hue(win.app.icon()), pal.dark); }
        if let Some(r) = ring { Self::focus_outline(cv, r, 10.0); }
        win.dirty = false;
        win.gen = win.gen.wrapping_add(1);
    }

    /// Renders what changed, then has the compositor build the desktop layer: wallpaper, windows bottom to top,
    /// then the chrome drawn here (focus outline, shelf, bar).
    fn compose_under(&mut self) {
        let top = self.wins.iter().rposition(|w| !w.min);
        let tm = self.idx(App::TaskManager).filter(|&i| !self.wins[i].min);
        let previews = tm.is_some_and(|i| self.wins[i].dirty) && self.tasks.view == TaskView::Windows;
        for i in 0..self.wins.len() {
            let w = &self.wins[i];
            if w.app != App::TaskManager && (!w.min || previews) && (w.dirty || w.body.is_none()) {
                self.render_body(i);
            }
        }
        if let Some(i) = tm {
            if self.wins[i].dirty || self.wins[i].body.is_none() { self.render_body(i); }
        }
        for i in 0..self.wins.len() {
            if self.wins[i].min { continue; }
            self.fit_shadow(i, Some(i) == top);
        }
        let (wf, hf) = (self.w as f32, self.h as f32);
        let sy = chrome::shelf_top(hf);
        let (lifted, coming) = (self.lift.as_ref().map(|l| l.app), self.motion.coming());
        let windows = self.wins.iter().filter(|w| !w.min && Some(w.app) != lifted && Some(w.app) != coming).filter_map(motion::layer_of).collect();
        let scene = Scene { wallpaper: self.wall_full.as_ref().unwrap_or(&self.wall), windows, glass_from_y: (sy as usize).saturating_sub(48) };
        // What the chrome shows, worked out before composing (the closure may run twice when checking).
        let outline = self.outline();
        self.outline_drawn = outline;
        // (On another output it is where the window is there.)
        let around = outline.map(|r| self.on_outputs(r.x as i32 - 1, r.y as i32 - 1, (r.x + r.w) as i32 + 2, (r.y + r.h) as i32 + 2)).unwrap_or_default();
        let (now, over) = (self.shelf_now(), self.over());
        let signs = self.shelf_signs(&now);
        // A program's window goes by its title.
        let front = top.and_then(|i| match self.wins[i].app { App::Client(slot) => self.clients.iter().find(|c| c.slot == slot), _ => None }).map(|c| c.title.clone());
        let app = front.as_deref().unwrap_or_else(|| top.map_or("Aurora", |i| crate::theme::tr(self.wins[i].app.name())));
        let (titles, desks) = (self.menu_titles(), self.desks_used());
        let (app, menus) = crate::menubar::places(&mut self.fonts, app, &self.clock, titles, wf);
        self.bar_menus = menus;
        let (accent, find_open, admin, unread, net) = (self.accent, self.find_open, self.admin, self.centre.unread > 0, self.net);
        let (battery, volume) = (self.battery, self.sound.now);
        let keys = (self.typing_sign().map(|_| self.typing.keys.now()), self.typing.caps);
        let net_visual = if self.fx.animations && !self.access.reduce_motion { self.net_spring.value } else { net as f32 };
        let (clock, user, fonts, menus, motion) = (&self.clock, &self.user, &mut self.fonts, &self.bar_menus, &mut self.motion);
        self.comp.compose(&scene, &mut |cv: &mut Canvas| {
            // (A window that goes is still over the one that has the keyboard now; one that comes has no outline yet.)
            if let Some(r) = outline {
                let (clip, px) = (cv.clip(), cv.pixel_clip());
                for &(c, (dx, dy)) in &around {
                    let Some(c) = crate::compositor::meet(px, cv.pixels(c)) else { continue };
                    cv.set_pixel_clip(c);
                    Self::focus_outline(cv, Rect::new(r.x + dx as f32, r.y + dy as f32, r.w, r.h), WIN_R);
                }
                cv.set_clip(Some(clip));
                cv.set_pixel_clip(px);
            }
            motion.draw(cv);
            cv.turn(over);
            now.draw(cv, fonts, &signs, accent, wf);
            let info = BarInfo { app: &app, clock, find_open, accent, user, admin, unread, net, battery, volume, menus, desks, keys };
            chrome::bar_animated(cv, fonts, &info, wf, net_visual);
            cv.turn(0);
        });
        self.shelf_drawn = Some(now);
        self.trace.append(&mut self.comp.trace);
        self.backdrop = None;
    }

    /// Window `i` has the shadow map that goes with its size, or none while shadows are off (the compositor shades nothing).
    fn fit_shadow(&mut self, i: usize, focused: bool) {
        let scale = self.scale;
        let win = &mut self.wins[i];
        let (bw, bh) = (win.r.w as usize, win.r.h as usize);
        if !self.fx.shadows {
            if !win.shadow.is_empty() { win.shadow = Vec::new(); win.shadow_key = (0, 0, false); }
        } else if win.shadow_key != (bw, bh, focused) {
            win.shadow = shadow_map(scale.px(bw), scale.px(bh), focused, scale);
            win.shadow_key = (bw, bh, focused);
        }
    }

    /// Something is drawn over the windows (a panel, a menu, a question, a caption), besides a toast.
    fn covered(&self) -> bool {
        self.locked.is_some() || self.find_open || self.centre.open || self.wifi.is_some() || self.menu.is_some() || self.label.is_some() || self.key_list.is_some() || self.glance.is_some() || self.placing.is_some() || self.shots.picking() || self.sheet.is_some() || self.asking.is_some()
            || self.switcher.is_some() || self.desk_told.is_some() || self.typing.told.is_some() || self.sound_covers() || self.prompt.is_some() || self.elevate.is_some() || self.ime.is_some() || !self.ime_caption.is_empty()
            || (self.access.reader && !self.caption.is_empty())
    }
    /// The bar, or the shelf (its shadow, or the name over what has the keyboard there), is drawn over a window at `r`.
    fn under_chrome(&self, r: Rect) -> bool {
        let chrome::ShelfPlace { x: sx, y: sy, w: sw, .. } = self.shelf_place();
        // Of the window's last rows only the corners change, and never by themselves.
        let low = r.y + r.h - WIN_R - 1.0;
        r.y + TITLE_H < BAR_H + 2.0 || (self.shelf_named() && low > sy - 32.0) || (low > sy - 24.0 && r.x < sx + sw + 28.0 && sx - 28.0 < r.x + r.w)
    }

    /// The window that may go onto a GPU layer now: the one being dragged, on top, with nothing drawn over it
    /// (no panel, prompt, toast, caption or focus outline), on one output, magnifier off.
    fn lift_wanted(&mut self) -> Option<usize> {
        if !self.layers_ok || self.motion.on() || self.comp.fold.is_some() || self.zoom > 1 || self.covered() || self.toast.is_some() || self.keyboard_window || self.shelf_focus.is_some() {
            return None;
        }
        let (app, _, _) = self.drag?;
        let i = self.idx(app)?;
        let top = self.wins.iter().rposition(|w| !w.min)?;
        if i != top { return None; }
        let (x0, y0, x1, y1) = lift_extent(self.wins[i].r);
        if (x1 - x0) as usize > self.w || (y1 - y0) as usize > self.h { return None; }
        // The chrome is drawn over the windows (the bar, and the shelf's glass, which blurs what is under it): a
        // window that reaches under it stays in the desktop layer, where the chrome covers it.
        let (sx0, sy0, sx1, sy1) = self.solid_extent(i);
        let chrome::ShelfPlace { x: gx, y: gy, w: gw, .. } = self.shelf_place();
        let glass = ((gx - 48.0) as i32, (gy - 48.0) as i32, (gx + gw + 48.0) as i32, self.h as i32);
        let under_glass = sx0 < glass.2 && glass.0 < sx1 && sy1 > glass.1;
        if sy0 < BAR_H as i32 + 2 || under_glass { return None; }
        Some(i)
    }

    /// Where window `i` and the visible part of its shadow (coverage above 4 of 255) are, in desktop coordinates.
    /// Fainter shadow changes no pixel by more than 4 levels, wherever it lands.
    fn solid_extent(&mut self, i: usize) -> (i32, i32, i32, i32) {
        let r = self.wins[i].r;
        let body = (r.x as i32, r.y as i32, (r.x + r.w) as i32, (r.y + r.h) as i32);
        if !self.fx.shadows { return body; }
        let (bw, bh, s) = (r.w as usize, r.h as usize, self.scale);
        if self.wins[i].shadow_key != (bw, bh, true) {
            self.wins[i].shadow = shadow_map(s.px(bw), s.px(bh), true, s);
            self.wins[i].shadow_key = (bw, bh, true);
        }
        let m = shadow_margin(s) as i32;
        let aw = s.px(bw) + 2 * m as usize;
        let (mut x0, mut y0, mut x1, mut y1) = (usize::MAX, usize::MAX, 0, 0);
        for (k, &a) in self.wins[i].shadow.iter().enumerate() {
            if a > 4 { let (x, y) = (k % aw, k / aw); x0 = x0.min(x); y0 = y0.min(y); x1 = x1.max(x + 1); y1 = y1.max(y + 1); }
        }
        if x0 == usize::MAX { return body; }
        let from = |body: i32, k: usize| s.point(s.first(body) - m + k as i32);
        let to = |body: i32, k: usize| s.point_after(s.first(body) - m + k as i32);
        (body.0.min(from(body.0, x0)), body.1.min(from(body.1, y0)), body.2.max(to(body.0, x1)), body.3.max(to(body.1, y1)))
    }

    /// Lifts the dragged window onto a GPU layer, moves or paints the layer, or puts the window back.
    fn update_lift(&mut self) {
        let want = self.lift_wanted();
        if let Some(l) = self.lift.as_ref() {
            if want.map(|i| self.wins[i].app) != Some(l.app) {
                let l = self.lift.take().unwrap();
                self.trace.push(format!("wm: {} back from its GPU layer after {} move(s), painted {} time(s)", l.app.name(), l.moves, l.paints));
                // The desktop layer gets the window again where it is now.
                if let Some(i) = self.idx(l.app) { let e = win_extent(self.comp.fold, self.wins[i].r); self.dirty_region(e); }
                let r = self.region_of((l.x, l.y, l.x + l.w as i32, l.y + l.h as i32));
                self.comp.also(r);
            }
        }
        let Some(i) = want else { return };
        if self.wins[i].dirty || self.wins[i].body.is_none() { self.render_body(i); }
        let (x0, y0, x1, y1) = self.lift_pixels(i);
        let so = self.sprite_origin();
        let ptr = (so.0 - x0, so.1 - y0);
        let gen = self.wins[i].gen;
        let size = ((x1 - x0) as usize, (y1 - y0) as usize);
        match self.lift.as_mut() {
            None => {
                // The desktop layer is composed without the window, and the pointer goes into the layer.
                let e = win_extent(self.comp.fold, self.wins[i].r);
                self.dirty_region(e);
                if let Some(at) = self.saved_at { let r = self.sprite_from(at, at); self.comp.also(r); }
                self.lift = Some(Lift { app: self.wins[i].app, px: Vec::new(), w: 0, h: 0, x: x0, y: y0, seq: 0, ptr, gen, moves: 0, paints: 0 });
                self.paint_lift(i);
                self.trace.push(format!("wm: lifted {} onto a GPU layer ({}x{} at {},{})", self.wins[i].app.name(), size.0, size.1, x0, y0));
            }
            Some(l) => {
                if (l.x, l.y) != (x0, y0) { l.x = x0; l.y = y0; l.moves += 1; }
                if l.ptr != ptr || l.gen != gen || (l.w, l.h) != size { l.ptr = ptr; l.gen = gen; self.paint_lift(i); }
            }
        }
    }

    /// Paints the lifted window (shadow, body, pointer) into its layer as premultiplied B8G8R8A8: drawn once over
    /// black and once over white, the two give each pixel's colour and coverage.
    fn paint_lift(&mut self, i: usize) {
        let (x0, y0, x1, y1) = self.lift_pixels(i);
        let (w, h, s) = ((x1 - x0) as usize, (y1 - y0) as usize, self.scale);
        let focused = true;
        let (bw, bh) = (self.wins[i].r.w as usize, self.wins[i].r.h as usize);
        if self.fx.shadows && self.wins[i].shadow_key != (bw, bh, focused) {
            self.wins[i].shadow = shadow_map(s.px(bw), s.px(bh), focused, s);
            self.wins[i].shadow_key = (bw, bh, focused);
        }
        let so = self.sprite_origin();
        let mut over = [Canvas::of_pixels(w, h, s, 0), Canvas::of_pixels(w, h, s, 0x00FF_FFFF)];
        let win = &self.wins[i];
        for cv in over.iter_mut() {
            if let Some(l) = motion::layer_of(win) {
                let (x, y, m) = (s.first(l.x) - x0, s.first(l.y) - y0, l.margin as i32);
                if !l.shadow.is_empty() { cv.shade(l.shadow, l.shadow_w, x - m, y - m, l.hole); }
                cv.blit_masked(l.body, l.mask, x, y);
            }
            cv.draw_sprite(&self.sprite.px, &self.sprite.alpha, self.sprite.w, so.0 - x0, so.1 - y0);
        }
        let px: Vec<u32> = over[0].px.iter().zip(over[1].px.iter()).map(|(&b, &wh)| premul_from(b, wh)).collect();
        self.lift_seq = self.lift_seq.wrapping_add(1).max(1);
        let seq = self.lift_seq;
        if let Some(l) = self.lift.as_mut() { l.px = px; l.w = w; l.h = h; l.seq = seq; l.paints += 1; }
    }

    /// The pixels that the layer of window `i` takes, as [`lift_extent`] says.
    fn lift_pixels(&self, i: usize) -> (i32, i32, i32, i32) {
        let ((x0, y0, x1, y1), s) = (lift_extent(self.wins[i].r), self.scale);
        (s.first(x0), s.first(y0), s.after(x1), s.after(y1))
    }
    /// The points that these pixels of the screen are in.
    fn region_of(&self, (x0, y0, x1, y1): (i32, i32, i32, i32)) -> Region {
        let s = self.scale;
        desk_region(self.comp.fold, s.point(x0), s.point(y0), s.point_after(x1), s.point_after(y1))
    }
    /// The same for the pointer on its way from one place (in pixels) to another.
    fn sprite_from(&self, a: (i32, i32), b: (i32, i32)) -> Region {
        self.region_of((a.0.min(b.0), a.1.min(b.1), a.0.max(b.0) + self.sprite.w as i32, a.1.max(b.1) + self.sprite.h as i32))
    }

    /// The GPU layer, if a window is lifted: (seq, x, y, w, h) and its pixels.
    pub fn layer(&self) -> Option<((u32, i32, i32, u32, u32), &[u32])> {
        self.lift.as_ref().filter(|l| !l.px.is_empty()).map(|l| ((l.seq, l.x, l.y, l.w as u32, l.h as u32), &l.px[..]))
    }

    fn focus_outline(cv: &mut Canvas, r: Rect, radius: f32) {
        cv.stroke_rrect(r.x, r.y, r.w, r.h, radius, 5.0, BLACK, 1.0);
        cv.stroke_rrect(r.x + 1.0, r.y + 1.0, r.w - 2.0, r.h - 2.0, (radius - 1.0).max(0.0), 2.0, WHITE, 1.0);
    }

    /// Full frame into `back` (pointer included). The damage to present is in [`Desktop::take_damage`].
    /// Where the last `render` spent its time, in TSC cycles: window bodies redrawn, composition, the copy to
    /// the back buffer, everything after it (overlays, pointer). For desktopd's note on a slow frame.
    pub fn render_cycles(&self) -> [u64; 4] { self.prof }
    pub fn redrawn(&self) -> &[String] { &self.redrawn }

    pub fn render(&mut self) -> &Canvas {
        // Test images check each frame's damage at some cost (a full composition now and then, the screen
        // compared before and after). While a clip plays, its pictures are timed against its sound, and the
        // checks would make the frames that show them late; they are held off until it stops.
        let held = self.player.playing && self.idx(App::Player).is_some();
        if self.comp.verify && held && !self.comp.checks_held && !self.comp.ever_held {
            self.comp.ever_held = true;
            self.trace.push(String::from("compose: frame checks held off while a clip plays (resumed when it stops)"));
        }
        self.comp.checks_held = held;
        let t0 = tsc();
        self.settle_menu();
        self.settle_placing();
        self.follow_keyboard();
        self.settle_ring();
        // The sign-in screen is drawn whole.
        if self.locked.is_some() { self.comp.present_full(); } else { self.settle_front(); self.settle_bodies(); }
        self.settle_motion();
        self.settle_shelf();
        self.update_lift();
        self.settle_fades();
        self.prof = [tsc() - t0, 0, 0, 0];
        // Programs drew what was there already. The screen stays as it is, unless what is drawn with every frame is elsewhere now.
        if self.comp.is_still() && !self.nothing_moved() {
            let r = self.sprite_from(self.sprite_origin(), self.sprite_origin());
            self.comp.also(r);
        }
        // (Test images draw it all the same, to see that this is so.)
        if self.comp.is_still() && !self.comp.verify { return &self.comp.back; }
        let partial = self.comp.partial();
        // What follows from other things and is drawn with the windows: where it is not as it was drawn last.
        if partial && self.shelf_drawn != Some(self.shelf_now()) { self.dirty_shelf(); }
        let outline = self.outline();
        if partial && outline != self.outline_drawn {
            for r in [outline, self.outline_drawn].into_iter().flatten() { self.dirty_region(win_extent(self.comp.fold, r)); }
        }
        // The switcher shows every window small: whatever changed in one changed there too.
        if let (true, Some(r)) = (partial, self.switcher_extent()) { let r = self.on_screen(r); self.comp.also(r); }
        // The glass of the shelf, of the Find panel and of a toast blurs what lies under it: a change there changes all of it.
        if partial { let s = self.shelf_now().place; self.under_glass(Rect::new(s.x, s.y, s.w, SHELF_H), false); }
        if partial && self.find_open { let (x, y, w, h) = chrome::find_rect(self.w as f32, chrome::FIND_ROWS); self.under_glass(Rect::new(x, y, w, h), false); }
        if partial && self.toast.is_some() { self.under_glass(lock::toast_extent(self.w as f32), self.toast_at != self.toast_dx()); }
        if partial && (self.ime.is_some() || !self.ime_caption.is_empty()) {
            let r = self.on_screen(Rect::new(self.w as f32 - 222.0, self.h as f32 - 142.0, 184.0, 44.0));
            self.comp.also(r);
            if self.ime.is_none() { self.ime_caption.clear(); }
        }
        if partial && !(self.caption_now().is_empty() && self.caption_drawn.is_empty()) {
            let r = self.caption_rect();
            let r = self.on_screen(Rect::new(r.x - 2.0, r.y - 2.0, r.w + 4.0, r.h + 4.0));
            self.comp.also(r);
        }
        if partial {
            // The pointer is drawn again: where it was and where it is now.
            if let Some(at) = self.saved_at { let r = self.sprite_from(at, at); self.comp.also(r); }
        }
        let before = self.comp.snapshot();
        self.render_frame();
        if partial && self.lift.is_none() {
            let r = self.sprite_from(self.sprite_origin(), self.sprite_origin());
            self.comp.also(r);
        }
        if let Some(before) = before { self.comp.check_frame(before); }
        self.trace.append(&mut self.comp.trace);
        &self.comp.back
    }

    /// Whether what is drawn with every frame, without being damage of its own, is as it was in the last one: the pointer, the
    /// shelf's marks, the reader's outline, a toast on its way and the captions; and nobody waits for a picture of the screen.
    fn nothing_moved(&mut self) -> bool {
        self.lift.is_none() && self.saved_at == Some(self.sprite_origin()) && self.shelf_drawn == Some(self.shelf_now()) && self.outline() == self.outline_drawn && self.caption_now() == self.caption_drawn
            && (self.toast.is_none() || self.toast_at == self.toast_dx()) && self.ime.is_none() && self.ime_caption.is_empty() && !self.shots.waits()
    }

    /// Presents all of the glass at `r` again if something under it is, or if it is not where it was drawn.
    fn under_glass(&mut self, r: Rect, moved: bool) {
        let g = self.on_screen(r);
        if moved || self.comp.damage().rects().iter().any(|r| r.x0 < g.x1 && g.x0 < r.x1 && r.y0 < g.y1 && g.y0 < r.y1) { self.comp.also(g); }
    }

    fn render_frame(&mut self) {
        if let Some(l) = self.locked.as_mut() {
            if l.pending { l.shown = true; }
            if self.lock_bg.is_none() { self.lock_bg = Some(self.lock_backdrop()); }
            let over = self.over();
            self.comp.back.turn(over);
            let keys = (self.typing_sign().map(|_| self.typing.keys.now()), self.typing.caps);
            if self.parts.is_empty() {
                lock::render(&mut self.comp.back, &mut self.fonts, self.lock_bg.as_ref().unwrap(), self.locked.as_ref().unwrap(), &self.clock, self.accent, self.net, self.battery, keys);
            } else {
                // The sign-in screen is laid out on the primary output; the extended one goes dark, so no
                // window shows there while the screen is locked.
                let (pw, ph) = self.screen;
                let mut prim = Canvas::of_pixels(pw, ph, self.scale, 0);
                prim.turn(over);
                lock::render(&mut prim, &mut self.fonts, self.lock_bg.as_ref().unwrap(), self.locked.as_ref().unwrap(), &self.clock, self.accent, self.net, self.battery, keys);
                let cw = self.comp.back.pw;
                for y in 0..ph {
                    self.comp.back.px[y * cw..y * cw + pw].copy_from_slice(&prim.px[y * pw..(y + 1) * pw]);
                    for p in self.comp.back.px[y * cw + pw..(y + 1) * cw].iter_mut() { *p = 0x0010_1018; }
                }
            }
            self.draw_typing();
            self.draw_sound();
            self.draw_toast();
            self.draw_caption();
            self.comp.back.turn(0);
            self.saved_at = None;
            self.draw_cursor();
            return;
        }
        let t0 = tsc();
        if self.comp.needs_compose() { self.compose_under(); }
        let t1 = tsc();
        self.comp.back.blit_from(&self.comp.under);
        let t2 = tsc();
        self.prof[1] = t1 - t0; self.prof[2] = t2 - t1;
        self.render_overlays();
        self.prof[3] = tsc() - t2;
    }

    /// What lies over the windows, all of it on the primary output: a shadow that reaches over its edge must not show
    /// on the other output that is next in memory, which may stand somewhere else.
    fn render_overlays(&mut self) {
        self.comp.back.set_clip(Some((0, 0, self.w, self.h)));
        let over = self.over();
        self.comp.back.turn(over);
        self.draw_overlays();
        self.comp.back.turn(0);
        self.comp.back.set_clip(None);
        self.keep_shot();
        self.saved_at = None;
        // A lifted window carries the pointer in its layer.
        if self.lift.is_none() { self.draw_cursor(); }
    }

    fn draw_overlays(&mut self) {
        if self.find_open {
            let wf = self.w as f32;
            if self.backdrop.is_none() {
                let (px, py, pw, ph) = chrome::find_rect(wf, chrome::FIND_ROWS);
                let (x0, y0) = (px as usize, py as usize);
                let (x1, y1) = ((px + pw) as usize + 1, (py + ph) as usize + 1);
                let b = self.comp.under.turned(self.over(), |cv| cv.blur_region(x0, y0, x1, y1, 16));
                self.backdrop = Some(b);
            }
            let v = FindView { query: &self.query, sel: self.sel, hits: &self.hits, signs: &self.hit_signs, user: &self.user, admin: self.admin, accent: self.accent };
            chrome::find_panel(&mut self.comp.back, &mut self.fonts, &v, self.backdrop.as_ref().unwrap(), wf);
        }
        if self.centre.open { centre::panel(&mut self.comp.back, &mut self.fonts, &self.centre, self.accent, self.w as f32); }
        if let Some(m) = &self.wifi { wifimenu::panel(&mut self.comp.back, &mut self.fonts, m, self.accent, self.w as f32); }
        if let Some(m) = &self.menu {
            // One for something on an extended output shows there: it is where it is on the screen, not turned with the rest.
            self.comp.back.turn(0);
            let clip = self.comp.back.clip();
            let part = m.on.checked_sub(1).and_then(|k| self.parts.get(k));
            if let Some(p) = part { self.comp.back.set_clip(Some((p.cx as usize, 0, (p.cx + p.w) as usize, p.h as usize))); }
            m.draw(&mut self.comp.back, &mut self.fonts, self.accent, part.map_or((0, 0), |p| p.shift()), self.locale.rtl);
            self.comp.back.set_clip(Some(clip));
            let over = self.over();
            self.comp.back.turn(over);
        }
        self.draw_keys();
        self.draw_glance();
        if let Some(s) = &self.sheet { printsheet::panel(&mut self.comp.back, &mut self.fonts, s, self.accent, self.w as f32, self.h as f32); }
        if let Some(s) = &self.asking { crate::filesheet::panel(&mut self.comp.back, &mut self.fonts, s, self.accent, self.w as f32, self.h as f32); }
        if let Some((order, sel, _)) = &self.switcher {
            let mut signs = order.iter().filter(|a| self.idx(**a).is_some()).map(|a| self.sign_of(*a)).collect::<Vec<_>>().into_iter();
            let Desktop { comp, fonts, wins, clients, accent, w, h, .. } = self;
            let tiles: Vec<centre::Tile> = order.iter().filter_map(|app| {
                let win = wins.iter().find(|x| x.app == *app)?;
                let title = match app { App::Client(slot) => clients.iter().find(|c| c.slot == *slot).map(|c| c.title.clone()).unwrap_or_default(), a => String::from(a.name()) };
                Some(centre::Tile { icon: signs.next()?, title, pixels: win.body.as_ref() })
            }).collect();
            centre::switcher(&mut comp.back, fonts, &tiles, *sel, *accent, *w as f32, *h as f32);
        }
        let pal = self.pal();
        if let Some((req, focus)) = &self.prompt { let sign = self.sign_for(&req.app); sysui::permission_prompt(&mut self.comp.back, &mut self.fonts, &sign, req, *focus, self.accent, &pal); }
        if let Some(e) = &self.elevate { if self.locked.is_none() { let sign = self.sign_for(&e.req.program); sysui::elevation_prompt(&mut self.comp.back, &mut self.fonts, &sign, e, self.accent, &pal); } }
        self.draw_placing();
        self.draw_desk();
        self.draw_typing();
        self.draw_sound();
        self.draw_toast();
        self.draw_caption();
        // Beside the pointer, and round a part of the screen.
        self.comp.back.turn(0);
        self.draw_held();
        self.draw_label();
        self.draw_pick();
        self.draw_fades();
    }

    /// Where the screen reader's caption strip goes: under the bar, centred.
    fn caption_rect(&self) -> Rect { let w = (self.w as f32 - 160.0).min(900.0); Rect::new((self.w as f32 - w) * 0.5, BAR_H + 6.0, w, 40.0) }

    /// What the reader's caption says; empty: it does not show.
    fn caption_now(&self) -> &str { if self.access.reader { &self.caption } else { "" } }

    fn draw_caption(&mut self) {
        if self.ime.is_some() {
            let (x, y) = (self.w as f32 - 220.0, self.h as f32 - 140.0);
            self.comp.back.fill_rrect(x, y, 180.0, 40.0, 10.0, BLACK, 0.88);
            let t = self.ime_caption.clone();
            self.fonts.draw_centered(&mut self.comp.back, crate::text::Face::Semibold, 17.0, x + 90.0, y + 26.0, &t, WHITE, 1.0);
        }
        self.caption_drawn = String::from(self.caption_now());
        if self.caption_drawn.is_empty() { return; }
        let r = self.caption_rect();
        self.comp.back.fill_rrect(r.x, r.y, r.w, r.h, 12.0, BLACK, 0.88);
        self.comp.back.stroke_rrect(r.x, r.y, r.w, r.h, 12.0, 1.5, if self.access.contrast { crate::theme::CONTRAST_ACCENT } else { WHITE }, 0.6);
        let mut text = self.caption.clone();
        while self.fonts.measure(crate::text::Face::Semibold, 17.0, &text, 0.0) > r.w - 32.0 && text.chars().count() > 4 { text.pop(); }
        self.fonts.draw_in(&mut self.comp.back, crate::text::Face::Semibold, 17.0, (r.x, r.w), r.y + 26.0, &text, WHITE, 1.0);
    }

    /// Where the pointer is, in pixels. (It goes from pixel to pixel, also where a point has several.)
    pub fn cursor_px(&self) -> (i32, i32) { (self.scale.first(self.cursor.0) + self.fine.0, self.scale.first(self.cursor.1) + self.fine.1) }
    /// The point it is at there; what is left of the pixels is kept.
    pub fn cursor_from_px(&mut self, x: i32, y: i32) -> (i32, i32) {
        let s = self.scale;
        let p = (s.point(x), s.point(y));
        self.fine = (x - s.first(p.0), y - s.first(p.1));
        p
    }
    /// The pixel its picture begins at.
    fn sprite_origin(&self) -> (i32, i32) { let c = self.cursor_px(); (c.0 - self.sprite.hot.0, c.1 - self.sprite.hot.1) }

    /// The pixel of the canvas for pixel `(tx, ty)` of the desktop, if one of an output is there.
    fn canvas_px(&self, tx: i32, ty: i32) -> Option<(usize, usize)> {
        let (pw, ph) = (self.comp.back.pw as i32, self.comp.back.ph as i32);
        let (x, y) = match self.comp.fold {
            None => (tx, ty),
            // (Outputs begin where a point does.)
            Some(f) => {
                let s = self.scale;
                let (x, y) = (s.point(tx), s.point(ty));
                let p = f.point(x, y)?;
                (tx + s.first(p.0 as i32 - x), ty + s.first(p.1 as i32 - y))
            }
        };
        (x >= 0 && x < pw && y >= 0 && y < ph).then_some((x as usize, y as usize))
    }

    /// The highest a window's top may go: below the menu bar, or onto an extended output above.
    fn top_limit(&self) -> f32 {
        let y0 = self.bounds().1;
        if y0 < 0 { y0 as f32 } else { BAR_H + 4.0 }
    }

    fn draw_cursor(&mut self) {
        let (ox, oy) = self.sprite_origin();
        let (sw, sh) = (self.sprite.w, self.sprite.h);
        let cw = self.comp.back.pw;
        for y in 0..sh {
            for x in 0..sw {
                let (tx, ty) = (ox + x as i32, oy + y as i32);
                if let Some((cx, cy)) = self.canvas_px(tx, ty) {
                    self.saved[y * sw + x] = self.comp.back.px[cy * cw + cx];
                }
            }
        }
        self.saved_at = Some((ox, oy));
        match self.comp.fold {
            None => self.comp.back.draw_sprite(&self.sprite.px, &self.sprite.alpha, sw, ox, oy),
            Some(f) => {
                // Each output's part of the sprite (it may sit across the edge between them).
                let (h, s) = (self.h, self.scale);
                let (x0, y0, x1, y1) = (s.point(ox), s.point(oy), s.point_after(ox + sw as i32), s.point_after(oy + sh as i32));
                for p in f.parts() {
                    if !p.reaches(x0, y0, x1, y1) { continue; }
                    let (dx, dy) = p.shift();
                    let (dx, dy) = (s.first(dx), s.first(dy));
                    let c = p.canvas();
                    self.comp.back.set_clip(Some((c.0 as usize, 0, c.2 as usize, (c.3 as usize).min(h))));
                    self.comp.back.draw_sprite(&self.sprite.px, &self.sprite.alpha, sw, ox + dx, oy + dy);
                }
                if x0 < f.w && x1 > 0 && y0 < f.h && y1 > 0 {
                    self.comp.back.set_clip(Some((0, 0, f.w as usize, h)));
                    self.comp.back.draw_sprite(&self.sprite.px, &self.sprite.alpha, sw, ox, oy);
                }
                self.comp.back.set_clip(None);
            }
        }
    }

    fn restore_cursor(&mut self) {
        let Some((ox, oy)) = self.saved_at.take() else { return };
        let (sw, sh) = (self.sprite.w, self.sprite.h);
        let cw = self.comp.back.pw;
        for y in 0..sh {
            for x in 0..sw {
                let (tx, ty) = (ox + x as i32, oy + y as i32);
                if let Some((cx, cy)) = self.canvas_px(tx, ty) {
                    self.comp.back.px[cy * cw + cx] = self.saved[y * sw + x];
                }
            }
        }
    }

    /// What changed since it was asked last, in pixels of [`Desktop::back`].
    pub fn take_damage_px(&mut self) -> Vec<(usize, usize, usize, usize)> {
        self.take_damage().iter().map(|r| self.comp.back.touched((r.x0 as usize, r.y0 as usize, r.x1 as usize, r.y1 as usize))).collect()
    }
    /// The pointer at a pixel of the screen, where the kernel has it.
    pub fn pointer_at_px(&mut self, x: i32, y: i32, p: &mut dyn Provider) -> Redraw {
        let (x, y) = self.cursor_from_px(x, y);
        self.handle(Event::Pointer { x, y }, p)
    }
    /// [`Desktop::media_tick`], saying in pixels what is to be presented.
    pub fn media_tick_px(&mut self, t: MediaTick) -> MediaDraw {
        match self.media_tick(t) {
            MediaDraw::Rect(x0, y0, x1, y1) => { let a = self.comp.back.touched((x0, y0, x1, y1)); MediaDraw::Rect(a.0, a.1, a.2, a.3) }
            other => other,
        }
    }

    /// Moves the pointer without recompositing. Returns the pixels
    /// (x0, y0, x1, y1) that must be presented.
    pub fn update_cursor(&mut self) -> (usize, usize, usize, usize) {
        if self.lift.is_some() { return (0, 0, 0, 0); }
        let old = self.saved_at;
        self.restore_cursor();
        self.draw_cursor();
        let new = self.saved_at.unwrap();
        let r = self.sprite_from(old.unwrap_or(new), new);
        self.comp.back.pixels((r.x0 as usize, r.y0 as usize, (r.x1 as usize).min(self.comp.back.w), (r.y1 as usize).min(self.h)))
    }
}

/// Where the pointer at `x` is, counted from the right side of what is `w` wide: in [a, b) there exactly when `x` is in
/// [w - b, w - a), also where these are no whole numbers.
fn other_side(w: f32, x: f32) -> f32 { w - x - 1.0 / 64.0 }

/// A lifted window's layer: its body and shadow (x0, y0, x1, y1, desktop coordinates; may reach off the screen).
fn lift_extent(r: Rect) -> (i32, i32, i32, i32) {
    let m = (SH_M + SH_OFF) as i32 + 4;
    (r.x as i32 - m, r.y as i32 - m, (r.x + r.w) as i32 + m + 1, (r.y + r.h) as i32 + m + 1)
}

/// A premultiplied B8G8R8A8 pixel from the same drawing over black (`b`) and over white (`w`): over white each
/// channel is the colour plus (1 - coverage) * 255, over black the colour alone.
pub fn premul_from(b: u32, w: u32) -> u32 {
    let mut cover = 0u32;
    for sh in [0, 8, 16] { cover += 255 - (((w >> sh) & 0xFF).saturating_sub((b >> sh) & 0xFF)); }
    let a = (cover + 1) / 3;
    let mut v = a << 24;
    for sh in [0, 8, 16] { v |= ((b >> sh) & 0xFF).min(a) << sh; }
    v
}

/// Everything a window draws on the screen: its body, its shadow (offset downwards) and its focus outline.
fn win_extent(fold: Option<Fold>, r: Rect) -> Region {
    let m = (SH_M + SH_OFF) as i32 + 4;
    desk_region(fold, r.x as i32 - m, r.y as i32 - m, (r.x + r.w) as i32 + m + 1, (r.y + r.h) as i32 + m + 1)
}

fn aurafs_parent(p: &str) -> String {
    match p.rfind('/') { Some(0) | None => String::from("/"), Some(i) => p[..i].to_string() }
}
