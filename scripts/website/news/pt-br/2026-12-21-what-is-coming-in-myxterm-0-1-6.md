---
title: O que vem no MyXterm 0.1.6
slug: what-is-coming-in-myxterm-0-1-6
publish: 2026-12-21
kind: announcement
summary: Plano do MyXterm 0.1.6: importação do MobaXterm com senhas, monitor de servidor, códigos de uso único, fila de transferências e mais. Tudo está planejado.
source: af5229f90db6
---

*Esta versão foi publicada em 27 de dezembro de 2026 como [MyXterm 1.0.0](/docs/changelog#v1.0.0). O plano abaixo fica como foi escrito.*

Este é o plano do MyXterm 0.1.6, a versão depois da 0.1.5. **Tudo abaixo está planejado, nada está pronto.** A ordem pode mudar, e itens menores podem ficar para a 0.1.7.

## Já incorporado para a 0.1.6

- As cópias portáteis do Windows voltam a poder se atualizar sozinhas ([#435](https://github.com/adramelech/MyXterm/issues/435)). O atualizador do aplicativo foi corrigido.
- O site agora serve uma cópia assinada dos metadados de atualização, então a verificação de atualizações continua funcionando quando o GitHub está lento ou bloqueado.

## Planejado para a 0.1.6

1. **Importação do MobaXterm com senhas salvas e caminhos de chaves.** É opcional. Você digita a senha mestra do MobaXterm, as senhas vão direto para o chaveiro do sistema e nada descriptografado é gravado no disco.
2. **Monitor de servidor** para uma sessão SSH: CPU, memória, disco, rede e principais processos. Somente leitura; só consulta enquanto o painel está aberto.
3. **Códigos de uso único (TOTP e HOTP)** guardados no chaveiro do sistema, com importação por QR code. O código só é preenchido para o host ao qual está vinculado.
4. **Fila de transferências** com pausa, retomada e nova tentativa.
5. **Prévia de arquivos remotos** sem baixar: texto, JSON, CSV e imagens.
6. **Carimbos de data e hora** ao lado das linhas do terminal; um clique em um IP ou em host:porta abre uma sessão.
7. **Imagem de fundo e translucidez** para o terminal. Desativadas por padrão. A faixa de identidade do host e as marcas PROD sempre ficam opacas.
8. **Importação do Xshell e do WindTerm.**
9. **Exportação criptografada de todas as configurações** em um único arquivo. As senhas ficam de fora, a menos que você marque “incluir segredos”; com a marca, elas ficam dentro do arquivo criptografado.
10. **Barra lateral Sessions:** arrastar para redimensionar (a largura é lembrada), ordem manual das pastas e seus próprios títulos de seção ([#448](https://github.com/adramelech/MyXterm/issues/448)).
11. **Builds do Windows para ARM64** e um build do Linux para sistemas mais antigos (glibc 2.31, Ubuntu 20.04).
12. Correções de VNC para o TurboVNC ([#445](https://github.com/adramelech/MyXterm/issues/445), [#422](https://github.com/adramelech/MyXterm/issues/422)) e correções menores relatadas no GitHub.

## Mais tarde, na 0.1.7

Painel do Docker, sincronização criptografada com o seu próprio WebDAV ou S3, bloqueio do aplicativo, ícone na bandeja e notas por sessão.

O [roteiro](/roadmap#planned-0-1-6) tem a mesma lista. Sentiu falta de algo ou achou um bug? Abra uma discussão no [GitHub Discussions](https://github.com/adramelech/MyXterm/discussions) ou [abra uma issue](https://github.com/adramelech/MyXterm/issues). Costumamos corrigir em horas, no máximo em alguns dias.
