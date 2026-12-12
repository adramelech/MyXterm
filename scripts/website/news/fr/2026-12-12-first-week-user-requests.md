---
title: Ce que les utilisateurs ont demandé la première semaine
slug: first-week-user-requests
publish: 2026-12-12
kind: announcement
summary: La souris dans mc et vim, les hôtes de rebond de ~/.ssh/config, une fenêtre qui garde sa place : les retours après 0.1.0 et où en est chacun.
source: 066e0f1c8a74
---

Dans la semaine qui a suivi [0.1.0](/news/myxterm-0-1-0) et [0.1.1](/news/myxterm-0-1-1-terminal-scrollbar), des utilisateurs ont ouvert des tickets sur GitHub et commenté les annonces du lancement. Merci à tous ceux qui ont écrit, surtout à ceux qui ont joint des étapes, des captures ou, une fois, un correctif avec ses tests. Voici l'état au 11 décembre 2026.

## Corrigé, dans 0.1.2

Ces correctifs sont écrits et en relecture pour la prochaine version, 0.1.2, réunis dans [une pull request](https://github.com/adramelech/MyXterm/pull/232). **0.1.2 n'est pas encore sortie.** La plupart sont couverts par des tests automatiques, pas encore vérifiés à la main sur chaque système ; les tests manuels sous Windows, Linux et macOS ont lieu avant la sortie.

| Signalement | Ce qui change dans 0.1.2 |
|---|---|
| La souris ne fait rien dans Midnight Commander, htop, vim ou tmux en SSH ([#220](https://github.com/adramelech/MyXterm/issues/220)) | Clics, glisser et molette atteignent les programmes qui demandent la souris. Maintenez Maj pour sélectionner du texte comme avant. |
| Un hôte avec `ProxyCommand` dans `~/.ssh/config` était joint en direct, sans son hôte de rebond ([#205](https://github.com/adramelech/MyXterm/issues/205)) | Les hôtes sont résolus comme le fait `ssh` ; un hôte à la route incertaine est écarté et nommé, jamais importé sans son hôte de rebond. |
| Le panneau Files ne suivait pas `cd` ([#207](https://github.com/adramelech/MyXterm/issues/207)) | Sur les serveurs Linux, il suit le dossier du terminal sans réglage du shell. |
| Les sessions importées de MobaXterm ne pouvaient pas se connecter ([#208](https://github.com/adramelech/MyXterm/issues/208)) | Un utilisateur d'identifiant enregistré comme `[admin]` est importé en `admin`. Un autre échec de connexion sur un serveur est encore à l'étude. |
| Settings et les autres pages d'outils ne défilaient pas ([#175](https://github.com/adramelech/MyXterm/issues/175), [#203](https://github.com/adramelech/MyXterm/issues/203)) | Elles défilent quand elles dépassent la fenêtre. |
| La fenêtre oubliait sa taille et sa place ([#212](https://github.com/adramelech/MyXterm/issues/212)) ; sur les petits écrans ou mis à l'échelle, sa barre de titre était hors d'atteinte ([#221](https://github.com/adramelech/MyXterm/issues/221)) | Taille, position et état agrandi sont mémorisés, et la première fenêtre tient dans l'écran. |
| Texte illisible sur la page Tunnels en Dark et High Contrast ([#219](https://github.com/adramelech/MyXterm/issues/219)) | Le texte suit le thème. |
| Un onglet SSH se ferme sur « too long for Unix domain socket » ([#196](https://github.com/adramelech/MyXterm/issues/196)) | Corrigé avec le correctif et les tests de la personne qui l'a signalé, déjà fusionné. |
| Le RDP vers un serveur Windows avec licences Bureau à distance échoue | L'onglet RDP répond aux requêtes du serveur pendant la licence ([#199](https://github.com/adramelech/MyXterm/pull/199)). Pas encore essayé sur un tel serveur. |

L'import MobaXterm reprend aussi les sessions RDP et VNC dans 0.1.2.

## En attente de détails

Les consoles série se figent à 115200 et 1,5 Mbaud sous Windows ([#217](https://github.com/adramelech/MyXterm/issues/217)). Nous avons demandé la puce USB-série, la version de Windows et ce qui se bloque exactement.

## Prévu

Sur la [feuille de route](/roadmap#feedback), sans date pour l'instant :

- Redéfinir les raccourcis dans Settings, et laisser Ctrl+PgUp / Ctrl+PgDn aller à vim au lieu de changer d'onglet ([#201](https://github.com/adramelech/MyXterm/issues/201)).
- Un panneau d'historique des commandes avec filtre, où un double-clic colle la commande ([#202](https://github.com/adramelech/MyXterm/issues/202)).
- Le choix des polices du terminal et de l'interface ([#212](https://github.com/adramelech/MyXterm/issues/212)), et une taille de police par défaut ([#225](https://github.com/adramelech/MyXterm/issues/225)).
- Déplacer les onglets par glisser-déposer et au clavier ([#213](https://github.com/adramelech/MyXterm/issues/213)).
- Un type de terminal par session, comme `vt100` pour le vieux matériel réseau ([#220](https://github.com/adramelech/MyXterm/issues/220)).
- Le texte du presse-papiers dans la confirmation de collage multiligne ([#226](https://github.com/adramelech/MyXterm/issues/226)).
- Fermer les sessions actives sans confirmation, sauf en PROD ([#227](https://github.com/adramelech/MyXterm/issues/227)).
- Ranger les sessions enregistrées dans son propre ordre par glisser ([#228](https://github.com/adramelech/MyXterm/issues/228)).
- Venus des commentaires : un dossier ou fichier de sessions partagé par une équipe, XMODEM et YMODEM pour les consoles série à côté du ZMODEM actuel, et des extraits et macros.

WinGet ([#215](https://github.com/adramelech/MyXterm/issues/215)) est en cours : le paquet est soumis et attend un modérateur WinGet.

## Écrivez-nous

Autre chose ? [Ouvrez un ticket](https://github.com/adramelech/MyXterm/issues) ou lancez une [GitHub Discussion](https://github.com/adramelech/MyXterm/discussions). Les correctifs arrivent en général en quelques heures ou quelques jours.
