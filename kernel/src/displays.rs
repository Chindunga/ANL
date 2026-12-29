//! Displays: the size the display driver shows, displays that come and go, and the desktop extended over them.
use super::*;

/// Read only from the volume that supplied this EFI executable. No storage
/// controller is started by AuroraOS in this build, even if this read fails.
/// What the firmware offered and what was chosen at boot, for the `display` call (no heap yet at that point).
pub(crate) struct DisplayModes { pub(crate) modes: [(u16, u16); 48], pub(crate) n: usize, pub(crate) wanted: Option<(u16, u16)>, pub(crate) applied: bool, pub(crate) own: bool, pub(crate) keep: bool, pub(crate) current: (u32, u32) }

pub(crate) static DISPLAY_MODES: crate::klock::Mutex<DisplayModes> = crate::klock::Mutex::new(DisplayModes { modes: [(0, 0); 48], n: 0, wanted: None, applied: false, own: false, keep: false, current: (0, 0) });

/// `mode WxH` from `\aurora\display.conf` on the boot volume, and whether it says `mode firmware`; read before the kernel heap exists.
pub(crate) fn read_display_conf() -> Option<(Option<(u16, u16)>, bool)> {
    use uefi::proto::media::file::{File, FileAttribute, FileMode};
    let mut fs = boot::get_image_file_system(boot::image_handle()).ok()?;
    let mut file = fs.open_volume().ok()?
        .open(uefi::cstr16!("\\aurora\\display.conf"), FileMode::Read, FileAttribute::empty()).ok()?
        .into_regular_file()?;
    let mut buf = [0u8; 128];
    let n = file.read(&mut buf).ok()?;
    let text = core::str::from_utf8(&buf[..n.min(buf.len())]).ok()?;
    Some((aush::parse_display_mode(text), aush::keeps_display_mode(text)))
}

