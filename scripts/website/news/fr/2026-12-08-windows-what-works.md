---
title: "Client SSH gratuit pour Windows : MyXterm"
slug: windows-what-works
publish: 2026-12-08
kind: announcement
summary: MyXterm 0.1.0, client SSH gratuit avec SFTP pour Windows 10 et 11 : MSI, zip ou Scoop, onglets PowerShell et WSL, RDP, et ce qui n’est pas testé.
image: assets/os/windows-hosts-dark.png
image_alt: La page Hosts sous Windows 11 avec des sessions enregistrées marquées PROD, STG et LAB, thème sombre.
image_caption: Windows 11, 6 décembre 2026. Hôtes de démonstration sur des adresses de documentation.
source: c871430e8463
---

MyXterm 0.1.0 est un client SSH gratuit et open source, avec navigateur SFTP, pour Windows 10 et 11 sur les PC x64. Cet article est la version courte : ce qui marche, comment l’installer et ce que nous n’avons pas encore testé. Tout le détail, des onglets WSL aux ports COM, se trouve dans le nouveau guide [MyXterm sous Windows](/articles/myxterm-on-windows).

## Installation

- **Installateur :** le `.msi` s’installe pour tous les utilisateurs dans `C:\Program Files\MyXterm` et se met à jour sur place. Pour une installation silencieuse : `msiexec /i <file>.msi /qn`.
- **Portable :** le `.zip` n’a besoin ni d’installateur ni de droits d’administrateur. Sessions, réglages et hôtes de confiance restent dans un dossier `data` à côté de `myxterm.exe` : il tourne donc aussi depuis une clé USB.
- **Scoop :** `scoop bucket add myxterm https://github.com/adramelech/scoop-bucket`, puis `scoop install myxterm/myxterm`.
- **Microsoft Store :** soumis le 4 décembre, toujours en cours de certification.

Les fichiers Windows ne sont pas encore signés numériquement : SmartScreen affiche donc « Windows a protégé votre ordinateur ». Vérifiez le fichier avec `SHA256SUMS`, puis choisissez **Informations complémentaires** (More info) et **Exécuter quand même** (Run anyway). Tous les fichiers sont sur la [page de téléchargement](/download-windows).

## Ce qui fonctionne

- **Onglets locaux :** PowerShell 7 ou Windows PowerShell par défaut ; cmd, Git Bash, MSYS2, Cygwin et chaque distribution WSL dans le sélecteur de shell.
- **SSH :** le moteur intégré par défaut, car le client OpenSSH de Windows ne peut pas partager une même connexion entre plusieurs volets ; l’OpenSSH du système peut être choisi session par session. Les clés d’hôte sont vérifiées à la première connexion et conservées dans le même fichier `known_hosts` qu’OpenSSH.
- **Files et Commander :** SFTP à côté du terminal sur la même connexion, et une copie à deux panneaux entre le PC et le serveur.
- **Bureau à distance** dans un onglet (encore expérimental), ou dans Connexion Bureau à distance si vous préférez. VNC s’ouvre dans votre visionneuse VNC ; un onglet VNC intégré figure sur la [feuille de route](/roadmap). Consoles série sur les ports COM.
- **Mots de passe** dans le Gestionnaire d’identification Windows, jamais dans un fichier.
- **Raccourcis** avec Ctrl+Shift, comme dans Windows Terminal. Les caractères AltGr comme @ et { fonctionnent dans les terminaux.

Chaque version depuis 0.1.0-rc.1 a été testée à la main sous Windows 11 et Windows Server 2022 avant sa publication, notamment SSH, SFTP et Bureau à distance. Pour la version candidate 5, cela couvrait l’installateur, les onglets PowerShell et cmd, les volets divisés, SSH avec une clé, SFTP, une redirection de port et un proxy SOCKS. Ces captures viennent de Windows 11 le 6 décembre, avec SSH vers le même PC :

![Deux volets PowerShell dans un onglet, chacun marqué LOCAL](/assets/os/windows-terminal-split-dark.png)
![Fiche de nouvelle clé d’hôte avec l’empreinte SHA256 et les boutons Trust and save, Trust once et Cancel](/assets/os/windows-hostkey-dark.png)
![Un terminal SSH avec le panneau Files (SFTP) à côté](/assets/os/windows-files-dark.png)
![Commander : ce PC et le serveur côte à côte, avec une copie vérifiée](/assets/os/windows-commander-dark.png)
![La fermeture d’un onglet PROD demande d’abord confirmation](/assets/os/windows-prod-strip-dark.png)

## Limites connues

- Pas encore de signature de code, et pas de build ARM64.
- Pas encore testés à la main sous Windows : le mode série avec un vrai adaptateur, la redirection X11, la mise à l’échelle de l’affichage à 125 % et 150 %, et la mise à jour depuis l’application.
- Les raccourcis avec Shift et une touche de ponctuation suivent la disposition US : avec une disposition allemande, Ctrl+Shift+, n’ouvre pas Settings.

## Dites-le-nous

Un problème, ou quelque chose qui fonctionne autrement sur votre PC ? Ouvrez une [GitHub Discussion](https://github.com/adramelech/MyXterm/discussions) ou un [ticket](https://github.com/adramelech/MyXterm/issues). La plupart des correctifs sortent en quelques heures à quelques jours.
