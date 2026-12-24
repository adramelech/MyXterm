---
title: Des paquets pour chaque système, et lesquels sont signés
slug: release-packages-and-signing
publish: 2027-03-29
summary: Un seul workflow produit les paquets macOS, Windows et Linux. L’app Mac est signée et notarisée ; Windows et Linux pas encore. Ce que cela change, et le plan.
source: 0a95ac7cd203
---

Depuis le 28 novembre 2026, le workflow de release de MyXterm produit de vrais paquets installables, pas seulement des fichiers zip ([503740a](https://github.com/adramelech/MyXterm/commit/503740a)). La première version candidate, [v0.1.0-rc.1](https://github.com/adramelech/MyXterm/releases/tag/v0.1.0-rc.1), en est sortie le 3 décembre 2026. Cet article décrit l’état à cette date.

## Ce qui est produit

À partir d’une seule exécution de `release-build.yml`, avec le profil `release` et l’optimisation complète à l’édition des liens :

| Système | Fichiers |
|---|---|
| Linux x86_64 | `.tar.gz`, `.deb`, `.rpm`, AppImage |
| macOS Apple silicon | `.zip` et `.dmg` (MyXterm.app avec un lien vers Applications) |
| Windows x86_64 | `.zip`, `.msi` (installation pour toute la machine avec une entrée dans le menu Démarrer), et un `.msix` pour le Microsoft Store |

Un seul fichier `SHA256SUMS` les couvre tous. Sous Linux, il y a une entrée de bureau et des métadonnées AppStream, et la fenêtre annonce l’identifiant `org.myxterm.MyXterm` pour que les docks la regroupent avec son lanceur ([d2ab4b7](https://github.com/adramelech/MyXterm/commit/d2ab4b7)). Les outils d’empaquetage sont épinglés à des versions exactes, et l’outil AppImage et son runtime sont vérifiés par rapport à des sommes SHA-256 enregistrées avant usage.

Le workflow teste ce qu’il produit : les métadonnées des paquets, l’AppImage, le `.dmg` monté, ainsi que l’installation, le lancement et la désinstallation du MSI. Depuis le 3 décembre, chaque paquet Linux est aussi lancé une fois, après que les paquets portables ont planté au démarrage pendant les tests de la version candidate ([#107](https://github.com/adramelech/MyXterm/pull/107)).

Pousser un tag `v*` aboutit à une version préliminaire en **brouillon** qui reste privée jusqu’à ce qu’elle soit relue et publiée à la main. Chaque fusion dans la branche principale produit aussi une préversion, marquée comme build de test.

## Ce qui est signé

- **macOS : signé et notarisé.** Depuis le build 0bbbf8d du 3 décembre 2026, l’app et le `.dmg` sont signés avec le Developer ID du projet et notarisés par Apple, avec le ticket agrafé ([#98](https://github.com/adramelech/MyXterm/pull/98), [actualité](/news/mac-signed-and-notarized)). Un double-clic ouvre l’app.
- **Windows : pas encore.** SignPath Foundation, qui signe gratuitement les projets open source, a refusé la demande du 28 novembre 2026 : le projet n’avait pas encore assez de visibilité publique. Nous déposerons une nouvelle demande. En attendant, SmartScreen affiche « Éditeur inconnu » (Unknown publisher). MyXterm est dans le [Microsoft Store](https://apps.microsoft.com/detail/9P17PJMVCL8P) : Microsoft signe ce que le Store distribue, donc une installation depuis le Store n’affiche aucun avertissement.
- **Linux : pas encore.** Les paquets ne sont pas signés avec GPG. Des dépôts apt et dnf signés et Flathub sont possibles plus tard.
- **Avis de mise à jour : signés.** Le fichier que l’application lit pour apprendre l’existence de nouvelles versions, `latest.json`, est signé avec la clé de release du projet, et l’application vérifie cette signature ([#94](https://github.com/adramelech/MyXterm/pull/94)). RC1 est la première version à en bénéficier.

Le plan et son état figurent dans [SIGNING.md](https://github.com/adramelech/MyXterm/blob/main/docs/release/SIGNING.md).

## D’ici là

Vérifiez chaque téléchargement avec `SHA256SUMS`. Sous Windows, « Informations complémentaires > Exécuter quand même » (More info > Run anyway) convient pour un fichier dont vous avez vérifié la somme de contrôle. Ne désactivez pas SmartScreen ou Gatekeeper pour lancer MyXterm.
