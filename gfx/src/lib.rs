#![no_std]
extern crate alloc;

pub mod apps;
pub mod canvas;
pub mod chrome;
pub mod compositor;
pub mod damage;
pub mod desktop;
pub mod icons;
pub mod lock;
pub mod provider;
pub mod sysui;
pub mod text;
pub mod theme;
pub mod wire;
pub mod remote;
mod task_manager;

pub use canvas::{mix, rgb, Canvas, Color};
pub use desktop::{is_media, App, Desktop, Event, Key, MediaDraw, MediaTick, Redraw};
pub use text::{Face, Fonts};
