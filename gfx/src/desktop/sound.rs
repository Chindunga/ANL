//! The volume: with the keyboard's own keys (also on the sign-in screen), the speaker on the bar, and the shell's `volume`. The
//! kernel sets the sound card and says how it is (`Cmd::Machine`); each person's is kept with how their desktop looks.
use super::*;
use crate::volume::{self, Spot, Volume, STEP};

/// How long the note of a key stays.
const TOLD_MS: u64 = 1200;
/// The file is written once the volume was let alone for so long.
const KEEP_MS: u64 = 1000;
/// Between two sounds of notifications.
const RING_GAP_MS: u64 = 2000;

#[derive(Default)]
pub(super) struct Sound {
    pub(super) now: Volume,
    /// Its panel under the bar, and what the keyboard is on there.
    pub(super) open: bool,
    at: Spot,
    /// The slider is held.
    pub(super) held: bool,
    /// Until when the note shows.
    told: Option<u64>,
    /// Chosen, but not kept for the person yet: from when it can be.
    unkept: Option<u64>,
    /// The person wants no sound with notifications.
    no_bell: bool,
    /// One is to sound now, and when the last one did.
    ring: bool,
    rang: Option<u64>,
}

impl Desktop {
    /// What the kernel says of the machine: how loud it is, and what the battery has (None: there is none).
    pub fn set_machine(&mut self, m: crate::provider::Machine) {
        if m.volume != self.sound.now {
            self.trace.push(format!("bar: volume {}", m.volume.map_or(String::from("none"), volume::kept)));
            self.sound.now = m.volume;
            self.show_sound();
        }
        self.set_typing(m.keys, m.caps);
        if m.saver != self.motion.sparing {
            self.trace.push(String::from(if m.saver { "power: to save it, nothing moves by itself" } else { "power: things may move again" }));
            self.motion.sparing = m.saver;
        }
        if m.battery != self.battery {
            self.trace.push(match m.battery { Some((n, c)) => format!("bar: battery {}%{}", n, if c { ", charging" } else { "" }), None => String::from("bar: no battery") });
            self.battery = m.battery;
            // What stands left of it moves when it comes or goes.
            self.dirty_region(self.on_screen(Rect::new(0.0, 0.0, self.w as f32, BAR_H)));
        }
    }

    /// The bar's speaker, the panel and the note are drawn again.
    fn show_sound(&mut self) {
        let (x, y, w, h) = chrome::bar_speaker(self.w as f32, self.battery.is_some());
        self.dirty_region(self.on_screen(Rect::new(x, y, w, h)));
        if self.sound.open { self.present_rect(volume::panel_rect(self.w as f32)); }
        if self.sound.told.is_some() { self.present_rect(self.sound_note()); }
    }
    fn sound_note(&self) -> Rect { volume::note_rect(self.w as f32, self.h as f32, self.locked.is_some()) }

    /// Sets the volume, and keeps it for the person a little later.
    fn choose_volume(&mut self, v: (u8, bool), p: &mut dyn Provider) {
        if self.sound.now == Some(v) { return; }
        self.sound.unkept = Some(self.now + KEEP_MS);
        p.set_volume(v.0, v.1);
        self.sound.now = Some(v);
        self.trace.push(format!("volume: {}", volume::kept(v)));
        self.show_sound();
    }
    /// `by` steps louder, or quieter for less than 0. Louder is heard, also when it was off.
    fn volume_by(&mut self, by: i32, p: &mut dyn Provider) {
        let Some((n, muted)) = self.sound.now else { return };
        self.choose_volume(((n as i32 + by * STEP as i32).clamp(0, 100) as u8, muted && by < 0), p);
    }
    fn volume_mute(&mut self, p: &mut dyn Provider) { if let Some((n, muted)) = self.sound.now { self.choose_volume((n, !muted), p); } }

