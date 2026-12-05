---
title: Depuis RC1 : vos étiquettes d’environnement, le changement de mot de passe et d’autres correctifs
slug: since-rc1-labels-and-password-changes
publish: 2026-12-03
kind: announcement
summary: Étiquettes d’environnement personnalisées, Change et Forget pour les mots de passe, collage PROD plus strict, correctifs RDP. En préversion, puis dans RC2.
source: e790c9a5a601
---

Tout ce qui suit a été fusionné dans la branche principale le 3 décembre 2026, après le build de [RC1](/news/release-candidate-1). C’est dans la préversion la plus récente, [preview-1843de1](https://github.com/adramelech/MyXterm/releases/tag/preview-1843de1), et ce sera dans RC2. RC2 est en préparation et n’est pas encore publiée. Deux de ces points avaient été demandés dans [GitHub Discussions](https://github.com/adramelech/MyXterm/discussions) ; merci.

## Ajouté

- **Vos propres étiquettes d’environnement** ([#105](https://github.com/adramelech/MyXterm/pull/105), demandé dans [#86](https://github.com/adramelech/MyXterm/discussions/86)). **Settings → Hosts → Environment labels** ajoute des étiquettes comme DEV, QA ou le nom d’un client, chacune avec une couleur et un interrupteur **production-like**. Une étiquette « comme la production » reçoit toutes les protections de PROD : la protection du collage, pas de reconnexion automatique, la bande PROD. PROD reste intégrée. Si le fichier des étiquettes est illisible, chaque étiquette personnalisée compte comme « comme la production » jusqu’à ce qu’il redevienne lisible, et un avis le signale.
- **Changer et oublier un mot de passe enregistré** ([#101](https://github.com/adramelech/MyXterm/pull/101), demandé dans [#87](https://github.com/adramelech/MyXterm/discussions/87)). Dans l’éditeur de session, sous **Sign in with** : **Change password…** ouvre deux champs masqués, et **Forget password** demande deux appuis et supprime le mot de passe du trousseau du système. La fenêtre Credentials nomme ses boutons de la même façon.
- **Option as Meta** sur macOS (touche Option gauche, droite ou les deux) et **Alt as Meta** sous Windows et Linux, désactivés par défaut ([#106](https://github.com/adramelech/MyXterm/pull/106)).
- **Move Tab Left** et **Move Tab Right** dans le menu Window de macOS ([#106](https://github.com/adramelech/MyXterm/pull/106)).

## Corrigé

- **Remember this password après une faute de frappe.** Si vous aviez coché la case, tapé un mauvais mot de passe puis le bon, rien n’était enregistré. La case reste désormais cochée au second essai ([#101](https://github.com/adramelech/MyXterm/pull/101)).
- **Protection du collage en PROD.** Une seule commande terminée par un saut de ligne partait directement dans une session PROD et s’y exécutait. Désormais, PROD demande avant tout collage contenant un saut de ligne, quel que soit le type de saut de ligne ([#102](https://github.com/adramelech/MyXterm/pull/102)).
- **RDP après un redimensionnement.** Un bureau xrdp pouvait rester noir après le redimensionnement de l’onglet ([#97](https://github.com/adramelech/MyXterm/pull/97)).
- **Gros fichiers via le presse-papiers RDP.** Un fichier de 16 Mo n’arrivait jamais, sans aucun message d’erreur. Les gros fichiers arrivent désormais, l’onglet affiche la progression, et un échec indique le fichier et la raison ([#103](https://github.com/adramelech/MyXterm/pull/103)).
- **Les noms d’utilisateur RDP avec des espaces** ou des lettres non latines, comme un compte Windows « John Smith », étaient refusés ([#117](https://github.com/adramelech/MyXterm/pull/117)).
- **Shift+F10** atteint désormais le programme du terminal ; un **Cmd-clic** sur une simple adresse web demande avant d’ouvrir ; un filtre qui ne laisse qu’un hôte enregistré l’ouvre avec **Entrée**, sauf s’il est en PROD ; fermer un shell local inactif ne demande plus confirmation ([#106](https://github.com/adramelech/MyXterm/pull/106)).
- La fenêtre About affiche la nouvelle icône Trail ([#110](https://github.com/adramelech/MyXterm/pull/110)).

## Pas encore testé

Ces points ont été vérifiés par des tests automatisés, pas à la main dans l’application en marche :

- la page de réglages des étiquettes à l’écran, en thème sombre, clair et contraste élevé ;
- Change et Forget, et la séquence Remember après une faute de frappe, avec chacun des deux moteurs SSH ;
- la protection du collage dans une vraie session PROD, et sous Windows et Linux ;
- la copie de gros fichiers vers un serveur Windows (le correctif de redimensionnement xrdp a été testé contre un vrai xrdp dans la CI) ;
- Option as Meta sur un vrai clavier, et les noms d’utilisateur RDP avec des espaces dans le client propre à Windows et dans Remmina.

Vous avez essayé la préversion ? Dites-nous ce qui marche et ce qui ne marche pas dans [GitHub Discussions](https://github.com/adramelech/MyXterm/discussions).
