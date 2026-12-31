# Network scan

Network tools > **Network scan** shows which computers are in a network and which services they offer.

1. **Network**: your computer's own network is filled in; below it stand all of them with their network cards. A VPN's network
   is only filled in when there is no other: its computers are usually somebody else's. You can write a network
   (`192.0.2.0/24`), a range (`192.0.2.10-40`) or one address. At most 4096 addresses (/20).
2. **Ports**: the ports to try on every computer found, at most 32, such as `22,80,443,3389`. Empty: only look who is there.
3. **Ask the name server for names**: reverse DNS, if your network has it. Your system does the asking its own way; Windows
   may also ask the computer itself (NetBIOS).
4. Press **Start**. **Stop** ends it at any time and keeps what was found.

More than 256 addresses, or addresses of the internet or a provider's network (`100.64.0.0/10`, unless that is your own
tailnet), are asked about first: press **Yes, scan**. Not more than 256 such foreign addresses go into one scan. Scan only
networks you are allowed to scan: a scan shows in the logs of firewalls and intrusion detection.

## The list

- A click on a port opens it as an SSH, Telnet, RDP, VNC or web session, by its address. No session is saved. A host key or a
  certificate that you accept there is remembered as always.
- **WinRM** (5985, 5986) is a Windows computer; a click opens SSH to it. See [PowerShell on another Windows computer](WINDOWS_POWERSHELL.md).
- Beside the port stands the first line of servers that speak first, such as `SSH-2.0-OpenSSH_9.9`. MyXterm sends them nothing.
- The hardware address (MAC) is known only for computers in the same network, not behind a router. A maker is named for a few
  common ones, mostly virtual machines. **(random)** means that phones, containers and virtual machines choose such an address themselves.
- **quiet** means that the computer answered neither a connection nor ping, but this computer talked to it a short while ago.
- **Save as CSV** writes the whole list for a spreadsheet.

## How it looks

Whole TCP connections, the system's `ping` and this computer's ARP table; no administrator rights, no hidden kinds of scans. At
most 200 connections a second in all, one port over all computers before the next one.

In your own network the first look takes 4 new addresses a second, a little over a minute for a /24, and shows what it finds at
once: for an address that nobody has, your system asks the network three times, and a switch with ARP inspection turns a port off
that asks too often.

A computer that drops everything silently and sits behind a router can't be seen. IPv6 networks can't be scanned.

**macOS** may ask whether MyXterm may use the local network. Without that nothing is found; the page says so. It can be changed in
System Settings > Privacy & Security > Local Network.

Tried by hand on macOS, Windows and Linux.
