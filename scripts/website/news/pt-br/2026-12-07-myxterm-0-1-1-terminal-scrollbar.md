---
title: MyXterm 0.1.1: uma barra de rolagem para o terminal
slug: myxterm-0-1-1-terminal-scrollbar
publish: 2026-12-07
kind: announcement
summary: O MyXterm 0.1.1 dá ao terminal uma barra de rolagem e rolagem por páginas com Shift+PgUp / Shift+PgDn, após o relato de um usuário.
source: 6216fc81f4ea
---

O [MyXterm v0.1.1](https://github.com/adramelech/MyXterm/releases/tag/v0.1.1) está publicado no GitHub. É uma pequena atualização da [0.1.0](/news/myxterm-0-1-0) com uma mudança que dá para ver: o terminal agora tem uma barra de rolagem. Obrigado ao usuário que [relatou na issue #175](https://github.com/adramelech/MyXterm/issues/175): quando a saída passava de uma tela, nada mostrava onde você estava e não havia nada para arrastar.

## Novidades

- **Uma barra de rolagem na borda direita do terminal.** É uma sobreposição fina desenhada sobre a saída, então o terminal mantém o tamanho e as colunas. Ela aparece enquanto você rola, enquanto a visualização está rolada para trás e quando você aponta para ela, e some de novo depois de cerca de um segundo.
- **Arraste a barra** para percorrer o histórico de rolagem, ou **clique na trilha dela** para avançar uma página.
- **Shift+PgUp e Shift+PgDn** percorrem o histórico de rolagem uma página por vez em todos os sistemas operacionais. Em programas de tela cheia, como vim, less e htop, as teclas vão para o programa e nenhuma barra é desenhada. Shift+Home e Shift+End não são ligadas de propósito, porque o editor de linha do PowerShell as usa.
- **O pacote para Macs com Intel** agora vem do próprio workflow de release, ao lado do de Apple silicon. O release 0.1.0 já o tinha, adicionado depois da tag a partir do mesmo código-fonte.

## Corrigido

- A saída maior que uma tela não tinha barra de rolagem nem como voltar pelo teclado ([#175](https://github.com/adramelech/MyXterm/issues/175)).

Nada mais mudou para os usuários: os outros commits desde a 0.1.0 são testes, CI e o site. As [notas de versão](/docs/changelog#v0.1.1) trazem a entrada, e as [limitações conhecidas da 0.1.0](/docs/changelog#v0.1.0-limitations) continuam valendo.

## Ainda não testado

- A barra de rolagem e Shift+PgUp / Shift+PgDn em cada sistema, à mão. Por enquanto, só testes automatizados as cobrem.
- O pacote para Macs com Intel em um Mac com Intel. Ele só foi iniciado no CI.

## Atualizar

Baixe a 0.1.1 na [página de download](/download). É grátis e de código aberto, sem conta e sem telemetria. Confira cada download com o `SHA256SUMS` ([como](/articles/is-myxterm-safe-to-install)).

Ainda sente falta de algo no terminal? Abra uma discussão no [GitHub Discussions](https://github.com/adramelech/MyXterm/discussions) ou [abra uma issue](https://github.com/adramelech/MyXterm/issues). Costumamos responder em poucas horas, no máximo em alguns dias, e uma correção como esta pode sair no mesmo dia. O que vem a seguir está no [roadmap](/roadmap): uma aba VNC integrada está planejada para o próximo release.
