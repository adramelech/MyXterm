# Packet capture

Network tools > **Packet capture** records what goes over a network card into a `.pcap` file, on this computer or on a Linux, BSD
or macOS host over its SSH tab. MyXterm starts the program that is there (Wireshark's `dumpcap` or `tcpdump`) and writes the file.
It installs nothing.

1. **Where**: this computer, or a host with an open SSH tab. The hosts are those of tabs on MyXterm's own SSH engine. The host needs
   a Unix shell and `tcpdump`, so only servers with OpenSSH or Dropbear are offered, and not Windows.
2. **Network card**: **List cards** asks the program. On a Linux host, `any` means all of them.
3. **Filter**: in the language of tcpdump, such as `host 192.0.2.1 and port 53` or `not port 22`. Empty records everything.
   MyXterm's own SSH connection is left out. If the host doesn't say which one that is, MyXterm asks for a filter; what you enter then
   has to leave it out, such as `not port 22`.
4. **Stops after**: a time (1 to 60 minutes) or a size (10 MB to 1 GB), whichever comes first.
5. **Start…** asks where to save the file. On a PROD host you press twice.

The page counts packets while it records. **Stop** ends it, and so does closing the Network tools tab. When the connection breaks or
the disk is full, the file keeps the whole packets up to then and stays named on the page. **Delete the file** removes it for good.

The program on a host ends when you stop, when the connection is gone, and at the latest ten seconds after the chosen time. If MyXterm
doesn't see it end within two seconds, the page says so; `pgrep -l tcpdump` on the host shows whether it still runs. If MyXterm itself
crashes on Windows, `dumpcap` runs on until the chosen time.

The file holds everything that goes over the wire, passwords of unencrypted logins too. On macOS and Linux only your user can read
it. On Windows it has the rights of its folder, so choose one that only you can read. Don't save it in a folder that is synced to a
cloud. Capture only where you are allowed to.

**Open in Wireshark** opens the file, if Wireshark is installed. Wireshark takes every packet apart, so be careful with a capture from
a host that you don't trust.

## Rights

Listening on a network card needs a right that systems don't give to everybody. MyXterm never asks for it by itself; it says what
is missing:

- **macOS**: Wireshark's installer has **ChmodBPF**, which allows it for your user.
- **Linux**: be in the group `wireshark` (Debian and Ubuntu: first `sudo dpkg-reconfigure wireshark-common`), then sign in again.
- **Windows**: Wireshark with Npcap, not installed "for administrators only".
- **On a host**: sign in as a user who may, or switch on **Use sudo there**. It works only if sudo
  allows `tcpdump` without a password (`NOPASSWD`); a password that you typed for sudo in the terminal doesn't count. Before it
  records, MyXterm starts a tcpdump that listens to nothing and ends it again. If that doesn't work, it starts nothing and says so;
  then sudo has to allow `kill` without a password too. So each capture shows twice in the host's sudo log. If sudo there keeps what
  programs print (`log_output`), the host keeps a copy of the capture.

Tried by hand from Windows and Linux with a Linux host over SSH, with and without sudo (1.9.16 and 1.9.17). Not yet tried by hand:
**Open in Wireshark**, the network cards of a Windows computer, and a Mac with ChmodBPF.
