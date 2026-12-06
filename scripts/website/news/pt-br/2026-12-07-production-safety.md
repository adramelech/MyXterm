---
title: Segurança em produção: saber em qual host você está
slug: production-safety
publish: 2026-12-07
summary: Como o MyXterm marca a produção: faixas de identidade em todo painel, PROD por extenso, a dica "Connect to PROD" e confirmações que o Enter sozinho não passa.
image: assets/crops/hosts-detail.png
image_alt: Página Hosts do MyXterm: sessões salvas como cartões, cada um com usuário, endereço e uma tag PROD ou STG.
image_full: assets/shots1120/hosts-dark.png
image_caption: Cartões de hosts marcados PROD e STG. Dados de demonstração sintéticos.
source: 877ee61b6e49
---

A maioria dos acidentes no terminal não tem nada de exótico. Alguém digita o comando certo na janela errada. O MyXterm trata "que host é este, e ele é de produção?" como uma pergunta que a interface precisa responder em todo lugar, sem depender só da cor. Quase tudo o que segue chegou em 27 e 28 de novembro de 2026.

## A faixa de identidade

Todo painel de terminal tem uma faixa de identidade que não pode ser ocultada. Desde 28 de novembro ela começa com uma placa de ambiente preenchida (PROD, STG, LAB ou o seu próprio rótulo) e a faixa de cor correspondente, seguidas do host e dos saltos ([c281596](https://github.com/adramelech/MyXterm/commit/c281596)). Desde 3 de dezembro você pode definir os seus próprios rótulos com uma cor, e um rótulo marcado como tipo produção recebe todas as proteções de PROD ([#105](https://github.com/adramelech/MyXterm/pull/105)). Em uma aba dividida, cada painel tem a sua faixa. A própria aba mostra o ambiente mais sensível entre os seus painéis, então uma aba com um painel de produção aparece como produção.

Sessões Telnet mantêm uma placa de alerta dizendo que não são criptografadas.

## Selecionar não é conectar

- Na página Hosts, um clique seleciona o cartão. Clique duplo ou Enter conecta ([8b14f13](https://github.com/adramelech/MyXterm/commit/8b14f13)).
- Selecionar um host de produção coloca a identidade dele na barra de status com a dica **↩ Connect to PROD** em vermelho, por extenso ([8cda239](https://github.com/adramelech/MyXterm/commit/8cda239)).
- A paleta de comandos só pré-seleciona um host salvo quando o seu filtro deixa exatamente um, e nunca um host de produção. O rodapé diz "Connect to PROD" quando o Enter faria isso ([326babf](https://github.com/adramelech/MyXterm/commit/326babf), [b5bf93a](https://github.com/adramelech/MyXterm/commit/b5bf93a), [#106](https://github.com/adramelech/MyXterm/pull/106)).

## Confirmações que o Enter não passa

Em produção, os cartões de confirmação não têm Enter como padrão, então um Enter por reflexo não faz nada. O Tab alcança todos os botões, e o Enter aciona só o botão que está em foco ([#104](https://github.com/adramelech/MyXterm/pull/104)). A maioria também exige um segundo clique no botão perigoso. A regra vale para:

- fechar abas ou painéis com sessões ativas ([258fce5](https://github.com/adramelech/MyXterm/commit/258fce5));
- sobrescrever, excluir e alterar permissões no painel Files ([7ffb76b](https://github.com/adramelech/MyXterm/commit/7ffb76b));
- copiar, mover e excluir no Commander de dois painéis ([f6e63d2](https://github.com/adramelech/MyXterm/commit/f6e63d2));
- reconectar um painel de produção que caiu: o Enter não faz nada, é preciso apertar R ou Reconnect duas vezes ([bcb06b5](https://github.com/adramelech/MyXterm/commit/bcb06b5), [#104](https://github.com/adramelech/MyXterm/pull/104), [#124](https://github.com/adramelech/MyXterm/pull/124));
- confiar em uma nova chave de host em uma sessão de produção ([fef3cb5](https://github.com/adramelech/MyXterm/commit/fef3cb5));
- abrir uma sessão RDP ou VNC marcada PROD ([5c7f4b9](https://github.com/adramelech/MyXterm/commit/5c7f4b9));
- colar em um painel de produção: qualquer colagem com quebra de linha pergunta antes, porque uma quebra de linha executa o comando ([#102](https://github.com/adramelech/MyXterm/pull/102)).

Algumas ações deixam a produção de fora por padrão. A entrada múltipla (digitar em todos os painéis de uma aba ao mesmo tempo) pula os painéis PROD até que você os inclua com um segundo clique deliberado ([cd56c0b](https://github.com/adramelech/MyXterm/commit/cd56c0b)). Os túneis nunca escolhem um host de transporte por você e nunca iniciam sozinhos através de um host PROD ([737b696](https://github.com/adramelech/MyXterm/commit/737b696), [387de43](https://github.com/adramelech/MyXterm/commit/387de43)). "Open all" em uma pasta pergunta antes quando a pasta contém uma sessão de produção ([4b07f1b](https://github.com/adramelech/MyXterm/commit/4b07f1b)).

Algumas edições em uma sessão de produção mostram exatamente o que muda e exigem um segundo Save: mudar para onde ela conecta (host, usuário, porta, jump host, chave ou credencial), ativar o encaminhamento do agente ou rebaixar o ambiente ([b4ff64b](https://github.com/adramelech/MyXterm/commit/b4ff64b)).

## Onde isso está escrito

As regras vêm da seção de segurança em produção da especificação de interface ([UI_SPEC.md](https://github.com/adramelech/MyXterm/blob/main/docs/design/UI_SPEC.md)), que todo recurso precisa seguir. Em 28 de novembro de 2026 ainda não existe um arquivo de políticas que pudesse, por exemplo, obrigar o registro de log nos painéis de produção. Isso está planejado.
