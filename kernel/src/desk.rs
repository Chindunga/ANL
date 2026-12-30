//! The desktop's side of the kernel task: input to `desktopd`, frames from it, app windows, sessions, and media. What the
//! services have for the screen arrives as [`Word`]s (`passes`).
use super::*;
use crate::proc::sysabi::usb::Motion;
use aurora_gfx::provider::{Act, Effect};

pub(crate) struct UsbInput { keys: Vec<aurora_gfx::Key>, motion: Vec<(u32, Motion)> }

pub(crate) struct Desk {
    screen: udesk::Screen,
    /// The buttons held on each mouse.
    mice: together::Buttons,
    fb: video::Framebuffer,
    /// What this pass has to draw.
    redraw: Redraw,
    /// The pointer and its buttons.
    px: i32, py: i32, button: bool, other: bool,
    /// When raw input (any key, modifiers included, or pointer motion) last arrived: the display wakes on it even while
    /// blanked, when no frames are drawn and the desktop's own idea of the last input is not current.
    raw_input_at: u64,
    last_min: i64, last_s: u64, last_bars: u8, next_bars: u64,
    /// What the screen was last told of the volume and the battery.
    machine: aurora_gfx::provider::Machine,
    /// The next pass draws the whole screen: a frame was held.
    held_full: bool,
    /// Desktops of sessions running in the background (fast user switching), by uid.
    parked: Vec<(u32, udesk::Screen)>,
    /// App windows of programs (`CALL_SURFACE`).
    surfaces: surface::Surfaces,
    /// Whether desktopd was last told the display driver composes GPU layers.
    layers_told: bool,
    /// It was told that the machine goes off.
    left: bool,
}

impl Desk {
    pub(crate) fn new(screen: udesk::Screen, fb: video::Framebuffer, minute: i64) -> Desk {
        let (px, py) = ((fb.w / 2) as i32, (fb.h / 2) as i32);
        Desk { screen, mice: together::Buttons::new(), fb, redraw: Redraw::None, px, py, button: false, other: false, raw_input_at: 0, last_min: minute, last_s: 0, last_bars: 0, next_bars: 0, machine: Default::default(),
            held_full: false, parked: Vec::new(), surfaces: surface::Surfaces::default(), layers_told: false, left: false }
    }
    pub(crate) fn framebuffer(&self) -> &video::Framebuffer { &self.fb }
    pub(crate) fn last_input(&self) -> u64 { self.screen.last_input() }
    pub(crate) fn locked(&self) -> bool { self.screen.locked() }
    /// Starts a pass: nothing to draw, unless the last one left a frame owing (`draw` waited for the screen's refresh, or
    /// something changed after it, in `media`).
    pub(crate) fn begin(&mut self) {
        if self.held_full { self.redraw = Redraw::Full; }
        if ups2::poll() > 0 { self.raw_input_at = arch::idt::TICKS.load(Ordering::Relaxed) * 10; }
    }
    fn bump(&mut self, r: Redraw) {
        self.redraw = match (self.redraw, r) { (Redraw::Full, _) | (_, Redraw::Full) => Redraw::Full, (Redraw::Cursor, _) | (_, Redraw::Cursor) => Redraw::Cursor, _ => Redraw::None };
    }
    pub(crate) fn repaint(&mut self) { self.redraw = Redraw::Full; }
    fn trace(&mut self) { desk_trace(self.screen.take_trace()); }

    /// Shows what the services left for the screen, in order.
    pub(crate) fn deliver(&mut self, con: &mut Console, out: &mut Outbox) {
        // Never send the new session's output to the departing desktop.
        if con.switch.is_some() { self.sessions(con); }
        for w in core::mem::take(&mut out.0) {
            if con.switch.is_some() { self.sessions(con); }
            match w {
                Word::Print(lines) => { let r = self.screen.print(&lines, con); self.bump(r); }
                Word::Repaint => self.repaint(),
                Word::Lock(why) => { self.screen.lock(why, con); self.surfaces.clear_sensitive(); }
                Word::Output(all) => {
                    let c = con.s.cred();
                    // A background session's programs write to their own person's desktop, which shows it on return.
                    let mut lines: Vec<String> = Vec::new();
                    for (uid, l) in all {
                        if let Some((_, d)) = self.parked.iter_mut().find(|(u, _)| *u == uid) { d.parked_print(&[l], con); continue; }
                        if c.admin || c.uid == uid { lines.push(l); }
                    }
                    let r = self.screen.print(&lines, con);
                    self.bump(r);
                }
            }
        }
    }

