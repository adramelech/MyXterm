---
title: "Quitter MobaXterm : vos sessions en une minute"
slug: moving-from-mobaxterm
publish: 2026-12-16
kind: announcement
summary: Exportez vos sessions MobaXterm, importez-les dans MyXterm et prenez vos repères : ce qui passe, ce qui ne passe jamais, et ce qu'ajoute 0.1.2.
source: 910b39e42a47
---

Vous venez de MobaXterm ? Inutile de retaper vos hôtes. Le guide complet, avec ses sources, est [Comment déplacer vos sessions MobaXterm vers un Mac ou Linux](/articles/move-mobaxterm-sessions-to-mac-linux).

## 1. Sortir les sessions de MobaXterm

MyXterm lit l'un ou l'autre de ces deux fichiers :

- **Un export.** Dans la barre latérale de MobaXterm, faites un clic droit sur un dossier de sessions et choisissez « Export sessions from this folder » (le dossier du haut prend tout) pour obtenir un fichier `.mxtsessions`.
- **MobaXterm.ini lui-même.** D'après la documentation de Mobatek, il se trouve dans le dossier MobaXterm de Documents (édition installée) ou à côté du programme (portable). Fermez MobaXterm avant de le copier.

Les fichiers `.mobaconf` et les exports du registre ne sont pas lus. Le fichier liste vos hôtes et noms d'utilisateur : transférez-le par un canal de confiance.

## 2. Importer

Installez MyXterm depuis la [page de téléchargement](/download), choisissez **Session › Import from MobaXterm…** (ou **Import** sur la page Hosts) et le fichier. Un résumé indique ce qui sera enregistré, ce qui est ignoré et pourquoi, et quels réglages ne sont pas appliqués. Rien n'est enregistré avant que vous appuyiez sur Import, et réimporter le même fichier ne crée pas de doublons.

**Ce qui passe en 0.1.1 :** les sessions SSH avec nom, dossiers, hôte, port et nom d'utilisateur ; les passerelles SSH en chaîne d'hôtes de rebond, dans le même ordre ; les commentaires en notes de session.

**Ce qui ne passe pas :**

- **Les mots de passe, jamais.** MyXterm ne lit que les sections de sessions et ne déchiffre rien. Tapez chaque mot de passe une fois ; « Remember this password » le range dans le trousseau du système.
- **Chemins de clés privées, commande à la connexion, clés de passerelle et réglages de proxy.** Comptés comme non appliqués ; choisissez de nouveau votre clé.
- **Les autres types de session :** Telnet, série, SFTP, FTP, shells et, en 0.1.1, RDP et VNC sont ignorés et comptés par type.

## Nouveau dans 0.1.2

Au 11 décembre, 0.1.2 est en relecture avec les [correctifs demandés par les utilisateurs](/news/first-week-user-requests) et n'est pas encore sortie. Deux changements à l'import :

- **Les sessions RDP et VNC** passent avec hôte, port, nom d'utilisateur (RDP), dossier et commentaire. Celles derrière une passerelle SSH ou un RD Gateway sont ignorées avec la raison, au lieu de se connecter par un autre chemin.
- **Les sessions avec un identifiant enregistré MobaXterm**, dont l'utilisateur s'affiche `[admin]`, reçoivent le nom d'utilisateur `admin`. 0.1.1 garde les crochets : d'ici là, corrigez le nom à la main.

## La disposition que vous connaissez

- **Barre latérale des sessions** à gauche avec vos dossiers ; double-cliquez sur une session pour l'ouvrir.
- **Panneau Files** à côté du terminal, sur la même connexion SSH que son onglet. Le « Follow SSH path » de MobaXterm s'appelle ici « Follow terminal folder » : en 0.1.1 il faut que le shell indique son dossier (OSC 7) ; à partir de 0.1.2 cela marche sur les serveurs Linux sans réglage.
- **Onglets et volets divisés**, jusqu'à neuf volets par onglet. MultiExec devient **Multi-input**, volets PROD exclus par défaut.

Ce qui change :

- Pas de serveur X intégré : X11 va vers celui de votre système, comme XQuartz, Xorg ou VcXsrv. Pas d'outils Unix fournis sous Windows : les onglets locaux lancent vos propres shells.
- Marquez les hôtes de production en PROD et chaque volet l'affiche sur son bandeau d'identité, avec des confirmations en plus.
- Macros, onglet VNC intégré et plugins sont prévus, pas encore faits. Le Bureau à distance en onglet fonctionne mais reste expérimental.

## Écrivez-nous

Le résumé a ignoré une session qu'il aurait dû lire ? [Ouvrez un ticket](https://github.com/adramelech/MyXterm/issues) avec la ligne ignorée, sans hôtes ni noms, ou lancez une [GitHub Discussion](https://github.com/adramelech/MyXterm/discussions). Les correctifs arrivent en général en quelques heures ou quelques jours.
