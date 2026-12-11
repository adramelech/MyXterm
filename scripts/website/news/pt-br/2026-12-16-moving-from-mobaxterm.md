---
title: "Saindo do MobaXterm: suas sessões em um minuto"
slug: moving-from-mobaxterm
publish: 2026-12-16
kind: announcement
summary: Exporte suas sessões do MobaXterm, importe no MyXterm e se oriente: o que vem junto, o que nunca vem e o que a 0.1.2 acrescenta.
source: 910b39e42a47
---

Vem do MobaXterm? Não precisa digitar seus hosts de novo. O guia completo, com fontes, é [Como levar suas sessões do MobaXterm para um Mac ou Linux](/articles/move-mobaxterm-sessions-to-mac-linux).

## 1. Tire as sessões do MobaXterm

O MyXterm lê qualquer um destes dois arquivos:

- **Uma exportação.** Na barra lateral do MobaXterm, clique com o botão direito em uma pasta de sessões e escolha "Export sessions from this folder" (a pasta do topo leva tudo) para gerar um arquivo `.mxtsessions`.
- **O próprio MobaXterm.ini.** Segundo a documentação da Mobatek, ele fica na pasta MobaXterm dentro de Documentos (edição instalada) ou ao lado do programa (portátil). Feche o MobaXterm antes de copiá-lo.

Arquivos `.mobaconf` e exportações do registro não são lidos. O arquivo lista seus hosts e nomes de usuário, então transfira-o por um canal em que você confia.

## 2. Importe

Instale o MyXterm pela [página de download](/download), escolha **Session › Import from MobaXterm…** (ou **Import** na página Hosts) e selecione o arquivo. Um resumo mostra o que será salvo, o que é ignorado e por quê, e quais configurações não são aplicadas. Nada é salvo até você clicar em Import, e importar o mesmo arquivo de novo não cria duplicatas.

**O que vem na 0.1.1:** sessões SSH com nome, pastas, host, porta e usuário; gateways SSH como cadeia de jump hosts na mesma ordem; comentários como notas da sessão.

**O que não vem:**

- **Senhas, nunca.** O MyXterm lê só as seções de sessões e não descriptografa nada. Digite cada senha uma vez; "Remember this password" guarda a senha no chaveiro do sistema.
- **Caminhos de chaves privadas, comando no login, chaves de gateway e configurações de proxy.** Contados como não aplicados; escolha sua chave de novo.
- **Outros tipos de sessão:** Telnet, serial, SFTP, FTP, shells e, na 0.1.1, RDP e VNC são ignorados e contados por tipo.

## O que muda na 0.1.2

Em 11 de dezembro, a 0.1.2 está em revisão junto com as [correções que os usuários pediram](/news/first-week-user-requests) e ainda não saiu. Duas mudanças na importação:

- **Sessões RDP e VNC** vêm com host, porta, usuário (RDP), pasta e comentário. Sessões atrás de um gateway SSH ou RD Gateway são ignoradas com o motivo, em vez de conectar por outro caminho.
- **Sessões com uma credencial salva do MobaXterm**, cujo usuário aparece como `[admin]`, recebem o usuário `admin`. A 0.1.1 mantém os colchetes; até lá, corrija o usuário à mão.

## O layout que você conhece

- **Barra lateral de sessões** à esquerda com suas pastas; clique duas vezes em uma sessão para abri-la.
- **Painel Files** ao lado do terminal, na mesma conexão SSH da sua aba. O "Follow SSH path" do MobaXterm aqui se chama "Follow terminal folder": na 0.1.1 ele precisa que o shell informe a pasta (OSC 7); a partir da 0.1.2 funciona em servidores Linux sem configuração.
- **Abas e painéis divididos**, até nove painéis por aba. O MultiExec vira **Multi-input**, com os painéis PROD de fora por padrão.

O que é diferente:

- Sem servidor X embutido: o X11 vai para o do seu sistema, como XQuartz, Xorg ou VcXsrv. Sem ferramentas Unix embutidas no Windows: as abas locais rodam seus próprios shells.
- Marque os hosts de produção como PROD e cada painel mostra isso na faixa de identidade, com confirmações extras.
- Macros, uma aba VNC embutida e plugins estão planejados, ainda não existem. A Área de Trabalho Remota em uma aba funciona, mas ainda é experimental.

## Fale com a gente

O resumo ignorou uma sessão que deveria ter lido? [Abra uma issue](https://github.com/adramelech/MyXterm/issues) com a linha ignorada, sem hosts e nomes, ou comece uma [GitHub Discussion](https://github.com/adramelech/MyXterm/discussions). As correções costumam sair em horas ou poucos dias.
