---
title: A página Hosts e a árvore de sessões
slug: hosts-page-and-sessions-tree
publish: 2026-11-30
summary: Onde você chega no MyXterm: a página Hosts com cartões e lista, e a árvore de sessões com pastas, ícones por tipo, arrastar e soltar e desfazer.
image: assets/shots1120/hosts-dark.png
image_alt: Janela Hosts no tema escuro com a barra lateral Sessions e cartões marcados PROD, STG e LAB.
image_caption: A página Hosts e a barra lateral Sessions no tema escuro. Dados de demonstração sintéticos.
source: f0871b475c7b
---

> Atualização de 5 de dezembro de 2026: o MyXterm não está mais em pré-alfa. Agora é o release candidate 0.1.0-rc.5, ainda sem versão estável. Veja as [notas de versão](/docs/changelog).

O MyXterm é uma estação de trabalho grátis e de código aberto (Apache-2.0) para quem passa o dia em terminais: shells locais, SSH, transferência de arquivos, túneis e consoles seriais em uma só janela, para macOS, Windows e Linux. Ele é escrito em Rust sobre o toolkit GPUI e está em pré-alfa. É desenvolvido e usado no macOS, os builds para Windows e Linux saem do CI, e ainda não há release assinado. Estas publicações semanais tratam de uma parte do app por vez, com links para os commits por trás de cada uma.

A primeira fala do lugar onde você chega: a lista das máquinas às quais você se conecta.

## A página Hosts

A aba Hosts fica fixada como a primeira aba. Ela chegou em 27 de novembro de 2026 ([a18d5de](https://github.com/adramelech/MyXterm/commit/a18d5de)) e foi redesenhada em 28 de novembro ([8b14f13](https://github.com/adramelech/MyXterm/commit/8b14f13)). Cada sessão salva é um cartão compacto com o nome, o endereço e a cadeia de saltos (`bastion01 › ops@192.0.2.30`), além de uma marca de ambiente. Os cartões são agrupados por pasta, e o cabeçalho de cada grupo resume o que há dentro, produção primeiro.

Uma regra importa mais do que parece: um clique só seleciona o cartão; clique duplo ou Enter conecta. Um clique perdido não abre uma sessão de produção. Com mais de 200 hosts, a página passa por padrão para uma lista virtualizada, com um seletor Cards / List ([17d62a0](https://github.com/adramelech/MyXterm/commit/17d62a0)).

## A árvore de sessões

A barra lateral mostra o mesmo inventário como árvore. Em 28 de novembro ela passou a usar um índice em cache ([4b07f1b](https://github.com/adramelech/MyXterm/commit/4b07f1b)). O índice só é reconstruído quando mudam o armazenamento, o filtro ou o conjunto de pastas recolhidas, e a árvore é desenhada como lista virtualizada de linhas de 28 px. Em um inventário sintético de 10.000 sessões em 867 pastas, construir o índice levou cerca de 5 ms e uma tecla no filtro cerca de 0,09 ms na mediana, no Mac de desenvolvimento ([notas do benchmark](https://github.com/adramelech/MyXterm/blob/main/benchmarks/results/2026-11-28-session-tree-index/README.md)). O tempo de quadro no app em execução ainda não foi medido, então essa parte continua sendo uma meta.

No mesmo dia chegou o trabalho com pastas:

- **Pastas de verdade.** Pastas vazias existem por si. Cada criação, renomeação, movimentação, desagrupamento ou exclusão é uma única gravação no arquivo de sessões, com um aviso de Undo ([bb29d69](https://github.com/adramelech/MyXterm/commit/bb29d69), [9453a82](https://github.com/adramelech/MyXterm/commit/9453a82)).
- **Uma exclusão cuidadosa.** Excluir uma pasta abre um painel que conta as sessões, subpastas, sessões PROD e abas abertas. Ele avisa que as credenciais não são excluídas, e Cancel é o padrão.
- **Arrastar e soltar** uma sessão, uma pasta ou uma seleção múltipla (Cmd/Ctrl-clique, Shift-clique), além de "Move to…", recortar e colar, expansão automática ao passar o mouse e Escape para cancelar ([573219b](https://github.com/adramelech/MyXterm/commit/573219b)). Soltar uma pasta dentro dela mesma é recusado. "Lock the session tree" em Settings impede qualquer movimentação.
- **Um ícone por tipo de conexão.** SSH, mosh, Telnet, shell local, serial, RDP, VNC, SFTP e FTP têm cada um seu glifo, e a dica diz "Telnet · not encrypted" por extenso ([964923b](https://github.com/adramelech/MyXterm/commit/964923b)).

A árvore funciona inteira pelo teclado. As setas movem, Esquerda e Direita recolhem e expandem, Enter abre, Shift+F10 abre o menu da linha, e digitar volta ao filtro.

## O que ainda não está pronto

Em 28 de novembro de 2026, as pastas ainda não repassam configurações padrão para suas sessões. O conjunto de ícones também ainda não passou pela verificação renderizada em todos os tamanhos e temas. As duas coisas estão registradas em [features.toml](https://github.com/adramelech/MyXterm/blob/main/docs/features.toml) (SESS-002).
