---
title: Dois motores SSH e o cartão da chave de host
slug: two-ssh-engines
publish: 2026-12-14
summary: O MyXterm pode usar o OpenSSH do seu sistema ou o próprio motor integrado. Como escolher, o que o motor integrado verifica e como funciona o login no painel.
image: assets/crops/editor-detail.png
image_alt: Editor de sessão com PROD selecionado, campos SSH e prévia do comando.
image_full: assets/shots1120/editor-dark.png
image_caption: O editor de sessões. Dados de demonstração sintéticos.
source: 68fc2108ac34
---

O MyXterm tem duas formas de fazer uma conexão SSH, e você escolhe uma por sessão. As duas chegaram em 27 de novembro de 2026.

## OpenSSH do sistema

Por padrão, no macOS e no Linux, uma aba SSH executa o seu próprio `ssh`. Seu `~/.ssh/config`, o agente e o known_hosts funcionam exatamente como em qualquer outro terminal. O MyXterm o inicia com um socket de controle, então painéis divididos, abas duplicadas e o painel Files usam a mesma conexão, e você faz login uma vez só.

## O motor integrado

O segundo motor é do próprio MyXterm, construído sobre a biblioteca Rust russh ([0201703](https://github.com/adramelech/MyXterm/commit/0201703)). Os motivos dessa escolha estão no [ADR-0004](https://github.com/adramelech/MyXterm/blob/main/docs/architecture/adr/ADR-0004-native-ssh-russh.md). Você o ativa com a caixa "Built-in SSH engine" em Advanced SSH no editor de sessões ([c206ae0](https://github.com/adramelech/MyXterm/commit/c206ae0)). Ele é o padrão no Windows, onde o OpenSSH que vem com o sistema não consegue compartilhar uma conexão entre painéis.

O que ele faz:

- **Verificação do known_hosts em cada salto** de uma cadeia de jump hosts: entradas simples e com hash, `[host]:port`, curingas e `@revoked`. Uma chave alterada, revogada ou ilegível bloqueia a conexão. As duas impressões digitais aparecem, o único botão é Disconnect, e nada é enviado àquele servidor.
- **Um gerenciador de autenticação** que tenta o agente, depois arquivos de chave, depois senha, depois keyboard-interactive, usando só os métodos que o servidor oferece. Cada pergunta é feita uma vez por salto, e uma senha errada nunca é reenviada sozinha.
- **Jump hosts** (cadeias ProxyJump), shell com PTY e redimensionamento, exec, SFTP e encaminhamentos locais.

As opções que ele ainda não suporta (X11, encaminhamento do agente e comando remoto) são recusadas no editor em vez de serem ignoradas em silêncio.

## Login dentro do painel

Com o motor integrado, cada pergunta aparece como um cartão dentro do painel que a fez, nunca como uma janela separada ([fef3cb5](https://github.com/adramelech/MyXterm/commit/fef3cb5), [c767083](https://github.com/adramelech/MyXterm/commit/c767083)). O painel mostra o andamento: conectando, verificando a chave de host, fazendo login, abrindo o shell.

O cartão da chave de host mostra a impressão digital e o salto a que ela pertence, com Trust and save, Trust once e Cancel. Em uma sessão de produção, ele não tem Enter como padrão. Os cartões de senha e frase secreta usam um campo mascarado que é apagado depois do uso. O texto de keyboard-interactive aparece marcado como "from the server, not verified".

Um cartão em uma aba de fundo espera ali e coloca um indicador na aba. Ele nunca tira o foco da aba em que você está digitando. Qualquer coisa digitada no terminal antes de o shell abrir é descartada, não enviada depois.

## Testes

O motor veio com 22 testes unitários, 17 testes contra um servidor SSH em processo e 9 testes contra servidores de teste em Docker. Entre eles estão arquivos known_hosts lidos e gravados pelo OpenSSH nas duas direções. Os resultados contra servidores públicos ganham uma publicação própria mais adiante.

Em 28 de novembro de 2026, o motor integrado está marcado como parcial em [features.toml](https://github.com/adramelech/MyXterm/blob/main/docs/features.toml) (SSH-001, SSH-013). Reconexão automática e chaves de host baseadas em certificado ainda não existem.