    /// Displays that came, went or changed place: the desktop is laid out over them again.
    pub(crate) fn displays(&mut self, con: &mut Console, devd: Option<u32>, now_ms: u64) {
        if crate::monitor::news() {
            klog!("{}", crate::monitor::adopt(self.fb.w, self.fb.h));
            self.screen.screen_size(con);
            self.repaint();
        }
        if !sync_displays(devd, now_ms, (self.fb.w, self.fb.h), self.fb.stride) { return; }
        self.screen.set_outputs(&video::desk_list(), con);
        (self.px, self.py) = video::pointer_onto_outputs(self.px, self.py, self.fb.w, self.fb.h);
        self.repaint();
    }

    /// Keys of a PS/2 keyboard typed since the last pass.
    pub(crate) fn ps2_keys(&mut self, con: &mut Console) {
        while let Some(k) = keyboard::pop_key() {
            let r = self.screen.handle(Event::Key(k), con);
            self.bump(r);
        }
        if keyboard::take_untold() { self.tell_machine(con, false); }
    }

    /// USB HID reports: keyboards' become keys, mice's join the PS/2 stream.
    pub(crate) fn usb_reports(&mut self, con: &mut Console) -> UsbInput {
        let (mut usb_motion, mut usb_keys): (Vec<(u32, Motion)>, Vec<aurora_gfx::Key>) = (Vec::new(), Vec::new());
        let mut usb_report = false;
        for x in con.s.host.hw.usb.iter_mut() {
            for (role, from, rep) in x.poll() {
                if role == uusb::Role::Gone {
                    keyboard::gone(from);
                    self.mice.gone(|m| m >> 16 == from >> 16);
                    continue;
                }
                usb_report = true;
                // The legacy-USB test looks for the first report per role on EHCI and UHCI.
                if x.kind != "xhci" { first_report(x.kind, role); }
                match role {
                    uusb::Role::Keyboard => keyboard::usb_report(from, &rep, &mut usb_keys),
                    uusb::Role::Media => keyboard::media_report(rep[0], rep[1], &mut usb_keys),
                    uusb::Role::Mouse => usb_motion.push((from, Motion::parse(&rep))),
                    uusb::Role::Gone => {}
                }
            }
        }
        if usb_report { self.raw_input_at = arch::idt::TICKS.load(Ordering::Relaxed) * 10; }
        UsbInput { keys: usb_keys, motion: usb_motion }
    }

