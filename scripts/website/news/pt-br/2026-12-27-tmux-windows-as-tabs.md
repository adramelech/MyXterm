---
title: Janelas do tmux como abas no MyXterm 1.0
slug: tmux-windows-as-tabs
publish: 2026-12-27
kind: announcement
summary: O MyXterm 1.0 abre cada janela de uma sessão do tmux em uma aba própria, com rolagem normal e sem tecla de prefixo, no macOS, Windows e Linux.
source: 148b40887808
---

O tmux mantém seus programas rodando em um servidor quando a conexão cai. No [MyXterm 1.0.0](/docs/changelog#v1.0.0), cada janela de uma sessão do tmux pode abrir como **uma aba própria**, e os painéis dela são a divisão dessa aba. Você rola, busca e copia como em qualquer outra aba, sem a tecla de prefixo. Funciona no macOS, Windows e Linux, e é grátis, como tudo no MyXterm.

![As janelas de uma sessão do tmux em abas do MyXterm, com os painéis da que está na frente em tela dividida.](/assets/shots1120/v1-tmux-tabs-dark.png)

## Abrir uma sessão

Com uma aba SSH na frente, digite “tmux” na caixa de busca e escolha **Sessões do tmux deste host…**. Cada sessão aparece duas vezes na lista:

- O **nome** dela abre uma aba com o tmux como você o conhece, com a linha de status e as teclas dele.
- **Cada janela em uma aba** abre uma aba para cada janela.

As últimas linhas iniciam uma nova sessão. Tudo passa pela conexão que você já tem.

![As sessões do tmux de um host no MyXterm: cada uma abre em uma aba, ou com cada janela como aba.](/assets/shots1120/v1-tmux-list-dark.png)

## As mudanças valem nos dois sentidos

- Divida uma aba, e o tmux divide o painel. Duplique uma aba, e o tmux abre uma janela. Renomeie uma aba, e a janela ganha o novo nome.
- Arraste a linha entre dois painéis, ou clique duas vezes nela para tamanhos iguais. **Alterar layout da divisão** e a ampliação também funcionam.
- Uma janela que um colega ou um programa abre vira uma aba atrás das outras. Ela nunca tira o teclado de você.
- Cada painel tem uma barra com o nome do host. Em um host marcado como PROD, todos os painéis são PROD.

## Nada termina por acidente

Fechar uma aba só a guarda: a janela e seus programas continuam no servidor. O MyXterm pergunta antes de encerrar um painel ou uma janela. Quando a conexão cair, clique em **Reconectar** em uma aba, e todas as abas da sessão voltam, com o que aconteceu nesse meio-tempo.

## A parte do tmux por trás disso

O tmux tem um control mode, `tmux -CC`, para programas que mostram as janelas dele do seu jeito. O iTerm2 o usa no macOS. O MyXterm o usa no macOS, Windows e Linux, e o inicia para você.

## O que é preciso, e os limites

- tmux 3.2 ou mais recente no host, e o motor SSH do próprio MyXterm. macOS e Linux começam com o OpenSSH do sistema: mude isso em Editar sessão, SSH avançado.
- As teclas do próprio tmux não fazem nada nessas abas, e não há linha de status. Se quiser isso, abra a sessão pelo nome.
- No máximo 40 janelas abrem como abas, com no máximo 32 painéis cada. O MyXterm não reconecta essas abas sozinho.
- Testamos à mão no macOS e no Windows 11 com o tmux 3.2a, e no Linux com o 3.2a e o 3.8, não em uma linha lenta.

[Passo a passo, com uma tabela do que faz o quê no tmux](/articles/tmux-windows-as-tabs).

O MyXterm 1.0.0 está na [página de download](/download). O seu tmux se comporta de outro jeito? Escreva em [GitHub Discussions](https://github.com/adramelech/MyXterm/discussions) ou [abra uma issue](https://github.com/adramelech/MyXterm/issues) com a versão do tmux. Normalmente corrigimos em horas ou dias.
