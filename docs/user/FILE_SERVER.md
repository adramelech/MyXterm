# File server for switches and other devices (TFTP, HTTP)

Network tools > **Servers** > **Files (TFTP, HTTP)** hands out one folder to the devices in your network, for firmware images and configuration
files. It is off until you press **Start**, and nothing of it is saved: after a restart of MyXterm nothing listens.

1. **Folder**: choose a folder that has only the files for your devices. A whole disk, a home folder and folders with settings
   or programs are refused.
2. **Address**: "This computer only" at first. Choose the address the device can reach; a warning says that everybody who
   reaches it can read the folder. TFTP and HTTP have no sign-in and no encryption.
3. **Servers**: TFTP (port 69), HTTP (port 8080), or both.
4. Press **Start**. The first start on a network address after MyXterm was opened asks once more, because nothing is
   encrypted. The page then shows the address to type on the device, for example on a Cisco switch:

       copy tftp://192.0.2.17/c2960.bin flash:
       copy http://192.0.2.17:8080/c2960.bin flash:

   Below it, every transfer is listed with the device's address, how far it is, and why one was refused.

It stops with **Stop**, when the chosen time is over (an hour at first), when you close the Network tools tab, and with MyXterm.
Five minutes before that end the page offers **One hour more**. On a network address the end is never more than 8 hours away: each
hour more needs somebody who presses the button.
It also stops when this computer loses the chosen address or was asleep: it may be in another network then.
While it listens, the status bar of every window says **SERVING**, in another color when only this computer can reach it; a click on it leads to the
page. Closing the tab in the
middle of a transfer asks first.

## Receiving files

**Devices may also send files here (TFTP)** is off at first. With it a switch can save its configuration to the folder:
`copy running-config tftp://192.0.2.17/sw-31.cfg`. A file that exists is replaced only with **They may replace files that are
there**. One file can have 4 GB, and until you press Stop at most 1,000 files and 16 GB are taken. Over HTTP nothing can be sent.

A file gets its name only when it is complete, and an upload that breaks off is deleted. Only if MyXterm itself is killed in the
middle of one, a file `.myxterm-upload-...` stays in the folder. The next start with this folder and with uploads removes such files
when they are older than a day. An upload that would leave less than 1 GB free on the disk is refused.

What came in is marked as coming from elsewhere on macOS and Windows, so the system asks before such a program runs. Linux has no such mark.

## Who may ask

Empty means private addresses and the network of the chosen address; requests from the internet get no answer, and neither do
private addresses that this computer would answer over another network card, such as a VPN. You can write
your own list, such as `192.0.2.31, 198.51.100.0/24`.

Never handed out: anything outside the folder, links (symbolic links and junctions), and names that start with a dot. Names with a
`~` before a digit, such as `backup~1.cfg`, are left out too: Windows gives hidden files such second names. HTTP shows a list of a folder with at most 5,000 names.

## When it doesn't work

- **"The system keeps port 69 for administrators"**, on Linux: MyXterm doesn't ask for more rights. Use port 6969 if the
  device can be told a port. If it can't, start TFTP on 6969 and let an administrator pass port 69 on to it, for the one address
  you chose (until the next restart of the computer):

      sudo iptables -t nat -A PREROUTING -p udp -d 192.0.2.17 --dport 69 -j DNAT --to 192.0.2.17:6969

  The same line with `-D` instead of `-A` takes it back. Don't lower `net.ipv4.ip_unprivileged_port_start` for this: it lets every
  program of every user open all ports from there on, such as 80 and 443.
- **Port 69 on macOS**: macOS gives this port to a user only for all addresses at once, so other tools show it as open on all of
  them. MyXterm drops what wasn't sent to the address you chose. Windows gives it for one address.
- **"Port 69 is in use by another program"**: another TFTP server runs. Network tools > Local ports shows which.
- **"The device stopped answering"**: a firewall, or a router that rewrites the sender's address (NAT), is between the two. TFTP
  answers from a new port, which firewalls often drop, and behind such a router the answer seems to come from somebody else, which
  strict TFTP clients refuse. Use HTTP, or put this computer into the device's network.
- **macOS didn't let the answer out**: allow MyXterm in System Settings > Privacy & Security > Local Network.
- **Windows** asks at the first start whether MyXterm may be reached through its firewall. Without a yes no device gets in,
  although the page says that it serves.

Tried by hand: on macOS (TFTP on port 69) and Linux (on port 6969) with whole downloads by TFTP and HTTP over the network; on Windows on the computer itself, not yet
from another one. Receiving files is covered by automatic tests; by hand only that it is refused while it is off. The servers
were also tried with tftp-hpa, BusyBox, curl, wget and the tftp command of macOS. Not yet tried with a real switch.
