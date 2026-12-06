---
title: Ein Feld für Hosts und Befehle
slug: command-palette
publish: 2027-01-04
summary: Die Befehlspalette auf Cmd+K / Ctrl+Shift+K: offene Tabs, letzte Hosts, jeder Befehl und user@host zum Verbinden, ohne je Produktion vorzuwählen.
image: assets/crops/palette-detail.png
image_alt: Befehlspalette mit Suchergebnissen für „web-eu“ und dem Hinweis Connect to PROD.
image_full: assets/shots1120/palette-dark.png
image_caption: Die Befehlspalette mit einer Suche nach „web-eu“. Fiktive Demodaten.
source: dd9665aefb00
---

Wenn Sie sich in MyXterm nur ein einziges Tastenkürzel merken, dann ⌘K unter macOS oder Ctrl+Shift+K unter Windows und Linux. Es öffnet ein Feld, das Hosts und Befehle findet und sich mit einem eingetippten Ziel verbinden kann.

## Wie es dazu kam

Die Palette kam am 27. November 2026 als unscharfe Suche über alle Befehle und alle gespeicherten oder in `~/.ssh/config` stehenden Hosts ([3a08ab2](https://github.com/adramelech/MyXterm/commit/3a08ab2)). Von Anfang an werden Hauptmenü und Palette aus einer einzigen Befehlsliste gebaut, und ein Unit-Test prüft, dass Befehls-IDs eindeutig sind und kein ⌘-Kürzel unter Windows oder Linux auftaucht.

Am 28. November wurde sie auch zum einzigen Feld für Verbindungen ([e1a3236](https://github.com/adramelech/MyXterm/commit/e1a3236)). Das separate Quick-Connect-Feld wurde entfernt, und ein Test prüft, dass die Palette alles verbindet, was das alte Feld konnte: `user@host`, `ssh -p 2222 user@host`, `ssh://`-URLs und `ssh host`. ⌘Enter auf einem eingetippten Ziel speichert es zuerst als Session. Ein Ziel, das sich nicht auswerten lässt, sagt in der Liste, warum. ⌘O und ⌘⇧P öffnen weiterhin dasselbe Feld.

## Was ein leeres Feld zeigt

Eine leere Eingabe schüttet nicht den ganzen Bestand aus ([326babf](https://github.com/adramelech/MyXterm/commit/326babf)). Sie zeigt in dieser Reihenfolge:

1. offene Tabs, die neuesten zuerst (bis zu fünf, nicht den aktuellen);
2. zuletzt genutzte Hosts (bis zu fünf, oder Ihre Favoriten, solange es noch keinen Verlauf gibt);
3. sechs häufige Befehle.

Die Zeile eines bereits offenen Hosts sagt „open“ und wechselt zu dessen Tab, statt eine zweite Verbindung aufzubauen.

## Regeln für die Produktion

Beim Öffnen des Feldes ist nichts ausgewählt, wenn die erste Zeile ein gespeicherter Host wäre. Ein Enter direkt nach ⌘K kann Sie also nie irgendwohin verbinden ([b5bf93a](https://github.com/adramelech/MyXterm/commit/b5bf93a)). Ein Tab, ein Befehl oder ein eingetipptes `user@host` an erster Stelle darf vorgewählt sein, weil keines davon überraschend eine gespeicherte Produktiv-Session öffnet. Ist die hervorgehobene Zeile ein Produktiv-Host, sagt die Fußzeile in Rot **↩ Connect to PROD**.

Befehle, die im aktuellen Kontext nichts tun können, werden ausgeblendet, statt fehlzuschlagen. „Reconnect this tab“ zum Beispiel ist ausgeblendet, wo es nichts wiederzuverbinden gibt. Tastenkürzel erscheinen als Tastenkappen, und die Fußzeile zählt die Treffer („N of M“).

Nebenbei wurde ein Fehler behoben: Die Palette konnte ohne Tastaturfokus auf dem Bildschirm stehen bleiben, nachdem sich dahinter ein Tab geöffnet hatte. Sie schließt sich jetzt ordnungsgemäß.

## Stand

Stand 28. November 2026 ist das vollständige Befehlsfeld in [features.toml](https://github.com/adramelech/MyXterm/blob/main/docs/features.toml) (APP-004) noch als geplant markiert; seine Abnahmeliste geht weiter als das, was hier beschrieben ist. Was dieser Beitrag beschreibt, ist heute in der App enthalten.
