---
title: RD Gateway e vários monitores no MyXterm 1.0
slug: rd-gateway-and-several-monitors
publish: 2026-12-27
kind: announcement
summary: O MyXterm 1.0 alcança o Windows por um Gateway de Área de Trabalho Remota e espalha uma área de trabalho em todos os monitores, grátis e de código aberto.
source: 27aa0b5e426b
---

Duas funções que quem trabalha em áreas de trabalho do Windows pede primeiro estão no [MyXterm 1.0.0](/docs/changelog#v1.0.0): RDP por um **Gateway de Área de Trabalho Remota** e **uma área de trabalho remota em vários monitores**. As duas são grátis, como tudo no MyXterm.

## Por um gateway, sem VPN

Muitas empresas só permitem alcançar um computador da rede delas por um gateway na porta 443. Edite a sessão RDP, marque **Por um Gateway de Área de Trabalho Remota** e digite o endereço dele. A área de trabalho abre em uma aba ao lado das suas sessões SSH, no macOS, Windows e Linux.

- Um login para o gateway e o computador, ou um para cada. Uma senha só é enviada depois que o certificado do destino dela foi verificado.
- A faixa acima da área de trabalho indica o caminho, gateway › computador, e diz o que o gateway proíbe.
- Se algo falhar, você lê se foi o gateway ou o computador, e por quê.
- Importações de arquivos `.rdp`, do Remote Desktop Connection Manager, do mRemoteNG e do Remmina preenchem o gateway.

![Uma área de trabalho do Windows Server 2022 em uma aba do MyXterm; na faixa acima dela lê-se gateway.example.net › anna@app-01.example.net e há o botão Usar monitores.](/assets/remote/rdp-gateway-strip-1-0.png)

[Passo a passo, com o que pedir ao administrador e os erros comuns](/articles/rd-gateway-client-mac-windows-linux).

## Uma área de trabalho em todos os seus monitores

Em um Mac ou um PC com Windows, pressione **Usar monitores** acima de uma área de trabalho conectada. Cada monitor recebe uma janela em tela cheia. O Windows remoto vê monitores de verdade, cada um com a própria escala, então uma janela maximizada ocupa um deles, e não todos.

![Uma área de trabalho do Windows Server 2022 em dois monitores: o Bloco de Notas no da esquerda e o Explorador de Arquivos no da direita, cada um sob uma faixa do MyXterm que indica o gateway e o computador.](/assets/remote/rdp-two-monitors-1-0.png)

Você pode escolher certos monitores e deixar os outros para os seus próprios programas. **Voltar a uma janela**, fechar uma janela ou desconectar um monitor nunca desconecta você.

[Como usar, com escala e limites](/articles/rdp-multiple-monitors-mac-windows).

## Quem mais tem as duas

Lemos as páginas de 16 programas, e de outros menores de código aberto, em 26 de dezembro de 2026. O MobaXterm tem as duas, no Windows. O Royal TS e o Remote Desktop Manager têm as duas e não são de código aberto. O Remmina tem as duas no Linux. O MyXterm é o único programa grátis e de código aberto que encontramos que faz as duas coisas por conta própria, em suas próprias janelas, no macOS e no Windows, ao lado de SSH, SFTP e VNC. [A tabela com uma fonte para cada linha](/articles/rd-gateway-client-mac-windows-linux#compare) mostra quem tem o quê. Se esquecemos algum programa, avise-nos que o incluímos.

## O que ainda não funciona

- O gateway precisa aceitar nome de usuário e senha. Microsoft Entra ID, segundo fator, cartão inteligente e Kerberos não funcionam ali; para esses casos, use o aplicativo da própria Microsoft.
- Experimentamos um gateway real, um Windows Server 2022, a partir de um Mac e do Windows 11. Contas de um domínio e outros gateways não foram testados.
- Vários monitores funcionam no macOS e no Windows, não no Linux. Experimentamos no Windows 11, com dois monitores por esse gateway; no macOS, eles só têm testes automatizados. O computador remoto precisa ter Windows 8.1, Windows Server 2012 R2 ou posterior.

O MyXterm 1.0.0 está na [página de download](/download). O seu gateway se comporta de outro jeito? Escreva no [GitHub Discussions](https://github.com/adramelech/MyXterm/discussions) ou [abra uma issue](https://github.com/adramelech/MyXterm/issues) com o texto em Detalhes, sem nomes nem endereços. Em geral corrigimos em horas ou dias.
