---
title: MyXterm ist jetzt im Microsoft Store
slug: microsoft-store
publish: 2026-12-03
kind: announcement
summary: MyXterm ist im Microsoft Store. Die Store-Version ist von Microsoft signiert, Windows zeigt also keine SmartScreen-Warnung, und der Store hält sie aktuell.
source: dd15bca6e368
---

MyXterm hat die Prüfung durch Microsoft bestanden und ist jetzt im Microsoft Store: [apps.microsoft.com/detail/9P17PJMVCL8P](https://apps.microsoft.com/detail/9P17PJMVCL8P). Es ist dieselbe kostenlose App, ohne Konto und ohne Telemetrie, und der Store verlangt nichts dafür.

## Was neu ist

### Aus dem Store installieren

Öffnen Sie die [Store-Seite](https://apps.microsoft.com/detail/9P17PJMVCL8P) und klicken Sie auf **Abrufen** (Get) oder **Installieren** (Install). Oder im Terminal:

```
winget install --id 9P17PJMVCL8P --source msstore
```

Nach der Installation steht MyXterm im Startmenü, und der Befehl `myxterm` funktioniert in jedem Terminal.

### Keine SmartScreen-Warnung

Bisher haben Windows-Nutzer eine unsignierte .msi oder .zip von GitHub geladen, und Microsoft Defender SmartScreen antwortete oft mit „Der Computer wurde durch Windows geschützt“. Die Store-Version signiert Microsoft bei der Veröffentlichung, daher installiert und öffnet Windows sie ohne diese Warnung. Unser Artikel [Ist MyXterm sicher zu installieren?](/articles/is-myxterm-safe-to-install) erklärt, warum.

### Updates über den Store

Der Store installiert neue Versionen selbst. Deshalb bleibt die eigene Update-Prüfung von MyXterm in der Store-Version aus; sonst ändert sich nichts.

## Was gleich bleibt

- Die .msi und die .zip auf der [Windows-Download-Seite](/download-windows) gibt es weiterhin: für Rechner ohne Store, für den portablen Einsatz und für Unternehmen, die Software auf eigene Weise verteilen. Sie sind noch nicht signiert, SmartScreen kann also weiterhin warnen; prüfen Sie sie mit `SHA256SUMS`.

## Noch nicht getestet

- Die Store-Version braucht 64-Bit-Windows 10 ab Version 2004 oder Windows 11. Wir haben sie nicht auf jeder Windows-Edition ausprobiert und auf Windows on Arm noch gar nicht.
- Der Wechsel von der .msi zur Store-Version auf demselben Rechner wurde noch nicht von Hand getestet. Wenn dabei etwas verloren geht oder doppelt erscheint, sagen Sie es uns bitte.

Installiert? Erzählen Sie uns in [GitHub Discussions](https://github.com/adramelech/MyXterm/discussions), wie es lief.
