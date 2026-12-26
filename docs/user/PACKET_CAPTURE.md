# Packet capture

Network tools > **Packet capture** records what goes over a network card into a `.pcap` file, on this computer or on a Linux, BSD
or macOS host over its SSH tab. MyXterm starts the program that is there (Wireshark's `dumpcap` or `tcpdump`) and writes the file.
It installs nothing.

1. **Where**: this computer, or a host with an open SSH tab. The hosts are those of tabs on MyXterm's own SSH engine.
2. **Network card**: **List cards** asks the program. On a Linux host, `any` means all of them.
3. **Filter**: in the language of tcpdump, such as `host 192.0.2.1 and port 53` or `not port 22`. Empty records everything.
   MyXterm's own SSH connection to the host is always left out.
4. **Stops after**: a time (1 to 60 minutes) or a size (10 MB to 1 GB), whichever comes first.
5. **Start…** asks where to save the file. On a PROD host you press twice.

The page counts packets while it records. **Stop** ends it; the file is complete at any moment, also when the connection breaks.
Closing the Network tools tab ends the capture too. Afterwards **Open in Wireshark** opens the file, if Wireshark is installed.

The file holds everything that goes over the wire, passwords of unencrypted logins too. On macOS and Linux only your user can read
it. Capture only where you are allowed to.

## Rights

Listening on a network card needs a right that systems don't give to everybody. MyXterm never asks for it by itself; it says what
is missing:

- **macOS**: Wireshark's installer has *ChmodBPF*, which allows it for your user.
- **Linux**: be in the group `wireshark` (Debian and Ubuntu: first `sudo dpkg-reconfigure wireshark-common`), then sign in again.
- **Windows**: Wireshark with Npcap, not installed "for administrators only".
- **On a host**: sign in as a user who may, or switch on **Use sudo there**. It works only if sudo asks for no password.

Tried on Linux and with a Linux host over SSH. Not yet tried by hand on Windows, nor on a Mac with ChmodBPF.
