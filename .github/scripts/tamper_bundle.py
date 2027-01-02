#!/usr/bin/env python3
"""Write a copy of a Sigstore bundle with exactly one thing changed (ADR 0009's differential test).

Usage: tamper_bundle.py <bundle.jsonl> <kind> <out.json>

Kinds: set, proof, checkpoint, dsse_sig, payload, cert, body, integrated_time, log_index, media_type.
The bundle is the first line of the input.
"""

import base64
import json
import sys


def flip_b64(s, at):
    b = bytearray(base64.b64decode(s))
    b[at % len(b)] ^= 0x01
    return base64.b64encode(bytes(b)).decode()


def main():
    src, kind, out = sys.argv[1], sys.argv[2], sys.argv[3]
    with open(src, encoding="utf-8") as f:
        b = json.loads(f.readline())
    e = b["verificationMaterial"]["tlogEntries"][0]
    if kind == "set":
        p = e["inclusionPromise"]
        p["signedEntryTimestamp"] = flip_b64(p["signedEntryTimestamp"], 20)
    elif kind == "proof":
        h = e["inclusionProof"]["hashes"]
        h[3] = flip_b64(h[3], 0)
    elif kind == "checkpoint":
        c = e["inclusionProof"]["checkpoint"]
        text, sig = c["envelope"].rstrip("\n").rsplit(" ", 1)
        c["envelope"] = text + " " + flip_b64(sig, 10) + "\n"
    elif kind == "dsse_sig":
        s = b["dsseEnvelope"]["signatures"][0]
        s["sig"] = flip_b64(s["sig"], 12)
    elif kind == "payload":
        st = json.loads(base64.b64decode(b["dsseEnvelope"]["payload"]))
        for sub in st["subject"]:
            d = sub["digest"]["sha256"]
            sub["digest"]["sha256"] = ("0" if d[0] != "0" else "1") + d[1:]
        b["dsseEnvelope"]["payload"] = base64.b64encode(
            json.dumps(st, separators=(",", ":")).encode()
        ).decode()
    elif kind == "cert":
        c = b["verificationMaterial"]["certificate"]
        c["rawBytes"] = flip_b64(c["rawBytes"], -40)
    elif kind == "body":
        e["canonicalizedBody"] = flip_b64(e["canonicalizedBody"], 60)
    elif kind == "integrated_time":
        e["integratedTime"] = str(int(e["integratedTime"]) - 120)
    elif kind == "media_type":
        b["mediaType"] = "application/vnd.dev.sigstore.bundle.v0.9+json"
    elif kind == "log_index":
        e["logIndex"] = str(int(e["logIndex"]) + 1)
    else:
        sys.exit("unknown kind: " + kind)
    with open(out, "w", encoding="utf-8") as f:
        json.dump(b, f)


if __name__ == "__main__":
    main()
