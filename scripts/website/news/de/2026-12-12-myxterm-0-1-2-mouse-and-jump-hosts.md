---
title: MyXterm 0.1.2: die Maus in mc und vim, Jump-Hosts bleiben erhalten
slug: myxterm-0-1-2-mouse-and-jump-hosts
publish: 2026-12-12
kind: announcement
summary: MyXterm 0.1.2 bringt die Maus in mc, htop, vim und tmux, behält die Jump-Hosts aus ~/.ssh/config und behebt, was Nutzer nach 0.1.0 gemeldet haben.
source: 665698d1261f
---

[MyXterm v0.1.2](https://github.com/adramelech/MyXterm/releases/tag/v0.1.2) ist auf GitHub veröffentlicht. Es behebt, was Nutzer nach [0.1.1](/news/myxterm-0-1-1-terminal-scrollbar) gemeldet haben. Danke an alle, die geschrieben haben, und an den Nutzer, der eine Korrektur für [#196](https://github.com/adramelech/MyXterm/issues/196) samt Tests geschickt hat.

## Neu

- **Die Maus in Terminalprogrammen.** Midnight Commander, htop, vim mit `mouse=a` und tmux erhalten jetzt Klicks, Ziehen und das Mausrad, wenn sie die Maus anfordern ([#220](https://github.com/adramelech/MyXterm/issues/220)). Halten Sie **Shift** gedrückt, um Text zu markieren oder wie bisher zurückzuscrollen. Von Hand geprüft unter Windows 11, Linux und macOS.
- **Das Fenster merkt sich Größe und Position** und kommt maximiert oder im Vollbild zurück, falls es das war ([#212](https://github.com/adramelech/MyXterm/issues/212)).
- **RDP- und VNC-Sessions im MobaXterm-Import**, mit Host, Port, Benutzername (RDP), Ordner und Kommentar. Sessions hinter einem SSH-Gateway oder einem RD Gateway werden mit Begründung übersprungen. Passwörter werden weiterhin nie importiert.

## Behoben

- Hosts aus `~/.ssh/config` umgingen ihren Jump-Host, wenn er per `ProxyCommand`, in einem Platzhalterblock wie `Host *.lab` oder in einem `Match`-Block gesetzt war ([#205](https://github.com/adramelech/MyXterm/issues/205)). Jeder Host wird jetzt so aufgelöst, wie `ssh` ihn auflöst. Ein Host, dessen Route MyXterm nicht sicher kennt, wird nicht importiert, und eine Meldung nennt ihn.
- Das Files-Panel folgte dem Terminal-Ordner nicht, wenn die Shell ihn nicht per OSC 7 meldet, etwa bei Standard-bash ([#207](https://github.com/adramelech/MyXterm/issues/207)). Bei Linux-Servern fragt es jetzt auf einem eigenen Kanal den Server, wenn Sie die Eingabetaste drücken; nichts wird in Ihr Terminal getippt.
- MobaXterm-Sessions mit gespeicherten Zugangsdaten wurden mit dem Benutzernamen `[admin]` importiert; jetzt ist es `admin`.
- Eine abgelehnte Anmeldung nennt jetzt die Methoden, die der Server angeboten hat ([#208](https://github.com/adramelech/MyXterm/issues/208)); der dort gemeldete Fehler wird noch untersucht.
- Einstellungen und die übrigen Tool-Seiten scrollen, wenn sie höher als das Fenster sind ([#175](https://github.com/adramelech/MyXterm/issues/175), [#203](https://github.com/adramelech/MyXterm/issues/203)).
- Auf kleinen oder skalierten Bildschirmen lag die Titelleiste des ersten Fensters oberhalb des Bildschirms ([#221](https://github.com/adramelech/MyXterm/issues/221)). Das Fenster passt jetzt hinein.
- Manche Texte der Tunnels-Seite waren in den Themes Dark und High contrast schwarz ([#219](https://github.com/adramelech/MyXterm/issues/219)).
- Ein SSH-Tab mit dem System-OpenSSH konnte mit „too long for Unix domain socket“ enden ([#196](https://github.com/adramelech/MyXterm/issues/196)).
- RDP zu einem Windows Server mit Remote-Desktop-Lizenzierung schlug mit „invalid securityHeaderFlags“ fehl ([#199](https://github.com/adramelech/MyXterm/pull/199)). Von Hand gegen einen solchen Server geprüft.
- Das Microsoft-Store-Paket folgt jetzt der Virtualisierungsrichtlinie des Stores ([#209](https://github.com/adramelech/MyXterm/pull/209)) und braucht deshalb Windows 11. Unter Windows 10 nutzen Sie das .msi-, das zip- oder das winget-Paket.
- Tippen an einem COM-Port unter Windows stockte, solange der Port auf Daten wartete ([#217](https://github.com/adramelech/MyXterm/issues/217)).
- Schließen des Fensters mit seinem X-Knopf schließt Sitzungsprotokolle jetzt ab, wie Beenden.

Die [Release Notes](/docs/changelog#v0.1.2) enthalten jeden Eintrag, auch ein Sicherheitsupdate des P-521-Signaturcodes.

## Noch nicht getestet

- Seriell unter Windows, die Socket-Korrektur und die Anpassung auf kleinen Bildschirmen: nur automatisierte Tests.
- Markieren mit Shift+Ziehen über mc, htop, vim und tmux: nur automatisierte Tests.
- Größe und Position des Fensters: von Hand auf macOS geprüft, maximiert auch auf Linux; nicht unter Windows.
- Die beiden Importe: von Hand mit Testdateien geprüft, nicht über einen echten Jump-Host.
- Follow terminal folder: noch nicht auf Check Point.
- Die Farben der Tunnels: auf Linux nicht vollständig geprüft.
- Das Store-Paket: noch nicht aus dem Store installiert.

## Aktualisieren

Laden Sie 0.1.2 von der [Download-Seite](/download) herunter. Prüfen Sie jeden Download gegen `SHA256SUMS` ([so geht es](/articles/is-myxterm-safe-to-install)).

Fehlt noch etwas oder stimmt etwas nicht? Starten Sie eine Diskussion in [GitHub Discussions](https://github.com/adramelech/MyXterm/discussions) oder [eröffnen Sie ein Issue](https://github.com/adramelech/MyXterm/issues). Wir antworten meist innerhalb weniger Stunden, spätestens nach ein paar Tagen.
