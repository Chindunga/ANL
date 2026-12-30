//! Aurora's first-party activity view. Previews are downsampled compositor
//! window surfaces, never screenshots of the screen or exported frame data.
use crate::canvas::{mix, Canvas, Color};
use crate::desktop::Rect;
use crate::icons::{self, AppIcon, Sign};
use crate::provider::{ServiceRow, TaskSnapshot};
use crate::text::{Face, Fonts};
use crate::theme::*;
use alloc::{format, string::String, vec::Vec};

const PAD: f32 = 20.0;
const GAP: f32 = 10.0;
const ROW: f32 = 29.0;
const LINE: f32 = 17.0;
pub const PREVIEW_MS: u64 = 400;
pub const SAMPLE_MS: u64 = 1000;
const HISTORY: usize = 60;
const WINDOW_MS: u64 = HISTORY as u64 * SAMPLE_MS;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum View { #[default] Windows, Processes, Performance, Services }

impl View {
    pub const ALL: [Self; 4] = [Self::Windows, Self::Processes, Self::Performance, Self::Services];
    pub fn label(self) -> &'static str {
        match self { Self::Windows => tr("Windows"), Self::Processes => tr("Processes"), Self::Performance => tr("Performance"), Self::Services => tr("Services") }
    }
    /// Rows of text rather than cards.
    pub fn rows(self) -> bool { matches!(self, Self::Processes | Self::Services) }
    pub fn next(self) -> Self { Self::ALL[(self as usize + 1) % Self::ALL.len()] }
    pub fn previous(self) -> Self { Self::ALL[(self as usize + Self::ALL.len() - 1) % Self::ALL.len()] }
}

#[derive(Clone, Copy)]
struct Sample { at: u64, values: [Option<f32>; 6] }

fn used_percent(used: u64, total: u64) -> Option<f32> {
    (total != 0).then(|| used.min(total) as f32 * 100.0 / total as f32)
}

fn link_samples(previous: u64, current: u64) -> bool {
    current.saturating_sub(previous) <= SAMPLE_MS * 2
}

/// Tiles in the view of performance.
const TILES: usize = 6;

#[derive(Default)]
pub struct State {
    pub view: View,
    pub page: usize,
    pub window: usize,
    pub selected: Option<u32>,
    pub confirm: Option<u32>,
    pub message: String,
    pub services: Vec<ServiceRow>,
    /// The service selected (its name, and whether it is the person's own), and what was asked for it (`stop` or
    /// `restart`) and waits to be confirmed.
    pub service: Option<(String, bool)>,
    pub asked: Option<&'static str>,
    /// This person may control the system's services.
    pub admin: bool,
    /// What is known about the selected service, while it is shown in place of the list, and its first line shown.
    pub detail: Option<Vec<String>>,
    pub detail_top: usize,
    /// The line of them the screen reader is at.
    pub detail_line: usize,
    pub snapshot: TaskSnapshot,
    history: Vec<Sample>,
    pub next_preview: u64,
    pub next_sample: u64,
}

impl State {
    pub fn sample(&mut self, snapshot: TaskSnapshot, now: u64) {
        self.history.retain(|sample| now.saturating_sub(sample.at) < WINDOW_MS);
        if self.history.len() == HISTORY { self.history.remove(0); }
        let rates = snapshot.disk_rates;
        self.history.push(Sample { at: now, values: [snapshot.system_cpu,
            used_percent(snapshot.ram_used, snapshot.ram_total), snapshot.disk_busy, snapshot.gpu_busy,
            rates.map(|r| r.0 as f32), rates.map(|r| r.1 as f32)] });
        self.snapshot = snapshot;
        self.next_sample = now.saturating_add(SAMPLE_MS);
        if self.selected.is_some_and(|id| !self.snapshot.processes.iter().any(|p| p.pid == id)) {
            self.selected = None;
            self.confirm = None;
        }
    }

    /// The services as they are now; a selected one that is gone is let go.
    pub fn serve(&mut self, services: Vec<ServiceRow>) {
        self.services = services;
        if self.service.is_some() && self.chosen().is_none() { self.unselect(); }
    }

    /// The service selected, and whether this person may control it.
    pub fn chosen(&self) -> Option<(&ServiceRow, bool)> {
        let (name, own) = self.service.as_ref()?;
        self.services.iter().find(|s| s.name == *name && s.own == *own).map(|s| (s, s.own || self.admin))
    }

    pub fn unselect(&mut self) {
        (self.selected, self.confirm) = (None, None);
        (self.service, self.asked, self.detail) = (None, None, None);
        self.message.clear();
    }

    /// Rows in the list shown (`windows` cards in the view of windows).
    pub fn count(&self, windows: usize) -> usize {
        match self.view { View::Processes => self.snapshot.processes.len(), View::Services => self.services.len(), _ => windows }
    }

    /// Where the selected row is.
    pub fn position(&self) -> Option<usize> {
        match self.view {
            View::Services => self.services.iter().position(|s| self.service.as_ref().is_some_and(|(n, own)| s.name == *n && s.own == *own)),
            _ => self.snapshot.processes.iter().position(|r| Some(r.pid) == self.selected),
        }
    }

    pub fn select(&mut self, row: usize) {
        self.unselect();
        if self.view == View::Services { self.service = self.services.get(row).map(|s| (s.name.clone(), s.own)); }
        else { self.selected = self.snapshot.processes.get(row).map(|r| r.pid); }
    }

