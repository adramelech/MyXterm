---
title: La page Hosts et l’arborescence des sessions
slug: hosts-page-and-sessions-tree
publish: 2026-11-30
summary: Là où vous arrivez dans MyXterm : une page Hosts en cartes ou en liste, et une arborescence de sessions avec dossiers, icônes, glisser-déposer et annulation.
image: assets/shots1120/hosts-dark.png
image_alt: Fenêtre Hosts en thème sombre avec la barre latérale Sessions et des cartes marquées PROD, STG et LAB.
image_caption: La page Hosts et la barre latérale Sessions en thème sombre. Données de démonstration fictives.
source: f0871b475c7b
---

> Mise à jour du 5 décembre 2026 : MyXterm n’est plus en pré-alpha. Il en est à la version candidate 0.1.0-rc.5, sans version stable pour l’instant. Voir les [notes de version](/docs/changelog).

MyXterm est un poste de travail gratuit et open source (Apache-2.0) pour les personnes qui passent la journée dans des terminaux : shells locaux, SSH, transfert de fichiers, tunnels et consoles série dans une seule fenêtre, pour macOS, Windows et Linux. Il est écrit en Rust avec la boîte à outils GPUI, et il en est au stade pré-alpha. Il est développé et utilisé sur macOS, les versions Windows et Linux sortent de la CI, et il n’existe pas encore de version signée. Ces articles hebdomadaires présentent une partie de l’application à la fois, avec des liens vers les commits qui la portent.

Le premier porte sur l’endroit où vous arrivez : la liste des machines auxquelles vous vous connectez.

## La page Hosts

L’onglet Hosts est épinglé en premier. Il est arrivé le 27 novembre 2026 ([a18d5de](https://github.com/adramelech/MyXterm/commit/a18d5de)) et a été redessiné le 28 novembre ([8b14f13](https://github.com/adramelech/MyXterm/commit/8b14f13)). Chaque session enregistrée est une carte compacte avec son nom, l’adresse et la chaîne de rebonds (`bastion01 › ops@192.0.2.30`), et une seule marque d’environnement. Les cartes sont regroupées par dossier, et l’en-tête de chaque groupe résume son contenu, production en premier.

Une règle compte plus qu’il n’y paraît : un simple clic ne fait que sélectionner une carte, et c’est le double-clic ou Entrée qui connecte. Un clic égaré ne peut pas ouvrir une session de production. Au-delà de 200 hôtes, la page passe par défaut à une vue en liste virtualisée, avec un sélecteur Cards / List ([17d62a0](https://github.com/adramelech/MyXterm/commit/17d62a0)).

## L’arborescence des sessions

La barre latérale montre le même inventaire sous forme d’arbre. Le 28 novembre, elle est passée sur un index en cache ([4b07f1b](https://github.com/adramelech/MyXterm/commit/4b07f1b)). L’index n’est reconstruit que lorsque le stockage, le filtre ou l’ensemble des dossiers repliés change, et l’arbre est dessiné comme une liste virtualisée de lignes de 28 px. Sur un inventaire fictif de 10 000 sessions réparties dans 867 dossiers, la construction de l’index a pris environ 5 ms et une frappe dans le filtre environ 0,09 ms en médiane sur le Mac de développement ([notes du benchmark](https://github.com/adramelech/MyXterm/blob/main/benchmarks/results/2026-11-28-session-tree-index/README.md)). Le temps d’image dans l’application en fonctionnement n’a pas encore été mesuré, cette partie reste donc un objectif.

Le même jour est arrivé le travail sur les dossiers :

- **De vrais dossiers.** Les dossiers vides existent par eux-mêmes. Chaque création, renommage, déplacement, dégroupement ou suppression est une seule écriture dans le fichier de sessions, avec une notification Undo ([bb29d69](https://github.com/adramelech/MyXterm/commit/bb29d69), [9453a82](https://github.com/adramelech/MyXterm/commit/9453a82)).
- **Une suppression prudente.** Supprimer un dossier ouvre une fenêtre qui compte ses sessions, sous-dossiers, sessions PROD et onglets ouverts. Elle précise que les identifiants ne sont pas supprimés, et Cancel est le choix par défaut.
- **Le glisser-déposer** pour une session, un dossier ou une sélection multiple (Cmd/Ctrl-clic, Maj-clic), plus « Move to… », couper-coller, dépliage automatique au survol et Échap pour annuler ([573219b](https://github.com/adramelech/MyXterm/commit/573219b)). Déposer un dossier dans lui-même est refusé. « Lock the session tree » dans Settings bloque tout déplacement.
- **Une icône par type de connexion.** SSH, mosh, Telnet, shell local, série, RDP, VNC, SFTP et FTP ont chacun leur glyphe, et l’infobulle dit « Telnet · not encrypted » en toutes lettres ([964923b](https://github.com/adramelech/MyXterm/commit/964923b)).

L’arbre s’utilise entièrement au clavier. Les flèches déplacent la sélection, Gauche et Droite replient et déplient, Entrée ouvre, Shift+F10 ouvre le menu de la ligne, et la saisie revient au filtre.

## Pas encore fait

Au 28 novembre 2026, les dossiers ne transmettent pas encore de réglages par défaut à leurs sessions. Le jeu d’icônes n’a pas non plus été vérifié à l’affichage pour chaque taille et chaque thème. Les deux points sont suivis dans [features.toml](https://github.com/adramelech/MyXterm/blob/main/docs/features.toml) (SESS-002).
