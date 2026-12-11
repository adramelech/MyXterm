---
title: "Umstieg von MobaXterm: Ihre Sitzungen in einer Minute"
slug: moving-from-mobaxterm
publish: 2026-12-16
kind: announcement
summary: MobaXterm-Sitzungen exportieren, in MyXterm importieren und sich zurechtfinden: was mitkommt, was nie mitkommt und was 0.1.2 ergänzt.
source: 910b39e42a47
---

Sie kommen von MobaXterm? Ihre Hosts müssen Sie nicht neu eintippen. Die ausführliche Anleitung mit Quellen steht unter [So ziehen Sie Ihre MobaXterm-Sitzungen auf einen Mac oder unter Linux um](/articles/move-mobaxterm-sessions-to-mac-linux).

## 1. Sitzungen aus MobaXterm holen

MyXterm liest eine von zwei Dateien:

- **Einen Export.** Klicken Sie in der Seitenleiste von MobaXterm mit der rechten Maustaste auf einen Sitzungsordner und wählen Sie „Export sessions from this folder“ (der oberste Ordner nimmt alles mit). Sie erhalten eine `.mxtsessions`-Datei.
- **Die MobaXterm.ini selbst.** Laut Mobateks Dokumentation liegt sie im Ordner MobaXterm unter Dokumente (installierte Version) oder neben dem Programm (portable Version). Schließen Sie MobaXterm, bevor Sie sie kopieren.

`.mobaconf`-Dateien und Registry-Exporte werden nicht gelesen. Die Datei enthält Ihre Hosts und Benutzernamen, übertragen Sie sie also nur über einen Weg, dem Sie vertrauen.

## 2. Importieren

Installieren Sie MyXterm von der [Download-Seite](/download), wählen Sie **Session › Import from MobaXterm…** (oder **Import** auf der Seite Hosts) und dann die Datei. Eine Übersicht zeigt, was gespeichert wird, was übersprungen wird und warum, und welche Einstellungen nicht übernommen werden. Gespeichert wird erst, wenn Sie auf Import drücken, und ein erneuter Import derselben Datei legt keine Duplikate an.

**Was in 0.1.1 mitkommt:** SSH-Sitzungen mit Name, Ordnern, Host, Port und Benutzername; SSH-Gateways als Jump-Host-Kette in derselben Reihenfolge; Kommentare als Sitzungsnotizen.

**Was nicht mitkommt:**

- **Passwörter, niemals.** MyXterm liest nur die Sitzungsabschnitte und entschlüsselt nichts. Geben Sie jedes Passwort einmal ein; „Remember this password“ legt es im Schlüsselbund des Betriebssystems ab.
- **Pfade zu privaten Schlüsseln, ein Befehl beim Anmelden, Gateway-Schlüssel und Proxy-Einstellungen.** Sie werden als nicht übernommen gezählt; wählen Sie Ihren Schlüssel neu.
- **Andere Sitzungsarten:** Telnet, seriell, SFTP, FTP, Shells und in 0.1.1 auch RDP und VNC werden übersprungen und nach Art gezählt.

## Neu in 0.1.2

Stand 11. Dezember ist 0.1.2 zusammen mit den [Korrekturen, die Nutzer sich gewünscht haben](/news/first-week-user-requests), in Prüfung und noch nicht erschienen. Zwei Änderungen am Import:

- **RDP- und VNC-Sitzungen** kommen mit Host, Port, Benutzername (RDP), Ordner und Kommentar. Sitzungen hinter einem SSH-Gateway oder RD Gateway werden mit Begründung übersprungen, statt über einen anderen Weg zu verbinden.
- **Sitzungen mit gespeicherten MobaXterm-Anmeldedaten**, deren Benutzer als `[admin]` erscheint, erhalten den Benutzernamen `admin`. 0.1.1 behält die Klammern; korrigieren Sie den Benutzernamen bis dahin von Hand.

## Die Aufteilung, die Sie kennen

- **Sitzungsleiste** links mit Ihren Ordnern; ein Doppelklick öffnet eine Sitzung.
- **Files-Panel** neben dem Terminal, auf derselben SSH-Verbindung wie sein Tab. MobaXterms „Follow SSH path“ heißt hier „Follow terminal folder“: In 0.1.1 muss die Shell ihren Ordner melden (OSC 7); ab 0.1.2 funktioniert es auf Linux-Servern ohne Einrichtung.
- **Tabs und geteilte Bereiche**, bis zu neun Bereiche pro Tab. Aus MultiExec wird **Multi-input**, PROD-Bereiche sind standardmäßig ausgenommen.

Was anders ist:

- Kein eingebauter X-Server: X11 geht an den Ihres Systems, etwa XQuartz, Xorg oder VcXsrv. Keine mitgelieferten Unix-Werkzeuge unter Windows: Lokale Tabs starten Ihre eigenen Shells.
- Markieren Sie Produktionshosts als PROD, dann zeigt jeder Bereich das auf seinem Identitätsstreifen, mit zusätzlichen Bestätigungen.
- Makros, ein eingebauter VNC-Tab und Plugins sind geplant, nicht gebaut. Remote Desktop im Tab funktioniert, ist aber noch experimentell.

## Schreiben Sie uns

Hat die Übersicht eine Sitzung übersprungen, die sie hätte lesen sollen? [Eröffnen Sie ein Issue](https://github.com/adramelech/MyXterm/issues) mit der übersprungenen Zeile, ohne Hosts und Namen, oder starten Sie eine [GitHub Discussion](https://github.com/adramelech/MyXterm/discussions). Korrekturen kommen meist innerhalb von Stunden bis Tagen.
