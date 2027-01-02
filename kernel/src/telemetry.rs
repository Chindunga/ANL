//! System resource accounting. Block requests are issued synchronously on CPU 0.
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use x86_64::instructions::interrupts;
use aurora_gfx::provider::GraphicsActivity;
use crate::video::{layer, stats, SCREEN};

static IDLE_START: AtomicU64 = AtomicU64::new(0);
static IDLE_TSC: AtomicU64 = AtomicU64::new(0);
static DISK_TSC: AtomicU64 = AtomicU64::new(0);
static DISK_SEEN: AtomicBool = AtomicBool::new(false);
static DISK_READ_BYTES: AtomicU64 = AtomicU64::new(0);
static DISK_WRITE_BYTES: AtomicU64 = AtomicU64::new(0);
#[cfg(feature = "test-serial")]
static DISK_WRITES: AtomicU64 = AtomicU64::new(0);

fn stamp() -> u64 {
    // SAFETY: a fence, which every x86-64 CPU has.
    unsafe { core::arch::x86_64::_mm_lfence() };
    crate::arch::cpu::rdtsc()
}

/// The first interrupt ends CPU 0's idle interval before it can switch tasks. No halt if the doorbell rang since
/// the last pass: a request that arrived during the pass is served now, not at the next timer tick.
pub fn halt() {
    interrupts::disable();
    if crate::proc::take_bell() { interrupts::enable(); crate::proc::serve_memory_quick(); return; }
    IDLE_START.store(stamp(), Relaxed);
    crate::proc::halted();
    wake();
    // A program's memory call rang the doorbell: served before the rest of the pass (the pass serves the
    // requests that need files or new processes, as before).
    if crate::proc::take_bell() { crate::proc::serve_memory_quick(); }
}

pub fn wake() {
    let start = IDLE_START.swap(0, Relaxed);
    if start != 0 { IDLE_TSC.fetch_add(stamp().saturating_sub(start), Relaxed); }
}

static DISK_READ_OPS: AtomicU64 = AtomicU64::new(0);
static DISK_WRITE_OPS: AtomicU64 = AtomicU64::new(0);

/// Disk traffic since boot (roadmap §14.2): bytes read, bytes written, read requests, write requests.
pub fn disk_totals() -> (u64, u64, u64, u64) {
    (DISK_READ_BYTES.load(Relaxed), DISK_WRITE_BYTES.load(Relaxed), DISK_READ_OPS.load(Relaxed), DISK_WRITE_OPS.load(Relaxed))
}

pub struct BlockIo(Option<u64>);
impl BlockIo {
    pub fn begin(physical: bool) -> Self {
        if physical { DISK_SEEN.store(true, Relaxed); }
        Self(physical.then(stamp))
    }
    pub fn complete(&self, bytes: usize, write: bool) {
        if self.0.is_none() { return; }
        if write {
            DISK_WRITE_OPS.fetch_add(1, Relaxed);
            DISK_WRITE_BYTES.fetch_add(bytes as u64, Relaxed);
            #[cfg(feature = "test-serial")]
            DISK_WRITES.fetch_add(1, Relaxed);
        } else {
            DISK_READ_OPS.fetch_add(1, Relaxed);
            DISK_READ_BYTES.fetch_add(bytes as u64, Relaxed);
        }
    }
}
impl Drop for BlockIo {
    fn drop(&mut self) {
        if let Some(start) = self.0 { DISK_TSC.fetch_add(stamp().saturating_sub(start), Relaxed); }
    }
}

#[derive(Default)]
pub struct Recorder {
    last: Option<Counters>,
    graphics: GraphicsActivity,
    cpu: Option<f32>,
    disk: Option<f32>,
    rates: Option<(u64, u64)>,
}

#[derive(Clone, Copy)]
struct Counters {
    report: crate::video::GpuReport, owner: u32, ops: Option<(u64, u64)>, frames: u64, presented: u64, device: u64,
    layers: u64, layered: bool, framebuffer: Option<u64>, ms: u64, tsc: u64, idle: u64, disk: u64, read: u64, written: u64 }
