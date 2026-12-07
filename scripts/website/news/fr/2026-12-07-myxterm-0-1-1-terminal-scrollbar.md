---
title: MyXterm 0.1.1 : une barre de défilement pour le terminal
slug: myxterm-0-1-1-terminal-scrollbar
publish: 2026-12-07
kind: announcement
summary: MyXterm 0.1.1 donne au terminal une barre de défilement et le défilement de l’historique avec Shift+PgUp / Shift+PgDn, après le signalement d’un utilisateur.
source: 356fec8ec573
---

[MyXterm v0.1.1](https://github.com/adramelech/MyXterm/releases/tag/v0.1.1) est publié sur GitHub. C’est une petite mise à jour de [0.1.0](/news/myxterm-0-1-0) : le terminal a maintenant une barre de défilement, un nouvel onglet sous Windows ne commence plus avec un historique vide, et le curseur de la barre suit un glissement maintenu. Merci à l’utilisateur qui a [signalé la barre manquante dans le ticket #175](https://github.com/adramelech/MyXterm/issues/175) : quand la sortie dépassait un écran, rien n’indiquait où l’on se trouvait et il n’y avait rien à faire glisser.

## Ajouté

- **Une barre de défilement sur le bord droit du terminal.** C’est une fine surcouche dessinée par-dessus la sortie : le terminal garde donc sa taille et ses colonnes. Elle apparaît pendant que vous faites défiler, tant que la vue est remontée et lorsque vous la pointez, puis se masque après environ une seconde.
- **Faites glisser la barre** pour parcourir l’historique de défilement, ou **cliquez sur sa piste** pour avancer d’une page.
- **Shift+PgUp et Shift+PgDn** parcourent l’historique de défilement page par page sur tous les systèmes. Dans les programmes plein écran comme vim, less et htop, les touches vont au programme et aucune barre n’est dessinée. Maj+Début et Maj+Fin ne sont volontairement pas liées, car l’éditeur de ligne de PowerShell les utilise.
- **Le paquet pour Mac Intel** est désormais construit par le workflow de publication lui-même, à côté de celui pour Apple silicon. La version 0.1.0 l’avait déjà, ajouté après son tag à partir des mêmes sources.

## Corrigé

- Une sortie plus longue qu’un écran n’avait pas de barre de défilement ni de moyen de remonter au clavier ([#175](https://github.com/adramelech/MyXterm/issues/175)).
- Un nouvel onglet local sous Windows affichait une barre de défilement sur toute la hauteur avant que quoi que ce soit s’exécute, parce que le terminal gardait une ligne vide dans son historique quand la console effaçait son écran vide au démarrage. Un historique fait uniquement de lignes vides qu’aucun programme n’a écrites est désormais supprimé, si bien qu’un onglet tout neuf n’a pas d’historique sur aucun système (BUG-093).
- Faire glisser le curseur de la barre de défilement ne faisait rien quand les mouvements du pointeur étaient signalés sans le bouton enfoncé (entrées de sessions de bureau à distance et d’outils d’automatisation), parce que le premier mouvement de ce genre mettait fin au glissement. Le curseur suit maintenant le pointeur jusqu’au relâchement du bouton (BUG-094).

Rien d’autre n’a changé pour les utilisateurs : les autres commits depuis 0.1.0 sont des tests, la CI et le site web. Les [notes de version](/docs/changelog#v0.1.1) contiennent l’entrée, et les [limites connues de 0.1.0](/docs/changelog#v0.1.0-limitations) s’appliquent toujours.

## Pas encore testé

- La barre de défilement et Shift+PgUp / Shift+PgDn sur chaque système, à la main. Pour l’instant, seuls des tests automatiques les couvrent.
- Le glissement du curseur sur chaque système, à la main. Il est couvert par des tests automatiques.
- Le correctif du nouvel onglet à la main sous Windows. Il est couvert par des tests automatiques, y compris une vraie console Windows en CI.
- Le paquet pour Mac Intel sur un Mac Intel. Il n’a été lancé qu’en CI.

## Mettre à jour

Téléchargez 0.1.1 depuis la [page de téléchargement](/download). Il est gratuit et open source, sans compte et sans télémétrie. Vérifiez chaque téléchargement avec `SHA256SUMS` ([comment faire](/articles/is-myxterm-safe-to-install)).

Il manque encore quelque chose dans le terminal ? Lancez une discussion dans [GitHub Discussions](https://github.com/adramelech/MyXterm/discussions) ou [ouvrez un ticket](https://github.com/adramelech/MyXterm/issues). Nous répondons en général en quelques heures, au plus en quelques jours, et un correctif comme celui-ci peut arriver le jour même. La suite est dans la [feuille de route](/roadmap) : un onglet VNC intégré est prévu pour la prochaine version.
