---
title: MyXterm ya está en la Microsoft Store
slug: microsoft-store
publish: 2026-12-03
kind: announcement
summary: MyXterm está en la Microsoft Store. Microsoft firma esa versión, así que Windows no muestra el aviso de SmartScreen, y la Store la mantiene actualizada.
source: dd15bca6e368
---

MyXterm superó la revisión de Microsoft y ya está en la Microsoft Store: [apps.microsoft.com/detail/9P17PJMVCL8P](https://apps.microsoft.com/detail/9P17PJMVCL8P). Es la misma aplicación gratuita, sin cuenta y sin telemetría, y la Store no cobra nada por ella.

## Novedades

### Instalar desde la Store

Basta con abrir la [página en la Store](https://apps.microsoft.com/detail/9P17PJMVCL8P) y hacer clic en **Obtener** o **Instalar**. O, en un terminal:

```
winget install --id 9P17PJMVCL8P --source msstore
```

Tras la instalación, MyXterm aparece en el menú Inicio, y el comando `myxterm` funciona en cualquier terminal.

### Sin aviso de SmartScreen

Hasta ahora, en Windows se descargaba un .msi o un .zip sin firmar desde GitHub, y Microsoft Defender SmartScreen respondía a menudo con «Windows protegió su PC» (Windows protected your PC). La versión de la Store la firma Microsoft al publicarla, así que Windows la instala y la abre sin ese aviso. Nuestro artículo [¿Es seguro instalar MyXterm?](/articles/is-myxterm-safe-to-install) explica por qué.

### Actualizaciones a través de la Store

La Store instala las versiones nuevas por sí sola. Por eso, la comprobación de actualizaciones propia de MyXterm queda desactivada en la versión de la Store; nada más cambia.

## Lo que no cambia

- El .msi y el .zip de la [página de descarga para Windows](/download-windows) siguen ahí, para equipos sin la Store, para uso portable y para las empresas que despliegan a su manera. Todavía no están firmados, así que SmartScreen puede seguir avisando con ellos; conviene comprobarlos con `SHA256SUMS`.

## Sin probar todavía

- La versión de la Store necesita Windows 10 de 64 bits, versión 2004 o posterior, o Windows 11. No la hemos probado en todas las ediciones de Windows, y en Windows on Arm no la hemos probado en absoluto.
- El paso del .msi a la versión de la Store en el mismo equipo todavía no se ha probado a mano. Si algo se pierde o aparece duplicado, cuéntenoslo.

¿Ya lo ha instalado? Cuéntenos cómo fue en [GitHub Discussions](https://github.com/adramelech/MyXterm/discussions).
