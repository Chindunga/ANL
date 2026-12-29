//! Signed update manifests and one-attempt A/B boot policy.
//! The caller owns verified slot I/O, boot-health decisions and durable state.
//! No on-disk boot selector or enrolled release key is provided here.
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use sha2::{Digest, Sha256};

const DOMAIN: &[u8; 24] = b"Aurora EFI update v1\0\0\0\0";
/// Version 2 adds a compatibility record (`Compat`) after the image digest, under the same signature.
const DOMAIN2: &[u8; 24] = b"Aurora EFI update v2\0\0\0\0";
const BODY_LEN: usize = 72;
const BODY2_LEN: usize = BODY_LEN + 8;
pub const MANIFEST_LEN: usize = BODY_LEN + 64;
pub const MANIFEST2_LEN: usize = BODY2_LEN + 64;
/// The largest manifest of any version (read limit).
pub const MANIFEST_MAX: usize = MANIFEST2_LEN;

/// What a system image is compatible with, signed into its manifest: the console ABI it serves (installed
/// programs were built against an ABI 1.x) and the AuraFS on-disk format versions its kernel mounts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Compat { pub abi_major: u16, pub abi_minor: u16, pub fs_min: u16, pub fs_max: u16 }

impl Compat {
    fn put(self, b: &mut [u8]) {
        for (i, v) in [self.abi_major, self.abi_minor, self.fs_min, self.fs_max].into_iter().enumerate() {
            b[i * 2..i * 2 + 2].copy_from_slice(&v.to_le_bytes());
        }
    }
    fn get(b: &[u8]) -> Self {
        let v = |i: usize| u16::from_le_bytes([b[i * 2], b[i * 2 + 1]]);
        Self { abi_major: v(0), abi_minor: v(1), fs_min: v(2), fs_max: v(3) }
    }
}

/// Whether `new` may be tried in place of the confirmed system `old`. A trial runs on the confirmed system's
/// volumes and installed programs, and the confirmed system must still run after a fall-back, so the new
/// image must serve the same ABI major version and at least the same minor version, and mount every
/// AuraFS format version the confirmed one mounts. A manifest without a record (version 1) is not checked.
pub fn compatible(old: Option<Compat>, new: Option<Compat>) -> Result<(), &'static str> {
    let (Some(o), Some(n)) = (old, new) else { return Ok(()) };
    if n.fs_min > n.fs_max { return Err("its compatibility record is malformed"); }
    if n.abi_major != o.abi_major { return Err("it serves another major ABI version than the installed programs use"); }
    if n.abi_minor < o.abi_minor { return Err("it serves an older ABI than the installed programs may use"); }
    if n.fs_min > o.fs_min || n.fs_max < o.fs_max { return Err("it cannot mount every volume format the current system uses"); }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error { Format, Signature, Payload, Downgrade, Busy, NotTrial }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Verified {
    generation: u64,
    digest: [u8; 32],
    compat: Option<Compat>,
}
impl Verified {
    pub fn generation(self) -> u64 { self.generation }
    pub fn digest(self) -> [u8; 32] { self.digest }
    /// The compatibility record, for a version-2 manifest.
    pub fn compat(self) -> Option<Compat> { self.compat }
}

/// Signs exact EFI payload bytes with a dedicated update key.
pub fn sign_manifest(seed: &[u8; 32], generation: u64, image: &[u8]) -> Result<[u8; MANIFEST_LEN], Error> {
    if generation == 0 || image.is_empty() { return Err(Error::Format); }
    let mut buf = [0; MANIFEST_LEN];
    buf[..24].copy_from_slice(DOMAIN);
    buf[24..32].copy_from_slice(&generation.to_le_bytes());
    buf[32..40].copy_from_slice(&(image.len() as u64).to_le_bytes());
    buf[40..BODY_LEN].copy_from_slice(&Sha256::digest(image));
    let signature = SigningKey::from_bytes(seed).sign(&buf[..BODY_LEN]);
    buf[BODY_LEN..].copy_from_slice(&signature.to_bytes());
    Ok(buf)
}

