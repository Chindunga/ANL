//! Aurora's first-party activity view. Previews are downsampled compositor
//! window surfaces, never screenshots of the screen or exported frame data.
use crate::canvas::{mix, Canvas, Color};
use crate::desktop::Rect;
use crate::icons::{self, AppIcon, Sign};
use crate::provider::{ServiceRow, SurfaceUsage, TaskSnapshot};
use crate::text::{Face, Fonts};
use crate::theme::*;
use alloc::{format, string::String, vec::Vec};

const PAD: f32 = 20.0;
const GAP: f32 = 10.0;
const ROW: f32 = 29.0;
const LINE: f32 = 17.0;
pub const PREVIEW_MS: u64 = 400;
pub const SAMPLE_MS: u64 = crate::provider::TASK_SAMPLE_MS;
const WINDOW_MS: u64 = 60_000;
const HISTORY: usize = (WINDOW_MS / SAMPLE_MS) as usize;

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
struct Sample<const N: usize = 6> { at: u64, values: [Option<f32>; N] }

fn record<const N: usize>(history: &mut Vec<Sample<N>>, at: u64, values: [Option<f32>; N]) {
    if history.last().is_some_and(|p| p.at > at) { history.clear(); }
    history.retain(|p| at - p.at < WINDOW_MS);
    if history.last().is_some_and(|p| p.at == at) { history.pop(); }
    if history.len() == HISTORY { history.remove(0); }
    history.push(Sample { at, values });
}

fn used_percent(used: u64, total: u64) -> Option<f32> {
    (total != 0).then(|| used.min(total) as f32 * 100.0 / total as f32)
}

fn link_samples(previous: u64, current: u64) -> bool {
    current > previous && current - previous <= SAMPLE_MS * 2
}

/// Tiles in the view of performance.
const TILES: usize = 6;

struct ProcessSample {
    pid: u32,
    surfaces: SurfaceUsage,
    traffic: Option<(u64, u64)>,
    cpu_ms: u64,
    io: [u64; 2],
    rates: [Option<u64>; 2],
    cpu_percent: Option<f32>,
}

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
    graphics_history: Vec<Sample>,
    waits: Vec<Sample<2>>,
    pub gpu_detail: bool,
    pub process_graphics: bool,
    // Separate from the current rows, which can be refreshed between ticks.
    surface_samples: Vec<ProcessSample>,
    surface_at: Option<u64>,
    pub next_preview: u64,
    pub next_sample: u64,
    pub next_services: u64,
}

impl State {
    pub fn sample(&mut self, snapshot: TaskSnapshot, now: u64) {
        let dt = self.surface_at.and_then(|t| now.checked_sub(t)).filter(|&n| (SAMPLE_MS..=2000).contains(&n));
        let mut samples: Vec<_> = snapshot.processes.iter().map(|row| {
            let prev = self.surface_samples.binary_search_by_key(&row.pid, |v| v.pid).ok()
                .and_then(|i| self.surface_samples.get(i)).zip(dt);
            let traffic = prev.and_then(|(old, ms)| {
                let rate = |delta: u64| delta.saturating_mul(1000) / ms;
                Some((rate(row.surfaces.commits.checked_sub(old.surfaces.commits)?),
                      rate(row.surfaces.copied.checked_sub(old.surfaces.copied)?)))
            });
            // Machine capacity, consistent with the CPU graph. A worker
            // topology change or counter reset starts a fresh interval.
            let cpu_percent = prev.and_then(|(old, ms)| {
                if snapshot.workers != self.snapshot.workers { return None; }
                let elapsed = row.cpu_ms.checked_sub(old.cpu_ms)?;
                Some((100.0 * elapsed as f32 / (ms as f32 * (1.0 + snapshot.workers as f32))).min(100.0))
            });
            let io = [row.files, row.net];
            let rates = core::array::from_fn(|i| prev.and_then(|(old, ms)| {
                if row.cpu_ms < old.cpu_ms { return None; }
                let delta = io[i].checked_sub(old.io[i])?;
                u64::try_from(u128::from(delta) * 1000 / u128::from(ms)).ok()
            }));
            ProcessSample { io, rates, pid: row.pid, surfaces: row.surfaces, traffic, cpu_ms: row.cpu_ms, cpu_percent }
        }).collect();
        samples.sort_unstable_by_key(|v| v.pid);
        self.surface_samples = samples;
        self.surface_at = Some(now);
        record(&mut self.waits, now, [snapshot.graphics.submit_wait, snapshot.graphics.transfer_wait]
            .map(|v| v.map(|n| n as f32)));
        record(&mut self.graphics_history, now, graphics_values(&snapshot).map(|v| v.map(|n| n as f32)));
        let rates = snapshot.disk_rates;
        record(&mut self.history, now, [snapshot.system_cpu,
            used_percent(snapshot.ram_used, snapshot.ram_total), snapshot.disk_busy, snapshot.gpu_busy,
            rates.map(|r| r.0 as f32), rates.map(|r| r.1 as f32)]);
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
        if self.gpu_detail {
            let values = graphics_values(s);
            return core::array::from_fn(|i| {
                let mut reading = graphics_value(i, values[i]);
                if let Some(wait) = queue_wait(s, i) { reading.push_str(&format!(" · {wait}")); }
                if i == 3 {
                    if let Some(bytes) = s.graphics.backing {
                        reading.push_str(&format!(" · {} {}", tr("Guest backing"), size_label(bytes)));
                    }
                }
                (graphics_label(i), reading)
            });
        }
        [("CPU", percent(s.system_cpu)), ("RAM", format!("{}, {}", percent(used_percent(s.ram_used, s.ram_total)), ram_label(s))), (tr("Disk activity"), percent(s.disk_busy)),
            (tr("Disk throughput"), s.disk_rates.map_or_else(|| String::from(tr("No physical storage data")), |(r, w)| format!("read {}, write {}", rate_label(r), rate_label(w)))),
            ("GPU", format!("{} · {} · G", percent(s.gpu_busy), graphics_value(2, s.graphics.frames))), (tr("Hardware"), s.hardware.as_ref().map_or_else(|| String::from(tr("No hardware telemetry")), |h| format!("{}, {}", h.cpu_model.trim(), hardware(h).join(", "))))]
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

    pub fn process_cpu(&self, row: &crate::provider::TaskRow) -> Option<f32> {
        let i = self.surface_samples.binary_search_by_key(&row.pid, |v| v.pid).ok()?;
        let sample = &self.surface_samples[i];
        if sample.cpu_ms != row.cpu_ms { return None; }
        sample.cpu_percent
    }

    /// File and network bytes per second. A process's file traffic can
    /// include cached I/O and must not be counted as physical disk activity.
    pub fn process_rates(&self, row: &crate::provider::TaskRow) -> [Option<u64>; 2] {
        self.surface_samples.binary_search_by_key(&row.pid, |v| v.pid).ok()
            .map(|i| &self.surface_samples[i])
            .filter(|v| v.io == [row.files, row.net] && v.cpu_ms == row.cpu_ms)
            .map_or([None; 2], |v| v.rates)
    }

    pub fn surface_values(&self, row: &crate::provider::TaskRow) -> [String; 3] {
        let rates = self.surface_samples.binary_search_by_key(&row.pid, |v| v.pid).ok()
            .and_then(|i| self.surface_samples[i].traffic);
        let missing = || String::from("—");
        [size_label(row.surfaces.buffers),
         rates.map_or_else(missing, |r| format!("{}", r.0)),
         rates.map_or_else(missing, |r| rate_label(r.1))]
    }

    pub fn toggle_columns(&mut self) {
        self.process_graphics = !self.process_graphics;
        self.confirm = None;
        self.message.clear();
    }

    pub fn column_label(&self) -> &'static str {
        if self.process_graphics { tr("G · Standard") } else { tr("G · Graphics") }
    }

