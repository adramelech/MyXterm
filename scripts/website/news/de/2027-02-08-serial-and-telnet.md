---
title: Serielle Konsolen und Telnet für Netzwerkgeräte
slug: serial-and-telnet
publish: 2027-02-08
summary: Serielle Sessions mit Port-Erkennung, Herstellervorgaben und Send BREAK sowie ein Telnet-Client, dessen Identitätsstreifen stets „unverschlüsselt“ sagt.
source: 1bc9142df50c
---

Nicht alles spricht SSH. Out-of-Band-Konsolen, frisch ausgepackte Switches und Laborgeräte brauchen weiterhin ein serielles Kabel oder Telnet. Beide Session-Typen kamen am 27. November 2026 in MyXterm ([0f97796](https://github.com/adramelech/MyXterm/commit/0f97796)).

## Seriell

Legen Sie eine Session an, wählen Sie die Kachel Serial, und der Editor listet die gefundenen Ports auf. Bei USB-Adaptern zeigt er Hersteller- und Produkt-IDs sowie den Produktnamen. Refresh sucht erneut. Unter macOS werden nur die Geräte `/dev/cu.*` aufgeführt, also die, die Sie für ausgehende Verbindungen brauchen.

Die Leitungseinstellungen:

- Baudrate 9600 bis 115200 oder ein eigener Wert;
- Datenbits, Parität und Stoppbits;
- Flusssteuerung: keine, RTS/CTS oder XON/XOFF.

Es gibt Vorgaben für Konsolen von Cisco, Juniper, Arista und FortiGate (9600 8N1), jeweils mit einem Link zur Herstellerdokumentation, und eine BREAK-Dauer (standardmäßig 250 ms). Send BREAK sitzt im Identitätsstreifen und auf ⌘⌥B (Ctrl+Shift+Alt+B unter Windows und Linux), für die Momente, in denen Sie in ROMMON oder einen Bootloader müssen.

Fehler enden in einem klaren Zustand DISCONNECTED statt in einem Hänger: Der Port ist belegt, Ihnen fehlen Rechte (unter Linux verweist die Meldung auf die Gruppe `dialout`), oder der Adapter wurde abgezogen. Unter Unix wartet der Leser in `poll(2)` ohne Timer, eine untätige Konsole weckt die CPU also nicht nach Zeitplan.

## Telnet

Telnet-Sessions nehmen Host und Port (standardmäßig 23) und handeln die üblichen Optionen aus: Suppress Go-Ahead, Echo, Terminaltyp, Fenstergröße und Binary. Die Engine ist so geschrieben, dass die Aushandlung nicht in eine Schleife geraten kann. Der Identitätsstreifen zeigt in jedem Telnet-Bereich TELNET · unencrypted, und der Tooltip im Baum sagt „Telnet · not encrypted“ in Worten.

Beide Typen laufen auf derselben Terminal-Engine wie alles andere ([Session::spawn_stream](https://github.com/adramelech/MyXterm/commit/0f97796)): ein Lese-Thread mit einem festen Puffer, eine begrenzte Schreibwarteschlange und Verbindungsaufbau außerhalb des UI-Threads. Bricht die Leitung ab, bekommen sie die Reconnect-Leiste im Bereich ([bcb06b5](https://github.com/adramelech/MyXterm/commit/bcb06b5)), und das Session-Logging funktioniert auch bei ihnen.

## Gegen was getestet?

Der serielle Code wurde an einem Pseudoterminal-Paar getestet: Ein- und Ausgabe, Schließen, Abziehen und BREAK. Auf echter USB-Hardware wurde er **noch nicht** verifiziert, ebenso wenig das Zurücklesen der Leitungseinstellungen, der Empfang von BREAK oder der Betrieb unter Windows und Linux. Unter Windows weckt der Leser außerdem alle 500 ms auf, statt ohne Timer zu warten.

Der Telnet-Client wurde am 28. November gegen sechs öffentliche Telnet-Dienste getestet, und ein Fehler in der Aushandlung wurde gefunden und behoben. Darum geht es im nächsten Beitrag. Das alles ist der Stand vom 28. November 2026, vor jedem Versuch mit echten Geräten von Cisco oder Juniper oder mit Konsolenservern; den heutigen Stand zeigt die [Funktionsseite](/features). Stand: SER-001 und PROTO-001 in [features.toml](https://github.com/adramelech/MyXterm/blob/main/docs/features.toml).
