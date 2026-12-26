//! The ciphers, hashes and key exchanges that `rustls` works with here: RustCrypto's and dalek's, in the form its
//! `CryptoProvider` asks for. Only what has no known weakness: key exchange with keys made for the one connection
//! (X25519, P-256, P-384) and ciphers that also prove that nothing was changed. No CBC, no RSA key exchange, no SHA-1.
use aead::{AeadInPlace, KeyInit};
use alloc::boxed::Box;
use alloc::vec::Vec;
use core::marker::PhantomData;
use p256::elliptic_curve::sec1::ToSec1Point;
use rustls::crypto::cipher::*;
use rustls::crypto::tls12::PrfUsingHmac;
use rustls::crypto::tls13::HkdfUsingHmac;
use rustls::crypto::{hash, hmac as mac, ActiveKeyExchange, CipherSuiteCommon, CryptoProvider, GetRandomFailed, KeyExchangeAlgorithm, KeyProvider, SecureRandom, SharedSecret, SupportedKxGroup, WebPkiSupportedAlgorithms};
use rustls::{CipherSuite, ConnectionTrafficSecrets, ContentType, Error, NamedGroup, ProtocolVersion, SignatureScheme, SupportedCipherSuite, Tls12CipherSuite, Tls13CipherSuite};
use sha2::digest::{Digest, OutputSizeUser};
use zeroize::Zeroizing;

// ---------------------------------------------------------------- hashes
struct Sha<H>(PhantomData<H>, hash::HashAlgorithm);
struct Hashing<H>(H);
impl<H: Digest + Clone + Send + Sync + 'static> hash::Hash for Sha<H> {
    fn start(&self) -> Box<dyn hash::Context> { Box::new(Hashing(H::new())) }
    fn hash(&self, data: &[u8]) -> hash::Output { hash::Output::new(&H::digest(data)) }
    fn output_len(&self) -> usize { <H as OutputSizeUser>::output_size() }
    fn algorithm(&self) -> hash::HashAlgorithm { self.1 }
}
impl<H: Digest + Clone + Send + Sync + 'static> hash::Context for Hashing<H> {
    fn fork_finish(&self) -> hash::Output { hash::Output::new(&self.0.clone().finalize()) }
    fn fork(&self) -> Box<dyn hash::Context> { Box::new(Hashing(self.0.clone())) }
    fn finish(self: Box<Self>) -> hash::Output { hash::Output::new(&self.0.finalize()) }
    fn update(&mut self, data: &[u8]) { self.0.update(data); }
}
static SHA256: Sha<sha2::Sha256> = Sha(PhantomData, hash::HashAlgorithm::SHA256);
static SHA384: Sha<sha2::Sha384> = Sha(PhantomData, hash::HashAlgorithm::SHA384);

macro_rules! hmac_with {
    ($name:ident, $key:ident, $hash:ty) => {
        struct $name;
        struct $key(hmac::Hmac<$hash>);
        impl mac::Hmac for $name {
            // (A key of any length is one.)
            fn with_key(&self, key: &[u8]) -> Box<dyn mac::Key> { Box::new($key(hmac::Mac::new_from_slice(key).unwrap_or_else(|_| unreachable!()))) }
            fn hash_output_len(&self) -> usize { <$hash as OutputSizeUser>::output_size() }
        }
        impl mac::Key for $key {
            fn sign_concat(&self, first: &[u8], middle: &[&[u8]], last: &[u8]) -> mac::Tag {
                use hmac::Mac;
                let mut m = self.0.clone();
                m.update(first);
                for d in middle { m.update(d); }
                m.update(last);
                mac::Tag::new(&m.finalize().into_bytes())
            }
            fn tag_len(&self) -> usize { <$hash as OutputSizeUser>::output_size() }
        }
    };
}
hmac_with!(Hmac256, Hmac256Key, sha2::Sha256);
hmac_with!(Hmac384, Hmac384Key, sha2::Sha384);

// ---------------------------------------------------------------- records
/// A cipher for records. All three here have a nonce of 12 bytes and a tag of 16.
struct Cipher<C>(PhantomData<C>, Kind);
#[derive(Clone, Copy, PartialEq)]
enum Kind { Aes128, Aes256, ChaCha }
const TAG: usize = 16;
/// What of the nonce AES-GCM sends along in TLS 1.2.
const SAID: usize = 8;
/// The longest a record's content may be.
const RECORD: usize = 1 << 14;

