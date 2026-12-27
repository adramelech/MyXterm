---
title: Consoles série et Telnet pour les équipements réseau
slug: serial-and-telnet
publish: 2027-02-08
summary: Sessions série avec détection des ports, préréglages constructeurs et Send BREAK, et un client Telnet dont la bande d’identité dit qu’il n’est pas chiffré.
source: 1bc9142df50c
---

Tout ne parle pas SSH. Les consoles hors bande, les commutateurs tout juste déballés et le matériel de laboratoire ont encore besoin d’un câble série ou de Telnet. Les deux types de session sont arrivés dans MyXterm le 27 novembre 2026 ([0f97796](https://github.com/adramelech/MyXterm/commit/0f97796)).

## Série

Créez une session, choisissez la tuile Serial, et l’éditeur liste les ports qu’il trouve. Pour les adaptateurs USB, il affiche les identifiants de constructeur et de produit et le nom du produit. Refresh relance la recherche. Sur macOS, seuls les périphériques `/dev/cu.*` sont listés, ce sont ceux qu’il vous faut pour les connexions sortantes.

Les paramètres de ligne :

- vitesse de 9600 à 115200 bauds, ou une valeur personnalisée ;
- bits de données, parité et bits d’arrêt ;
- contrôle de flux : aucun, RTS/CTS ou XON/XOFF.

Il existe des préréglages pour les consoles Cisco, Juniper, Arista et FortiGate (9600 8N1), chacun avec un lien vers la documentation du constructeur, et une durée de BREAK (250 ms par défaut). Send BREAK se trouve dans la bande d’identité et sur ⌘⌥B (Ctrl+Shift+Alt+B sous Windows et Linux), pour les moments où il vous faut ROMMON ou un chargeur d’amorçage.

Les erreurs aboutissent à un état DISCONNECTED clair au lieu d’un blocage : le port est occupé, vous n’avez pas les droits (sous Linux, le message renvoie au groupe `dialout`), ou l’adaptateur a été débranché. Sous Unix, le lecteur attend dans `poll(2)` sans minuterie, si bien qu’une console inactive ne réveille pas le processeur à intervalles réguliers.

## Telnet

Les sessions Telnet prennent un hôte et un port (23 par défaut) et négocient les options habituelles : suppression du go-ahead, écho, type de terminal, taille de fenêtre et mode binaire. Le moteur est écrit pour que la négociation ne puisse pas tourner en boucle. La bande d’identité affiche TELNET · unencrypted sur chaque volet Telnet, et l’infobulle de l’arbre dit « Telnet · not encrypted » en toutes lettres.

Les deux types tournent sur le même moteur de terminal que tout le reste ([Session::spawn_stream](https://github.com/adramelech/MyXterm/commit/0f97796)) : un fil de lecture avec un seul tampon fixe, une file d’écriture bornée, et une connexion hors du fil d’interface. Ils ont la barre de reconnexion dans le volet quand la ligne tombe ([bcb06b5](https://github.com/adramelech/MyXterm/commit/bcb06b5)), et la journalisation des sessions fonctionne aussi avec eux.

## Testé contre quoi ?

Le code série a été testé sur une paire de pseudo-terminaux : entrée et sortie, fermeture, débranchement et BREAK. Il n’a **pas** encore été vérifié sur du vrai matériel USB, pas plus que la relecture des paramètres de ligne, la réception d’un BREAK ou le fonctionnement sous Windows et Linux. Sous Windows, le lecteur se réveille aussi toutes les 500 ms au lieu d’attendre sans minuterie.

Le client Telnet a été testé contre six services Telnet publics le 28 novembre, et un bug de négociation a été trouvé et corrigé. Cela fera l’objet du prochain article. Tout cela est l’état au 28 novembre 2026, avant tout essai avec de vrais équipements Cisco ou Juniper ou des serveurs de consoles ; la [page des fonctions](/features) présente l’état actuel. État : SER-001 et PROTO-001 dans [features.toml](https://github.com/adramelech/MyXterm/blob/main/docs/features.toml).