/// Like `sign_manifest`, with a compatibility record (a version-2 manifest).
pub fn sign_manifest_v2(seed: &[u8; 32], generation: u64, image: &[u8], compat: Compat) -> Result<[u8; MANIFEST2_LEN], Error> {
    if generation == 0 || image.is_empty() || compat.fs_min > compat.fs_max { return Err(Error::Format); }
    let mut buf = [0; MANIFEST2_LEN];
    buf[..24].copy_from_slice(DOMAIN2);
    buf[24..32].copy_from_slice(&generation.to_le_bytes());
    buf[32..40].copy_from_slice(&(image.len() as u64).to_le_bytes());
    buf[40..BODY_LEN].copy_from_slice(&Sha256::digest(image));
    compat.put(&mut buf[BODY_LEN..BODY2_LEN]);
    let signature = SigningKey::from_bytes(seed).sign(&buf[..BODY2_LEN]);
    buf[BODY2_LEN..].copy_from_slice(&signature.to_bytes());
    Ok(buf)
}

/// What a manifest says, whoever wrote it: the generation, and the image's size, digest and compatibility record.
/// Nothing of it is to be believed before [`verify_header`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Header { pub generation: u64, pub size: u64, pub digest: [u8; 32], pub compat: Option<Compat> }

pub fn read_header(manifest: &[u8]) -> Result<Header, Error> {
    let compat = match manifest.get(..24) {
        Some(d) if d == DOMAIN && manifest.len() == MANIFEST_LEN => None,
        Some(d) if d == DOMAIN2 && manifest.len() == MANIFEST2_LEN => Some(Compat::get(&manifest[BODY_LEN..BODY2_LEN])),
        _ => return Err(Error::Format),
    };
    let n = |at: usize| u64::from_le_bytes(manifest[at..at + 8].try_into().unwrap());
    let h = Header { generation: n(24), size: n(32), digest: manifest[40..BODY_LEN].try_into().unwrap(), compat };
    if h.generation == 0 || h.size == 0 || compat.is_some_and(|c| c.fs_min > c.fs_max) { return Err(Error::Format); }
    Ok(h)
}

/// Checks a manifest's form and signature only (not the image): its generation and compatibility record.
pub fn verify_header(key: &[u8; 32], manifest: &[u8]) -> Result<(u64, Option<Compat>), Error> {
    let h = read_header(manifest)?;
    let body = manifest.len() - 64;
    let vk = VerifyingKey::from_bytes(key).map_err(|_| Error::Signature)?;
    let signature = Signature::from_bytes(manifest[body..].try_into().unwrap());
    vk.verify_strict(&manifest[..body], &signature).map_err(|_| Error::Signature)?;
    Ok((h.generation, h.compat))
}

/// How many generations an update may pass over. The TPM's counter goes up one by one, and each step is a write to its memory.
pub const SKIP_MAX: u64 = 64;

/// A partially advanced counter authorizes finishing only the exact earlier
/// confirmation, not choosing an arbitrary signed image above the counter.
/// A legacy selector can lack the intent bit, so a remaining valid trial
/// proof is sufficient only once the counter has actually moved.
pub fn may_resume_confirmation(old: u64, target: u64, floor: u64, intent: bool, healthy_proof: bool) -> bool {
    target > old && target - old <= SKIP_MAX && (old..=target).contains(&floor)
        && (intent || (floor > old && healthy_proof))
}

/// What the boot selector tells the system it starts (a UEFI variable that only boot services can read, and that is
/// gone when the machine is switched off): which slot this is, whether it is on trial, and what became of the other one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BootInfo {
    pub slot: Slot,
    pub trial: bool,
    /// What runs, and the generation below which nothing starts.
    pub generation: u64,
    pub floor: u64,
    pub other: Other,
    /// This is the first start after a trial that did not prove itself.
    pub fell_back: bool,
    /// The key that signs system images.
    pub key: [u8; 32],
}

/// The slot that does not run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Other {
    /// Nothing there that could start, now or later: it is free.
    Free,
    /// This generation was tried and did not prove itself, or is refused; not to be fetched again.
    Refused(u64),
    /// What the manifest there names is not what lies beside it: it may be fetched again.
    Damaged,
}

impl BootInfo {
    pub const LEN: usize = 72;
    const MAGIC: &[u8; 8] = b"AURABIN1";