/// One direction of a connection. `said`: the nonce's last 8 bytes stand before each record (TLS 1.2 with AES-GCM).
struct One<C> { cipher: C, iv: Iv, said: bool }

impl<C> Cipher<C> {
    fn key_len(&self) -> usize { if self.1 == Kind::Aes128 { 16 } else { 32 } }
    fn secrets(&self, key: AeadKey, iv: Iv) -> ConnectionTrafficSecrets {
        match self.1 {
            Kind::Aes128 => ConnectionTrafficSecrets::Aes128Gcm { key, iv },
            Kind::Aes256 => ConnectionTrafficSecrets::Aes256Gcm { key, iv },
            Kind::ChaCha => ConnectionTrafficSecrets::Chacha20Poly1305 { key, iv },
        }
    }
}
/// The nonce the records count on from: what the keys gave, and with AES-GCM in TLS 1.2 the 8 bytes that are sent.
fn begin(fixed: &[u8], more: &[u8]) -> Iv {
    let mut iv = [0; NONCE_LEN];
    iv[..fixed.len()].copy_from_slice(fixed);
    iv[fixed.len()..].copy_from_slice(more);
    Iv::from(iv)
}
fn cipher<C: KeyInit>(key: &AeadKey) -> C { C::new_from_slice(key.as_ref()).unwrap_or_else(|_| unreachable!("a key of the wrong length")) }

impl<C: AeadInPlace + KeyInit + Send + Sync + 'static> Tls13AeadAlgorithm for Cipher<C> {
    fn encrypter(&self, key: AeadKey, iv: Iv) -> Box<dyn MessageEncrypter> { Box::new(In13(One { cipher: cipher::<C>(&key), iv, said: false })) }
    fn decrypter(&self, key: AeadKey, iv: Iv) -> Box<dyn MessageDecrypter> { Box::new(In13(One { cipher: cipher::<C>(&key), iv, said: false })) }
    fn key_len(&self) -> usize { Cipher::key_len(self) }
    fn extract_keys(&self, key: AeadKey, iv: Iv) -> Result<ConnectionTrafficSecrets, UnsupportedOperationError> { Ok(self.secrets(key, iv)) }
}
impl<C: AeadInPlace + KeyInit + Send + Sync + 'static> Tls12AeadAlgorithm for Cipher<C> {
    fn encrypter(&self, key: AeadKey, iv: &[u8], more: &[u8]) -> Box<dyn MessageEncrypter> { Box::new(In12(One { cipher: cipher::<C>(&key), iv: begin(iv, more), said: self.1 != Kind::ChaCha })) }
    fn decrypter(&self, key: AeadKey, iv: &[u8]) -> Box<dyn MessageDecrypter> {
        let said = self.1 != Kind::ChaCha;
        Box::new(In12(One { cipher: cipher::<C>(&key), iv: begin(iv, if said { &[0; SAID] } else { &[] }), said }))
    }
    fn key_block_shape(&self) -> KeyBlockShape {
        let (fixed_iv_len, explicit_nonce_len) = if self.1 == Kind::ChaCha { (NONCE_LEN, 0) } else { (NONCE_LEN - SAID, SAID) };
        KeyBlockShape { enc_key_len: Cipher::key_len(self), fixed_iv_len, explicit_nonce_len }
    }
    fn extract_keys(&self, key: AeadKey, iv: &[u8], more: &[u8]) -> Result<ConnectionTrafficSecrets, UnsupportedOperationError> { Ok(self.secrets(key, begin(iv, more))) }
}

struct In13<C>(One<C>);
impl<C: AeadInPlace + Send + Sync> MessageEncrypter for In13<C> {
    fn encrypt(&mut self, m: OutboundPlainMessage<'_>, seq: u64) -> Result<OutboundOpaqueMessage, Error> {
        let all = self.encrypted_payload_len(m.payload.len());
        let mut out = PrefixedPayload::with_capacity(all);
        out.extend_from_chunks(&m.payload);
        out.extend_from_slice(&m.typ.to_array());
        let tag = self.0.cipher.encrypt_in_place_detached(aead::Nonce::<C>::from_slice(&Nonce::new(&self.0.iv, seq).0), &make_tls13_aad(all), out.as_mut()).map_err(|_| Error::EncryptError)?;
        out.extend_from_slice(&tag);
        Ok(OutboundOpaqueMessage::new(ContentType::ApplicationData, ProtocolVersion::TLSv1_2, out))
    }
    fn encrypted_payload_len(&self, len: usize) -> usize { len + 1 + TAG }
}
impl<C: AeadInPlace + Send + Sync> MessageDecrypter for In13<C> {
    fn decrypt<'a>(&mut self, mut m: InboundOpaqueMessage<'a>, seq: u64) -> Result<InboundPlainMessage<'a>, Error> {
        let n = m.payload.len();
        self.0.open(&mut m.payload, 0, &Nonce::new(&self.0.iv, seq).0, &make_tls13_aad(n))?;
        m.into_tls13_unpadded_message()
    }
}

