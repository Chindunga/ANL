# RSA test data (test use only)

Made with OpenSSL (the 2049-bit key with Python's `cryptography`) for `netproto::rsa`. Keys of 2048, 2049, 3072 and 4096 bits: `rsa<bits>.der` is a self-signed
certificate and `rsa<bits>.sig` a PSS signature over the 15 bytes `what was signed`, with SHA-256, SHA-384, SHA-512 and
SHA-256. `rsa2048-pkcs1.sig` (PKCS #1 v1.5) and `rsa2048-salt20.sig` (a 20-byte salt) must be refused. The 2048-bit key
is `scripts/testdata/tls/printer-rsa.key`; the others were not kept.

# Certificate chains (`chain/`, test use only)

Made by `chain/make.py` (Python with `cryptography`) for `netproto::chain` and the fuzz target `certs`: authorities, the
servers under them as the web has them, and certificates that are wrong in one way each. The `.sig` files are signatures
over a TLS handshake. No key was kept.
