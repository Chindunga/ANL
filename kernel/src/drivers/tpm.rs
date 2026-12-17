//! TPM 2.0 over the TIS (FIFO) interface at the address the ACPI TPM2 table implies, locality 0. Commands
//! are built by `aurora_tpm2`; this only moves bytes.
use super::mmio::{r32, r8};
use alloc::vec::Vec;
use aurora_tpm2::{Error, Transport};

const BASE: u64 = 0xFED4_0000;
const ACCESS: u64 = 0x00;
const STS: u64 = 0x18;
const FIFO: u64 = 0x24;
const DID_VID: u64 = 0xF00;
const ACCESS_VALID: u8 = 0x80;
const ACCESS_ACTIVE: u8 = 0x20;
const ACCESS_REQUEST: u8 = 0x02;
const STS_VALID: u32 = 0x80;
const STS_READY: u32 = 0x40;
const STS_GO: u32 = 0x20;
const STS_DATA: u32 = 0x10;
/// MMIO reads to wait for a step; each read leaves the CPU, so this is seconds, enough for key generation.
const PATIENCE: u64 = 20_000_000;

fn w8(a: u64, v: u8) { unsafe { core::ptr::write_volatile(a as *mut u8, v) } }

pub struct Tis { pub vendor: u16, pub device: u16 }

impl Tis {
    /// Finds a TIS TPM from the ACPI table, maps it and takes locality 0.
    pub fn probe(tpm2: Option<(u32, u64)>) -> Result<Tis, &'static str> {
        let Some((method, _)) = tpm2 else { return Err("no TPM2 ACPI table") };
        if method != 6 { return Err(if method == 7 { "a CRB TPM, which this kernel does not drive yet" } else { "an unknown TPM start method" }); }
        crate::paging::map_mmio(BASE, 0x5000);
        let id = r32(BASE + DID_VID);
        if id == 0 || id == u32::MAX { return Err("the TIS registers do not answer"); }
        w8(BASE + ACCESS, ACCESS_REQUEST);
        if !super::mmio::wait(PATIENCE, || r8(BASE + ACCESS) & (ACCESS_VALID | ACCESS_ACTIVE) == ACCESS_VALID | ACCESS_ACTIVE) { return Err("locality 0 was not granted"); }
        Ok(Tis { vendor: id as u16, device: (id >> 16) as u16 })
    }
    fn sts(&self) -> u32 { r32(BASE + STS) }
    fn burst(&self) -> usize { ((self.sts() >> 8) & 0xFFFF) as usize }
    fn wait(&self, f: impl Fn(u32) -> bool) -> Result<(), Error> {
        if super::mmio::wait(PATIENCE, || f(self.sts())) { Ok(()) } else {
            crate::serial::write_line(&alloc::format!("tpm: timed out, status {:08x} access {:02x}", self.sts(), r8(BASE + ACCESS)));
            Err(Error::Io("the TPM did not answer in time"))
        }
    }
    fn read(&self, out: &mut Vec<u8>, n: usize) -> Result<(), Error> {
        let mut left = n;
        while left > 0 {
            self.wait(|s| s & (STS_VALID | STS_DATA) == STS_VALID | STS_DATA)?;
            let b = self.burst().clamp(1, left);
            for _ in 0..b { out.push(r8(BASE + FIFO)); }
            left -= b;
        }
        Ok(())
    }
}

impl Transport for Tis {
    fn exec(&mut self, cmd: &[u8]) -> Result<Vec<u8>, Error> {
        w8(BASE + STS, STS_READY as u8);
        self.wait(|s| s & STS_READY != 0)?;
        let mut i = 0;
        while i < cmd.len() {
            // stsValid only shows once reception has started, so the first chunk waits on the burst count alone.
            self.wait(|s| (s >> 8) & 0xFFFF != 0)?;
            let b = self.burst().min(cmd.len() - i);
            for &x in &cmd[i..i + b] { w8(BASE + FIFO, x); }
            i += b;
        }
        self.wait(|s| s & STS_VALID != 0)?;
        w8(BASE + STS, STS_GO as u8);
        let mut out = Vec::new();
        self.read(&mut out, 10)?;
        let size = u32::from_be_bytes(out[2..6].try_into().unwrap()) as usize;
        if !(10..=4096).contains(&size) { w8(BASE + STS, STS_READY as u8); return Err(Error::Malformed); }
        self.read(&mut out, size - 10)?;
        w8(BASE + STS, STS_READY as u8);
        Ok(out)
    }
}
