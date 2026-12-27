# Virtual machines of a Proxmox server

Open the command palette and choose **Proxmox virtual machines…**. MyXterm lists the virtual machines and containers of a
Proxmox VE server or cluster with their state, node and address, opens a session to one, and can start, shut down or stop it.

## Add a server

1. In Proxmox: **Datacenter > Permissions > API Tokens > Add**. Proxmox shows the secret once.
   Leave **Privilege Separation** switched on: without it the token may do everything its user may. Don't make it for
   `root@pam`; a user of its own is better.
2. Give the token only the rights it needs (**Permissions > Add > API Token Permission**), and its user at least the same: the
   role `PVEAuditor` on `/` to look. To start and stop machines, make a role that has only `VM.Audit`, `VM.GuestAgent.Audit` and
   `VM.PowerMgmt` and give it on `/vms` or on single machines. (In Proxmox a permission further down replaces the one from above,
   so a role with `VM.PowerMgmt` alone would hide the machines.) Add `VM.Console` for the machines whose screen you want to see.
3. In MyXterm: **Add a server…**, then the address (port 8006 if you give none; always https), the token ID (`user@pve!name`), the secret
   and, if you like, a name and an environment such as `prod`.

The secret is kept in your system's keychain and is sent to this server only. It isn't a login: it
doesn't appear among your saved passwords and no session can use it. To delete it, remove the server here, or press
**Forget** beside **Proxmox server …** on the Credentials page. The list of servers is kept
without it and isn't part of backups or sync.

## The certificate

Proxmox makes its own certificate, which your computer doesn't know. The first time, MyXterm shows its fingerprint and sends
nothing before you trust it. Compare it with **Node > System > Certificates** or with `pvenode cert info` on the server. If the
certificate changes later, MyXterm stops and doesn't offer to trust the new one. That also happens when Proxmox renews its
certificate or the server joins a cluster. After a real change, remove the old line from `cert_pins.txt` in MyXterm's data
folder: it begins with `proxmox` and the server's address and port, for example `proxmox pve.example.com:8006`. Removing a
server from the list doesn't forget its certificate.

## What you can do

| | |
|---|---|
| Open … | You have a saved SSH session with the shown address: opens it. Its name is on the button. |
| SSH…, RDP…, VNC… | A new session with the name, address and environment filled in. Without an address, type it. |
| Console | A virtual machine's own screen in a tab, also when it has no network or no address. The machine must run. Containers don't have this button: use SSH. |
| Start… | Asks first. |
| Shut down… | Asks the machine's own system to shut down. |
| Stop… | Cuts the power. |

Every question names the machine, its number and its node. If the server's environment is PROD, or the machine has the tag
`prod`, its name is typed first. If the number belongs to another machine by now, nothing is done.

The console goes through the server's API, over the same trusted certificate, so no other port has to be open. It signs in by
itself with a password that Proxmox makes for this one time. The tab isn't a saved session: it isn't opened again when MyXterm
starts. On a PROD machine it asks before it connects and starts as view only. MyXterm draws it with the same engine as a VNC
session. Tried by hand on a machine in text mode: its picture, typing and Ctrl+Alt+Del. The mouse, a graphical desktop and the
clipboard were not tried. **Switch your keyboard to a Latin layout before you type into it**: the letters of a Russian one, for
example, don't arrive. If the screen says nothing for 20 seconds, the tab ends and says so:
try **Reconnect**, and if it stays so, look at the machine's console in Proxmox itself.

Addresses come from the machines themselves: a virtual machine needs the **QEMU guest agent**, running and switched on in its
options, and the token the right to ask it (on Proxmox VE 9 a part of `PVEAuditor`). A machine can claim an address that isn't
its own; check the host key question as always.

MyXterm asks when you press Connect, when you press Refresh and around a change. It never asks by a timer.

The part that talks to Proxmox was tried against Proxmox VE 9.3 from macOS: the list, the address of a machine with an agent,
start, shut down and stop, a virtual machine's screen and keyboard, a wrong token and a wrong certificate. The window was tried by hand on macOS with the
same server. Clusters of several nodes have not been tried, and on Windows and Linux it has automated tests only.

Not in this version: a container's console, snapshots, creating or changing machines, Hyper-V and VMware.
