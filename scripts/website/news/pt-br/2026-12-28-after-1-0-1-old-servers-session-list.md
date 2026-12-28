---
title: Depois do MyXterm 1.0.1: chaves RSA em servidores muito antigos e lista mais curta
slug: after-1-0-1-old-servers-session-list
publish: 2026-12-28
summary: Pronto para a versão depois do MyXterm 1.0.1: chaves RSA em servidores anteriores ao OpenSSH 7.2, grupos de sessões que se recolhem e cinco correções.
source: c014c6aacaaf
---

Um dia depois do [MyXterm 1.0.1](/news/myxterm-1-0-1), as primeiras mudanças da próxima versão já foram integradas. A maioria veio de pessoas que nos escreveram. Elas ainda não estão em nenhuma versão publicada: a 1.0.1 continua sendo a mais recente.

## Adicionado

**Recolher os grupos da lista de sessões.** Clique em Local, Favoritos ou `~/.ssh/config` na barra lateral, e o grupo se recolhe. Com um `~/.ssh/config` longo, suas próprias pastas voltam a ficar à vista. O número de sessões continua visível, um filtro encontra também o que está recolhido, e a próxima inicialização se lembra disso. A paleta de comandos tem o mesmo em “Recolher ou expandir…”. Uma sessão que você não vê deixa de estar selecionada, então a tecla Delete não a atinge por acidente. Escrito por @bolausson ([#508](https://github.com/adramelech/MyXterm/pull/508)).

## Corrigido

- **Chaves RSA em servidores SSH muito antigos** ([#501](https://github.com/adramelech/MyXterm/issues/501)). Servidores anteriores ao OpenSSH 7.2 não dizem quais assinaturas aceitam. O motor SSH do próprio MyXterm assinava então com SHA-256, mesmo com “Assinaturas SHA-1 com a minha chave RSA (ssh-rsa)” ativado, e o servidor antigo recusava a chave. Agora a opção funciona ali também. Ela vem desativada e vale por sessão, porque o SHA-1 é fraco. Quando uma chave é recusada, a mensagem cita a opção.
- **Um botão de atualização que não fazia nada** ([#502](https://github.com/adramelech/MyXterm/issues/502)). No Windows, o MyXterm não instala atualizações enquanto roda como administrador, e com o Controle de Conta de Usuário desativado é sempre assim. A página Atualizações agora explica isso e oferece o download no navegador.
- **Três falhas do teclado**, encontradas e corrigidas por @bolausson ([#489](https://github.com/adramelech/MyXterm/discussions/489)). Depois de fechar a lista de notificações, o que você digita volta a ir para o terminal. “Só observar” mantém o que você tinha escrito em “Escrever texto…”, e a mesma tecla desbloqueia o painel. Um Esc segurado por tempo demais no fim do modo de cópia não chega mais ao programa.

## Melhorado

A **varredura de rede** pergunta com ping aos dispositivos que não respondem quando não consegue ler a tabela ARP, a lista de dispositivos da rede local que o computador mantém. Antes, ela os deixava de fora.

## Ainda não testado

- O recolhimento dos grupos foi testado à mão só no Windows 11. No Linux há testes automatizados; no macOS não foi testado.
- A correção de RSA foi testada com um OpenSSH 6.8 de verdade, não com switches ou roteadores antigos.
- Sobre a página de atualização, a varredura de rede e o teclado, ainda não temos nenhum teste à mão para relatar.

## Até a próxima versão

Um servidor antigo recusa sua chave RSA hoje? Edite a sessão e desative o motor SSH integrado em “SSH avançado”: a conexão passa a ser feita pelo OpenSSH do sistema. O erro é sobre a chave do host? Nosso artigo sobre [“no matching host key type found”](/articles/ssh-no-matching-host-key-type-ssh-rsa) traz as linhas necessárias.

Se o botão de atualização não faz nada, baixe a 1.0.1 na [página de download](/download). As compilações de prévia com o código mais novo estão em [GitHub Releases](https://github.com/adramelech/MyXterm/releases). Elas servem para experimentar, não para hosts de produção.

Você tem um equipamento antigo que o MyXterm não alcança? [Abra uma issue](https://github.com/adramelech/MyXterm/issues) ou escreva em [GitHub Discussions](https://github.com/adramelech/MyXterm/discussions). Normalmente corrigimos em horas ou dias.
