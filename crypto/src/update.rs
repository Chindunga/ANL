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

/// Checks a manifest's form and signature only (not the image): its generation and compatibility record.
pub fn verify_header(key: &[u8; 32], manifest: &[u8]) -> Result<(u64, Option<Compat>), Error> {
    let body = match manifest.get(..24) {
        Some(d) if d == DOMAIN && manifest.len() == MANIFEST_LEN => BODY_LEN,
        Some(d) if d == DOMAIN2 && manifest.len() == MANIFEST2_LEN => BODY2_LEN,
        _ => return Err(Error::Format),
    };
    let generation = u64::from_le_bytes(manifest[24..32].try_into().unwrap());
    let expected_len = u64::from_le_bytes(manifest[32..40].try_into().unwrap());
    if generation == 0 || expected_len == 0 { return Err(Error::Format); }
    let vk = VerifyingKey::from_bytes(key).map_err(|_| Error::Signature)?;
    let signature = Signature::from_bytes(manifest[body..].try_into().unwrap());
    vk.verify_strict(&manifest[..body], &signature).map_err(|_| Error::Signature)?;
    let compat = (body == BODY2_LEN).then(|| Compat::get(&manifest[BODY_LEN..BODY2_LEN]));
    if compat.is_some_and(|c| c.fs_min > c.fs_max) { return Err(Error::Format); }
    Ok((generation, compat))
}

/// The trusted public key must be configured separately from the update. Takes version 1 and 2 manifests.
pub fn verify_manifest(key: &[u8; 32], manifest: &[u8], image: &[u8]) -> Result<Verified, Error> {
    let (generation, compat) = verify_header(key, manifest)?;
    let expected_len = u64::from_le_bytes(manifest[32..40].try_into().unwrap());
    if image.len() as u64 != expected_len { return Err(Error::Payload); }
    let digest: [u8; 32] = Sha256::digest(image).into();
    if digest[..] != manifest[40..BODY_LEN] {
        return Err(Error::Payload);
    }
    Ok(Verified { generation, digest, compat })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Slot { A, B }
impl Slot {
    fn other(self) -> Self { match self { Self::A => Self::B, Self::B => Self::A } }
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

#[cfg(test)]
mod tests {
    use super::*;
    const SEED: [u8; 32] = [13; 32];

    fn fixture(version: u64) -> Verified {
        let image = version.to_le_bytes();
        let key = crate::sign::public_of(&SEED);
        verify_manifest(&key, &sign_manifest(&SEED, version, &image).unwrap(), &image).unwrap()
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
