//! Native x86-64 console ABI shared by the kernel and Rust runtime.
pub const SYS_UP: u64 = 0x42;
pub const SYS_SAY: u64 = 0x49;
pub const SYS_END: u64 = 0x62;
pub const SYS_PID: u64 = 0x64;
pub const SYS_YIELD: u64 = 0x65;
pub const SYS_SLEEP: u64 = 0x66;
pub const SYS_READ: u64 = 0x67;
pub const SYS_CALL: u64 = 0x68;
pub const SYS_CPU: u64 = 0x69;
pub const SYS_CONSOLE_ABI: u64 = 0x6a;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConsoleAbi { pub major: u32, pub minor: u32 }

impl ConsoleAbi {
    pub const fn encode(self) -> u64 { ((self.major as u64) << 32) | self.minor as u64 }

    pub const fn decode(raw: u64) -> Option<Self> {
        if raw == u64::MAX || raw >> 32 == 0 { return None; }
        Some(Self { major: (raw >> 32) as u32, minor: raw as u32 })
    }

    pub const fn supports(self, required: Self) -> bool {
        self.major == required.major && self.minor >= required.minor
    }
}

/// The version the `abi` call reports: the kernel system-call ABI (`syscall.rs` `ABI_MINOR`; the kernel answers
/// with that constant, so the two cannot drift apart at run time).
pub const CONSOLE_ABI: ConsoleAbi = ConsoleAbi { major: 1, minor: 7 };

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn v1_keeps_the_wire_numbers() {
        assert_eq!(
            [SYS_UP, SYS_SAY, SYS_END, SYS_PID, SYS_YIELD, SYS_SLEEP, SYS_READ, SYS_CALL, SYS_CPU, SYS_CONSOLE_ABI],
            [0x42, 0x49, 0x62, 0x64, 0x65, 0x66, 0x67, 0x68, 0x69, 0x6a],
        );
    }

    #[test]
    fn version_encoding_and_legacy_error() {
        assert_eq!(CONSOLE_ABI.encode(), 0x0000_0001_0000_0007);
        assert_eq!(ConsoleAbi::decode(CONSOLE_ABI.encode()), Some(CONSOLE_ABI));
        assert_eq!(ConsoleAbi::decode(u64::MAX), None);
        assert_eq!(ConsoleAbi::decode(5), None);
    }

    #[test]
    fn compatibility_requires_same_major_and_enough_minor() {
        assert!(ConsoleAbi { major: 1, minor: 8 }.supports(CONSOLE_ABI));
        assert!(!CONSOLE_ABI.supports(ConsoleAbi { major: 1, minor: 8 }));
        assert!(CONSOLE_ABI.supports(ConsoleAbi { major: 1, minor: 0 }));
        assert!(!ConsoleAbi { major: 2, minor: 0 }.supports(CONSOLE_ABI));
    }
}