    /// One of the keyboard's volume keys: louder (1), quieter (-1), or off and on (0).
    pub(super) fn volume_key(&mut self, by: i8, p: &mut dyn Provider) -> Redraw {
        if by == 0 { self.volume_mute(p); } else { self.volume_by(by as i32, p); }
        if self.sound.now.is_none() && self.sound.told.is_none() { self.trace.push(String::from("volume: this sound output has none")); }
        // The panel shows it as well as a note would.
        if !self.sound.open {
            if core::mem::take(&mut self.desk_told).is_some() { self.present_rect(self.desk_panel()); }
            if self.typing.told.is_some() { self.typing.told = Some(0); self.typing_tick(); }
            self.sound.told = Some(self.now + TOLD_MS);
            self.present_rect(self.sound_note());
        }
        Redraw::Full
    }

    /// The keyboard's play key, wherever the keyboard is.
    pub(super) fn play_key(&mut self) -> Redraw {
        if self.idx(App::Player).is_none() { return Redraw::None; }
        self.media_requests.push(MediaCtl::Toggle);
        self.trace.push(String::from("player: toggle"));
        Redraw::Full
    }

    pub(super) fn set_sound(&mut self, open: bool) {
        if open == self.sound.open { return; }
        (self.sound.open, self.sound.at, self.sound.held) = (open, if self.sound.now.is_some() { Spot::Slider } else { Spot::Bell }, false);
        if open && self.centre.open { self.set_centre(false); }
        if core::mem::take(&mut self.sound.told).is_some() { self.present_rect(self.sound_note()); }
        self.trace.push(format!("volume panel: {}", if open { "open" } else { "closed" }));
        self.present_rect(volume::panel_extent(self.w as f32));
    }

    /// A press while the panel is open. `None`: beside it, and beside the speaker that opens it.
    pub(super) fn sound_press(&mut self, x: f32, y: f32, p: &mut dyn Provider) -> Option<Redraw> {
        let w = self.w as f32;
        if !volume::panel_rect(w).contains(x, y) { return None; }
        if volume::bell_rect(w).contains(x, y) { self.sound.at = Spot::Bell; self.set_bell(self.sound.no_bell, p); }
        else if self.sound.now.is_none() { return Some(Redraw::None); }
        else if volume::mute_rect(w).contains(x, y) { self.sound.at = Spot::Mute; self.volume_mute(p); }
        else if volume::slider_rect(w).contains(x, y) { (self.sound.at, self.sound.held) = (Spot::Slider, true); self.sound_moved(p); }
        self.present_rect(volume::panel_rect(w));
        Some(Redraw::Full)
    }
    /// The pointer moved with the slider.
    pub(super) fn sound_moved(&mut self, p: &mut dyn Provider) -> Redraw {
        let n = volume::at(self.w as f32, self.over_at().0);
        if self.sound.now == Some((n, false)) { return Redraw::Cursor; }
        self.choose_volume((n, false), p);
        Redraw::Full
    }
    /// The wheel over the speaker or its panel; up is louder.
    pub(super) fn sound_wheel(&mut self, n: i32, x: f32, y: f32, p: &mut dyn Provider) -> Option<Redraw> {
        let (bx, by, bw, bh) = chrome::bar_speaker(self.w as f32, self.battery.is_some());
        if !(Rect::new(bx, by, bw, bh).contains(x, y) || self.sound.open && volume::panel_rect(self.w as f32).contains(x, y)) { return None; }
        self.volume_by(-n, p);
        Some(if self.sound.now.is_some() { Redraw::Full } else { Redraw::None })
    }
    /// A key while the panel is open; `None`: not for it.
    pub(super) fn sound_panel_key(&mut self, k: Key, p: &mut dyn Provider) -> Option<Redraw> {
        if !self.sound.open { return None; }
        match self.over_key(k) {
            Key::Escape => self.set_sound(false),
            Key::Char(' ') | Key::Enter if self.sound.at == Spot::Bell => self.set_bell(self.sound.no_bell, p),
            _ if self.sound.now.is_none() => return None,
            Key::Right | Key::Up => self.volume_by(1, p),
            Key::Left | Key::Down => self.volume_by(-1, p),
            Key::PageUp => self.volume_by(4, p),
            Key::PageDown => self.volume_by(-4, p),
            Key::Home => { let muted = self.sound.now.is_some_and(|v| v.1); self.choose_volume((0, muted), p); }
            Key::End => self.choose_volume((100, false), p),
            Key::Tab => self.sound.at = match self.sound.at { Spot::Slider => Spot::Mute, Spot::Mute => Spot::Bell, Spot::Bell => Spot::Slider },
            Key::BackTab => self.sound.at = match self.sound.at { Spot::Slider => Spot::Bell, Spot::Mute => Spot::Slider, Spot::Bell => Spot::Mute },
            Key::Char(' ') | Key::Enter if self.sound.at == Spot::Mute => self.volume_mute(p),
            Key::Char('m') => self.volume_mute(p),
            _ => return None,
        }
        self.present_rect(volume::panel_rect(self.w as f32));
        Some(Redraw::Full)
    }

