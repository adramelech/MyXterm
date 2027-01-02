---
title: O MyXterm 1.0 já está na Microsoft Store
slug: myxterm-1-0-in-the-microsoft-store
publish: 2027-01-01
kind: announcement
summary: A Microsoft aprovou o MyXterm 1.0.0: a versão estável para Windows 11, gratuita, assinada pela Microsoft e sem aviso do SmartScreen.
source: 7f12c5a7d45d
---

A Microsoft aprovou o **MyXterm 1.0.0**, e ele está na Microsoft Store desde 1º de janeiro de 2027: [obter o MyXterm na Microsoft Store](https://apps.microsoft.com/detail/9P17PJMVCL8P). É a versão estável, gratuita como em qualquer outro meio. A Microsoft assina essa versão, então o SmartScreen não mostra aviso na instalação. Ela precisa do Windows 11.

![MyXterm: a árvore de sessões à esquerda, um terminal SSH no centro e o painel de arquivos (SFTP) à direita.](/assets/shots1120/v1-workstation-dark.png)

## Se você já tem o MyXterm da Store

Até agora a Store tinha a 0.1.5. A nova versão chega sozinha e você não precisa fazer nada. Se não quiser esperar, procure atualizações no aplicativo da Store. Suas sessões, configurações e senhas salvas ficam onde estão.

## O que há de novo em relação à 0.1.5

- **Área de Trabalho Remota** por um [Gateway de Área de Trabalho Remota](/articles/rd-gateway-client-mac-windows-linux) e em [vários monitores](/articles/rdp-multiple-monitors-mac-windows), com som e pastas compartilhadas se você permitir.
- **FTP, FTPS e armazenamento S3** no Commander de dois painéis, ao lado do SFTP.
- **Monitor do host**: carga, memória, disco e rede de um servidor Linux enquanto você trabalha, sem instalar nada no servidor.
- **Shells de administrador**: Prompt de Comando e PowerShell em janela própria, agora também na versão da Store.
- **Servidor X para Windows**, experimental e desligado até você ligá-lo em uma sessão.

A [notícia sobre a 1.0](/news/myxterm-1-0-0) mostra o resto com imagens, e as [notas da versão](/docs/changelog#v1.0.0) listam cada mudança.

## A Store ou um download?

- **Microsoft Store**: Windows 11, assinada pela Microsoft e atualizada pela Store. Não tem modo portátil nem a entrada no menu do Explorador para pastas.
- **.zip, .msi, Scoop e Chocolatey**: Windows 10 e 11. Esses arquivos ainda não são assinados, então o SmartScreen avisa antes da primeira execução. Os passos estão na [página de download para Windows](/download-windows).

Os downloads já estão na 1.0.1. Essa versão corrige principalmente a atualização do .zip portátil, que a versão da Store não usa. A Microsoft verifica cada versão antes de publicá-la, por isso a Store pode ficar alguns dias atrás.

## Conte para nós

Algo na versão da Store se comporta de um jeito inesperado? Comece uma [discussão no GitHub](https://github.com/adramelech/MyXterm/discussions) ou [abra uma issue](https://github.com/adramelech/MyXterm/issues). Normalmente corrigimos em horas ou dias.
