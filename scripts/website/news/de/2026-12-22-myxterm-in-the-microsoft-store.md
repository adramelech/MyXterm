---
title: MyXterm ist im Microsoft Store
slug: myxterm-in-the-microsoft-store
publish: 2026-12-22
kind: announcement
summary: MyXterm ist jetzt kostenlos im Microsoft Store. Dort liegt heute 0.1.2; 0.1.5 ist in der Zertifizierung und kommt als Update.
source: 569b0ef6ef58
---

**Nachtrag, 1. Januar 2027:** Im Store gibt es jetzt Version 1.0.0.

MyXterm ist jetzt im Microsoft Store: [MyXterm aus dem Microsoft Store holen](https://apps.microsoft.com/detail/9P17PJMVCL8P). Es ist kostenlos, wie auf jedem anderen Weg auch, Herausgeber ist Pavel Stegnii. Wenn Sie Ihre Werkzeuge unter Windows am liebsten aus dem Store installieren, geht das ab heute. Die Store-Version braucht Windows 11; unter Windows 10 nehmen Sie das .zip oder .msi.

## Welche Version Sie heute bekommen

Der Store hat derzeit **0.1.2**. Das ist das Paket aus unserer ersten Einreichung, das seit dem 12. Dezember in der Zertifizierung wartete, weil es eingeschränkte Berechtigungen (restricted capabilities) deklariert. Es ist nicht die neueste Version.

**0.1.5** haben wir am 22. Dezember eingereicht, sie ist jetzt in der Zertifizierung. Sobald Microsoft sie freigibt, aktualisiert der Store die App von selbst, und Sie müssen nichts tun. Das dauert in der Regel ein paar Tage, ein Datum können wir aber nicht zusagen. Wenn Sie 0.1.5 sofort möchten, nehmen Sie eines der anderen Pakete unten.

## Was beim Store anders ist

- **Keine SmartScreen-Warnung.** Die Store-Version ist von Microsoft signiert, daher zeigt Windows nicht die Warnung „Unbekannter Herausgeber“, die unsere unsignierten .zip- und .msi-Dateien auslösen.
- **Updates kommen aus dem Store.** Der eingebaute Updater gilt für die Store-Version nicht; der Store hält sie aktuell.
- **Gleiche App, gleicher Preis.** Es ist dasselbe kostenlose MyXterm. Es gibt keine kostenpflichtige Edition und keinen Lizenzschlüssel.

## Die anderen Installationswege bleiben

Es wird nichts weggenommen. Weiterhin können Sie nutzen:

- das portable .zip, das seine Daten neben dem Programm speichert und vom USB-Stick läuft;
- das .msi-Installationsprogramm;
- Scoop;
- Chocolatey, mit `choco install myxterm`.

Die Schritte zu jedem Weg stehen auf der [Downloadseite für Windows](/download-windows). Ein winget-Paket ist geplant, aber noch nicht verfügbar. Die Windows-Dateien, die Sie direkt bei uns herunterladen, sind weiterhin nicht codesigniert, dafür warnt SmartScreen also. Prüfen Sie den SHA-256 eines Downloads, bevor Sie ihn starten.

## Sagen Sie uns Bescheid

Wenn Sie MyXterm aus dem Store installieren, würden wir gern erfahren, wie es läuft, besonders wenn sich etwas anders verhält als beim .zip oder .msi, das Sie vorher benutzt haben. Starten Sie eine [GitHub Discussion](https://github.com/adramelech/MyXterm/discussions) oder [eröffnen Sie ein Issue](https://github.com/adramelech/MyXterm/issues). Korrekturen kommen meist innerhalb von Stunden bis Tagen.
