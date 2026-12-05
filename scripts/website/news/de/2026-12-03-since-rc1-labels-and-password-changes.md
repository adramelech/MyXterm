---
title: Seit RC1: eigene Umgebungslabels, Passwortwechsel und weitere Korrekturen
slug: since-rc1-labels-and-password-changes
publish: 2026-12-03
kind: announcement
summary: Eigene Umgebungslabels, Change und Forget für gespeicherte Passwörter, strengerer PROD-Einfügeschutz, RDP-Korrekturen. Jetzt in Vorschau-Builds, danach in RC2.
source: e790c9a5a601
---

Alles Folgende wurde am 3. Dezember 2026 in den Hauptzweig gemergt, nachdem [RC1](/news/release-candidate-1) gebaut war. Es ist im neuesten Vorschau-Build, [preview-1843de1](https://github.com/adramelech/MyXterm/releases/tag/preview-1843de1), und kommt mit RC2. RC2 wird vorbereitet und ist noch nicht veröffentlicht. Zwei Punkte wurden in [GitHub Discussions](https://github.com/adramelech/MyXterm/discussions) gewünscht; danke dafür.

## Neu

- **Eigene Umgebungslabels** ([#105](https://github.com/adramelech/MyXterm/pull/105), gewünscht in [#86](https://github.com/adramelech/MyXterm/discussions/86)). Unter **Settings → Hosts → Environment labels** legen Sie Labels wie DEV, QA oder einen Kundennamen an, jedes mit einer Farbe und einem Schalter **production-like**. Ein Label „wie Produktion“ bekommt jede PROD-Schutzmaßnahme: den Einfügeschutz, kein automatisches Wiederverbinden, den PROD-Streifen. PROD selbst bleibt eingebaut. Lässt sich die Datei mit den Labels nicht lesen, gilt jedes eigene Label als „wie Produktion“, bis sie wieder lesbar ist, und ein Hinweis sagt das.
- **Ein gespeichertes Passwort ändern oder vergessen lassen** ([#101](https://github.com/adramelech/MyXterm/pull/101), gewünscht in [#87](https://github.com/adramelech/MyXterm/discussions/87)). Im Session-Editor unter **Sign in with**: **Change password…** öffnet zwei maskierte Felder, und **Forget password** braucht zwei Klicks und löscht das Passwort aus dem Schlüsselbund des Betriebssystems. Das Fenster Credentials benennt seine Schaltflächen genauso.
- **Option as Meta** unter macOS (linke, rechte oder beide Option-Tasten) und **Alt as Meta** unter Windows und Linux, standardmäßig aus ([#106](https://github.com/adramelech/MyXterm/pull/106)).
- **Move Tab Left** und **Move Tab Right** im macOS-Menü Window ([#106](https://github.com/adramelech/MyXterm/pull/106)).

## Behoben

- **Remember this password nach einem Tippfehler.** Wenn Sie die Option angehakt, ein falsches und dann das richtige Passwort eingegeben hatten, wurde nichts gespeichert. Jetzt bleibt der Haken beim zweiten Versuch erhalten ([#101](https://github.com/adramelech/MyXterm/pull/101)).
- **PROD-Einfügeschutz.** Ein einzelner Befehl mit Zeilenumbruch am Ende ging direkt an eine PROD-Session und lief dort. Jetzt fragt PROD vor jedem Einfügen mit Zeilenumbruch nach, ganz gleich, welche Art von Zeilenumbruch es ist ([#102](https://github.com/adramelech/MyXterm/pull/102)).
- **RDP nach einer Größenänderung.** Ein xrdp-Desktop konnte schwarz bleiben, nachdem die Größe des Tabs geändert wurde ([#97](https://github.com/adramelech/MyXterm/pull/97)).
- **Große Dateien über die RDP-Zwischenablage.** Eine Datei mit 16 MB kam nie an, und es erschien kein Fehler. Große Dateien kommen jetzt an, der Tab zeigt den Fortschritt, und ein Fehlschlag nennt Datei und Grund ([#103](https://github.com/adramelech/MyXterm/pull/103)).
- **RDP-Benutzernamen mit Leerzeichen** oder nicht lateinischen Buchstaben, etwa ein Windows-Konto „John Smith“, wurden abgewiesen ([#117](https://github.com/adramelech/MyXterm/pull/117)).
- **Shift+F10** erreicht jetzt das Programm im Terminal; ein **Cmd-Klick** auf eine einfache Webadresse fragt vor dem Öffnen nach; ein Filter, der genau einen gespeicherten Host übrig lässt, öffnet ihn mit **Enter**, außer es ist PROD; das Schließen einer untätigen lokalen Shell fragt nicht mehr nach ([#106](https://github.com/adramelech/MyXterm/pull/106)).
- Das Fenster About zeigt das neue Symbol Trail ([#110](https://github.com/adramelech/MyXterm/pull/110)).

## Noch nicht getestet

Das Folgende wurde durch automatisierte Tests geprüft, nicht von Hand in der laufenden App:

- die Seite mit den Label-Einstellungen auf dem Bildschirm, im dunklen, hellen und kontrastreichen Theme;
- Change und Forget sowie der Ablauf von Remember nach einem Tippfehler, mit beiden SSH-Engines;
- der Einfügeschutz in einer echten PROD-Session sowie unter Windows und Linux;
- das Kopieren großer Dateien gegen einen Windows-Server (die Korrektur für die xrdp-Größenänderung wurde in der CI gegen echtes xrdp getestet);
- Option as Meta auf einer echten Tastatur sowie RDP-Benutzernamen mit Leerzeichen im Windows-eigenen Client und in Remmina.

Die Vorschau ausprobiert? Schreiben Sie uns in [GitHub Discussions](https://github.com/adramelech/MyXterm/discussions), was funktioniert und was nicht.