struct In12<C>(One<C>);
impl<C: AeadInPlace + Send + Sync> MessageEncrypter for In12<C> {
    fn encrypt(&mut self, m: OutboundPlainMessage<'_>, seq: u64) -> Result<OutboundOpaqueMessage, Error> {
        let (len, skip) = (m.payload.len(), if self.0.said { SAID } else { 0 });
        let mut out = PrefixedPayload::with_capacity(self.encrypted_payload_len(len));
        let nonce = Nonce::new(&self.0.iv, seq).0;
        out.extend_from_slice(&nonce[NONCE_LEN - skip..]);
        out.extend_from_chunks(&m.payload);
        let tag = self.0.cipher.encrypt_in_place_detached(aead::Nonce::<C>::from_slice(&nonce), &make_tls12_aad(seq, m.typ, m.version, len), &mut out.as_mut()[skip..]).map_err(|_| Error::EncryptError)?;
        out.extend_from_slice(&tag);
        Ok(OutboundOpaqueMessage::new(m.typ, m.version, out))
    }
    fn encrypted_payload_len(&self, len: usize) -> usize { len + TAG + if self.0.said { SAID } else { 0 } }
}
impl<C: AeadInPlace + Send + Sync> MessageDecrypter for In12<C> {
    fn decrypt<'a>(&mut self, mut m: InboundOpaqueMessage<'a>, seq: u64) -> Result<InboundPlainMessage<'a>, Error> {
        let skip = if self.0.said { SAID } else { 0 };
        let len = m.payload.len().checked_sub(skip + TAG).ok_or(Error::DecryptError)?;
        let mut nonce = if self.0.said { [0; NONCE_LEN] } else { Nonce::new(&self.0.iv, seq).0 };
        if self.0.said {
            nonce[..NONCE_LEN - SAID].copy_from_slice(&self.0.iv.as_ref()[..NONCE_LEN - SAID]);
            nonce[NONCE_LEN - SAID..].copy_from_slice(&m.payload[..SAID]);
        }
        let aad = make_tls12_aad(seq, m.typ, m.version, len);
        self.0.open(&mut m.payload, skip, &nonce, &aad)?;
        if len > RECORD { return Err(Error::PeerSentOversizedRecord); }
        Ok(m.into_plain_message())
    }
}

impl<C: AeadInPlace> One<C> {
    /// Opens the record in its place: `skip` bytes before it are no part of it, and then neither they nor the tag are left.
    fn open(&self, b: &mut BorrowedPayload<'_>, skip: usize, nonce: &[u8; NONCE_LEN], aad: &[u8]) -> Result<(), Error> {
        let len = b.len().checked_sub(skip + TAG).ok_or(Error::DecryptError)?;
        let (text, tag) = b[skip..].split_at_mut(len);
        self.cipher.decrypt_in_place_detached(aead::Nonce::<C>::from_slice(nonce), aad, text, aead::Tag::<C>::from_slice(tag)).map_err(|_| Error::DecryptError)?;
        b.copy_within(skip..skip + len, 0);
        b.truncate(len);
        Ok(())
    }
}

type Aes128 = aes_gcm::Aes128Gcm;
type Aes256 = aes_gcm::Aes256Gcm;
type ChaCha = chacha20poly1305::ChaCha20Poly1305;
static AES128: Cipher<Aes128> = Cipher(PhantomData, Kind::Aes128);
static AES256: Cipher<Aes256> = Cipher(PhantomData, Kind::Aes256);
static CHACHA: Cipher<ChaCha> = Cipher(PhantomData, Kind::ChaCha);

