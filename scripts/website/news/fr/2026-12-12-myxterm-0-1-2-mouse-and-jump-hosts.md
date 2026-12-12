---
title: MyXterm 0.1.2 : la souris dans mc et vim, hôtes de rebond conservés
slug: myxterm-0-1-2-mouse-and-jump-hosts
publish: 2026-12-12
kind: announcement
summary: MyXterm 0.1.2 apporte la souris à mc, htop, vim et tmux, garde les hôtes de rebond de ~/.ssh/config et corrige ce que des utilisateurs ont signalé.
source: 665698d1261f
---

[MyXterm v0.1.2](https://github.com/adramelech/MyXterm/releases/tag/v0.1.2) est publié sur GitHub. Il corrige ce que des utilisateurs ont signalé après la [0.1.1](/news/myxterm-0-1-1-terminal-scrollbar). Merci à tous ceux qui ont écrit, et à l’utilisateur qui a envoyé un correctif avec ses tests pour le [#196](https://github.com/adramelech/MyXterm/issues/196).

## Ajouté

- **La souris dans les programmes du terminal.** Midnight Commander, htop, vim avec `mouse=a` et tmux reçoivent maintenant les clics, les glissements et la molette quand ils demandent la souris ([#220](https://github.com/adramelech/MyXterm/issues/220)). Maintenez **Shift** pour sélectionner du texte ou remonter dans l’historique comme avant. Vérifié à la main sous Windows 11, Linux et macOS.
- **La fenêtre se souvient de sa taille et de sa position**, et revient agrandie ou en plein écran si elle l’était ([#212](https://github.com/adramelech/MyXterm/issues/212)).
- **Les sessions RDP et VNC dans l’import MobaXterm**, avec hôte, port, nom d’utilisateur (RDP), dossier et commentaire. Les sessions derrière une passerelle SSH ou une RD Gateway sont ignorées, avec la raison. Les mots de passe ne sont toujours jamais importés.

## Corrigé

- Les hôtes de `~/.ssh/config` contournaient leur hôte de rebond quand il était défini avec `ProxyCommand`, dans un bloc à joker comme `Host *.lab` ou dans un bloc `Match` ([#205](https://github.com/adramelech/MyXterm/issues/205)). Chaque hôte est maintenant résolu comme le fait `ssh`. Un hôte au trajet incertain n’est pas importé, et un avis le nomme.
- Le panneau Fichiers ne suivait pas le dossier du terminal quand le shell ne le signale pas avec OSC 7, comme avec bash standard ([#207](https://github.com/adramelech/MyXterm/issues/207)). Sur les serveurs Linux, il interroge maintenant le serveur sur son propre canal à chaque Entrée ; rien n’est tapé dans votre terminal.
- Les sessions MobaXterm avec identifiant enregistré recevaient le nom d’utilisateur `[admin]` ; c’est maintenant `admin`.
- Un refus de connexion nomme désormais les méthodes proposées ([#208](https://github.com/adramelech/MyXterm/issues/208)) ; l’échec signalé là est encore à l’étude.
- Settings et les autres pages d’outils défilent quand elles sont plus hautes que la fenêtre ([#175](https://github.com/adramelech/MyXterm/issues/175), [#203](https://github.com/adramelech/MyXterm/issues/203)).
- Sur les écrans petits ou mis à l’échelle, la barre de titre de la première fenêtre se trouvait au-dessus de l’écran ([#221](https://github.com/adramelech/MyXterm/issues/221)). La fenêtre tient maintenant dans l’écran.
- Une partie du texte de la page Tunnels était noire dans les thèmes Dark et High contrast ([#219](https://github.com/adramelech/MyXterm/issues/219)).
- Un onglet SSH utilisant l’OpenSSH du système pouvait se terminer avec « too long for Unix domain socket » ([#196](https://github.com/adramelech/MyXterm/issues/196)).
- Le RDP vers un Windows Server avec licences Bureau à distance échouait avec « invalid securityHeaderFlags » ([#199](https://github.com/adramelech/MyXterm/pull/199)). Vérifié à la main sur un tel serveur.
- Le paquet du Microsoft Store suit désormais la politique de virtualisation du Store ([#209](https://github.com/adramelech/MyXterm/pull/209)) et exige donc Windows 11. Sous Windows 10, utilisez le paquet .msi, zip ou winget.
- La saisie sur un port COM sous Windows se bloquait tant que le port attendait des données ([#217](https://github.com/adramelech/MyXterm/issues/217)).
- Fermer la fenêtre avec son bouton X termine maintenant les journaux de session, comme Quit.

Les [notes de version](/docs/changelog#v0.1.2) contiennent toutes les entrées, dont une mise à jour de sécurité du code de signature P-521.

## Pas encore testé

- Le port série sous Windows, le correctif des sockets et l’ajustement aux petits écrans : tests automatiques seulement.
- La sélection avec Shift+glisser dans mc, htop, vim et tmux : tests automatiques seulement.
- La taille et la position de la fenêtre : vérifiées à la main sous macOS, et fenêtre agrandie sous Linux ; pas sous Windows.
- Les deux imports : vérifiés à la main avec des fichiers de test, pas à travers un vrai hôte de rebond.
- Follow terminal folder : pas encore sur Check Point.
- Les couleurs de Tunnels : pas entièrement vérifiées sous Linux.
- Le paquet du Store : pas encore installé depuis le Store.

## Mise à jour

Récupérez la 0.1.2 sur la [page de téléchargement](/download). Vérifiez chaque téléchargement avec `SHA256SUMS` ([comment](/articles/is-myxterm-safe-to-install)).

Un problème ou un manque ? Ouvrez une discussion dans [GitHub Discussions](https://github.com/adramelech/MyXterm/discussions) ou [signalez un problème](https://github.com/adramelech/MyXterm/issues). Nous répondons en général en quelques heures ou jours.
