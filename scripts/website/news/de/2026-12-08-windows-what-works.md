---
title: "Kostenloser SSH-Client für Windows: 0.1.0"
slug: windows-what-works
publish: 2026-12-08
kind: announcement
summary: MyXterm 0.1.0, ein kostenloser SSH-Client mit SFTP für Windows 10 und 11: MSI, Zip oder Scoop, PowerShell- und WSL-Tabs, RDP, offene Punkte.
image: assets/os/windows-hosts-dark.png
image_alt: Die Seite Hosts unter Windows 11 mit gespeicherten, mit PROD, STG und LAB markierten Sessions, dunkles Theme.
image_caption: Windows 11, 6. Dezember 2026. Demo-Hosts auf Dokumentationsadressen.
source: c871430e8463
---

MyXterm 0.1.0 ist ein kostenloser Open-Source-SSH-Client mit SFTP-Browser für Windows 10 und 11 auf x64-PCs. Dieser Beitrag ist die Kurzfassung: was funktioniert, wie Sie es installieren und was wir noch nicht getestet haben. Alles im Detail, von WSL-Tabs bis zu COM-Ports, steht im neuen Leitfaden [MyXterm unter Windows](/articles/myxterm-on-windows).

## Installation

- **Installer:** Die `.msi` installiert für alle Benutzer nach `C:\Program Files\MyXterm` und aktualisiert direkt über die vorhandene Installation. Für eine stille Installation: `msiexec /i <file>.msi /qn`.
- **Portabel:** Das `.zip` braucht weder einen Installer noch Administratorrechte. Sessions, Einstellungen und vertrauenswürdige Hosts liegen in einem Ordner `data` neben `myxterm.exe`, sodass es auch von einem USB-Stick läuft.
- **Scoop:** `scoop bucket add myxterm https://github.com/adramelech/scoop-bucket`, dann `scoop install myxterm/myxterm`.
- **Microsoft Store:** am 4. Dezember eingereicht und noch in der Zertifizierung.

Die Windows-Dateien sind noch nicht code-signiert, deshalb zeigt SmartScreen „Der Computer wurde durch Windows geschützt“ (Windows protected your PC). Prüfen Sie die Datei gegen `SHA256SUMS`, wählen Sie dann **Weitere Informationen** (More info) und **Trotzdem ausführen** (Run anyway). Alle Dateien finden Sie auf der [Download-Seite](/download-windows).

## Was funktioniert

- **Lokale Tabs:** standardmäßig PowerShell 7 oder Windows PowerShell; cmd, Git Bash, MSYS2, Cygwin und jede WSL-Distribution in der Shell-Auswahl.
- **SSH:** standardmäßig die eingebaute Engine, weil der OpenSSH-Client in Windows eine Verbindung nicht zwischen Bereichen teilen kann; das System-OpenSSH lässt sich pro Session wählen. Host-Keys werden bei der ersten Verbindung geprüft und in derselben `known_hosts`-Datei wie bei OpenSSH gespeichert.
- **Files und Commander:** SFTP neben dem Terminal über dieselbe Verbindung und ein Zwei-Panel-Kopieren zwischen PC und Server.
- **Remote Desktop** in einem Tab (noch experimentell) oder, wenn Sie das vorziehen, in der Remotedesktopverbindung. VNC öffnet sich in Ihrem VNC-Viewer; ein eingebauter VNC-Tab steht auf der [Roadmap](/roadmap). Serielle Konsolen an COM-Ports.
- **Passwörter** in der Windows-Anmeldeinformationsverwaltung, nie in einer Datei.
- **Kürzel** mit Ctrl+Shift, wie im Windows Terminal. AltGr-Zeichen wie @ und { funktionieren in Terminals.

Jede Version seit 0.1.0-rc.1 wurde vor der Veröffentlichung von Hand unter Windows 11 und Windows Server 2022 getestet, darunter SSH, SFTP und Remote Desktop. Bei Release Candidate 5 umfasste das den Installer, PowerShell- und cmd-Tabs, Teilungen, SSH mit Schlüssel, SFTP, eine Portweiterleitung und ein SOCKS-Proxy. Diese Screenshots stammen vom 6. Dezember von Windows 11, mit SSH zum selben PC:

![Zwei PowerShell-Bereiche in einem Tab, beide mit LOCAL markiert](/assets/os/windows-terminal-split-dark.png)
![Karte für einen neuen Host-Key mit dem SHA256-Fingerprint und den Schaltflächen Trust and save, Trust once und Cancel](/assets/os/windows-hostkey-dark.png)
![Ein SSH-Terminal mit dem Files-Panel (SFTP) daneben](/assets/os/windows-files-dark.png)
![Commander: dieser PC und der Server nebeneinander, mit einer verifizierten Kopie](/assets/os/windows-commander-dark.png)
![Das Schließen eines PROD-Tabs fragt vorher nach](/assets/os/windows-prod-strip-dark.png)

## Bekannte Einschränkungen

- Noch keine Code-Signierung und kein ARM64-Build.
- Unter Windows noch nicht von Hand getestet: seriell mit einem echten Adapter, X11-Forwarding, Anzeigeskalierung von 125 % und 150 % sowie das Aktualisieren aus der App heraus.
- Kürzel mit Shift und einer Satzzeichentaste folgen dem US-Layout: Auf einem deutschen Layout öffnet Ctrl+Shift+, die Settings nicht.

## Sagen Sie uns Bescheid

Haben Sie ein Problem gefunden, oder funktioniert auf Ihrem PC etwas anders? Starten Sie eine [GitHub Discussion](https://github.com/adramelech/MyXterm/discussions) oder öffnen Sie ein [Issue](https://github.com/adramelech/MyXterm/issues). Die meisten Korrekturen erscheinen innerhalb von Stunden bis Tagen.
