//! The kernel and the desktop process (`desktopd`).
//!
//! The window manager, the built-in apps and everything they draw run in `desktopd`, a ring-3 process under
//! the desktop account with a system-call filter (console, memory and messages only). The kernel keeps the
//! screen, the input devices and the session (files, accounts, keys); `desktopd` reaches the session only
//! through the `Provider` calls in `gfx/src/wire.rs`, which the kernel checks and answers. They share one
//! control block, [`Ctl`], in `desktopd`'s memory; the kernel reads and writes it there.
//!
//! Start-up: the kernel starts `desktopd` and sends [`MSG_HELLO`]. `desktopd` maps its buffers, fills in their
//! addresses, and prints `desktopd: ctl <hex address>` once.
//!
//! A command (`gfx/src/remote.rs`): the kernel writes it to `cmd_addr`, sets `cmd_len` and then `cmd_seq`, and
//! sends [`MSG_WAKE`]. While `desktopd` works on it, it may ask the session something: it writes the encoded
//! call to `call_addr`, sets `call_len` and `call_seq` and rings the kernel's doorbell; the kernel writes the
//! answer to `ans_addr`, sets `ans_len` and `ans_seq` and wakes it. When the command is done, `desktopd`
//! writes its outcome to `out_addr`, sets `out_len` and `done_seq = cmd_seq`, and rings the doorbell.
//! Pixels are read straight from the desktop's own picture (`back_addr`, `back_w` x `back_h` 32-bit pixels),
//! which `desktopd` publishes after every command because it moves when the screen size changes. A video
//! picture for the Player goes the other way through `pic_addr` (room for `pic_cap` pixels; a command asks
//! for more room first). Each field is written by one side only.

pub const MAGIC: u32 = 0x4B53_4544; // "DESK"
/// 2: `Render` reports the damaged rectangles. 3: program windows (`SurfaceNew`, `SurfaceCommit`,
/// `SurfaceGone`; the outcome's `surface_addr` and `surface_events`). 4: the outcome's `wake` (when the desktop
/// next needs a `Tick`) and the `Visual` shell effect. 5: `SurfaceResize` (the outcome's `surface_addr` is the
/// new buffer). 6: application services (`SurfaceNotify`, `ClipSet`, `ClipGet`, `Appearance`, `OpenFile`). 7:
/// `AppCrashed`, `DropTake`, and the provider's `health` call. 8: GPU layers (`GpuLayers`; the outcome's `layer` and
/// `layer_addr`, a dragged window lifted off the desktop for the display driver to blend over it). 9: `NetState`
/// (the Wi-Fi state for the bar's signal icon). 10: `Event::With` (Ctrl or Shift at the next press), `Key::Erase`, and the
/// trash can's kinds of file work. 11: `Event::Menu` (the other mouse button), `Key::ContextMenu`, and the provider's
/// `secret_at` (which part of a typed line shows as dots) and `file_went` (where something went in the trash can) calls. 12:
/// `TextDrag`, and `DropTake` for text (ABI 1.34). 13: `Key::Shot` and `Key::Desk`, and the provider's `picture_part` (a
/// screenshot goes to its file). 14: `Look` instead of `Theme`, `Backdrop`, and the provider's `backdrop` and `keep` calls. 15:
/// `SurfaceMenus` (ABI 1.35). 16: `UpdateNote` says what is installed by itself. 17: the
/// provider's `printers` says what each printer can do, `print_file` takes what was chosen for the job, and
/// `printers_found` and `printer_do` are new (Settings > Printers). 18: `SurfacePrint` (ABI 1.36). 19:
/// `Key::Stroke`: what a key with Super or Alt does is the desktop's to say, not the kernel's. 20: the
/// provider's `opener` (the app that opens a kind of file). 21: `FilesChanged`, and the provider's `watch_files` (what
/// Files shows, so that it is told of changes). 22: `MediaCtl::Seek`, and the length of what plays in `Media`. 23: `Machine` (the
/// volume and the battery), `Key::Volume` and `Key::Play`, and the provider's `set_volume`. 24: buttons on
/// notifications (`Effect::Notify`), and `SurfaceNotifyAct` (ABI 1.39). 25: `SurfaceNew` says which app package the window is
/// from, `SurfaceDocument` (ABI 1.42) and `Leaving`, and the provider's `keep_windows` (windows that open again).
pub const VERSION: u32 = 25;
/// Messages from the kernel (the first byte; sender pid 0).
pub const MSG_HELLO: u8 = 1;
pub const MSG_WAKE: u8 = 2;
/// Buffer sizes. A command carries at most a terminal's worth of lines; an answer at most a task list or a
/// folder of a few thousand entries (a longer answer fails the call, which the desktop shows as an error).
pub const CMD_MAX: usize = 256 << 10;
pub const CALL_MAX: usize = 64 << 10;
pub const ANS_MAX: usize = 4 << 20;
pub const OUT_MAX: usize = 256 << 10;
/// The largest screen and the largest Player picture.
pub const SCREEN_MAX_SIDE: u32 = 7680;
pub const PIC_MAX_PIXELS: u64 = 4096 * 2304;

pub const STATE_STARTING: u32 = 0;
pub const STATE_READY: u32 = 1;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Ctl {
    pub magic: u32,
    pub version: u32,
    // ---- desktopd: state and buffers
    pub state: u32,
    pub pad0: u32,
    pub cmd_addr: u64,
    pub call_addr: u64,
    pub ans_addr: u64,
    pub out_addr: u64,
    pub back_addr: u64,
    pub back_w: u32,
    pub back_h: u32,
    pub pic_addr: u64,
    pub pic_cap: u64,
    // ---- kernel: one command
    pub cmd_seq: u32,
    pub cmd_len: u32,
    // ---- desktopd: one session call
    pub call_seq: u32,
    pub call_len: u32,
    // ---- kernel: its answer
    pub ans_seq: u32,
    pub ans_len: u32,
    // ---- desktopd: the outcome of `done_seq`
    pub done_seq: u32,
    pub out_len: u32,
}
