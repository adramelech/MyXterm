---
title: Sicherheit in der Produktion: immer wissen, auf welchem Host Sie sind
slug: production-safety
publish: 2026-12-07
summary: Wie MyXterm Produktion kennzeichnet: Identitätsstreifen in jedem Bereich, PROD in Worten, „Connect to PROD“ und Bestätigungen, die Enter allein nicht passiert.
image: assets/crops/hosts-detail.png
image_alt: Seite Hosts in MyXterm: gespeicherte Sessions als Karten, jede mit Benutzer, Adresse und einer PROD- oder STG-Markierung.
image_full: assets/shots1120/hosts-dark.png
image_caption: Host-Karten mit den Markierungen PROD und STG. Fiktive Demodaten.
source: 877ee61b6e49
---

Die meisten Unfälle im Terminal sind nicht exotisch. Jemand tippt den richtigen Befehl ins falsche Fenster. MyXterm behandelt „Welcher Host ist das, und ist das Produktion?“ als Frage, die die Oberfläche überall beantworten muss, ohne sich allein auf Farbe zu verlassen. Das meiste davon kam am 27. und 28. November 2026 hinzu.

## Der Identitätsstreifen

Jeder Terminalbereich hat einen Identitätsstreifen, der sich nicht ausblenden lässt. Seit dem 28. November beginnt er mit einer gefüllten Umgebungsplakette (PROD, STG, LAB oder Ihre eigene Bezeichnung) und ihrem Farbband, gefolgt von Host und Hops ([c281596](https://github.com/adramelech/MyXterm/commit/c281596)). Seit dem 3. Dezember können Sie eigene Labels mit einer Farbe festlegen, und ein als „wie Produktion“ markiertes Label erhält jede PROD-Schutzmaßnahme ([#105](https://github.com/adramelech/MyXterm/pull/105)). In einem geteilten Tab hat jeder Bereich seinen eigenen Streifen. Der Tab selbst zeigt die kritischste Umgebung seiner Bereiche, ein Tab mit einem einzigen Produktivbereich gilt also als Produktion.

Telnet-Sessions behalten eine Warnplakette, die sagt, dass sie unverschlüsselt sind.

## Auswählen ist nicht Verbinden

- Auf der Seite Hosts wählt ein einfacher Klick eine Karte aus. Erst ein Doppelklick oder Enter verbindet ([8b14f13](https://github.com/adramelech/MyXterm/commit/8b14f13)).
- Wird ein Produktiv-Host ausgewählt, erscheint seine Identität in der Statusleiste mit dem Hinweis **↩ Connect to PROD** in Rot, in Worten ([8cda239](https://github.com/adramelech/MyXterm/commit/8cda239)).
- Die Befehlspalette wählt einen gespeicherten Host nur dann vor, wenn Ihr Filter genau einen übrig lässt, und nie einen Produktiv-Host. Ihre Fußzeile sagt „Connect to PROD“, wenn Enter genau das tun würde ([326babf](https://github.com/adramelech/MyXterm/commit/326babf), [b5bf93a](https://github.com/adramelech/MyXterm/commit/b5bf93a), [#106](https://github.com/adramelech/MyXterm/pull/106)).

## Bestätigungen, die Enter nicht passiert

In der Produktion haben Bestätigungskarten keine Enter-Vorgabe, ein reflexhaftes Enter bewirkt also nichts. Tab erreicht jede Schaltfläche, und Enter betätigt nur die Schaltfläche, die den Fokus hat ([#104](https://github.com/adramelech/MyXterm/pull/104)). Die meisten verlangen außerdem einen zweiten Druck auf die gefährliche Schaltfläche. Die Regel gilt für:

- das Schließen von Tabs oder Bereichen mit laufenden Sessions ([258fce5](https://github.com/adramelech/MyXterm/commit/258fce5));
- Überschreiben, Löschen und Rechteänderungen im Files-Panel ([7ffb76b](https://github.com/adramelech/MyXterm/commit/7ffb76b));
- Kopieren, Verschieben und Löschen im zweispaltigen Commander ([f6e63d2](https://github.com/adramelech/MyXterm/commit/f6e63d2));
- das erneute Verbinden eines abgebrochenen Produktivbereichs: Enter bewirkt nichts, R oder Reconnect muss zweimal gedrückt werden ([bcb06b5](https://github.com/adramelech/MyXterm/commit/bcb06b5), [#104](https://github.com/adramelech/MyXterm/pull/104), [#124](https://github.com/adramelech/MyXterm/pull/124));
- das Vertrauen in einen neuen Host-Key bei einer Produktiv-Session ([fef3cb5](https://github.com/adramelech/MyXterm/commit/fef3cb5));
- das Öffnen einer als PROD markierten RDP- oder VNC-Session ([5c7f4b9](https://github.com/adramelech/MyXterm/commit/5c7f4b9));
- das Einfügen in einen Produktivbereich: Jedes Einfügen mit Zeilenumbruch fragt zuerst nach, weil ein Zeilenumbruch den Befehl ausführt ([#102](https://github.com/adramelech/MyXterm/pull/102)).

Manche Aktionen lassen Produktion standardmäßig aus. Multi-Input (Eingabe in alle Bereiche eines Tabs gleichzeitig) überspringt PROD-Bereiche, bis Sie sie mit einem bewussten zweiten Klick einbeziehen ([cd56c0b](https://github.com/adramelech/MyXterm/commit/cd56c0b)). Tunnel wählen nie selbst einen Träger-Host und starten nie automatisch über einen PROD-Host ([737b696](https://github.com/adramelech/MyXterm/commit/737b696), [387de43](https://github.com/adramelech/MyXterm/commit/387de43)). „Open all“ für einen Ordner fragt zuerst nach, wenn der Ordner eine Produktiv-Session enthält ([4b07f1b](https://github.com/adramelech/MyXterm/commit/4b07f1b)).

Manche Änderungen an einer Produktiv-Session zeigen die genauen Änderungen an und verlangen ein zweites Save: wenn sich das Verbindungsziel ändert (Host, Benutzer, Port, Jump-Host, Schlüssel oder Zugangsdaten), wenn Agent Forwarding eingeschaltet oder die Umgebung herabgestuft wird ([b4ff64b](https://github.com/adramelech/MyXterm/commit/b4ff64b)).

## Wo das festgeschrieben ist

Die Regeln stammen aus dem Abschnitt zur Produktionssicherheit der UI-Spezifikation ([UI_SPEC.md](https://github.com/adramelech/MyXterm/blob/main/docs/design/UI_SPEC.md)), an die sich jede Funktion halten muss. Stand 28. November 2026 gibt es noch keine Richtliniendatei, die zum Beispiel das Logging in Produktivbereichen erzwingen könnte. Sie ist geplant.
