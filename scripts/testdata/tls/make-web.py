"""Makes `web-ca.der`, `web.pem`, `web-rsa.pem`, `web-gone.pem` and `forged.pem` with their keys, and `web-ca.crl` (Python with
`cryptography`), beside this file: servers as the web has them, one whose certificate the authority withdrew (that is what the list
says), and one with a certificate it made for itself with another server's key. The keys of the authorities are thrown away, so
nothing else can be issued under them."""
import datetime, ipaddress, os
from cryptography import x509
from cryptography.hazmat.primitives import hashes, serialization as ser
from cryptography.hazmat.primitives.asymmetric import ec, rsa
from cryptography.x509.oid import ExtendedKeyUsageOID, NameOID

here = os.path.dirname(os.path.abspath(__file__))
name = lambda cn: x509.Name([x509.NameAttribute(NameOID.ORGANIZATION_NAME, "AuroraOS tests"), x509.NameAttribute(NameOID.COMMON_NAME, cn)])
day = lambda y: datetime.datetime(y, 1, 1, tzinfo=datetime.timezone.utc)

def cert(key, cn, by=None, names=(), ca=False, depth=None):
    b = (x509.CertificateBuilder().subject_name(name(cn)).issuer_name(by[0].subject if by else name(cn)).public_key(key.public_key())
         .serial_number(x509.random_serial_number()).not_valid_before(day(2026)).not_valid_after(day(2100))
         .add_extension(x509.BasicConstraints(ca, depth), True))
    if names: b = b.add_extension(x509.SubjectAlternativeName(names), False).add_extension(x509.ExtendedKeyUsage([ExtendedKeyUsageOID.SERVER_AUTH]), False)
    return b.sign(by[1] if by else key, hashes.SHA384() if by and by[1].key_size == 384 else hashes.SHA256()), key

def save(file, own, *others):
    open(f"{here}/{file}.pem", "wb").write(b"".join(c.public_bytes(ser.Encoding.PEM) for c in (own[0], *others)))
    fd = os.open(f"{here}/{file}.key", os.O_CREAT | os.O_WRONLY | os.O_TRUNC, 0o600)
    with open(fd, "wb") as f: f.write(own[1].private_bytes(ser.Encoding.PEM, ser.PrivateFormat.PKCS8, ser.NoEncryption()))

names = [x509.DNSName("aurora-test.invalid"), x509.DNSName("*.aurora-test.invalid"), x509.IPAddress(ipaddress.ip_address("10.0.2.2"))]
root = cert(rsa.generate_private_key(65537, 4096), "AuroraOS Test Web CA (not for use outside the test suite)", ca=True)
mid = cert(ec.generate_private_key(ec.SECP384R1()), "AuroraOS Test Web Authority 1", root, ca=True, depth=0)
open(here + "/web-ca.der", "wb").write(root[0].public_bytes(ser.Encoding.DER))
save("web", cert(ec.generate_private_key(ec.SECP256R1()), "aurora-test.invalid", mid, names), mid[0])
save("web-rsa", cert(rsa.generate_private_key(65537, 2048), "aurora-test.invalid", root, names))
gone = cert(ec.generate_private_key(ec.SECP256R1()), "gone.aurora-test.invalid", root, [x509.DNSName("gone.aurora-test.invalid")])
save("web-gone", gone)
crl = (x509.CertificateRevocationListBuilder().issuer_name(root[0].subject).last_update(day(2026)).next_update(day(2100)).add_extension(x509.CRLNumber(1), False)
       .add_revoked_certificate(x509.RevokedCertificateBuilder().serial_number(gone[0].serial_number).revocation_date(day(2026)).build()))
open(here + "/web-ca.crl", "wb").write(crl.sign(root[1], hashes.SHA256()).public_bytes(ser.Encoding.PEM))
# `server` has a good certificate for its own name. With its key it makes one for somebody else's.
server = x509.load_pem_x509_certificate(open(here + "/server.pem", "rb").read()), ser.load_pem_private_key(open(here + "/server.key", "rb").read(), None)
save("forged", cert(ec.generate_private_key(ec.SECP256R1()), "bank.invalid", server, [x509.DNSName("bank.invalid")]), server[0])
