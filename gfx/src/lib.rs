#![no_std]
extern crate alloc;

pub mod a11y;
pub mod agx;
pub mod apps;
pub mod backups;
pub mod canvas;
pub mod centre;
pub mod chrome;
pub mod compositor;
pub mod damage;
pub mod desktop;
pub mod edid;
pub mod enlarge;
pub mod icons;
pub mod keys;
mod knobs;
pub mod lock;
pub mod menubar;
pub mod paper;
pub mod progmenu;
pub mod provider;
pub mod region;
pub mod rows;
pub mod sysui;
pub mod text;
pub mod theme;
pub mod wire;
pub mod wifimenu;
pub mod volume;
pub mod printers;
pub mod printsheet;
pub mod filelist;
pub mod filesheet;
#[path = "../../abi/gpulayer.rs"]
pub mod gpulayer;
pub mod remote;
pub mod scale;
pub mod shot;
pub mod surface;
pub mod surfspec;
/// The system-call table and constants (for the app-surface protocol, `CALL_SURFACE`).
#[path = "../../abi/syscall.rs"]
pub mod sysabi;
pub mod task_manager;

pub use canvas::{mix, rgb, Canvas, Color};
pub use desktop::{is_media, is_picture, App, Desktop, Event, Key, MediaDraw, MediaTick, Redraw};
pub use text::{Face, Fonts};
pub use intl;
