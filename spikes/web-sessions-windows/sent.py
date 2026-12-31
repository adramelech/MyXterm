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


def is_question_of_dns(data):
    """A question to a DNS server: one question, no answers, and the name behind the head."""
    return len(data) > 12 and data[2] & 0x80 == 0 and data[4:8] == b"\0\1\0\0"


def whole(o):
    """Every text in the parameters of an event, whatever it is called."""
    if isinstance(o, str):
        yield o
    elif isinstance(o, dict):
        for k, v in o.items():
            if k != "bytes":
                yield from whole(v)
    elif isinstance(o, list):
        for v in o:
            yield from whole(v)


# Which connection or request belongs to which server.
theirs = {}
bodies = collections.defaultdict(list)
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
    source = e.get("source", {}).get("id")
    if isinstance(url, str) and url.startswith("http"):
        host = urllib.parse.urlsplit(url).hostname
        if host and host not in OURS and not host.endswith(".localhost"):
            theirs[source] = host
    if source in theirs and any(MARK.decode() in t for t in whole(p)):
        found[f"{kind} for {theirs[source]}"] += 1
    if "bytes" in p and kind.endswith("BYTES_SENT"):
        data = base64.b64decode(p["bytes"])
        sent += len(data)
        if kind == "SSL_SOCKET_BYTES_SENT":
            for f in forms(data):
                at = f.find(b"{")
                if at >= 0 and f.count(b'"') > 3:
                    bodies[source].append(f[at:])
        if any(MARK in f for f in forms(data)):
            host = data.partition(b"\r\nHost: ")[2].partition(b"\r\n")[0].decode(errors="replace")
            name = host.rsplit(":", 1)[0]
            ours = kind == "SOCKET_BYTES_SENT" and (name in OURS or name.endswith(".localhost"))
            if kind == "UDP_BYTES_SENT" and is_question_of_dns(data):
                found["the name, to this computer's DNS server"] += 1
                continue
            found["to our server" if ours else f"{kind} {host}"] += 1
for a, n in sorted(asked.items()):
    print(f"INFO contacts.asked: {n} x {a}")
print(f"INFO contacts.sent: {sent} bytes looked at, the mark by kind: {dict(found)}")
# Our own server is asked without TLS, so the mark has to be in what went through the plain sockets: the search works.
print(f"{'PASS' if found['to our server'] else 'FAIL'} contacts.search-works: ")
fine = ("to our server", "the name, to this computer's DNS server")
told = {k: n for k, n in found.items() if k not in fine}
print(f"{'FAIL' if told else 'PASS'} contacts.address-of-the-page-stays-here: {told}")
# What Microsoft is told, in words: the runner is thrown away, nothing in it is anybody's.
seen = set()
for parts in bodies.values():
    for b in parts:
        t = b.decode("utf-8", errors="replace").replace("\n", " ")[:2500]
        if t[:200] not in seen and len(seen) < 6:
            seen.add(t[:200])
            print(f"INFO contacts.told: {t}")
