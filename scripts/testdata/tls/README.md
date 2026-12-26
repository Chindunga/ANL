# TLS test certificates (test use only)

- `test-ca.pem` / `test-ca.der`: a P-256 certificate authority made for the QEMU test suite. Its private key was
  deleted after it signed `server.pem`, so nothing else can be issued under it. Only kernels built with the
  `test-serial` feature place it, `web-ca.der` and `web-ca.crl` in `/System/Library/Certificates`; release images never trust it.
- `server.pem` / `server.key`: the certificate (DNS name `aurora-test.invalid`, P-256) and key of the TLS server
  the test harness runs on the host (port 8443). The key protects nothing but that test server.
- `untrusted.pem` / `untrusted.key`: a self-signed certificate for the same name, served on port 8444, which no
  trust store holds: the client must refuse it.
- `serve.py`: the host's TLS server: `serve.py <port> <cert> <key> <folder>` serves the folder over HTTPS, with TLS 1.3 only; with
  `old` after that, with TLS 1.2 only.
- `web-ca.der`, `web-ca.crl`, `web.pem`, `web-rsa.pem`, `web-gone.pem` (made by `make-web.py`): servers as much of the web has them. An RSA authority of
  4096 bits; `web`, a P-256 server under a P-384 authority under it (port 8446); `web-rsa`, an RSA server (port 8447).
  Both are for `aurora-test.invalid`, the names below it and the address 10.0.2.2. `web-rsa` also serves port 8448, there without
  TLS 1.3 (`serve.py … old`). `web-gone` (port 8449) is for `gone.aurora-test.invalid`; the authority withdrew it, as its list
  `web-ca.crl` says. The authorities' keys were not kept.
- `forged.pem` / `forged.key`: a certificate for `bank.invalid` that was made with `server.key`, as anyone with an ordinary
  certificate could make one (port 8445). The client must refuse it: a server is no authority.
- `printer-rsa.pem` / `printer-rsa.key`: a self-signed RSA certificate (2048 bits) for the encrypted printer of the
  `print` suite.
