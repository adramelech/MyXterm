---
title: O que os usuários pediram na primeira semana
slug: first-week-user-requests
publish: 2026-12-12
kind: announcement
summary: Mouse no mc e no vim, jump hosts do ~/.ssh/config, uma janela que lembra o lugar: o que foi relatado depois da 0.1.0 e como está cada item.
source: 066e0f1c8a74
---

Na semana depois da [0.1.0](/news/myxterm-0-1-0) e da [0.1.1](/news/myxterm-0-1-1-terminal-scrollbar), usuários abriram issues no GitHub e comentaram nos posts de lançamento. Obrigado a todos que escreveram, principalmente a quem mandou passos, capturas de tela ou, em um caso, uma correção com testes. Esta é a situação em 11 de dezembro de 2026.

## Corrigido, chega na 0.1.2

Estas correções estão escritas e em revisão para a próxima versão, a 0.1.2, reunidas em [um pull request](https://github.com/adramelech/MyXterm/pull/232). **A 0.1.2 ainda não saiu.** A maioria só foi verificada por testes automáticos até agora, ainda não à mão em cada sistema; os testes manuais no Windows, Linux e macOS vêm antes da versão.

| Relato | O que muda na 0.1.2 |
|---|---|
| O mouse não faz nada no Midnight Commander, htop, vim ou tmux via SSH ([#220](https://github.com/adramelech/MyXterm/issues/220)) | Cliques, arrastes e a roda chegam aos programas que pedem o mouse. Segure Shift para selecionar texto como antes. |
| Um host com `ProxyCommand` no `~/.ssh/config` era acessado direto, sem o jump host ([#205](https://github.com/adramelech/MyXterm/issues/205)) | Os hosts são resolvidos como o `ssh` resolve; um host com rota incerta fica de fora e é nomeado, nunca importado sem o jump host. |
| O painel Files não acompanhava o `cd` ([#207](https://github.com/adramelech/MyXterm/issues/207)) | Em servidores Linux ele acompanha a pasta do terminal sem configurar o shell. |
| Sessões importadas do MobaXterm não conseguiam entrar ([#208](https://github.com/adramelech/MyXterm/issues/208)) | Um usuário de credencial salva como `[admin]` é importado como `admin`. Outra falha de login em um servidor ainda está sendo investigada. |
| Settings e outras páginas de ferramentas não rolavam ([#175](https://github.com/adramelech/MyXterm/issues/175), [#203](https://github.com/adramelech/MyXterm/issues/203)) | Elas rolam quando são mais altas que a janela. |
| A janela esquecia tamanho e posição ([#212](https://github.com/adramelech/MyXterm/issues/212)); em telas pequenas ou com escala, a barra de título ficava fora de alcance ([#221](https://github.com/adramelech/MyXterm/issues/221)) | Tamanho, posição e estado maximizado são lembrados, e a primeira janela cabe na tela. |
| Texto ilegível na página Tunnels nos temas Dark e High Contrast ([#219](https://github.com/adramelech/MyXterm/issues/219)) | O texto segue o tema. |
| Uma aba SSH fecha com "too long for Unix domain socket" ([#196](https://github.com/adramelech/MyXterm/issues/196)) | Corrigido com o patch e os testes de quem relatou, já integrado. |
| RDP para um servidor Windows com licenciamento de Área de Trabalho Remota falha | A aba RDP responde às requisições do servidor durante o licenciamento ([#199](https://github.com/adramelech/MyXterm/pull/199)). Ainda não testado com um servidor assim. |

Além disso, na 0.1.2 a importação do MobaXterm também traz sessões RDP e VNC.

## Aguardando detalhes

Consoles seriais travam a 115200 e 1,5 Mbaud no Windows ([#217](https://github.com/adramelech/MyXterm/issues/217)). Pedimos o chip USB-serial, a versão do Windows e o que exatamente para.

## Planejado

No [roadmap](/roadmap#feedback), ainda sem datas:

- Remapear atalhos em Settings, e Ctrl+PgUp / Ctrl+PgDn chegando ao vim em vez de trocar de aba ([#201](https://github.com/adramelech/MyXterm/issues/201)).
- Um painel de histórico de comandos com filtro, em que um clique duplo cola o comando ([#202](https://github.com/adramelech/MyXterm/issues/202)).
- Escolher as fontes do terminal e da interface ([#212](https://github.com/adramelech/MyXterm/issues/212)), e um tamanho de fonte padrão do terminal ([#225](https://github.com/adramelech/MyXterm/issues/225)).
- Mover abas arrastando e pelo teclado ([#213](https://github.com/adramelech/MyXterm/issues/213)).
- Um tipo de terminal por sessão, como `vt100` para equipamentos de rede antigos ([#220](https://github.com/adramelech/MyXterm/issues/220)).
- O texto da área de transferência na confirmação de colagem de várias linhas ([#226](https://github.com/adramelech/MyXterm/issues/226)).
- Fechar sessões ativas sem perguntar, exceto as de PROD ([#227](https://github.com/adramelech/MyXterm/issues/227)).
- Arrastar sessões salvas para uma ordem própria ([#228](https://github.com/adramelech/MyXterm/issues/228)).
- Dos comentários: uma pasta ou arquivo de sessões compartilhado por uma equipe, XMODEM e YMODEM para consoles seriais ao lado do ZMODEM atual, e snippets e macros.

O WinGet ([#215](https://github.com/adramelech/MyXterm/issues/215)) está em andamento: o pacote foi enviado e aguarda um moderador do WinGet.

## Fale com a gente

Mais alguma coisa? [Abra uma issue](https://github.com/adramelech/MyXterm/issues) ou comece uma [GitHub Discussion](https://github.com/adramelech/MyXterm/discussions). As correções costumam sair em horas ou poucos dias.
