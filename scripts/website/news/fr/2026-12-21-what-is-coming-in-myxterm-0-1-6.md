---
title: Ce qui arrive dans MyXterm 0.1.6
slug: what-is-coming-in-myxterm-0-1-6
publish: 2026-12-21
kind: announcement
summary: Plan de MyXterm 0.1.6 : import MobaXterm avec mots de passe, moniteur de serveur, codes à usage unique, file de transferts et plus. Tout est prévu.
source: af5229f90db6
---

*Cette version est sortie le 27 décembre 2026 sous le nom de [MyXterm 1.0.0](/docs/changelog#v1.0.0). Le plan ci-dessous est conservé tel qu’il a été écrit.*

Voici le plan de MyXterm 0.1.6, la version qui suivra la 0.1.5. **Tout ce qui suit est prévu, rien n'est terminé.** L'ordre peut changer, et les petits éléments peuvent glisser vers la 0.1.7.

## Déjà fusionné pour la 0.1.6

- Les copies portables de Windows peuvent de nouveau se mettre à jour toutes seules ([#435](https://github.com/adramelech/MyXterm/issues/435)). Le programme de mise à jour intégré est corrigé.
- Le site web sert désormais une copie signée des métadonnées de mise à jour, si bien que la recherche de mises à jour fonctionne encore quand GitHub est lent ou bloqué.

## Prévu pour la 0.1.6

1. **Import MobaXterm avec les mots de passe enregistrés et les chemins de clés.** Sur option. Vous saisissez votre mot de passe principal MobaXterm, les mots de passe vont directement dans le trousseau du système et rien de déchiffré n'est écrit sur le disque.
2. **Moniteur de serveur** pour une session SSH : processeur, mémoire, disque, réseau et principaux processus. En lecture seule ; il n'interroge le serveur que tant que le panneau est ouvert.
3. **Codes à usage unique (TOTP et HOTP)** stockés dans le trousseau du système, avec import par QR code. Un code n'est saisi que pour l'hôte auquel il est lié.
4. **File de transferts** avec pause, reprise et nouvel essai.
5. **Aperçu des fichiers distants** sans téléchargement : texte, JSON, CSV et images.
6. **Horodatages** à côté des lignes du terminal ; un clic sur une adresse IP ou sur hôte:port ouvre une session.
7. **Image d'arrière-plan et translucidité** pour le terminal. Désactivées par défaut. La bande d'identité de l'hôte et les marques PROD restent toujours opaques.
8. **Import depuis Xshell et WindTerm.**
9. **Export chiffré de tous les réglages** dans un seul fichier. Les mots de passe sont exclus, sauf si vous cochez « inclure les secrets » ; si vous cochez, ils sont dans le fichier chiffré.
10. **Barre latérale Sessions :** redimensionnement par glissement (la largeur est mémorisée), ordre manuel des dossiers et vos propres titres de section ([#448](https://github.com/adramelech/MyXterm/issues/448)).
11. **Versions Windows pour ARM64** et une version Linux pour les systèmes plus anciens (glibc 2.31, Ubuntu 20.04).
12. Correctifs VNC pour TurboVNC ([#445](https://github.com/adramelech/MyXterm/issues/445), [#422](https://github.com/adramelech/MyXterm/issues/422)) et correctifs mineurs signalés sur GitHub.

## Plus tard, dans la 0.1.7

Panneau Docker, synchronisation chiffrée vers votre propre WebDAV ou S3, verrouillage de l'application, icône de la zone de notification et notes par session.

La [feuille de route](/roadmap#planned-0-1-6) contient la même liste. Il vous manque quelque chose, ou vous avez trouvé un bogue ? Lancez une discussion dans [GitHub Discussions](https://github.com/adramelech/MyXterm/discussions) ou [ouvrez un ticket](https://github.com/adramelech/MyXterm/issues). Nous corrigeons en général en quelques heures, au plus en quelques jours.