    pub fn bytes(&self) -> [u8; Self::LEN] {
        let (what, other) = match self.other { Other::Free => (0, 0), Other::Refused(g) => (1, g), Other::Damaged => (2, 0) };
        let mut b = [0; Self::LEN];
        b[..8].copy_from_slice(Self::MAGIC);
        b[8..12].copy_from_slice(&[u8::from(self.slot == Slot::B), u8::from(self.trial), what, u8::from(self.fell_back)]);
        b[16..24].copy_from_slice(&self.generation.to_le_bytes());
        b[24..32].copy_from_slice(&self.floor.to_le_bytes());
        b[32..40].copy_from_slice(&other.to_le_bytes());
        b[40..].copy_from_slice(&self.key);
        b
    }

    pub fn read(b: &[u8]) -> Option<BootInfo> {
        if b.len() != Self::LEN || &b[..8] != Self::MAGIC || b[12..16] != [0; 4] || b[8] > 1 || b[9] > 1 || b[11] > 1 { return None; }
        let n = |at: usize| u64::from_le_bytes(b[at..at + 8].try_into().unwrap());
        let other = match b[10] { 0 => Other::Free, 1 => Other::Refused(n(32)), 2 => Other::Damaged, _ => return None };
        if n(16) == 0 || n(24) == 0 { return None; }
        Some(BootInfo { slot: if b[8] == 1 { Slot::B } else { Slot::A }, trial: b[9] == 1, generation: n(16), floor: n(24), other, fell_back: b[11] == 1, key: b[40..].try_into().unwrap() })
    }

    /// The last generation that was here in any way, and the last one that may follow.
    pub fn reach(&self) -> (u64, u64) {
        let had = match self.other { Other::Refused(g) => g.max(self.generation), _ => self.generation };
        (had.max(self.floor), self.floor.saturating_add(SKIP_MAX))
    }
}