    /// Gives the desktop the USB keys, then the pointer's way: motion is joined, and button edges are delivered at the
    /// position they happened.
    pub(crate) fn input(&mut self, con: &mut Console, usb: UsbInput) {
        if !usb.keys.is_empty() && !USB_KEYS_SEEN.swap(true, Ordering::Relaxed) { serial::write_line("[ ok ] usb: first keystroke received from the USB keyboard"); }
        for k in usb.keys {
            let r = self.screen.handle(Event::Key(k), con);
            self.bump(r);
        }
        if keyboard::take_untold() { self.tell_machine(con, false); }
        // A key that is held types again.
        if let Some(k) = keyboard::repeated() { let r = self.screen.handle(Event::Held(k), con); self.bump(r); }
        // Coalesce motion and wheel steps; deliver button edges and the wheel at the position they happened.
        let (mut moved, mut wheel) = (false, 0i32);
        let mut packets = usb.motion.into_iter();
        while let Some((from, mut m)) = mouse::pop().map(|m| (0, m)).or_else(|| packets.next()) {
            m.buttons = self.mice.report(from, m.buttons);
            // A tablet gives a place on the primary screen, a mouse how far it went.
            let part = |v: i16, side: usize| (v.max(0) as i64 * side.saturating_sub(1) as i64 / i16::MAX as i64) as i32;
            let to = if m.absolute { (part(m.x, self.fb.w), part(m.y, self.fb.h)) } else { (self.px + m.x as i32, self.py + m.y as i32) };
            let to = video::pointer_onto_outputs(to.0, to.1, self.fb.w, self.fb.h);
            let (b, other) = (m.buttons & 1 != 0, m.buttons & 2 != 0);
            // The wheel turned where the pointer was before it moved on.
            if wheel != 0 && (to != (self.px, self.py) || b != self.button || other != self.other) { self.pointer(con, &mut moved, Some(Event::Wheel(core::mem::take(&mut wheel)))); }
            moved |= to != (self.px, self.py);
            (self.px, self.py) = to;
            if b != self.button {
                self.button = b;
                let (ctrl, shift) = keyboard::ctrl_shift();
                if b && (ctrl || shift) { self.pointer(con, &mut moved, Some(Event::With { ctrl, shift })); }
                self.pointer(con, &mut moved, Some(Event::Button(b)));
            }
            // The other button asks for a menu as it goes down.
            if other != self.other {
                self.other = other;
                if other { self.pointer(con, &mut moved, Some(Event::Menu)); }
            }
            wheel += m.wheel as i32;
        }
        self.pointer(con, &mut moved, (wheel != 0).then_some(Event::Wheel(wheel)));
    }

    /// Tells the desktop where the pointer is, if it moved, and then what happened there.
    fn pointer(&mut self, con: &mut Console, moved: &mut bool, then: Option<Event>) {
        let place = core::mem::take(moved).then_some(Event::Pointer { x: self.px, y: self.py });
        for e in place.into_iter().chain(then) {
            let r = self.screen.handle(e, con);
            self.bump(r);
        }
    }

    /// The bar: the clock, and the signal icon.
    pub(crate) fn bar(&mut self, con: &mut Console) {
        rtc::follow_chip(false);
        let unix = rtc::unix();
        if unix != self.last_s {
            self.last_s = unix;
            settings::follow_zone(unix);
            // Files are dated in UTC. The other volumes, each served by a program, get the time once a minute.
            con.s.fs.root.set_clock(unix);
            let now = rtc::local();
            if now.minute != self.last_min || rtc::clock_stale() {
                self.last_min = now.minute;
                self.screen.set_clock(now.bar(), con);
                con.s.fs.set_clock_all(unix, tz_offset_min() as i32);
                self.repaint();
            }
        }
        // The bar's signal icon follows netd's Wi-Fi state (every 3 s: 300 ticks of 10 ms; a cheap status question,
        // asked only when the radio can be in use).
        let t = arch::idt::TICKS.load(Ordering::Relaxed);
        if t >= self.next_bars {
            self.next_bars = t + 300;
            let (bars, stale) = con.s.host.hw.nic.as_mut().map_or((0, false), |n| (n.wifi_bars(), core::mem::take(&mut n.wifi_bar_stale)));
            let anew = udesk::started_anew();
            if bars != self.last_bars || stale || anew { self.last_bars = bars; self.screen.set_net(bars, con); self.repaint(); }
            self.tell_machine(con, anew);
        }
    }

    /// Tells the screen how loud it is and what the battery has, when that is not what it knows.
    fn tell_machine(&mut self, con: &mut Console, anew: bool) {
        let m = aurora_gfx::provider::Machine { volume: con.s.host.hw.hda.as_ref().and_then(|h| h.volume()), battery: acpisvc::battery(), keys: keyboard::chosen_layouts(), caps: keyboard::caps_lock(), saver: pwrprov::sparing() };
        if anew || self.machine != m { self.machine = m; self.screen.set_machine(m, con); self.repaint(); }
    }