    /// What the tiles of the view of performance show now, in their order.
    pub fn readings(&self) -> [(&'static str, String); TILES] {
        let s = &self.snapshot;
        [("CPU", percent(s.system_cpu)), ("RAM", format!("{}, {}", percent(used_percent(s.ram_used, s.ram_total)), ram_label(s))), (tr("Disk activity"), percent(s.disk_busy)),
            (tr("Disk throughput"), s.disk_rates.map_or_else(|| String::from(tr("No physical storage data")), |(r, w)| format!("read {}, write {}", rate_label(r), rate_label(w)))),
            ("GPU", percent(s.gpu_busy)), (tr("Hardware"), s.hardware.as_ref().map_or_else(|| String::from(tr("No hardware telemetry")), |h| format!("{}, {}", h.cpu_model.trim(), hardware(h).join(", "))))]
    }

    /// The button under the processes: what it says, whether it waits for a second yes, and whether it can be used.
    pub fn ending(&self) -> (&'static str, bool, bool) {
        (if self.confirm.is_some() { tr("Confirm end") } else { tr("End process") }, self.confirm.is_some(), self.snapshot.processes.iter().any(|p| self.selected == Some(p.pid) && p.can_end))
    }

    /// The buttons under the services, the same way, from the right ([`Layout::action`]); `narrow` ones have no room.
    pub fn actions(&self, narrow: bool) -> [(&'static str, bool, bool); 3] {
        let chosen = self.chosen();
        let (may, up) = (chosen.is_some_and(|c| c.1), chosen.is_some_and(|c| c.0.up()));
        let sure = |verb: &str, word: &'static str, long: &'static str| if self.asked != Some(verb) { word } else if narrow { tr("Confirm") } else { long };
        [(sure("restart", tr("Restart"), tr("Confirm restart")), self.asked == Some("restart"), may),
            (if up || self.asked == Some("stop") { sure("stop", tr("Stop"), tr("Confirm stop")) } else { tr("Start") }, self.asked == Some("stop"), may),
            (if self.detail.is_some() { tr("Back") } else { tr("Details") }, false, chosen.is_some())]
    }

    pub fn tab(&mut self, view: View) {
        self.view = view;
        self.page = 0;
        self.window = 0;
        self.unselect();
    }
}

pub struct Preview<'a> {
    pub sign: Sign,
    /// The window's title.
    pub name: String,
    pub pixels: Option<&'a Canvas>,
    /// Why it does not show.
    pub away: Option<&'static str>,
    pub input_hidden: bool,
}

pub struct Layout {
    pub w: f32, pub h: f32, pub cols: usize, pub capacity: usize,
    pub start: f32, card_h: f32, pub graph: bool,
}

impl Layout {
    pub fn new(w: f32, h: f32, rows: bool) -> Self {
        let graph = h >= 450.0;
        let (start, card_h) = if graph { (224.0, 151.0) } else { (100.0, 105.0) };
        let cols = if w >= 720.0 { 3 } else if w >= 440.0 { 2 } else { 1 };
        let space = h - 43.0 - start;
        let capacity = if rows { (((space - 27.0) / ROW) as usize).max(1) }
            else { (((space + GAP) / (card_h + GAP)) as usize).max(1) * cols };
        Self { w, h, cols, capacity, start, card_h, graph }
    }
    pub fn tabs(&self, view: View) -> Rect {
        // Narrow windows squeeze the four.
        let step = ((self.w - PAD * 2.0) / View::ALL.len() as f32).min(111.0);
        Rect::new(PAD + view as usize as f32 * step, self.start - 45.0, step - 5.0, 33.0)
    }
    pub fn card(&self, i: usize) -> Rect {
        let cw = (self.w - PAD * 2.0 - (self.cols - 1) as f32 * GAP) / self.cols as f32;
        Rect::new(PAD + (i % self.cols) as f32 * (cw + GAP),
            self.start + (i / self.cols) as f32 * (self.card_h + GAP), cw, self.card_h)
    }
    pub fn row(&self, i: usize) -> Rect { Rect::new(PAD, self.start + 26.0 + i as f32 * ROW, self.w - PAD * 2.0, ROW) }
    /// A tile of the view of performance.
    pub fn tile(&self, i: usize) -> Rect {
        let cols = if self.w >= 755.0 || self.h < 405.0 { 3 } else { 2 };
        let rows = TILES / cols;
        let cw = (self.w - PAD * 2.0 - (cols - 1) as f32 * GAP) / cols as f32;
        let ch = (self.h - 35.0 - self.start - (rows - 1) as f32 * GAP) / rows as f32;
        Rect::new(PAD + (i % cols) as f32 * (cw + GAP), self.start + (i / cols) as f32 * (ch + GAP), cw, ch)
    }
    pub fn end(&self) -> Rect { Rect::new(self.w - PAD - 110.0, self.h - 37.0, 110.0, 26.0) }
    /// The buttons for a service, from the right: restart, stop or start, details. The pages' buttons keep their place.
    pub fn action(&self, i: usize) -> Rect {
        let w = ((self.w - PAD * 2.0 - 159.0 - 16.0) / 3.0).min(110.0);
        Rect::new(self.w - PAD - w - i as f32 * (w + 8.0), self.h - 37.0, w, 26.0)
    }
    /// How many lines of a service's details fit.
    pub fn detail_lines(&self) -> usize { (((self.h - 43.0 - self.start - 10.0) / LINE) as usize).max(1) }
    pub fn page_button(&self, next: bool) -> Rect {
        Rect::new(PAD + if next { 79.0 } else { 0.0 }, self.h - 37.0, 72.0, 26.0)
    }
    pub fn page(&self, requested: usize, count: usize) -> usize {
        requested.min(count.saturating_sub(1) / self.capacity)
    }
}

fn text(f: &mut Fonts, cv: &mut Canvas, x: f32, y: f32, s: &str, color: Color) {
    f.draw(cv, Face::Regular, T_SMALL, x, y, s, color, 1.0, 0.0);
}

/// The same with letters only so large that all of it is no wider than `w`.
fn whole(f: &mut Fonts, cv: &mut Canvas, x: f32, y: f32, w: f32, s: &str, color: Color) {
    f.largest(|f| f.measure(Face::Regular, T_SMALL, s, 0.0) <= w, |f| text(f, cv, x, y, s, color));
}

fn chip(cv: &mut Canvas, f: &mut Fonts, r: Rect, label: &str, bg: Color, fg: Color) {
    cv.fill_rrect(r.x, r.y, r.w, r.h, 9.0, bg, 1.0);
    f.draw_in(cv, Face::Semibold, T_SMALL, (r.x, r.w), r.y + r.h * 0.5 + 4.0, label, fg, 1.0);
}

fn activity(cv: &mut Canvas, f: &mut Fonts, layout: &Layout, s: &State, pal: &Pal) {
    let w = layout.w;
    if s.view == View::Performance {
        f.draw(cv, Face::Semibold, 25.0, PAD, 88.0, tr("Resource utilization"), pal.ink, 1.0, 0.0);
        if w >= 450.0 {
            text(f, cv, PAD, 112.0, tr("Live kernel measurements for CPU, RAM, storage, and connected hardware"), pal.ink2);
        }
        text(f, cv, PAD, 151.0, tr("LAST 60 SECONDS  ·  SYSTEM TOTALS"), pal.ink2);
        return;
    }
    let cw = (w - PAD * 2.0 - GAP * 2.0) / 3.0;
    let snap = &s.snapshot;
    let cpu = snap.system_cpu.map_or_else(|| String::from(tr("Waiting for sample")), |v| format!("{:.0}%", v));
    let heap = if snap.heap_total == 0 { String::from(tr("Unavailable")) }
        else { format!("{}/{} MiB", snap.heap_used / 1048576, snap.heap_total / 1048576) };
    let count = format!("{}", snap.processes.len());
    for (i, (label, value)) in [(tr("System CPU"), cpu), (tr("Kernel heap"), heap), (tr("Visible processes"), count)].into_iter().enumerate() {
        let x = PAD + i as f32 * (cw + GAP);
        cv.card(x, 53.0, cw, 46.0, 10.0, pal);
        cv.stroke_rrect(x, 53.0, cw, 46.0, 10.0, 1.0, pal.hairline, 1.0);
        text(f, cv, x + 10.0, 70.0, label, pal.ink2);
        f.draw(cv, Face::Semibold, T_BODY, x + 10.0, 89.0, &value, pal.ink, 1.0, 0.0);
    }
    text(f, cv, PAD + 3.0, 118.0, tr("System CPU history · all online cores"), pal.ink2);
    let (x0, x1, y0, y1) = (PAD + 3.0, w - PAD - (f.measure(Face::Regular, T_SMALL, "100%", 0.0) + 5.0).max(34.0), 127.0, 168.0);
    for (label, y) in [("100%", y0), ("50%", (y0+y1)*0.5), ("0%", y1)] {
        cv.line(x0, y, x1, y, 1.0, pal.hairline, 1.0);
        text(f, cv, x1 + 5.0, y + 4.0, label, pal.ink2);
    }
    plot(cv, &s.history, Rect::new(x0, y0, x1-x0, y1-y0), 0, 100.0, cpu_ink(pal), false);
}

fn cpu_ink(pal: &Pal) -> Color { if pal.dark { 0x59E3D2 } else { 0x117C80 } }
fn ram_ink(pal: &Pal) -> Color { if pal.dark { 0xBEA6FA } else { 0x7754BD } }
fn disk_ink(pal: &Pal) -> Color { if pal.dark { 0xF5C779 } else { 0xA85B14 } }

fn plot(cv: &mut Canvas, history: &[Sample], area: Rect, metric: usize, scale: f32, ink: Color, endpoints: bool) {
    let Some(now) = history.last().map(|s| s.at) else { return; };
    let mut last = None;
    for sample in history {
        let Some(v) = sample.values[metric].filter(|v| v.is_finite()) else { last = None; continue; };
        let age = now.saturating_sub(sample.at);
        if age > WINDOW_MS { last = None; continue; }
        let x = area.x + area.w * (1.0 - age as f32 / WINDOW_MS as f32);
        let y = area.y + area.h * (1.0 - v.clamp(0.0, scale) / scale);
        if let Some((_, px, py)) = last.filter(|&(at, _, _)| link_samples(at, sample.at)) {
            cv.line(px, py, x, y, if endpoints { 2.4 } else { 1.8 }, ink, 1.0);
        } else { cv.fill_circle(x, y, 1.7, ink, 1.0); }
        last = Some((sample.at, x, y));
    }
    if endpoints {
        if let Some((_, x, y)) = last { cv.fill_circle(x, y, 3.2, ink, 1.0); }
    }
}

fn rate_label(value: u64) -> String { format!("{}/s", size_label(value)) }
fn size_label(value: u64) -> String {
    if value >= 1024 * 1024 * 1024 { format!("{:.1} GiB", value as f32 / 1073741824.0) }
    else if value >= 1024 * 1024 { format!("{:.1} MiB", value as f32 / 1048576.0) }
    else if value >= 1024 { format!("{:.1} KiB", value as f32 / 1024.0) }
    else { format!("{} B", value) }
}

fn rate_scale(history: &[Sample]) -> f32 {
    let max = history.iter().flat_map(|p| [p.values[4], p.values[5]]).flatten().fold(0.0f32, f32::max);
    let mut ceiling = 16.0 * 1024.0;
    while ceiling < max { ceiling *= 2.0; }
    ceiling
}

fn percent(v: Option<f32>) -> String { v.map_or_else(|| String::from(tr("Unavailable")), |v| if v > 0.0 && v < 0.05 { String::from("<0.1%") } else { format!("{:.1}%", v) }) }

fn ram_label(snap: &TaskSnapshot) -> String {
    if snap.ram_total == 0 { String::from(tr("Memory telemetry unavailable")) } else { format!("{} / {} MiB", snap.ram_used / 1048576, snap.ram_total / 1048576) }
}

/// What there is, the sound and the wired network.
fn hardware(hw: &crate::provider::HardwareSnapshot) -> [String; 3] {
    [format!("{} PCI functions · {} USB devices", hw.pci_functions, hw.usb_devices),
        String::from(if hw.audio_ready { tr("Audio output ready") } else { tr("No active audio output") }),
        match hw.ethernet {
            Some((Some(mbps), _, _)) => tf("Ethernet: {} Mb/s", &[&mbps]),
            Some((None, _, _)) => String::from(tr("Ethernet: link down")),
            None => String::from(tr("No Ethernet telemetry")),
        }]
}

fn performance(cv: &mut Canvas, f: &mut Fonts, l: &Layout, s: &State, pal: &Pal) {
    let snap = &s.snapshot;
    let ram = used_percent(snap.ram_used, snap.ram_total);
    let pct = percent;
    let (cw, ch) = (l.tile(0).w, l.tile(0).h);
    let tall = ch >= 115.0;
    let (ram_label, cpu_label) = (ram_label(snap), tf("{} online cores · includes desktop", &[&(snap.workers + 1)]));
    let read_ink = if pal.dark { 0x83BFFF } else { 0x1E63C4 };
    let write_ink = if pal.dark { 0xF2A6C5 } else { 0xAB3466 };
    for (cell, (i, label, value, detail, ink, available)) in [
        (0, "CPU", pct(snap.system_cpu), cpu_label.as_str(), cpu_ink(pal), snap.system_cpu.is_some()),
        (1, "RAM", pct(ram), ram_label.as_str(), ram_ink(pal), ram.is_some()),
        (2, tr("Disk activity"), pct(snap.disk_busy), tr("Time servicing block I/O"), disk_ink(pal), snap.disk_busy.is_some()),
        (4, tr("Disk throughput"), String::new(), "", read_ink, snap.disk_rates.is_some()),
        (3, "GPU", pct(snap.gpu_busy), tr("No engine counters from driver"), pal.ink2, snap.gpu_busy.is_some()),
        (6, tr("Hardware"), String::new(), "", pal.ink2, snap.hardware.is_some()),
    ].into_iter().enumerate() {
        let (x, y) = (l.tile(cell).x, l.tile(cell).y);
        cv.card(x, y, cw, ch, 12.0, pal);
        cv.stroke_rrect(x, y, cw, ch, 12.0, 1.0, pal.hairline, 1.0);
        cv.fill_circle(x + 14.0, y + 16.0, 3.2, ink, 1.0);
        // (Why there is none is said below. The name of the tile has the room.)
        let value = if available || value.is_empty() { value.as_str() } else { "\u{2013}" };
        let wide = f.draw_right(cv, Face::Semibold, T_BODY, x + cw - 12.0, y + 20.0, value, if available { ink } else { pal.ink2 }, 1.0);
        let label = f.fit(Face::Semibold, T_BODY, label, cw - 42.0 - wide, "\u{2026}");
        f.draw(cv, Face::Semibold, T_BODY, x + 24.0, y + 20.0, &label, pal.ink, 1.0, 0.0);
        if i == 6 {
            if let Some(hw) = &snap.hardware {
                let [inventory, audio, link] = hardware(hw);
                let cpu: String = hw.cpu_model.trim().chars().take(((cw - 24.0) / 7.0) as usize).collect();
                for (n, line) in [cpu.as_str(), inventory.as_str(), audio.as_str(), link.as_str()].into_iter().enumerate() {
                    if 39.0 + n as f32 * 16.0 < ch - 4.0 {
                        text(f, cv, x+12.0, y+39.0+n as f32*16.0, line, pal.ink2);
                    }
                }
                if let Some((_, rx, tx)) = hw.ethernet.filter(|_| ch >= 122.0) {
                    text(f, cv, x+12.0, y+103.0, &format!("RX {} / TX {} packets", rx, tx), pal.ink2);
                }
            } else { text(f, cv, x+12.0, y+39.0, tr("No hardware telemetry"), pal.ink2); }
            continue;
        }
        let throughput = i == 4;
        if throughput {
            if let Some((read, write)) = snap.disk_rates {
                text(f, cv, x+12.0, y+38.0, &tf("Read {}", &[&rate_label(read)]), read_ink);
                f.draw_right(cv, Face::Regular, T_SMALL, x+cw-12.0, y+38.0, &tf("Write {}", &[&rate_label(write)]), write_ink, 1.0);
            }
        } else if tall && cw >= 205.0 {
            whole(f, cv, x+12.0, y+39.0, cw - 24.0, if i == 3 && available { tr("GPU-engine busy time") } else { detail }, pal.ink2);
        }
        if !available && !s.history.iter().any(|p| p.values[i].is_some()) {
            let reason = match i { 0 => tr("Waiting for sample"), 3 => tr("No engine telemetry"), 4 => tr("No physical storage data"), _ => tr("No data") };
            f.draw_centered(cv, Face::Regular, T_SMALL, x + cw * 0.5, y + ch * (if tall { 0.64 } else { 0.72 }),
                reason, pal.ink2, 1.0);
            continue;
        }
        let scale = if throughput { rate_scale(&s.history) } else { 100.0 };
        let inset = if throughput && cw >= 205.0 { 72.0 } else if tall { 45.0 } else { 13.0 };
        let top = if tall || throughput { 49.0 } else { 27.0 };
        let area = Rect::new(x+inset, y+top, cw-inset-14.0, ch-top-if tall { 26.0 } else { 9.0 });
        if area.h < 7.0 || area.w < 8.0 { continue; }
        for (label, fraction) in [("100%", 0.0), ("50%", 0.5), ("0%", 1.0)] {
            let gy = area.y + area.h * fraction;
            cv.line(area.x, gy, area.x + area.w, gy, 1.0, pal.hairline, 1.0);
            if tall || (throughput && cw >= 205.0) {
                let rate;
                let label = if throughput { rate = rate_label((scale * (1.0 - fraction)) as u64); &rate } else { label };
                f.draw_right(cv, Face::Regular, T_LABEL, area.x-5.0, gy+3.0, label, pal.ink2, 1.0);
            }
        }
        for j in 0..=6 {
            let gx = area.x + area.w * j as f32 / 6.0;
            cv.line(gx, area.y, gx, area.y + area.h, 1.0, pal.hairline, 1.0);
        }
        plot(cv, &s.history, area, i, scale, ink, true);
        if throughput { plot(cv, &s.history, area, 5, scale, write_ink, true); }
        if tall {
            let axis = y + ch - 8.0;
            text(f, cv, area.x, axis, tr("60s ago"), pal.ink2);
            f.draw_right(cv, Face::Regular, T_SMALL, area.x + area.w, axis, tr("Now"), pal.ink2, 1.0);
        }
    }
    whole(f, cv, PAD, l.h - 19.0, l.w - PAD * 2.0, if l.w >= 640.0 {
        tr("Throughput counts completed transfers. Unavailable counters are never plotted as zero.")
    } else { tr("Graphs cover the last 60 seconds.") }, pal.ink2);
}

pub fn render(cv: &mut Canvas, f: &mut Fonts, s: &State, windows: &[Preview<'_>], pal: &Pal, accent: Color) {
    let processes = s.view == View::Processes;
    let l = Layout::new(cv.w as f32, cv.h as f32, s.view.rows());
    let tint = mix(cv.chosen(accent, pal), pal.surface, if pal.dark { 0.72 } else { 0.78 });
    let plain = if pal.dark { mix(pal.surface, WHITE, 0.035) } else { pal.surface };
    cv.fill_rect(0, 0, cv.w as i32, cv.h as i32, pal.surface2, 1.0);
    cv.window_edge(pal.dark);
    icons::app(cv, AppIcon::TaskManager, 31.0, 23.0, 25.0);
    cv.title_sign(31.0, 23.0, 25.0, pal.surface2);
    f.draw(cv, Face::Semibold, T_TITLE, 51.0, 28.0, crate::theme::tr("Task Manager"), cv.title_ink(pal.ink, pal.ink3), 1.0, 0.0);
    crate::chrome::controls(cv, l.w - 8.0, 23.0, pal.dark);
    if l.graph { activity(cv, f, &l, s, pal); }
    for tab in View::ALL {
        let (r, on) = (l.tabs(tab), s.view == tab);
        let ink = cv.choice(r.x, r.y, r.w, r.h, 9.0, on, cv.chosen(accent, pal), 0.38, pal.ink2, pal);
        f.draw_in(cv, if on { Face::Semibold } else { Face::Regular }, T_SMALL, (r.x, r.w), r.y + r.h * 0.5 + 4.0, tab.label(), ink, 1.0);
    }
    if l.w >= 780.0 {
        let how = match s.view {
            View::Processes => tr("Scheduler data · refreshed once a second"),
            View::Windows => tr("Live previews · select to switch or restore"),
            View::Performance => tr("Live history · sampled about once a second"),
            View::Services if s.detail.is_some() => tr("Space or Esc goes back to the list"),
            View::Services => tr("Enter restarts · S starts or stops · Space shows details"),
        };
        let last = l.tabs(View::Services);
        let how = f.fit(Face::Regular, T_SMALL, how, l.w - PAD - last.x - last.w - 14.0, "\u{2026}");
        f.draw_right(cv, Face::Regular, T_SMALL, l.w - PAD, l.start - 24.0, &how, pal.ink2, 1.0);
    }
    if s.view == View::Performance { performance(cv, f, &l, s, pal); return; }
    let count = s.count(windows.len());
    let page = l.page(s.page, count);
    let start = page * l.capacity;
    if processes {
        let wide = l.w >= 650.0;
        let full = l.w >= 820.0;
        // Which columns show, by width, and where.
        let cols: [Option<f32>; 8] = if full { [0.0, 0.20, 0.28, 0.42, 0.54, 0.65, 0.74, 0.87].map(Some) }
            else if wide { [Some(0.0), Some(0.31), Some(0.44), Some(0.63), Some(0.80), Some(0.93), None, None] }
            else { [Some(0.0), Some(0.37), None, Some(0.54), Some(0.77), None, None, None] };
        // Numbers end below each other, before the next column that shows.
        let ends = |i: usize| (matches!(i, 1 | 4..)).then(|| cols[i + 1..].iter().flatten().next().map_or(l.w - PAD - 9.0, |at| PAD + 9.0 + (l.w - PAD * 2.0 - 18.0) * at - 18.0));
        // Their names, and where each begins and ends: only so large that none comes near the next.
        let names = |f: &mut Fonts| -> Vec<(&'static str, f32, f32)> {
            ["PROCESS", "PID", "OWNER", "STATE", "CPU MS", "PAGES", "FILES", "NETWORK"].into_iter().map(tr).enumerate().filter_map(|(i, name)| {
                let (from, wide) = (PAD + 9.0 + (l.w - PAD * 2.0 - 18.0) * cols[i]?, f.measure(Face::Regular, T_SMALL, name, 0.0));
                Some(ends(i).map_or((name, from, from + wide), |end| (name, end - wide, end)))
            }).collect()
        };
        f.largest(|f| names(f).windows(2).all(|p| p[0].2 + 6.0 <= p[1].1), |f| for (name, x, _) in names(f) { text(f, cv, x, l.start + 15.0, name, pal.ink2) });
        for (i, p) in s.snapshot.processes.iter().skip(start).take(l.capacity).enumerate() {
            let r = l.row(i);
            let selected = s.selected == Some(p.pid);
            cv.fill_rrect(r.x, r.y, r.w, r.h - 2.0, 7.0, if selected { tint } else { plain }, 1.0);
            let name: String = p.name.chars().take(if wide { 16 } else { 13 }).collect();
            let owner: String = p.owner.chars().take(13).collect();
            for (j, word) in [name, format!("{}", p.pid), owner, String::from(tr(p.state)), format!("{}", p.cpu_ms), format!("{}", p.pages), size_label(p.files), size_label(p.net)].into_iter().enumerate() {
                let Some(at) = cols[j] else { continue };
                match ends(j) {
                    Some(end) => { f.draw_right(cv, Face::Regular, T_SMALL, end, r.y + 17.0, &word, pal.ink, 1.0); }
                    None => text(f, cv, r.x + 9.0 + (r.w - 18.0) * at, r.y + 17.0, &word, pal.ink),
                }
            }
        }
        let (name, sure, on) = s.ending();
        chip(cv, f, l.end(), name, if on { mix(pal.surface, ROSE, if sure { 0.34 } else { 0.19 }) } else { pal.surface }, if on { pal.ink } else { pal.ink3 });
    } else if s.view == View::Services {
        if let Some(lines) = &s.detail {
            let top = s.detail_top.min(lines.len().saturating_sub(l.detail_lines()));
            for (i, line) in lines.iter().skip(top).take(l.detail_lines()).enumerate() {
                let shown = f.fit(Face::Mono, T_SMALL, line, l.w - PAD * 2.0 - 10.0, "…");
                f.draw(cv, Face::Mono, T_SMALL, PAD + 5.0, l.start + 14.0 + i as f32 * LINE, &shown, if top + i == 0 { pal.ink } else { pal.ink2 }, 1.0, 0.0);
            }
        } else {
            let cols = if l.w >= 650.0 { [0.0, 0.22, 0.38] } else { [0.0, 0.32, 0.52] };
            for (label, at) in ["SERVICE", "STATE", "DETAILS"].into_iter().zip(cols) {
                text(f, cv, PAD + 9.0 + (l.w - PAD * 2.0 - 18.0) * at, l.start + 15.0, tr(label), pal.ink2);
            }
            let chosen = s.position();
            for (i, u) in s.services.iter().enumerate().skip(start).take(l.capacity) {
                let r = l.row(i - start);
                let bg = if chosen == Some(i) { tint } else { plain };
                cv.fill_rrect(r.x, r.y, r.w, r.h - 2.0, 7.0, if u.troubled() { mix(bg, ROSE, 0.19) } else { bg }, 1.0);
                let room = ((r.w - 18.0) * (1.0 - cols[2]) / 7.0) as usize;
                let note = if u.own { tf("yours {}", &[&u.note]) } else { u.note.clone() };
                for (word, at) in [u.name.chars().take(16).collect::<String>(), said(&u.state).chars().take(12).collect(), note.chars().take(room).collect()].iter().zip(cols) {
                    // (A light before the state: it works, waits or failed.)
                    let mut x = r.x + 9.0 + (r.w - 18.0) * at;
                    if at == cols[1] {
                        let light = if u.troubled() { pal.bad } else if u.state == "running" { GREEN } else { pal.ink3 };
                        cv.fill_circle(x + 3.5, r.y + (r.h - 2.0) * 0.5, 3.5, light, 1.0);
                        x += 13.0;
                    }
                    text(f, cv, x, r.y + 17.0, word, pal.ink);
                }
            }
        }
        for (i, (label, asked, on)) in s.actions(l.action(0).w < 100.0).into_iter().enumerate() {
            chip(cv, f, l.action(i), label, if !on { pal.surface } else if asked { mix(pal.surface, ROSE, 0.34) } else { tint }, if on { pal.ink } else { pal.ink3 });
        }
    } else {
        for (i, win) in windows.iter().skip(start).take(l.capacity).enumerate() {
            let r = l.card(i);
            let selected = s.window == start + i;
            cv.card(r.x, r.y, r.w, r.h, 12.0, pal);
            cv.stroke_rrect(r.x, r.y, r.w, r.h, 12.0, if selected { 1.6 } else { 1.0 },
                if selected { mix(accent, pal.ink, 0.35) } else { pal.hairline }, 1.0);
            let pane = Rect::new(r.x + 9.0, r.y + 8.0, r.w - 18.0, r.h - 43.0);
            cv.fill_rrect(pane.x, pane.y, pane.w, pane.h, 7.0, mix(pal.surface, pal.ink3, if win.input_hidden { 0.0 } else { 0.16 }), 1.0);
            if let Some(src) = win.pixels { crate::chrome::miniature(cv, src, pane, pal.dark); }
            else if win.input_hidden {
                f.draw_in(cv, Face::Regular, T_SMALL, (pane.x, pane.w), pane.y+pane.h*0.5+4.0, tr("Terminal input hidden"), pal.ink2, 1.0);
            }
            let cy = r.y + r.h - 17.0;
            win.sign.draw(cv, f, r.x + 21.0, cy, 20.0);
            let away = if r.w >= 146.0 { win.away.unwrap_or(tr("Live")) } else { "" };
            f.draw_right(cv, Face::Regular, T_SMALL, r.x + r.w - 11.0, cy + 4.0, away, pal.ink2, 1.0);
            let room = r.w - 50.0 - if away.is_empty() { 0.0 } else { f.measure(Face::Regular, T_SMALL, away, 0.0) + 8.0 };
            let name = f.fit(Face::Semibold, T_BODY, &win.name, room, "\u{2026}");
            f.draw(cv, Face::Semibold, T_BODY, r.x + 36.0, cy + 4.5, &name, pal.ink, 1.0, 0.0);
        }
    }
    if s.view == View::Services && s.detail.is_some() {
        text(f, cv, PAD, l.h - 19.0, if s.message.is_empty() { "" } else { &s.message }, pal.ink2);
        return;
    }
    if count == 0 {
        let top = if s.view == View::Windows { l.start } else { l.start + 24.0 };
        let (why, sign): (_, fn(&mut Canvas, f32, f32, f32, Color)) = match s.view {
            View::Processes => (tr("No visible processes"), icons::pulse),
            View::Services => (tr("No report from the service manager"), icons::sliders),
            _ => (tr("No other open windows"), icons::windows),
        };
        crate::chrome::nothing(cv, f, Rect::new(0.0, top, l.w, l.h - 40.0 - top), ("", why), pal, sign);
    }
    let pages = count.div_ceil(l.capacity).max(1);
    if pages > 1 {
        for (next, label) in [(false, tr("Previous")), (true, tr("Next"))] {
            let enabled = if next { page + 1 < pages } else { page > 0 };
            chip(cv, f, l.page_button(next), label, pal.surface, if enabled { pal.ink } else { pal.ink3 });
        }
    }
    let summary = if !s.message.is_empty() && l.w >= 620.0 { s.message.clone() }
        else if s.confirm.is_some() { String::from(tr("Confirm to end the process")) }
        else if let Some(verb) = s.asked { String::from(if verb == "stop" { tr("Confirm to stop the service") } else { tr("Confirm to restart the service") }) }
        else if pages > 1 { tf("Page {} of {}", &[&(page + 1), &pages]) }
        else { tf(if processes { "{} visible" } else if s.view == View::Services { "{} services" } else { "{} open" }, &[&count]) };
    text(f, cv, if pages > 1 { PAD + 163.0 } else { PAD }, l.h - 19.0, &summary, pal.ink2);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::TaskRow;

    #[test]
    fn preview_updates_from_the_window_and_stays_letterboxed() {
        let mut dst = Canvas::new(20, 20, 0x111111);
        let mut src = Canvas::new(8, 4, 0xAA1414);
        let box_ = Rect::new(2.0, 2.0, 16.0, 16.0);
        dst.picture(&src, (box_.x, box_.y, box_.w, box_.h), 0.0);
        assert_eq!(dst.px[10 * 20 + 10], 0xAA1414);
        assert_eq!(dst.px[3 * 20 + 10], 0x111111);
        src.px.fill(0x14AA14);
        dst.picture(&src, (box_.x, box_.y, box_.w, box_.h), 0.0);
        assert_eq!(dst.px[10 * 20 + 10], 0x14AA14);
    }

    #[test]
    fn history_is_bounded_and_stale_confirmations_are_dropped() {
        let mut s = State::default();
        s.selected = Some(7);
        s.confirm = Some(7);
        let row = TaskRow { pid: 7, name: String::from("spin"), owner: String::from("alice"),
            state: "Ready", cpu_ms: 0, pages: 1, files: 0, net: 0, can_end: true };
        s.sample(TaskSnapshot { processes: alloc::vec![row], ..TaskSnapshot::default() }, 0);
        assert_eq!(s.confirm, Some(7));
        for i in 1..=80 { s.sample(TaskSnapshot::default(), i * 1000); }
        assert_eq!(s.history.len(), HISTORY);
        assert!(s.confirm.is_none() && s.selected.is_none());
    }

    #[test]
    fn services_are_read_from_the_report_and_selected_by_name() {
        let table = "netd         running (pid 26), 1 restart(s), last: exited with code 3\necho-d       idle\nweb          failed (restart loop)\nhealth degraded: web";
        let rows = ServiceRow::parse(table);
        let words: Vec<_> = rows.iter().map(|r| (r.name.as_str(), r.state.as_str(), r.note.as_str())).collect();
        assert_eq!(words, [("netd", "running", "(pid 26), 1 restart(s), last: exited with code 3"), ("echo-d", "idle", ""), ("web", "failed", "(restart loop)")]);
        assert!(rows[2].troubled() && !rows[1].troubled());
        let mut s = State::default();
        s.tab(View::Services);
        s.serve(rows.clone());
        s.select(2);
        s.asked = Some("restart");
        assert_eq!((s.count(9), s.position()), (3, Some(2)));
        assert!(s.chosen().is_some_and(|(r, may)| r.name == "web" && !r.up() && !may), "only the admin controls the system's services");
        // The one before it goes: the selection stays on the service, not on the row.
        s.serve(rows[1..].to_vec());
        assert!(s.position() == Some(1) && s.asked.is_some());
        // One of the person's own may have the same name, and it is theirs to control.
        let mine = ServiceRow { own: true, ..rows[2].clone() };
        s.serve([mine, rows[2].clone()].to_vec());
        assert_eq!(s.position(), Some(1));
        s.select(0);
        assert!(s.chosen().is_some_and(|(r, may)| r.own && may) && s.asked.is_none());
        s.select(1);
        s.asked = Some("stop");
        s.serve(rows[..1].to_vec());
        assert!(s.service.is_none() && s.asked.is_none(), "nothing to confirm for a service that is gone");
        // The four tabs fit any window.
        for w in [330.0, 480.0, 836.0] {
            let last = Layout::new(w, 500.0, true).tabs(View::Services);
            assert!(last.x + last.w <= w - PAD, "{}", w);
        }
        // So do the buttons beside those for the pages, down to the narrowest window.
        for w in [380.0, 480.0, 836.0] {
            let l = Layout::new(w, 500.0, true);
            let (first, pages) = (l.action(2), l.page_button(true));
            assert!(first.x >= pages.x + pages.w && first.w >= 48.0, "{}", w);
        }
    }

    #[test]
    fn resource_history_preserves_measured_zero_and_expires_stale_samples() {
        let mut s = State::default();
        s.sample(TaskSnapshot { system_cpu: Some(0.0), ram_used: 3, ram_total: 12,
            disk_busy: Some(7.5),
            ..TaskSnapshot::default() }, 0);
        assert_eq!(s.history[0].values, [Some(0.0), Some(25.0), Some(7.5), None, None, None]);
        s.tab(View::Performance);
        s.sample(TaskSnapshot::default(), WINDOW_MS);
        assert_eq!(s.history.len(), 1);
        assert_eq!(s.history[0].values, [None; 6]);
        assert_eq!(used_percent(8, 4), Some(100.0));
    }

    #[test]
    fn throughput_uses_shared_binary_units_and_preserves_zero() {
        let mut s = State::default();
        s.sample(TaskSnapshot { disk_rates: Some((0, 32_769)), ..TaskSnapshot::default() }, 0);
        assert_eq!(s.history[0].values[4..], [Some(0.0), Some(32_769.0)]);
        assert_eq!(rate_scale(&s.history), 65_536.0);
        assert_eq!(rate_label(1 << 20), "1.0 MiB/s");
        s.sample(TaskSnapshot::default(), WINDOW_MS);
        assert_eq!(rate_scale(&s.history), 16_384.0);
    }

    #[test]
    fn chart_uses_elapsed_time_and_does_not_connect_stale_samples() {
        let mut cv = Canvas::new(76, 24, WHITE);
        let area = Rect::new(6.0, 2.0, 60.0, 20.0);
        let history = [
            Sample { at: 0, values: [Some(50.0), None, None, None, None, None] },
            Sample { at: 2000, values: [Some(50.0), None, None, None, None, None] },
            Sample { at: 30_000, values: [Some(50.0), None, None, None, None, None] },
        ];
        plot(&mut cv, &history, area, 0, 100.0, BLACK, true);
        assert_ne!(cv.px[11 * 76 + 37], WHITE);
        assert_eq!(cv.px[11 * 76 + 54], WHITE);
        assert_eq!(cv.px[11 * 76 + 66], BLACK);
    }
}
