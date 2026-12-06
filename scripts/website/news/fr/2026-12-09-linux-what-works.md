---
title: "MobaXterm pour Linux ? MyXterm 0.1.0"
slug: linux-what-works
publish: 2026-12-09
kind: announcement
summary: MobaXterm n’existe que sous Windows. MyXterm 0.1.0 est un client SSH gratuit avec SFTP pour Linux : .deb, .rpm ou AppImage, Wayland et X11, trousseau.
image: assets/os/linux-hosts-dark.png
image_alt: La page Hosts sous Linux avec des sessions enregistrées marquées PROD, STG et LAB, thème sombre.
image_caption: Linux, 6 décembre 2026. Hôtes de démonstration sur des adresses de documentation.
source: 408f6d5d92db
---

MobaXterm est un programme Windows : il ne fonctionne pas sous Linux. MyXterm en est une alternative gratuite et open source, un client SSH avec navigateur SFTP, et la 0.1.0 fonctionne sur les bureaux Linux x64, sous Wayland ou X11, avec un pilote Vulkan. Voici ce qui marche, comment l’installer et ce qui n’est pas encore testé. Le détail, des règles de fenêtre au groupe `dialout`, se trouve dans le nouveau guide [MyXterm sous Linux](/articles/myxterm-on-linux).

## Installation

- **Debian, Ubuntu, Mint, Pop!_OS :** `sudo apt install ./myxterm_<ver>_amd64.deb`. Gardez le `./`, pour qu’apt utilise le fichier local.
- **Fedora, RHEL et compatibles, openSUSE :** `sudo dnf install ./myxterm-<ver>-1.x86_64.rpm`, ou `sudo zypper install` avec le même fichier.
- **Partout ailleurs :** l’AppImage (elle demande FUSE, ou `--appimage-extract-and-run`) ou le `.tar.gz` portable, qui garde ses données dans un dossier à côté du programme.

Les paquets ne sont pas encore signés avec GPG ; vérifiez-les avec `sha256sum -c SHA256SUMS --ignore-missing`. Tous les fichiers sont sur la [page de téléchargement](/download-linux).

Chaque nuit, la CI installe, démarre, met à jour et supprime les paquets dans des conteneurs vierges : le `.deb` sur Ubuntu 22.04, 24.04 et 26.04 et Debian 12, le `.rpm` sur Rocky Linux 9, AlmaLinux 9 et Fedora, et l’AppImage sur Ubuntu 24.04. À la main, MyXterm a tourné sur un bureau GNOME d’Ubuntu 26.04 sous Wayland et sous X11.

## Ce qui fonctionne

- **SSH** via l’OpenSSH de votre système par défaut : `~/.ssh/config`, votre agent et vos clés fonctionnent comme dans un terminal. Les hôtes de `~/.ssh/config` sont listés dans la barre latérale. Le moteur intégré peut être choisi session par session.
- **Files et Commander :** SFTP sur la même connexion, et une copie à deux panneaux entre votre ordinateur et le serveur.
- **Mots de passe** dans le Secret Service : GNOME Keyring, KWallet ou KeePassXC. Sans lui, MyXterm le signale et ne se rabat jamais sur un fichier.
- **Consoles série :** ajoutez-vous une fois au groupe `dialout` (`uucp` sous Arch), puis reconnectez-vous.
- **Bureau à distance** dans un onglet (encore expérimental), avec xrdp et les serveurs Windows ; Remmina ou FreeRDP si vous préférez. VNC s’ouvre dans vncviewer ou Remmina ; un onglet VNC intégré figure sur la [feuille de route](/roadmap).
- **Raccourcis** avec Ctrl+Shift, comme dans GNOME Terminal.

Ces captures viennent d’un bureau Linux le 6 décembre, avec SSH vers le même ordinateur :

![Un onglet divisé en deux volets de terminal](/assets/os/linux-terminal-split-dark.png)
![Fiche de nouvelle clé d’hôte avec l’empreinte SHA256](/assets/os/linux-hostkey-dark.png)
![Un terminal SSH avec le panneau Files (SFTP) à côté](/assets/os/linux-files-dark.png)
![Commander : cet ordinateur et le serveur côte à côte, avec une copie vérifiée](/assets/os/linux-commander-dark.png)
![Une session SSH marquée PROD sur le bandeau d’identité, l’onglet et la barre d’état](/assets/os/linux-prod-strip-dark.png)

## Limites connues

- x64 uniquement, pas encore de signatures GPG ni de dépôt apt ou dnf.
- Wayland est moins vérifié que X11, et les bureaux autres que GNOME ne le sont pas à la main.
- L’onglet Bureau à distance ne peut pas encore se connecter à GNOME Remote Desktop ; la redirection X11 est partielle.
- Le mode série avec un vrai adaptateur, et les méthodes de saisie comme IBus et fcitx5, ne sont pas testés sous Linux.

## Dites-le-nous

Vous utilisez une autre distribution ou un autre bureau ? Racontez-nous comment cela s’est passé. Ouvrez une [GitHub Discussion](https://github.com/adramelech/MyXterm/discussions) ou un [ticket](https://github.com/adramelech/MyXterm/issues) ; la plupart des correctifs sortent en quelques heures à quelques jours.