/// Display hot plug: tells devd about monitors connected and carries out its answers (and the user's choices,
/// which reach devd through `display`). True when the extended outputs changed: the desktop then takes
/// `video::desk_list()`.
pub(crate) fn sync_displays(devd: Option<u32>, now_ms: u64, primary: (usize, usize), stride: usize) -> bool {
    let mut change = false;
    let events = core::mem::take(&mut udrv::DISPLAYS.lock().events);
    let mut held = Vec::new();
    for e in events {
        let i = e.scanout as usize;
        // Monitors found at start-up wait for devd (started by initd after the display driver), so that devd
        // decides them as it does monitors plugged in later; the driver mirrors them meanwhile.
        if e.connected && devd.is_none() && now_ms < DISPLAY_BOOT_WAIT_MS { held.push(e); continue; }
        if !e.connected {
            let mut d = udrv::DISPLAYS.lock();
            d.asked[i] = 0;
            d.role[i] = 0;
            drop(d);
            klog!("[ ok ] display: the monitor on output {} was disconnected; the driver turned the output off", i);
            if video::exts().iter().any(|x| x.out as usize == i) { drop_extended(primary, i as u8); change = true; }
            continue;
        }
        klog!("[ ok ] display: a monitor was connected to output {} ({}x{})", i, e.w, e.h);
        let msg = format!("display display{} {}x{}", i, e.w, e.h);
        if devd.is_some_and(|p| proc::kernel_send(p, msg.as_bytes())) {
            klog!("[ ok ] display: output {} offered to devd, which chooses what it shows", i);
            udrv::DISPLAYS.lock().asked[i] = now_ms.max(1);
        } else {
            udrv::DISPLAYS.lock().answer[i] = 2;
            klog!("[ ok ] display: output {} mirrors the desktop (chosen by the kernel; devd is not running)", i);
        }
    }
    for i in 0..16 {
        let asked = udrv::DISPLAYS.lock().asked[i];
        if asked == 0 { continue; }
        let key = format!("display{}", i);
        let before = video::exts();
        let mine = before.iter().find(|x| x.out as usize == i).copied();
        let place_words = |side: Side, of: u8, along: i16| format!("{} {}{}", side.words(), if of == 0 { String::from("the primary output") } else { format!("output {}", of) }, side.along_words(along));
        let answer = match udrv::take_match(&key) {
            Some(Some(n)) if n == "mirror" => { klog!("[ ok ] display: output {} mirrors the desktop (chosen by devd)", i); 2 }
            Some(Some(n)) if Side::parse_role_along(&n).is_some() => {
                let (side, of, along) = Side::parse_role_along(&n).unwrap_or((Side::Right, 0, 0));
                let (mw, mh) = udrv::DISPLAYS.lock().size[i];
                let want = video::ExtOut { out: i as u8, w: mw as u32, h: (mh as u32).min(primary.1 as u32), side: side.as_u8(), of, along };
                match fit_extended(primary, stride, &before, want) {
                    Err(why) => { klog!("[ ok ] display: output {} mirrors the desktop (devd chose extend, but {})", i, why); 2 }
                    Ok((list, got)) => {
                        let at = place_words(Side::from_u8(got.side), got.of, got.along);
                        match mine {
                            Some(m) if m == got => klog!("[ ok ] display: output {} keeps extending the desktop", i),
                            Some(_) => klog!("[ ok ] display: output {} now extends the desktop {} (chosen by devd)", i, at),
                            None => klog!("[ ok ] display: output {} extends the desktop ({}x{} {}; chosen by devd)", i, got.w, got.h, at),
                        }
                        if got.of != of || got.side != side.as_u8() { klog!("[ ok ] display: output {} stands {} instead of {}", i, at, place_words(side, of, along)); }
                        if mine != Some(got) || video::exts() != list { set_extended(primary, &before, list); change = true; }
                        4
                    }
                }
            }
            Some(Some(n)) => { klog!("[deny] display: devd named {} for output {}, which is not a display role; left dark", n, i); 3 }
            Some(None) => { klog!("[ ok ] display: devd chose to leave output {} dark", i); 3 }
            None if now_ms.saturating_sub(asked) < udrv::devd_wait_ms() => continue,
            None => { klog!("[ ok ] display: output {} mirrors the desktop (chosen by the kernel; devd did not answer)", i); 2 }
        };
        // An output that extended the desktop and now mirrors or goes dark: the desktop shrinks back.
        if mine.is_some() && answer != 4 { drop_extended(primary, i as u8); change = true; }
        let mut d = udrv::DISPLAYS.lock();
        d.asked[i] = 0;
        d.role[i] = match answer { 2 => 1, 4 => 3, _ => 2 };
        if d.answer[i] == 1 { d.answer[i] = answer; }
    }
    udrv::DISPLAYS.lock().events.extend(held);
    change
}

/// Where extended output `want` can stand beside the others (`list`, which it may already be in): as asked,
/// or else, when that place is taken, on the same side of the last output there. Returns the new list and the
/// place it got, or why it cannot extend the desktop.
pub(crate) fn fit_extended(primary: (usize, usize), stride: usize, list: &[video::ExtOut], want: video::ExtOut) -> Result<(Vec<video::ExtOut>, video::ExtOut), String> {
    let at = list.iter().position(|x| x.out == want.out);
    let base: Vec<video::ExtOut> = list.iter().filter(|x| x.out != want.out).copied().collect();
    if base.len() >= aurora_gfx::compositor::MAX_EXT { return Err(format!("{} outputs already extend the desktop", base.len())); }
    let room = stride.saturating_sub(primary.0 + base.iter().map(|x| x.w as usize).sum::<usize>());
    let w = (want.w as usize).min(room);
    if w < 320 || want.h < 200 { return Err(String::from("the screen buffer has no room for it")); }
    // Beside an output that does not extend the desktop (not connected yet, or mirroring): beside the primary
    // output until it does.
    let want = video::ExtOut { w: w as u32, of: if want.of != 0 && !base.iter().any(|x| x.out == want.of) { 0 } else { want.of }, ..want };
    // Beside the output asked for, then the same side of each other extended output.
    let mut tries = alloc::vec![want];
    for b in base.iter().rev() { if b.out != want.of { tries.push(video::ExtOut { of: b.out, ..want }); } }
    if want.of != 0 { tries.push(video::ExtOut { of: 0, ..want }); }
    for t in tries {
        // In its old place in the list when that still works (the columns of the others stay), else last.
        let mut cand = base.clone();
        let k = at.filter(|&k| t.of == 0 || base[..k.min(base.len())].iter().any(|x| x.out == t.of)).unwrap_or(base.len()).min(base.len());
        cand.insert(k, t);
        if video::place(primary.0, primary.1, &cand).is_ok() { return Ok((cand, t)); }
    }
    Err(String::from("there is no free place beside the outputs"))
}