/// How many records one key may protect with AES-GCM (RFC 8446 §5.5); there is no such limit with ChaCha20.
const AES_LIMIT: u64 = 1 << 24;
macro_rules! in_13 {
    ($name:ident, $suite:ident, $hash:expr, $hmac:expr, $aead:expr, $most:expr) => {
        static $name: Tls13CipherSuite = Tls13CipherSuite {
            common: CipherSuiteCommon { suite: CipherSuite::$suite, hash_provider: $hash, confidentiality_limit: $most },
            hkdf_provider: &HkdfUsingHmac($hmac), aead_alg: $aead, quic: None,
        };
    };
}
macro_rules! in_12 {
    ($name:ident, $suite:ident, $hash:expr, $hmac:expr, $aead:expr, $most:expr, $sign:expr) => {
        static $name: Tls12CipherSuite = Tls12CipherSuite {
            common: CipherSuiteCommon { suite: CipherSuite::$suite, hash_provider: $hash, confidentiality_limit: $most },
            prf_provider: &PrfUsingHmac($hmac), kx: KeyExchangeAlgorithm::ECDHE, sign: $sign, aead_alg: $aead,
        };
    };
}
const EC: &[SignatureScheme] = &[SignatureScheme::ECDSA_NISTP256_SHA256, SignatureScheme::ECDSA_NISTP384_SHA384, SignatureScheme::ED25519];
const RSA: &[SignatureScheme] = &[SignatureScheme::RSA_PSS_SHA256, SignatureScheme::RSA_PSS_SHA384, SignatureScheme::RSA_PSS_SHA512,
    SignatureScheme::RSA_PKCS1_SHA256, SignatureScheme::RSA_PKCS1_SHA384, SignatureScheme::RSA_PKCS1_SHA512];
in_13!(A128_13, TLS13_AES_128_GCM_SHA256, &SHA256, &Hmac256, &AES128, AES_LIMIT);
in_13!(A256_13, TLS13_AES_256_GCM_SHA384, &SHA384, &Hmac384, &AES256, AES_LIMIT);
in_13!(CC_13, TLS13_CHACHA20_POLY1305_SHA256, &SHA256, &Hmac256, &CHACHA, u64::MAX);
in_12!(A128_EC, TLS_ECDHE_ECDSA_WITH_AES_128_GCM_SHA256, &SHA256, &Hmac256, &AES128, AES_LIMIT, EC);
in_12!(A256_EC, TLS_ECDHE_ECDSA_WITH_AES_256_GCM_SHA384, &SHA384, &Hmac384, &AES256, AES_LIMIT, EC);
in_12!(CC_EC, TLS_ECDHE_ECDSA_WITH_CHACHA20_POLY1305_SHA256, &SHA256, &Hmac256, &CHACHA, u64::MAX, EC);
in_12!(A128_RSA, TLS_ECDHE_RSA_WITH_AES_128_GCM_SHA256, &SHA256, &Hmac256, &AES128, AES_LIMIT, RSA);
in_12!(A256_RSA, TLS_ECDHE_RSA_WITH_AES_256_GCM_SHA384, &SHA384, &Hmac384, &AES256, AES_LIMIT, RSA);
in_12!(CC_RSA, TLS_ECDHE_RSA_WITH_CHACHA20_POLY1305_SHA256, &SHA256, &Hmac256, &CHACHA, u64::MAX, RSA);

/// What is offered, the first first. ChaCha20 leads: programs here have no AES instructions, and it is the faster one then.
static SUITES: [SupportedCipherSuite; 9] = [
    SupportedCipherSuite::Tls13(&CC_13), SupportedCipherSuite::Tls13(&A128_13), SupportedCipherSuite::Tls13(&A256_13),
    SupportedCipherSuite::Tls12(&CC_EC), SupportedCipherSuite::Tls12(&A128_EC), SupportedCipherSuite::Tls12(&A256_EC),
    SupportedCipherSuite::Tls12(&CC_RSA), SupportedCipherSuite::Tls12(&A128_RSA), SupportedCipherSuite::Tls12(&A256_RSA),
];

