//! A Wi-Fi (IEEE 802.11) station for AuroraOS: what `netd` runs to find networks, join them and carry its traffic
//! over them. It knows nothing of radios: it takes and gives MPDUs (802.11 frames without the FCS), and a driver
//! or a simulated medium carries them.
//!
//! * [`frame`]: MAC headers, management frames and their information elements, data frames with LLC/SNAP.
//! * [`keys`]: the WPA2-PSK key hierarchy (PBKDF2 passphrase to PMK, PRF to PTK), the EAPOL-Key MIC and AES key
//!   wrap, and CCMP (AES-CCM) for data frames, with replay counters.
//! * [`eapol`]: EAPOL-Key frames of the 4-way handshake and the GTK key data element.
//! * [`sta`]: the station: scanning, open-system authentication, association, the 4-way handshake as
//!   supplicant, then data. Timeouts and retries are driven by `tick`.
//!
//! Checked against the standard's test vectors (802.11 Annex J: PSK, PRF and CCMP; RFC 3394 key wrap), against
//! an authenticator in the tests here, and in QEMU against an access point written independently in Python
//! (`scripts/wifiap.py`).
#![no_std]
extern crate alloc;

pub mod frame;
pub mod keys;
pub mod eapol;
pub mod sae;
pub mod sta;

#[cfg(test)]
mod tests;
