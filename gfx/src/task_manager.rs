//! Aurora's first-party activity view. Previews are downsampled compositor
//! window surfaces, never screenshots of the screen or exported frame data.
use crate::canvas::{mix, Canvas, Color};
use crate::desktop::{App, Rect};
use crate::icons::{self, AppIcon};
use crate::provider::TaskSnapshot;
use crate::text::{Face, Fonts};
use crate::theme::*;
use alloc::{format, string::String, vec::Vec};

const PAD: f32 = 20.0;
const GAP: f32 = 10.0;
const ROW: f32 = 29.0;
pub const PREVIEW_MS: u64 = 400;
pub const SAMPLE_MS: u64 = 1000;
const HISTORY: usize = 60;

#[derive(Default)]
pub struct State {
    pub processes: bool,
    pub page: usize,
    pub window: usize,
    pub selected: Option<u32>,
    pub confirm: Option<u32>,
    pub message: String,
    pub snapshot: TaskSnapshot,
    pub history: Vec<Option<u8>>,
    pub next_preview: u64,
    pub next_sample: u64,
}

impl State {
    pub fn sample(&mut self, snapshot: TaskSnapshot, now: u64) {
        if self.history.len() == HISTORY { self.history.remove(0); }
        self.history.push(snapshot.worker_cpu);
        self.snapshot = snapshot;
        self.next_sample = now.saturating_add(SAMPLE_MS);
        if self.selected.is_some_and(|id| !self.snapshot.processes.iter().any(|p| p.pid == id)) {
            self.selected = None;
            self.confirm = None;
        }
    }

    pub fn tab(&mut self, processes: bool) {
        self.processes = processes;
        self.page = 0;
        self.window = 0;
        self.selected = None;
        self.confirm = None;
        self.message.clear();
    }
}

pub struct Preview<'a> {
    pub app: App,
    pub pixels: Option<&'a Canvas>,
    pub minimized: bool,
    pub input_hidden: bool,
}

pub struct Layout {
    pub w: f32, pub h: f32, pub cols: usize, pub capacity: usize,
    pub start: f32, card_h: f32, pub graph: bool,
}

