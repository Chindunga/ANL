//! The embedded controller: the laptop's own small processor for battery, lid, keys and fans (ACPI 6.5, chapter 12).
//!
//! It answers through two I/O ports, one for data and one for commands and status. This side only reads: registers
//! (`RD_EC`) and what event is waiting (`QR_EC`). The kernel holds `acpid` to those two commands as well
//! (`kernel/src/acpisvc.rs`), so nothing here can change what the controller does.

/// Status bits: a byte waits for us; ours has not been taken; an event waits.
const OUT_FULL: u8 = 1 << 0;
const IN_FULL: u8 = 1 << 1;
const EVENT: u8 = 1 << 5;
pub const READ: u8 = 0x80;
pub const QUERY: u8 = 0x84;
/// Looks at the status before the controller counts as not answering.
pub const TRIES: u32 = 70;
/// Failures in one round of readings after which it is left alone.
const FAILURES: u32 = 3;

/// The controller's two ports.
pub trait Ports {
    fn status(&mut self) -> u8;
    fn command(&mut self, c: u8);
    fn data(&mut self) -> u8;
    fn send(&mut self, b: u8);
    /// Waits a little before look number `n` (0 to [`TRIES`]) at the status.
    fn pause(&mut self, n: u32);
}

pub struct Ec<P> { pub ports: P, failures: u32 }

impl<P: Ports> Ec<P> {
    pub fn new(ports: P) -> Ec<P> { Ec { ports, failures: 0 } }
    /// A new round: a controller that did not answer gets another chance.
    pub fn round(&mut self) { self.failures = 0; }
    /// Whether every step of this round was answered.
    pub fn fine(&self) -> bool { self.failures == 0 }
    pub fn answers(&self) -> bool { self.failures < FAILURES }

    fn wait(&mut self, bit: u8, set: bool) -> Option<()> {
        for n in 0..TRIES {
            if (self.ports.status() & bit != 0) == set { return Some(()); }
            self.ports.pause(n);
        }
        None
    }
    fn begin(&mut self, c: u8) -> Option<()> {
        // A byte nobody took, from the firmware or a wait that ended too soon.
        for _ in 0..4 { if self.ports.status() & OUT_FULL == 0 { break; } self.ports.data(); }
        self.wait(IN_FULL, false)?;
        self.ports.command(c);
        self.wait(IN_FULL, false)
    }
    fn run(&mut self, f: impl FnOnce(&mut Self) -> Option<u8>) -> Option<u8> {
        if !self.answers() { return None; }
        let v = f(self);
        if v.is_none() { self.failures += 1; } else { self.failures = 0; }
        v
    }
    pub fn read(&mut self, register: u8) -> Option<u8> {
        self.run(|e| { e.begin(READ)?; e.ports.send(register); e.wait(OUT_FULL, true)?; Some(e.ports.data()) })
    }
    /// The number of the event that waits, if one does.
    pub fn event(&mut self) -> Option<u8> {
        if self.ports.status() & EVENT == 0 { return None; }
        self.run(|e| { e.begin(QUERY)?; e.wait(OUT_FULL, true)?; Some(e.ports.data()) }).filter(|&n| n != 0)
    }
}
