---
title: Em breve no MyXterm: RDP para Windows Server 2012 R2 e SSH só para arquivos
slug: rdp-old-windows-files-only-ssh
publish: 2026-12-30
kind: announcement
summary: Integrado depois do MyXterm 1.0.1: Área de Trabalho Remota em servidores Windows antigos, sessões SSH só para arquivos e troca de certificado.
source: a622c86232ef
---

Três dias depois do [MyXterm 1.0.1](/news/myxterm-1-0-1), a lista da próxima versão cresceu. Boa parte foi escrita por @bolausson. Nada disso está ainda em uma versão publicada: a 1.0.1 continua sendo a mais recente, e a última compilação de prévia, de 28 de dezembro, é anterior a estas mudanças.

## Adicionado

- **Sessões SSH que abrem só os arquivos** ([#516](https://github.com/adramelech/MyXterm/pull/516)). Algumas contas podem transferir arquivos, mas não recebem um terminal. O MyXterm pedia primeiro um terminal, e a sessão terminava com erro. Agora “Abrir como: Somente arquivos”, no editor de sessões, abre direto os dois painéis de arquivos. Quando um servidor fecha o terminal na hora, a aba oferece abrir os arquivos.
- **Substituir um certificado que mudou** ([#530](https://github.com/adramelech/MyXterm/pull/530)). O Windows renova seu certificado da Área de Trabalho Remota mais ou menos a cada seis meses. O MyXterm então para, como deve, mas era preciso editar um arquivo para continuar. Agora o aviso tem “Substituir certificado…”: ele mostra as duas impressões digitais e pergunta mais uma vez. Em um host PROD, você digita o final da nova impressão digital. Vale para RDP, RD Gateway, FTPS e S3.
- **Mais espaço na janela**, por @bolausson. A lista de sessões e o painel de arquivos têm uma alça para ocultá-los ou mudar a largura ([#522](https://github.com/adramelech/MyXterm/pull/522)), a lista de transferências tem altura própria ([#531](https://github.com/adramelech/MyXterm/pull/531)), e uma lista de sessões compacta mostra mais linhas ([#533](https://github.com/adramelech/MyXterm/pull/533)).
- **Menos procura**, por @bolausson. A pasta e o login salvo de uma sessão vêm de uma lista com busca ([#518](https://github.com/adramelech/MyXterm/pull/518)), e um submenu reúne todas as importações ([#519](https://github.com/adramelech/MyXterm/pull/519)).
- **Copiar o texto das mensagens**, por @bolausson: um erro ou uma impressão digital, direto do aviso ([#532](https://github.com/adramelech/MyXterm/pull/532)).

## Corrigido

- **Área de Trabalho Remota para Windows Server 2012 R2 e 2008 R2** ([#534](https://github.com/adramelech/MyXterm/pull/534)). Com o certificado que o próprio Windows cria, esses servidores oferecem só cifras antigas, e a conexão terminava durante a negociação TLS. O MyXterm agora oferece uma delas como última opção, então servidores mais novos continuam usando as melhores. A aba mostra “Cifra antiga” nesse caso. O Windows Server 2008 R2 também precisa da atualização KB3080079 da Microsoft.
- **Fechar uma aba podia interromper uma cópia** ([#527](https://github.com/adramelech/MyXterm/pull/527)), por @bolausson. Se o shell tivesse terminado enquanto arquivos ainda eram copiados, a aba fechava sem perguntar. Agora ela pergunta.
- **Cores legíveis** ([#530](https://github.com/adramelech/MyXterm/pull/530)). O texto sobre fundo colorido, como no Midnight Commander ou no htop, é legível em todos os esquemas de cores.

## Ainda não testado

- A correção de RDP foi testada com um Windows Server 2022 limitado às cifras do 2012 R2, não com um 2012 R2 ou 2008 R2 de verdade.
- A substituição de certificado foi testada à mão com FTPS e Área de Trabalho Remota, não com RD Gateway nem S3.
- A altura das transferências, a lista compacta, a cópia de mensagens e a pergunta ao fechar foram testadas à mão só no Windows 11.

## Até a próxima versão

Se um servidor Windows antigo fecha a conexão hoje, clique em “Abrir no cliente do sistema” na aba da Área de Trabalho Remota: quem conecta então é o programa do seu sistema. Se um certificado mudou, compare primeiro a impressão digital. O aviso informa a linha a remover de `cert_pins.txt`.

A Área de Trabalho Remota no MyXterm é novidade para você? Leia sobre [RDP no Mac](/articles/free-rdp-client-mac) ou [por um RD Gateway](/articles/rd-gateway-client-mac-windows-linux). Para arquivos, veja [SFTP ao lado do terminal](/articles/sftp-side-panel-ssh-terminal).

Você ainda usa um Windows Server 2012 R2 de verdade? Conte como foi em [GitHub Discussions](https://github.com/adramelech/MyXterm/discussions) ou [abra uma issue](https://github.com/adramelech/MyXterm/issues). Normalmente corrigimos em horas ou dias.
