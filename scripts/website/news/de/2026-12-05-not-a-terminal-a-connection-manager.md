---
title: MyXterm ist kein Terminalemulator, sondern ein Verbindungsmanager
slug: not-a-terminal-a-connection-manager
publish: 2026-12-05
kind: announcement
summary: Ghostty, iTerm2 und tmux verbessern die Shell auf dem eigenen Rechner. MyXterm verwaltet wie MobaXterm Ihre Verbindungen zu vielen anderen Rechnern.
source: 02d47fc2bb29
---

Wer zum ersten Mal von MyXterm hört, fragt oft, wie es sich zu Ghostty, iTerm2, WezTerm, Windows Terminal oder tmux verhält. Kurz gesagt: Das sind gute Werkzeuge, aber sie lösen ein anderes Problem. MyXterm gehört in eine andere Kategorie, die von MobaXterm, SecureCRT und Royal TS.

## Der Terminalemulator

Ein Terminalemulator stellt eine Shell auf Ihrem eigenen Rechner dar. Ghostty, iTerm2, Alacritty, WezTerm und Windows Terminal konkurrieren bei Geschwindigkeit, Schriften, Farben und Tastaturverhalten. Um einen Server zu erreichen, tippen Sie darin `ssh user@host`, wie jeden anderen Befehl. Das Terminal weiß nicht, dass es diesen Server gibt, wie er heißt, welchen Schlüssel er braucht oder dass darauf Produktion läuft.

## Der Multiplexer

tmux und GNU Screen teilen ein Terminal in Fenster und Bereiche auf und halten die Shell am Leben, nachdem Sie die Verbindung getrennt haben. Meist laufen sie auf dem Server selbst. Auch in MyXterm funktionieren sie gut: SSH-Tab öffnen und tmux starten, wie überall sonst.

## Der Verbindungsmanager

Ein Verbindungsmanager setzt am anderen Ende an: bei der Liste der Maschinen, die Sie betreuen. Genau das sind MobaXterm, SecureCRT und Royal TS, und genau das ist MyXterm. In MyXterm gibt es:

- **Gespeicherte Sessions.** Hosts liegen in einem Baum mit Ordnern und auf einer durchsuchbaren Hosts-Seite, ob zehn oder zehntausend. Jeder Eintrag merkt sich Protokoll, Port, Benutzer, Schlüssel und Optionen.
- **Viele Protokolle in einem Fenster.** SSH-, Telnet- und serielle Terminals, RDP- und VNC-Desktops, alles in Tabs.
- **Dateien neben der Shell.** Ein SFTP-Panel öffnet sich neben dem SSH-Terminal, gebunden an denselben Host und Benutzer.
- **Tunnel und Jump-Hosts.** Portweiterleitungen und Proxys richten Sie einmal pro Session ein.
- **Sicher abgelegte Zugangsdaten.** Gespeicherte Passwörter bleiben im Schlüsselspeicher des Systems (Keychain, Credential Manager oder Secret Service), nie in einer Klartextdatei.
- **Der richtige Host, immer im Blick.** Jeder entfernte Tab trägt eine Leiste mit dem Namen des Hosts, die sich nicht ausblenden lässt. Eine Session lässt sich als PROD markieren: Dann sind auch ihre Tabs markiert, und riskante Aktionen wie Einfügen per Maus sind abgeschaltet oder fragen vorher nach.

Ein Terminalemulator macht Ihre lokale Shell besser. Ein Verbindungsmanager hilft Ihnen, auf vielen anderen Rechnern zu arbeiten, ohne sie zu verwechseln. Netzwerk-, Security- und Betriebsingenieure verbringen den größten Teil ihres Tages in der zweiten Art von Werkzeug.

MyXterm ist kostenlos und quelloffen, für macOS, Windows und Linux, ohne kostenpflichtige Edition. Wenn Sie von MobaXterm kommen, zeigt die [Vergleichsseite](/mobaxterm-alternative), was gleich ist und was noch fehlt. Builds gibt es auf der [Download-Seite](/download).

## Neu

In diesem Beitrag nichts: Er erklärt, was MyXterm ist.

## Behoben

In diesem Beitrag nichts.

## Nicht getestet

Mit diesem Beitrag kommt nichts Neues in die App.

Fragen oder Ideen? Starten Sie gern eine Diskussion in den [GitHub Discussions](https://github.com/adramelech/MyXterm/discussions) oder melden Sie einen Fehler in den [GitHub Issues](https://github.com/adramelech/MyXterm/issues): Sie können mit einer Antwort und einer Korrektur innerhalb weniger Stunden oder Tage rechnen.
