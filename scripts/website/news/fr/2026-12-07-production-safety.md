---
title: Sécurité de la production : savoir sur quel hôte vous êtes
slug: production-safety
publish: 2026-12-07
summary: Comment MyXterm signale la production : bande d’identité sur chaque volet, PROD en toutes lettres et confirmations qu’Entrée seule ne valide pas.
image: assets/crops/hosts-detail.png
image_alt: Page Hosts de MyXterm : sessions enregistrées sous forme de fiches, chacune avec son utilisateur, son adresse et une étiquette PROD ou STG.
image_full: assets/shots1120/hosts-dark.png
image_caption: Cartes d’hôtes marquées PROD et STG. Données de démonstration fictives.
source: 877ee61b6e49
---

La plupart des accidents de terminal n’ont rien d’exotique. Quelqu’un tape la bonne commande dans la mauvaise fenêtre. MyXterm traite la question « quel est cet hôte, et est-ce la production ? » comme une question à laquelle l’interface doit répondre partout, sans compter sur la seule couleur. L’essentiel de ce qui suit est arrivé les 27 et 28 novembre 2026.

## La bande d’identité

Chaque volet de terminal a une bande d’identité qu’on ne peut pas masquer. Depuis le 28 novembre, elle commence par une plaque d’environnement pleine (PROD, STG, LAB ou votre propre libellé) et sa bande de couleur, suivies de l’hôte et des rebonds ([c281596](https://github.com/adramelech/MyXterm/commit/c281596)). Depuis le 3 décembre, vous pouvez définir vos propres libellés avec une couleur, et un libellé marqué « comme la production » bénéficie de toutes les protections de PROD ([#105](https://github.com/adramelech/MyXterm/pull/105)). Dans un onglet divisé, chaque volet a sa propre bande. L’onglet lui-même affiche l’environnement le plus sensible parmi ses volets, si bien qu’un onglet avec un seul volet de production se lit comme de la production.

Les sessions Telnet gardent une plaque d’avertissement qui indique qu’elles ne sont pas chiffrées.

## Sélectionner n’est pas se connecter

- Sur la page Hosts, un simple clic sélectionne une carte. Le double-clic ou Entrée connecte ([8b14f13](https://github.com/adramelech/MyXterm/commit/8b14f13)).
- Sélectionner un hôte de production affiche son identité dans la barre d’état avec l’indication **↩ Connect to PROD** en rouge, en toutes lettres ([8cda239](https://github.com/adramelech/MyXterm/commit/8cda239)).
- La palette de commandes ne présélectionne un hôte enregistré que si votre filtre n’en laisse qu’un seul, et jamais un hôte de production. Son pied de page indique « Connect to PROD » quand Entrée ferait cela ([326babf](https://github.com/adramelech/MyXterm/commit/326babf), [b5bf93a](https://github.com/adramelech/MyXterm/commit/b5bf93a), [#106](https://github.com/adramelech/MyXterm/pull/106)).

## Des confirmations qu’Entrée ne valide pas

En production, les cartes de confirmation n’ont pas de choix par défaut sur Entrée, si bien qu’un Entrée réflexe ne fait rien. Tab atteint chaque bouton, et Entrée n’active que le bouton qui a le focus ([#104](https://github.com/adramelech/MyXterm/pull/104)). La plupart demandent aussi un second appui sur le bouton dangereux. La règle couvre :

- la fermeture d’onglets ou de volets avec des sessions actives ([258fce5](https://github.com/adramelech/MyXterm/commit/258fce5)) ;
- l’écrasement, la suppression et les changements de permissions dans le panneau Files ([7ffb76b](https://github.com/adramelech/MyXterm/commit/7ffb76b)) ;
- la copie, le déplacement et la suppression dans le Commander à deux panneaux ([f6e63d2](https://github.com/adramelech/MyXterm/commit/f6e63d2)) ;
- la reconnexion d’un volet de production interrompu : Entrée ne fait rien, il faut appuyer deux fois sur R ou sur Reconnect ([bcb06b5](https://github.com/adramelech/MyXterm/commit/bcb06b5), [#104](https://github.com/adramelech/MyXterm/pull/104), [#124](https://github.com/adramelech/MyXterm/pull/124)) ;
- l’approbation d’une nouvelle clé d’hôte sur une session de production ([fef3cb5](https://github.com/adramelech/MyXterm/commit/fef3cb5)) ;
- l’ouverture d’une session RDP ou VNC marquée PROD ([5c7f4b9](https://github.com/adramelech/MyXterm/commit/5c7f4b9)) ;
- le collage dans un volet de production : tout collage contenant un saut de ligne demande d’abord confirmation, car un saut de ligne exécute la commande ([#102](https://github.com/adramelech/MyXterm/pull/102)).

Certaines actions laissent la production de côté par défaut. La saisie multiple (taper dans tous les volets d’un onglet à la fois) ignore les volets PROD tant que vous ne les incluez pas par un second clic délibéré ([cd56c0b](https://github.com/adramelech/MyXterm/commit/cd56c0b)). Les tunnels ne choisissent jamais un hôte porteur à votre place, et ne démarrent jamais automatiquement via un hôte PROD ([737b696](https://github.com/adramelech/MyXterm/commit/737b696), [387de43](https://github.com/adramelech/MyXterm/commit/387de43)). « Open all » sur un dossier demande d’abord confirmation quand le dossier contient une session de production ([4b07f1b](https://github.com/adramelech/MyXterm/commit/4b07f1b)).

Certaines modifications d’une session de production affichent les changements exacts et demandent un second Save : changer la destination (hôte, utilisateur, port, hôte de rebond, clé ou identifiant), activer le transfert d’agent, ou abaisser son environnement ([b4ff64b](https://github.com/adramelech/MyXterm/commit/b4ff64b)).

## Où c’est écrit

Les règles viennent de la section sur la sécurité de la production de la spécification de l’interface ([UI_SPEC.md](https://github.com/adramelech/MyXterm/blob/main/docs/design/UI_SPEC.md)), que chaque fonction doit respecter. Au 28 novembre 2026, il n’existe pas encore de fichier de règles qui pourrait, par exemple, imposer la journalisation sur les volets de production. C’est prévu.