    /// What Files shows changed: it is told, and reads it again when it has the time.
    pub(crate) fn files(&mut self, con: &mut Console) { if core::mem::take(&mut con.shown.changed) { self.screen.files_changed(con); } }

    /// Calls programs made since the last pass. App windows are served here, where the desktop is; the rest by `calls`.
    pub(crate) fn calls(&mut self, con: &mut Console) {
        // The IO scheduler: requests best rank first, until this pass's time budget is used; the rest wait.
        self.surfaces.sync_screen(&self.screen);
        proc::retry_async();
        let pass = arch::idt::TICKS.load(Ordering::Relaxed);
        let mut reqs = proc::take_calls().into_iter();
        while let Some(req) = reqs.next() {
            if arch::idt::TICKS.load(Ordering::Relaxed).saturating_sub(pass) >= iosched::BUDGET_TICKS {
                proc::untake(req);
                for r in reqs.by_ref() { proc::untake(r); }
                break;
            }
            if con.switch.is_some() { self.sessions(con); }
            // App windows: served here, where the desktop is.
            if req.data.first() == Some(&sysabi::CALL_SURFACE) && req.token == 0 {
                let uid = con.s.me.uid;
                if matches!(req.data.get(1), Some(&(sysabi::SURF_PLAY | sysabi::SURF_PRINT | sysabi::SURF_DOCUMENT))) && !(req.data[1] == sysabi::SURF_DOCUMENT && req.data.len() <= 6) {
                    let path = String::from_utf8_lossy(req.data.get(6..).unwrap_or(&[])).into_owned();
                    // (The file is read later, as the person: from another folder it would be another one.)
                    if req.data[1] != sysabi::SURF_PLAY && !path.starts_with('/') { surface::refuse(&req, sysabi::Errno::Inval, "the path starts at the root"); continue; }
                    if let Err(why) = play_allowed(con, &req, &path) { surface::refuse(&req, sysabi::Errno::Acces, &why); continue; }
                }
                let r = self.surfaces.serve(&mut self.screen, con, req, uid);
                self.bump(r);
                continue;
            }
            let shell = req.pid == con.shell && req.token == 0;
            let fx = serve(con, req);
            if shell { let r = self.screen.shell_effects(fx, con); self.bump(r); }
            // Reads that came while this one was served (a write commits to the disk) go before the rest.
            reads(con);
        }
    }

    /// The desktop's own clockwork, and app windows whose program ended.
    pub(crate) fn tick(&mut self, con: &mut Console) {
        // (Before initd ends what runs. Not when it is told in another person's name: their desktop has it from when it was locked.)
        if !self.left && services::SHUTDOWN.load(Ordering::Relaxed) != 0 { self.left = true; self.screen.leaving(con); }
        let ask = con.ui_ask();
        let r = self.screen.tick(arch::idt::TICKS.load(Ordering::Relaxed) * 10, ask, con);
        self.bump(r);
        // The desktop can authenticate a different user during Tick.
        if con.switch.is_some() { self.sessions(con); }
        let parked: Vec<u32> = self.parked.iter().filter_map(|(_, d)| d.desktop_pid()).collect();
        if self.surfaces.tend(&mut self.screen, &parked, con) { self.repaint(); }
    }

