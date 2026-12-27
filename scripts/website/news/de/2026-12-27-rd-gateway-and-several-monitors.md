---
title: Remotedesktopgateway und mehrere Monitore in MyXterm 1.0
slug: rd-gateway-and-several-monitors
publish: 2026-12-27
kind: announcement
summary: MyXterm 1.0 erreicht Windows-Desktops über ein Remotedesktopgateway und verteilt sie auf alle Ihre Monitore. Kostenlos und Open Source.
source: 27aa0b5e426b
---

Zwei Funktionen, nach denen Menschen, die mit Windows-Desktops arbeiten, als Erstes fragen, sind in [MyXterm 1.0.0](/docs/changelog#v1.0.0): RDP über ein **Remotedesktopgateway** und **ein Remotedesktop auf mehreren Monitoren**. Beide sind kostenlos, wie alles in MyXterm.

## Über ein Gateway, ohne VPN

Viele Firmen lassen Sie einen Computer in ihrem Netz nur über ein Gateway auf Port 443 erreichen. Bearbeiten Sie die RDP-Session, haken Sie **Über ein Remotedesktopgateway** an und geben Sie dessen Adresse ein. Der Desktop öffnet sich in einem Tab neben Ihren SSH-Sessions, unter macOS, Windows und Linux.

- Eine Anmeldung für Gateway und Computer oder je eine eigene. Ein Passwort wird erst gesendet, nachdem das Zertifikat der Stelle geprüft wurde, für die es bestimmt ist.
- Der Streifen über dem Desktop nennt den Weg, Gateway › Computer, und sagt, was das Gateway verbietet.
- Schlägt etwas fehl, lesen Sie, ob es das Gateway oder der Computer war, und warum.
- Importe aus `.rdp`-Dateien, Remote Desktop Connection Manager, mRemoteNG und Remmina füllen das Gateway aus.

![Ein Windows-Server-2022-Desktop in einem MyXterm-Tab; im Streifen darüber steht gateway.example.net › anna@app-01.example.net, und er hat die Schaltfläche „Auf Monitore“.](/assets/remote/rdp-gateway-strip-1-0.png)

[Schritt für Schritt, mit dem, wonach Sie Ihren Administrator fragen, und den häufigen Fehlern](/articles/rd-gateway-client-mac-windows-linux).

## Ein Desktop auf allen Ihren Monitoren

Drücken Sie auf einem Mac oder Windows-PC **Auf Monitore** über einem verbundenen Desktop. Jeder Monitor bekommt ein Vollbildfenster. Das entfernte Windows sieht echte Monitore, jeden mit eigener Skalierung, ein maximiertes Fenster füllt also einen davon und nicht alle.

![Ein Windows-Server-2022-Desktop auf zwei Monitoren: links der Editor, rechts der Datei-Explorer, jeweils unter einem MyXterm-Streifen, der Gateway und Computer nennt.](/assets/remote/rdp-two-monitors-1-0.png)

Sie können bestimmte Monitore wählen und die anderen für Ihre eigenen Programme behalten. **Zurück in ein Fenster**, das Schließen eines Fensters oder das Abstecken eines Monitors trennt nie die Verbindung.

[So nutzen Sie es, mit Skalierung und Grenzen](/articles/rdp-multiple-monitors-mac-windows).

## Wer sonst beides hat

Wir haben am 26. Dezember 2026 die Seiten von 16 Programmen und von kleineren Open-Source-Programmen gelesen. MobaXterm hat beides, unter Windows. Royal TS und Remote Desktop Manager haben beides und sind nicht Open Source. Remmina hat beides unter Linux. MyXterm ist das einzige kostenlose Open-Source-Programm, das wir gefunden haben, das beides selbst kann, in eigenen Fenstern, unter macOS und unter Windows, neben SSH, SFTP und VNC. [Die Tabelle mit einer Quelle für jede Zeile](/articles/rd-gateway-client-mac-windows-linux#compare) zeigt, wer was hat. Haben wir ein Programm übersehen, sagen Sie es uns, und wir ergänzen es.

## Was noch nicht geht

- Das Gateway muss Benutzername und Passwort annehmen. Microsoft Entra ID, ein zweiter Faktor, eine Smartcard und Kerberos funktionieren dort nicht; dafür nehmen Sie die App von Microsoft.
- Wir haben ein echtes Gateway ausprobiert, Windows Server 2022, von einem Mac und von Windows 11 aus. Domänenkonten und andere Gateways sind nicht getestet.
- Mehrere Monitore funktionieren unter macOS und Windows, nicht unter Linux. Wir haben sie unter Windows 11 ausprobiert, mit zwei Monitoren über dieses Gateway; unter macOS gibt es dafür nur automatisierte Tests. Der entfernte Computer braucht Windows 8.1, Windows Server 2012 R2 oder neuer.

MyXterm 1.0.0 gibt es auf der [Downloadseite](/download). Verhält sich Ihr Gateway anders? Schreiben Sie in den [GitHub Discussions](https://github.com/adramelech/MyXterm/discussions) oder [eröffnen Sie ein Issue](https://github.com/adramelech/MyXterm/issues) mit dem Text unter Details, ohne Namen und Adressen. Korrekturen kommen meist innerhalb von Stunden bis Tagen.
