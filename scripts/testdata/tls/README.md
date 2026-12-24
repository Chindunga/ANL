# TLS test certificates (test use only)

- `test-ca.pem` / `test-ca.der`: a P-256 certificate authority made for the QEMU test suite. Its private key was
  deleted after it signed `server.pem`, so nothing else can be issued under it. Only kernels built with the
  `test-serial` feature place it in `/System/Library/Certificates`; release images never trust it.
- `server.pem` / `server.key`: the certificate (DNS name `aurora-test.invalid`, P-256) and key of the TLS server
  the test harness runs on the host (port 8443). The key protects nothing but that test server.
- `untrusted.pem` / `untrusted.key`: a self-signed certificate for the same name, served on port 8444, which no
  trust store holds: the client must refuse it.
- `serve.py`: the host's TLS 1.3 server: `serve.py <port> <cert> <key> <folder>` serves the folder over HTTPS.
- `printer-rsa.pem` / `printer-rsa.key`: a self-signed RSA certificate (2048 bits) for the encrypted printer of the
  `print` suite.
