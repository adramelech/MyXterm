---
title: tmux-Fenster als Tabs in MyXterm 1.0
slug: tmux-windows-as-tabs
publish: 2026-12-27
kind: announcement
summary: MyXterm 1.0 öffnet jedes Fenster einer tmux-Session in einem eigenen Tab, mit normalem Scrollen und ohne Präfix-Taste, unter macOS, Windows und Linux.
source: 148b40887808
---

tmux lässt Ihre Programme auf einem Server weiterlaufen, wenn die Verbindung abbricht. In [MyXterm 1.0.0](/docs/changelog#v1.0.0) kann sich jedes Fenster einer tmux-Session als **eigener Tab** öffnen, und seine Bereiche sind die geteilte Ansicht dieses Tabs. Sie scrollen, suchen und kopieren wie in jedem anderen Tab, ohne die Präfix-Taste. Das geht unter macOS, Windows und Linux und ist kostenlos, wie alles in MyXterm.

![Die Fenster einer tmux-Session in Tabs von MyXterm, die Bereiche des vordersten als geteilte Ansicht.](/assets/shots1120/v1-tmux-tabs-dark.png)

## Eine Session öffnen

Tippen Sie bei einem SSH-Tab im Vordergrund „tmux“ in das Suchfeld und wählen Sie **tmux-Sitzungen dieses Hosts…**. Jede Session steht zweimal in der Liste:

- Ihr **Name** öffnet einen Tab mit tmux, wie Sie es kennen, mit seiner Statuszeile und seinen eigenen Tasten.
- **Jedes Fenster ein Tab** öffnet einen Tab für jedes Fenster.

Die letzten Zeilen starten eine neue Session. Alles läuft über die Verbindung, die Sie schon haben.

![Die tmux-Sessions eines Hosts in MyXterm: Jede öffnet sich in einem Tab oder mit jedem Fenster als Tab.](/assets/shots1120/v1-tmux-list-dark.png)

## Änderungen wirken in beide Richtungen

- Teilen Sie einen Tab, und tmux teilt den Bereich. Duplizieren Sie einen Tab, und tmux öffnet ein Fenster. Benennen Sie einen Tab um, und das Fenster trägt den neuen Namen.
- Ziehen Sie die Linie zwischen zwei Bereichen, oder doppelklicken Sie darauf für gleiche Größen. **Teilungslayout ändern** und der Zoom funktionieren auch.
- Ein Fenster, das ein Kollege oder ein Programm öffnet, wird ein Tab hinter den anderen. Es nimmt Ihnen nie die Tastatur weg.
- Jeder Bereich hat eine Leiste mit dem Namen des Hosts. Auf einem als PROD markierten Host ist jeder Bereich PROD.

## Nichts endet aus Versehen

Wenn Sie einen Tab schließen, legen Sie ihn nur weg: Das Fenster und seine Programme laufen auf dem Server weiter. MyXterm fragt, bevor es einen Bereich oder ein Fenster beendet. Bricht die Verbindung ab, drücken Sie **Neu verbinden** in einem Tab, und alle Tabs der Session kommen zurück, mit dem, was inzwischen geschah.

## Der Teil von tmux dahinter

tmux hat einen Control-Modus, `tmux -CC`, für Programme, die seine Fenster auf eigene Weise zeigen. iTerm2 nutzt ihn unter macOS. MyXterm nutzt ihn unter macOS, Windows und Linux und startet ihn für Sie.

## Was es braucht, und die Grenzen

- tmux 3.2 oder neuer auf dem Host und die eigene SSH-Engine von MyXterm. macOS und Linux beginnen mit dem OpenSSH des Systems: Ändern Sie das unter „Sitzung bearbeiten“, „Erweitertes SSH“.
- Die Tasten von tmux selbst tun in diesen Tabs nichts, und es gibt keine Statuszeile. Wollen Sie beides, öffnen Sie die Session über ihren Namen.
- Höchstens 40 Fenster öffnen sich als Tabs, mit höchstens 32 Bereichen je Fenster. MyXterm verbindet diese Tabs nicht von selbst neu.
- Wir haben es von Hand ausprobiert, unter macOS und Windows 11 mit tmux 3.2a und unter Linux mit 3.2a und 3.8, nicht über eine langsame Leitung.

[Schritt für Schritt, mit einer Tabelle, was in tmux wem entspricht](/articles/tmux-windows-as-tabs).

MyXterm 1.0.0 gibt es auf der [Downloadseite](/download). Verhält sich Ihr tmux anders? Schreiben Sie in den [GitHub Discussions](https://github.com/adramelech/MyXterm/discussions) oder [eröffnen Sie ein Issue](https://github.com/adramelech/MyXterm/issues) mit der Version von tmux. Korrekturen kommen meist innerhalb von Stunden bis Tagen.