    /// The note goes when its time is over, and what was chosen is kept.
    pub(super) fn sound_tick(&mut self, p: &mut dyn Provider) -> bool {
        if self.sound.unkept.is_some_and(|t| self.now >= t) { self.keep_volume(p); }
        if self.sound.told.is_none_or(|t| self.now < t) { return false; }
        self.sound.told = None;
        self.present_rect(self.sound_note());
        true
    }
    /// When `sound_tick` has something to do.
    pub(super) fn sound_due(&self) -> Option<u64> {
        let keep = self.sound.unkept.filter(|_| self.locked.is_none());
        [keep, self.sound.told].into_iter().flatten().min()
    }
    /// Writes the choice to the person's file. One made on the sign-in screen waits for whoever signs in.
    pub(super) fn keep_volume(&mut self, p: &mut dyn Provider) {
        if self.locked.is_some() || self.sound.unkept.is_none() { return; }
        self.sound.unkept = None;
        if let Some(v) = self.sound.now { self.keep("volume", &volume::kept(v), p); }
    }
    /// Whether a volume was chosen that is nobody's yet.
    pub fn volume_chosen(&self) -> bool { self.sound.unkept.is_some() }
    /// Another desktop was shown before this one, and the volume chosen there on the sign-in screen is for this one's person.
    pub(super) fn carry_volume(&mut self, chosen: bool) { self.sound.unkept = chosen.then_some(self.now); }

    /// What somebody kept, or the shell set.
    pub(super) fn volume_kept(&mut self, value: &str, p: &mut dyn Provider) {
        let Some(v) = volume::parse(value) else { return };
        self.sound.unkept = None;
        // Also where nothing plays yet: the sound card may still be starting.
        p.set_volume(v.0, v.1);
        if self.sound.now.is_some_and(|n| n != v) {
            self.sound.now = Some(v);
            self.trace.push(format!("volume: {}", value));
            self.show_sound();
        }
    }
    /// Whether notifications make a sound, for the person who is signed in. Turned on, it is heard at once.
    pub(super) fn set_bell(&mut self, on: bool, p: &mut dyn Provider) {
        self.bell_kept(on);
        self.keep("bell", if on { "on" } else { "off" }, p);
        if on { self.sound.rang = None; self.ring_once(); }
    }
    pub(super) fn bell_kept(&mut self, on: bool) {
        if on == self.bell_on() { return; }
        self.sound.no_bell = !on;
        self.trace.push(format!("notifications: sound {}", if on { "on" } else { "off" }));
        self.show_sound();
    }
    pub(super) fn bell_on(&self) -> bool { !self.sound.no_bell }
    /// The sound of a notification: not with Do Not Disturb, and not again for several in a row.
    pub(super) fn ring_once(&mut self) {
        if self.sound.no_bell || self.centre.dnd || self.sound.rang.is_some_and(|t| self.now < t + RING_GAP_MS) { return; }
        (self.sound.ring, self.sound.rang) = (true, Some(self.now));
        self.trace.push(String::from("notifications: sounds"));
    }
    /// Whether it is to sound now, once.
    pub fn take_ring(&mut self) -> bool { core::mem::take(&mut self.sound.ring) }
    pub(super) fn volume_now(&self) -> String { self.sound.now.map_or(String::new(), volume::kept) }

