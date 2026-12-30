---
title: Bientôt dans MyXterm : RDP vers Windows Server 2012 R2, SSH pour les fichiers seuls
slug: rdp-old-windows-files-only-ssh
publish: 2026-12-30
kind: announcement
summary: Intégré après MyXterm 1.0.1 : Bureau à distance vers d’anciens serveurs Windows, sessions SSH pour les fichiers seuls, remplacement d’un certificat.
source: a622c86232ef
---

Trois jours après [MyXterm 1.0.1](/news/myxterm-1-0-1), la liste de la prochaine version s’est allongée. Une bonne partie est l’œuvre de @bolausson. Rien n’est encore dans une version publiée : la 1.0.1 reste la plus récente, et la dernière préversion, du 28 décembre, est antérieure à ces changements.

## Ajouté

- **Des sessions SSH qui n’ouvrent que les fichiers** ([#516](https://github.com/adramelech/MyXterm/pull/516)). Certains comptes peuvent transférer des fichiers mais n’ont pas de terminal. MyXterm demandait d’abord un terminal, et la session se terminait par une erreur. Désormais, « Ouvrir comme : Fichiers seulement » dans l’éditeur de session ouvre directement les deux panneaux de fichiers. Quand un serveur ferme aussitôt le terminal, l’onglet propose d’ouvrir les fichiers.
- **Remplacer un certificat qui a changé** ([#530](https://github.com/adramelech/MyXterm/pull/530)). Windows renouvelle son certificat de Bureau à distance environ tous les six mois. MyXterm s’arrête alors, à juste titre, mais il fallait modifier un fichier pour continuer. Le message propose maintenant « Remplacer le certificat… » : il montre les deux empreintes et demande une confirmation. Pour un hôte PROD, vous saisissez la fin de la nouvelle empreinte. Cela vaut pour RDP, RD Gateway, FTPS et S3.
- **Plus de place dans la fenêtre**, par @bolausson. La liste des sessions et le panneau des fichiers ont une poignée pour les masquer ou régler leur largeur ([#522](https://github.com/adramelech/MyXterm/pull/522)), la liste des transferts a sa propre hauteur ([#531](https://github.com/adramelech/MyXterm/pull/531)), et une liste de sessions compacte montre plus de lignes ([#533](https://github.com/adramelech/MyXterm/pull/533)).
- **Moins de recherche**, par @bolausson. Le dossier et l’identifiant enregistré d’une session se choisissent dans une liste avec recherche ([#518](https://github.com/adramelech/MyXterm/pull/518)), et un sous-menu réunit tous les imports ([#519](https://github.com/adramelech/MyXterm/pull/519)).
- **Copier le texte des messages**, par @bolausson : une erreur ou une empreinte, directement depuis le message ([#532](https://github.com/adramelech/MyXterm/pull/532)).

## Corrigé

- **Bureau à distance vers Windows Server 2012 R2 et 2008 R2** ([#534](https://github.com/adramelech/MyXterm/pull/534)). Avec le certificat que Windows crée lui-même, ces serveurs ne proposent que d’anciens chiffrements, et la connexion s’arrêtait pendant la négociation TLS. MyXterm en propose maintenant un en dernier choix : les serveurs plus récents gardent donc les meilleurs. L’onglet affiche alors « Ancien chiffrement ». Windows Server 2008 R2 a aussi besoin de la mise à jour KB3080079 de Microsoft.
- **Fermer un onglet pouvait couper une copie** ([#527](https://github.com/adramelech/MyXterm/pull/527)), par @bolausson. Si le shell était terminé alors que des fichiers se copiaient encore, l’onglet se fermait sans question. Il pose maintenant la question.
- **Des couleurs lisibles** ([#530](https://github.com/adramelech/MyXterm/pull/530)). Le texte sur fond coloré, comme dans Midnight Commander ou htop, est lisible avec tous les jeux de couleurs.

## Pas encore testé

- La correction RDP a été essayée avec un Windows Server 2022 limité aux chiffrements de 2012 R2, pas avec un vrai 2012 R2 ou 2008 R2.
- Le remplacement d’un certificat a été essayé à la main avec FTPS et le Bureau à distance, pas avec RD Gateway ni S3.
- La hauteur des transferts, la liste compacte, la copie depuis les messages et la question avant fermeture ont été essayées à la main sous Windows 11 seulement.

## En attendant la prochaine version

Si un ancien serveur Windows coupe la connexion aujourd’hui, cliquez sur « Ouvrir dans le client du système » dans l’onglet Bureau à distance : c’est alors le programme de votre système qui se connecte. Si un certificat a changé, comparez d’abord l’empreinte. Le message indique la ligne à retirer de `cert_pins.txt`.

Vous découvrez le Bureau à distance dans MyXterm ? Lisez nos articles sur [RDP sur Mac](/articles/free-rdp-client-mac) ou [à travers un RD Gateway](/articles/rd-gateway-client-mac-windows-linux). Pour les fichiers, voyez [SFTP à côté du terminal](/articles/sftp-side-panel-ssh-terminal).

Vous avez encore un vrai Windows Server 2012 R2 ? Dites-nous ce que cela donne dans [GitHub Discussions](https://github.com/adramelech/MyXterm/discussions) ou [ouvrez un ticket](https://github.com/adramelech/MyXterm/issues). Nous corrigeons généralement en quelques heures à quelques jours.
