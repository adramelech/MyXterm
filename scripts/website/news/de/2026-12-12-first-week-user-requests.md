---
title: Was sich Nutzer in der ersten Woche gewünscht haben
slug: first-week-user-requests
publish: 2026-12-12
kind: announcement
summary: Maus in mc und vim, Jump-Hosts aus ~/.ssh/config, ein Fenster, das seinen Platz behält: was nach 0.1.0 gemeldet wurde und wo jeder Punkt steht.
source: 066e0f1c8a74
---

In der Woche nach [0.1.0](/news/myxterm-0-1-0) und [0.1.1](/news/myxterm-0-1-1-terminal-scrollbar) haben Nutzer Issues auf GitHub eröffnet und unter den Beiträgen zum Start kommentiert. Danke an alle, die geschrieben haben, besonders an jene, die Schritte zum Nachstellen, Screenshots oder in einem Fall gleich eine Korrektur mit Tests mitgeschickt haben. Dies ist der Stand vom 11. Dezember 2026.

## Behoben, kommt in 0.1.2

Diese Korrekturen sind geschrieben und werden für das nächste Release, 0.1.2, geprüft, gesammelt in [einem Pull Request](https://github.com/adramelech/MyXterm/pull/232). **0.1.2 ist noch nicht erschienen.** Die meisten Korrekturen sind bisher durch automatische Tests abgedeckt, noch nicht von Hand auf jedem Betriebssystem; die Handtests unter Windows, Linux und macOS folgen vor dem Release.

| Meldung | Was sich in 0.1.2 ändert |
|---|---|
| Die Maus tut nichts in Midnight Commander, htop, vim oder tmux über SSH ([#220](https://github.com/adramelech/MyXterm/issues/220)) | Klicks, Ziehen und das Mausrad erreichen Programme, die die Maus anfordern. Mit gedrückter Umschalttaste markieren Sie Text wie bisher. |
| Ein Host mit `ProxyCommand` in `~/.ssh/config` wurde direkt erreicht, am Jump-Host vorbei ([#205](https://github.com/adramelech/MyXterm/issues/205)) | Hosts werden so aufgelöst wie von `ssh`; ein Host mit unklarer Route wird ausgelassen und genannt, aber nie ohne seinen Jump-Host importiert. |
| Das Files-Panel folgte `cd` nicht ([#207](https://github.com/adramelech/MyXterm/issues/207)) | Auf Linux-Servern folgt es dem Terminalordner ohne jede Einrichtung der Shell. |
| Aus MobaXterm importierte Sitzungen konnten sich nicht anmelden ([#208](https://github.com/adramelech/MyXterm/issues/208)) | Ein Benutzer mit gespeicherten Anmeldedaten wie `[admin]` wird als `admin` importiert. Ein weiterer Anmeldefehler auf einem Server wird noch untersucht. |
| Settings und andere Werkzeugseiten ließen sich nicht scrollen ([#175](https://github.com/adramelech/MyXterm/issues/175), [#203](https://github.com/adramelech/MyXterm/issues/203)) | Sie scrollen, wenn sie höher als das Fenster sind. |
| Das Fenster vergaß Größe und Position ([#212](https://github.com/adramelech/MyXterm/issues/212)); auf kleinen oder skalierten Bildschirmen war seine Titelleiste nicht erreichbar ([#221](https://github.com/adramelech/MyXterm/issues/221)) | Größe, Position und maximierter Zustand werden gespeichert, und das erste Fenster passt auf den Bildschirm. |
| Unlesbarer Text auf der Seite Tunnels in Dark und High Contrast ([#219](https://github.com/adramelech/MyXterm/issues/219)) | Der Text folgt dem Theme. |
| Ein SSH-Tab endet mit „too long for Unix domain socket“ ([#196](https://github.com/adramelech/MyXterm/issues/196)) | Behoben mit dem Patch und den Tests der meldenden Person, bereits gemergt. |
| RDP zu einem Windows-Server mit Remotedesktop-Lizenzierung schlägt fehl | Der RDP-Tab beantwortet die Anfragen des Servers während der Lizenzierung ([#199](https://github.com/adramelech/MyXterm/pull/199)). Mit einem solchen Server noch nicht getestet. |

Außerdem übernimmt der MobaXterm-Import in 0.1.2 auch RDP- und VNC-Sitzungen.

## Wir warten auf Details

Serielle Konsolen frieren bei 115200 und 1,5 MBaud unter Windows ein ([#217](https://github.com/adramelech/MyXterm/issues/217)). Wir haben nach dem USB-Seriell-Chip, der Windows-Version und dem genauen Verhalten gefragt.

## Geplant

Auf der [Roadmap](/roadmap#feedback), noch ohne Termine:

- Tastenkürzel in Settings neu belegen, und Ctrl+PgUp / Ctrl+PgDn an vim durchreichen statt Tabs zu wechseln ([#201](https://github.com/adramelech/MyXterm/issues/201)).
- Ein Panel für den Befehlsverlauf mit Filter, in dem ein Doppelklick den Befehl einfügt ([#202](https://github.com/adramelech/MyXterm/issues/202)).
- Schriften für Terminal und Oberfläche wählen ([#212](https://github.com/adramelech/MyXterm/issues/212)) und eine Standardschriftgröße fürs Terminal ([#225](https://github.com/adramelech/MyXterm/issues/225)).
- Tabs per Drag-and-drop und mit der Tastatur verschieben ([#213](https://github.com/adramelech/MyXterm/issues/213)).
- Ein Terminaltyp pro Sitzung, etwa `vt100` für ältere Netzwerkgeräte ([#220](https://github.com/adramelech/MyXterm/issues/220)).
- Der Text aus der Zwischenablage in der Bestätigung für mehrzeiliges Einfügen ([#226](https://github.com/adramelech/MyXterm/issues/226)).
- Aktive Sitzungen ohne Rückfrage schließen, außer PROD-Sitzungen ([#227](https://github.com/adramelech/MyXterm/issues/227)).
- Gespeicherte Sitzungen per Ziehen in eine eigene Reihenfolge bringen ([#228](https://github.com/adramelech/MyXterm/issues/228)).
- Aus Kommentaren: ein gemeinsamer Sitzungsordner oder eine Sitzungsdatei für ein Team, XMODEM und YMODEM für serielle Konsolen neben dem vorhandenen ZMODEM sowie Snippets und Makros.

WinGet ([#215](https://github.com/adramelech/MyXterm/issues/215)) ist in Arbeit: Das Paket ist eingereicht und wartet auf einen WinGet-Moderator.

## Schreiben Sie uns

Noch etwas? [Eröffnen Sie ein Issue](https://github.com/adramelech/MyXterm/issues) oder starten Sie eine [GitHub Discussion](https://github.com/adramelech/MyXterm/discussions). Korrekturen kommen meist innerhalb von Stunden bis Tagen.