impl Layout {
    pub fn new(w: f32, h: f32, processes: bool) -> Self {
        let graph = h >= 450.0;
        let (start, card_h) = if graph { (224.0, 151.0) } else { (100.0, 105.0) };
        let cols = if w >= 720.0 { 3 } else if w >= 440.0 { 2 } else { 1 };
        let space = h - 43.0 - start;
        let capacity = if processes { (((space - 27.0) / ROW) as usize).max(1) }
            else { (((space + GAP) / (card_h + GAP)) as usize).max(1) * cols };
        Self { w, h, cols, capacity, start, card_h, graph }
    }
    pub fn tabs(&self, processes: bool) -> Rect {
        Rect::new(PAD + if processes { 111.0 } else { 0.0 }, self.start - 45.0, 106.0, 33.0)
    }
    pub fn card(&self, i: usize) -> Rect {
        let cw = (self.w - PAD * 2.0 - (self.cols - 1) as f32 * GAP) / self.cols as f32;
        Rect::new(PAD + (i % self.cols) as f32 * (cw + GAP),
            self.start + (i / self.cols) as f32 * (self.card_h + GAP), cw, self.card_h)
    }
    pub fn row(&self, i: usize) -> Rect { Rect::new(PAD, self.start + 26.0 + i as f32 * ROW, self.w - PAD * 2.0, ROW) }
    pub fn end(&self) -> Rect { Rect::new(self.w - PAD - 110.0, self.h - 37.0, 110.0, 26.0) }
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

fn activity(cv: &mut Canvas, f: &mut Fonts, layout: &Layout, s: &State, pal: &Pal, accent: Color) {
    let w = layout.w;
    let cw = (w - PAD * 2.0 - GAP * 2.0) / 3.0;
    let snap = &s.snapshot;
    let cpu = snap.worker_cpu.map_or_else(|| String::from("Unavailable"), |v| format!("{}%", v));
    let heap = if snap.heap_total == 0 { String::from("Unavailable") }
        else { format!("{}/{} MiB", snap.heap_used / 1048576, snap.heap_total / 1048576) };
    let count = format!("{}", snap.processes.len());
    for (i, (label, value)) in [("Worker CPU", cpu), ("Kernel heap", heap), ("Visible processes", count)].into_iter().enumerate() {
        let x = PAD + i as f32 * (cw + GAP);
        cv.fill_rrect(x, 53.0, cw, 46.0, 10.0, pal.card, 1.0);
        cv.stroke_rrect(x, 53.0, cw, 46.0, 10.0, 1.0, pal.hairline, 1.0);
        text(f, cv, x + 10.0, 70.0, label, pal.ink2);
        f.draw(cv, Face::Semibold, T_BODY, x + 10.0, 89.0, &value, pal.ink, 1.0, 0.0);
    }
    let label = if snap.workers == 0 { "Worker CPU history · no worker cores" } else { "Worker CPU history · excludes the desktop core" };
    text(f, cv, PAD + 3.0, 118.0, label, pal.ink2);
    let (x0, x1, y0, y1) = (PAD + 3.0, w - PAD - 34.0, 127.0, 168.0);
    let ink = mix(accent, if pal.dark { WHITE } else { 0x2D3973 }, 0.43);
    for (label, y) in [("100%", y0), ("50%", (y0+y1)*0.5), ("0%", y1)] {
        cv.line(x0, y, x1, y, 1.0, pal.hairline, 1.0);
        text(f, cv, x1 + 5.0, y + 4.0, label, pal.ink2);
    }
    let dx = (x1-x0) / HISTORY as f32;
    let mut last = None;
    for (i, v) in s.history.iter().enumerate() {
        let Some(v) = v else { last = None; continue; };
        let x = x1 - (s.history.len() - 1 - i) as f32 * dx;
        let y = y1 - (y1-y0) * f32::from(*v) / 100.0;
        cv.fill_rect((x-dx).max(x0) as i32, y as i32, dx as i32 + 1, (y1-y) as i32, ink, 0.22);
        if let Some((px, py)) = last { cv.line(px, py, x, y, 1.8, ink, 1.0); }
        else { cv.fill_circle(x, y, 2.0, ink, 1.0); }
        last = Some((x, y));
    }
}

/// Fit the entire live surface into the card with letterboxing, no allocation.
fn preview(cv: &mut Canvas, src: &Canvas, r: Rect) {
    if src.w == 0 || src.h == 0 { return; }
    let scale = (r.w / src.w as f32).min(r.h / src.h as f32);
    let (w, h) = ((src.w as f32 * scale) as usize, (src.h as f32 * scale) as usize);
    let (x, y) = ((r.x + (r.w - w as f32) * 0.5) as i32, (r.y + (r.h - h as f32) * 0.5) as i32);
    for dy in 0..h {
        let sy = (dy * src.h + src.h / 2) / h;
        for dx in 0..w {
            let sx = (dx * src.w + src.w / 2) / w;
            cv.blend(x + dx as i32, y + dy as i32, src.px[sy * src.w + sx], 1.0);
        }
    }
}

pub fn render(cv: &mut Canvas, f: &mut Fonts, s: &State, windows: &[Preview<'_>], pal: &Pal, accent: Color) {
    let l = Layout::new(cv.w as f32, cv.h as f32, s.processes);
    let tint = mix(accent, pal.surface2, if pal.dark { 0.72 } else { 0.78 });
    cv.fill_rect(0, 0, cv.w as i32, cv.h as i32, pal.surface, 1.0);
    cv.fill_rect(0, 0, cv.w as i32, TITLE_H as i32, pal.surface2, 1.0);
    cv.stroke_rrect(0.0, 0.0, l.w, l.h, WIN_R, 1.0, pal.hairline, 1.0);
    icons::app(cv, AppIcon::TaskManager, 31.0, 23.0, 25.0);
    f.draw(cv, Face::Semibold, T_TITLE, 51.0, 28.0, "Task Manager", pal.ink, 1.0, 0.0);
    crate::chrome::controls(cv, l.w - 8.0, 23.0, pal.dark);
    if l.graph { activity(cv, f, &l, s, pal, accent); }
    for (tab, label) in [(false, "Windows"), (true, "Processes")] {
        chip(cv, f, l.tabs(tab), label, if s.processes == tab { tint } else { pal.surface2 }, pal.ink);
    }
    if l.w >= 610.0 {
        f.draw_right(cv, Face::Regular, T_SMALL, l.w - PAD, l.start - 24.0,
            if s.processes { "Scheduler data · refreshed once a second" } else { "Live previews · select to switch or restore" },
            pal.ink2, 1.0);
    }
    let count = if s.processes { s.snapshot.processes.len() } else { windows.len() };
    let page = l.page(s.page, count);
    let start = page * l.capacity;
    if s.processes {
        let wide = l.w >= 650.0;
        let cols = if wide { [0.0, 0.31, 0.44, 0.63, 0.80, 0.93] } else { [0.0, 0.37, 0.0, 0.54, 0.77, 0.0] };
        for (i, label) in ["PROCESS", "PID", "OWNER", "STATE", "CPU MS", "PAGES"].into_iter().enumerate() {
            if !wide && (i == 2 || i == 5) { continue; }
            text(f, cv, PAD + 9.0 + (l.w - PAD * 2.0 - 18.0) * cols[i], l.start + 15.0, label, pal.ink2);
        }
        for (i, p) in s.snapshot.processes.iter().skip(start).take(l.capacity).enumerate() {
            let r = l.row(i);
            let selected = s.selected == Some(p.pid);
            cv.fill_rrect(r.x, r.y, r.w, r.h - 2.0, 7.0, if selected { tint } else { pal.surface2 }, 1.0);
            let name: String = p.name.chars().take(if wide { 16 } else { 13 }).collect();
            let owner: String = p.owner.chars().take(13).collect();
            for (j, word) in [name, format!("{}", p.pid), owner, String::from(p.state), format!("{}", p.cpu_ms), format!("{}", p.pages)].into_iter().enumerate() {
                if !wide && (j == 2 || j == 5) { continue; }
                text(f, cv, r.x + 9.0 + (r.w - 18.0) * cols[j], r.y + 17.0, &word, pal.ink);
            }
        }
        let can_end = s.snapshot.processes.iter().any(|p| s.selected == Some(p.pid) && p.can_end);
        let danger = mix(pal.surface2, ROSE, if s.confirm.is_some() { 0.34 } else { 0.19 });
        chip(cv, f, l.end(), if s.confirm.is_some() { "Confirm end" } else { "End process" },
            if can_end { danger } else { pal.surface2 }, if can_end { pal.ink } else { pal.ink3 });
    } else {
        for (i, win) in windows.iter().skip(start).take(l.capacity).enumerate() {
            let r = l.card(i);
            let selected = s.window == start + i;
            cv.fill_rrect(r.x, r.y, r.w, r.h, 12.0, pal.card, 1.0);
            cv.stroke_rrect(r.x, r.y, r.w, r.h, 12.0, if selected { 1.6 } else { 1.0 },
                if selected { mix(accent, pal.ink, 0.35) } else { pal.hairline }, 1.0);
            let pane = Rect::new(r.x + 9.0, r.y + 8.0, r.w - 18.0, r.h - 43.0);
            cv.fill_rrect(pane.x, pane.y, pane.w, pane.h, 7.0, if win.input_hidden { pal.surface2 } else { NIGHT }, 1.0);
            if let Some(src) = win.pixels { preview(cv, src, pane); }
            else if win.input_hidden {
                f.draw_centered(cv, Face::Regular, T_SMALL, pane.x+pane.w*0.5, pane.y+pane.h*0.5+4.0, "Terminal input hidden", pal.ink2, 1.0);
            }
            let cy = r.y + r.h - 17.0;
            icons::app(cv, AppIcon::builtin(win.app.name()).unwrap_or(AppIcon::Program), r.x + 21.0, cy, 20.0);
            f.draw(cv, Face::Semibold, T_BODY, r.x + 36.0, cy + 4.5, win.app.name(), pal.ink, 1.0, 0.0);
            if r.w >= 146.0 {
                f.draw_right(cv, Face::Regular, T_SMALL, r.x + r.w - 11.0, cy + 4.0,
                    if win.minimized { "Minimized" } else { "Live" }, pal.ink2, 1.0);
            }
        }
    }
    if count == 0 {
        text(f, cv, PAD + 5.0, l.start + 39.0, if s.processes { "No visible processes" } else { "No other open windows" }, pal.ink2);
    }
    let pages = count.div_ceil(l.capacity).max(1);
    if pages > 1 {
        for (next, label) in [(false, "Previous"), (true, "Next")] {
            let enabled = if next { page + 1 < pages } else { page > 0 };
            chip(cv, f, l.page_button(next), label, pal.surface2, if enabled { pal.ink } else { pal.ink3 });
        }
    }
    let summary = if !s.message.is_empty() && l.w >= 620.0 { s.message.clone() }
        else if s.confirm.is_some() { String::from("Confirm to end the process") }
        else if pages > 1 { format!("Page {} of {}", page + 1, pages) }
        else { format!("{} {}", count, if s.processes { "visible" } else { "open" }) };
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
        preview(&mut dst, &src, box_);
        assert_eq!(dst.px[10 * 20 + 10], 0xAA1414);
        assert_eq!(dst.px[3 * 20 + 10], 0x111111);
        src.px.fill(0x14AA14);
        preview(&mut dst, &src, box_);
        assert_eq!(dst.px[10 * 20 + 10], 0x14AA14);
    }

    #[test]
    fn history_is_bounded_and_stale_confirmations_are_dropped() {
        let mut s = State::default();
        s.selected = Some(7);
        s.confirm = Some(7);
        let row = TaskRow { pid: 7, name: String::from("spin"), owner: String::from("alice"),
            state: "Ready", cpu_ms: 0, pages: 1, can_end: true };
        s.sample(TaskSnapshot { processes: alloc::vec![row], ..TaskSnapshot::default() }, 0);
        assert_eq!(s.confirm, Some(7));
        for i in 1..=80 { s.sample(TaskSnapshot::default(), i * 1000); }
        assert_eq!(s.history.len(), HISTORY);
        assert!(s.confirm.is_none() && s.selected.is_none());
    }
}