/// Output `i` no longer extends the desktop: the outputs that stood beside it take its place, and any that no
/// longer fit mirror the desktop instead.
pub(crate) fn drop_extended(primary: (usize, usize), i: u8) {
    let before = video::exts();
    let Some(gone) = before.iter().find(|x| x.out == i).copied() else { return };
    let mut list: Vec<video::ExtOut> = Vec::new();
    for x in before.iter().filter(|x| x.out != i) {
        let x = if x.of == i { video::ExtOut { of: gone.of, ..*x } } else { *x };
        let mut cand = list.clone();
        cand.push(x);
        if video::place(primary.0, primary.1, &cand).is_ok() { list = cand; continue; }
        // Its place is taken now: the same side of the primary output, else it mirrors.
        let y = video::ExtOut { of: 0, ..x };
        let mut cand = list.clone();
        cand.push(y);
        if video::place(primary.0, primary.1, &cand).is_ok() { list = cand; continue; }
        klog!("[ ok ] display: output {} mirrors the desktop now (its place went with output {})", x.out, i);
        let mut d = udrv::DISPLAYS.lock();
        d.role[x.out as usize] = 1;
        if d.answer[x.out as usize] != 1 { d.answer[x.out as usize] = 2; }
    }
    if list.is_empty() {
        klog!("[ ok ] display: the desktop is {}x{} again; windows on output {} come back to the primary output", primary.0, primary.1, i);
    } else {
        klog!("[ ok ] display: output {} no longer extends the desktop; windows on it move onto the other outputs", i);
    }
    set_extended(primary, &before, list);
}

/// The extended outputs are now `list`: each output whose column in the screen buffer moved is shown again
/// from its new column (the driver asks for the answer), and the damage covers them all.
pub(crate) fn set_extended(primary: (usize, usize), before: &[video::ExtOut], list: Vec<video::ExtOut>) {
    let col = |l: &[video::ExtOut], out: u8| { let mut x = primary.0 as u32; for e in l { if e.out == out { return Some((x, e.w)); } x += e.w; } None };
    {
        let mut d = udrv::DISPLAYS.lock();
        for e in &list {
            let (x, w) = col(&list, e.out).unwrap_or((primary.0 as u32, e.w));
            d.at[e.out as usize] = x;
            if col(before, e.out) != Some((x, w)) && before.iter().any(|b| b.out == e.out) && d.answer[e.out as usize] != 1 { d.answer[e.out as usize] = 4; }
        }
    }
    let total: usize = list.iter().map(|e| e.w as usize).sum();
    x86_64::instructions::interrupts::without_interrupts(|| *video::EXTS.lock() = list);
    set_damage_width(primary.0 + total);
}

/// How long after start-up monitors found then wait for devd before the kernel decides them (mirror).
pub(crate) const DISPLAY_BOOT_WAIT_MS: u64 = 30_000;

