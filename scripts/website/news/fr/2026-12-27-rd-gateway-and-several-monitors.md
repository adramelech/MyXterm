---
title: Passerelle Bureau à distance et multi-écran dans MyXterm 1.0
slug: rd-gateway-and-several-monitors
publish: 2026-12-27
kind: announcement
summary: MyXterm 1.0 atteint les bureaux Windows par une passerelle Bureau à distance et en étale un sur tous vos écrans, gratuit et open source.
source: 27aa0b5e426b
---

Deux fonctions que les personnes travaillant sur des bureaux Windows demandent en premier sont dans [MyXterm 1.0.0](/docs/changelog#v1.0.0) : le RDP par une **passerelle Bureau à distance**, et **un bureau distant sur plusieurs écrans**. Les deux sont gratuites, comme tout dans MyXterm.

## Par une passerelle, sans VPN

Beaucoup d’entreprises ne permettent d’atteindre un ordinateur de leur réseau que par une passerelle sur le port 443. Modifiez la session RDP, cochez **Par une passerelle Bureau à distance** et saisissez son adresse. Le bureau s’ouvre dans un onglet à côté de vos sessions SSH, sur macOS, Windows et Linux.

- Une seule connexion pour la passerelle et l’ordinateur, ou une pour chacun. Un mot de passe n’est envoyé qu’après vérification du certificat de l’endroit auquel il est destiné.
- Le bandeau au-dessus du bureau nomme le chemin, passerelle › ordinateur, et dit ce que la passerelle interdit.
- En cas d’échec, vous lisez si c’était la passerelle ou l’ordinateur, et pourquoi.
- Les imports depuis des fichiers `.rdp`, Remote Desktop Connection Manager, mRemoteNG et Remmina remplissent la passerelle.

![Un bureau Windows Server 2022 dans un onglet MyXterm ; le bandeau au-dessus affiche gateway.example.net › anna@app-01.example.net et porte le bouton Utiliser les écrans.](/assets/remote/rdp-gateway-strip-1-0.png)

[Pas à pas, avec ce qu’il faut demander à votre administrateur et les erreurs courantes](/articles/rd-gateway-client-mac-windows-linux).

## Un bureau sur tous vos écrans

Sur un Mac ou un PC Windows, appuyez sur **Utiliser les écrans** au-dessus d’un bureau connecté. Chaque écran reçoit une fenêtre en plein écran. Le Windows distant voit de vrais écrans, chacun à sa propre échelle : une fenêtre agrandie en remplit un et non tous.

![Un bureau Windows Server 2022 sur deux écrans : le Bloc-notes sur celui de gauche, l’Explorateur de fichiers sur celui de droite, chacun sous un bandeau MyXterm qui nomme la passerelle et l’ordinateur.](/assets/remote/rdp-two-monitors-1-0.png)

Vous pouvez choisir certains écrans et garder les autres pour vos propres programmes. **Revenir à une fenêtre**, fermer une fenêtre ou débrancher un écran ne vous déconnecte jamais.

[Mode d’emploi, avec la mise à l’échelle et les limites](/articles/rdp-multiple-monitors-mac-windows).

## Qui d’autre a les deux

Le 26 décembre 2026, nous avons lu les pages de 16 programmes, et de plus petits programmes open source. MobaXterm a les deux, sous Windows. Royal TS et Remote Desktop Manager ont les deux et ne sont pas open source. Remmina a les deux sous Linux. MyXterm est le seul programme gratuit et open source que nous ayons trouvé qui fait lui-même les deux, dans ses propres fenêtres, sur macOS et sur Windows, à côté de SSH, SFTP et VNC. [Le tableau avec une source pour chaque ligne](/articles/rd-gateway-client-mac-windows-linux#compare) montre qui propose quoi. Si nous avons oublié un programme, signalez-le-nous et nous l’ajouterons.

## Ce qui ne fonctionne pas encore

- La passerelle doit accepter un nom d’utilisateur et un mot de passe. Microsoft Entra ID, un second facteur, une carte à puce et Kerberos n’y fonctionnent pas ; utilisez l’application de Microsoft dans ces cas.
- Nous avons essayé une passerelle réelle, Windows Server 2022, depuis un Mac et depuis Windows 11. Les comptes d’un domaine et les autres passerelles ne sont pas testés.
- Les écrans multiples fonctionnent sur macOS et Windows, pas sous Linux. Nous les avons essayés sous Windows 11, avec deux écrans à travers cette passerelle ; sous macOS, ils n’ont que des tests automatisés. L’ordinateur distant doit avoir Windows 8.1, Windows Server 2012 R2 ou plus récent.

MyXterm 1.0.0 est sur la [page de téléchargement](/download). Votre passerelle se comporte autrement ? Écrivez dans [GitHub Discussions](https://github.com/adramelech/MyXterm/discussions) ou [ouvrez un ticket](https://github.com/adramelech/MyXterm/issues) avec le texte affiché sous Détails, sans noms ni adresses. Nous corrigeons généralement en quelques heures à quelques jours.