/// The trusted public key must be configured separately from the update. Takes version 1 and 2 manifests.
pub fn verify_manifest(key: &[u8; 32], manifest: &[u8], image: &[u8]) -> Result<Verified, Error> {
    verify_header(key, manifest)?;
    let h = read_header(manifest)?;
    if image.len() as u64 != h.size { return Err(Error::Payload); }
    if <[u8; 32]>::from(Sha256::digest(image)) != h.digest { return Err(Error::Payload); }
    Ok(Verified { generation: h.generation, digest: h.digest, compat: h.compat })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Slot { A, B }
impl Slot {
    pub fn other(self) -> Self { match self { Self::A => Self::B, Self::B => Self::A } }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Boot {
    pub slot: Slot,
    pub image: Verified,
    pub trial: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Policy {
    confirmed: Boot,
    trial: Option<(Verified, bool)>,
}
impl Policy {
    pub fn new(slot: Slot, confirmed: Verified) -> Self {
        Self { confirmed: Boot { slot, image: confirmed, trial: false }, trial: None }
    }

    /// Stage a verified candidate for the inactive slot only. Do not replace
    /// the confirmed slot. A fresh policy must never be reconstructed from
    /// the candidate alone on startup.
    pub fn stage(&mut self, candidate: Verified) -> Result<Slot, Error> {
        if self.trial.is_some() { return Err(Error::Busy); }
        if candidate.generation <= self.confirmed.image.generation { return Err(Error::Downgrade); }
        self.trial = Some((candidate, false));
        Ok(self.confirmed.slot.other())
    }

    /// Changes state first: the caller must durably record it before booting
    /// the chosen image, and must reverify the exact bytes in the named slot.
    pub fn select(&mut self) -> Boot {
        match self.trial {
            Some((image, false)) => {
                self.trial = Some((image, true));
                Boot { slot: self.confirmed.slot.other(), image, trial: true }
            }
            _ => {
                self.trial = None;
                self.confirmed
            }
        }
    }

    /// Only call after confirming boot health and identity; persist the new
    /// confirmed state before acknowledging successful activation.
    pub fn confirm(&mut self, boot: Boot) -> Result<(), Error> {
        if !boot.trial || boot.slot != self.confirmed.slot.other() || self.trial != Some((boot.image, true)) {
            return Err(Error::NotTrial);
        }
        self.confirmed = Boot { trial: false, ..boot };
        self.trial = None;
        Ok(())
    }
}

/// Continuous, sampled health of a trial boot. A daemon restart, missing daemon, clock
/// reversal or missed observation resets the window. PIDs are identities, not names.
pub struct HealthWindow {
    last: Option<([u32; 3], u64, u64)>,
}
impl HealthWindow {
    pub const fn new() -> Self { Self { last: None } }

    /// Returns true only after the same three live processes have been observed for
    /// the whole interval, with no gap exceeding `max_gap_ms`.
    pub fn observe(&mut self, now: u64, pids: Option<[u32; 3]>, required_ms: u64, max_gap_ms: u64) -> bool {
        let Some(pids) = pids else { self.last = None; return false };
        let since = match self.last {
            Some((old, since, prev)) if old == pids && now >= prev && now - prev <= max_gap_ms => since,
            _ => now,
        };
        self.last = Some((pids, since, now));
        now - since >= required_ms
    }
}
impl Default for HealthWindow { fn default() -> Self { Self::new() } }

#[cfg(test)]
mod tests {
    use super::*;
    const SEED: [u8; 32] = [13; 32];

    #[test]
    fn unfinished_confirmation_requires_exact_prior_authorization() {
        assert!(may_resume_confirmation(9, 12, 9, true, false));
        assert!(may_resume_confirmation(9, 12, 11, true, false));
        assert!(may_resume_confirmation(9, 12, 12, true, false));
        assert!(may_resume_confirmation(9, 12, 11, false, true)); // legacy proof
        assert!(!may_resume_confirmation(9, 12, 9, false, true));
        assert!(!may_resume_confirmation(9, 12, 11, false, false));
        assert!(!may_resume_confirmation(9, 12, 8, true, true));
        assert!(!may_resume_confirmation(9, 12, 13, true, true));
        assert!(!may_resume_confirmation(9, 74, 10, true, true));
        assert!(!may_resume_confirmation(9, 8, 9, true, true));
    }

    #[test]
    fn trial_requires_continuous_daemon_health() {
        let mut w = HealthWindow::new();
        let p = Some([1, 2, 3]);
        let changed = Some([1, 2, 4]);
        assert!(!w.observe(5_000, p, 30_000, 5_000));
        for t in (10_000..35_000).step_by(5_000) { assert!(!w.observe(t, p, 30_000, 5_000)); }
        assert!(w.observe(35_000, p, 30_000, 5_000));
        assert!(!w.observe(35_001, changed, 30_000, 5_000));
        assert!(!w.observe(36_000, None, 30_000, 5_000));
        assert!(!w.observe(70_000, changed, 30_000, 5_000));
        assert!(!w.observe(110_000, changed, 30_000, 5_000));
        assert!(!w.observe(90_000, changed, 30_000, 5_000));
        for t in (95_000..120_000).step_by(5_000) { assert!(!w.observe(t, changed, 30_000, 5_000)); }
        assert!(w.observe(120_000, changed, 30_000, 5_000));
    }



    fn fixture(version: u64) -> Verified {
        let image = version.to_le_bytes();
        let key = crate::sign::public_of(&SEED);
        verify_manifest(&key, &sign_manifest(&SEED, version, &image).unwrap(), &image).unwrap()
    }

    #[test]
    fn what_the_selector_says_comes_out_as_it_went_in() {
        let i = BootInfo { slot: Slot::B, trial: true, generation: 7, floor: 6, other: Other::Refused(9), fell_back: false, key: [3; 32] };
        for i in [i, BootInfo { slot: Slot::A, trial: false, other: Other::Free, fell_back: true, ..i }, BootInfo { other: Other::Damaged, ..i }] { assert_eq!(BootInfo::read(&i.bytes()), Some(i)); }
        assert_eq!(i.reach(), (9, 70));
        assert_eq!(BootInfo { other: Other::Damaged, ..i }.reach(), (7, 70));
        let good = i.bytes();
        for (at, v) in [(0, 0), (8, 2), (9, 2), (10, 3), (11, 2), (12, 1), (16, 0), (24, 0)] { let mut b = good; b[at] = v; assert_eq!(BootInfo::read(&b), None, "{at}"); }
        assert_eq!(BootInfo::read(&good[..71]), None);
    }

    #[test]
    fn binds_generation_payload_and_trusted_key() {
        let key = crate::sign::public_of(&SEED);
        let mut manifest = sign_manifest(&SEED, 5, b"efi").unwrap();
        assert_eq!(verify_manifest(&key, &manifest, b"efi").unwrap().generation(), 5);
        assert_eq!(verify_manifest(&key, &manifest[..MANIFEST_LEN - 1], b"efi"), Err(Error::Format));
        assert_eq!(verify_manifest(&crate::sign::public_of(&[42; 32]), &manifest, b"efi"), Err(Error::Signature));
        assert_eq!(verify_manifest(&key, &manifest, b"bad"), Err(Error::Payload));
        manifest[24] ^= 1;
        assert_eq!(verify_manifest(&key, &manifest, b"efi"), Err(Error::Signature));
    }

    #[test]
    fn version_2_signs_the_compatibility_record() {
        let key = crate::sign::public_of(&SEED);
        let c = Compat { abi_major: 1, abi_minor: 25, fs_min: 1, fs_max: 4 };
        let mut m = sign_manifest_v2(&SEED, 7, b"efi", c).unwrap();
        let v = verify_manifest(&key, &m, b"efi").unwrap();
        assert_eq!((v.generation(), v.compat()), (7, Some(c)));
        assert_eq!(verify_header(&key, &m), Ok((7, Some(c))));
        assert_eq!(verify_manifest(&key, &m[..MANIFEST_LEN], b"efi"), Err(Error::Format));
        m[BODY_LEN + 2] ^= 1; // the record is under the signature
        assert_eq!(verify_manifest(&key, &m, b"efi"), Err(Error::Signature));
        assert_eq!(sign_manifest_v2(&SEED, 7, b"efi", Compat { fs_min: 5, ..c }), Err(Error::Format));
        // Version 1 still verifies, without a record.
        assert_eq!(verify_manifest(&key, &sign_manifest(&SEED, 7, b"efi").unwrap(), b"efi").unwrap().compat(), None);
    }

    #[test]
    fn trials_must_keep_the_abi_and_volume_formats() {
        let old = Compat { abi_major: 1, abi_minor: 25, fs_min: 1, fs_max: 4 };
        assert_eq!(compatible(Some(old), Some(Compat { abi_minor: 26, fs_max: 5, ..old })), Ok(()));
        assert_eq!(compatible(Some(old), Some(old)), Ok(()));
        assert!(compatible(Some(old), Some(Compat { abi_major: 2, ..old })).is_err());
        assert!(compatible(Some(old), Some(Compat { abi_minor: 24, ..old })).is_err());
        assert!(compatible(Some(old), Some(Compat { fs_max: 3, ..old })).is_err());
        assert!(compatible(Some(old), Some(Compat { fs_min: 2, ..old })).is_err());
        assert_eq!(compatible(None, Some(old)), Ok(()));
        assert_eq!(compatible(Some(old), None), Ok(()));
    }

    #[test]
    fn an_unconfirmed_trial_falls_back_after_restart() {
        let old = fixture(4);
        let mut policy = Policy::new(Slot::A, old);
        assert_eq!(policy.stage(fixture(3)), Err(Error::Downgrade));
        assert_eq!(policy.stage(fixture(5)), Ok(Slot::B));
        assert_eq!(policy.stage(fixture(6)), Err(Error::Busy));
        let trial = policy.select();
        assert!(trial.trial);
        let mut restarted = policy;
        assert_eq!(restarted.select(), Boot { slot: Slot::A, image: old, trial: false });
        assert_eq!(restarted.confirm(trial), Err(Error::NotTrial));
    }

    #[test]
    fn only_the_matching_trial_can_advance_the_version_floor() {
        let mut policy = Policy::new(Slot::A, fixture(4));
        let new = fixture(5);
        policy.stage(new).unwrap();
        let forged = Boot { slot: Slot::B, image: new, trial: true };
        assert_eq!(policy.confirm(forged), Err(Error::NotTrial));
        let boot = policy.select();
        assert_eq!(policy.confirm(Boot { image: fixture(6), ..boot }), Err(Error::NotTrial));
        policy.confirm(boot).unwrap();
        assert_eq!(policy.select(), Boot { trial: false, ..boot });
        assert_eq!(policy.stage(new), Err(Error::Downgrade));
        assert_eq!(policy.stage(fixture(4)), Err(Error::Downgrade));
        assert_eq!(policy.stage(fixture(6)), Ok(Slot::A));
    }
}
