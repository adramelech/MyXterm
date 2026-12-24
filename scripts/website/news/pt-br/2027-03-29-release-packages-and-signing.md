---
title: Pacotes de release para cada sistema, e quais são assinados
slug: release-packages-and-signing
publish: 2027-03-29
summary: Uma execução gera pacotes para macOS, Windows e Linux. O app para Mac é assinado e notarizado; Windows e Linux ainda não. O que isso significa e qual é o plano.
source: 0a95ac7cd203
---

Desde 28 de novembro de 2026, o workflow de release do MyXterm gera pacotes instaláveis de verdade, não só arquivos zip ([503740a](https://github.com/adramelech/MyXterm/commit/503740a)). O primeiro release candidate, [v0.1.0-rc.1](https://github.com/adramelech/MyXterm/releases/tag/v0.1.0-rc.1), saiu dele em 3 de dezembro de 2026. Esta publicação descreve o estado naquele dia.

## O que é gerado

A partir de uma execução do `release-build.yml`, usando o perfil `release` com otimização completa em tempo de linkagem:

| Sistema | Arquivos |
|---|---|
| Linux x86_64 | `.tar.gz`, `.deb`, `.rpm`, AppImage |
| macOS Apple silicon | `.zip` e `.dmg` (MyXterm.app com um atalho para Aplicativos) |
| Windows x86_64 | `.zip`, `.msi` (instalação para toda a máquina, com entrada no menu Iniciar) e um `.msix` para a Microsoft Store |

Um único arquivo `SHA256SUMS` cobre todos eles. No Linux há uma entrada de desktop e metadados AppStream, e a janela informa o id `org.myxterm.MyXterm` para que as docks a agrupem com o lançador ([d2ab4b7](https://github.com/adramelech/MyXterm/commit/d2ab4b7)). As ferramentas de empacotamento são fixadas em versões exatas, e a ferramenta do AppImage e o runtime dela são conferidos contra somas SHA-256 registradas antes do uso.

O workflow testa o que gera: os metadados dos pacotes, o AppImage, o `.dmg` montado, e a instalação, a execução e a desinstalação do MSI. Desde 3 de dezembro, cada pacote para Linux também é iniciado uma vez, depois que os pacotes portáteis fecharam com erro ao iniciar nos testes do release candidate ([#107](https://github.com/adramelech/MyXterm/pull/107)).

Enviar uma tag `v*` termina em um pre-release **rascunho**, que fica privado até ser revisado e publicado à mão. Cada merge no branch principal também gera um build de prévia, marcado como build de teste.

## O que é assinado

- **macOS: assinado e notarizado.** Desde o build 0bbbf8d, de 3 de dezembro de 2026, o app e o `.dmg` são assinados com o Developer ID do projeto e notarizados pela Apple, com o ticket grampeado ([#98](https://github.com/adramelech/MyXterm/pull/98), [notícia](/news/mac-signed-and-notarized)). Um clique duplo abre o app.
- **Windows: ainda não.** A SignPath Foundation, que assina projetos de código aberto de graça, recusou o pedido de 28 de novembro de 2026: o projeto ainda não tinha visibilidade pública suficiente. Vamos pedir de novo. Enquanto isso, o SmartScreen diz "Editor desconhecido". O MyXterm está na [Microsoft Store](https://apps.microsoft.com/detail/9P17PJMVCL8P): a Microsoft assina o que a Store distribui, então uma instalação pela Store não mostra aviso.
- **Linux: ainda não.** Os pacotes não são assinados com GPG. Repositórios apt e dnf assinados e o Flathub são possíveis mais adiante.
- **Avisos de atualização: assinados.** O arquivo que o app lê para saber de novas versões, `latest.json`, é assinado com a chave de release do projeto, e o app confere essa assinatura ([#94](https://github.com/adramelech/MyXterm/pull/94)). O RC1 é o primeiro release com isso.

O plano e o status dele estão em [SIGNING.md](https://github.com/adramelech/MyXterm/blob/main/docs/release/SIGNING.md).

## Até lá

Confira cada download com o `SHA256SUMS`. No Windows, "Mais informações > Executar assim mesmo" é aceitável para um arquivo cujo checksum você verificou. Não desligue o SmartScreen nem o Gatekeeper para rodar o MyXterm.
