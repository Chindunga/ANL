//! A device's right to read and write memory by itself (bus mastering, a bit of its PCI command register): taken away, and
//! looked at again. The bit may be fixed, and the device may be gone, so writing it says nothing yet.

/// Bus, device, function.
pub type Bdf = (u8, u8, u8);
/// PCI configuration space: the machine's, or a test's.
pub trait Config {
    fn read(&mut self, at: Bdf, off: u8) -> u32;
    fn write(&mut self, at: Bdf, off: u8, v: u32);
}

const COMMAND: u8 = 0x04;
const MASTER: u32 = 1 << 2;
/// What a function that is not there answers.
const GONE: u32 = !0;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Stop {
    /// It did not have it, or is not there.
    Off,
    /// It had it, and has it no more.
    Stopped,
    /// It keeps it.
    Stuck,
}

/// Takes the access away from the function at `at`.
pub fn stop(c: &mut impl Config, at: Bdf) -> Stop {
    let was = c.read(at, COMMAND);
    if was == GONE || was & MASTER == 0 { return Stop::Off; }
    for _ in 0..3 {
        // The upper half is the status, whose bits are cleared by writing ones: zeros leave them alone.
        c.write(at, COMMAND, was & 0xFFFF & !MASTER);
        // Reading back also waits until the write has arrived.
        let now = c.read(at, COMMAND);
        if now == GONE || now & MASTER == 0 { return Stop::Stopped; }
    }
    Stop::Stuck
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One function: its command and status, the bits that cannot be changed, how many writes get lost, and what was written.
    struct One { reg: u32, fixed: u32, lost: usize, there: bool, wrote: Vec<u32> }
    impl Config for One {
        fn read(&mut self, at: Bdf, off: u8) -> u32 { assert_eq!((at, off), ((3, 1, 2), 4)); if self.there { self.reg } else { GONE } }
        fn write(&mut self, at: Bdf, off: u8, v: u32) {
            assert_eq!((at, off), ((3, 1, 2), 4));
            self.wrote.push(v);
            if self.lost > 0 { self.lost -= 1; return; }
            // Status bits are cleared by ones.
            self.reg = (self.reg & 0xFFFF_0000 & !v) | (self.reg & self.fixed & 0xFFFF) | (v & !self.fixed & 0xFFFF);
        }
    }
    fn one(reg: u32) -> One { One { reg, fixed: 0, lost: 0, there: true, wrote: Vec::new() } }

    #[test]
    fn only_that_bit_changes() {
        let mut c = one(0xF010_0547);
        assert_eq!((stop(&mut c, (3, 1, 2)), c.reg, c.wrote.len()), (Stop::Stopped, 0xF010_0543, 1));
        // Off already: nothing is written.
        assert_eq!((stop(&mut c, (3, 1, 2)), c.wrote.len()), (Stop::Off, 1));
    }
    #[test]
    fn a_device_that_keeps_it_is_named() {
        let mut c = One { fixed: MASTER, ..one(0x0010_0007) };
        assert_eq!((stop(&mut c, (3, 1, 2)), c.reg), (Stop::Stuck, 0x0010_0007));
        // A write that got lost is made again.
        let mut c = One { lost: 2, ..one(0x0010_0007) };
        assert_eq!((stop(&mut c, (3, 1, 2)), c.reg), (Stop::Stopped, 0x0010_0003));
    }
    #[test]
    fn one_that_is_gone_does_not_keep_it() {
        let mut c = One { there: false, ..one(0) };
        assert_eq!((stop(&mut c, (3, 1, 2)), c.wrote.len()), (Stop::Off, 0));
        // Pulled out in between.
        struct Pulled(u32);
        impl Config for Pulled {
            fn read(&mut self, _: Bdf, _: u8) -> u32 { self.0 }
            fn write(&mut self, _: Bdf, _: u8, _: u32) { self.0 = GONE; }
        }
        assert_eq!(stop(&mut Pulled(6), (3, 1, 2)), Stop::Stopped);
    }
}
