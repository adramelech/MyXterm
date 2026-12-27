---
title: Les fenêtres tmux en onglets dans MyXterm 1.0
slug: tmux-windows-as-tabs
publish: 2026-12-27
kind: announcement
summary: MyXterm 1.0 ouvre chaque fenêtre d’une session tmux dans son propre onglet, avec un défilement normal et sans touche préfixe, sous macOS, Windows et Linux.
source: 148b40887808
---

tmux garde vos programmes en marche sur un serveur quand la connexion tombe. Dans [MyXterm 1.0.0](/docs/changelog#v1.0.0), chaque fenêtre d’une session tmux peut s’ouvrir dans **son propre onglet**, et ses volets divisent cet onglet. Vous défilez, cherchez et copiez comme dans tout autre onglet, sans la touche préfixe. Cela marche sous macOS, Windows et Linux, et c’est gratuit, comme tout dans MyXterm.

![Les fenêtres d’une session tmux dans des onglets de MyXterm, les volets de celle au premier plan en écran divisé.](/assets/shots1120/v1-tmux-tabs-dark.png)

## Ouvrir une session

Avec un onglet SSH au premier plan, tapez « tmux » dans la zone de recherche et choisissez **Sessions tmux de cet hôte…**. Chaque session figure deux fois dans la liste :

- Son **nom** ouvre un onglet avec tmux tel que vous le connaissez, avec sa ligne d’état et ses propres touches.
- **Une fenêtre par onglet** ouvre un onglet pour chaque fenêtre.

Les dernières lignes démarrent une nouvelle session. Tout passe par la connexion que vous avez déjà.

![Les sessions tmux d’un hôte dans MyXterm : chacune s’ouvre dans un onglet, ou avec chaque fenêtre en onglet.](/assets/shots1120/v1-tmux-list-dark.png)

## Les changements passent dans les deux sens

- Divisez un onglet, et tmux divise le volet. Dupliquez un onglet, et tmux ouvre une fenêtre. Renommez un onglet, et la fenêtre porte le nouveau nom.
- Faites glisser la ligne entre deux volets, ou double-cliquez dessus pour des tailles égales. **Changer la disposition du fractionnement** et le zoom marchent aussi.
- Une fenêtre qu’un collègue ou un programme ouvre devient un onglet derrière les autres. Elle ne vous prend jamais le clavier.
- Chaque volet a une barre avec le nom de l’hôte. Sur un hôte marqué PROD, chaque volet est PROD.

## Rien ne s’arrête par accident

Fermer un onglet ne fait que le ranger : la fenêtre et ses programmes continuent sur le serveur. MyXterm demande avant d’arrêter un volet ou une fenêtre. Quand la connexion tombe, appuyez sur **Reconnecter** dans un onglet, et tous les onglets de la session reviennent, avec ce qui s’est passé entre-temps.

## Ce qui le permet dans tmux

tmux a un mode contrôle, `tmux -CC`, pour les programmes qui montrent ses fenêtres à leur façon. iTerm2 l’utilise sous macOS. MyXterm l’utilise sous macOS, Windows et Linux, et le lance pour vous.

## Ce qu’il faut, et les limites

- tmux 3.2 ou plus récent sur l’hôte, et le moteur SSH propre à MyXterm. macOS et Linux commencent avec l’OpenSSH du système : changez cela dans Modifier la session, SSH avancé.
- Les touches de tmux lui-même ne font rien dans ces onglets, et il n’y a pas de ligne d’état. Si vous les voulez, ouvrez la session par son nom.
- Au plus 40 fenêtres s’ouvrent en onglets, avec au plus 32 volets chacune. MyXterm ne reconnecte pas ces onglets de lui-même.
- Nous l’avons essayé à la main depuis macOS et Windows 11 avec tmux 3.2a, et depuis Linux avec 3.2a et 3.8, pas sur une ligne lente.

[Pas à pas, avec un tableau de qui fait quoi dans tmux](/articles/tmux-windows-as-tabs).

MyXterm 1.0.0 est sur la [page de téléchargement](/download). Votre tmux se comporte autrement ? Écrivez dans [GitHub Discussions](https://github.com/adramelech/MyXterm/discussions) ou [ouvrez un ticket](https://github.com/adramelech/MyXterm/issues) avec la version de tmux. Nous corrigeons généralement en quelques heures à quelques jours.
