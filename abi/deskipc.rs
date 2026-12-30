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
/// from, `SurfaceDocument` (ABI 1.42) and `Leaving`, and the provider's `keep_windows` (windows that open again). 26: the outcome's `smooth` (the
/// magnifier's edges), and an outcome of `Render` without rectangles says that nothing changed. 27: `SurfaceScale` and
/// `SURF_EV_SCALE` (ABI 1.45). 28: the provider's `app_face` (what an app is called and its icon), and the icons in the lists of
/// packages and grants. 29: `app_face` also says which files the app opens. 30: `Init` says how large the screen is in millimetres, and
/// `ScreenSize` when that changes. 31: what is in a folder comes with when it was changed. 32: `Glance`, and the provider's `glance`
/// (a quick look at a file). 33: `Preview`, and the provider's `preview` (small pictures in a folder).
/// 34: the provider's `backup_state` and `backup_on` (backups are turned on in Settings).
pub const VERSION: u32 = 34;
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
/// A primary and three extended outputs, plus room for a window's shadow outside the visible screen.
pub const SCREEN_COORD_LIMIT: u32 = SCREEN_MAX_SIDE * 4 + 1024;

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

/// A provider call advances exactly once and must fit the published buffer.
pub fn valid_call(seq: u32, served: u32, len: u32) -> bool {
    seq == served.wrapping_add(1) && len != 0 && len as usize <= CALL_MAX
}

/// Detached desktops can never use the provider. During the handover following a successful
/// sign-in, the old desktop may only query whether it needs to yield to the new session.
pub fn provider_call_allowed(attached: bool, switching: bool, switch_query: bool) -> bool {
    attached && (!switching || switch_query)
}

/// All untrusted picture dimensions are checked before allocation, multiplication or conversion.
pub fn picture_pixels(w: usize, h: usize) -> Option<usize> {
    if w == 0 || h == 0 || w > SCREEN_MAX_SIDE as usize || h > SCREEN_MAX_SIDE as usize { return None; }
    let n = w.checked_mul(h)?;
    (n as u64 <= PIC_MAX_PIXELS).then_some(n)
}

pub fn screen_point(x: i32, y: i32) -> bool {
    x.unsigned_abs() <= SCREEN_COORD_LIMIT && y.unsigned_abs() <= SCREEN_COORD_LIMIT
}

/// A lifted window can extend beyond the screen; never accept coordinates or extents
/// that can overflow a driver or the kernel's damage calculations.
pub fn layer_pixels(x: i32, y: i32, w: u32, h: u32, max_pixels: u64) -> Option<usize> {
    if !screen_point(x, y) || w == 0 || h == 0 || w > SCREEN_COORD_LIMIT || h > SCREEN_COORD_LIMIT { return None; }
    let n = (w as usize).checked_mul(h as usize)?;
    (n as u64 <= max_pixels).then_some(n)
}

/// Validate the desktop's claimed back-buffer geometry before allocating or copying.
/// Only Init may establish the initial dimensions; later changes must be authorized
/// by a kernel-issued output command (a refused layout may keep the original size).
pub fn back_pixels(w: u32, h: u32, before: (usize, usize), proposed: Option<(usize, usize)>, init: bool, max_pixels: u64) -> Option<usize> {
    if w == 0 || h == 0 || w > SCREEN_MAX_SIDE || h > SCREEN_MAX_SIDE { return None; }
    let size = (w as usize, h as usize);
    if (init && proposed != Some(size)) || (!init && before != size && proposed != Some(size)) { return None; }
    let n = size.0.checked_mul(size.1)?;
    (n as u64 <= max_pixels).then_some(n)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn calls_must_be_consecutive_and_complete() {
        assert!(valid_call(1, 0, 8));
        assert!(valid_call(0, u32::MAX, CALL_MAX as u32));
        assert!(!valid_call(0, 0, 8));
        assert!(!valid_call(2, 0, 8));
        assert!(!valid_call(1, 0, 0));
        assert!(!valid_call(1, 0, CALL_MAX as u32 + 1));
    }
    #[test]
    fn provider_calls_are_bound_to_the_attached_session() {
        assert!(provider_call_allowed(true, false, false));
        assert!(provider_call_allowed(true, true, true));
        assert!(!provider_call_allowed(true, true, false));
        assert!(!provider_call_allowed(false, false, false));
        assert!(!provider_call_allowed(false, true, true));
    }
    #[test]
    fn pictures_and_layers_are_bounded() {
        assert_eq!(picture_pixels(4096, 2304), Some(9_437_184));
        assert_eq!(picture_pixels(usize::MAX, 2), None);
        assert_eq!(picture_pixels(0, 1), None);
        assert_eq!(picture_pixels(7680, 7680), None);
        assert!(screen_point(-7680, 20));
        assert!(!screen_point(i32::MIN, 0));
        assert!(!screen_point(0, i32::MAX));
        assert_eq!(layer_pixels(-80, 20, 640, 480, 1_000_000), Some(307_200));
        assert_eq!(layer_pixels(i32::MAX, 0, 2, 2, 1_000_000), None);
        assert_eq!(layer_pixels(0, 0, u32::MAX, 1, u64::MAX), None);
        assert_eq!(layer_pixels(0, 0, 4096, 4096, 1_000_000), None);
    }
    #[test]
    fn desktop_geometry_cannot_change_without_permission() {
        let old = (1280, 800);
        let next = (2560, 800);
        let max = 32768 * 1024;
        assert_eq!(back_pixels(1280, 800, old, None, false, max), Some(1_024_000));
        assert_eq!(back_pixels(2560, 800, old, None, false, max), None);
        assert_eq!(back_pixels(2560, 800, old, Some(next), false, max), Some(2_048_000));
        assert_eq!(back_pixels(1280, 800, old, Some(next), false, max), Some(1_024_000));
        assert_eq!(back_pixels(1280, 800, (1, 1), Some(old), true, max), Some(1_024_000));
        assert_eq!(back_pixels(1, 1, (1, 1), Some(old), true, max), None);
        assert_eq!(back_pixels(0, 800, old, Some((0, 800)), false, max), None);
        assert_eq!(back_pixels(7680, 7680, old, Some((7680, 7680)), false, max), None);
        assert_eq!(back_pixels(u32::MAX, 1, old, None, false, max), None);
    }
}
