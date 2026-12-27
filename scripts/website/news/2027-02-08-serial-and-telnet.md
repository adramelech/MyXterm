---
title: Serial consoles and Telnet for network gear
slug: serial-and-telnet
publish: 2027-02-08
summary: Serial sessions with port discovery, vendor presets and Send BREAK, and a Telnet client whose identity strip always says it is unencrypted.
---

Not everything speaks SSH. Out-of-band consoles, freshly unboxed switches and lab gear still need a serial cable or Telnet. Both session types landed in MyXterm on 27 November 2026 ([0f97796](https://github.com/adramelech/MyXterm/commit/0f97796)).

## Serial

Create a session, pick the Serial tile, and the editor lists the ports it finds. On USB adapters it shows the vendor and product ids and the product name. Refresh looks again. On macOS only the `/dev/cu.*` devices are listed, which are the ones you want for outgoing connections.

The line settings:

- baud rate 9600 to 115200, or a custom value;
- data bits, parity and stop bits;
- flow control: none, RTS/CTS or XON/XOFF.

There are presets for Cisco, Juniper, Arista and FortiGate consoles (9600 8N1), each with a link to the vendor's documentation, and a BREAK length (250 ms by default). Send BREAK is in the identity strip and on ⌘⌥B (Ctrl+Shift+Alt+B on Windows and Linux), for the moments when you need ROMMON or a boot loader.

Errors end in a clear DISCONNECTED state instead of a hang: the port is busy, you lack permission (on Linux the message points at the `dialout` group), or the adapter was unplugged. On Unix the reader waits in `poll(2)` with no timer, so an idle console doesn't wake the CPU on a schedule.

## Telnet

Telnet sessions take a host and port (23 by default) and negotiate the usual options: suppress go-ahead, echo, terminal type, window size and binary. The engine is written so that negotiation can't loop. The identity strip says TELNET · unencrypted on every Telnet pane, and the tree tooltip says "Telnet · not encrypted" in words.

Both types run on the same terminal engine as everything else ([Session::spawn_stream](https://github.com/adramelech/MyXterm/commit/0f97796)): a reader thread with one fixed buffer, a bounded writer queue, and connecting off the UI thread. They get the in-pane reconnect bar when the line drops ([bcb06b5](https://github.com/adramelech/MyXterm/commit/bcb06b5)), and session logging works on them too.

## Tested against what?

The serial code was tested on a pseudo-terminal pair: input and output, close, unplug and BREAK. It has **not** been verified on real USB hardware yet, and neither have reading back line settings, receiving BREAK, or running it on Windows and Linux. Windows also wakes the reader every 500 ms instead of waiting with no timer.

The Telnet client was tested against six public Telnet services on 28 November, and one negotiation bug was found and fixed. That gets its own post next. All of this is the state of 28 November 2026, before any try with real Cisco or Juniper devices or console servers; the [features page](/features) has the present state. Status: SER-001 and PROTO-001 in [features.toml](https://github.com/adramelech/MyXterm/blob/main/docs/features.toml).
