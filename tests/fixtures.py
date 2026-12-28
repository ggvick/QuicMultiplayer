"""Synthetic CA and leaf generation for isolated QM tests only."""

import datetime as dt
import ipaddress

from cryptography import x509
from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import ec
from cryptography.x509.oid import NameOID

PEM = serialization.Encoding.PEM


def name(label):
    return x509.Name([x509.NameAttribute(NameOID.COMMON_NAME, label)])


class Authority:
    def __init__(self):
        self.now = dt.datetime.now(dt.UTC)
        self.key = ec.generate_private_key(ec.SECP256R1())
        self.cert = (
            x509.CertificateBuilder()
            .subject_name(name("QM test CA"))
            .issuer_name(name("QM test CA"))
            .public_key(self.key.public_key())
            .serial_number(x509.random_serial_number())
            .not_valid_before(self.now - dt.timedelta(days=2))
            .not_valid_after(self.now + dt.timedelta(days=60))
            .add_extension(
                x509.BasicConstraints(ca=True, path_length=None), critical=True
            )
            .sign(self.key, hashes.SHA256())
        )

    def leaf(self, hosts, lifetime=864000, start=-60):
        key = ec.generate_private_key(ec.SECP256R1())
        names = []
        for host in hosts:
            try:
                names.append(x509.IPAddress(ipaddress.ip_address(host)))
            except ValueError:
                names.append(x509.DNSName(host))
        cert = (
            x509.CertificateBuilder()
            .subject_name(name(hosts[0]))
            .issuer_name(self.cert.subject)
            .public_key(key.public_key())
            .serial_number(x509.random_serial_number())
            .not_valid_before(self.now + dt.timedelta(seconds=start))
            .not_valid_after(self.now + dt.timedelta(seconds=lifetime))
            .add_extension(x509.SubjectAlternativeName(names), critical=False)
            .sign(self.key, hashes.SHA256())
        )
        return (
            cert.public_bytes(PEM),
            key.private_bytes(
                PEM, serialization.PrivateFormat.PKCS8, serialization.NoEncryption()
            ),
        )


if __name__ == "__main__":
    import os
    import pathlib
    import sys

    os.umask(0o077)
    folder = pathlib.Path(sys.argv[1])
    ca = Authority()
    (folder / "ca.pem").write_bytes(ca.cert.public_bytes(PEM))
    for label, host, lifetime in [
        ("A", "localhost", 864000),
        ("B", "localhost", 880000),
        ("expired", "localhost", -1),
        ("other", "other.test", 864000),
        ("wild", "*.example.test", 864000),
        ("short", "localhost", 12),
    ]:
        cert, key = ca.leaf([host], lifetime)
        (folder / (label + ".pem")).write_bytes(cert)
        (folder / (label + ".key")).write_bytes(key)
