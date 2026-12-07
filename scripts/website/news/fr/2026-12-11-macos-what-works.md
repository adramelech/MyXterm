---
title: "MobaXterm pour Mac ? MyXterm 0.1.0"
slug: macos-what-works
publish: 2026-12-11
kind: announcement
summary: MobaXterm n’existe que sous Windows. MyXterm 0.1.0, client SSH gratuit avec SFTP pour Mac : .dmg notarisé ou Homebrew, ~/.ssh/config, trousseau, RDP.
image: assets/shots1120/hosts-dark.png
image_alt: La page Hosts sur un Mac avec des sessions enregistrées marquées PROD, STG et LAB, thème sombre.
image_caption: macOS, 6 décembre 2026. Hôtes de démonstration sur des adresses de documentation.
source: 5b4114111f66
---

MobaXterm est un programme Windows : il ne fonctionne pas sur Mac. MyXterm en est une alternative gratuite et open source, un client SSH avec navigateur SFTP, développé sur un Mac. La 0.1.0 fonctionne sur les Mac Apple silicon et, avec un paquet distinct, sur les Mac Intel. Voici ce qui marche, comment l’installer et ce qui n’est pas encore testé. Le détail, de Gatekeeper aux noms des périphériques série, se trouve dans le nouveau guide [MyXterm sous macOS](/articles/myxterm-on-macos).

## Installation

- **Homebrew :** `brew install --cask adramelech/tap/myxterm`, et `brew upgrade --cask myxterm` pour mettre à jour.
- **Image disque :** le `.dmg` de la [page de téléchargement](/download-macos) ; faites glisser MyXterm sur Applications. Un `.zip` contenant la même application est aussi disponible.

L’application est signée avec un Developer ID et notarisée par Apple : macOS ne demande donc qu’une fois s’il faut ouvrir une application téléchargée depuis Internet. Vous pouvez quand même vérifier le fichier avec `shasum -a 256` par rapport à `SHA256SUMS`.

## Ce qui fonctionne

- **SSH** via l’OpenSSH de votre système par défaut : `~/.ssh/config`, votre agent et vos clés fonctionnent comme dans Terminal. Les hôtes de `~/.ssh/config` sont listés dans la barre latérale. Le moteur intégré peut être choisi session par session.
- **Files et Commander :** SFTP à côté du terminal sur la même connexion, et une copie à deux panneaux entre votre Mac et le serveur.
- **Mots de passe** dans votre trousseau « session », non synchronisé avec iCloud et jamais dans un fichier. La saisie clavier sécurisée (Secure Keyboard Entry) est activée tant qu’un champ de mot de passe a le clavier.
- **Raccourcis** avec ⌘, une barre de menus native, et Option as Meta si vous le souhaitez.
- **Bureau à distance** dans un onglet (encore expérimental) : le bureau d’un serveur Windows se place à côté de vos sessions SSH. VNC s’ouvre dans Partage d’écran ; un onglet VNC intégré figure sur la [feuille de route](/roadmap).
- **Consoles série** sur les périphériques `/dev/cu.*`, et redirection X11 avec XQuartz.

Ces captures viennent de macOS le 6 décembre, connecté aux machines de laboratoire du projet :

![Une session SSH divisée en deux volets, avec le panneau Files ouvert sur /etc du serveur](/assets/remote/ssh-files.png)
![Fiche de nouvelle clé d’hôte avec l’empreinte SHA256](/assets/shots1120/hostkey-dark.png)
![Commander : le dossier Applications de ce Mac et /var/log du serveur côte à côte](/assets/remote/ssh-commander.png)
![Une session SSH marquée PROD sur le bandeau d’identité, l’onglet et la barre d’état](/assets/shots1120/prod-strip-dark.png)
![Un bureau Windows 11 via le Bureau à distance dans un onglet MyXterm](/assets/remote/rdp-windows.png)

## Limites connues

- Le paquet Intel n’a été lancé qu’en CI, pas testé à la main, et rien n’a été testé sous macOS antérieur à 26.
- La redirection X11 est partielle, et l’onglet Bureau à distance ne peut pas encore se connecter à GNOME Remote Desktop.
- Le zoom du terminal n’est pas mémorisé après un redémarrage.
- Le mode série a été testé sur une paire de ports virtuels, pas avec un vrai adaptateur USB.

## Dites-le-nous

Quelque chose d’étrange sur votre Mac ? Ouvrez une [GitHub Discussion](https://github.com/adramelech/MyXterm/discussions) ou un [ticket](https://github.com/adramelech/MyXterm/issues). La plupart des correctifs sortent en quelques heures à quelques jours.
