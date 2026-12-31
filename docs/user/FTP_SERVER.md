# FTP server: files for devices that know nothing better

Network tools > **Servers** > **FTP** hands out one folder to old switches, firewalls and server boards. Nothing is encrypted:
whoever is on the way can read the password and the files. If the device can do SFTP or scp, use the SSH server. It is off until
you press **Start**, and after a restart of MyXterm nothing listens.

1. Choose a **folder** and the **address** the device can reach. "This computer only" is chosen at first.
2. **Password**: a new one at each start, or your own with 12 characters or more. Never one that opens anything else. The user name is `myxterm`.
3. Press **Start**. On a Cisco switch, for example:

       copy ftp://myxterm:PASSWORD@192.0.2.17/image.bin flash:

The port is 21. If the system keeps it for administrators, the page offers 2121; the device must be told that port, too.

**Devices may also send files here** switches uploads on. **Devices without a sign-in may come in, too** lets them in as
"anonymous": then everybody who reaches the address can read the folder.

## What to keep in mind

- The password belongs to the first computer that signs in with it: read on the way, it opens nothing from another address. If
  another device needs it, press **New password** or start again.
- Data goes over another port: 50100 to 50115 (passive), or to one that the device names (active). A firewall must let both through.
  Active mode leads only to the device that asks, never to this computer itself.
- In passive mode another program on the device, or anybody who can use its address, could take a file's connection before the
  device does. FTP has no cure for that; SFTP and scp don't have the problem.
- Files and folders whose name starts with a dot are never handed out, and no link is followed.
- Nothing can be deleted or renamed over FTP, also not what the device itself sent. A client that sends to a temporary name and
  renames the file afterwards needs that switched off.
- An upload that breaks off leaves nothing. What came in has a mark "from elsewhere" on macOS and Windows; Linux has no such mark.
- There is no FTPS.

Tested automatically on one computer. Not yet tried with a real device.
