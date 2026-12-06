---
title: "MyXterm unter macOS: Was heute funktioniert"
slug: macos-what-works
publish: 2026-12-11
kind: announcement
summary: MyXterm 0.1.0 auf dem Mac: notarisierte .dmg oder Homebrew, OpenSSH und ~/.ssh/config, Passwörter im Schlüsselbund, ⌘-Kürzel, RDP im Tab und bekannte Grenzen.
image: assets/shots1120/hosts-dark.png
image_alt: Die Seite Hosts auf einem Mac mit gespeicherten, mit PROD, STG und LAB markierten Sessions, dunkles Theme.
image_caption: macOS, 6. Dezember 2026. Demo-Hosts auf Dokumentationsadressen.
source: 0f357ceb9e3a
---

MyXterm wird auf einem Mac entwickelt, und 0.1.0 läuft auf Macs mit Apple Silicon. Hier steht, was funktioniert, wie Sie es installieren und was noch nicht getestet ist. Die Details, von Gatekeeper bis zu den Namen serieller Geräte, stehen im neuen Leitfaden [MyXterm unter macOS](/articles/myxterm-on-macos).

## Installation

- **Homebrew:** `brew install --cask adramelech/tap/myxterm`, und zum Aktualisieren `brew upgrade --cask myxterm`.
- **Disk-Image:** die `.dmg` von der [Download-Seite](/download-macos); ziehen Sie MyXterm auf Programme (Applications). Ein `.zip` mit derselben App liegt ebenfalls bereit.

Die App ist mit einer Developer ID signiert und von Apple notarisiert, sodass macOS nur einmal fragt, ob eine aus dem Internet geladene App geöffnet werden soll. Die Datei können Sie trotzdem mit `shasum -a 256` gegen `SHA256SUMS` prüfen.

## Was funktioniert

- **SSH** standardmäßig über Ihr System-OpenSSH, sodass `~/.ssh/config`, Ihr Agent und Ihre Schlüssel wie im Terminal funktionieren. Die Hosts aus `~/.ssh/config` werden in der Seitenleiste aufgelistet. Die eingebaute Engine lässt sich pro Session wählen.
- **Files und Commander:** SFTP neben dem Terminal über dieselbe Verbindung und ein Zwei-Panel-Kopieren zwischen Ihrem Mac und dem Server.
- **Passwörter** in Ihrem Schlüsselbund „Anmeldung“, nicht mit iCloud synchronisiert und nie in einer Datei. Secure Keyboard Entry ist aktiv, solange ein Passwortfeld die Tastatur hat.
- **Kürzel** mit ⌘, eine native Menüleiste und Option as Meta, wenn Sie es möchten.
- **Remote Desktop** in einem Tab, sodass der Desktop eines Windows-Servers neben Ihren SSH-Sessions liegt.
- **Serielle Konsolen** an `/dev/cu.*`-Geräten und X11-Forwarding mit XQuartz.

Diese Screenshots stammen vom 6. Dezember von macOS, verbunden mit den Laborrechnern des Projekts:

![Eine in zwei Bereiche geteilte SSH-Session, mit geöffnetem Files-Panel bei /etc auf dem Server](/assets/remote/ssh-files.png)
![Karte für einen neuen Host-Key mit dem SHA256-Fingerprint](/assets/shots1120/hostkey-dark.png)
![Commander: der Ordner Programme dieses Macs und /var/log des Servers nebeneinander](/assets/remote/ssh-commander.png)
![Eine SSH-Session, auf dem Identitätsstreifen, dem Tab und der Statusleiste mit PROD markiert](/assets/shots1120/prod-strip-dark.png)
![Ein Windows-11-Desktop über Remote Desktop in einem MyXterm-Tab](/assets/remote/rdp-windows.png)

## Bekannte Einschränkungen

- Kein Intel-Build, und unter macOS vor 26 wurde nichts getestet.
- X11-Forwarding ist teilweise umgesetzt, und der Remote-Desktop-Tab kann sich noch nicht mit GNOME Remote Desktop verbinden.
- Der Terminal-Zoom wird nach einem Neustart nicht gespeichert.
- Seriell wurde an einem virtuellen Portpaar getestet, nicht mit einem echten USB-Adapter.

## Sagen Sie uns Bescheid

Etwas Merkwürdiges auf Ihrem Mac? Starten Sie eine [GitHub Discussion](https://github.com/adramelech/MyXterm/discussions) oder öffnen Sie ein [Issue](https://github.com/adramelech/MyXterm/issues). Die meisten Korrekturen erscheinen innerhalb von Stunden bis Tagen.
