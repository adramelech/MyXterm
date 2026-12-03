---
title: MyXterm est maintenant dans le Microsoft Store
slug: microsoft-store
publish: 2026-12-03
kind: announcement
summary: MyXterm est dans le Microsoft Store. Cette version est signée par Microsoft : Windows n’affiche pas d’avertissement SmartScreen, et le Store la met à jour.
source: dd15bca6e368
---

MyXterm a passé l’examen de Microsoft et se trouve maintenant dans le Microsoft Store : [apps.microsoft.com/detail/9P17PJMVCL8P](https://apps.microsoft.com/detail/9P17PJMVCL8P). C’est la même application gratuite, sans compte et sans télémétrie, et le Store ne la facture pas.

## Les nouveautés

### Installer depuis le Store

Ouvrez la [page du Store](https://apps.microsoft.com/detail/9P17PJMVCL8P) et cliquez sur **Obtenir** (Get) ou **Installer** (Install). Ou, dans un terminal :

```
winget install --id 9P17PJMVCL8P --source msstore
```

Après l’installation, MyXterm figure dans le menu Démarrer, et la commande `myxterm` fonctionne dans n’importe quel terminal.

### Plus d’avertissement SmartScreen

Jusqu’ici, les utilisateurs de Windows téléchargeaient depuis GitHub un .msi ou un .zip non signé, et Microsoft Defender SmartScreen répondait souvent par « Windows a protégé votre ordinateur ». La version du Store est signée par Microsoft lors de sa publication, donc Windows l’installe et l’ouvre sans cet avertissement. Notre article [MyXterm est-il sûr à installer ?](/articles/is-myxterm-safe-to-install) explique pourquoi.

### Mises à jour par le Store

Le Store installe lui-même les nouvelles versions. C’est pourquoi la recherche de mises à jour propre à MyXterm reste désactivée dans la version du Store ; rien d’autre ne change.

## Ce qui ne change pas

- Le .msi et le .zip de la [page de téléchargement pour Windows](/download-windows) sont toujours là, pour les machines sans Store, pour un usage portable et pour les entreprises qui déploient à leur façon. Ils ne sont pas encore signés, donc SmartScreen peut encore avertir à leur sujet ; vérifiez-les avec `SHA256SUMS`.

## Pas encore testé

- La version du Store demande Windows 10 64 bits version 2004 ou ultérieure, ou Windows 11. Nous ne l’avons pas essayée sur toutes les éditions de Windows, et pas du tout sur Windows on Arm.
- Le passage du .msi à la version du Store sur une même machine n’a pas encore été testé à la main. Si quelque chose se perd ou apparaît en double, dites-le-nous.

Vous l’avez installé ? Racontez-nous comment cela s’est passé dans [GitHub Discussions](https://github.com/adramelech/MyXterm/discussions).
