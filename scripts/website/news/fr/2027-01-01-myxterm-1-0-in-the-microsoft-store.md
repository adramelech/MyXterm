---
title: MyXterm 1.0 est maintenant dans le Microsoft Store
slug: myxterm-1-0-in-the-microsoft-store
publish: 2027-01-01
kind: announcement
summary: Microsoft a approuvé MyXterm 1.0.0 : la version stable pour Windows 11, gratuite, signée par Microsoft et sans avertissement SmartScreen.
source: 7f12c5a7d45d
---

Microsoft a approuvé **MyXterm 1.0.0**, disponible dans le Microsoft Store depuis le 1er janvier 2027 : [obtenir MyXterm dans le Microsoft Store](https://apps.microsoft.com/detail/9P17PJMVCL8P). C'est la version stable, gratuite comme partout ailleurs. Microsoft signe cette version, donc SmartScreen n'affiche pas d'avertissement à l'installation. Elle demande Windows 11.

![MyXterm : l'arborescence des sessions à gauche, un terminal SSH au centre et le panneau des fichiers (SFTP) à droite.](/assets/shots1120/v1-workstation-dark.png)

## Si vous avez déjà MyXterm depuis le Store

Jusqu'ici, le Store proposait la 0.1.5. La nouvelle version arrive toute seule, vous n'avez rien à faire. Pour ne pas attendre, cherchez les mises à jour dans l'application Store. Vos sessions, vos réglages et vos mots de passe enregistrés restent en place.

## Ce qui est nouveau par rapport à la 0.1.5

- **Bureau à distance** à travers une [passerelle Bureau à distance](/articles/rd-gateway-client-mac-windows-linux) et sur [plusieurs écrans](/articles/rdp-multiple-monitors-mac-windows), avec le son et les dossiers partagés si vous les autorisez.
- **FTP, FTPS et stockage S3** dans le Commander à deux panneaux, à côté de SFTP.
- **Moniteur de l'hôte** : charge, mémoire, disque et réseau d'un serveur Linux pendant que vous travaillez, sans rien installer sur le serveur.
- **Consoles administrateur** : Invite de commandes et PowerShell dans leur propre fenêtre, désormais aussi dans la version du Store.
- **Serveur X pour Windows**, expérimental et désactivé tant que vous ne l'activez pas pour une session.

L'[article sur la 1.0](/news/myxterm-1-0-0) montre le reste en images, et les [notes de version](/docs/changelog#v1.0.0) énumèrent chaque changement.

## Le Store ou un téléchargement ?

- **Microsoft Store** : Windows 11, signé par Microsoft, mis à jour par le Store. Il n'a ni mode portable, ni entrée dans le menu de l'Explorateur pour les dossiers.
- **.zip, .msi, Scoop et Chocolatey** : Windows 10 et 11. Ces fichiers ne sont pas encore signés, SmartScreen avertit donc avant le premier lancement. Les étapes sont sur la [page de téléchargement pour Windows](/download-windows).

Les téléchargements en sont déjà à la 1.0.1. Cette version répare surtout la mise à jour du .zip portable, que la version du Store n'utilise pas. Microsoft vérifie chaque version avant sa parution : le Store peut donc avoir quelques jours de retard.

## Dites-nous

Quelque chose se comporte autrement que prévu dans la version du Store ? Lancez une [discussion sur GitHub](https://github.com/adramelech/MyXterm/discussions) ou [ouvrez un ticket](https://github.com/adramelech/MyXterm/issues). Nous corrigeons en général en quelques heures ou quelques jours.