    /// Fast user switching, and background sessions the admin ended.
    pub(crate) fn sessions(&mut self, con: &mut Console) {
        // Background sessions that were ended (by the admin, or for want of room). First, as a new desktop needs theirs.
        let ended: Vec<u32> = core::mem::take(&mut *END_SESSIONS.lock());
        for uid in ended {
            for (_, d) in self.parked.iter_mut().filter(|(u, _)| *u == uid) { d.end(); }
            self.parked.retain(|(u, _)| *u != uid);
            con.background_over(uid);
        }
        // Fast user switching: a sign-in parked the previous person's desktop; show the new person's. (Or it is over, and
        // nobody is there.)
        if let Some(console::Switch { from, keep }) = con.switch.take() {
            self.surfaces.clear_sensitive();
            desk_trace(self.screen.take_trace());
            let to = con.s.me.uid;
            let (cursor, zoomed) = (self.screen.cursor(), self.screen.zoomed());
            // First, as the new one needs the room.
            if !keep { self.screen.end(); }
            // The next one does not know yet whether the display driver composes layers.
            self.layers_told = false;
            let now_ms = arch::idt::TICKS.load(Ordering::Relaxed) * 10;
            // Sound and pictures belong to the screen: the previous person's playback stops.
            if let Some(mut pb) = con.player.take() { pb.stop(); serial::write_line(&format!("player: closed {} (session switch)", pb.path)); }
            let (mut next, fresh) = match self.parked.iter().position(|(u, _)| *u == to) {
                Some(i) => (self.parked.remove(i).1, false),
                None => {
                    let clock = rtc::local().bar();
                    (udesk::Screen::new(self.fb.w, self.fb.h, fonts, con, Vec::new(), clock), true)
                }
            };
            next.carry(cursor, zoomed, con);
            let mut old = core::mem::replace(&mut self.screen, next);
            if keep { old.park(con); self.parked.push((from, old)); }
            // Before it applies what its person kept.
            self.tell_machine(con, true);
            if to == aush::NOBODY { self.screen.lock("signed out", con); } else { self.screen.resume(con, now_ms, fresh); }
            serial::write_line(&format!("session: {} at the screen, {} session(s) in the background ({} KiB heap in use)",
                if to == aush::NOBODY { "nobody" } else { &con.s.me.name }, self.parked.len(), heap::stats().0 / 1024));
            self.repaint();
        }
        self.trace();
    }

    /// Draws what changed, unless the display is blanked or the frame comes too soon after the last (then it is held).
    pub(crate) fn draw(&mut self, con: &mut Console) {
        // The magnifier: the whole screen anew when it shows another part, else what changed.
        if video::set_view(self.screen.zoom(), self.screen.view()) { self.repaint(); }
        // GPU layers: desktopd lifts a dragged window onto one only while the display driver composes them.
        let layers = video::layer::ok();
        if layers != self.layers_told {
            self.layers_told = layers;
            self.screen.set_layers(layers, con);
            if TEST_SERIAL { serial::write_line(&format!("layer: the display driver {} GPU layers", if layers { "composes" } else { "no longer composes" })); }
            self.repaint();
        }
        // Display power (the kernel-display provider): blank after powerd's idle timeout, wake on input. Video
        // playback counts as activity (the Player holds the display on, as a PreventDisplaySleep would).
        {
            let now = arch::idt::TICKS.load(Ordering::Relaxed) * 10;
            let act = if con.player.as_ref().is_some_and(|p| p.playing) { now } else { self.screen.last_input().max(self.raw_input_at) };
            if let Some((l, wake)) = pwrprov::display_tick(now, act, &self.fb) {
                svclog!("[ ok ] {}", l);
                if wake { let _ = self.screen.render(con); self.fb.present(self.screen.back()); }
            }
            if pwrprov::display_blanked() { if self.redraw != Redraw::None { self.held_full = true; } self.redraw = Redraw::None; }
        }
        match core::mem::replace(&mut self.redraw, Redraw::None) {
            Redraw::None => {}
            Redraw::Cursor => {
                let (x0, y0, x1, y1) = self.screen.update_cursor(con);
                video::set_view(self.screen.zoom(), self.screen.view());
                self.fb.present_rect(self.screen.back(), x0, y0, x1, y1);
            }
            // Frame pacing: at most one frame per refresh; one asked for sooner waits (`held_full`) and takes
            // the changes made meanwhile with it.
            Redraw::Full if !video::pace::due(video::pace::now_us()) => self.held_full = true,
            Redraw::Full => {
                self.held_full = false;
                let t0 = arch::idt::TICKS.load(Ordering::Relaxed);
                let us0 = video::pace::now_us();
                let rects = self.screen.render(con).1;
                // The magnifier goes where this frame has the keyboard.
                video::set_view(self.screen.zoom(), self.screen.view());
                self.fb.present_rects(self.screen.back(), &rects);
                // The GPU layer after the desktop it lies over, so the driver never shows one without the other.
                if let Some(l) = self.screen.sync_layer() { if TEST_SERIAL { serial::write_line(&l); } }
                let us1 = video::pace::now_us();
                video::pace::presented(us0, us1);
                let dp = if self.screen.locked() { None } else { self.screen.desktop_pid() };
                self.surfaces.presented(arch::idt::TICKS.load(Ordering::Relaxed) * 10, dp);
                let ms = (arch::idt::TICKS.load(Ordering::Relaxed) - t0) * 10;
                let px: usize = rects.iter().map(|r| (r.2 - r.0) * (r.3 - r.1)).sum();
                video::stats::add(&video::stats::FRAMES, 1);
                if px >= self.fb.w * self.fb.h { video::stats::add(&video::stats::WHOLE, 1); }
                if TEST_SERIAL { serial::write_line(&format!("frame: {} ({} ms, {} rect(s), {} kpx, {} us)", self.screen.status(), ms, rects.len(), px / 1000, us1.saturating_sub(us0))); }
            }
        }
    }

