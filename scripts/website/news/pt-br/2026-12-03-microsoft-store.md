---
title: O MyXterm agora está na Microsoft Store
slug: microsoft-store
publish: 2026-12-03
kind: announcement
summary: O MyXterm está na Microsoft Store. A Microsoft assina essa versão, então o Windows não mostra o aviso do SmartScreen, e a Store a mantém atualizada.
source: dd15bca6e368
---

O MyXterm passou pela revisão da Microsoft e agora está na Microsoft Store: [apps.microsoft.com/detail/9P17PJMVCL8P](https://apps.microsoft.com/detail/9P17PJMVCL8P). É o mesmo app grátis, sem conta e sem telemetria, e a Store não cobra nada por ele.

## O que há de novo

### Instale pela Store

Abra a [página na Store](https://apps.microsoft.com/detail/9P17PJMVCL8P) e clique em **Obter** ou **Instalar**. Ou, em um terminal:

```
winget install --id 9P17PJMVCL8P --source msstore
```

Depois da instalação, o MyXterm aparece no menu Iniciar, e o comando `myxterm` funciona em qualquer terminal.

### Sem aviso do SmartScreen

Até agora, quem usa Windows baixava um .msi ou .zip não assinado do GitHub, e o Microsoft Defender SmartScreen muitas vezes respondia com «O Windows protegeu o computador». A versão da Store é assinada pela Microsoft na publicação, então o Windows a instala e abre sem esse aviso. Nosso artigo [O MyXterm é seguro para instalar?](/articles/is-myxterm-safe-to-install) explica por quê.

### Atualizações pela Store

A Store instala as novas versões sozinha. Por isso, a verificação de atualizações própria do MyXterm fica desativada na versão da Store; nada mais muda.

## O que continua igual

- O .msi e o .zip da [página de download para Windows](/download-windows) continuam lá, para máquinas sem a Store, para uso portátil e para empresas que fazem a implantação do próprio jeito. Eles ainda não são assinados, então o SmartScreen ainda pode avisar sobre eles; confira com o `SHA256SUMS`.

## Ainda não testado

- A versão da Store precisa do Windows 10 de 64 bits, versão 2004 ou posterior, ou do Windows 11. Não testamos em todas as edições do Windows, e nada no Windows on Arm.
- A migração do .msi para a versão da Store na mesma máquina ainda não foi testada à mão. Se algo se perder ou aparecer duplicado, conte para nós.

Instalou? Conte como foi no [GitHub Discussions](https://github.com/adramelech/MyXterm/discussions).