// ---------------------------------------------------------------- key exchange
/// A group keys are exchanged in, with where its randomness is from.
struct Group { name: NamedGroup, rng: &'static dyn SecureRandom }
impl core::fmt::Debug for Group { fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result { self.name.fmt(f) } }
/// The secret of this side, and what is sent to the other.
struct Mine { secret: Secret, public: Vec<u8>, name: NamedGroup }
enum Secret { X(x25519_dalek::StaticSecret), P256(p256::SecretKey), P384(p384::SecretKey) }

impl SupportedKxGroup for Group {
    fn start(&self) -> Result<Box<dyn ActiveKeyExchange>, Error> {
        let mut b = Zeroizing::new([0u8; 48]);
        // (Nearly every number is a secret on the curves: that it takes a second try is less likely than a broken processor.)
        for _ in 0..8 {
            self.rng.fill(&mut b[..])?;
            let (secret, public) = match self.name {
                NamedGroup::X25519 => {
                    let s = x25519_dalek::StaticSecret::from(<[u8; 32]>::try_from(&b[..32]).unwrap_or_default());
                    let p = x25519_dalek::PublicKey::from(&s).as_bytes().to_vec();
                    (Secret::X(s), p)
                }
                NamedGroup::secp256r1 => {
                    let Ok(s) = p256::SecretKey::from_slice(&b[..32]) else { continue };
                    let p = s.public_key().to_sec1_point(false).as_bytes().to_vec();
                    (Secret::P256(s), p)
                }
                _ => {
                    let Ok(s) = p384::SecretKey::from_slice(&b[..]) else { continue };
                    let p = s.public_key().to_sec1_point(false).as_bytes().to_vec();
                    (Secret::P384(s), p)
                }
            };
            return Ok(Box::new(Mine { secret, public, name: self.name }));
        }
        Err(GetRandomFailed.into())
    }
    fn name(&self) -> NamedGroup { self.name }
}
impl ActiveKeyExchange for Mine {
    fn complete(self: Box<Self>, theirs: &[u8]) -> Result<SharedSecret, Error> {
        let bad = || Error::PeerMisbehaved(rustls::PeerMisbehaved::InvalidKeyShare);
        // On the curves only the whole point is sent (RFC 8446 §4.2.8.2, RFC 8422 §5.4.1).
        let whole = |n: usize| if theirs.len() == n && theirs[0] == 4 { Ok(()) } else { Err(bad()) };
        match &self.secret {
            Secret::X(s) => {
                let s = s.diffie_hellman(&x25519_dalek::PublicKey::from(<[u8; 32]>::try_from(theirs).map_err(|_| bad())?));
                // (A point that makes every secret the same: RFC 7748 §6.1.)
                if !s.was_contributory() { return Err(bad()); }
                Ok(SharedSecret::from(&s.as_bytes()[..]))
            }
            Secret::P256(s) => { whole(65)?; let p = p256::PublicKey::from_sec1_bytes(theirs).map_err(|_| bad())?; Ok(SharedSecret::from(&p256::ecdh::diffie_hellman(s.to_nonzero_scalar(), p.as_affine()).raw_secret_bytes()[..])) }
            Secret::P384(s) => { whole(97)?; let p = p384::PublicKey::from_sec1_bytes(theirs).map_err(|_| bad())?; Ok(SharedSecret::from(&p384::ecdh::diffie_hellman(s.to_nonzero_scalar(), p.as_affine()).raw_secret_bytes()[..])) }
        }
    }
    fn pub_key(&self) -> &[u8] { &self.public }
    fn group(&self) -> NamedGroup { self.name }
}

/// This side has no certificate to show, so no key to load.
#[derive(Debug)]
struct NoKeys;
impl KeyProvider for NoKeys {
    fn load_private_key(&self, _: rustls::pki_types::PrivateKeyDer<'static>) -> Result<alloc::sync::Arc<dyn rustls::sign::SigningKey>, Error> { Err(Error::General(alloc::string::String::from("no keys here"))) }
}

/// All of it, with randomness from `rng`. The groups are made once for a program (`&'static`), as `rustls` wants them.
pub fn provider(rng: &'static dyn SecureRandom, groups: &'static [&'static dyn SupportedKxGroup]) -> CryptoProvider {
    CryptoProvider {
        cipher_suites: SUITES.to_vec(),
        kx_groups: groups.to_vec(),
        // The checks of certificates and signatures are `who`'s.
        signature_verification_algorithms: WebPkiSupportedAlgorithms { all: &[], mapping: &[] },
        secure_random: rng,
        key_provider: &NoKeys,
    }
}
/// The groups: X25519, P-256, P-384.
pub fn groups(rng: &'static dyn SecureRandom) -> &'static [&'static dyn SupportedKxGroup] {
    static ONCE: spin::Once<&'static [&'static dyn SupportedKxGroup]> = spin::Once::new();
    ONCE.call_once(|| {
        let all: Vec<&'static dyn SupportedKxGroup> = [NamedGroup::X25519, NamedGroup::secp256r1, NamedGroup::secp384r1].into_iter()
            .map(|name| &*Box::leak(Box::new(Group { name, rng })) as &'static dyn SupportedKxGroup).collect();
        Box::leak(all.into_boxed_slice())
    })
}
