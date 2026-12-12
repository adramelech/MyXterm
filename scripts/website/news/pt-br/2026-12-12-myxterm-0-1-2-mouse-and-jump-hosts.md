---
title: MyXterm 0.1.2: o mouse no mc e no vim, jump hosts preservados
slug: myxterm-0-1-2-mouse-and-jump-hosts
publish: 2026-12-12
kind: announcement
summary: O MyXterm 0.1.2 leva o mouse ao mc, htop, vim e tmux, preserva os jump hosts do ~/.ssh/config e corrige o que usuários relataram depois da 0.1.0.
source: 665698d1261f
---

O [MyXterm v0.1.2](https://github.com/adramelech/MyXterm/releases/tag/v0.1.2) está publicado no GitHub. Ele corrige o que usuários relataram depois da [0.1.1](/news/myxterm-0-1-1-terminal-scrollbar). Obrigado a todos que escreveram, e ao usuário que enviou uma correção para a [#196](https://github.com/adramelech/MyXterm/issues/196) com os testes dela.

## Novidades

- **O mouse em programas de terminal.** Midnight Commander, htop, vim com `mouse=a` e tmux agora recebem cliques, arrastos e a roda quando pedem o mouse ([#220](https://github.com/adramelech/MyXterm/issues/220)). Segure **Shift** para selecionar texto ou rolar para trás como antes. Conferido à mão no Windows 11, no Linux e no macOS.
- **A janela lembra o tamanho e a posição**, e volta maximizada ou em tela cheia se estava ([#212](https://github.com/adramelech/MyXterm/issues/212)).
- **Sessões RDP e VNC na importação do MobaXterm**, com host, porta, nome de usuário (RDP), pasta e comentário. As sessões atrás de um gateway SSH ou de um RD Gateway são ignoradas com o motivo. As senhas continuam nunca sendo importadas.

## Corrigido

- Os hosts do `~/.ssh/config` contornavam o jump host quando ele era definido com `ProxyCommand`, em um bloco com curinga como `Host *.lab` ou em um bloco `Match` ([#205](https://github.com/adramelech/MyXterm/issues/205)). Agora cada host é resolvido como o `ssh` o resolve. Um host cuja rota o MyXterm não tem certeza não é importado, e um aviso o nomeia.
- O painel Files não seguia a pasta do terminal quando o shell não a informa com OSC 7, como no bash padrão ([#207](https://github.com/adramelech/MyXterm/issues/207)). Em servidores Linux, agora ele pergunta ao servidor em um canal próprio quando você pressiona Enter; nada é digitado no seu terminal.
- Sessões do MobaXterm com credencial guardada eram importadas com o nome de usuário `[admin]`; agora é `admin`.
- Um login recusado agora nomeia os métodos que o servidor ofereceu ([#208](https://github.com/adramelech/MyXterm/issues/208)); a falha relatada ali ainda está sendo investigada.
- Settings e as outras páginas de ferramentas rolam quando são mais altas que a janela ([#175](https://github.com/adramelech/MyXterm/issues/175), [#203](https://github.com/adramelech/MyXterm/issues/203)).
- Em telas pequenas ou com escala, a barra de título da primeira janela ficava acima da tela ([#221](https://github.com/adramelech/MyXterm/issues/221)). Agora a janela cabe.
- Parte do texto da página Tunnels era preta nos temas escuro e de alto contraste ([#219](https://github.com/adramelech/MyXterm/issues/219)).
- Uma aba SSH com o OpenSSH do sistema podia terminar com "too long for Unix domain socket" ([#196](https://github.com/adramelech/MyXterm/issues/196)).
- O RDP para um Windows Server com licenciamento de Área de Trabalho Remota falhava com "invalid securityHeaderFlags" ([#199](https://github.com/adramelech/MyXterm/pull/199)). Conferido à mão contra um servidor assim.
- O pacote da Microsoft Store agora segue a política de virtualização da Store ([#209](https://github.com/adramelech/MyXterm/pull/209)), então exige o Windows 11. No Windows 10, use o pacote .msi, zip ou winget.
- Digitar numa porta COM no Windows travava enquanto a porta esperava dados ([#217](https://github.com/adramelech/MyXterm/issues/217)).
- Fechar a janela pelo botão X agora encerra os logs de sessão, como o Quit.

As [notas de versão](/docs/changelog#v0.1.2) trazem todas as entradas, incluindo uma atualização de segurança do código de assinatura P-521.

## Ainda não testado

- Serial no Windows, a correção do socket e o ajuste em telas pequenas: só testes automatizados.
- Selecionar com Shift+arrastar sobre mc, htop, vim e tmux: só testes automatizados.
- O tamanho e a posição da janela: conferidos à mão no macOS, e maximizada no Linux; não no Windows.
- As duas importações: conferidas à mão com arquivos de teste, não através de um jump host real.
- Follow terminal folder: ainda não no Check Point.
- As cores do Tunnels: não conferidas por completo no Linux.
- O pacote da Store: ainda não instalado pela Store.

## Atualizar

Baixe a 0.1.2 na [página de download](/download). Confira cada download com o `SHA256SUMS` ([como](/articles/is-myxterm-safe-to-install)).

Algo ainda errado ou faltando? Abra uma discussão no [GitHub Discussions](https://github.com/adramelech/MyXterm/discussions) ou [abra uma issue](https://github.com/adramelech/MyXterm/issues). Costumamos responder em poucas horas, no máximo em alguns dias.
