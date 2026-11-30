//! Signed update manifests and one-attempt A/B boot policy.
//! The caller owns verified slot I/O, boot-health decisions and durable state.
//! No on-disk boot selector or enrolled release key is provided here.
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use sha2::{Digest, Sha256};

const DOMAIN: &[u8; 24] = b"Aurora EFI update v1\0\0\0\0";
const BODY_LEN: usize = 72;
pub const MANIFEST_LEN: usize = BODY_LEN + 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error { Format, Signature, Payload, Downgrade, Busy, NotTrial }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Verified {
    generation: u64,
    digest: [u8; 32],
}
impl Verified {
    pub fn generation(self) -> u64 { self.generation }
    pub fn digest(self) -> [u8; 32] { self.digest }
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

/// The trusted public key must be configured separately from the update.
pub fn verify_manifest(key: &[u8; 32], manifest: &[u8], image: &[u8]) -> Result<Verified, Error> {
    if manifest.len() != MANIFEST_LEN || &manifest[..24] != DOMAIN { return Err(Error::Format); }
    let generation = u64::from_le_bytes(manifest[24..32].try_into().unwrap());
    let expected_len = u64::from_le_bytes(manifest[32..40].try_into().unwrap());
    if generation == 0 || expected_len == 0 { return Err(Error::Format); }
    let vk = VerifyingKey::from_bytes(key).map_err(|_| Error::Signature)?;
    let signature = Signature::from_bytes(manifest[BODY_LEN..].try_into().unwrap());
    vk.verify_strict(&manifest[..BODY_LEN], &signature).map_err(|_| Error::Signature)?;
    if image.len() as u64 != expected_len { return Err(Error::Payload); }
    let digest: [u8; 32] = Sha256::digest(image).into();
    if digest[..] != manifest[40..BODY_LEN] {
        return Err(Error::Payload);
    }
    Ok(Verified { generation, digest })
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
