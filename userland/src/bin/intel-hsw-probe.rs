//! First native display step: snapshot the firmware's Haswell primary planes.
//! No register writes, modesetting, interrupts, or GPU memory mappings.
#![no_std]
#![no_main]

use aurora_userland::{drv, entry, Line};
entry!(main);

fn snapshot(pipe: u64) -> Option<()> {
    let src = drv::probe_read32(0x6001c + pipe * 0x1000)?;
    let base = pipe * 0x1000;
    let ctl = drv::probe_read32(0x70180 + base)?;
    let mut line = Line::new();
    line.s("[info] intel-hsw-probe: primary plane ").s(if pipe == 0 { "A" } else { "B" });
    if ctl == u32::MAX || src == u32::MAX {
        line.s(" unavailable (all-ones register read)").say();
        return None;
    }
    if ctl >> 31 == 0 {
        line.s(" disabled").say();
        return Some(());
    }
    let stride = drv::probe_read32(0x70188 + base)?;
    let surface = drv::probe_read32(0x7019c + base)?;
    let offset = drv::probe_read32(0x701a4 + base)?;
    let live = drv::probe_read32(0x701ac + base)?;
    line.s(" enabled; pipe source ").u((src >> 16) as u64 + 1).s("x").u((src & 0xffff) as u64 + 1)
        .s(" ctl=").hex(ctl as u64).s(" stride_reg=").hex(stride as u64)
        .s(" surf=").hex(surface as u64).s(" offset=").hex(offset as u64)
        .s(" live=").hex(live as u64).say();
    Some(())
}

fn main() -> i32 {
    let Some(dev) = drv::dev() else { return 1 };
    if (dev.vendor, dev.device) != (0x8086, 0x0412) { return 1; }
    let a = snapshot(0);
    let b = snapshot(1);
    let vcs = drv::vcs_probe();
    Line::new().s("[info] intel-hsw-probe: VCS ")
        .s(match vcs {
            0 => "completion observed (not video decode)",
            1 => "blocked: no eligible DMAR route",
            2 => "blocked: no isolated VT-d context",
            3 => "fault",
            4 => "timeout",
            5 => "quarantined",
            _ => "request denied",
        }).say();
    Line::new().s("[info] intel-hsw-probe: snapshot complete; firmware scanout unchanged").say();
    if a.is_some() && b.is_some() { 0 } else { 1 }
}
