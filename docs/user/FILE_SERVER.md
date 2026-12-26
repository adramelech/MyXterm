# File server for switches and other devices (TFTP, HTTP)

Network tools > **File server** hands out one folder to the devices in your network, for firmware images and configuration
files. It is off until you press **Start**, and nothing of it is saved: after a restart of MyXterm nothing listens.

1. **Folder**: choose a folder that has only the files for your devices. A whole disk, a home folder and folders with settings
   or programs are refused.
2. **Address**: "This computer only" at first. Choose the address the device can reach; a warning says that everybody who
   reaches it can read the folder. TFTP and HTTP have no sign-in and no encryption.
3. **Servers**: TFTP (port 69), HTTP (port 8080), or both.
4. Press **Start**. The page shows the address to type on the device, for example on a Cisco switch:

       copy tftp://192.0.2.17/c2960.bin flash:
       copy http://192.0.2.17:8080/c2960.bin flash:

   Below it, every transfer is listed with the device's address, how far it is, and why one was refused.

It stops with **Stop**, when the chosen time is over (an hour at first), when you close the Network tools tab, and with MyXterm.
While it listens, the status bar of every window says **SERVING**; a click on it leads to the page. Closing the tab in the
middle of a transfer asks first.

## Receiving files

**Devices may also send files here (TFTP)** is off at first. With it a switch can save its configuration to the folder:
`copy running-config tftp://192.0.2.17/sw-31.cfg`. A file that exists is replaced only with **They may replace files that are
there**. An upload that breaks off leaves nothing behind. One file can have 4 GB. Over HTTP nothing can be sent.

## Who may ask

Empty means private addresses and the network of the chosen address; requests from the internet get no answer. You can write
your own list, such as `192.0.2.31, 198.51.100.0/24`.

Never handed out: anything outside the folder, links (symbolic links, junctions, shortcuts to elsewhere), and names that start
with a dot. HTTP shows a list of a folder with at most 5,000 names.

## When it doesn't work

- **"The system keeps port 69 for administrators"**, on Linux: MyXterm doesn't ask for more rights. Use port 6969 if the
  device can be told a port, or let an administrator allow it: `sysctl net.ipv4.ip_unprivileged_port_start=69`. macOS and
  Windows let every user take port 69.
- **"Port 69 is in use by another program"**: another TFTP server runs. Network tools > Local ports shows which.
- **The device asks and "stopped answering"**: a firewall, or a router that translates addresses (NAT), is between the two.
  TFTP answers from a new port, which these often drop. HTTP goes through.
- **macOS didn't let the answer out**: allow MyXterm in System Settings > Privacy & Security > Local Network.
- **Windows** asks once whether MyXterm may take connections from the network. Without that nothing arrives.

Tried with tftp-hpa, BusyBox, curl, wget and the tftp command of macOS. Not yet tried with a real switch, and not by hand on
Windows.
