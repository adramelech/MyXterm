---
title: Nach MyXterm 1.0.1: RSA-Schlüssel auf sehr alten Servern, kürzere Sitzungsliste
slug: after-1-0-1-old-servers-session-list
publish: 2026-12-28
summary: Fertig für die Version nach MyXterm 1.0.1: RSA-Schlüssel auf Servern vor OpenSSH 7.2, einklappbare Gruppen in der Sitzungsliste und fünf Korrekturen.
source: c014c6aacaaf
---

Einen Tag nach [MyXterm 1.0.1](/news/myxterm-1-0-1) sind die ersten Änderungen für die nächste Version fertig. Die meisten gehen auf Menschen zurück, die uns geschrieben haben. In einer veröffentlichten Version stecken sie noch nicht: 1.0.1 ist weiterhin die neueste.

## Neu

**Gruppen der Sitzungsliste einklappen.** Klicken Sie in der Seitenleiste auf Lokal, Favoriten oder `~/.ssh/config`, und die Gruppe klappt ein. Bei einer langen `~/.ssh/config` haben Sie Ihre eigenen Ordner wieder im Blick. Die Zahl der Sitzungen bleibt sichtbar, ein Filter findet auch Eingeklapptes, und der nächste Start merkt es sich. In der Befehlspalette gibt es dasselbe als „… ein- oder ausklappen“. Eine Sitzung, die Sie nicht sehen, ist nicht mehr ausgewählt, also kann Entf sie nicht aus Versehen treffen. Geschrieben von @bolausson ([#508](https://github.com/adramelech/MyXterm/pull/508)).

## Behoben

- **RSA-Schlüssel auf sehr alten SSH-Servern** ([#501](https://github.com/adramelech/MyXterm/issues/501)). Server vor OpenSSH 7.2 sagen nicht, welche Signaturen sie annehmen. Die eigene SSH-Engine von MyXterm signierte dann mit SHA-256, auch wenn „SHA-1-Signaturen mit meinem RSA-Schlüssel (ssh-rsa)“ eingeschaltet war, und der alte Server lehnte den Schlüssel ab. Jetzt wirkt der Schalter auch dort. Er ist standardmäßig aus und gilt je Sitzung, weil SHA-1 schwach ist. Wird ein Schlüssel abgelehnt, nennt die Meldung den Schalter.
- **Ein Update-Knopf ohne Wirkung** ([#502](https://github.com/adramelech/MyXterm/issues/502)). Unter Windows installiert MyXterm keine Updates, solange es als Administrator läuft, und bei ausgeschalteter Benutzerkontensteuerung ist das immer so. Die Seite „Updates“ sagt das jetzt und bietet den Download im Browser an.
- **Drei Fehler bei der Tastatur**, gefunden und behoben von @bolausson ([#489](https://github.com/adramelech/MyXterm/discussions/489)). Nach dem Schließen der Benachrichtigungsliste landet das Getippte wieder im Terminal. „Nur zusehen“ behält, was Sie im Feld „Text verfassen…“ geschrieben hatten, und dieselbe Taste entsperrt den Bereich. Ein zu lang gehaltenes Esc am Ende des Kopiermodus erreicht das Programm nicht mehr.

## Verbessert

Der **Netzwerkscan** fragt stumme Geräte per Ping, wenn er die ARP-Tabelle nicht lesen kann, also die Liste der Geräte im lokalen Netz, die der Computer führt. Bisher ließ er sie weg.

## Noch nicht getestet

- Das Einklappen wurde von Hand nur unter Windows 11 ausprobiert. Für Linux gibt es automatische Tests, macOS wurde nicht ausprobiert.
- Die RSA-Korrektur wurde mit einem echten OpenSSH 6.8 geprüft, nicht mit alten Switches oder Routern.
- Für die Update-Seite, den Netzwerkscan und die Tastatur können wir noch keinen Versuch von Hand melden.

## Bis zur nächsten Version

Lehnt ein alter Server Ihren RSA-Schlüssel heute ab? Bearbeiten Sie die Sitzung und schalten Sie unter „Erweitertes SSH“ die eingebaute SSH-Engine aus: Dann baut das OpenSSH Ihres Systems die Verbindung auf. Betrifft der Fehler stattdessen den Host-Schlüssel? Die nötigen Zeilen stehen in unserem Artikel zu [„no matching host key type found“](/articles/ssh-no-matching-host-key-type-ssh-rsa).

Tut der Update-Knopf nichts, holen Sie 1.0.1 von der [Downloadseite](/download). Vorschau-Builds mit dem neuesten Code liegen auf [GitHub Releases](https://github.com/adramelech/MyXterm/releases). Sie sind zum Ausprobieren da, nicht für produktive Hosts.

Haben Sie ein altes Gerät, das MyXterm nicht erreicht? [Eröffnen Sie ein Issue](https://github.com/adramelech/MyXterm/issues) oder schreiben Sie in den [GitHub Discussions](https://github.com/adramelech/MyXterm/discussions). Korrekturen kommen meist innerhalb von Stunden bis Tagen.
