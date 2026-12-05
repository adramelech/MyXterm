---
title: O MyXterm não é um emulador de terminal: é um gerenciador de conexões
slug: not-a-terminal-a-connection-manager
publish: 2026-12-05
kind: announcement
summary: Ghostty, iTerm2 e tmux melhoram o shell do seu computador. O MyXterm, como o MobaXterm, gerencia suas conexões com muitos outros computadores.
source: 02d47fc2bb29
---

Quem ouve falar do MyXterm pela primeira vez costuma perguntar como ele se compara ao Ghostty, iTerm2, WezTerm, Windows Terminal ou tmux. A resposta curta: são boas ferramentas, mas resolvem outro problema. O MyXterm pertence a outra categoria, a do MobaXterm, do SecureCRT e do Royal TS.

## O emulador de terminal

Um emulador de terminal desenha um shell no seu próprio computador. Ghostty, iTerm2, Alacritty, WezTerm e Windows Terminal competem em velocidade, fontes, cores e tratamento do teclado. Para chegar a um servidor, você digita `ssh user@host` nele, como qualquer outro comando. O terminal não sabe que esse servidor existe, como ele se chama, que chave ele exige nem que ali roda produção.

## O multiplexador

tmux e GNU Screen dividem um terminal em janelas e painéis e mantêm o shell rodando depois que você se desconecta. Normalmente rodam no próprio servidor. Também funcionam bem dentro do MyXterm: abra uma aba SSH e inicie o tmux, como faria em qualquer outro lugar.

## O gerenciador de conexões

Um gerenciador de conexões começa pela outra ponta: a lista de máquinas que você administra. É isso que são o MobaXterm, o SecureCRT e o Royal TS, e é isso que o MyXterm é. No MyXterm você tem:

- **Sessões salvas.** Os hosts ficam numa árvore com pastas e numa página Hosts com busca, sejam dez ou dez mil. Cada um guarda protocolo, porta, usuário, chave e opções.
- **Vários protocolos numa só janela.** Terminais SSH, Telnet e serial, desktops RDP e VNC, tudo em abas.
- **Arquivos ao lado do shell.** Um painel SFTP abre ao lado do terminal SSH, vinculado ao mesmo host e usuário.
- **Túneis e jump hosts.** Encaminhamento de portas e proxies são configurados uma vez por sessão.
- **Credenciais guardadas com segurança.** As senhas salvas ficam no cofre de senhas do sistema (Keychain, Credential Manager ou Secret Service), nunca num arquivo de texto puro.
- **O host certo, sempre à vista.** Toda aba remota tem uma faixa com o nome do host que não pode ser ocultada. Uma sessão pode ser marcada como PROD: as abas dela também ficam marcadas, e ações arriscadas, como colar com o mouse, ficam desligadas ou pedem confirmação.

Um emulador de terminal melhora o seu shell local. Um gerenciador de conexões ajuda você a trabalhar em muitos outros computadores sem confundi-los. Engenheiros de redes, de segurança e de operações passam a maior parte do dia no segundo tipo de ferramenta.

O MyXterm é gratuito e open source para macOS, Windows e Linux, sem edição paga. Se você vem do MobaXterm, a [página de comparação](/mobaxterm-alternative) mostra o que é igual e o que ainda falta. Os builds estão na [página de download](/download).

## Adicionado

Nada neste post: ele explica o que é o MyXterm.

## Corrigido

Nada neste post.

## Não testado

Este post não traz nada novo no aplicativo.

Dúvidas ou ideias? Abra uma discussão no [GitHub Discussions](https://github.com/adramelech/MyXterm/discussions) ou relate um bug no [GitHub Issues](https://github.com/adramelech/MyXterm/issues): você pode esperar uma resposta e uma correção em poucas horas ou dias.
