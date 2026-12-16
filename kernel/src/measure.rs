//! Measured boot: what the kernel loads after the firmware handed over is hashed into TPM PCRs and kept in a
//! log, so a remote verifier can replay the log against a quote.
//!
//! - PCR 9: boot components: the kernel's version, the signed built-in programs, driver packages, the
//!   revocation list.
//! - PCR 10: every program and app package started, once per distinct image.
//!
//! PCRs 0 to 7 are the firmware's (OVMF and real firmware measure themselves, option ROMs, Secure Boot keys
//! and the AuroraOS loader into them). Without a TPM the log is still kept, but nothing vouches for it.
use crate::drivers::tpm::Tis;
use alloc::collections::BTreeSet;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use aurora_crypto::{hex, sha256};
use aurora_tpm2 as t;

pub const PCR_BOOT: u8 = 9;
pub const PCR_PROGRAMS: u8 = 10;
/// The PCRs a quote covers.
pub const QUOTED: [u8; 10] = [0, 1, 2, 3, 4, 5, 6, 7, 9, 10];
/// Most program measurements kept, so a busy system cannot grow the log without end.
const LOG_MAX: usize = 4096;

struct State { tpm: Option<Tis>, status: String, log: Vec<t::Event>, seen: BTreeSet<[u8; 32]>, failed: u32 }
static STATE: crate::klock::Mutex<State> = crate::klock::Mutex::new(State { tpm: None, status: String::new(), log: Vec::new(), seen: BTreeSet::new(), failed: 0 });

/// Finds the TPM. Returns a line for the boot log.
pub fn init(tpm2: Option<(u32, u64)>) -> String {
    let mut s = STATE.lock();
    s.status = match Tis::probe(tpm2) {
        Ok(mut tis) => match t::startup(&mut tis) {
            Ok(()) => {
                let line = format!("TPM 2.0 (TIS, vendor {:04x} device {:04x}); measuring boot components into PCR {} and programs into PCR {}", tis.vendor, tis.device, PCR_BOOT, PCR_PROGRAMS);
                s.tpm = Some(tis);
                line
            }
            Err(e) => format!("TPM found but did not start: {:?}; measurements are logged only", e),
        },
        Err(why) => format!("no TPM ({}); measurements are logged only", why),
    };
    s.status.clone()
}

pub fn status() -> String { STATE.lock().status.clone() }
pub fn present() -> bool { STATE.lock().tpm.is_some() }

/// Measures `data` into `pcr`, described by `what`.
pub fn measure(pcr: u8, data: &[u8], what: &str) {
    let d = sha256(&[data]);
    let mut s = STATE.lock();
    record(&mut s, pcr, d, what);
}

fn record(s: &mut State, pcr: u8, d: [u8; 32], what: &str) {
    if let Some(tis) = s.tpm.as_mut() { if t::pcr_extend(tis, pcr, &d).is_err() { s.failed += 1; } }
    s.log.push(t::Event { pcr, digest: d, what: String::from(what) });
}

/// A program image about to start: measured into PCR 10 the first time this exact image runs.
pub fn program(name: &str, image: &[u8]) {
    let d = sha256(&[image]);
    let mut s = STATE.lock();
    if !s.seen.insert(d) { return; }
    if s.log.len() >= LOG_MAX {
        // Further programs are still measured into the PCR, which the log then cannot reproduce: a verifier
        // sees that, which is the right outcome for a log that overflowed.
        if let Some(tis) = s.tpm.as_mut() { let _ = t::pcr_extend(tis, PCR_PROGRAMS, &d); }
        return;
    }
    record(&mut s, PCR_PROGRAMS, d, &format!("program {}", name));
}

/// The log, as lines `event <pcr> <digest> <what>`.
pub fn log_lines() -> Vec<String> {
    STATE.lock().log.iter().map(|e| format!("event {} {} {}", e.pcr, hex(&e.digest), e.what)).collect()
}

/// An attestation report for `nonce`: the attestation key, the quote and its signature, the quoted PCR values
/// and the log, one item per line (what `scripts/attest-verify.py` reads).
pub fn report(nonce: &[u8]) -> Result<Vec<String>, String> {
    let mut s = STATE.lock();
    if s.failed > 0 { return Err(format!("{} measurement(s) could not be extended into the TPM; the log would not replay", s.failed)); }
    let Some(tis) = s.tpm.as_mut() else { return Err(String::from("there is no TPM to sign a quote")) };
    let e = |e: t::Error| format!("TPM: {:?}", e);
    let ak = t::create_ak(tis).map_err(e)?;
    let q = t::quote(tis, &ak, nonce, &QUOTED);
    let _ = t::flush(tis, ak.handle);
    let q = q.map_err(e)?;
    let pcrs = t::pcr_read(tis, &QUOTED).map_err(e)?;
    let mut out = alloc::vec![
        format!("aurora-attestation 1"),
        format!("ak {}", hex(&ak.public)),
        format!("quote {}", hex(&q.attest)),
        format!("sig {}", hex(&q.signature)),
    ];
    for (p, v) in pcrs { out.push(format!("pcr {} {}", p, hex(&v))); }
    for ev in &s.log { out.push(format!("event {} {} {}", ev.pcr, hex(&ev.digest), ev.what)); }
    Ok(out)
}
