use super::*;
use std::time::Instant;

#[test]
fn rng_distinct_and_aead_roundtrip() {
    let a = rng::bytes::<32>(); let b = rng::bytes::<32>();
    assert_ne!(a, b);
    let k = rng::bytes::<32>();
    let blob = aead::seal(&k, b"ino 7", b"secret notes");
    assert_eq!(blob.len(), 12 + aead::OVERHEAD);
    assert_eq!(aead::open(&k, b"ino 7", &blob).unwrap(), b"secret notes");
    assert!(aead::open(&k, b"ino 8", &blob).is_none(), "aad binds the blob");
    let mut t = blob.clone(); t[30] ^= 1;
    assert!(aead::open(&k, b"ino 7", &t).is_none(), "tamper detected");
    assert_ne!(aead::seal(&k, b"", b"x")[..24], aead::seal(&k, b"", b"x")[..24], "fresh nonces");
}

#[test]
fn argon2id_known_answer_and_cost() {
    // RFC 9106 style check: same inputs, same output; different salt, different output.
    let c = kdf::Cost { m_kib: 64, t: 1, p: 1 };
    let a = kdf::argon2id(b"1111", b"0123456789abcdef", c).unwrap();
    assert_eq!(a, kdf::argon2id(b"1111", b"0123456789abcdef", c).unwrap());
    assert_ne!(a, kdf::argon2id(b"1111", b"0123456789abcdeX", c).unwrap());
    // Known answer from the reference C implementation (argon2-cffi):
    // argon2id(password="password", salt="somesalt", t=1, m=64 KiB, p=1, 32 bytes).
    let r = kdf::argon2id(b"password", b"somesalt", c).unwrap();
    assert_eq!(hex(&r), "729c7a54441bc13559bdca71348c4e554599e719c08a952601ed5c83618c1bbd");
    let t = Instant::now();
    kdf::argon2id(b"1111", b"0123456789abcdef", kdf::DEFAULT).unwrap();
    std::println!("argon2id default cost on host: {:?}", t.elapsed());
    assert!(!kdf::sane(kdf::Cost { m_kib: 4 << 20, t: 2, p: 1 }));
}

#[test]
fn sealbox_and_signatures() {
    let s = sealbox::new_secret();
    let p = sealbox::public_of(&s);
    let b = sealbox::seal(&p, b"uid 1000", b"file key");
    assert_eq!(sealbox::open(&s, b"uid 1000", &b).unwrap(), b"file key");
    assert!(sealbox::open(&sealbox::new_secret(), b"uid 1000", &b).is_none());
    let seed = rng::bytes::<32>();
    let pk = sign::public_of(&seed);
    let f = sign::sign_program(&seed, "hello", b"\x7fELF...");
    assert_eq!(sign::verify_program(&pk, "hello", &f), (sign::Check::Valid, &b"\x7fELF..."[..]));
    assert_eq!(sign::verify_program(&pk, "evil", &f).0, sign::Check::Invalid, "name is signed");
    let mut t = f.clone(); t[1] ^= 1;
    assert_eq!(sign::verify_program(&pk, "hello", &t).0, sign::Check::Invalid);
    assert_eq!(sign::verify_program(&pk, "hello", b"\x7fELF").0, sign::Check::Unsigned);
}
