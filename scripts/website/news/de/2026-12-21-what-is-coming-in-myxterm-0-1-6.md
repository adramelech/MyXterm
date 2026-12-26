---
title: Was in MyXterm 0.1.6 kommt
slug: what-is-coming-in-myxterm-0-1-6
publish: 2026-12-21
kind: announcement
summary: Der Plan für MyXterm 0.1.6: MobaXterm-Import mit Passwörtern, Server-Monitor, Einmalcodes, Übertragungswarteschlange, Dateivorschau und mehr. Alles ist geplant.
source: af5229f90db6
---

*Dieses Release erschien am 27. Dezember 2026 als [MyXterm 1.0.0](/docs/changelog#v1.0.0). Der Plan darunter bleibt, wie er geschrieben wurde.*

Das ist der Plan für MyXterm 0.1.6, das Release nach 0.1.5. **Alles Folgende ist geplant, nichts davon ist fertig.** Die Reihenfolge kann sich ändern, und kleinere Punkte können auf 0.1.7 rutschen.

## Für 0.1.6 bereits gemergt

- Portable Windows-Kopien können sich wieder selbst aktualisieren ([#435](https://github.com/adramelech/MyXterm/issues/435)). Der Updater in der App ist repariert.
- Die Website liefert jetzt eine signierte Kopie der Update-Metadaten, sodass Update-Prüfungen auch dann funktionieren, wenn GitHub langsam oder gesperrt ist.

## Geplant für 0.1.6

1. **MobaXterm-Import mit gespeicherten Passwörtern und Schlüsselpfaden.** Nur auf Wunsch. Sie geben Ihr MobaXterm-Master-Passwort ein, die Passwörter landen direkt im Schlüsselbund des Betriebssystems, und nichts Entschlüsseltes wird auf die Festplatte geschrieben.
2. **Server-Monitor** für eine SSH-Session: CPU, Arbeitsspeicher, Festplatte, Netzwerk und die aktivsten Prozesse. Nur lesend; abgefragt wird nur, solange das Panel offen ist.
3. **Einmalcodes (TOTP und HOTP)** im Schlüsselbund des Betriebssystems, mit QR-Import. Ein Code wird nur für den Host eingetragen, an den er gebunden ist.
4. **Übertragungswarteschlange** mit Pause, Fortsetzen und Wiederholen.
5. **Vorschau entfernter Dateien** ohne Download: Text, JSON, CSV und Bilder.
6. **Zeitstempel** neben den Terminalzeilen; ein Klick auf eine IP-Adresse oder host:port öffnet eine Session.
7. **Hintergrundbild und Transparenz** für das Terminal. Standardmäßig aus. Die Identitätsleiste des Hosts und die PROD-Markierungen bleiben immer deckend.
8. **Import aus Xshell und WindTerm.**
9. **Verschlüsselter Export aller Einstellungen** in eine Datei. Passwörter bleiben draußen, solange Sie „Geheimnisse einschließen“ nicht ankreuzen; mit dem Haken liegen sie in der verschlüsselten Datei.
10. **Seitenleiste Sessions:** Größe per Ziehen ändern (die Breite wird gemerkt), manuelle Ordnerreihenfolge und eigene Abschnittsüberschriften ([#448](https://github.com/adramelech/MyXterm/issues/448)).
11. **Windows-Builds für ARM64** und ein Linux-Build für ältere Systeme (glibc 2.31, Ubuntu 20.04).
12. VNC-Korrekturen für TurboVNC ([#445](https://github.com/adramelech/MyXterm/issues/445), [#422](https://github.com/adramelech/MyXterm/issues/422)) und kleinere Korrekturen aus GitHub-Meldungen.

## Später, in 0.1.7

Docker-Panel, verschlüsselte Synchronisierung mit Ihrem eigenen WebDAV oder S3, App-Sperre, Tray-Symbol und Notizen pro Session.

Die [Roadmap](/roadmap#planned-0-1-6) enthält dieselbe Liste. Fehlt Ihnen etwas oder haben Sie einen Fehler gefunden? Starten Sie eine Diskussion in [GitHub Discussions](https://github.com/adramelech/MyXterm/discussions) oder [eröffnen Sie ein Issue](https://github.com/adramelech/MyXterm/issues). Meist beheben wir Fehler in Stunden, spätestens in wenigen Tagen.
