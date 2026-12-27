//! TPM 2.0 NV monotonic counter through the firmware TCG2 protocol.
//! Provisioning is deliberately not available through the boot selector.
use aurora_crypto::update::SKIP_MAX;
use uefi::{boot, proto::tcg::v2::Tcg, Status};

const INDEX: u32 = 0x0180_4a55;
const NV_INCREMENT: u32 = 0x134;
const NV_WRITE_LOCK: u32 = 0x138;
const NV_READ: u32 = 0x14e;
const NV_READ_PUBLIC: u32 = 0x169;
const GET_RANDOM: u32 = 0x17B;
const NO_SESSIONS: u16 = 0x8001;
const SESSIONS: u16 = 0x8002;
const NV_WRITTEN: u32 = 1 << 29;
const NV_WRITELOCKED: u32 = 1 << 11;
// PLATFORMCREATE | NO_DA | AUTHREAD | WRITE_STCLEAR | NT_COUNTER | AUTHWRITE.
const NV_STATIC: u32 = 0x4204_4014;
type Result<T> = core::result::Result<T, Status>;

pub struct Floor;

impl Floor {
    fn command(&mut self, code: u32, args: &[u8], sessions: bool, out: &mut [u8; 128]) -> Result<usize> {
        let tag = if sessions { SESSIONS } else { NO_SESSIONS };
        let mut cmd = [0u8; 35];
        let len = 10 + args.len();
        cmd[..2].copy_from_slice(&tag.to_be_bytes());
        cmd[2..6].copy_from_slice(&(len as u32).to_be_bytes());
        cmd[6..10].copy_from_slice(&code.to_be_bytes());
        cmd[10..len].copy_from_slice(args);
        let handle = boot::get_handle_for_protocol::<Tcg>().map_err(|e| e.status())?;
        let mut tcg = boot::open_protocol_exclusive::<Tcg>(handle).map_err(|e| e.status())?;
        tcg.submit_command(&cmd[..len], out).map_err(|e| e.status())?;
        let size = u32::from_be_bytes(out[2..6].try_into().unwrap()) as usize;
        if u32::from_be_bytes(out[6..10].try_into().unwrap()) != 0 {
            return Err(Status::SECURITY_VIOLATION);
        }
        if !(10..=out.len()).contains(&size) || out[..2] != tag.to_be_bytes() {
            return Err(Status::COMPROMISED_DATA);
        }
        Ok(size)
    }

    fn public(&mut self) -> Result<bool> {
        let mut out = [0; 128];
        let len = self.command(NV_READ_PUBLIC, &INDEX.to_be_bytes(), false, &mut out)?;
        if len != 62 || out[10..12] != [0, 14] || out[12..16] != INDEX.to_be_bytes()
            || out[16..18] != [0, 11] || out[22..28] != [0, 0, 0, 8, 0, 34]
            || out[28..30] != [0, 11] {
            return Err(Status::COMPROMISED_DATA);
        }
        let attrs = u32::from_be_bytes(out[18..22].try_into().unwrap());
        if attrs & !NV_WRITELOCKED != NV_STATIC | NV_WRITTEN {
            return Err(Status::SECURITY_VIOLATION);
        }
        Ok(attrs & NV_WRITELOCKED != 0)
    }

    fn authorized<const N: usize>(&mut self, code: u32, params: &[u8]) -> Result<[u8; N]> {
        let mut args = [0u8; 21];
        args[..4].copy_from_slice(&INDEX.to_be_bytes()); // auth handle
        args[4..8].copy_from_slice(&INDEX.to_be_bytes()); // NV index
        args[8..21].copy_from_slice(&[0, 0, 0, 9, 0x40, 0, 0, 9, 0, 0, 0, 0, 0]); // TPM_RS_PW, empty auth
        let mut cmd = [0u8; 25];
        cmd[..21].copy_from_slice(&args);
        cmd[21..21 + params.len()].copy_from_slice(params);
        let mut out = [0; 128];
        let len = self.command(code, &cmd[..21 + params.len()], true, &mut out)?;
        if len != 19 + N || out[10..14] != (N as u32).to_be_bytes()
            || out[14 + N..16 + N] != [0, 0] || out[16 + N] > 1
            || out[17 + N..19 + N] != [0, 0] {
            return Err(Status::COMPROMISED_DATA);
        }
        Ok(out[14..14 + N].try_into().unwrap())
    }

    fn read(&mut self) -> Result<u64> {
        let data = self.authorized::<10>(NV_READ, &[0, 8, 0, 0])?;
        if data[..2] != [0, 8] { return Err(Status::COMPROMISED_DATA); }
        let generation = u64::from_be_bytes(data[2..].try_into().unwrap());
        if generation == 0 { return Err(Status::SECURITY_VIOLATION); }
        Ok(generation)
    }

    /// 32 bytes from the TPM's random number generator (TPM2_GetRandom).
    pub fn random(&mut self) -> Result<[u8; 32]> {
        let mut out = [0; 128];
        let len = self.command(GET_RANDOM, &32u16.to_be_bytes(), false, &mut out)?;
        if len != 44 || out[10..12] != [0, 32] { return Err(Status::COMPROMISED_DATA); }
        let mut r = [0u8; 32];
        r.copy_from_slice(&out[12..44]);
        out.fill(0);
        Ok(r)
    }

    pub fn current(&mut self) -> Result<u64> {
        self.public()?;
        self.read()
    }

    /// Raises the floor from `old` to `new`, one step after the other. A start that is cut off in between leaves it
    /// where it was then: see the selector's exact confirmation-intent recovery.
    pub fn advance(&mut self, old: u64, new: u64) -> Result<()> {
        if new <= old || new - old > SKIP_MAX || self.current()? != old {
            return Err(Status::SECURITY_VIOLATION);
        }
        for _ in old..new { self.authorized::<0>(NV_INCREMENT, &[])?; }
        self.lock(new)
    }

    pub fn lock(&mut self, expected: u64) -> Result<()> {
        if !self.public()? { self.authorized::<0>(NV_WRITE_LOCK, &[])?; }
        if !self.public()? || self.read()? != expected { return Err(Status::SECURITY_VIOLATION); }
        Ok(())
    }
}