impl Counters {
    fn now(ms: u64) -> Self {
        let (owner, mut ops, framebuffer, mut report) = interrupts::without_interrupts(|| {
            let screen = SCREEN.lock();
            let bytes = u64::from(screen.stride.max(screen.w)).checked_mul(u64::from(screen.h))
                .and_then(|n| n.checked_mul(4)).filter(|n| *n > 0);
            let bytes = bytes.or_else(|| {
                let n = stats::get(&stats::BOOT_BUFFER);
                (n != 0).then_some(n)
            });
            (screen.owner, screen.gpu_ops, bytes, screen.gpu_report)
        });
        // A stuck queue must not look like an idle device.
        if ms.saturating_sub(report.at_ms) > 1000 {
            ops = None;
            report.waits = None;
            report.backing = None;
        }
        Self { report, owner, ops, framebuffer, frames: stats::get(&stats::FRAMES),
            presented: stats::get(&stats::PRESENTED), device: stats::get(&stats::DEVICE),
            layers: layer::BYTES.load(Relaxed), layered: owner != 0 && layer::DRIVER.load(Relaxed) == owner,
            ms, tsc: stamp(), idle: IDLE_TSC.load(Relaxed), disk: DISK_TSC.load(Relaxed),
            read: DISK_READ_BYTES.load(Relaxed), written: DISK_WRITE_BYTES.load(Relaxed) }
    }
}
impl Recorder {
    pub fn update(&mut self, data: &mut aurora_gfx::provider::TaskSnapshot) {
        let ms = crate::arch::idt::TICKS.load(Relaxed).saturating_mul(10);
        let prev = *self.last.get_or_insert_with(|| Counters::now(ms));
        let interval = ms.saturating_sub(prev.ms);
        if interval > 2000 {
            // A closed, locked, or minimized view can leave a long sampling gap.
            *self = Self { last: Some(Counters::now(ms)), ..Self::default() };
        } else if interval >= aurora_gfx::provider::TASK_SAMPLE_MS {
            let now = Counters::now(ms);
            let elapsed = now.tsc.saturating_sub(prev.tsc);
            self.cpu = percent(now.idle.saturating_sub(prev.idle), elapsed).and_then(|idle_pct| {
                let primary = 100.0 - idle_pct;
                if data.workers == 0 { Some(primary) }
                else { data.worker_cpu.map(|workers|
                    (primary + f32::from(workers) * data.workers as f32) / (1 + data.workers) as f32) }
            });
            let disk_seen = DISK_SEEN.load(Relaxed);
            self.disk = disk_seen.then(|| percent(now.disk.saturating_sub(prev.disk), elapsed)).flatten();
            let per_second = |delta: u64| delta.saturating_mul(1000) / interval;
            self.rates = disk_seen.then(|| (per_second(now.read.saturating_sub(prev.read)),
                per_second(now.written.saturating_sub(prev.written))));
            let rate = |new: u64, old: u64| new.checked_sub(old).map(per_second);
            let same = now.owner != 0 && now.owner == prev.owner && now.report.generation == prev.report.generation;
            let ops = now.ops.zip(prev.ops).filter(|_| same);
            let waits = now.report.waits.zip(prev.report.waits).filter(|_| same);
            self.graphics = GraphicsActivity {
                backing: now.report.backing,
                submit_wait: waits.and_then(|(n,p)| rate(n.0, p.0)),
                transfer_wait: waits.and_then(|(n,p)| rate(n.1, p.1)),
                frames: rate(now.frames, prev.frames),
                presented: rate(now.presented, prev.presented),
                device: if same { rate(now.device, prev.device) } else { None },
                layers: if same && now.layered && prev.layered { rate(now.layers, prev.layers) } else { None },
                submits: ops.and_then(|(n, p)| rate(n.0, p.0)),
                transfers: ops.and_then(|(n, p)| rate(n.1, p.1)),
                framebuffer: now.framebuffer, driver: now.owner != 0, virgl_layers: now.layered,
            };
            self.last = Some(now);
            #[cfg(feature = "test-serial")]
            {
                crate::serial::write_line(&alloc::format!(
                    "resources: cpu={:?} ram={}/{} disk={:?} gpu={:?} rates={:?} writes={}",
                    self.cpu, data.ram_used, data.ram_total, self.disk, data.gpu_busy,
                    self.rates, DISK_WRITES.swap(0, Relaxed)));
            }
            if cfg!(feature = "performance-live") {
                crate::serial::write_line(&alloc::format!(
                    "performance-live: cpu={:?} ram_used_bytes={} ram_total_bytes={} online_cpus={}",
                    self.cpu, data.ram_used, data.ram_total, data.workers + 1));
            }
        }
        data.graphics = self.graphics;
        if let Some(current) = self.last {
            data.graphics.backing = current.report.backing;
            data.graphics.framebuffer = current.framebuffer;
            data.graphics.driver = current.owner != 0;
            data.graphics.virgl_layers = current.layered;
        }
        data.system_cpu = self.cpu;
        data.disk_busy = self.disk;
        data.disk_rates = self.rates;
        // Scanout and framebuffer updates do not measure GPU-engine busy time.
    }
}

fn percent(count: u64, total: u64) -> Option<f32> {
    (total > 0).then(|| count.min(total) as f32 * 100.0 / total as f32)
}
