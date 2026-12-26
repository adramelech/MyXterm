# Virtual machines of a Proxmox server

Open the command palette and choose **Proxmox virtual machines…**. MyXterm lists the virtual machines and containers of a
Proxmox VE server or cluster with their state, node and address, opens a session to one, and can start, shut down or stop it.

## Add a server

1. In Proxmox: *Datacenter > Permissions > API Tokens > Add*. Proxmox shows the secret once.
2. Give the token only the rights it needs: the role `PVEAuditor` to look, and `VM.PowerMgmt` on the machines that may be
   started and stopped. With "Privilege Separation" on, the token needs its own permissions, besides the user's.
3. In MyXterm: **Add a server…**, then the address (port 8006 if you give none), the token ID (`user@pve!name`), the secret
   and, if you like, a name and an environment such as `prod`.

The secret is kept in your system's keychain and is sent to this server only. The list of servers is kept without it and isn't
part of backups or sync.

## The certificate

Proxmox makes its own certificate, which your computer doesn't know. The first time, MyXterm shows its fingerprint and sends
nothing before you trust it. Compare it with *Node > System > Certificates* or with `pvenode cert info` on the server. If the
certificate changes later, MyXterm stops and doesn't offer to trust the new one. After a real change, remove the old line that
begins with `proxmox` from `cert_pins.txt` in MyXterm's data folder.

## What you can do

| | |
|---|---|
| Open the session | You have a saved SSH session with this address: opens it. |
| SSH…, RDP…, VNC… | A new session with the name, address and environment filled in. Without an address, type it. |
| Start… | Asks first. |
| Shut down… | Asks the machine's own system to shut down. |
| Stop… | Cuts the power. |

Every question names the machine, its number and its node. If the server's environment is PROD, or the machine has the tag
`prod`, its name is typed first. If the number belongs to another machine by now, nothing is done.

Addresses come from the machines themselves: a virtual machine needs the *QEMU guest agent*, running and switched on in its
options, and the token the right to ask it (part of `PVEAuditor` since Proxmox VE 9; `VM.Monitor` before).

MyXterm asks when you press Connect, when you press Refresh and around a change. It never asks by a timer.

Tried against Proxmox VE 9.3 from macOS: the list, the address of a machine with an agent, start, shut down and stop, a wrong
token and a wrong certificate. Clusters of several nodes, and MyXterm on Windows and Linux, have not been tried.

Not in this version: the machine's own console, snapshots, creating or changing machines, Hyper-V and VMware.
