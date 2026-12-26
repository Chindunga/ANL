"""Makes certificates and the lists of withdrawn ones for `netproto::chain`'s tests (Python with `cryptography`): make.py <folder>.
The keys are made here and thrown away, so nothing else can be issued under these authorities."""
import datetime, os, sys
from cryptography import x509
from cryptography.hazmat.primitives import hashes, serialization as ser
from cryptography.hazmat.primitives.asymmetric import ec
from cryptography.x509.oid import NameOID

out = sys.argv[1]
day = lambda y, m=1, d=1: datetime.datetime(y, m, d, tzinfo=datetime.timezone.utc)
name = lambda cn: x509.Name([x509.NameAttribute(NameOID.ORGANIZATION_NAME, "AuroraOS tests"), x509.NameAttribute(NameOID.COMMON_NAME, cn)])
key = lambda: ec.generate_private_key(ec.SECP256R1())
write = lambda file, x, how=ser.Encoding.DER: open(os.path.join(out, file), "wb").write(x.public_bytes(how))

def cert(file, cn, by=None, names=(), serial=None):
    """An authority if it is for no `names`; `by` is (certificate, key) of the issuer."""
    k = key()
    b = (x509.CertificateBuilder().subject_name(name(cn)).issuer_name(by[0].subject if by else name(cn)).public_key(k.public_key())
         .serial_number(serial or x509.random_serial_number()).not_valid_before(day(2026)).not_valid_after(day(2100))
         .add_extension(x509.BasicConstraints(not names, None), True))
    if names: b = b.add_extension(x509.SubjectAlternativeName([x509.DNSName(n) for n in names]), False)
    c = b.sign(by[1] if by else k, hashes.SHA256())
    write(file + ".der", c)
    return c, k

def withdrawn(file, by, certs, at, until, key=None, how=ser.Encoding.DER, more=()):
    b = x509.CertificateRevocationListBuilder().issuer_name(by[0].subject).last_update(at).next_update(until).add_extension(x509.CRLNumber(int(at.timestamp())), False)
    for c in certs: b = b.add_revoked_certificate(x509.RevokedCertificateBuilder().serial_number(c[0].serial_number).revocation_date(at).build())
    for e, critical in more: b = b.add_extension(e, critical)
    write(file, b.sign(key or by[1], hashes.SHA256()), how)

root = cert("root", "Root")
mid = cert("mid", "Authority", root)
other = cert("other", "Other authority", root)
good, bad = cert("good", "good.example", mid, ["good.example"]), cert("bad", "bad.example", mid, ["bad.example"])
# One of another authority with the number of the withdrawn one: numbers count for one authority only.
cert("same-number", "same.example", other, ["same.example"], bad[0].serial_number)
# What the authority withdrew, first nothing and later one; the later list is no longer new either by 2026-12-27.
withdrawn("mid-none.crl", mid, [], day(2026, 2), day(2026, 3))
withdrawn("mid-bad.pem", mid, [bad], day(2026, 5), day(2026, 6), how=ser.Encoding.PEM)
# The root withdrew the authority itself; and somebody else says so in its name.
withdrawn("root-mid.crl", root, [mid], day(2026, 5), day(2100))
withdrawn("forged.crl", root, [mid], day(2026, 6), day(2100), key=key())
# Only what changed since another list: not something to go by alone.
withdrawn("mid-changes.crl", mid, [good], day(2026, 7), day(2100), more=[(x509.DeltaCRLIndicator(1), True)])
# One that somebody made in the name of an authority of `../chain`, for the fuzz target `certs`.
theirs = lambda n: (x509.load_der_x509_certificate(open(os.path.join(out, "..", "chain", n + ".der"), "rb").read()),)
withdrawn("stranger.crl", theirs("root-rsa"), [theirs("mid-p384")], day(2026, 6), day(2100), key=key())
