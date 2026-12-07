---
title: MyXterm 0.1.1: uma barra de rolagem para o terminal
slug: myxterm-0-1-1-terminal-scrollbar
publish: 2026-12-07
kind: announcement
summary: O MyXterm 0.1.1 dá ao terminal uma barra de rolagem e rolagem por páginas com Shift+PgUp / Shift+PgDn, após o relato de um usuário.
source: 356fec8ec573
---

O [MyXterm v0.1.1](https://github.com/adramelech/MyXterm/releases/tag/v0.1.1) está publicado no GitHub. É uma pequena atualização da [0.1.0](/news/myxterm-0-1-0): o terminal agora tem uma barra de rolagem, uma aba nova no Windows não começa mais com um histórico em branco, e o controle deslizante da barra segue um arraste mantido. Obrigado ao usuário que [relatou a barra que faltava na issue #175](https://github.com/adramelech/MyXterm/issues/175): quando a saída passava de uma tela, nada mostrava onde você estava e não havia nada para arrastar.

## Novidades

- **Uma barra de rolagem na borda direita do terminal.** É uma sobreposição fina desenhada sobre a saída, então o terminal mantém o tamanho e as colunas. Ela aparece enquanto você rola, enquanto a visualização está rolada para trás e quando você aponta para ela, e some de novo depois de cerca de um segundo.
- **Arraste a barra** para percorrer o histórico de rolagem, ou **clique na trilha dela** para avançar uma página.
- **Shift+PgUp e Shift+PgDn** percorrem o histórico de rolagem uma página por vez em todos os sistemas operacionais. Em programas de tela cheia, como vim, less e htop, as teclas vão para o programa e nenhuma barra é desenhada. Shift+Home e Shift+End não são ligadas de propósito, porque o editor de linha do PowerShell as usa.
- **O pacote para Macs com Intel** agora vem do próprio workflow de release, ao lado do de Apple silicon. O release 0.1.0 já o tinha, adicionado depois da tag a partir do mesmo código-fonte.

## Corrigido

- A saída maior que uma tela não tinha barra de rolagem nem como voltar pelo teclado ([#175](https://github.com/adramelech/MyXterm/issues/175)).
- Uma aba local nova no Windows mostrava uma barra de rolagem de altura total antes de qualquer coisa rodar, porque o terminal guardava uma linha em branco no histórico quando o console limpava a tela vazia na inicialização. Um histórico só de linhas em branco que nenhum programa escreveu agora é descartado, então uma aba recém-aberta não tem histórico em nenhum sistema (BUG-093).
- Arrastar o controle deslizante da barra de rolagem não fazia nada quando os movimentos do ponteiro eram informados sem o botão pressionado (entradas de sessões de área de trabalho remota e ferramentas de automação), porque o primeiro movimento assim encerrava o arraste. Agora o controle deslizante segue o ponteiro até o botão ser solto (BUG-094).

Nada mais mudou para os usuários: os outros commits desde a 0.1.0 são testes, CI e o site. As [notas de versão](/docs/changelog#v0.1.1) trazem a entrada, e as [limitações conhecidas da 0.1.0](/docs/changelog#v0.1.0-limitations) continuam valendo.

## Ainda não testado

- A barra de rolagem e Shift+PgUp / Shift+PgDn em cada sistema, à mão. Por enquanto, só testes automatizados as cobrem.
- O arraste do controle deslizante em cada sistema, à mão. Ele é coberto por testes automatizados.
- A correção da aba nova à mão no Windows. Ela é coberta por testes automatizados, incluindo um console real do Windows no CI.
- O pacote para Macs com Intel em um Mac com Intel. Ele só foi iniciado no CI.

## Atualizar

Baixe a 0.1.1 na [página de download](/download). É grátis e de código aberto, sem conta e sem telemetria. Confira cada download com o `SHA256SUMS` ([como](/articles/is-myxterm-safe-to-install)).

Ainda sente falta de algo no terminal? Abra uma discussão no [GitHub Discussions](https://github.com/adramelech/MyXterm/discussions) ou [abra uma issue](https://github.com/adramelech/MyXterm/issues). Costumamos responder em poucas horas, no máximo em alguns dias, e uma correção como esta pode sair no mesmo dia. O que vem a seguir está no [roadmap](/roadmap): uma aba VNC integrada está planejada para o próximo release.
