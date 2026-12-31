# Virtual machines of a Hyper-V host

**Not proven yet:** nobody has tried this on a Hyper-V host in use.

With an SSH tab to the Windows host in front, open the command palette and choose **Hyper-V virtual machines…**.
MyXterm asks the host over the tab's own connection, without a second sign-in, and lists its machines: name, state,
processors, memory and address. Type to search. It asks when you open the list, when you press Refresh and after a change,
never by a timer. Nothing is saved: the list belongs to that tab.

## What the host needs

1. **OpenSSH server.** Most Hyper-V hosts don't have it switched on. As administrator in PowerShell:
   `Add-WindowsCapability -Online -Name OpenSSH.Server~~~~0.0.1.0`, then `Start-Service sshd` and
   `Set-Service sshd -StartupType Automatic`. Let only the computers you administer from reach port 22.
2. **An account that may manage Hyper-V**: a member of the group **Hyper-V Administrators** or an administrator. Hyper-V has no
   right to look only: who sees the list may also turn machines off. An administrator has all rights at once over SSH.
3. MyXterm's own SSH engine in that session, as for the Containers list.

## What you can do

| | |
|---|---|
| Start… | `Start-VM` |
| Shut down… | `Stop-VM`: the machine's own system is asked to shut down. MyXterm never adds `-Force`, which would cut the power after a while. If the system can't be asked, nothing happens and you are told. |
| Turn off… | `Stop-VM -TurnOff`: like pulling the plug. |
| Copy address | The first address the machine says it has. It may claim one that isn't its own. |

Every change asks first and names the machine, the start of its ID and the host. On a PROD host its name is typed, also to
start it; if two machines have the same name, the start of the ID is typed instead. If the machine was renamed or removed since
the list was read, or is in another state now, nothing is done: "Turn off" for a machine that a colleague saved meanwhile would
throw its memory away. If the connection drops while the host is at it, MyXterm says that nobody knows whether it
was done, and doesn't try again.

Not in this version: a machine's screen, checkpoints, clusters, and the Hyper-V of your own computer without SSH. A replica has
the same ID on two hosts, and a machine that moved to another host is missing here: look at that one.
