---
title: Release-Pakete für jedes Betriebssystem und welche davon signiert sind
slug: release-packages-and-signing
publish: 2027-03-29
summary: Ein Release-Lauf baut Pakete für macOS, Windows und Linux. Die Mac-App ist signiert und notarisiert, Windows und Linux noch nicht. Was das heißt und der Plan.
source: 0a95ac7cd203
---

Seit dem 28. November 2026 erzeugt der Release-Workflow von MyXterm echte installierbare Pakete, nicht nur Zip-Dateien ([503740a](https://github.com/adramelech/MyXterm/commit/503740a)). Der erste Release Candidate, [v0.1.0-rc.1](https://github.com/adramelech/MyXterm/releases/tag/v0.1.0-rc.1), ist am 3. Dezember 2026 daraus entstanden. Dieser Beitrag beschreibt den Stand an diesem Tag.

## Was gebaut wird

Aus einem Lauf von `release-build.yml`, mit dem Profil `release` und vollständiger Link-Time-Optimierung:

| Betriebssystem | Dateien |
|---|---|
| Linux x86_64 | `.tar.gz`, `.deb`, `.rpm`, AppImage |
| macOS Apple silicon | `.zip` und `.dmg` (MyXterm.app mit einem Link auf „Programme“) |
| Windows x86_64 | `.zip`, `.msi` (Installation für alle Benutzer mit Eintrag im Startmenü) und ein `.msix` für den Microsoft Store |

Eine Datei `SHA256SUMS` deckt sie alle ab. Unter Linux gibt es einen Desktop-Eintrag und AppStream-Metadaten, und das Fenster meldet die ID `org.myxterm.MyXterm`, damit Docks es seinem Starter zuordnen ([d2ab4b7](https://github.com/adramelech/MyXterm/commit/d2ab4b7)). Die Paketierungswerkzeuge sind auf exakte Versionen festgelegt, und das AppImage-Werkzeug samt Laufzeit wird vor der Verwendung gegen hinterlegte SHA-256-Summen geprüft.

Der Workflow testet, was er baut: die Paket-Metadaten, das AppImage, das eingehängte `.dmg` sowie Installation, Start und Deinstallation des MSI. Seit dem 3. Dezember wird außerdem jedes Linux-Paket einmal gestartet, nachdem die portablen Pakete in den Tests des Release Candidate beim Start abgestürzt waren ([#107](https://github.com/adramelech/MyXterm/pull/107)).

Das Pushen eines `v*`-Tags endet in einem **Entwurf** eines Pre-Release, der privat bleibt, bis er geprüft und von Hand veröffentlicht wird. Jeder Merge in den Hauptzweig erzeugt außerdem einen Vorschau-Build, der als Test-Build gekennzeichnet ist.

## Was signiert ist

- **macOS: signiert und notarisiert.** Seit Build 0bbbf8d vom 3. Dezember 2026 sind die App und das `.dmg` mit der Developer ID des Projekts signiert und von Apple notarisiert, mit angeheftetem Ticket ([#98](https://github.com/adramelech/MyXterm/pull/98), [News](/news/mac-signed-and-notarized)). Ein Doppelklick öffnet die App.
- **Windows: noch nicht.** Die SignPath Foundation, die Open-Source-Projekte kostenlos signiert, hat den Antrag vom 28. November 2026 abgelehnt: Das Projekt war noch nicht öffentlich sichtbar genug. Wir werden erneut einen Antrag stellen. Bis dahin meldet SmartScreen „Unbekannter Herausgeber“ (Unknown publisher). MyXterm ist im [Microsoft Store](https://apps.microsoft.com/detail/9P17PJMVCL8P): Microsoft signiert, was der Store ausliefert, daher zeigt eine Installation aus dem Store keine Warnung.
- **Linux: noch nicht.** Die Pakete sind nicht mit GPG signiert. Signierte apt- und dnf-Repositorys sowie Flathub sind später möglich.
- **Update-Hinweise: signiert.** Die Datei, aus der die App von neuen Versionen erfährt, `latest.json`, ist mit dem Release-Schlüssel des Projekts signiert, und die App prüft diese Signatur ([#94](https://github.com/adramelech/MyXterm/pull/94)). RC1 ist das erste Release, das das nutzt.

Den Plan und seinen Stand beschreibt [SIGNING.md](https://github.com/adramelech/MyXterm/blob/main/docs/release/SIGNING.md).

## Bis dahin

Prüfen Sie jeden Download gegen `SHA256SUMS`. Unter Windows ist „Weitere Informationen > Trotzdem ausführen“ (More info > Run anyway) in Ordnung für eine Datei, deren Prüfsumme Sie verifiziert haben. Schalten Sie SmartScreen oder Gatekeeper nicht ab, um MyXterm auszuführen.
