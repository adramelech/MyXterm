---
title: Deux moteurs SSH et la carte de clé d’hôte
slug: two-ssh-engines
publish: 2026-12-14
summary: MyXterm peut utiliser l’OpenSSH du système ou son propre moteur intégré. Comment choisir, ce que vérifie le moteur intégré et la connexion dans le volet.
image: assets/crops/editor-detail.png
image_alt: Éditeur de session avec PROD sélectionné, champs SSH et aperçu de la commande.
image_full: assets/shots1120/editor-dark.png
image_caption: L’éditeur de session. Données de démonstration fictives.
source: 68fc2108ac34
---

MyXterm a deux façons d’établir une connexion SSH, et vous choisissez l’une ou l’autre pour chaque session. Les deux sont arrivées le 27 novembre 2026.

## L’OpenSSH du système

Par défaut sur macOS et Linux, un onglet SSH lance votre propre `ssh`. Votre `~/.ssh/config`, votre agent et votre fichier known_hosts fonctionnent exactement comme dans n’importe quel autre terminal. MyXterm le démarre avec un socket de contrôle, si bien que les volets divisés, les onglets dupliqués et le panneau Files utilisent la même connexion et que vous ne vous connectez qu’une fois.

## Le moteur intégré

Le second moteur est celui de MyXterm, construit sur la bibliothèque Rust russh ([0201703](https://github.com/adramelech/MyXterm/commit/0201703)). Les raisons de ce choix sont dans [ADR-0004](https://github.com/adramelech/MyXterm/blob/main/docs/architecture/adr/ADR-0004-native-ssh-russh.md). Vous l’activez avec la case « Built-in SSH engine » sous Advanced SSH dans l’éditeur de session ([c206ae0](https://github.com/adramelech/MyXterm/commit/c206ae0)). C’est le choix par défaut sous Windows, où l’OpenSSH fourni ne sait pas partager une connexion entre plusieurs volets.

Ce qu’il fait :

- **Des vérifications known_hosts à chaque rebond** d’une chaîne de rebonds : entrées en clair et hachées, `[host]:port`, jokers et `@revoked`. Une clé modifiée, révoquée ou illisible est un arrêt net. Les deux empreintes sont affichées, le seul bouton est Disconnect, et rien n’est envoyé à ce serveur.
- **Un gestionnaire d’authentification** qui essaie l’agent, puis les fichiers de clés, puis un mot de passe, puis keyboard-interactive, en n’utilisant que les méthodes proposées par le serveur. Chaque question n’est posée qu’une fois par rebond, et un mot de passe erroné n’est jamais renvoyé tout seul.
- **Les hôtes de rebond** (chaînes ProxyJump), un shell PTY avec redimensionnement, exec, SFTP et redirections locales.

Les options qu’il ne prend pas encore en charge (X11, transfert d’agent et commande distante) sont refusées dans l’éditeur au lieu d’être ignorées en silence.

## La connexion dans le volet

Avec le moteur intégré, chaque question apparaît sous forme de carte dans le volet qui l’a posée, jamais dans une fenêtre séparée ([fef3cb5](https://github.com/adramelech/MyXterm/commit/fef3cb5), [c767083](https://github.com/adramelech/MyXterm/commit/c767083)). Le volet montre où il en est : connexion, vérification de la clé d’hôte, authentification, ouverture du shell.

La carte de clé d’hôte affiche l’empreinte et le rebond auquel elle appartient, avec Trust and save, Trust once et Cancel. Sur une session de production, elle n’a pas de choix par défaut sur Entrée. Les cartes de mot de passe et de phrase secrète utilisent un champ masqué, effacé après usage. Le texte keyboard-interactive est présenté comme « venant du serveur, non vérifié ».

Une carte dans un onglet en arrière-plan attend là et ajoute un badge à l’onglet. Elle ne prend jamais le focus de l’onglet dans lequel vous tapez. Tout ce qui est tapé dans le terminal avant l’ouverture du shell est abandonné, et non envoyé plus tard.

## Tests

Le moteur est arrivé avec 22 tests unitaires, 17 tests contre un serveur SSH en processus et 9 tests contre des serveurs de test Docker. Ils incluent des fichiers known_hosts lus et écrits par OpenSSH dans les deux sens. Les résultats contre des serveurs publics feront l’objet d’un article ultérieur.

Au 28 novembre 2026, le moteur intégré est marqué partiel dans [features.toml](https://github.com/adramelech/MyXterm/blob/main/docs/features.toml) (SSH-001, SSH-013). La reconnexion automatique et les clés d’hôte par certificat ne sont pas encore là.
