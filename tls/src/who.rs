//! Who the server is: checked against the trust store (`netproto::chain`), or against one certificate that is expected (a
//! printer signs its own). Either way it must prove, by a signature over this handshake, that the certificate is its own.
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use netproto::{chain, rsa, x509};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{CertificateError, DigitallySignedStruct, Error, SignatureScheme};
use sha2::{Digest, Sha256, Sha384, Sha512};

/// A certificate authority of the trust store, and the file it is in.
pub struct Authority { pub der: Vec<u8>, pub file: String }
impl AsRef<[u8]> for Authority { fn as_ref(&self) -> &[u8] { &self.der } }

/// Whom a connection is for.
#[derive(Clone)]
pub enum Who {
    /// Who the authorities say has this name (or address).
    Named(Arc<Vec<Authority>>),
    /// The one whose certificate has this SHA-256 fingerprint. `None`: whoever is there, only to ask what it is.
    Pinned(Option<[u8; 32]>),
}

/// What was found out about the server.
#[derive(Clone, Default)]
pub struct Seen {
    /// The fingerprint of its certificate, also when that was refused.
    pub print: Option<[u8; 32]>,
    /// The file of the authority that vouches for it.
    pub file: Option<String>,
    /// Why it was refused, for people to read ("its certificate …").
    pub why: Option<&'static str>,
    /// It proved that the certificate is its own.
    pub proved: bool,
}

pub(crate) struct Check { pub who: Who, pub host: String, pub seen: spin::Mutex<Seen> }
impl core::fmt::Debug for Check { fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result { f.write_str("Check") } }

const NOT_ITS_OWN: &str = "it did not prove that the certificate is its own";
/// What a server may sign the handshake with. TLS 1.3 takes the PKCS #1 ones (0x0401 …) for certificates only.
const SCHEMES: [SignatureScheme; 9] = [
    SignatureScheme::ECDSA_NISTP256_SHA256, SignatureScheme::ECDSA_NISTP384_SHA384, SignatureScheme::ED25519,
    SignatureScheme::RSA_PSS_SHA256, SignatureScheme::RSA_PSS_SHA384, SignatureScheme::RSA_PSS_SHA512,
    SignatureScheme::RSA_PKCS1_SHA256, SignatureScheme::RSA_PKCS1_SHA384, SignatureScheme::RSA_PKCS1_SHA512,
];

impl Check {
    fn no<T>(&self, why: &'static str, e: CertificateError) -> Result<T, Error> { self.seen.lock().why = Some(why); Err(e.into()) }
    fn signed(&self, old: bool, message: &[u8], cert: &CertificateDer<'_>, dss: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, Error> {
        let scheme = u16::from(dss.scheme);
        let good = match &self.who {
            Who::Named(_) => if old { chain::proved_12(cert, scheme, message, dss.signature()) } else { chain::proved(cert, scheme, message, dss.signature()) },
            // Printers' certificates have oddities that a check of the web's would refuse: only the key counts.
            Who::Pinned(_) => match own(cert, scheme, old, message, dss.signature()) { Some(good) => good, None => return self.no("it signed in a way this system does not check", CertificateError::BadSignature) },
        };
        if !good { return self.no(NOT_ITS_OWN, CertificateError::BadSignature); }
        self.seen.lock().proved = true;
        Ok(HandshakeSignatureValid::assertion())
    }
}

/// Checks a signature with the key in a certificate that nobody vouches for: P-256, or RSA of 2048 to 4096 bits. None: neither.
fn own(cert: &[u8], scheme: u16, old: bool, message: &[u8], sig: &[u8]) -> Option<bool> {
    use p256::ecdsa::{signature::hazmat::PrehashVerifier, Signature, VerifyingKey};
    if let Some(k) = x509::p256_key(cert) {
        let hash: Vec<u8> = match scheme { 0x0403 => Sha256::digest(message).to_vec(), 0x0503 if old => Sha384::digest(message).to_vec(), _ => return None };
        let (Ok(k), Ok(s)) = (VerifyingKey::from_sec1_bytes(&k), Signature::from_der(sig)) else { return Some(false) };
        return Some(k.verify_prehash(&hash, &s).is_ok());
    }
    let k: rsa::Key = x509::rsa_key(cert)?;
    Some(match scheme {
        0x0804 => k.verify_pss::<Sha256>(&Sha256::digest(message), sig),
        0x0805 => k.verify_pss::<Sha384>(&Sha384::digest(message), sig),
        0x0806 => k.verify_pss::<Sha512>(&Sha512::digest(message), sig),
        0x0401 if old => k.verify_pkcs1::<Sha256>(&Sha256::digest(message), sig),
        0x0501 if old => k.verify_pkcs1::<Sha384>(&Sha384::digest(message), sig),
        0x0601 if old => k.verify_pkcs1::<Sha512>(&Sha512::digest(message), sig),
        _ => return None,
    })
}

impl ServerCertVerifier for Check {
    fn verify_server_cert(&self, own: &CertificateDer<'_>, more: &[CertificateDer<'_>], _: &ServerName<'_>, _: &[u8], now: UnixTime) -> Result<ServerCertVerified, Error> {
        let print: [u8; 32] = Sha256::digest(own).into();
        self.seen.lock().print = Some(print);
        match &self.who {
            Who::Named(store) => {
                let shown: Vec<&[u8]> = core::iter::once(own).chain(more).map(|c| c.as_ref()).collect();
                match chain::check(store, &shown, &self.host, now.as_secs()) {
                    Ok(i) => self.seen.lock().file = Some(store[i].file.clone()),
                    Err(why) => return self.no(why, CertificateError::ApplicationVerificationFailure),
                }
            }
            Who::Pinned(pin) => {
                if pin.is_some_and(|p| p != print) { return self.no("its certificate is not the one trusted for it", CertificateError::ApplicationVerificationFailure); }
                if x509::p256_key(own).is_none() && x509::rsa_key(own).is_none() { return self.no("its certificate has a kind of key this system does not check", CertificateError::BadEncoding); }
            }
        }
        Ok(ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(&self, message: &[u8], cert: &CertificateDer<'_>, dss: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, Error> { self.signed(true, message, cert, dss) }
    fn verify_tls13_signature(&self, message: &[u8], cert: &CertificateDer<'_>, dss: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, Error> { self.signed(false, message, cert, dss) }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> { SCHEMES.to_vec() }
}
