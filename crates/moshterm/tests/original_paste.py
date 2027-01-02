#!/usr/bin/env python3
"""How a paste of 30 KB fares with the mosh-client of the distribution, to compare ours with (PROTO-112).

Runs mosh-server and mosh-client as programs, on this computer over loopback; whoever starts it sets the loss with netem.
Prints one line for each run and never fails: it is a measurement. Usage: original_paste.py [runs]
"""
import fcntl, os, pty, re, select, struct, subprocess, sys, tempfile, termios, time

LINES = 1200
PASTE = "".join(f"{n} a line of the paste\r" for n in range(1, LINES + 1)).encode()
WANT = PASTE.replace(b"\r", b"\n")
LIMIT = 120


def session():
    env = dict(os.environ, LANG="C.UTF-8", MOSH_SERVER_NETWORK_TMOUT="300")
    said = subprocess.run(["mosh-server", "new", "-i", "127.0.0.1", "--", "sh"], env=env, capture_output=True, text=True)
    port, key = re.search(r"MOSH CONNECT (\d+) (\S+)", said.stdout).groups()
    pid, fd = pty.fork()
    if pid == 0:
        env = dict(os.environ, LANG="C.UTF-8", TERM="xterm-256color", MOSH_KEY=key)
        os.execvpe("mosh-client", ["mosh-client", "127.0.0.1", port], env)
    fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", 24, 80, 0, 0))
    return pid, fd


def pump(fd, data, until, limit):
    """Writes `data` as fast as it is taken and reads what is shown, until `until()` or the limit. Seconds, or None."""
    began = time.monotonic()
    while time.monotonic() < began + limit:
        r, w, _ = select.select([fd], [fd] if data else [], [], 0.05)
        if r:
            try:
                os.read(fd, 65536)
            except OSError:
                return None
        if w:
            data = data[os.write(fd, data[:512]):]
        if not data and until():
            return time.monotonic() - began
    return None


def run():
    with tempfile.TemporaryDirectory() as d:
        kept, ready = f"{d}/paste", f"{d}/ready"
        size = lambda: os.path.getsize(kept) if os.path.exists(kept) else 0
        pid, fd = session()
        start = f"stty -echo; touch {ready}; cat > {kept}\r".encode()
        if pump(fd, start, lambda: os.path.exists(ready) and os.path.exists(kept), 60) is None:
            took, got = None, b""
        else:
            took = pump(fd, PASTE, lambda: size() >= len(WANT), LIMIT)
            got = open(kept, "rb").read()
        os.kill(pid, 15)
        os.close(fd)
        os.waitpid(pid, 0)
        whole = "whole" if got == WANT else "a beginning" if WANT.startswith(got) else "WRONG"
        print(f"original: {len(got)} of {len(WANT)} bytes, {whole}, {took and round(took, 2)} s", flush=True)


print(subprocess.run(["mosh-client", "--version"], capture_output=True, text=True).stdout.split("\n")[0])
for _ in range(int(sys.argv[1]) if len(sys.argv) > 1 else 9):
    run()
