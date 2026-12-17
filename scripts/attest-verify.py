#!/usr/bin/env python3
"""Checks an AuroraOS attestation report (written by `attest <nonce> to <file>`).

    python3 scripts/attest-verify.py <report> <nonce-hex> [--ak <trusted ak.pub>] [--golden <file>]

1. The quote: `tpm2_checkquote` checks the signature with the attestation key and the nonce.
2. The PCR values in the report hash to the digest the TPM signed.
3. Replaying the kernel's measurement log from zero gives the quoted PCR 9 and PCR 10.
4. With --ak, the key is the one enrolled for this machine (otherwise it is only reported).
5. With --golden, PCRs 0 to 7 (firmware, boot manager, the AuroraOS loader) equal the recorded values;
   without it they are printed so they can be recorded.
Prints a summary and exits non-zero on any failure.
"""
import hashlib, os, subprocess, sys, tempfile

def main():
    a = sys.argv[1:]
    if len(a) < 2: print(__doc__); sys.exit(2)
    report, nonce = a[0], a[1].lower()
    opt = {a[i]: a[i + 1] for i in range(2, len(a) - 1, 2)}
    lines = open(report).read().splitlines()
    rec = {}
    pcrs, events = {}, []
    for l in lines:
        f = l.split(" ", 3)
        if f[0] == "ak": rec["ak"] = bytes.fromhex(f[1])
        elif f[0] == "quote": rec["quote"] = bytes.fromhex(f[1])
        elif f[0] == "sig": rec["sig"] = bytes.fromhex(f[1])
        elif f[0] == "pcr": pcrs[int(f[1])] = bytes.fromhex(f[2])
        elif f[0] == "event": events.append((int(f[1]), bytes.fromhex(f[2]), f[3] if len(f) > 3 else ""))
    fail = []
    with tempfile.TemporaryDirectory() as d:
        for k, name in (("ak", "ak.pub"), ("quote", "quote.msg"), ("sig", "quote.sig")):
            open(os.path.join(d, name), "wb").write(rec[k])
        r = subprocess.run(["tpm2_checkquote", "-u", "ak.pub", "-m", "quote.msg", "-s", "quote.sig", "-q", nonce, "-g", "sha256"], cwd=d, capture_output=True, text=True)
        if r.returncode != 0: fail.append("tpm2_checkquote: " + (r.stderr.strip() or r.stdout.strip()))
        else: print("signature and nonce: good (tpm2_checkquote)")
    # TPMS_ATTEST: magic, type, signer name, extra data (nonce), clock info, firmware, then the PCR selection and digest.
    q = rec["quote"]; o = 6
    n = int.from_bytes(q[o:o + 2], "big"); o += 2 + n
    n = int.from_bytes(q[o:o + 2], "big"); extra = q[o + 2:o + 2 + n]; o += 2 + n
    o += 17 + 8
    count = int.from_bytes(q[o:o + 4], "big"); o += 4
    sel = []
    for _ in range(count):
        o += 2; size = q[o]; o += 1
        for i, b in enumerate(q[o:o + size]):
            sel += [i * 8 + k for k in range(8) if b >> k & 1]
        o += size
    n = int.from_bytes(q[o:o + 2], "big"); digest = q[o + 2:o + 2 + n]
    if extra.hex() != nonce: fail.append("the quote's nonce is not the one asked for")
    if sorted(pcrs) != sel: fail.append(f"the report's PCRs {sorted(pcrs)} are not the quoted ones {sel}")
    elif hashlib.sha256(b"".join(pcrs[p] for p in sel)).digest() != digest: fail.append("the PCR values do not hash to the quoted digest")
    else: print(f"PCR values: match the quoted digest ({len(sel)} PCRs)")
    for p in (9, 10):
        v = bytes(32)
        for pcr, d, _ in events:
            if pcr == p: v = hashlib.sha256(v + d).digest()
        if p in pcrs and pcrs[p] != v: fail.append(f"replaying the log does not give PCR {p}")
        elif p in pcrs: print(f"PCR {p}: the log of {sum(1 for e in events if e[0] == p)} event(s) replays to the quoted value")
    if "--ak" in opt:
        if open(opt["--ak"], "rb").read() != rec["ak"]: fail.append("the attestation key is not the enrolled one")
        else: print("attestation key: the enrolled one")
    else: print("attestation key (enrol it with --ak next time):", hashlib.sha256(rec["ak"]).hexdigest())
    if "--golden" in opt:
        gold = {int(l.split()[0]): bytes.fromhex(l.split()[1]) for l in open(opt["--golden"]) if l.strip()}
        bad = [p for p, v in gold.items() if pcrs.get(p) != v]
        if bad: fail.append(f"PCRs {bad} differ from the recorded values (firmware or loader changed)")
        else: print(f"PCRs {sorted(gold)}: equal the recorded values")
    else:
        for p in range(8):
            if p in pcrs: print(f"  {p} {pcrs[p].hex()}")
    for l in fail: print("FAIL:", l)
    print("ATTESTATION " + ("FAILED" if fail else "VERIFIED"))
    sys.exit(1 if fail else 0)

if __name__ == "__main__": main()