/// The `display` shell call: what each output shows, or the user's choice for output `n` (`extend`, `mirror`,
/// `dark`), which devd, the authority on device roles, keeps and answers; the loop carries the answer out.
pub(crate) fn display_call(set: Option<(u32, &str)>) -> Result<Vec<String>, String> {
    let names = ["", "mirrors the desktop", "dark", "extends the desktop"];
    match set {
        None => {
            let (pw, ph) = x86_64::instructions::interrupts::without_interrupts(|| { let s = video::SCREEN.lock(); (s.w, s.h) });
            // Without a display driver the picture is the firmware's.
            let (pw, ph) = if pw == 0 { let (w, h) = DISPLAY_MODES.lock().current; (w as _, h as _) } else { (pw, ph) };
            let x = video::exts();
            let d = udrv::DISPLAYS.lock();
            let mut out = alloc::vec![format!("output 0  {}x{}  primary: menu bar, Dock and dialogs{}", pw, ph, crate::monitor::said(0))];
            for i in 1..16 {
                if d.role[i] == 0 { continue; }
                let (w, h) = d.size[i];
                let at = match x.iter().find(|e| e.out as usize == i) { Some(e) if d.role[i] == 3 => format!(", {}x{} {} output {}{}", e.w, e.h, Side::from_u8(e.side).words(), e.of, Side::from_u8(e.side).along_words(e.along)), _ => String::new() };
                out.push(format!("output {}  {}x{}  {}{}{}", i, w, h, names[d.role[i] as usize], at, crate::monitor::said(i)));
            }
            Ok(out)
        }
        Some((n, role)) => {
            if n == 0 { return Err(String::from("output 0 is the primary output; it always shows the desktop")); }
            // `left`, `right`, `above` and `below` extend the desktop on that side of the primary output
            // (`extend` is right), and `<side>-of-<m>` on that side of output m; `-by-<n>` moves it n pixels along
            // the edge.
            let (role, along) = match role.split_once("-by-") {
                Some((r, v)) => (r, v.parse::<i16>().ok().filter(|v| (-9999..=9999).contains(v)).ok_or_else(|| format!("{} is not a number of pixels (-9999 to 9999)", v))?),
                None => (role, 0),
            };
            let (word, of) = match role.split_once("-of-") { Some((w, m)) => (w, m.parse::<u8>().map_err(|_| format!("{} is not an output number", m))?), None => (role, 0) };
            let side = match word { "right" | "extend" => Some(Side::Right), "left" => Some(Side::Left), "above" => Some(Side::Above), "below" => Some(Side::Below), _ => None };
            if of as u32 == n { return Err(format!("output {} cannot stand beside itself", n)); }
            if of >= 16 { return Err(format!("no output {}", of)); }
            let made;
            let role = match side { Some(s) => { made = s.role_along(of, along); made.as_str() } None if of == 0 && along == 0 => role, None => return Err(format!("{} is not a side (left, right, above, below)", word)) };
            if Side::parse_role_along(role).is_none() && !["mirror", "dark"].contains(&role) { return Err(format!("{} is not a display role (extend, left, right, above, below, mirror, dark; <side> of <output>, <side> by <pixels>)", role)); }
            let i = n as usize;
            if i >= 16 || udrv::DISPLAYS.lock().role[i] == 0 { return Err(format!("no monitor on output {}; `display` lists them", n)); }
            let devd = proc::init_service("devd").ok_or_else(|| String::from("devd is not running; it keeps display roles"))?;
            if !proc::kernel_send(devd, format!("displayset display{} {}", n, role).as_bytes()) { return Err(String::from("devd did not take the message")); }
            let now_ms = arch::idt::TICKS.load(Ordering::Relaxed) * 10;
            let mut d = udrv::DISPLAYS.lock();
            d.asked[i] = now_ms.max(1);
            d.answer[i] = 1;
            Ok(alloc::vec![format!("output {}: {} asked of devd; the driver follows its answer", n, role)])
        }
    }
}

/// The driver's damage rectangles cover the primary output and an extended one.
pub(crate) fn set_damage_width(w: usize) {
    x86_64::instructions::interrupts::without_interrupts(|| {
        let mut s = video::SCREEN.lock();
        let h = s.h;
        s.regions.resize(w as u32, h);
    });
}

/// A RAM screen buffer `w` x `h`, rows `stride` pixels apart (wider than `w` leaves room to the right for an
/// extended display; docs/GRAPHICS.md).
pub(crate) fn ram_framebuffer(w: usize, h: usize, stride: usize) -> video::Framebuffer {
    let pages = (stride * h * 4).div_ceil(4096);
    let p = crate::low_pages(pages).expect("screen buffer");
    // SAFETY: the pages just allocated.
    unsafe { core::ptr::write_bytes(p.as_ptr(), 0, pages * 4096) };
    video::Framebuffer { ptr: p.as_ptr() as *mut u32, w, h, stride, rgb: false, shadow: true }
}
