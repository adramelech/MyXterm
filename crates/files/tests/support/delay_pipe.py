#!/usr/bin/env python3
"""Runs a command (an sftp-server) on pipes and relays its stdin and stdout with a fixed one-way delay and an optional
bandwidth cap per direction: a netem stand-in for machines where netem needs root (macOS). Test tooling only.

usage: delay_pipe.py <one-way delay ms> <bytes per second, 0 = unlimited> <command> [args...]

Both MyXterm and the OpenSSH `sftp -D` baseline go through the same relay, so they see the same link.
"""
import os
import queue
import subprocess
import sys
import threading
import time


def relay(src, dst, delay, rate, on_end):
    q = queue.Queue()

    def reader():
        while True:
            try:
                b = os.read(src, 1 << 16)
            except OSError:
                b = b""
            q.put((time.monotonic() + delay, b))
            if not b:
                return

    threading.Thread(target=reader, daemon=True).start()
    next_free = time.monotonic()
    while True:
        due, b = q.get()
        if not b:
            break
        if rate > 0:
            # Serialisation delay of a link of `rate` bytes per second (no burst credit).
            next_free = max(next_free, time.monotonic()) + len(b) / rate
            due = max(due, next_free)
        wait = due - time.monotonic()
        if wait > 0:
            time.sleep(wait)
        try:
            view = memoryview(b)
            while view:
                n = os.write(dst, view)
                view = view[n:]
        except OSError:
            break
    on_end(dst)


def main():
    delay = float(sys.argv[1]) / 1000.0
    rate = int(sys.argv[2])
    child = subprocess.Popen(sys.argv[3:], stdin=subprocess.PIPE, stdout=subprocess.PIPE, bufsize=0)
    done = threading.Event()

    # The end of the input goes on to the command, whose output may still come (as on an SSH channel).
    def close_input(_):
        child.stdin.close()

    def close_output(fd):
        os.close(fd)
        done.set()

    up = threading.Thread(target=relay, args=(0, child.stdin.fileno(), delay, rate, close_input), daemon=True)
    down = threading.Thread(target=relay, args=(child.stdout.fileno(), 1, delay, rate, close_output), daemon=True)
    up.start()
    down.start()
    done.wait()
    # Its output ended: leave (the other relay dies with the process).
    try:
        child.wait(timeout=5)
    except subprocess.TimeoutExpired:
        child.kill()
    os._exit(child.returncode if child.returncode and child.returncode > 0 else 0)


if __name__ == "__main__":
    main()
