extern crate alloc;

use alloc::{vec, vec::Vec};
use crate::tpm::Floor;
use aurora_crypto::update::{self, compatible, verify_header, verify_manifest, BootInfo, Compat, Other, Verified, MANIFEST_MAX, SKIP_MAX};
use uefi::{boot, cstr16, entry, guid, runtime, system, CStr16, Handle, Status};
use uefi::proto::{
    console::text::Key,
    device_path::DevicePath,
    loaded_image::LoadedImage,
    media::file::{Directory, File, FileAttribute, FileInfo, FileMode},
};

const MAX_IMAGE: usize = 32 * 1024 * 1024;
const VENDOR: runtime::VariableVendor = runtime::VariableVendor(guid!("b8792d84-9621-4419-8034-d3655b067e9c"));
const NAME: &CStr16 = cstr16!("AuroraBootState1");
const MAGIC: &[u8; 8] = b"AURABST1";
/// The current trial's secret: boot-services access only, so the running system can never read it.
const NONCE_NAME: &CStr16 = cstr16!("AuroraTrialNonce1");
/// Where a healthy trial writes SHA-256("aurora-trial-health-v1" || secret) (kernel/src/trial.rs).
const HEALTH: &CStr16 = cstr16!("\\aurora\\slots\\health");
const TRIAL_PREFIX: &[u8] = b"aurora-trial-v1 ";
/// Update history on the ESP: one line per decision (trial, confirmation, fall-back, recovery), the newest last,
/// at most `HISTORY_LINES`. Status text only; the running system reads it (the ESP is mounted read-only there).
const HISTORY: &CStr16 = cstr16!("\\aurora\\slots\\history");
/// The new history while it is written: it replaces `HISTORY` only once all of it is on the disk.
const HISTORY_NEW: &CStr16 = cstr16!("\\aurora\\slots\\history.new");
const HISTORY_LINES: usize = 24;
/// What the system that is started is told (`BootInfo`). It reads this before it leaves boot services; nothing else can
/// read or write it, and it is gone when the machine is switched off.
const INFO_NAME: &CStr16 = cstr16!("AuroraBootInfo1");
/// A fresh per-boot marker ties kernel slot I/O to the selector's actual ESP.
const VOLUME_NAME: &CStr16 = cstr16!("AuroraBootVolume1");
const VOLUME_MARKER: &CStr16 = cstr16!("\\aurora\\slots\\boot.id");
type EfiResult<T> = Result<T, Status>;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Slot { A, B }
impl Slot {
    fn other(self) -> Self { if self == Self::A { Self::B } else { Self::A } }
    fn paths(self) -> (&'static CStr16, &'static CStr16) {
        match self {
            Self::A => (cstr16!("\\aurora\\slots\\a.efi"), cstr16!("\\aurora\\slots\\a.man")),
            Self::B => (cstr16!("\\aurora\\slots\\b.efi"), cstr16!("\\aurora\\slots\\b.man")),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Identity { generation: u64, digest: [u8; 32] }
impl From<Verified> for Identity {
    fn from(v: Verified) -> Self { Self { generation: v.generation(), digest: v.digest() } }
}
impl Identity {
    fn from_bytes(b: &[u8]) -> Self {
        Self { generation: u64::from_le_bytes(b[..8].try_into().unwrap()), digest: b[8..40].try_into().unwrap() }
    }
    fn write(self, b: &mut [u8]) {
        b[..8].copy_from_slice(&self.generation.to_le_bytes());
        b[8..40].copy_from_slice(&self.digest);
    }
}

#[derive(Clone, Copy)]
struct State { active: Slot, confirmed: Identity, attempted: Option<Identity>, confirming: bool }
impl State {
    const LEN: usize = 96;

    fn load() -> EfiResult<Option<Self>> {
        let mut b = [0; Self::LEN];
        let (b, attributes) = match runtime::get_variable(NAME, &VENDOR, &mut b) {
            Ok(x) => x,
            Err(e) if e.status() == Status::NOT_FOUND => return Ok(None),
            Err(e) => return Err(e.status()),
        };
        if b.len() != Self::LEN || &b[..8] != MAGIC || b[9] > 1 || b[10..16] != [0; 6]
            || attributes != Self::attributes() { return Err(Status::COMPROMISED_DATA); }
        let active = match b[8] { 0 => Slot::A, 1 => Slot::B, _ => return Err(Status::COMPROMISED_DATA) };
        let confirmed = Identity::from_bytes(&b[16..56]);
        let attempted = Identity::from_bytes(&b[56..96]);
        let confirming = b[9] == 1;
        if confirmed.generation == 0 || (attempted.generation == 0 && (attempted.digest != [0; 32] || confirming))
            || (attempted.generation != 0 && (attempted.generation <= confirmed.generation
                || attempted.generation - confirmed.generation > SKIP_MAX)) {
            return Err(Status::COMPROMISED_DATA);
        }
        Ok(Some(Self { active, confirmed, attempted: (attempted.generation != 0).then_some(attempted), confirming }))
    }

    fn attributes() -> runtime::VariableAttributes {
        runtime::VariableAttributes::NON_VOLATILE | runtime::VariableAttributes::BOOTSERVICE_ACCESS
    }

    fn save(self) -> EfiResult<()> {
        let mut b = [0; Self::LEN];
        b[..8].copy_from_slice(MAGIC);
        b[8] = (self.active == Slot::B) as u8;
        b[9] = u8::from(self.confirming);
        self.confirmed.write(&mut b[16..56]);
        if let Some(id) = self.attempted { id.write(&mut b[56..96]); }
        runtime::set_variable(NAME, &VENDOR, Self::attributes(), &b).map_err(|e| e.status())?;
        // Do not dispatch a trial unless its consumed state can be read back.
        if !Self::load()?.is_some_and(|s| s.active == self.active &&
            s.confirmed == self.confirmed && s.attempted == self.attempted && s.confirming == self.confirming) {
            return Err(Status::DEVICE_ERROR);
        }
        Ok(())
    }
}

fn say(args: core::fmt::Arguments<'_>) {
    use core::fmt::Write;
    system::with_stdout(|out| { let _ = writeln!(out, "{args}"); });
    // Mirror only status text (never keys or payloads) to the x86 debug port
    // for unattended QEMU checks, and do not access the port in release builds.
    if matches!(option_env!("AURORA_AB_QEMU_LOG"), Some("1")) {
        struct Debug;
        impl Write for Debug {
            fn write_str(&mut self, s: &str) -> core::fmt::Result {
                for b in s.bytes() {
                    unsafe { core::arch::asm!("out dx, al", in("dx") 0x402u16, in("al") b, options(nomem, nostack)); }
                }
                Ok(())
            }
        }
        let _ = writeln!(Debug, "{args}");
    }
}

fn read(root: &mut Directory, name: &CStr16, limit: usize) -> EfiResult<Vec<u8>> {
    let mut file = root.open(name, FileMode::Read, FileAttribute::empty()).map_err(|e| e.status())?
        .into_regular_file().ok_or(Status::UNSUPPORTED)?;
    let info = file.get_boxed_info::<FileInfo>().map_err(|e| e.status())?;
    let len = usize::try_from(info.file_size()).map_err(|_| Status::BAD_BUFFER_SIZE)?;
    if len == 0 || len > limit { return Err(Status::BAD_BUFFER_SIZE); }
    let mut bytes = vec![0; len];
    if file.read(&mut bytes).map_err(|e| e.status())? != len ||
        file.read(&mut [0]).map_err(|e| e.status())? != 0 { return Err(Status::END_OF_FILE); }
    Ok(bytes)
}

fn verified(slot: Slot, key: &[u8; 32]) -> EfiResult<(Identity, Vec<u8>)> {
    let mut fs = boot::get_image_file_system(boot::image_handle()).map_err(|e| e.status())?;
    let mut root = fs.open_volume().map_err(|e| e.status())?;
    let (efi, manifest) = slot.paths();
    let manifest = read(&mut root, manifest, MANIFEST_MAX)?;
    let bytes = read(&mut root, efi, MAX_IMAGE)?;
    let identity = verify_manifest(key, &manifest, &bytes).map_err(|_| Status::SECURITY_VIOLATION)?;
    Ok((identity.into(), bytes))
}

/// A slot's signed compatibility record (from its manifest alone; None for a version-1 manifest or one
/// that does not verify, which the full check refuses anyway).
fn compat_of(slot: Slot, key: &[u8; 32]) -> Option<Compat> {
    let mut root = esp_root().ok()?;
    let manifest = read(&mut root, slot.paths().1, MANIFEST_MAX).ok()?;
    verify_header(key, &manifest).ok()?.1
}

fn prepare(bytes: Vec<u8>) -> EfiResult<Handle> {
    let parent = boot::image_handle();
    let loaded = boot::open_protocol_exclusive::<LoadedImage>(parent).map_err(|e| e.status())?;
    let device = loaded.device().ok_or(Status::NOT_FOUND)?;
    let path = boot::open_protocol_exclusive::<DevicePath>(device).map_err(|e| e.status())?;
    boot::load_image(parent, boot::LoadImageSource::FromBuffer { buffer: &bytes, file_path: Some(&path) })
        .map_err(|e| e.status())
}

fn start(child: Handle) -> EfiResult<()> {
    boot::start_image(child).map_err(|e| e.status())
}

/// Tells the system about to start where it stands. Without it, it runs as well, but takes no system updates.
fn tell(slot: Slot, generation: u64, floor: u64, trial: bool, other: Other, fell_back: bool, key: &[u8; 32]) {
    let info = BootInfo { slot: if slot == Slot::A { update::Slot::A } else { update::Slot::B }, trial, generation, floor, other, fell_back, key: *key };
    let attr = runtime::VariableAttributes::BOOTSERVICE_ACCESS;
    // Never leave a stale volatile marker for a child in this boot-services session.
    let _ = runtime::set_variable(VOLUME_NAME, &VENDOR, attr, &[]);
    if let Err(e) = runtime::set_variable(INFO_NAME, &VENDOR, attr, &info.bytes()) {
        say(format_args!("Aurora A/B: could not tell the system about its slots ({:?})", e.status()));
        return;
    }
    let bound = (|| {
        let nonce = new_nonce(&mut Floor)?;
        let token = aurora_crypto::sha256(&[b"aurora-boot-volume-v1", &nonce]);
        let mut root = esp_root().ok()?;
        if !write_whole(&mut root, VOLUME_MARKER, &token) || read(&mut root, VOLUME_MARKER, 32).ok()?.as_slice() != token {
            return None;
        }
        runtime::set_variable(VOLUME_NAME, &VENDOR, attr, &token).ok()?;
        Some(())
    })();
    if bound.is_none() { say(format_args!("Aurora A/B: boot volume marker unavailable; in-system updates are disabled for this boot")); }
}

/// A fresh trial secret from the TPM's generator, mixed with the firmware's RNG when it has one; none means the
/// trial is confirmed by hand only.
fn new_nonce(tpm: &mut Floor) -> Option<[u8; 32]> {
    use uefi::proto::rng::Rng;
    let mut n = tpm.random().ok()?;
    let fw = boot::get_handle_for_protocol::<Rng>().ok()
        .and_then(|h| boot::open_protocol_exclusive::<Rng>(h).ok())
        .and_then(|mut rng| { let mut b = [0u8; 32]; rng.get_rng(None, &mut b).ok().map(|_| b) });
    if let Some(mut b) = fw {
        n = aurora_crypto::sha256(&[b"aurora-trial-nonce-v1", &n, &b]);
        b.fill(0);
    }
    (n != [0; 32]).then_some(n)
}

fn esp_root() -> EfiResult<Directory> {
    let mut fs = boot::get_image_file_system(boot::image_handle()).map_err(|e| e.status())?;
    fs.open_volume().map_err(|e| e.status())
}

/// Appends a line to the update history, dropping the oldest beyond `HISTORY_LINES`. Best effort: a full or
/// read-only ESP must not stop a boot.
fn note(args: core::fmt::Arguments<'_>) {
    use core::fmt::Write;
    let mut line = alloc::string::String::new();
    match runtime::get_time() {
        Ok(t) => { let _ = write!(line, "{:04}-{:02}-{:02} {:02}:{:02} ", t.year(), t.month(), t.day(), t.hour(), t.minute()); }
        Err(_) => line.push_str("----------- --:-- "),
    }
    let _ = write!(line, "{args}");
    let Ok(mut root) = esp_root() else { return };
    // A start cut off between the two steps below leaves only the new file.
    let old = read(&mut root, HISTORY, 8192).or_else(|_| read(&mut root, HISTORY_NEW, 8192)).unwrap_or_default();
    let mut lines: Vec<&[u8]> = old.split(|&b| b == b'\n').filter(|l| !l.is_empty()).collect();
    lines.push(line.as_bytes());
    let keep = &lines[lines.len().saturating_sub(HISTORY_LINES)..];
    let mut out = Vec::new();
    for l in keep { out.extend_from_slice(l); out.push(b'\n'); }
    // The new history goes to its own file first: on a full ESP that write fails and the old history stays as
    // it was (without this line) instead of being lost.
    if !write_whole(&mut root, HISTORY_NEW, &out) {
        say(format_args!("Aurora A/B: the update history could not be written (the boot partition may be full); kept as it was"));
        delete(&mut root, HISTORY_NEW);
        return;
    }
    delete(&mut root, HISTORY);
    if !rename(&mut root, HISTORY_NEW, cstr16!("history")) {
        say(format_args!("Aurora A/B: the update history is in history.new (it could not be renamed)"));
    }
}

fn delete(root: &mut Directory, name: &CStr16) {
    if let Ok(f) = root.open(name, FileMode::ReadWrite, FileAttribute::empty()) {
        if let Some(f) = f.into_regular_file() { let _ = f.delete(); }
    }
}

/// Writes `bytes` as the whole of a new file `name`: true only when all of it was written and flushed.
fn write_whole(root: &mut Directory, name: &CStr16, bytes: &[u8]) -> bool {
    delete(root, name);
    let Ok(f) = root.open(name, FileMode::CreateReadWrite, FileAttribute::empty()) else { return false };
    let Some(mut f) = f.into_regular_file() else { return false };
    f.write(bytes).is_ok() && f.flush().is_ok()
}

/// Gives file `from` the name `to` (in the same directory).
fn rename(root: &mut Directory, from: &CStr16, to: &CStr16) -> bool {
    let Ok(f) = root.open(from, FileMode::ReadWrite, FileAttribute::empty()) else { return false };
    let Some(mut f) = f.into_regular_file() else { return false };
    let Ok(info) = f.get_boxed_info::<FileInfo>() else { return false };
    let mut buf = vec![0u8; 256];
    let Ok(new) = FileInfo::new(&mut buf, info.file_size(), info.physical_size(), *info.create_time(), *info.last_access_time(), *info.modification_time(), info.attribute(), to) else { return false };
    f.set_info(new).is_ok() && f.flush().is_ok()
}

/// Like `note`, unless the newest line already says this (a refused image stays refused at every start).
fn note_once(args: core::fmt::Arguments<'_>) {
    let text = alloc::format!("{args}");
    let same = esp_root().ok().and_then(|mut r| read(&mut r, HISTORY, 8192).ok())
        .is_some_and(|old| old.split(|&b| b == b'\n').rfind(|l| !l.is_empty()).is_some_and(|l| l.ends_with(text.as_bytes())));
    if !same { note(format_args!("{text}")); }
}

/// Forgets the trial's secret and any proof: a trial gets one chance to prove itself.
fn forget_trial() {
    let _ = runtime::set_variable(NONCE_NAME, &VENDOR, State::attributes(), &[]);
    if let Ok(mut root) = esp_root() {
        if let Ok(f) = root.open(HEALTH, FileMode::ReadWrite, FileAttribute::empty()) {
            if let Some(f) = f.into_regular_file() { let _ = f.delete(); }
        }
    }
}

/// Arms automatic confirmation for the trial about to start: keeps a fresh secret where only boot services can
/// read it and hands it to the trial image in its load options. Without a secret the trial still runs.
fn arm_trial(child: Handle, tpm: &mut Floor) {
    forget_trial();
    let Some(mut n) = new_nonce(tpm) else {
        say(format_args!("Aurora A/B: no random source for the trial secret; the trial must be confirmed with C"));
        return;
    };
    if runtime::set_variable(NONCE_NAME, &VENDOR, State::attributes(), &n).is_err() {
        say(format_args!("Aurora A/B: could not keep the trial secret; the trial must be confirmed with C"));
        n.fill(0);
        return;
    }
    let mut opt = Vec::with_capacity(TRIAL_PREFIX.len() + 64);
    opt.extend_from_slice(TRIAL_PREFIX);
    for b in n { for d in [b >> 4, b & 15] { opt.push(if d < 10 { b'0' + d } else { b'a' + d - 10 }); } }
    n.fill(0);
    // The trial kernel reads and wipes the options before it leaves boot services; they must outlive this call.
    let opt = opt.leak();
    match boot::open_protocol_exclusive::<LoadedImage>(child) {
        Ok(mut li) => unsafe { li.set_load_options(opt.as_ptr(), opt.len() as u32); },
        Err(e) => say(format_args!("Aurora A/B: could not hand the trial its secret ({:?}); the trial must be confirmed with C", e.status())),
    }
}

/// True when the trial proved it ran healthily: its proof matches the secret kept for it.
fn healthy() -> bool {
    let mut n = [0u8; 32];
    let Ok((got, attr)) = runtime::get_variable(NONCE_NAME, &VENDOR, &mut n) else { return false };
    if got.len() != 32 || attr != State::attributes() { return false; }
    let want = aurora_crypto::sha256(&[b"aurora-trial-health-v1", &n]);
    n.fill(0);
    let Ok(mut root) = esp_root() else { return false };
    let Ok(proof) = read(&mut root, HEALTH, 32) else { return false };
    // Constant-time compare.
    proof.len() == 32 && proof.iter().zip(want.iter()).fold(0u8, |a, (x, y)| a | (x ^ y)) == 0
}

fn confirmation_requested() -> bool {
    say(format_args!("Aurora A/B: press C to confirm the previously tried image"));
    for _ in 0..30 {
        if system::with_stdin(|input| input.read_key().ok().flatten()).is_some_and(
            |key| matches!(key, Key::Printable(c) if matches!(u16::from(c), 67 | 99))) { return true; }
        boot::stall(100_000);
    }
    false
}

fn select(key: &[u8; 32]) -> EfiResult<()> {
    let mut tpm = Floor;
    let floor = tpm.current().inspect_err(|e| {
        say(format_args!("Aurora A/B: TPM floor unavailable: {e:?}"));
    })?;
    say(format_args!("Aurora A/B: TPM floor {floor}"));
    let saved = State::load()?;
    if let Some(s) = saved {
        if s.confirmed.generation > floor { return Err(Status::SECURITY_VIOLATION); }
        if s.confirming || (floor > s.confirmed.generation && s.attempted.is_some() && healthy()) {
            return recover_confirmation(s, floor, &mut tpm, key);
        }
    }
    let mut state = match saved {
        Some(s) if s.confirmed.generation == floor => s,
        _ => return recover_at_floor(floor, &mut tpm, key),
    };
    let other = state.active.other();
    // What was tried and did not prove itself is not taken again, also once it is gone from the slot.
    let mut stands = state.attempted.map_or(Other::Free, |a| Other::Refused(a.generation));
    let mut fell_back = false;
    match verified(other, key) {
        Ok((id, bytes)) if id.generation > floor && id.generation - floor <= SKIP_MAX => {
            let auto = state.attempted == Some(id) && healthy();
            if auto { say(format_args!("Aurora A/B: trial {other:?} generation {} proved healthy; confirming", id.generation)); }
            if state.attempted == Some(id) && (auto || confirmation_requested()) {
                // Firmware must authenticate the PE image before the floor moves.
                let child = prepare(bytes)?;
                // Persist exact authorization before the first irreversible counter increment.
                state.confirming = true;
                let result = state.save().and_then(|_| tpm.advance(floor, id.generation)).and_then(|_| {
                    State { active: other, confirmed: id, attempted: None, confirming: false }.save()
                });
                if let Err(e) = result {
                    let _ = boot::unload_image(child);
                    return Err(e);
                }
                forget_trial();
                say(format_args!("Aurora A/B: confirmed {other:?} generation {}", id.generation));
                note(format_args!("confirmed generation {} in slot {other:?} ({})", id.generation, if auto { "it proved its health" } else { "confirmed by hand" }));
                tell(other, id.generation, id.generation, false, Other::Free, false, key);
                return start(child);
            }
            // The trial had its one boot and did not prove itself: a proof written later must not count.
            if state.attempted == Some(id) {
                // The secret is still kept only on the first start after the trial: note the fall-back once.
                let mut n = [0u8; 32];
                let armed = runtime::get_variable(NONCE_NAME, &VENDOR, &mut n).is_ok_and(|(v, _)| v.len() == 32);
                n.fill(0);
                forget_trial();
                fell_back = armed;
                if armed {
                note(format_args!("generation {} in slot {other:?} did not prove its health; kept generation {} in slot {:?}",
                    id.generation, state.confirmed.generation, state.active));
                }
            }
            stands = Other::Refused(id.generation.max(state.attempted.map_or(0, |a| a.generation)));
            let fits = compatible(compat_of(state.active, key), compat_of(other, key));
            if let (Err(why), true) = (fits, state.attempted.is_none_or(|old| id.generation > old.generation)) {
                // Not tried at all: the trial would run on this system's volumes and programs.
                say(format_args!("Aurora A/B: inactive {other:?} generation {} refused: {why}", id.generation));
                note_once(format_args!("generation {} in slot {other:?} refused: {why}", id.generation));
            } else if state.attempted.is_none_or(|old| id.generation > old.generation) {
                match prepare(bytes) {
                    Ok(child) => {
                        state.attempted = Some(id);
                        if let Err(e) = tpm.lock(floor).and_then(|_| state.save()) {
                            let _ = boot::unload_image(child);
                            return Err(e);
                        }
                        arm_trial(child, &mut tpm);
                        tell(other, id.generation, floor, true, Other::Free, false, key);
                        say(format_args!("Aurora A/B: trial {other:?} generation {}", id.generation));
                        note(format_args!("trial of generation {} in slot {other:?} (confirmed: generation {} in slot {:?})",
                            id.generation, state.confirmed.generation, state.active));
                        let result = start(child);
                        forget_trial();
                        say(format_args!("Aurora A/B: trial returned {result:?}, trying confirmed slot"));
                        note(format_args!("trial of generation {} returned {result:?}; booting generation {}", id.generation, state.confirmed.generation));
                    }
                    Err(e) => {
                        say(format_args!("Aurora A/B: inactive {other:?} rejected by firmware: {e:?}"));
                        note_once(format_args!("generation {} in slot {other:?} rejected by firmware ({e:?})", id.generation));
                    }
                }
            }
        }
        Ok((id, _)) if id.generation > floor => say(format_args!("Aurora A/B: inactive {other:?} generation {} is more than {SKIP_MAX} ahead of the TPM floor", id.generation)),
        Err(e) if e != Status::NOT_FOUND => {
            say(format_args!("Aurora A/B: inactive {other:?} rejected: {e:?}"));
            // A good manifest beside an image that is not the one it names.
            if stands == Other::Free && slot_generation(other, key).is_some_and(|g| g > floor) { stands = Other::Damaged; }
        }
        _ => {}
    }
    boot_confirmed(state, &mut tpm, key, stands, fell_back)
}

/// The generation that a slot's signed manifest names, whatever lies beside it.
fn slot_generation(slot: Slot, key: &[u8; 32]) -> Option<u64> {
    let manifest = read(&mut esp_root().ok()?, slot.paths().1, MANIFEST_MAX).ok()?;
    verify_header(key, &manifest).ok().map(|h| h.0)
}

/// Continue only an explicitly authorized confirmation of the recorded digest.
/// With old selectors a valid retained health proof plus a counter already
/// advanced beyond the confirmed generation is evidence of that same trial.
fn recover_confirmation(mut old: State, floor: u64, tpm: &mut Floor, key: &[u8; 32]) -> EfiResult<()> {
    let id = old.attempted.ok_or(Status::SECURITY_VIOLATION)?;
    if !update::may_resume_confirmation(old.confirmed.generation, id.generation, floor, old.confirming, healthy()) {
        return Err(Status::SECURITY_VIOLATION);
    }
    let active = old.active.other();
    let (found, bytes) = verified(active, key)?;
    if found != id { return Err(Status::SECURITY_VIOLATION); }
    let child = prepare(bytes)?;
    old.confirming = true;
    let state = State { active, confirmed: id, attempted: None, confirming: false };
    let result = old.save().and_then(|_| {
        if floor == id.generation { tpm.lock(floor) } else { tpm.advance(floor, id.generation) }
    }).and_then(|_| state.save());
    if let Err(e) = result {
        let _ = boot::unload_image(child);
        return Err(e);
    }
    forget_trial();
    say(format_args!("Aurora A/B: recovered confirmed {active:?} at TPM floor {floor}{}", if floor == id.generation { "" } else { ", raised to its generation" }));
    note(format_args!("recovered generation {} in slot {active:?} (interrupted confirmation)", id.generation));
    tell(active, id.generation, id.generation, false, Other::Free, false, key);
    launch_confirmed(state, child)
}

fn recover_at_floor(floor: u64, tpm: &mut Floor, key: &[u8; 32]) -> EfiResult<()> {
    // Without exact prior authorization, a missing/stale UEFI record can be
    // recovered only from a unique signed identity at the TPM floor itself.
    // Never advance the TPM simply because a higher signed image is present.
    let mut found: Option<(State, Vec<u8>)> = None;
    for active in [Slot::A, Slot::B] {
        let Ok((confirmed, bytes)) = verified(active, key) else { continue };
        if confirmed.generation != floor { continue; }
        if let Some((s, _)) = &found {
            if s.confirmed != confirmed { return Err(Status::SECURITY_VIOLATION); }
            continue;
        }
        found = Some((State { active, confirmed, attempted: None, confirming: false }, bytes));
    }
    let (state, bytes) = found.ok_or(Status::SECURITY_VIOLATION)?;
    tpm.lock(floor)?;
    let child = prepare(bytes)?;
    if let Err(e) = state.save() {
        let _ = boot::unload_image(child);
        return Err(e);
    }
    forget_trial();
    say(format_args!("Aurora A/B: recovered confirmed {:?} at TPM floor {floor}", state.active));
    note(format_args!("recovered generation {floor} in slot {:?} (boot state missing or stale)", state.active));
    tell(state.active, floor, floor, false, Other::Free, false, key);
    launch_confirmed(state, child)
}

fn boot_confirmed(state: State, tpm: &mut Floor, key: &[u8; 32], other: Other, fell_back: bool) -> EfiResult<()> {
    let (id, bytes) = verified(state.active, key)?;
    if id != state.confirmed { return Err(Status::SECURITY_VIOLATION); }
    tpm.lock(id.generation)?;
    tell(state.active, id.generation, id.generation, false, other, fell_back, key);
    launch_confirmed(state, prepare(bytes)?)
}

fn launch_confirmed(state: State, child: Handle) -> EfiResult<()> {
    say(format_args!("Aurora A/B: booting confirmed {:?} generation {}", state.active, state.confirmed.generation));
    start(child)
}

fn secure_boot() -> bool {
    let matches = |name: &CStr16, expected| {
        let mut byte = [0; 1];
        runtime::get_variable(name, &runtime::VariableVendor::GLOBAL_VARIABLE, &mut byte)
            .is_ok_and(|(value, _)| value == [expected])
    };
    matches(cstr16!("SecureBoot"), 1) && matches(cstr16!("SetupMode"), 0)
}

fn trusted_key() -> Option<[u8; 32]> {
    let input = option_env!("AURORA_UPDATE_PUB_HEX")?.as_bytes();
    if input.len() != 64 { return None; }
    let nibble = |b| match b { b'0'..=b'9' => Some(b - b'0'), b'a'..=b'f' => Some(b - b'a' + 10), _ => None };
    let mut key = [0; 32];
    for (i, byte) in key.iter_mut().enumerate() {
        *byte = (nibble(input[i * 2])? << 4) | nibble(input[i * 2 + 1])?;
    }
    Some(key)
}

#[entry]
fn main() -> Status {
    if !secure_boot() {
        say(format_args!("Aurora A/B: Secure Boot in user mode is required"));
        return Status::SECURITY_VIOLATION;
    }
    let Some(key) = trusted_key() else {
        say(format_args!("Aurora A/B: no trusted update key built into selector"));
        return Status::SECURITY_VIOLATION;
    };
    match select(&key) {
        Ok(()) => Status::SUCCESS,
        Err(e) => { say(format_args!("Aurora A/B: boot refused: {e:?}")); e }
    }
}
