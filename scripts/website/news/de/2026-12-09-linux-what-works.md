---
title: "MobaXterm für Linux? MyXterm 0.1.0"
slug: linux-what-works
publish: 2026-12-09
kind: announcement
summary: MobaXterm gibt es nur für Windows. MyXterm 0.1.0 ist ein kostenloser SSH-Client mit SFTP für Linux: .deb, .rpm, AppImage, Wayland, X11, serielle Ports.
image: assets/os/linux-hosts-dark.png
image_alt: Die Seite Hosts unter Linux mit gespeicherten, mit PROD, STG und LAB markierten Sessions, dunkles Theme.
image_caption: Linux, 6. Dezember 2026. Demo-Hosts auf Dokumentationsadressen.
source: 408f6d5d92db
---

MobaXterm ist ein Windows-Programm, es läuft nicht unter Linux. MyXterm ist eine kostenlose Open-Source-Alternative: ein SSH-Client mit SFTP-Browser, und 0.1.0 läuft auf x64-Linux-Desktops unter Wayland oder X11 mit einem Vulkan-Treiber. Hier steht, was funktioniert, wie Sie es installieren und was noch nicht getestet ist. Die Details, von Fensterregeln bis zur Gruppe `dialout`, stehen im neuen Leitfaden [MyXterm unter Linux](/articles/myxterm-on-linux).

## Installation

- **Debian, Ubuntu, Mint, Pop!_OS:** `sudo apt install ./myxterm_<ver>_amd64.deb`. Behalten Sie das `./`, damit apt die lokale Datei verwendet.
- **Fedora, RHEL und kompatible, openSUSE:** `sudo dnf install ./myxterm-<ver>-1.x86_64.rpm` oder `sudo zypper install` mit derselben Datei.
- **Überall sonst:** das AppImage (es braucht FUSE oder `--appimage-extract-and-run`) oder das portable `.tar.gz`, das seine Daten in einem Ordner neben dem Programm ablegt.

Die Pakete sind noch nicht GPG-signiert; prüfen Sie sie mit `sha256sum -c SHA256SUMS --ignore-missing`. Alle Dateien finden Sie auf der [Download-Seite](/download-linux).

Jede Nacht installiert, startet, aktualisiert und entfernt die CI die Pakete in frischen Containern: die `.deb` unter Ubuntu 22.04, 24.04 und 26.04 sowie Debian 12, die `.rpm` unter Rocky Linux 9, AlmaLinux 9 und Fedora und das AppImage unter Ubuntu 24.04. Von Hand lief MyXterm auf einem Ubuntu-26.04-GNOME-Desktop unter Wayland und X11.

## Was funktioniert

- **SSH** standardmäßig über Ihr System-OpenSSH, sodass `~/.ssh/config`, Ihr Agent und Ihre Schlüssel wie in einem Terminal funktionieren. Die Hosts aus `~/.ssh/config` werden in der Seitenleiste aufgelistet. Die eingebaute Engine lässt sich pro Session wählen.
- **Files und Commander:** SFTP über dieselbe Verbindung und ein Zwei-Panel-Kopieren zwischen Ihrem Computer und dem Server.
- **Passwörter** im Secret Service: GNOME Keyring, KWallet oder KeePassXC. Ohne einen sagt MyXterm das und weicht nie auf eine Datei aus.
- **Serielle Konsolen:** Fügen Sie sich einmal der Gruppe `dialout` hinzu (`uucp` unter Arch) und melden Sie sich neu an.
- **Remote Desktop** in einem Tab (noch experimentell), mit xrdp und Windows-Servern; Remmina oder FreeRDP, wenn Sie das vorziehen. VNC öffnet sich in vncviewer oder Remmina; ein eingebauter VNC-Tab steht auf der [Roadmap](/roadmap).
- **Kürzel** mit Ctrl+Shift, wie im GNOME Terminal.

Diese Screenshots stammen vom 6. Dezember von einem Linux-Desktop, mit SSH zum selben Computer:

![Ein Tab, in zwei Terminal-Bereiche geteilt](/assets/os/linux-terminal-split-dark.png)
![Karte für einen neuen Host-Key mit dem SHA256-Fingerprint](/assets/os/linux-hostkey-dark.png)
![Ein SSH-Terminal mit dem Files-Panel (SFTP) daneben](/assets/os/linux-files-dark.png)
![Commander: dieser Computer und der Server nebeneinander, mit einer verifizierten Kopie](/assets/os/linux-commander-dark.png)
![Eine SSH-Session, auf dem Identitätsstreifen, dem Tab und der Statusleiste mit PROD markiert](/assets/os/linux-prod-strip-dark.png)

## Bekannte Einschränkungen

- Nur x64, noch keine GPG-Signaturen und kein apt- oder dnf-Repository.
- Wayland wird weniger geprüft als X11, und andere Desktops als GNOME nicht von Hand.
- Der Remote-Desktop-Tab kann sich noch nicht mit GNOME Remote Desktop verbinden; X11-Forwarding ist teilweise umgesetzt.
- Seriell mit einem echten Adapter sowie Eingabemethoden wie IBus und fcitx5 sind unter Linux nicht getestet.

## Sagen Sie uns Bescheid

Nutzen Sie eine andere Distribution oder einen anderen Desktop? Erzählen Sie uns, wie es lief. Starten Sie eine [GitHub Discussion](https://github.com/adramelech/MyXterm/discussions) oder öffnen Sie ein [Issue](https://github.com/adramelech/MyXterm/issues); die meisten Korrekturen erscheinen innerhalb von Stunden bis Tagen.
