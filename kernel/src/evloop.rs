//! The kernel task after boot: sleep until an interrupt, then one pass over input, services, calls and the screen.
//! The order matters (input before calls, calls before the frame that shows their effect); each phase is named to
//! the watchdog.
use super::*;

pub(crate) fn run(mut desk: Desk, con: &mut Console, media: intel_media::Topology) -> ! {
    let mut watch = Watch::new(con);
    let mut out = Outbox::default();
    // The power daemon: the sleep and wake policy from here on.
    pwrport::start(&mut con.s);
    // Battery, lid and thermal readings: the firmware's AML runs in acpid, never in the kernel.
    acpisvc::start(con.s.host.hw.acpi.as_ref());
    // An emergency power-off in an earlier boot is reported (power status) until the next one.
    if let Ok(b) = con.s.fs.read_file(&Cred::KERNEL, pwrprov::EMERGENCY_LOG) {
        let last = String::from_utf8_lossy(&b).lines().last().map(String::from);
        if let Some(l) = &last { klog!("[warn] power: the last emergency power-off: {}", l); }
        pwrprov::previous_emergency(last);
    }
    watchdog::arm();
    loop {
        watchdog::phase(watchdog::IDLE);
        telemetry::halt();
        watchdog::pass();
        desk.begin();
        uchr::pump();
        recording_pump(con);
        desk.ps2_keys(con);
        let devd = proc::init_service("devd");
        let now_ms = arch::idt::TICKS.load(Ordering::Relaxed) * 10;
        desk.displays(con, devd, now_ms);
        if passes::devices(con, devd, now_ms) { desk.repaint(); }
        let usb = desk.usb_reports(con);
        // Hot plug: mount sticks that arrived, drop the ones pulled out.
        if sync_usb_sticks(&mut con.s, rtc::unix(), false) { desk.repaint(); }
        watchdog::phase(watchdog::NETWORK);
        passes::network(con);
        watchdog::phase(watchdog::INPUT);
        desk.input(con, usb);
        con.leave_pass();
        if con.switch.is_some() { desk.sessions(con); }
        desk.bar(con);
        watchdog::phase(watchdog::SERVICES);
        passes::shell(con, &mut out);
        desk.deliver(con, &mut out);
        passes::init(con);
        agents::pass(con);
        passes::hardware_events(con);
        passes::shutdown(con);
        // What was entered before the screen was locked still starts (a long `sum`, and then away from the desk), but for what
        // changes who is at the screen.
        if con.queue.front().is_some_and(|l| !desk.locked() || !changes_person(l)) && proc::waiting_input(con.shell) {
            let l = con.queue.pop_front().unwrap();
            con.files.next_command(con.shell);
            if con.stop_line == con.shell { con.stop_line = 0; }
            proc::deliver_line(con.shell, &l);
        }
        watchdog::phase(watchdog::CALLS);
        desk.calls(con);
        watchdog::phase(watchdog::STORAGE);
        // Frames between the adapter and netd move between the slow phases too, not once a pass: a pass that draws
        // can take 100 ms or more, and the ACKs that pace a TCP sender would wait for it.
        net_between(con);
        reads(con);
        memserve::pageins(&mut con.s);
        passes::storage(con, &mut watch, &mut out);
        desk.files(con);
        passes::rounds(con, desk.last_input(), &mut watch);
        passes::unasked(con, desk.last_input(), &mut watch);
        desk.deliver(con, &mut out);
        watchdog::phase(watchdog::DESKTOP);
        desk.tick(con);
        watchdog::phase(watchdog::POWER);
        passes::power(con, desk.framebuffer(), desk.last_input(), &mut out);
        desk.deliver(con, &mut out);
        watchdog::phase(watchdog::DRIVERS);
        udrv::serve(media, &mut |l| klog!("{}", l));
        udrv::police_irqs(&mut |l| klog!("{}", l));
        watchdog::phase(watchdog::MEMORY);
        memserve::pass(&mut con.s, &mut con.files, &con.locks);
        // Programs woken by the requests served above start now on an idle CPU, not at its next tick.
        proc::flush_kick();
        watchdog::phase(watchdog::EXITS);
        passes::exits(con, &mut out);
        desk.deliver(con, &mut out);
        watchdog::phase(watchdog::SESSIONS);
        desk.sessions(con);
        watchdog::phase(watchdog::REDRAW);
        net_between(con);
        reads(con);
        memserve::pageins(&mut con.s);
        desk.draw(con);
        crate::video::tell_driver();
        watchdog::phase(watchdog::MEDIA);
        net_between(con);
        reads(con);
        memserve::pageins(&mut con.s);
        desk.media(con);
    }
}

/// Whether a command line may put somebody else at the screen, or nobody.
fn changes_person(line: &str) -> bool {
    line.split([';', '&', '|']).filter_map(|c| aush::calls::resolve(c.split_whitespace().next()?)).any(|c| matches!(c, aush::calls::BECOME | aush::calls::LEAVE))
}
