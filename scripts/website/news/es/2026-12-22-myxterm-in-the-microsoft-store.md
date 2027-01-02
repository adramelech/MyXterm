---
title: MyXterm ya está en Microsoft Store
slug: myxterm-in-the-microsoft-store
publish: 2026-12-22
kind: announcement
summary: MyXterm ya está en Microsoft Store, gratis. Hoy tiene la 0.1.2; la 0.1.5 está en certificación y llegará como actualización.
source: 569b0ef6ef58
---

**Actualización, 1 de enero de 2027:** la Store ya tiene la versión 1.0.0.

MyXterm ya está en Microsoft Store: [consigue MyXterm en Microsoft Store](https://apps.microsoft.com/detail/9P17PJMVCL8P). Es gratis, igual que por cualquier otra vía, y lo publica Pavel Stegnii. Si prefieres instalar tus herramientas de Windows desde la Store, desde hoy puedes hacerlo. La versión de la Store necesita Windows 11; en Windows 10 usa el .zip o el .msi.

## Qué versión recibes hoy

La Store tiene ahora la **0.1.2**. Es el paquete de nuestro primer envío, que esperaba certificación desde el 12 de diciembre porque declara capacidades restringidas (restricted capabilities). No es la versión más reciente.

Enviamos la **0.1.5** el 22 de diciembre y ahora está en certificación. Cuando Microsoft la apruebe, la Store actualizará la aplicación sola y no tendrás que hacer nada. Suele tardar unos días, pero no podemos prometer una fecha. Si quieres la 0.1.5 ya, usa alguno de los otros paquetes de abajo.

## Qué cambia con la Store

- **Sin aviso de SmartScreen.** La versión de la Store está firmada por Microsoft, así que Windows no muestra el aviso de «Editor desconocido» que provocan nuestros archivos .zip y .msi sin firmar.
- **Las actualizaciones llegan desde la Store.** El actualizador integrado no se aplica a la versión de la Store; la Store la mantiene al día.
- **La misma aplicación, el mismo precio.** Es el mismo MyXterm gratuito. No hay edición de pago ni clave de licencia.

## Las otras formas de instalarlo siguen

No se quita nada. Puedes seguir usando:

- el .zip portátil, que guarda sus datos junto al programa y funciona desde una memoria USB;
- el instalador .msi;
- Scoop;
- Chocolatey, con `choco install myxterm`.

Los pasos de cada una están en la [página de descarga para Windows](/download-windows). Hay previsto un paquete de winget, pero todavía no está disponible. Los archivos de Windows que descargas directamente de nosotros siguen sin firma de código, así que SmartScreen avisa con ellos. Comprueba el SHA-256 de una descarga antes de ejecutarla.

## Cuéntanos

Si instalas MyXterm desde la Store, nos gustaría saber cómo te va, sobre todo si algo se comporta de forma distinta a como lo hacía con el .zip o el .msi que usabas antes. Abre una [discusión en GitHub](https://github.com/adramelech/MyXterm/discussions) o [crea una incidencia](https://github.com/adramelech/MyXterm/issues). Las correcciones suelen llegar en horas o días.
