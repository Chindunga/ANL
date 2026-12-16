//! One lifecycle state per device (roadmap 9.1; states and legal moves in `aurora_drvpack::life`). The driver
//! manager, power management and hot plug report moves here; every move is logged (`lifecycle:` lines), and
//! `devices` shows where each device is.
use aurora_drvpack::life::Life;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

type Bdf = (u8, u8, u8);
struct Rec { bdf: Bdf, life: Life, moves: u32 }
static TABLE: crate::klock::Mutex<Vec<Rec>> = crate::klock::Mutex::new(Vec::new());
/// Moves the table does not allow (each is logged as a warning).
pub static ILLEGAL: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

fn slot(b: Bdf) -> String { format!("{:02x}:{:02x}.{}", b.0, b.1, b.2) }

/// Moves device `bdf` to `to` (a device not yet known starts as discovered). `what` names it in the log.
pub fn set(bdf: Bdf, to: Life, what: &str) {
    let line = x86_64::instructions::interrupts::without_interrupts(|| {
        let mut t = TABLE.lock();
        let i = match t.iter().position(|r| r.bdf == bdf) {
            Some(i) => i,
            None => { t.push(Rec { bdf, life: Life::Discovered, moves: 0 }); t.len() - 1 }
        };
        let from = t[i].life;
        if from == to && to != Life::Assigned { return None; }
        t[i].life = to;
        t[i].moves += 1;
        let legal = from.allows(to);
        if !legal { ILLEGAL.fetch_add(1, core::sync::atomic::Ordering::Relaxed); }
        Some(format!("{} lifecycle: {} {}: {} -> {}{}", if legal { "[ ok ]" } else { "[warn]" }, slot(bdf), what, from.name(), to.name(),
            if legal { "" } else { " (not an allowed move)" }))
    });
    if let Some(l) = line { crate::serial::write_line(&l); }
}

/// Enumeration: every function not yet known is discovered; a removed one found again is discovered anew.
pub fn discover(bdfs: impl Iterator<Item = Bdf>) {
    for b in bdfs {
        let known = x86_64::instructions::interrupts::without_interrupts(|| TABLE.lock().iter().find(|r| r.bdf == b).map(|r| r.life));
        match known {
            None => x86_64::instructions::interrupts::without_interrupts(|| TABLE.lock().push(Rec { bdf: b, life: Life::Discovered, moves: 0 })),
            Some(Life::Removed) => set(b, Life::Discovered, "device"),
            Some(_) => {}
        }
    }
}

pub fn state(bdf: Bdf) -> Option<Life> {
    x86_64::instructions::interrupts::without_interrupts(|| TABLE.lock().iter().find(|r| r.bdf == bdf).map(|r| r.life))
}

/// Every device in `from` moves to `to` (system sleep and wake).
pub fn move_all(from: Life, to: Life) {
    let list: Vec<Bdf> = x86_64::instructions::interrupts::without_interrupts(|| TABLE.lock().iter().filter(|r| r.life == from).map(|r| r.bdf).collect());
    for b in list { set(b, to, "device"); }
}

/// One summary line: how many devices are in each state, and moves the table refused.
pub fn summary() -> String {
    let t = x86_64::instructions::interrupts::without_interrupts(|| TABLE.lock().iter().map(|r| (r.life, r.moves)).collect::<Vec<_>>());
    let mut parts = Vec::new();
    for l in [Life::Active, Life::Assigned, Life::Suspended, Life::Discovered, Life::Failed, Life::Removed] {
        let n = t.iter().filter(|(x, _)| *x == l).count();
        if n > 0 { parts.push(format!("{} {}", n, l.name())); }
    }
    let moves: u32 = t.iter().map(|(_, m)| m).sum();
    format!("lifecycle: {}; {} move(s), {} not allowed", parts.join(", "), moves, ILLEGAL.load(core::sync::atomic::Ordering::Relaxed))
}
