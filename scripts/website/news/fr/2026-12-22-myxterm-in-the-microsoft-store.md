---
title: MyXterm est dans le Microsoft Store
slug: myxterm-in-the-microsoft-store
publish: 2026-12-22
kind: announcement
summary: MyXterm est désormais dans le Microsoft Store, gratuitement. On y trouve la 0.1.2 ; la 0.1.5 est en certification et arrivera en mise à jour.
source: 569b0ef6ef58
---

**Mise à jour, 1er janvier 2027 :** le Store propose maintenant la version 1.0.0.

MyXterm est désormais dans le Microsoft Store : [obtenir MyXterm dans le Microsoft Store](https://apps.microsoft.com/detail/9P17PJMVCL8P). Il est gratuit, comme par toutes les autres voies, et publié par Pavel Stegnii. Si vous préférez installer vos outils Windows depuis le Store, c’est possible dès aujourd’hui. La version du Store nécessite Windows 11 ; sous Windows 10, utilisez le .zip ou le .msi.

## La version que vous obtenez aujourd’hui

Le Store propose actuellement la **0.1.2**. C’est le paquet de notre première soumission, qui attendait sa certification depuis le 12 décembre parce qu’il déclare des capacités restreintes (restricted capabilities). Ce n’est pas la version la plus récente.

Nous avons soumis la **0.1.5** le 22 décembre, et elle est maintenant en certification. Quand Microsoft l’aura approuvée, le Store mettra l’application à jour tout seul, sans rien vous demander. Cela prend généralement quelques jours, mais nous ne pouvons pas promettre de date. Si vous voulez la 0.1.5 tout de suite, prenez l’un des autres paquets ci-dessous.

## Ce qui change avec le Store

- **Pas d’avertissement SmartScreen.** La version du Store est signée par Microsoft ; Windows n’affiche donc pas l’avertissement « Éditeur inconnu » que provoquent nos fichiers .zip et .msi non signés.
- **Les mises à jour viennent du Store.** Le programme de mise à jour intégré ne s’applique pas à la version du Store ; c’est le Store qui la tient à jour.
- **Même application, même prix.** C’est le même MyXterm gratuit. Il n’y a ni édition payante ni clé de licence.

## Les autres façons de l’installer restent

Rien n’est retiré. Vous pouvez toujours utiliser :

- le .zip portable, qui garde ses données à côté du programme et fonctionne depuis une clé USB ;
- le programme d’installation .msi ;
- Scoop ;
- Chocolatey, avec `choco install myxterm`.

Les étapes de chaque méthode sont sur la [page de téléchargement pour Windows](/download-windows). Un paquet winget est prévu, mais il n’est pas encore disponible. Les fichiers Windows que vous téléchargez directement chez nous ne sont toujours pas signés : SmartScreen avertit donc pour ceux-là. Vérifiez le SHA-256 d’un téléchargement avant de l’exécuter.

## Dites-nous

Si vous installez MyXterm depuis le Store, nous aimerions savoir comment cela se passe, surtout si quelque chose se comporte autrement qu’avec le .zip ou le .msi que vous utilisiez. Lancez une [discussion sur GitHub](https://github.com/adramelech/MyXterm/discussions) ou [ouvrez un ticket](https://github.com/adramelech/MyXterm/issues). Les correctifs arrivent généralement en quelques heures à quelques jours.
