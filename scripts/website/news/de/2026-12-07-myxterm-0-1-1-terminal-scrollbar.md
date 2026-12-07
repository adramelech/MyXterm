---
title: MyXterm 0.1.1: eine Bildlaufleiste für das Terminal
slug: myxterm-0-1-1-terminal-scrollbar
publish: 2026-12-07
kind: announcement
summary: MyXterm 0.1.1 gibt dem Terminal eine Bildlaufleiste und seitenweises Scrollen mit Shift+PgUp / Shift+PgDn, nach einer Meldung zu langen Ausgaben.
source: 356fec8ec573
---

[MyXterm v0.1.1](https://github.com/adramelech/MyXterm/releases/tag/v0.1.1) ist auf GitHub veröffentlicht. Es ist ein kleines Update zu [0.1.0](/news/myxterm-0-1-0): Das Terminal hat jetzt eine Bildlaufleiste, ein neuer Tab unter Windows beginnt nicht mehr mit einem leeren Verlauf, und der Schieber der Bildlaufleiste folgt einem gehaltenen Ziehen. Danke an den Nutzer, der die fehlende Bildlaufleiste [im Issue #175 gemeldet hat](https://github.com/adramelech/MyXterm/issues/175): Wenn die Ausgabe über einen Bildschirm hinauslief, zeigte nichts, wo man sich befand, und es gab nichts zum Ziehen.

## Neu

- **Eine Bildlaufleiste am rechten Rand des Terminals.** Sie ist ein dünnes Overlay über der Ausgabe, das Terminal behält also seine Größe und seine Spalten. Sie erscheint, während Sie scrollen, solange die Ansicht zurückgescrollt ist und wenn Sie mit dem Mauszeiger darauf zeigen, und verschwindet nach etwa einer Sekunde wieder.
- **Ziehen Sie die Bildlaufleiste**, um durch den Scrollback zu gehen, oder **klicken Sie auf ihre Spur**, um eine Seite weiterzugehen.
- **Shift+PgUp und Shift+PgDn** bewegen sich auf jedem Betriebssystem eine Seite durch den Scrollback. In Vollbildprogrammen wie vim, less und htop gehen die Tasten an das Programm, und es wird keine Bildlaufleiste gezeichnet. Shift+Pos1 und Shift+Ende sind bewusst nicht belegt, weil die Zeileneingabe von PowerShell sie verwendet.
- **Das Intel-Mac-Paket** kommt jetzt vom Release-Workflow selbst, neben dem für Apple Silicon. Das Release 0.1.0 hatte es schon, nach seinem Tag aus denselben Quellen hinzugefügt.

## Behoben

- Ausgaben, die länger als ein Bildschirm waren, hatten keine Bildlaufleiste und keine Möglichkeit, per Tastatur zurückzuscrollen ([#175](https://github.com/adramelech/MyXterm/issues/175)).
- Ein neuer lokaler Tab unter Windows zeigte eine Bildlaufleiste in voller Höhe, bevor etwas lief, weil das Terminal eine leere Zeile im Verlauf behielt, als die Konsole ihren leeren Bildschirm beim Start löschte. Ein Verlauf aus lauter leeren Zeilen, die kein Programm geschrieben hat, wird jetzt verworfen, sodass ein frischer Tab auf jedem Betriebssystem keinen Verlauf hat (BUG-093).
- Das Ziehen des Schiebers der Bildlaufleiste bewirkte nichts, wenn Mausbewegungen ohne gedrückte Taste gemeldet wurden (Eingaben aus Remote-Desktop-Sitzungen und Automatisierungswerkzeugen), weil schon die erste solche Bewegung das Ziehen beendete. Der Schieber folgt jetzt dem Zeiger, bis die Taste losgelassen wird (BUG-094).

Sonst hat sich für Nutzer nichts geändert: Die übrigen Commits seit 0.1.0 sind Tests, CI und die Website. Die [Release Notes](/docs/changelog#v0.1.1) enthalten den Eintrag, und die [bekannten Einschränkungen von 0.1.0](/docs/changelog#v0.1.0-limitations) gelten weiterhin.

## Noch nicht getestet

- Die Bildlaufleiste und Shift+PgUp / Shift+PgDn auf jedem Betriebssystem von Hand. Bisher decken sie nur automatisierte Tests ab.
- Das Ziehen des Schiebers auf jedem Betriebssystem von Hand. Es ist durch automatisierte Tests abgedeckt.
- Die Korrektur für neue Tabs unter Windows von Hand. Sie ist durch automatisierte Tests abgedeckt, auch mit einer echten Windows-Konsole in der CI.
- Das Intel-Mac-Paket auf einem Intel-Mac. Es wurde bisher nur in der CI gestartet.

## Aktualisieren

Laden Sie 0.1.1 von der [Download-Seite](/download) herunter. Es ist kostenlos und Open Source, ohne Konto und ohne Telemetrie. Prüfen Sie jeden Download gegen `SHA256SUMS` ([so geht es](/articles/is-myxterm-safe-to-install)).

Fehlt Ihnen im Terminal noch etwas? Starten Sie eine Diskussion in [GitHub Discussions](https://github.com/adramelech/MyXterm/discussions) oder [eröffnen Sie ein Issue](https://github.com/adramelech/MyXterm/issues). Wir antworten meist innerhalb weniger Stunden, spätestens nach ein paar Tagen, und eine Korrektur wie diese kann am selben Tag erscheinen. Was als Nächstes kommt, steht in der [Roadmap](/roadmap): Ein eingebauter VNC-Tab ist für das nächste Release geplant.
