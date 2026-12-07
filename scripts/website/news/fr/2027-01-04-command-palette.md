---
title: Une seule boîte pour les hôtes et les commandes
slug: command-palette
publish: 2027-01-04
summary: La palette de commandes sur Cmd+K / Ctrl+Shift+K : onglets ouverts, hôtes récents, toutes les commandes et user@host, sans jamais présélectionner la production.
image: assets/crops/palette-detail.png
image_alt: Palette de commandes avec les résultats de la recherche « web-eu » et l’indication Connect to PROD.
image_full: assets/shots1120/palette-dark.png
image_caption: La palette de commandes avec une recherche sur « web-eu ». Données de démonstration fictives.
source: dd9665aefb00
---

Si vous ne retenez qu’un raccourci dans MyXterm, retenez ⌘K sur macOS ou Ctrl+Shift+K sous Windows et Linux. Il ouvre une seule boîte qui trouve les hôtes et les commandes, et qui peut se connecter à une destination que vous tapez.

## Comment on en est arrivé là

La palette est arrivée le 27 novembre 2026 sous forme de liste à recherche approximative sur toutes les commandes et tous les hôtes enregistrés ou issus de `~/.ssh/config` ([3a08ab2](https://github.com/adramelech/MyXterm/commit/3a08ab2)). Dès le départ, le menu principal et la palette sont construits à partir d’une seule liste de commandes, et un test unitaire vérifie que les identifiants de commande sont uniques et qu’aucun raccourci ⌘ ne déborde sur Windows ou Linux.

Le 28 novembre, elle est aussi devenue la boîte unique pour se connecter ([e1a3236](https://github.com/adramelech/MyXterm/commit/e1a3236)). Le champ de connexion rapide séparé a été retiré, et un test vérifie que la palette connecte tout ce que l’ancien champ connectait : `user@host`, `ssh -p 2222 user@host`, les URL `ssh://` et `ssh host`. ⌘Entrée sur une destination tapée l’enregistre d’abord comme session. Une destination qui ne se lit pas explique pourquoi dans la liste. ⌘O et ⌘⇧P ouvrent toujours la même boîte.

## Ce que montre une boîte vide

Une requête vide ne déverse pas tout l’inventaire ([326babf](https://github.com/adramelech/MyXterm/commit/326babf)). Elle montre, dans cet ordre :

1. les onglets ouverts, les plus récents d’abord (jusqu’à cinq, sans l’onglet actuel) ;
2. les hôtes récents (jusqu’à cinq, ou vos favoris tant qu’il n’y a pas d’historique) ;
3. six commandes courantes.

La ligne d’un hôte déjà ouvert indique « open » et bascule vers son onglet au lieu d’ouvrir une seconde connexion.

## Règles de production

Rien n’est sélectionné à l’ouverture de la boîte si la première ligne est un hôte enregistré. Entrée juste après ⌘K ne peut jamais vous connecter où que ce soit ([b5bf93a](https://github.com/adramelech/MyXterm/commit/b5bf93a)). Un onglet, une commande ou un `user@host` tapé en première position peut être présélectionné, car aucun d’eux n’ouvre par surprise une session de production enregistrée. Quand la ligne en surbrillance est un hôte de production, le pied de page affiche **↩ Connect to PROD** en rouge.

Les commandes qui ne peuvent pas agir dans le contexte actuel sont masquées au lieu d’échouer. « Reconnect this tab », par exemple, est masqué quand il n’y a rien à reconnecter. Les raccourcis sont affichés sous forme de touches, et le pied de page compte les correspondances (« N of M »).

Un bug a été corrigé en chemin : la palette pouvait rester affichée sans focus clavier après l’ouverture d’un onglet derrière elle. Elle se ferme désormais correctement.

## État

Au 28 novembre 2026, la boîte de commandes complète dans [features.toml](https://github.com/adramelech/MyXterm/blob/main/docs/features.toml) (APP-004) est encore marquée prévue ; sa liste de critères d’acceptation va plus loin que ce qui est décrit ici. Ce que décrit cet article est dans l’application aujourd’hui.
