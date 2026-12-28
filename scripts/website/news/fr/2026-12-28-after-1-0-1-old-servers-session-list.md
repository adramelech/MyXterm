---
title: Après MyXterm 1.0.1 : clés RSA sur de très vieux serveurs, liste plus courte
slug: after-1-0-1-old-servers-session-list
publish: 2026-12-28
summary: Prêt pour la version qui suit MyXterm 1.0.1 : clés RSA sur les serveurs d’avant OpenSSH 7.2, groupes de sessions repliables et cinq corrections.
source: c014c6aacaaf
---

Un jour après [MyXterm 1.0.1](/news/myxterm-1-0-1), les premiers changements de la prochaine version sont intégrés. La plupart viennent de personnes qui nous ont écrit. Ils ne sont encore dans aucune version publiée : la 1.0.1 reste la plus récente.

## Ajouté

**Replier les groupes de la liste des sessions.** Cliquez sur Local, Favoris ou `~/.ssh/config` dans la barre latérale, et le groupe se replie. Avec un long `~/.ssh/config`, vos propres dossiers sont de nouveau visibles. Le nombre de sessions reste affiché, un filtre trouve aussi ce qui est replié, et le prochain démarrage s’en souvient. La palette de commandes propose la même chose avec « Replier ou déplier… ». Une session que vous ne voyez pas n’est plus sélectionnée : la touche Suppr ne peut donc pas la viser par accident. Écrit par @bolausson ([#508](https://github.com/adramelech/MyXterm/pull/508)).

## Corrigé

- **Clés RSA sur de très vieux serveurs SSH** ([#501](https://github.com/adramelech/MyXterm/issues/501)). Les serveurs antérieurs à OpenSSH 7.2 ne disent pas quelles signatures ils acceptent. Le moteur SSH de MyXterm signait alors en SHA-256, même avec « Signatures SHA-1 avec ma clé RSA (ssh-rsa) » activé, et le vieux serveur refusait la clé. L’option agit maintenant là aussi. Elle est désactivée par défaut et se règle par session, car SHA-1 est faible. Quand une clé est refusée, le message cite l’option.
- **Un bouton de mise à jour sans effet** ([#502](https://github.com/adramelech/MyXterm/issues/502)). Sous Windows, MyXterm n’installe pas de mise à jour tant qu’il s’exécute en administrateur, et c’est toujours le cas quand le Contrôle de compte d’utilisateur est désactivé. La page Mises à jour le dit maintenant et propose le téléchargement dans le navigateur.
- **Trois défauts du clavier**, trouvés et corrigés par @bolausson ([#489](https://github.com/adramelech/MyXterm/discussions/489)). Une fois la liste des notifications fermée, la frappe revient au terminal. L’observation seule conserve ce que vous aviez écrit dans « Rédiger un texte… », et la même touche déverrouille le volet. Une touche Échap tenue trop longtemps à la fin du mode copie n’atteint plus le programme.

## Amélioré

Le **scan du réseau** interroge par ping les appareils muets quand il ne peut pas lire la table ARP, la liste des appareils du réseau local que tient l’ordinateur. Avant, il les laissait de côté.

## Pas encore testé

- Le repli des groupes a été essayé à la main sous Windows 11 seulement. Sous Linux, il y a des tests automatiques ; macOS n’a pas été essayé.
- La correction RSA a été essayée avec un vrai OpenSSH 6.8, pas avec de vieux commutateurs ou routeurs.
- Pour la page de mise à jour, le scan du réseau et le clavier, nous n’avons pas encore d’essai à la main à signaler.

## En attendant la prochaine version

Un vieux serveur refuse votre clé RSA aujourd’hui ? Modifiez la session et désactivez le moteur SSH intégré sous « SSH avancé » : c’est alors l’OpenSSH de votre système qui établit la connexion. L’erreur concerne plutôt la clé d’hôte ? Notre article sur [« no matching host key type found »](/articles/ssh-no-matching-host-key-type-ssh-rsa) donne les lignes nécessaires.

Si le bouton de mise à jour ne fait rien, prenez la 1.0.1 sur la [page de téléchargement](/download). Les préversions du code le plus récent sont sur [GitHub Releases](https://github.com/adramelech/MyXterm/releases). Elles servent à essayer, pas à travailler sur des hôtes de production.

Vous avez un vieil appareil que MyXterm n’arrive pas à joindre ? [Ouvrez un ticket](https://github.com/adramelech/MyXterm/issues) ou écrivez dans [GitHub Discussions](https://github.com/adramelech/MyXterm/discussions). Nous corrigeons généralement en quelques heures à quelques jours.
