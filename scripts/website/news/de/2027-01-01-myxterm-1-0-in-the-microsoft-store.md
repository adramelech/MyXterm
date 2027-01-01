---
title: MyXterm 1.0 ist jetzt im Microsoft Store
slug: myxterm-1-0-in-the-microsoft-store
publish: 2027-01-01
kind: announcement
summary: Microsoft hat MyXterm 1.0.0 freigegeben: die stabile Version für Windows 11, kostenlos, von Microsoft signiert und ohne SmartScreen-Warnung.
source: 7f12c5a7d45d
---

Microsoft hat **MyXterm 1.0.0** freigegeben, und seit dem 1. Januar 2027 steht es im Microsoft Store: [MyXterm aus dem Microsoft Store holen](https://apps.microsoft.com/detail/9P17PJMVCL8P). Es ist die stabile Version, kostenlos wie auf jedem anderen Weg. Microsoft signiert diese Version, deshalb warnt SmartScreen bei der Installation nicht. Sie braucht Windows 11.

![MyXterm: links der Sitzungsbaum, in der Mitte ein SSH-Terminal, rechts der Dateibereich (SFTP).](/assets/shots1120/v1-workstation-dark.png)

## Wenn Sie MyXterm schon aus dem Store haben

Bisher gab es im Store 0.1.5. Die neue Version kommt von selbst, Sie müssen nichts tun. Wer nicht warten will, sucht in der Store-App nach Updates. Sitzungen, Einstellungen und gespeicherte Passwörter bleiben, wo sie sind.

## Was gegenüber 0.1.5 neu ist

- **Remotedesktop** über ein [Remotedesktop-Gateway](/articles/rd-gateway-client-mac-windows-linux) und auf [mehreren Monitoren](/articles/rdp-multiple-monitors-mac-windows), mit Ton und freigegebenen Ordnern, wenn Sie es erlauben.
- **FTP, FTPS und S3-Speicher** im Commander mit zwei Bereichen, neben SFTP.
- **Host-Monitor**: Last, Speicher, Festplatte und Netzwerk eines Linux-Servers während der Arbeit, ohne dass auf dem Server etwas installiert wird.
- **Administrator-Shells**: Eingabeaufforderung und PowerShell in einem eigenen Fenster, jetzt auch in der Store-Version.
- **X-Server für Windows**, experimentell und aus, bis Sie ihn für eine Sitzung einschalten.

Den Rest zeigt die [Nachricht zu 1.0](/news/myxterm-1-0-0) mit Bildern; die [Versionshinweise](/docs/changelog#v1.0.0) nennen jede Änderung.

## Store oder Download?

- **Microsoft Store**: Windows 11, von Microsoft signiert, vom Store aktualisiert. Es gibt dort keinen portablen Modus und keinen Eintrag im Explorer-Menü für Ordner.
- **.zip, .msi, Scoop und Chocolatey**: Windows 10 und 11. Diese Dateien sind noch nicht signiert, deshalb warnt SmartScreen vor dem ersten Start. Die Schritte stehen auf der [Download-Seite für Windows](/download-windows).

Die Downloads stehen schon bei 1.0.1. Diese Version repariert vor allem die Aktualisierung der portablen .zip, die die Store-Version nicht verwendet. Microsoft prüft jede Version, bevor sie erscheint; der Store kann deshalb einige Tage zurückliegen.

## Schreiben Sie uns

Verhält sich in der Store-Version etwas anders als erwartet? Beginnen Sie eine [Diskussion auf GitHub](https://github.com/adramelech/MyXterm/discussions) oder [melden Sie ein Problem](https://github.com/adramelech/MyXterm/issues). Meist beheben wir Fehler in Stunden bis Tagen.
