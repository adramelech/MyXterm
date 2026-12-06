---
title: "MobaXterm para Linux? MyXterm 0.1.0 no Linux"
slug: linux-what-works
publish: 2026-12-09
kind: announcement
summary: O MobaXterm só existe para Windows. O MyXterm 0.1.0 é um cliente SSH grátis com SFTP para Linux: .deb, .rpm ou AppImage, Wayland e X11, chaveiro.
image: assets/os/linux-hosts-dark.png
image_alt: A página Hosts no Linux com sessões salvas marcadas como PROD, STG e LAB, tema escuro.
image_caption: Linux, 6 de dezembro de 2026. Hosts de demonstração em endereços de documentação.
source: 408f6d5d92db
---

O MobaXterm é um programa para Windows, e não roda no Linux. O MyXterm é uma alternativa grátis e de código aberto: um cliente SSH com navegador SFTP, e a 0.1.0 roda em desktops Linux x64 com Wayland ou X11 e um driver Vulkan. Aqui está o que funciona, como instalar e o que ainda não foi testado. Os detalhes, das regras de janela ao grupo `dialout`, estão no novo guia [MyXterm no Linux](/articles/myxterm-on-linux).

## Instalação

- **Debian, Ubuntu, Mint, Pop!_OS:** `sudo apt install ./myxterm_<ver>_amd64.deb`. Mantenha o `./`, para o apt usar o arquivo local.
- **Fedora, RHEL e compatíveis, openSUSE:** `sudo dnf install ./myxterm-<ver>-1.x86_64.rpm`, ou `sudo zypper install` com o mesmo arquivo.
- **Em qualquer outro lugar:** o AppImage (precisa do FUSE, ou de `--appimage-extract-and-run`) ou o `.tar.gz` portátil, que guarda os dados em uma pasta ao lado do programa.

Os pacotes ainda não têm assinatura GPG; confira-os com `sha256sum -c SHA256SUMS --ignore-missing`. Todos os arquivos estão na [página de download](/download-linux).

Toda noite o CI instala, inicia, atualiza e remove os pacotes em contêineres novos: o `.deb` no Ubuntu 22.04, 24.04 e 26.04 e no Debian 12, o `.rpm` no Rocky Linux 9, no AlmaLinux 9 e no Fedora, e o AppImage no Ubuntu 24.04. À mão, o MyXterm rodou em um desktop GNOME do Ubuntu 26.04 com Wayland e X11.

## O que funciona

- **SSH** pelo OpenSSH do seu sistema por padrão, então o `~/.ssh/config`, o seu agente e as suas chaves funcionam como em um terminal. Os hosts do `~/.ssh/config` aparecem na barra lateral. O motor integrado pode ser escolhido por sessão.
- **Files e Commander:** SFTP na mesma conexão e uma cópia em dois painéis entre o seu computador e o servidor.
- **Senhas** no Secret Service: GNOME Keyring, KWallet ou KeePassXC. Sem um deles, o MyXterm avisa e nunca recorre a um arquivo.
- **Consoles seriais:** adicione-se uma vez ao grupo `dialout` (`uucp` no Arch) e entre de novo na sessão.
- **Remote Desktop** em uma aba (ainda experimental), com xrdp e servidores Windows; Remmina ou FreeRDP, se você preferir. O VNC abre no vncviewer ou no Remmina; uma aba VNC integrada está no [roadmap](/roadmap).
- **Atalhos** com Ctrl+Shift, como no GNOME Terminal.

Estas capturas de tela são de um desktop Linux em 6 de dezembro, com SSH para o próprio computador:

![Uma aba dividida em dois painéis de terminal](/assets/os/linux-terminal-split-dark.png)
![Cartão de nova chave de host com a impressão digital SHA256](/assets/os/linux-hostkey-dark.png)
![Um terminal SSH com o painel Files (SFTP) ao lado](/assets/os/linux-files-dark.png)
![Commander: este computador e o servidor lado a lado, com uma cópia verificada](/assets/os/linux-commander-dark.png)
![Uma sessão SSH marcada como PROD na faixa de identidade, na aba e na barra de status](/assets/os/linux-prod-strip-dark.png)

## Limitações conhecidas

- Somente x64, sem assinaturas GPG e ainda sem repositório apt ou dnf.
- O Wayland é menos verificado que o X11, e desktops que não sejam o GNOME não foram verificados à mão.
- A aba de Remote Desktop ainda não consegue se conectar ao GNOME Remote Desktop; o encaminhamento X11 é parcial.
- Serial com um adaptador real e métodos de entrada como IBus e fcitx5 não foram testados no Linux.

## Conte para nós

Usa outra distribuição ou outro desktop? Conte como foi. Abra uma [GitHub Discussion](https://github.com/adramelech/MyXterm/discussions) ou uma [issue](https://github.com/adramelech/MyXterm/issues); a maioria das correções sai em horas ou dias.
