"""What the engine sent by itself, from its own log of the network: is the address of the page in it?"""
import base64
import collections
import json
import sys
import urllib.parse
import zlib

MARK = b"mxspikecanary"
OURS = ("127.0.0.1", "localhost", "::1", "mxspikecanary.test")

text = open(sys.argv[1], encoding="utf-8", errors="replace").read().rstrip().rstrip(",")
try:
    log = json.loads(text)
except json.JSONDecodeError:
    # The engine ended before it closed the list.
    log = json.loads(text + "]}")
types = {v: k for k, v in log["constants"]["logEventTypes"].items()}


def forms(data):
    """The bytes, and what they are when they were packed."""
    yield data
    # Behind the head of an HTTP/2 frame (9 bytes), or wherever gzip begins.
    starts = {0, 5, 9, 10, 14}
    at = data.find(b"\x1f\x8b")
    while at >= 0:
        starts.add(at)
        at = data.find(b"\x1f\x8b", at + 1)
    for start in starts:
        for bits in (31, 15, -15):
            try:
                yield zlib.decompressobj(bits).decompress(data[start:])
            except zlib.error:
                pass


asked = collections.Counter()
found = collections.Counter()
sent = 0
for e in log["events"]:
    p = e.get("params", {})
    url = p.get("url")
    if isinstance(url, str) and url.startswith(("http", "ws")):
        u = urllib.parse.urlsplit(url)
        if u.hostname and u.hostname not in OURS and not u.hostname.endswith(".localhost"):
            asked[f"{u.scheme}://{u.hostname}{u.path}"[:150]] += 1
            if MARK in url.encode():
                found["address " + u.hostname] += 1
    kind = types.get(e["type"], "")
    if "bytes" in p and kind.endswith("BYTES_SENT"):
        data = base64.b64decode(p["bytes"])
        sent += len(data)
        if any(MARK in f for f in forms(data)):
            host = data.partition(b"\r\nHost: ")[2].partition(b"\r\n")[0].decode(errors="replace")
            name = host.rsplit(":", 1)[0]
            ours = kind == "SOCKET_BYTES_SENT" and (name in OURS or name.endswith(".localhost"))
            found["to our server" if ours else f"{kind} {host}"] += 1
for a, n in sorted(asked.items()):
    print(f"INFO contacts.asked: {n} x {a}")
print(f"INFO contacts.sent: {sent} bytes looked at, the mark by kind: {dict(found)}")
# Our own server is asked without TLS, so the mark has to be in what went through the plain sockets: the search works.
print(f"{'PASS' if found['to our server'] else 'FAIL'} contacts.search-works: ")
told = {k: n for k, n in found.items() if k != "to our server"}
print(f"{'FAIL' if told else 'PASS'} contacts.address-of-the-page-stays-here: {told}")
