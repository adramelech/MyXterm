---
title: Die Seite Hosts und der Session-Baum
slug: hosts-page-and-sessions-tree
publish: 2026-11-30
summary: Wo Sie in MyXterm landen: die Seite Hosts mit Karten und Listenansicht und ein Session-Baum mit Ordnern, Typ-Symbolen, Drag and Drop und Rückgängig.
image: assets/shots1120/hosts-dark.png
image_alt: Dunkles Hosts-Fenster mit der Seitenleiste Sessions und Karten mit den Markierungen PROD, STG und LAB.
image_caption: Die Seite Hosts und die Seitenleiste Sessions im dunklen Theme. Fiktive Demodaten.
source: f0871b475c7b
---

> Nachtrag vom 5. Dezember 2026: MyXterm ist nicht mehr Pre-Alpha, sondern Release Candidate 0.1.0-rc.5; ein stabiles Release gibt es noch nicht. Siehe die [Release Notes](/docs/changelog).

MyXterm ist ein kostenloser Open-Source-Arbeitsplatz (Apache-2.0) für alle, die den Tag in Terminals verbringen: lokale Shells, SSH, Dateiübertragung, Tunnel und serielle Konsolen in einem Fenster, für macOS, Windows und Linux. Es ist in Rust auf dem GPUI-Toolkit geschrieben und befindet sich im Pre-Alpha-Stadium. Entwickelt und genutzt wird es auf macOS, die Builds für Windows und Linux kommen aus der CI, und ein signiertes Release gibt es noch nicht. Diese wöchentlichen Beiträge stellen jeweils einen Teil der App vor, mit Links zu den Commits dahinter.

Der erste Beitrag gilt dem Ort, an dem Sie landen: der Liste der Maschinen, mit denen Sie sich verbinden.

## Die Seite Hosts

Der Tab Hosts ist als erster Tab angeheftet. Er kam am 27. November 2026 hinzu ([a18d5de](https://github.com/adramelech/MyXterm/commit/a18d5de)) und wurde am 28. November neu gestaltet ([8b14f13](https://github.com/adramelech/MyXterm/commit/8b14f13)). Jede gespeicherte Session ist eine kompakte Karte mit Namen, Adresse und Hop-Kette (`bastion01 › ops@192.0.2.30`) sowie einer Umgebungsmarkierung. Die Karten sind nach Ordnern gruppiert, und jeder Gruppenkopf fasst zusammen, was darin steckt, Produktion zuerst.

Eine Regel ist wichtiger, als sie aussieht: Ein einfacher Klick wählt eine Karte nur aus, erst ein Doppelklick oder Enter verbindet. Ein versehentlicher Klick kann also keine Produktiv-Session öffnen. Ab mehr als 200 Hosts wechselt die Seite standardmäßig in eine virtualisierte Listenansicht, mit einem Umschalter Cards / List ([17d62a0](https://github.com/adramelech/MyXterm/commit/17d62a0)).

## Der Session-Baum

Die Seitenleiste zeigt denselben Bestand als Baum. Am 28. November wurde sie auf einen zwischengespeicherten Index umgestellt ([4b07f1b](https://github.com/adramelech/MyXterm/commit/4b07f1b)). Der Index wird nur neu aufgebaut, wenn sich der Speicher, der Filter oder die Menge der eingeklappten Ordner ändert, und der Baum wird als virtualisierte Liste mit 28 px hohen Zeilen gezeichnet. Bei einem fiktiven Bestand von 10.000 Sessions in 867 Ordnern dauerte der Aufbau des Index auf dem Entwicklungs-Mac etwa 5 ms und ein Tastendruck im Filter im Median etwa 0,09 ms ([Benchmark-Notizen](https://github.com/adramelech/MyXterm/blob/main/benchmarks/results/2026-11-28-session-tree-index/README.md)). Die Frame-Zeit in der laufenden App wurde noch nicht gemessen, dieser Teil ist also weiterhin ein Ziel.

Am selben Tag kam die Arbeit an den Ordnern:

- **Echte Ordner.** Leere Ordner existieren eigenständig. Jedes Anlegen, Umbenennen, Verschieben, Auflösen oder Löschen ist ein einziger Schreibvorgang in der Session-Datei, mit einem Hinweis zum Rückgängigmachen ([bb29d69](https://github.com/adramelech/MyXterm/commit/bb29d69), [9453a82](https://github.com/adramelech/MyXterm/commit/9453a82)).
- **Vorsichtiges Löschen.** Das Löschen eines Ordners öffnet ein Blatt, das seine Sessions, Unterordner, PROD-Sessions und offenen Tabs zählt. Es sagt ausdrücklich, dass Zugangsdaten nicht gelöscht werden, und Cancel ist die Vorgabe.
- **Drag and Drop** für eine Session, einen Ordner oder eine Mehrfachauswahl (Cmd/Ctrl-Klick, Shift-Klick), dazu „Move to…“, Ausschneiden und Einfügen, automatisches Aufklappen beim Darüberfahren und Escape zum Abbrechen ([573219b](https://github.com/adramelech/MyXterm/commit/573219b)). Einen Ordner in sich selbst abzulegen wird verweigert. „Lock the session tree“ in den Einstellungen unterbindet jedes Verschieben.
- **Ein Symbol pro Verbindungstyp.** SSH, mosh, Telnet, lokale Shell, seriell, RDP, VNC, SFTP und FTP haben jeweils ein eigenes Symbol, und der Tooltip sagt „Telnet · not encrypted“ in Worten ([964923b](https://github.com/adramelech/MyXterm/commit/964923b)).

Der Baum lässt sich vollständig per Tastatur bedienen. Die Pfeiltasten bewegen die Auswahl, Links und Rechts klappen ein und aus, Enter öffnet, Shift+F10 öffnet das Menü der Zeile, und Tippen springt zurück in den Filter.

## Noch nicht fertig

Stand 28. November 2026 geben Ordner keine Standardeinstellungen an ihre Sessions weiter. Auch der gerenderte Test des Symbolsatzes in allen Größen und Themes steht noch aus. Beides ist in [features.toml](https://github.com/adramelech/MyXterm/blob/main/docs/features.toml) erfasst (SESS-002).
