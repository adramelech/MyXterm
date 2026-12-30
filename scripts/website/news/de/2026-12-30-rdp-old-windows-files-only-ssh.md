---
title: Bald in MyXterm: RDP zu Windows Server 2012 R2, SSH-Sitzungen nur für Dateien
slug: rdp-old-windows-files-only-ssh
publish: 2026-12-30
kind: announcement
summary: Fertig nach MyXterm 1.0.1: Remotedesktop zu alten Windows-Servern, SSH-Sitzungen nur für Dateien und das Ersetzen eines geänderten Zertifikats.
source: a622c86232ef
---

Drei Tage nach [MyXterm 1.0.1](/news/myxterm-1-0-1) ist die Liste für die nächste Version gewachsen. Vieles davon hat @bolausson geschrieben. In einer veröffentlichten Version steckt noch nichts: 1.0.1 ist weiterhin die neueste, und der letzte Vorschau-Build vom 28. Dezember ist älter als diese Änderungen.

## Neu

- **SSH-Sitzungen, die nur Dateien öffnen** ([#516](https://github.com/adramelech/MyXterm/pull/516)). Manche Konten dürfen Dateien übertragen, bekommen aber kein Terminal. MyXterm verlangte zuerst ein Terminal, und die Sitzung endete mit einem Fehler. Jetzt öffnet „Öffnen als: Nur Dateien“ im Sitzungseditor direkt die beiden Dateifenster. Schließt ein Server das Terminal sofort, bietet der Tab an, die Dateien zu öffnen.
- **Ein geändertes Zertifikat ersetzen** ([#530](https://github.com/adramelech/MyXterm/pull/530)). Windows erneuert sein Remotedesktop-Zertifikat etwa alle sechs Monate. MyXterm hält dann zu Recht an, aber zum Weitermachen mussten Sie eine Datei bearbeiten. Jetzt gibt es dort „Zertifikat ersetzen…“: MyXterm zeigt beide Fingerabdrücke und fragt noch einmal nach. Bei einem PROD-Host tippen Sie das Ende des neuen Fingerabdrucks ein. Das gilt für RDP, RD-Gateway, FTPS und S3.
- **Mehr Platz im Fenster**, von @bolausson. Sitzungsliste und Dateibereich haben einen Griff zum Ausblenden und für die Breite ([#522](https://github.com/adramelech/MyXterm/pull/522)), die Übertragungsliste hat eine eigene Höhe ([#531](https://github.com/adramelech/MyXterm/pull/531)), und eine kompakte Sitzungsliste zeigt mehr Zeilen ([#533](https://github.com/adramelech/MyXterm/pull/533)).
- **Weniger suchen**, von @bolausson. Ordner und gespeicherte Anmeldung einer Sitzung wählen Sie aus einer durchsuchbaren Liste ([#518](https://github.com/adramelech/MyXterm/pull/518)), und ein Untermenü enthält alle Importe ([#519](https://github.com/adramelech/MyXterm/pull/519)).
- **Text aus Meldungen kopieren**, von @bolausson: einen Fehler oder einen Fingerabdruck, direkt aus der Meldung ([#532](https://github.com/adramelech/MyXterm/pull/532)).

## Behoben

- **Remotedesktop zu Windows Server 2012 R2 und 2008 R2** ([#534](https://github.com/adramelech/MyXterm/pull/534)). Mit dem Zertifikat, das Windows selbst erstellt, bieten diese Server nur ältere Verschlüsselungen an, und die Verbindung endete beim TLS-Handshake. MyXterm bietet jetzt eine davon als letzte Wahl an, neuere Server nutzen also weiter die besseren. Der Tab zeigt dann „Alte Verschlüsselung“. Windows Server 2008 R2 braucht außerdem Microsofts Update KB3080079.
- **Das Schließen eines Tabs konnte einen Kopiervorgang abbrechen** ([#527](https://github.com/adramelech/MyXterm/pull/527)), behoben von @bolausson. War die Shell beendet, während noch Dateien kopiert wurden, schloss sich der Tab ohne Rückfrage. Jetzt fragt er nach.
- **Lesbare Farben** ([#530](https://github.com/adramelech/MyXterm/pull/530)). Text auf farbigem Hintergrund, etwa in Midnight Commander oder htop, ist in jedem Farbschema lesbar.

## Noch nicht getestet

- Die RDP-Korrektur wurde mit einem Windows Server 2022 geprüft, der auf die Verschlüsselungen von 2012 R2 beschränkt war, nicht mit einem echten 2012 R2 oder 2008 R2.
- Das Ersetzen eines Zertifikats wurde von Hand mit FTPS und Remotedesktop ausprobiert, nicht mit RD-Gateway oder S3.
- Die Höhe der Übertragungsliste, die kompakte Liste, das Kopieren aus Meldungen und die Rückfrage beim Schließen wurden von Hand nur unter Windows 11 ausprobiert.

## Bis zur nächsten Version

Bricht ein alter Windows-Server die Verbindung heute ab? Klicken Sie im Remotedesktop-Tab auf „Im System-Client öffnen“: Dann verbindet sich das Programm Ihres Systems. Hat sich ein Zertifikat geändert, vergleichen Sie zuerst den Fingerabdruck. Die Meldung nennt die Zeile, die aus `cert_pins.txt` entfernt werden muss.

Remotedesktop in MyXterm ist neu für Sie? Lesen Sie über [RDP auf dem Mac](/articles/free-rdp-client-mac) oder [über ein RD-Gateway](/articles/rd-gateway-client-mac-windows-linux). Um Dateien geht es in [SFTP neben dem Terminal](/articles/sftp-side-panel-ssh-terminal).

Läuft bei Ihnen noch ein echter Windows Server 2012 R2? Schreiben Sie uns in den [GitHub Discussions](https://github.com/adramelech/MyXterm/discussions), wie es klappt, oder [eröffnen Sie ein Issue](https://github.com/adramelech/MyXterm/issues). Korrekturen kommen meist innerhalb von Stunden bis Tagen.
