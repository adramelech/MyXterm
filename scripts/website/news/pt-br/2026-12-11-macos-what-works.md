---
title: "MobaXterm para Mac? MyXterm 0.1.0 no macOS"
slug: macos-what-works
publish: 2026-12-11
kind: announcement
summary: O MobaXterm só existe para Windows. O MyXterm 0.1.0 é um cliente SSH grátis com SFTP para Mac: .dmg notarizado ou Homebrew, Keychain, RDP.
image: assets/shots1120/hosts-dark.png
image_alt: A página Hosts em um Mac com sessões salvas marcadas como PROD, STG e LAB, tema escuro.
image_caption: macOS, 6 de dezembro de 2026. Hosts de demonstração em endereços de documentação.
source: 5b4114111f66
---

O MobaXterm é um programa para Windows, e não roda no Mac. O MyXterm é uma alternativa grátis e de código aberto: um cliente SSH com navegador SFTP, desenvolvido em um Mac. O 0.1.0 roda em Macs com Apple silicon e, com um pacote separado, em Macs com Intel. Aqui está o que funciona, como instalar e o que ainda não foi testado. Os detalhes, do Gatekeeper aos nomes dos dispositivos seriais, estão no novo guia [MyXterm no macOS](/articles/myxterm-on-macos).

## Instalação

- **Homebrew:** `brew install --cask adramelech/tap/myxterm`, e `brew upgrade --cask myxterm` para atualizar.
- **Imagem de disco:** o `.dmg` da [página de download](/download-macos); arraste o MyXterm para Aplicativos. Há também um `.zip` com o mesmo app.

O app é assinado com um Developer ID e notarizado pela Apple, então o macOS só pergunta uma vez se deve abrir um app baixado da internet. Você ainda pode conferir o arquivo com `shasum -a 256` em relação ao `SHA256SUMS`.

## O que funciona

- **SSH** pelo OpenSSH do seu sistema por padrão, então o `~/.ssh/config`, o seu agente e as suas chaves funcionam como no Terminal. Os hosts do `~/.ssh/config` aparecem na barra lateral. O motor integrado pode ser escolhido por sessão.
- **Files e Commander:** SFTP ao lado do terminal, na mesma conexão, e uma cópia em dois painéis entre o seu Mac e o servidor.
- **Senhas** no seu chaveiro de login, sem sincronização com o iCloud e nunca em um arquivo. O Secure Keyboard Entry fica ativo enquanto um campo de senha está com o teclado.
- **Atalhos** com ⌘, uma barra de menus nativa e Option as Meta quando você quiser.
- **Remote Desktop** em uma aba (ainda experimental), então a área de trabalho de um servidor Windows fica ao lado das suas sessões SSH. O VNC abre no Compartilhamento de Tela; uma aba VNC integrada está no [roadmap](/roadmap).
- **Consoles seriais** em dispositivos `/dev/cu.*` e encaminhamento X11 com o XQuartz.

Estas capturas de tela são do macOS em 6 de dezembro, conectado às máquinas de lab do projeto:

![Uma sessão SSH dividida em dois painéis, com o painel Files aberto em /etc no servidor](/assets/remote/ssh-files.png)
![Cartão de nova chave de host com a impressão digital SHA256](/assets/shots1120/hostkey-dark.png)
![Commander: a pasta Aplicativos deste Mac e o /var/log do servidor lado a lado](/assets/remote/ssh-commander.png)
![Uma sessão SSH marcada como PROD na faixa de identidade, na aba e na barra de status](/assets/shots1120/prod-strip-dark.png)
![Uma área de trabalho do Windows 11 via Remote Desktop em uma aba do MyXterm](/assets/remote/rdp-windows.png)

## Limitações conhecidas

- O pacote para Intel só foi iniciado no CI, não testado à mão, e nada foi testado em versões do macOS anteriores à 26.
- O encaminhamento X11 é parcial, e a aba de Remote Desktop ainda não consegue se conectar ao GNOME Remote Desktop.
- O zoom do terminal não é lembrado após reiniciar.
- A serial foi testada em um par de portas virtuais, não com um adaptador USB real.

## Conte para nós

Algo estranho no seu Mac? Abra uma [GitHub Discussion](https://github.com/adramelech/MyXterm/discussions) ou uma [issue](https://github.com/adramelech/MyXterm/issues). A maioria das correções sai em horas ou dias.