    /// Where the volume is told in the middle of the screen, while it is.
    pub(super) fn sound_there(&self) -> Option<Rect> { self.sound.told.map(|_| self.sound_note()) }
    pub(super) fn draw_sound(&mut self) {
        let (w, bell) = (self.w as f32, self.bell_on());
        if self.sound.open { volume::panel(&mut self.comp.back, &mut self.fonts, self.sound.now, self.sound.at, bell, self.accent, w); }
        let r = self.sound_note();
        if self.sound.told.is_some() { volume::note(&mut self.comp.back, &mut self.fonts, self.sound.now, self.accent, r); }
    }
    /// The speaker and the battery on the bar.
    pub(super) fn bar_nodes(&self, bar: crate::a11y::Node) -> crate::a11y::Node {
        use crate::a11y::{Live, Node, Role};
        let w = self.w as f32;
        let (x, y, bw, h) = chrome::bar_speaker(w, self.battery.is_some());
        let bar = bar.child(Node::new(Role::Button, tr("Volume"), Rect::new(x, y, bw, h)).value(volume::text(self.sound.now)).live(Live::Quiet));
        let bar = self.typing_node().into_iter().fold(bar, |b, n| b.child(n));
        let Some((n, charging)) = self.battery else { return bar };
        let (x, y, bw, h) = chrome::bar_battery(w);
        let value = if charging { format!("{}%, {}", n, tr("charging")) } else { format!("{}%", n) };
        bar.child(Node::new(Role::Status, tr("Battery"), Rect::new(x, y, bw, h)).value(value).live(Live::Quiet))
    }
    /// The panel to a screen reader, while it is open.
    pub(super) fn sound_node(&self) -> Option<crate::a11y::Node> {
        use crate::a11y::{Node, Role, CHECKED, FOCUSED, UNCHECKED};
        if !self.sound.open { return None; }
        let w = self.w as f32;
        let d = Node::new(Role::Dialog, tr("Volume"), volume::panel_rect(w));
        let st = |at: Spot| if self.sound.at == at { FOCUSED } else { 0 };
        let bell = Node::new(Role::CheckBox, tr("Sound with notifications"), volume::bell_rect(w)).states(st(Spot::Bell) | if self.bell_on() { CHECKED } else { UNCHECKED });
        let Some((n, muted)) = self.sound.now else { return Some(d.value(volume::text(None)).child(bell)) };
        Some(d.child(Node::new(Role::CheckBox, tr("Mute"), volume::mute_rect(w)).states(st(Spot::Mute) | if muted { CHECKED } else { UNCHECKED }))
            .child(Node::new(Role::Slider, tr("Volume"), volume::slider_rect(w)).value(format!("{}%", n)).states(st(Spot::Slider))).child(bell))
    }
    /// The note, which is said as it changes.
    pub(super) fn sound_told(&self) -> Option<crate::a11y::Node> {
        use crate::a11y::{Live, Node, Role};
        self.sound.told?;
        Some(Node::new(Role::Status, tr("Volume"), self.sound_note()).value(volume::text(self.sound.now)).live(Live::Said))
    }
    pub(super) fn sound_covers(&self) -> bool { self.sound.open || self.sound.told.is_some() }
    /// The panel goes with the other panels; `all`: the note too.
    pub(super) fn sound_away(&mut self, all: bool) {
        self.set_sound(false);
        if all && self.sound.told.take().is_some() { self.present_rect(self.sound_note()); }
    }
}
