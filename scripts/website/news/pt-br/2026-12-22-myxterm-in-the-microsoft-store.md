---
title: O MyXterm está na Microsoft Store
slug: myxterm-in-the-microsoft-store
publish: 2026-12-22
kind: announcement
summary: O MyXterm agora está na Microsoft Store, de graça. Hoje ela tem a 0.1.2; a 0.1.5 está em certificação e chegará como atualização.
source: 569b0ef6ef58
---

**Atualização, 1º de janeiro de 2027:** a Store agora tem a versão 1.0.0.

O MyXterm agora está na Microsoft Store: [baixe o MyXterm na Microsoft Store](https://apps.microsoft.com/detail/9P17PJMVCL8P). É gratuito, como em qualquer outra forma de obtê-lo, e é publicado por Pavel Stegnii. Se você prefere instalar suas ferramentas do Windows pela Store, já pode fazer isso a partir de hoje. A versão da Store exige o Windows 11; no Windows 10, use o .zip ou o .msi.

## Qual versão você recebe hoje

A Store tem agora a **0.1.2**. É o pacote do nosso primeiro envio, que aguardava certificação desde 12 de dezembro porque declara recursos restritos (restricted capabilities). Não é a versão mais nova.

Enviamos a **0.1.5** em 22 de dezembro, e ela está em certificação agora. Quando a Microsoft a aprovar, a Store atualiza o aplicativo sozinha, sem que você precise fazer nada. Isso costuma levar alguns dias, mas não podemos prometer uma data. Se quiser a 0.1.5 já, use um dos outros pacotes abaixo.

## O que muda com a Store

- **Sem aviso do SmartScreen.** A versão da Store é assinada pela Microsoft, então o Windows não mostra o aviso de “Editor desconhecido” que nossos arquivos .zip e .msi sem assinatura provocam.
- **As atualizações vêm da Store.** O atualizador embutido não se aplica à versão da Store; a Store a mantém em dia.
- **Mesmo aplicativo, mesmo preço.** É o mesmo MyXterm gratuito. Não há edição paga nem chave de licença.

## As outras formas de instalar continuam

Nada é retirado. Você ainda pode usar:

- o .zip portátil, que guarda os dados ao lado do programa e roda de um pendrive;
- o instalador .msi;
- o Scoop;
- o Chocolatey, com `choco install myxterm`.

Os passos de cada uma estão na [página de download para Windows](/download-windows). Um pacote winget está planejado, mas ainda não está disponível. Os arquivos para Windows que você baixa direto de nós continuam sem assinatura de código, então o SmartScreen avisa nesses casos. Confira o SHA-256 de um download antes de executá-lo.

## Conte para nós

Se você instalar o MyXterm pela Store, queremos saber como foi, principalmente se algo se comportar de forma diferente do .zip ou .msi que você usava antes. Abra uma [discussão no GitHub](https://github.com/adramelech/MyXterm/discussions) ou [crie uma issue](https://github.com/adramelech/MyXterm/issues). As correções costumam sair em horas ou dias.
