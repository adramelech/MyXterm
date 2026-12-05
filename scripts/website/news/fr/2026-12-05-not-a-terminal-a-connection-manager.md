---
title: MyXterm n’est pas un émulateur de terminal, c’est un gestionnaire de connexions
slug: not-a-terminal-a-connection-manager
publish: 2026-12-05
kind: announcement
summary: Ghostty, iTerm2 et tmux améliorent le shell de votre ordinateur. MyXterm, comme MobaXterm, gère vos connexions vers beaucoup d’autres machines.
source: 02d47fc2bb29
---

Ceux qui découvrent MyXterm demandent souvent comment il se situe par rapport à Ghostty, iTerm2, WezTerm, Windows Terminal ou tmux. Réponse courte : ce sont de bons outils, mais ils répondent à un autre problème. MyXterm appartient à une autre catégorie, celle de MobaXterm, SecureCRT et Royal TS.

## L’émulateur de terminal

Un émulateur de terminal affiche un shell sur votre propre ordinateur. Ghostty, iTerm2, Alacritty, WezTerm et Windows Terminal rivalisent de vitesse, de polices, de couleurs et de gestion du clavier. Pour joindre un serveur, vous y tapez `ssh user@host`, comme n’importe quelle autre commande. Le terminal ne sait pas que ce serveur existe, comment il s’appelle, quelle clé il demande ni qu’il fait tourner la production.

## Le multiplexeur

tmux et GNU Screen découpent un terminal en fenêtres et en volets et gardent le shell actif après la déconnexion. Ils tournent en général sur le serveur lui-même. Ils fonctionnent aussi très bien dans MyXterm : ouvrez un onglet SSH et lancez tmux, comme partout ailleurs.

## Le gestionnaire de connexions

Un gestionnaire de connexions part de l’autre bout : la liste des machines dont vous avez la charge. C’est ce que sont MobaXterm, SecureCRT et Royal TS, et c’est ce qu’est MyXterm. Dans MyXterm, vous trouvez :

- **Des sessions enregistrées.** Les hôtes sont rangés dans une arborescence avec des dossiers et dans une page Hosts où l’on peut chercher, qu’il y en ait dix ou dix mille. Chacun garde son protocole, son port, son utilisateur, sa clé et ses options.
- **Plusieurs protocoles dans une seule fenêtre.** Terminaux SSH, Telnet et série, bureaux RDP et VNC, tous en onglets.
- **Les fichiers à côté du shell.** Un panneau SFTP s’ouvre à côté du terminal SSH, lié au même hôte et au même utilisateur.
- **Tunnels et hôtes de rebond.** La redirection de ports et les proxys se configurent une fois par session.
- **Des identifiants bien gardés.** Les mots de passe enregistrés restent dans le trousseau du système (Keychain, Credential Manager ou Secret Service), jamais dans un fichier en clair.
- **Le bon hôte, toujours visible.** Chaque onglet distant porte un bandeau au nom de l’hôte, impossible à masquer. Une session peut être marquée PROD : ses onglets le sont aussi, et les actions risquées comme le collage à la souris sont désactivées ou demandent confirmation.

Un émulateur de terminal améliore votre shell local. Un gestionnaire de connexions vous aide à travailler sur beaucoup d’autres machines sans les confondre. Les ingénieurs réseau, sécurité et exploitation passent l’essentiel de leur journée dans le second type d’outil.

MyXterm est gratuit et open source, pour macOS, Windows et Linux, sans édition payante. Si vous venez de MobaXterm, la [page de comparaison](/mobaxterm-alternative) montre ce qui est identique et ce qui manque encore. Les versions sont sur la [page de téléchargement](/download).

## Ajouté

Rien dans ce billet : il explique ce qu’est MyXterm.

## Corrigé

Rien dans ce billet.

## Non testé

Ce billet n’apporte rien de nouveau dans l’application.

Des questions ou des idées ? Ouvrez une discussion dans les [GitHub Discussions](https://github.com/adramelech/MyXterm/discussions) ou signalez un bug dans les [GitHub Issues](https://github.com/adramelech/MyXterm/issues) : vous pouvez compter sur une réponse et un correctif en quelques heures ou quelques jours.
