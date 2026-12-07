---
title: Zwei SSH-Engines und die Host-Key-Karte
slug: two-ssh-engines
publish: 2026-12-14
summary: MyXterm nutzt Ihr System-OpenSSH oder eine eigene eingebaute Engine. Wie Sie wählen, was die eingebaute Engine prüft und wie die Anmeldung im Bereich abläuft.
image: assets/crops/editor-detail.png
image_alt: Session-Editor mit ausgewähltem PROD, SSH-Feldern und Befehlsvorschau.
image_full: assets/shots1120/editor-dark.png
image_caption: Der Session-Editor. Fiktive Demodaten.
source: 68fc2108ac34
---

MyXterm kennt zwei Wege, eine SSH-Verbindung aufzubauen, und Sie wählen einen pro Session. Beide kamen am 27. November 2026 hinzu.

## System-OpenSSH

Unter macOS und Linux startet ein SSH-Tab standardmäßig Ihr eigenes `ssh`. Ihre `~/.ssh/config`, Ihr Agent und known_hosts funktionieren genau wie in jedem anderen Terminal. MyXterm startet es mit einem Control-Socket, sodass geteilte Bereiche, duplizierte Tabs und das Files-Panel dieselbe Verbindung nutzen und Sie sich nur einmal anmelden.

## Die eingebaute Engine

Die zweite Engine ist MyXterms eigene, gebaut auf der Rust-Bibliothek russh ([0201703](https://github.com/adramelech/MyXterm/commit/0201703)). Die Gründe für diese Wahl stehen in [ADR-0004](https://github.com/adramelech/MyXterm/blob/main/docs/architecture/adr/ADR-0004-native-ssh-russh.md). Sie schalten sie im Session-Editor unter Advanced SSH mit dem Kontrollkästchen „Built-in SSH engine“ ein ([c206ae0](https://github.com/adramelech/MyXterm/commit/c206ae0)). Unter Windows ist sie die Vorgabe, weil das mitgelieferte OpenSSH eine Verbindung nicht zwischen Bereichen teilen kann.

Was sie tut:

- **known_hosts-Prüfungen bei jedem Hop** einer Jump-Kette: einfache und gehashte Einträge, `[host]:port`, Platzhalter und `@revoked`. Ein geänderter, widerrufener oder unlesbarer Schlüssel führt zum harten Abbruch. Beide Fingerprints werden angezeigt, die einzige Schaltfläche ist Disconnect, und an diesen Server wird nichts gesendet.
- **Ein Auth-Broker**, der zuerst den Agent versucht, dann Schlüsseldateien, dann ein Passwort, dann keyboard-interactive, und zwar nur mit den Methoden, die der Server anbietet. Jede Abfrage kommt einmal pro Hop, und ein falsches Passwort wird nie von selbst erneut gesendet.
- **Jump-Hosts** (ProxyJump-Ketten), eine PTY-Shell mit Größenänderung, exec, SFTP und lokale Weiterleitungen.

Optionen, die sie noch nicht unterstützt (X11, Agent Forwarding und ein Remote-Befehl), werden im Editor abgelehnt, statt stillschweigend ignoriert zu werden.

## Anmeldung im Bereich

Mit der eingebauten Engine erscheint jede Frage als Karte in dem Bereich, der sie stellt, nie als eigenes Fenster ([fef3cb5](https://github.com/adramelech/MyXterm/commit/fef3cb5), [c767083](https://github.com/adramelech/MyXterm/commit/c767083)). Der Bereich zeigt seinen Fortschritt: Verbinden, Host-Key prüfen, Anmelden, Shell öffnen.

Die Host-Key-Karte zeigt den Fingerprint und den Hop, zu dem er gehört, mit Trust and save, Trust once und Cancel. Bei einer Produktiv-Session hat sie keine Enter-Vorgabe. Passwort- und Passphrase-Karten verwenden ein maskiertes Feld, das nach Gebrauch gelöscht wird. Text aus keyboard-interactive ist als „vom Server, nicht verifiziert“ gekennzeichnet.

Eine Karte in einem Hintergrund-Tab wartet dort und setzt ein Abzeichen auf den Tab. Sie nimmt dem Tab, in dem Sie gerade tippen, nie den Fokus. Was vor dem Öffnen der Shell ins Terminal getippt wird, wird verworfen und nicht später gesendet.

## Tests

Die Engine kam mit 22 Unit-Tests, 17 Tests gegen einen SSH-Server im selben Prozess und 9 Tests gegen Docker-Testserver. Dazu gehören known_hosts-Dateien, die OpenSSH in beide Richtungen liest und schreibt. Ergebnisse gegen öffentliche Server bekommen später einen eigenen Beitrag.

Stand 28. November 2026 ist die eingebaute Engine in [features.toml](https://github.com/adramelech/MyXterm/blob/main/docs/features.toml) als teilweise umgesetzt markiert (SSH-001, SSH-013). Automatisches Wiederverbinden und zertifikatsbasierte Host-Keys fehlen noch.
