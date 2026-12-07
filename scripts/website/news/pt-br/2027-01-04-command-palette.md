---
title: Uma só caixa para hosts e comandos
slug: command-palette
publish: 2027-01-04
summary: A paleta de comandos em Cmd+K / Ctrl+Shift+K: abas abertas, hosts recentes, todos os comandos e user@host para conectar, sem nunca pré-selecionar produção.
image: assets/crops/palette-detail.png
image_alt: Paleta de comandos com resultados da busca por “web-eu” e a dica Connect to PROD.
image_full: assets/shots1120/palette-dark.png
image_caption: A paleta de comandos com uma busca por "web-eu". Dados de demonstração sintéticos.
source: dd9665aefb00
---

Se for aprender um único atalho no MyXterm, que seja ⌘K no macOS ou Ctrl+Shift+K no Windows e no Linux. Ele abre uma caixa que encontra hosts e comandos e consegue conectar a um destino que você digita.

## Como chegamos aqui

A paleta chegou em 27 de novembro de 2026 como uma lista com busca aproximada sobre todos os comandos e todos os hosts salvos ou do `~/.ssh/config` ([3a08ab2](https://github.com/adramelech/MyXterm/commit/3a08ab2)). Desde o início, o menu principal e a paleta são construídos a partir de uma única lista de comandos, e um teste unitário verifica que os ids dos comandos são únicos e que nenhum atalho com ⌘ vaza para o Windows ou o Linux.

Em 28 de novembro ela virou também a caixa única para conectar ([e1a3236](https://github.com/adramelech/MyXterm/commit/e1a3236)). O campo separado de conexão rápida foi removido, e um teste verifica que a paleta conecta tudo o que o campo antigo conectava: `user@host`, `ssh -p 2222 user@host`, URLs `ssh://` e `ssh host`. ⌘Enter em um destino digitado salva primeiro como sessão. Um destino que não pode ser interpretado diz o motivo na lista. ⌘O e ⌘⇧P continuam abrindo a mesma caixa.

## O que a caixa vazia mostra

Uma busca vazia não despeja o inventário inteiro ([326babf](https://github.com/adramelech/MyXterm/commit/326babf)). Ela mostra, nesta ordem:

1. abas abertas, das mais recentes para as mais antigas (até cinco, sem a atual);
2. hosts recentes (até cinco, ou os seus favoritos quando ainda não há histórico);
3. seis comandos comuns.

A linha de um host já aberto diz "open" e muda para a aba dele em vez de abrir uma segunda conexão.

## Regras para produção

Nada fica selecionado quando a caixa abre, se a primeira linha for um host salvo. Um Enter logo depois de ⌘K nunca conecta você a lugar nenhum ([b5bf93a](https://github.com/adramelech/MyXterm/commit/b5bf93a)). Uma aba, um comando ou um `user@host` digitado na primeira posição podem vir pré-selecionados, porque nenhum deles abre de surpresa uma sessão de produção salva. Quando a linha destacada é um host de produção, o rodapé diz **↩ Connect to PROD** em vermelho.

Comandos que não podem agir no contexto atual ficam ocultos em vez de falhar. "Reconnect this tab", por exemplo, some onde não há nada para reconectar. Os atalhos aparecem como teclas desenhadas, e o rodapé conta os resultados ("N of M").

Um bug foi corrigido no caminho: a paleta podia ficar na tela sem o foco do teclado depois que uma aba abria atrás dela. Agora ela fecha corretamente.

## Status

Em 28 de novembro de 2026, a caixa de comandos completa no [features.toml](https://github.com/adramelech/MyXterm/blob/main/docs/features.toml) (APP-004) ainda está marcada como planejada; a lista de critérios de aceitação vai além do que está descrito aqui. O que esta publicação descreve já está no app hoje.