    /// Media, after this pass's frame so the pointer is already settled: control requests from the Player, then one playback
    /// step.
    pub(crate) fn media(&mut self, con: &mut Console) {
        {
            let now_ms = arch::idt::TICKS.load(Ordering::Relaxed) * 10;
            speechport::poll();
            soundport::poll(con.s.host.hw.hda.as_mut(), con.s.me.uid);
            printport::poll();
            let hw = &mut con.s.host.hw;
            let plugged = hw.printers.poll(&mut hw.usb);
            con.s.host.new_printers.extend(plugged);
            con.feed_printer();
            helperport::poll(now_ms);
            if stop::notice_waits() && !self.screen.locked() {
                if let Some((title, text, report)) = stop::notice() {
                    klog!("[info] stop: {} was told of the restart", con.s.me.name);
                    // (Only an administrator can read the report.)
                    let acts = if con.s.me.admin { alloc::vec![Act::Open(report)] } else { Vec::new() };
                    let r = self.screen.shell_effects(alloc::vec![Effect::Notify(title, text, true, acts)], con);
                    self.bump(r);
                }
            }
            if rootfs::news_waits() && !self.screen.locked() && con.s.me.admin {
                for (title, text) in rootfs::news(&mut con.s) {
                    klog!("[info] aurafs: the administrator was told of damage on the system disk");
                    let r = self.screen.shell_effects(alloc::vec![Effect::Notify(title, text, true, alloc::vec![Act::Open(String::from(aush::mended::LOG))])], con);
                    self.bump(r);
                }
            }
            for e in printport::take_ended() {
                // Told to its owner while they are the one signed in; `print status` keeps it for later.
                if e.uid != con.s.me.uid { continue; }
                // Behind the sign-in screen a warning would show the file's name: there it only waits in the centre.
                let warn = !e.ok && !self.screen.locked();
                let text = match e.how.split_once(", without: ") {
                    Some((_, what)) if e.ok => format!("{}. The printer left out: {}", e.name, what.trim_end_matches(')')),
                    _ if e.ok => e.name,
                    _ => format!("{}: {}", e.name, e.how),
                };
                let note = Effect::Notify(String::from(if e.ok { "Printed" } else if e.waits { "Printing waits" } else { "Not printed" }), text, warn, if e.ok { Vec::new() } else { alloc::vec![Act::Printers] });
                let r = self.screen.shell_effects(alloc::vec![note], con);
                self.bump(r);
            }
            // Disks and printers that were plugged in. What was there before anybody had signed in is no news.
            static SIGNED_IN: AtomicBool = AtomicBool::new(false);
            if !self.screen.locked() {
                let since = SIGNED_IN.swap(true, Ordering::Relaxed);
                let disks = core::mem::take(&mut con.s.host.new_disks);
                let printers = core::mem::take(&mut con.s.host.new_printers);
                let mut news: Vec<_> = disks.iter().filter_map(|d| con.s.disk_news(d)).collect();
                news.extend(printers.iter().filter_map(|p| con.s.printer_news(p.ipp, p.ids, p.tag, &p.name)));
                for (title, text, acts) in news.into_iter().filter(|_| since) {
                    let r = self.screen.shell_effects(alloc::vec![Effect::Notify(title, text, false, acts)], con);
                    self.bump(r);
                }
            }
            // They wait until somebody has signed in, so that they are seen.
            for (title, text, warn) in if self.screen.locked() { Vec::new() } else { updateport::take_notes() } {
                let note = Effect::Notify(title, text, warn, alloc::vec![Act::Software]);
                let r = self.screen.shell_effects(alloc::vec![note], con);
                self.bump(r);
            }
            for req in self.screen.take_media_requests() {
                match (req, con.player.as_mut()) {
                    (aurora_gfx::provider::MediaCtl::Toggle, Some(pb)) => { pb.toggle(); serial::write_line(&format!("player: {}", if pb.playing { "pause" } else { "play" })); }
                    (aurora_gfx::provider::MediaCtl::Stop, Some(pb)) => { pb.stop(); serial::write_line(&format!("player: closed {}", pb.path)); con.player = None; }
                    (aurora_gfx::provider::MediaCtl::Seek(ms), Some(pb)) => pb.seek(ms),
                    _ => {}
                }
            }
            if let Some((st, r)) = con.poll_still() {
                let what = match st.what { still::For::Look => "quick look", still::For::Wallpaper => "wallpaper", still::For::Preview => "small picture" };
                match &r {
                    Ok(_) if st.what == still::For::Preview => {}
                    Ok(_) => serial::write_line(&format!("[ ok ] {}: read by mediad (pid {})", what, st.pid())),
                    Err(e) => serial::write_line(&format!("[warn] {}: not shown: {}", what, e)),
                }
                let of = r.as_ref().map_or((0, 0), |g| g.2);
                let pic = r.map(|(addr, (w, h), _)| udesk::Picture { pid: st.pid(), addr, w, h });
                let r = match st.what { still::For::Look => self.screen.glanced(pic, of, con), still::For::Wallpaper => self.screen.backdrop(pic, con), still::For::Preview => self.screen.previewed(pic, con) };
                self.bump(r);
            }
            con.feed_player();
            // The player is taken out while the desktop works on the step: the desktop may call into the session.
            if let Some(mut pb) = con.player.take() {
                let st = pb.step(now_ms);
                for l in pb.log.drain(..) { serial::write_line(&format!("[ ok ] {}", l)); }
                if pb.take_opened() {
                    let info = media_info_of(&pb, con.s.host.hw.hda.as_ref());
                    if self.screen.media_info(info, con) != Redraw::None { self.repaint(); }
                }
                let (presented, dropped) = pb.stats();
                if let Some(n) = st.frame.and_then(|_| pb.picture_note()) { serial::write_line(&format!("av: frame {} at clock {} ms, {} dropped", n, st.pos_ms, dropped)); }
                let pic = st.frame.map(|(addr, w, h)| udesk::Picture { pid: pb.pid(), addr, w, h });
                let tick = aurora_gfx::MediaTick { frame: None, pos_ms: st.pos_ms, dur_ms: pb.duration_ms(), playing: pb.playing, ended: pb.ended, presented, dropped, levels: st.levels.as_ref().map(|l| &l[..]), error: pb.error.as_deref(), audio_failed: pb.audio_failed };
                let draw = self.screen.media_tick(tick, pic, con);
                if st.frame.is_some() { pb.release(); }
                match draw {
                    aurora_gfx::MediaDraw::None => {}
                    aurora_gfx::MediaDraw::Rect(x0, y0, x1, y1) => self.fb.present_rect(self.screen.back(), x0, y0, x1, y1),
                    aurora_gfx::MediaDraw::Full => self.repaint(),
                }
                // Unless the step itself started another clip.
                if con.player.is_none() { con.player = Some(pb); } else { pb.stop(); }
            }
        }
    }
}