    pub fn tab(&mut self, view: View) {
        self.process_graphics = false;
        self.gpu_detail = false;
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
    pub fn column_button(&self) -> Rect {
        if self.w >= 630.0 { Rect::new(self.w - PAD - 144.0, self.start - 45.0, 144.0, 33.0) }
        else { Rect::new(PAD, self.start, (self.w - PAD*2.0)*0.31, 24.0) }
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

fn chip(cv: &mut Canvas, f: &mut Fonts, r: Rect, label: &str, bg: Color, fg: Color) {
    cv.fill_rrect(r.x, r.y, r.w, r.h, 9.0, bg, 1.0);
    f.draw_centered(cv, Face::Semibold, T_SMALL, r.x + r.w * 0.5, r.y + r.h * 0.5 + 4.0, label, fg, 1.0);
}

// Both queues use the same vertical scale. Waits include scheduler delays.
fn wait_charts(cv: &mut Canvas, f: &mut Fonts, s: &State, w: f32, pal: &Pal) {
    let peak = s.waits.iter().flat_map(|p| p.values).flatten().fold(0.0f32, f32::max);
    let mut scale = 1.0;
    while scale < peak { scale *= 2.0; }
    let width = (w - 2.0 * PAD - 12.0) / 3.0;
    let x = PAD + width + 6.0;
    let label = format!("{}  ·  60 s  ·  4 Hz  ·  0–{} ms/s", tr("Queue wait"), scale as u64);
    let label = f.fit(Face::Regular, T_SMALL, &label, w-PAD-x, "…");
    text(f, cv, x, 80.0, &label, pal.ink2);
    for (i, ink) in [ram_ink(pal), cpu_ink(pal)].into_iter().enumerate() {
        let x = x + i as f32 * (width + 6.0);
        let name = f.fit(Face::Regular, T_SMALL, graphics_label(i), width-10.0, "…");
        text(f, cv, x, 109.0, &name, ink);
        let area = Rect::new(x+4.0, 123.0, width-8.0, 37.0);
        cv.fill_rrect(x, 117.0, width, 49.0, 7.0, pal.card, 1.0);
        if s.waits.iter().any(|p| p.values[i].is_some()) {
            cv.line(area.x, 141.5, area.x+area.w, 141.5, 1.0, pal.hairline, 1.0);
            plot(cv, &s.waits, area, i, scale, ink, false);
        } else {
            f.draw_centered(cv, Face::Regular, T_SMALL, x+width/2.0, 145.0, tr("No samples"), pal.ink2, 1.0);
        }
    }
}

fn activity(cv: &mut Canvas, f: &mut Fonts, layout: &Layout, s: &State, pal: &Pal) {
    let w = layout.w;
    if s.view == View::Performance && s.gpu_detail {
        let g = s.snapshot.graphics;
        f.draw(cv, Face::Semibold, 25.0, PAD, 84.0, tr("GPU monitor"), pal.ink, 1.0, 0.0);
        let mode = if g.virgl_layers { "GPU layers" } else if g.driver { "Display driver" } else { "Framebuffer" };
        let fb = g.framebuffer.map(size_label).unwrap_or_else(|| String::from("—"));
        let backing = g.backing.map(size_label).unwrap_or_else(|| String::from("—"));
        let charts = w >= 740.0 && s.waits.iter().any(|p| p.values.iter().any(Option::is_some));
        if charts {
            let width = (w - 2.0 * PAD - 12.0) / 3.0 - 6.0;
            for (i, line) in [format!("{}  ·  {} {}", tr(mode), tr("Frame buffer"), fb),
                format!("{} {}", tr("Guest backing"), backing),
                format!("{}  {}", tr("Engine busy"), percent(s.snapshot.gpu_busy))].iter().enumerate() {
                let line = f.fit(Face::Regular, T_SMALL, line, width, "…");
                text(f, cv, PAD, 110.0 + i as f32 * 24.0, &line, pal.ink2);
            }
            wait_charts(cv, f, s, w, pal);
            return;
        }
        if w >= 600.0 {
            text(f, cv, PAD, 109.0, &format!("{}  ·  {} {}", tr(mode), tr("Frame buffer"), fb), pal.ink2);
            f.draw_right(cv, Face::Semibold, T_SMALL, w-PAD, 109.0,
                &format!("{} {}", tr("Guest backing"), backing), ram_ink(pal), 1.0);
        } else {
            text(f, cv, PAD, 109.0, &format!("{} {}", tr("Guest backing"), backing), pal.ink2);
        }
        text(f, cv, PAD, 143.0, &format!("{}  {}", tr("Engine busy"), percent(s.snapshot.gpu_busy)), pal.ink);
        if w >= 510.0 {
            f.draw_right(cv, Face::Regular, T_SMALL, w-PAD, 143.0, tr("60 seconds  ·  250 ms samples"), pal.ink2, 1.0);
        }
        return;
    }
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
        cv.fill_rrect(x, 53.0, cw, 46.0, 10.0, pal.card, 1.0);
        cv.stroke_rrect(x, 53.0, cw, 46.0, 10.0, 1.0, pal.hairline, 1.0);
        text(f, cv, x + 10.0, 70.0, label, pal.ink2);
        f.draw(cv, Face::Semibold, T_BODY, x + 10.0, 89.0, &value, pal.ink, 1.0, 0.0);
    }
    text(f, cv, PAD + 3.0, 118.0, tr("System CPU history · all online cores"), pal.ink2);
    let (x0, x1, y0, y1) = (PAD + 3.0, w - PAD - 34.0, 127.0, 168.0);
    for (label, y) in [("100%", y0), ("50%", (y0+y1)*0.5), ("0%", y1)] {
        cv.line(x0, y, x1, y, 1.0, pal.hairline, 1.0);
        text(f, cv, x1 + 5.0, y + 4.0, label, pal.ink2);
    }
    plot(cv, &s.history, Rect::new(x0, y0, x1-x0, y1-y0), 0, 100.0, cpu_ink(pal), false);
}

fn cpu_ink(pal: &Pal) -> Color { if pal.dark { 0x59E3D2 } else { 0x117C80 } }
fn ram_ink(pal: &Pal) -> Color { if pal.dark { 0xBEA6FA } else { 0x7754BD } }
fn disk_ink(pal: &Pal) -> Color { if pal.dark { 0xF5C779 } else { 0xA85B14 } }

// Harmonic-mean slopes flatten extrema and keep each Hermite segment
// between its endpoints, including when scheduler delays vary the spacing.
fn slope(left: f32, right: f32) -> f32 {
    if left * right <= 0.0 { 0.0 } else { 2.0 * left * right / (left + right) }
}

fn hermite(a: f32, b: f32, m0: f32, m1: f32, t: f32) -> f32 {
    let u = 1.0 - t;
    (a + (b-a)*t*t*(1.0+2.0*u) + t*u*(u*m0-t*m1)).clamp(a.min(b), a.max(b))
}

// Apply a short symmetric triangular filter to the displayed trace only.
// Never filter across a missing measurement or shift a segment's endpoints.
fn trace_value<const N: usize>(run: &[Sample<N>], i: usize, metric: usize) -> f32 {
    let radius = i.min(run.len()-1-i).min(6);
    let mut sum = 0.0;
    for j in i-radius..=i+radius {
        let weight = radius+1-i.abs_diff(j);
        sum += run[j].values[metric].unwrap() * weight as f32;
    }
    sum / ((radius+1)*(radius+1)) as f32
}

fn plot<const N: usize>(cv: &mut Canvas, history: &[Sample<N>], area: Rect, metric: usize, scale: f32, ink: Color, endpoints: bool) {
    let Some(now) = history.last().map(|s| s.at) else { return; };
    let valid = |s: &Sample<N>| now.saturating_sub(s.at) < WINDOW_MS && s.values[metric].is_some_and(f32::is_finite);
    let mut start = 0;
    while start < history.len() {
        if !valid(&history[start]) { start += 1; continue; }
        let mut end = start+1;
        while end < history.len() && valid(&history[end]) && link_samples(history[end-1].at, history[end].at) {
            end += 1;
        }
        let run = &history[start..end];
        let point = |i: usize| {
            let age = now.saturating_sub(run[i].at);
            let x = area.x + area.w * (1.0 - age as f32 / WINDOW_MS as f32);
            let y = area.y + area.h * (1.0 - trace_value(run, i, metric).clamp(0.0, scale) / scale);
            (x, y)
        };
        let mut a = point(0);
        if run.len() == 1 { cv.fill_circle(a.0, a.1, 1.7, ink, 1.0); }
        let mut incoming = None;
        let mut points = (1..run.len()).map(point).peekable();
        while let Some(b) = points.next() {
            let dx = (b.0-a.0).max(0.0001);
            let secant = (b.1-a.1)/dx;
            let left = incoming.unwrap_or(secant);
            let right = if let Some(c) = points.peek() {
                slope(secant, (c.1-b.1)/(c.0-b.0).max(0.0001))
            } else { secant };
            let steps = (libm::ceilf(dx*1.5) as usize).clamp(2, 16);
            let mut prev = a;
            for n in 1..=steps {
                let t = n as f32 / steps as f32;
                let next = (a.0 + dx*t, hermite(a.1, b.1, left*dx, right*dx, t));
                cv.line(prev.0, prev.1, next.0, next.1, if endpoints { 2.4 } else { 1.8 }, ink, 1.0);
                prev = next;
            }
            incoming = Some(right);
            a = b;
        }
        if endpoints && end == history.len() { cv.fill_circle(a.0, a.1, 3.2, ink, 1.0); }
        start = end;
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

fn graphics_values(s: &TaskSnapshot) -> [Option<u64>; TILES] {
    let g = s.graphics;
    [g.submits, g.transfers, g.frames, g.presented, g.device, g.layers]
}

fn graphics_label(i: usize) -> &'static str {
    tr(["3D submits", "Transfers", "Desktop", "Present", "To device", "Layers"][i])
}

fn graphics_value(i: usize, value: Option<u64>) -> String {
    match (i, value) {
        (_, None) => String::from("—"),
        (0 | 1, Some(n)) => format!("{n}/s"),
        (2, Some(n)) => format!("{n} fps"),
        (_, Some(n)) => rate_label(n),
    }
}

fn queue_wait(snapshot: &TaskSnapshot, i: usize) -> Option<String> {
    let ms = match i {
        0 => snapshot.graphics.submit_wait?,
        1 => snapshot.graphics.transfer_wait?,
        _ => return None,
    };
    Some(format!("{} {ms} ms/s", tr("Queue wait")))
}

fn graphics(cv: &mut Canvas, f: &mut Fonts, l: &Layout, s: &State, pal: &Pal) {
    let history = &s.graphics_history;
    let colors = [ram_ink(pal), cpu_ink(pal), disk_ink(pal),
        if pal.dark { 0x83BFFF } else { 0x1E63C4 }, cpu_ink(pal), ram_ink(pal)];
    for (i, value) in graphics_values(&s.snapshot).into_iter().enumerate() {
        let r = l.tile(i);
        let (x, y, w, h) = (r.x, r.y, r.w, r.h);
        let ink = colors[i];
        cv.fill_rrect(x, y, w, h, 11.0, pal.card, 1.0);
        cv.stroke_rrect(x, y, w, h, 11.0, 1.0, pal.hairline, 1.0);
        let title = graphics_label(i);
        let label = graphics_value(i, value);
        let width = (w - 20.0).max(1.0);
        let need = f.measure(Face::Semibold, T_SMALL, &label, 0.0);
        let stacked = h >= 42.0 && (w < 200.0 || f.measure(Face::Regular, T_SMALL, title, 0.0) + need + 8.0 > width);
        let room = if stacked { width } else { (width - need - 8.0).max(1.0) };
        let title = f.fit(Face::Regular, T_SMALL, title, room, "…");
        text(f, cv, x+10.0, y+17.0, &title, pal.ink2);
        let label = f.fit(Face::Semibold, T_SMALL, &label, width, "…");
        let baseline = if stacked { 34.0 } else { 17.0 };
        f.draw_right(cv, Face::Semibold, T_SMALL, x+w-10.0, y+baseline, &label, ink, 1.0);
        let top = baseline + 11.0;
        if h < top + 18.0 { continue; }
        let peak = history.iter().filter_map(|p| p.values[i]).reduce(f32::max);
        let Some(peak) = peak else {
            if w > 140.0 {
                f.draw_centered(cv, Face::Regular, T_SMALL, x+w/2.0, y+(h+top)/2.0, tr("No samples"), pal.ink2, 1.0);
            }
            continue;
        };
        let mut scale = if i >= 3 { 16384.0 } else if i == 2 { 60.0 } else { 1.0 };
        while scale < peak { scale *= 2.0; }
        let axis = h >= top + 51.0 && w >= 165.0;
        let area = Rect::new(x+10.0, y+top, w-20.0, h-top-if axis { 24.0 } else { 10.0 });
        for n in 0..=6 {
            let gx = area.x + area.w * n as f32 / 6.0;
            cv.line(gx, area.y, gx, area.y+area.h, 1.0, pal.hairline, 1.0);
        }
        for n in 0..=2 {
            let gy = area.y + area.h * n as f32 / 2.0;
            cv.line(area.x, gy, area.x+area.w, gy, 1.0, pal.hairline, 1.0);
        }
        plot(cv, history, area, i, scale, ink, true);
        if axis {
            let caption = queue_wait(&s.snapshot, i)
                .unwrap_or_else(|| format!("{} {}", tr("Peak"), graphics_value(i, Some(peak as u64))));
            let ceiling = format!("0–{}", graphics_value(i, Some(scale as u64)));
            let left = width - f.measure(Face::Regular, T_SMALL, &ceiling, 0.0) - 10.0;
            if f.measure(Face::Regular, T_SMALL, &caption, 0.0) <= left {
                f.draw_right(cv, Face::Regular, T_SMALL, x+w-10.0, y+h-7.0, &ceiling, pal.ink2, 1.0);
            }
            let caption = f.fit(Face::Regular, T_SMALL, &caption, width, "…");
            text(f, cv, x+10.0, y+h-7.0, &caption, pal.ink2);
        }
    }
    text(f, cv, PAD, l.h-13.0, if l.w >= 600.0 {
        tr("Esc  ·  Overview     Rates show work per second. A dash means no counter.")
    } else { tr("Esc  ·  Overview     —  No counter") }, pal.ink2);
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
        (3, "GPU  ›", if snap.gpu_busy.is_some() { pct(snap.gpu_busy) } else { graphics_value(2, snap.graphics.frames) }, tr("Driver counters unavailable"), read_ink, snap.gpu_busy.is_some()),
        (6, tr("Hardware"), String::new(), "", pal.ink2, snap.hardware.is_some()),
    ].into_iter().enumerate() {
        let (x, y) = (l.tile(cell).x, l.tile(cell).y);
        cv.fill_rrect(x, y, cw, ch, 12.0, pal.card, 1.0);
        cv.stroke_rrect(x, y, cw, ch, 12.0, 1.0, pal.hairline, 1.0);
        cv.fill_circle(x + 14.0, y + 16.0, 3.2, ink, 1.0);
        f.draw(cv, Face::Semibold, T_BODY, x + 24.0, y + 20.0, label, pal.ink, 1.0, 0.0);
        f.draw_right(cv, Face::Semibold, T_BODY, x + cw - 12.0, y + 20.0, &value, if available { ink } else { pal.ink2 }, 1.0);
        if i == 3 && !available {
            if ch >= 49.0 { text(f, cv, x+12.0, y+39.0, tr("Desktop frames"), pal.ink2); }
            if ch >= 90.0 {
                let area = Rect::new(x+12.0, y+48.0, cw-24.0, ch-74.0);
                let scale = s.graphics_history.iter().filter_map(|a| a.values[2]).fold(60.0f32, f32::max);
                plot(cv, &s.graphics_history, area, 2, scale, ink, true);
            }
            if ch > 68.0 { text(f, cv, x + 12.0, y + ch - 12.0, tr("G  ·  GPU monitor"), ink); }
            continue;
        }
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
            text(f, cv, x+12.0, y+39.0, if i == 3 && available { tr("GPU-engine busy time") } else { detail }, pal.ink2);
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
    text(f, cv, PAD, l.h - 19.0, if l.w >= 640.0 {
        tr("Throughput counts completed transfers. Unavailable counters are never plotted as zero.")
    } else { tr("Graphs cover the last 60 seconds.") }, pal.ink2);
}

pub fn render(cv: &mut Canvas, f: &mut Fonts, s: &State, windows: &[Preview<'_>], pal: &Pal, accent: Color) {
    let processes = s.view == View::Processes;
    let l = Layout::new(cv.w as f32, cv.h as f32, s.view.rows());
    let tint = mix(accent, pal.surface2, if pal.dark { 0.72 } else { 0.78 });
    cv.fill_rect(0, 0, cv.w as i32, cv.h as i32, pal.surface, 1.0);
    cv.fill_rect(0, 0, cv.w as i32, TITLE_H as i32, pal.surface2, 1.0);
    cv.stroke_rrect(0.0, 0.0, l.w, l.h, WIN_R, 1.0, pal.hairline, 1.0);
    icons::app(cv, AppIcon::TaskManager, 31.0, 23.0, 25.0);
    f.draw(cv, Face::Semibold, T_TITLE, 51.0, 28.0, crate::theme::tr("Task Manager"), pal.ink, 1.0, 0.0);
    crate::chrome::controls(cv, l.w - 8.0, 23.0, pal.dark);
    if l.graph { activity(cv, f, &l, s, pal); }
    for tab in View::ALL {
        chip(cv, f, l.tabs(tab), tab.label(), if s.view == tab { tint } else { pal.surface2 }, pal.ink);
    }
    if processes {
        let label = if l.w >= 440.0 { s.column_label() } else { "G ⇄" };
        chip(cv, f, l.column_button(), label, if s.process_graphics { tint } else { pal.surface2 }, pal.ink);
    } else if l.w >= 780.0 {
        f.draw_right(cv, Face::Regular, T_SMALL, l.w - PAD, l.start - 24.0,
            match s.view {
                View::Processes => tr("Scheduler data · refreshed once a second"),
                View::Windows => tr("Live previews · select to switch or restore"),
                View::Performance if s.gpu_detail => tr("Esc  ·  Back to performance"),
                View::Performance => tr("G  ·  Open GPU monitor"),
                View::Services if s.detail.is_some() => tr("Space or Esc goes back to the list"),
                View::Services => tr("Enter restarts · S starts or stops · Space shows details"),
            },
            pal.ink2, 1.0);
    }
    if s.view == View::Performance {
        if s.gpu_detail { graphics(cv, f, &l, s, pal); } else { performance(cv, f, &l, s, pal); }
        return;
    }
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
        let (cols, labels) = if s.process_graphics {
            let at = if l.w >= 530.0 { [Some(0.0), Some(0.32), Some(0.44), Some(0.64), Some(0.80), None, None, None] }
                else { [Some(0.0), None, Some(0.34), Some(0.57), Some(0.75), None, None, None] };
            (at, ["PROCESS", "PID", "BUFFERS", "UPDATES/S", "COPIED/S", "", "", ""])
        } else { (cols, ["PROCESS", "PID", "OWNER", "STATE", "CPU %", "PAGES", "FILES", "NETWORK"]) };
        let room = |i: usize, at: f32| {
            let next = cols[i+1..].iter().flatten().next().copied().unwrap_or(1.0);
            ((next-at) * (l.w - PAD*2.0 - 18.0) - 4.0).max(1.0)
        };
        for (i, label) in labels.into_iter().enumerate() {
            if i == 0 && l.w < 630.0 { continue; }
            let Some(at) = cols[i] else { continue };
            let label = f.fit(Face::Regular, T_SMALL, tr(label), room(i, at), "…");
            text(f, cv, PAD + 9.0 + (l.w - PAD * 2.0 - 18.0) * at, l.start + 15.0, &label, pal.ink2);
        }
        for (i, p) in s.snapshot.processes.iter().skip(start).take(l.capacity).enumerate() {
            let r = l.row(i);
            let selected = s.selected == Some(p.pid);
            cv.fill_rrect(r.x, r.y, r.w, r.h - 2.0, 7.0, if selected { tint } else { pal.surface2 }, 1.0);
            let name: String = p.name.chars().take(if wide { 16 } else { 13 }).collect();
            let owner: String = p.owner.chars().take(13).collect();
            let cpu = s.process_cpu(p);
            let words = if s.process_graphics {
                let [memory, updates, traffic] = s.surface_values(p);
                [name, format!("{}", p.pid), memory, updates, traffic, String::new(), String::new(), String::new()]
            } else { [name, format!("{}", p.pid), owner, String::from(tr(p.state)), cpu.map_or_else(|| String::from("—"), |value| percent(Some(value))), format!("{}", p.pages), size_label(p.files), size_label(p.net)] };
            for (j, word) in words.into_iter().enumerate() {
                let Some(at) = cols[j] else { continue };
                if j == 4 && !s.process_graphics {
                    if let Some(value) = cpu {
                        let x = r.x + 9.0 + (r.w - 18.0) * at;
                        let w = (room(j, at)-6.0).max(1.0);
                        cv.fill_rrect(x, r.y+20.0, w, 2.0, 1.0, pal.hairline, 1.0);
                        if value > 0.0 {
                            cv.fill_rrect(x, r.y+20.0, (w*value/100.0).max(1.0), 2.0, 1.0, cpu_ink(pal), 1.0);
                        }
                    }
                }
                let word = f.fit(Face::Regular, T_SMALL, &word, room(j, at), "…");
                text(f, cv, r.x + 9.0 + (r.w - 18.0) * at, r.y + 17.0, &word, pal.ink);
            }
        }
        let (name, sure, on) = s.ending();
        chip(cv, f, l.end(), name, if on { mix(pal.surface2, ROSE, if sure { 0.34 } else { 0.19 }) } else { pal.surface2 }, if on { pal.ink } else { pal.ink3 });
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
                let bg = if chosen == Some(i) { tint } else { pal.surface2 };
                cv.fill_rrect(r.x, r.y, r.w, r.h - 2.0, 7.0, if u.troubled() { mix(bg, ROSE, 0.19) } else { bg }, 1.0);
                let room = ((r.w - 18.0) * (1.0 - cols[2]) / 7.0) as usize;
                let note = if u.own { tf("yours {}", &[&u.note]) } else { u.note.clone() };
                for (word, at) in [u.name.chars().take(16).collect::<String>(), said(&u.state).chars().take(12).collect(), note.chars().take(room).collect()].iter().zip(cols) {
                    text(f, cv, r.x + 9.0 + (r.w - 18.0) * at, r.y + 17.0, word, pal.ink);
                }
            }
        }
        for (i, (label, asked, on)) in s.actions(l.action(0).w < 100.0).into_iter().enumerate() {
            chip(cv, f, l.action(i), label, if !on { pal.surface2 } else if asked { mix(pal.surface2, ROSE, 0.34) } else { tint }, if on { pal.ink } else { pal.ink3 });
        }
    } else {
        for (i, win) in windows.iter().skip(start).take(l.capacity).enumerate() {
            let r = l.card(i);
            let selected = s.window == start + i;
            cv.fill_rrect(r.x, r.y, r.w, r.h, 12.0, pal.card, 1.0);
            cv.stroke_rrect(r.x, r.y, r.w, r.h, 12.0, if selected { 1.6 } else { 1.0 },
                if selected { mix(accent, pal.ink, 0.35) } else { pal.hairline }, 1.0);
            let pane = Rect::new(r.x + 9.0, r.y + 8.0, r.w - 18.0, r.h - 43.0);
            cv.fill_rrect(pane.x, pane.y, pane.w, pane.h, 7.0, if win.input_hidden { pal.surface2 } else { NIGHT }, 1.0);
            if let Some(src) = win.pixels { cv.picture(src, (pane.x, pane.y, pane.w, pane.h)); }
            else if win.input_hidden {
                f.draw_centered(cv, Face::Regular, T_SMALL, pane.x+pane.w*0.5, pane.y+pane.h*0.5+4.0, tr("Terminal input hidden"), pal.ink2, 1.0);
            }
            let cy = r.y + r.h - 17.0;
            win.sign.draw(cv, r.x + 21.0, cy, 20.0);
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
        text(f, cv, PAD + 5.0, l.start + 39.0, if processes { tr("No visible processes") } else if s.view == View::Services { tr("No report from the service manager") } else { tr("No other open windows") }, pal.ink2);
    }
    let pages = count.div_ceil(l.capacity).max(1);
    if pages > 1 {
        for (next, label) in [(false, tr("Previous")), (true, tr("Next"))] {
            let enabled = if next { page + 1 < pages } else { page > 0 };
            chip(cv, f, l.page_button(next), label, pal.surface2, if enabled { pal.ink } else { pal.ink3 });
        }
    }
    let summary_x = if pages > 1 { PAD + 163.0 } else { PAD };
    let room = l.end().x - summary_x - 8.0;
    let selected = s.snapshot.processes.iter().skip(start).take(l.capacity)
        .find(|p| processes && s.selected == Some(p.pid) && room >= 210.0);
    let summary = if !s.message.is_empty() && l.w >= 620.0 { s.message.clone() }
        else if s.confirm.is_some() { String::from(tr("Confirm to end the process")) }
        else if let Some(verb) = s.asked { String::from(if verb == "stop" { tr("Confirm to stop the service") } else { tr("Confirm to restart the service") }) }
        else if let Some(p) = selected {
            let [files, net] = s.process_rates(p).map(|rate| rate.map_or_else(|| String::from("—"), rate_label));
            let prefix = if pages > 1 { format!("{}/{}   ", page+1, pages) } else { String::new() };
            format!("{prefix}{} {files}   {} {net}", tr("Files"), tr("Network"))
        }
        else if pages > 1 { tf("Page {} of {}", &[&(page + 1), &pages]) }
        else { tf(if processes { "{} visible" } else if s.view == View::Services { "{} services" } else { "{} open" }, &[&count]) };
    let summary = if processes { f.fit(Face::Regular, T_SMALL, &summary, room.max(1.0), "…") } else { summary };
    text(f, cv, summary_x, l.h - 19.0, &summary, pal.ink2);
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
        dst.picture(&src, (box_.x, box_.y, box_.w, box_.h));
        assert_eq!(dst.px[10 * 20 + 10], 0xAA1414);
        assert_eq!(dst.px[3 * 20 + 10], 0x111111);
        src.px.fill(0x14AA14);
        dst.picture(&src, (box_.x, box_.y, box_.w, box_.h));
        assert_eq!(dst.px[10 * 20 + 10], 0x14AA14);
    }

    #[test]
    fn history_is_bounded_and_stale_confirmations_are_dropped() {
        let mut s = State::default();
        s.selected = Some(7);
        s.confirm = Some(7);
        let row = TaskRow { surfaces: Default::default(), pid: 7, name: String::from("spin"), owner: String::from("alice"),
            state: "Ready", cpu_ms: 0, pages: 1, files: 0, net: 0, can_end: true };
        s.sample(TaskSnapshot { processes: alloc::vec![row], ..TaskSnapshot::default() }, 0);
        assert_eq!(s.confirm, Some(7));
        for i in 1..=300 { s.sample(TaskSnapshot::default(), i * SAMPLE_MS); }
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
    fn curves_stay_bounded_and_preserve_live_values() {
        assert_eq!(HISTORY, 240);
        assert_eq!(slope(3.0, -1.0), 0.0);
        for (a,b) in [(0.0_f32,100.0_f32), (90.0, 2.0), (1.0,1.0)] {
            for i in 0..=100 {
                let y = hermite(a,b,0.0,0.0,i as f32/100.0);
                assert!((a.min(b)..=a.max(b)).contains(&y));
            }
        }
        let run = [0.0, 0.0, 100.0, 0.0, 42.0].map(|v| Sample { at: 0, values: [Some(v)] });
        assert!(trace_value(&run, 2, 0) < 100.0);
        assert_eq!(trace_value(&run, 4, 0), 42.0);
        assert_eq!(run[2].values[0], Some(100.0));
    }

    #[test]
    fn chart_uses_elapsed_time_and_does_not_connect_stale_samples() {
        let mut cv = Canvas::new(76, 24, WHITE);
        let area = Rect::new(6.0, 2.0, 60.0, 20.0);
        let history = [
            Sample { at: 0, values: [Some(50.0), None, None, None, None, None] },
            Sample { at: 500, values: [Some(50.0), None, None, None, None, None] },
            Sample { at: 30_000, values: [Some(50.0), None, None, None, None, None] },
        ];
        plot(&mut cv, &history, area, 0, 100.0, BLACK, true);
        assert_ne!(cv.px[11 * 76 + 37], WHITE);
        assert_eq!(cv.px[11 * 76 + 54], WHITE);
        assert_eq!(cv.px[11 * 76 + 66], BLACK);
    }
}

#[cfg(test)]
mod graphics_tests {
    use super::*;
    #[test]
    fn surface_footprint_and_traffic_have_different_lifetimes() {
        let mut u = SurfaceUsage::default();
        u.replace(0, 4096);
        u.replace(0, 8192);
        u.replace(4096, 16384);
        assert_eq!(u.buffers, 24576);
        u.commit(512);
        u.replace(16384, 0);
        u.replace(8192, 0);
        assert_eq!(u, SurfaceUsage { buffers: 0, commits: 1, copied: 512 });
    }

    #[test]
    fn process_io_rates_follow_pid_and_reject_counter_discontinuities() {
        let mut s = State::default();
        let row = |pid, cpu_ms, files, net| crate::provider::TaskRow { pid, cpu_ms, files, net, name: "test".into(),
            owner: "alice".into(), state: "Ready", pages: 0, surfaces: SurfaceUsage::default(), can_end: false };
        let snap = |processes| TaskSnapshot { processes, ..TaskSnapshot::default() };
        s.sample(snap(alloc::vec![row(2,10,100,100),row(1,0,0,0)]), 0);
        assert_eq!(s.process_rates(&row(2,10,100,100)), [None,None]);
        s.sample(snap(alloc::vec![row(1,0,0,0),row(2,20,356,100)]), 250);
        assert_eq!(s.process_rates(&row(2,20,356,100)), [Some(1024),Some(0)]);
        s.sample(snap(alloc::vec![row(2,30,0,110)]), 750);
        assert_eq!(s.process_rates(&row(2,30,0,110)), [None,Some(20)]);
        s.sample(snap(alloc::vec![row(2,0,1,120)]), 1000);
        assert_eq!(s.process_rates(&row(2,0,1,120)), [None,None]);
        s.sample(snap(alloc::vec![row(2,2,2,130)]), 4000);
        assert_eq!(s.process_rates(&row(2,2,2,130)), [None,None]);
    }

    #[test]
    fn process_cpu_tracks_elapsed_time_and_online_capacity() {
        let mut s = State::default();
        let row = |pid, cpu_ms| crate::provider::TaskRow { pid, cpu_ms, name: "test".into(), owner: "alice".into(),
            state: "Ready", pages: 0, surfaces: SurfaceUsage::default(), files: 0, net: 0, can_end: false };
        let snap = |processes, workers| TaskSnapshot { processes, workers, ..TaskSnapshot::default() };
        s.sample(snap(alloc::vec![row(1, 0), row(2, 80)], 3), 0);
        assert_eq!(s.process_cpu(&row(2,80)), None);
        s.sample(snap(alloc::vec![row(2, 180), row(1, 0)], 3), 250);
        assert_eq!(s.process_cpu(&row(2,180)), Some(10.0));
        assert_eq!(s.process_cpu(&row(1,0)), Some(0.0));
        s.sample(snap(alloc::vec![row(2, 5)], 3), 500);
        assert_eq!(s.process_cpu(&row(2,5)), None);
        s.sample(snap(alloc::vec![row(2, 105)], 1), 750);
        assert_eq!(s.process_cpu(&row(2,105)), None);
        s.sample(snap(alloc::vec![row(2, 150)], 1), 3000);
        assert_eq!(s.process_cpu(&row(2,150)), None);
    }

    #[test]
    fn surface_rates_follow_pid_not_row_and_expire() {
        let mut s = State::default();
        let row = |pid, commits, copied| crate::provider::TaskRow {
            pid, name: "app".into(), owner: "alice".into(), state: "Ready", cpu_ms: 0,
            pages: 0, files: 0, net: 0, can_end: true,
            surfaces: SurfaceUsage { buffers: 4096, commits, copied },
        };
        let snap = |processes| TaskSnapshot { processes, ..Default::default() };
        s.sample(snap(alloc::vec![row(9, 2, 10), row(4, 8, 100)]), 0);
        assert_eq!(s.surface_values(&s.snapshot.processes[0])[1], "—");
        s.sample(snap(alloc::vec![row(4, 11, 1636), row(9, 2, 10)]), 1500);
        assert_eq!(s.surface_values(&s.snapshot.processes[0]), ["4.0 KiB", "2", "1.0 KiB/s"]);
        assert_eq!(s.surface_values(&s.snapshot.processes[1])[1], "0");
        s.sample(snap(alloc::vec![row(4, 12, 1892)]), 1750);
        assert_eq!(s.surface_values(&s.snapshot.processes[0]), ["4.0 KiB", "4", "1.0 KiB/s"]);
        s.sample(snap(alloc::vec![row(4, 0, 0)]), 2500);
        assert_eq!(s.surface_values(&s.snapshot.processes[0])[2], "—");
        s.sample(snap(alloc::vec![row(4, 10, 500)]), 5500);
        assert_eq!(s.surface_values(&s.snapshot.processes[0])[1], "—");
        s.selected = Some(4);
        s.confirm = Some(4);
        s.toggle_columns();
        assert!(s.process_graphics && s.confirm.is_none() && s.selected == Some(4));
    }

    #[test]
    fn wait_history_retains_gaps_and_replaces_duplicate_ticks() {
        let mut s = State::default();
        for t in 0..=245 {
            let mut snap = TaskSnapshot::default();
            snap.graphics.transfer_wait = Some(t);
            snap.graphics.submit_wait = (t != 244).then_some(0);
            s.sample(snap, t * SAMPLE_MS);
        }
        assert_eq!(s.waits.len(), HISTORY);
        assert_eq!(s.waits[HISTORY-2].values, [None, Some(244.0)]);
        assert_eq!(s.waits[HISTORY-1].values, [Some(0.0), Some(245.0)]);
        s.sample(TaskSnapshot::default(), 245 * SAMPLE_MS);
        assert_eq!(s.waits.len(), HISTORY);
        assert_eq!(s.waits[HISTORY-1].values, [None; 2]);
        s.sample(TaskSnapshot::default(), 125000);
        assert_eq!(s.waits.len(), 1);
        s.sample(TaskSnapshot::default(), 0);
        assert_eq!(s.waits.len(), 1);
        assert_eq!(s.waits[0].at, 0);
    }

    #[test]
    fn queue_timing_is_not_busy_time() {
        let mut snapshot = TaskSnapshot::default();
        assert_eq!(queue_wait(&snapshot, 0), None);
        snapshot.graphics.submit_wait = Some(0);
        snapshot.graphics.transfer_wait = Some(17);
        assert!(queue_wait(&snapshot, 0).unwrap().ends_with(" 0 ms/s"));
        assert!(queue_wait(&snapshot, 1).unwrap().ends_with(" 17 ms/s"));
        assert_eq!(queue_wait(&snapshot, 2), None);
        assert_eq!(snapshot.gpu_busy, None);
    }

    #[test]
    fn graphics_history_tracks_zero_gaps_and_navigation() {
        let mut state = State::default();
        let mut snapshot = TaskSnapshot::default();
        snapshot.graphics.submits = Some(0);
        snapshot.graphics.frames = Some(47);
        snapshot.graphics.presented = Some(1048576);
        state.sample(snapshot, 1000);
        state.tab(View::Performance);
        state.gpu_detail = true;
        let readings = state.readings();
        assert_eq!(readings[0].1, "0/s");
        assert_eq!(readings[1].1, "—");
        assert_eq!(readings[2].1, "47 fps");
        assert_eq!(readings[3].1, "1.0 MiB/s");
        assert_eq!(state.snapshot.gpu_busy, None);
        state.sample(TaskSnapshot::default(), 61000);
        assert_eq!(state.graphics_history.len(), 1);
        assert_eq!(state.graphics_history[0].values, [None; 6]);
        state.tab(View::Processes);
        assert!(!state.gpu_detail);
    }
}
