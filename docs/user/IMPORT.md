# Importing sessions

Hosts > Import. MobaXterm, PuTTY, SecureCRT, Xshell, WindTerm and CSV tables have their own entries. For every other
program choose **Other programs…** and pick its file or folder: MyXterm tells by the content which program wrote it.

Nothing is saved before you have seen the summary and pressed Import. Importing the same file again adds nothing twice.
Passwords and private keys are never read from these files; the summary says how many passwords were there. Programs,
start commands, proxies and port forwardings of a file are not taken over; the summary names them.

| Program | Where the file is | What comes over | What doesn't |
|---|---|---|---|
| mRemoteNG | `%APPDATA%\mRemoteNG\confCons.xml`, or File > Export to File (XML) | Folders, inherited settings; SSH (version 2), Telnet, RDP, VNC, HTTP and HTTPS; host, port, user (with domain for RDP), description | Rlogin, RAW and other kinds, SSH version 1, PuTTY session settings, SSH tunnels, RD gateway, external tools |
| Remmina | Linux: `~/.local/share/remmina` (the whole folder, or one `.remmina` file) | Groups; SSH, SFTP (as SSH), RDP, VNC; server, port, user, domain, key path | SSH tunnels (a tunnel on the server itself: the whole entry), gateway, shared folders, commands |
| Tabby | `config.yaml` in `%APPDATA%\tabby`, `~/.config/tabby` or `~/Library/Application Support/tabby` | SSH and Telnet profiles, groups, jump hosts, key file, agent and X11 forwarding | Serial and local profiles, defaults of groups and profiles, proxies, scripts, forwardings. With "Encrypt config file" on, nothing: turn it off in Settings > Vault |
| electerm | The JSON file made by exporting the bookmarks | Groups; SSH (with jump hosts), Telnet, RDP, VNC, serial, web | FTP, SPICE and local bookmarks, keys kept inside the file, proxies, tunnels, commands |
| Remote Desktop | A `.rdp` file, or a folder of them | Name of the file, computer, port, user and domain, full screen | RD gateway, start programs, shared drives |
| KiTTY | A registry export of `HKCU\Software\9bis.com\KiTTY`, or the portable `Sessions` folder | As PuTTY, plus KiTTY's folder | The automatic command, the password |
| SuperPuTTY | `Sessions.XML` in SuperPuTTY's settings folder | Folders; SSH, Telnet, RDP, VNC; host, port, user | Settings of the PuTTY session it names, extra arguments |
| Termius and other lists | A CSV table (see Hosts > Import > CSV table) | Columns such as `Groups`, `Label`, `Hostname/IP`, `Protocol`, `Port`, `Username` | Tags, keys kept in the table, passwords |

Not imported: Remote Desktop Manager (its export format is not published) and Royal TS (its documents are not a
published format; its JSON format is for importing into Royal TS only).

The importers were written from each program's published source code or documentation and tried with files made for
the tests, **not with files written by the programs themselves**. Termius publishes no list of its CSV columns.
