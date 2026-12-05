---
title: Desde o RC1: rótulos de ambiente próprios, troca de senha e mais correções
slug: since-rc1-labels-and-password-changes
publish: 2026-12-03
kind: announcement
summary: Rótulos de ambiente próprios, Change e Forget para senhas salvas, proteção de colagem mais rígida em PROD e correções no RDP. Já nas prévias; depois no RC2.
source: e790c9a5a601
---

Tudo o que segue foi mesclado no branch principal em 3 de dezembro de 2026, depois que o [RC1](/news/release-candidate-1) foi gerado. Está no build de prévia mais recente, [preview-1843de1](https://github.com/adramelech/MyXterm/releases/tag/preview-1843de1), e vai estar no RC2. O RC2 está sendo preparado e ainda não foi lançado. Dois itens foram pedidos no [GitHub Discussions](https://github.com/adramelech/MyXterm/discussions); obrigado.

## Novidades

- **Os seus próprios rótulos de ambiente** ([#105](https://github.com/adramelech/MyXterm/pull/105), pedido no [#86](https://github.com/adramelech/MyXterm/discussions/86)). **Settings → Hosts → Environment labels** adiciona rótulos como DEV, QA ou o nome de um cliente, cada um com uma cor e uma opção **production-like** («tipo produção»). Um rótulo tipo produção recebe todas as proteções de PROD: a proteção de colagem, nada de reconexão automática, a faixa de PROD. O próprio PROD continua embutido. Se o arquivo de rótulos não puder ser lido, todo rótulo próprio conta como tipo produção até que possa, e um aviso diz isso.
- **Trocar e esquecer uma senha salva** ([#101](https://github.com/adramelech/MyXterm/pull/101), pedido no [#87](https://github.com/adramelech/MyXterm/discussions/87)). No editor de sessões, em **Sign in with**: **Change password…** abre dois campos mascarados, e **Forget password** exige dois cliques e apaga a senha do chaveiro do sistema. A janela Credentials dá os mesmos nomes aos seus botões.
- **Option as Meta** no macOS (a tecla Option esquerda, a direita ou as duas) e **Alt as Meta** no Windows e no Linux, desativados por padrão ([#106](https://github.com/adramelech/MyXterm/pull/106)).
- **Move Tab Left** e **Move Tab Right** no menu Window do macOS ([#106](https://github.com/adramelech/MyXterm/pull/106)).

## Corrigido

- **Remember this password depois de um erro de digitação.** Se você marcava a opção, digitava uma senha errada e depois a certa, nada era salvo. Agora a marcação continua na segunda tentativa ([#101](https://github.com/adramelech/MyXterm/pull/101)).
- **Proteção de colagem em PROD.** Um único comando terminado em quebra de linha ia direto para uma sessão PROD e rodava lá. Agora o PROD pergunta antes de qualquer colagem com quebra de linha, seja qual for o tipo da quebra ([#102](https://github.com/adramelech/MyXterm/pull/102)).
- **RDP depois de um redimensionamento.** Uma área de trabalho xrdp podia ficar preta depois que a aba era redimensionada ([#97](https://github.com/adramelech/MyXterm/pull/97)).
- **Arquivos grandes pela área de transferência do RDP.** Um arquivo de 16 MB nunca chegava, e nenhum erro aparecia. Agora arquivos grandes chegam, a aba mostra o progresso e, se algo falhar, o aviso diz qual arquivo e por quê ([#103](https://github.com/adramelech/MyXterm/pull/103)).
- **Nomes de usuário RDP com espaços** ou letras não latinas, como uma conta do Windows "John Smith", eram recusados ([#117](https://github.com/adramelech/MyXterm/pull/117)).
- **Shift+F10** agora chega ao programa do terminal; **Cmd-clique** em um endereço web simples pergunta antes de abrir; um filtro que deixa um só host salvo o abre com **Enter**, a menos que seja PROD; fechar um shell local ocioso não pede mais confirmação ([#106](https://github.com/adramelech/MyXterm/pull/106)).
- A janela About mostra o novo ícone Trail ([#110](https://github.com/adramelech/MyXterm/pull/110)).

## Ainda não testado

Estes itens foram verificados por testes automatizados, não à mão no app em execução:

- a página de configuração de rótulos na tela, nos temas escuro, claro e de alto contraste;
- Change e Forget, e a sequência do Remember depois de um erro de digitação, em qualquer um dos dois motores SSH;
- a proteção de colagem em uma sessão PROD real, e no Windows e no Linux;
- a cópia de arquivos grandes com um servidor Windows (a correção do redimensionamento no xrdp foi testada com um xrdp real no CI);
- Option as Meta em um teclado real, e nomes de usuário RDP com espaços no cliente do próprio Windows e no Remmina.

Testou a prévia? Conte para nós o que funciona e o que não funciona no [GitHub Discussions](https://github.com/adramelech/MyXterm/discussions).
