"""Makes the certificates for `netproto::chain`'s tests (Python with `cryptography`): make.py <folder>.
The keys are made here and thrown away, so nothing else can be issued under these authorities."""
import datetime, ipaddress, os, sys
from cryptography import x509
from cryptography.hazmat.primitives import hashes, serialization as ser
from cryptography.hazmat.primitives.asymmetric import ec, ed25519, padding, rsa
from cryptography.x509.oid import ExtendedKeyUsageOID as Use, NameOID

out = sys.argv[1]
day = lambda y, m=1, d=1: datetime.datetime(y, m, d, tzinfo=datetime.timezone.utc)
p256, p384 = lambda: ec.generate_private_key(ec.SECP256R1()), lambda: ec.generate_private_key(ec.SECP384R1())
rsa_ = lambda bits: rsa.generate_private_key(65537, bits)
name = lambda cn: x509.Name([x509.NameAttribute(NameOID.ORGANIZATION_NAME, "AuroraOS tests"), x509.NameAttribute(NameOID.COMMON_NAME, cn)])

def cert(file, key, cn, by=None, names=(), ca=None, use=(Use.SERVER_AUTH,), hash=hashes.SHA256(), start=day(2026), end=day(2100), more=()):
    """`by` is (certificate, key) of the issuer; `ca` is None (says nothing), False, True or a path length."""
    b = (x509.CertificateBuilder().subject_name(name(cn)).issuer_name(by[0].subject if by else name(cn)).public_key(key.public_key())
         .serial_number(x509.random_serial_number()).not_valid_before(start).not_valid_after(end))
    if ca is not None:
        n = ca if type(ca) is int else None
        b = b.add_extension(x509.BasicConstraints(ca is not False, n), True)
    if names: b = b.add_extension(x509.SubjectAlternativeName([x509.IPAddress(ipaddress.ip_address(n[3:])) if n.startswith("ip:") else x509.DNSName(n) for n in names]), False)
    if use and ca in (None, False): b = b.add_extension(x509.ExtendedKeyUsage(use), False)
    for e, critical in more: b = b.add_extension(e, critical)
    k = by[1] if by else key
    c = b.sign(k, None if isinstance(k, ed25519.Ed25519PrivateKey) else hash)
    open(os.path.join(out, file + ".der"), "wb").write(c.public_bytes(ser.Encoding.DER))
    return c, key

# What a server signs in the handshake (RFC 8446 §4.4.3), over a made-up transcript hash.
said = b"\x20" * 64 + b"TLS 1.3, server CertificateVerify\x00" + bytes(range(32))
def signed(file, key, how):
    open(os.path.join(out, file + ".sig"), "wb").write(key.sign(said, *how))
pss = lambda h: (padding.PSS(padding.MGF1(h), h.digest_size), h)

rsa_root = cert("root-rsa", rsa_(4096), "RSA root", ca=True)
ec_root = cert("root-p256", p256(), "P-256 root", ca=True)
big_root = cert("root-p384", p384(), "P-384 root", ca=True, hash=hashes.SHA384())
ed_root = cert("root-ed25519", ed25519.Ed25519PrivateKey.generate(), "Ed25519 root", ca=True)

# As much of the web has it: an RSA root, a P-384 authority under it, P-256 servers.
mid = cert("mid-p384", p384(), "P-384 authority", rsa_root, ca=0)
web = cert("web-p256", p256(), "www.example.com", mid, ["www.example.com", "*.example.org", "ip:10.0.2.2"], False, hash=hashes.SHA384())
signed("web-p256", web[1], (ec.ECDSA(hashes.SHA256()),))
# RSA all the way, with the other hashes.
mid_rsa = cert("mid-rsa", rsa_(3072), "RSA authority", rsa_root, ca=0, hash=hashes.SHA512())
web = cert("web-rsa", rsa_(2048), "www.example.com", mid_rsa, ["www.example.com"], hash=hashes.SHA384())
for n, h in (("256", hashes.SHA256()), ("384", hashes.SHA384()), ("512", hashes.SHA512())): signed("web-rsa-pss" + n, web[1], pss(h))
signed("web-rsa-pkcs1", web[1], (padding.PKCS1v15(), hashes.SHA256()))
web = cert("web-p384", p384(), "www.example.com", big_root, ["www.example.com"], hash=hashes.SHA384())
signed("web-p384", web[1], (ec.ECDSA(hashes.SHA384()),))
web = cert("web-ed25519", ed25519.Ed25519PrivateKey.generate(), "www.example.com", ed_root, ["www.example.com"])
signed("web-ed25519", web[1], ())

# Signed by somebody who may not: an ordinary server's key, one whose certificate says nothing about it, and an
# authority below one that may have none below it.
shop = cert("shop", p256(), "shop.example", ec_root, ["shop.example"], False)
cert("forged", p256(), "www.example.com", shop, ["www.example.com"], False)
quiet = cert("quiet", p256(), "quiet.example", ec_root, ["quiet.example"], None)
cert("forged-quiet", p256(), "www.example.com", quiet, ["www.example.com"], False)
below = cert("below", p256(), "Too far down", mid, ca=True)
cert("web-below", p256(), "www.example.com", below, ["www.example.com"], False)
# An authority for one company's names only.
own = cert("own", p256(), "Company authority", ec_root, ca=0, more=[(x509.NameConstraints([x509.DNSName("inside.example")], None), True)])
cert("web-inside", p256(), "a.inside.example", own, ["a.inside.example"], False)
cert("web-outside", p256(), "www.example.com", own, ["www.example.com"], False)
# Good but for one thing.
cert("web-client", p256(), "www.example.com", ec_root, ["www.example.com"], False, use=(Use.CLIENT_AUTH,))
cert("web-old", p256(), "www.example.com", ec_root, ["www.example.com"], False, start=day(2026), end=day(2026, 3))
cert("web-only-cn", p256(), "www.example.com", ec_root, (), False)
cert("web-strange", p256(), "www.example.com", ec_root, ["www.example.com"], False, more=[(x509.UnrecognizedExtension(x509.ObjectIdentifier("1.3.6.1.4.1.55555.1"), b"\x05\x00"), True)])
old_mid = cert("mid-old", p256(), "Old authority", ec_root, ca=0, end=day(2026, 3))
cert("web-mid-old", p256(), "www.example.com", old_mid, ["www.example.com"], False)
# A server's own certificate, as `openssl req -x509` makes it: it calls itself an authority.
cert("own-made", p256(), "nas.example", None, ["nas.example"], True)
