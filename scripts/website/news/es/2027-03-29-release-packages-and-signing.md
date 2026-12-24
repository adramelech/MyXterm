---
title: Paquetes de versión para cada sistema operativo y cuáles están firmados
slug: release-packages-and-signing
publish: 2027-03-29
summary: Una ejecución genera paquetes para macOS, Windows y Linux. La aplicación para Mac está firmada y notarizada; Windows y Linux, aún no. Qué implica y el plan.
source: 0a95ac7cd203
---

Desde el 28 de noviembre de 2026 el workflow de versiones de MyXterm genera paquetes instalables de verdad, no solo archivos zip ([503740a](https://github.com/adramelech/MyXterm/commit/503740a)). De él salió la primera versión candidata, [v0.1.0-rc.1](https://github.com/adramelech/MyXterm/releases/tag/v0.1.0-rc.1), el 3 de diciembre de 2026. Esta publicación describe el estado de ese día.

## Qué se genera

En una sola ejecución de `release-build.yml`, con el perfil `release` y optimización completa en el enlazado:

| Sistema | Archivos |
|---|---|
| Linux x86_64 | `.tar.gz`, `.deb`, `.rpm`, AppImage |
| macOS Apple silicon | `.zip` y `.dmg` (MyXterm.app con un enlace a Aplicaciones) |
| Windows x86_64 | `.zip`, `.msi` (instalación para todo el equipo con una entrada en el menú Inicio) y un `.msix` para la Microsoft Store |

Un único archivo `SHA256SUMS` cubre todos. En Linux hay una entrada de escritorio y metadatos AppStream, y la ventana informa del id `org.myxterm.MyXterm` para que los docks la agrupen con su lanzador ([d2ab4b7](https://github.com/adramelech/MyXterm/commit/d2ab4b7)). Las herramientas de empaquetado están fijadas a versiones exactas, y la herramienta de AppImage y su runtime se comprueban contra sumas SHA-256 registradas antes de usarse.

El workflow prueba lo que genera: los metadatos de los paquetes, el AppImage, el `.dmg` montado y la instalación, el arranque y la desinstalación del MSI. Desde el 3 de diciembre cada paquete de Linux también se arranca una vez, después de que los paquetes portables fallaran al arrancar en las pruebas de la versión candidata ([#107](https://github.com/adramelech/MyXterm/pull/107)).

Subir una etiqueta `v*` termina en una versión preliminar en **borrador** que sigue siendo privada hasta que se revisa y se publica a mano. Cada fusión en la rama principal genera además una versión preliminar, marcada como compilación de prueba.

## Qué está firmado

- **macOS: firmado y notarizado.** Desde la compilación 0bbbf8d del 3 de diciembre de 2026, la aplicación y el `.dmg` están firmados con el Developer ID del proyecto y notarizados por Apple, con el ticket grapado ([#98](https://github.com/adramelech/MyXterm/pull/98), [noticia](/news/mac-signed-and-notarized)). Un doble clic abre la aplicación.
- **Windows: todavía no.** SignPath Foundation, que firma proyectos de código abierto de forma gratuita, rechazó la solicitud del 28 de noviembre de 2026: el proyecto todavía no tenía suficiente visibilidad pública. Volveremos a solicitarlo. Mientras tanto, SmartScreen muestra «Editor desconocido». MyXterm está en [Microsoft Store](https://apps.microsoft.com/detail/9P17PJMVCL8P): Microsoft firma lo que distribuye la Store, así que una instalación desde la Store no muestra ningún aviso.
- **Linux: todavía no.** Los paquetes no están firmados con GPG. Más adelante es posible tener repositorios apt y dnf firmados y Flathub.
- **Avisos de actualización: firmados.** El archivo que lee la aplicación para saber de nuevas versiones, `latest.json`, está firmado con la clave de versiones del proyecto, y la aplicación comprueba esa firma ([#94](https://github.com/adramelech/MyXterm/pull/94)). RC1 es la primera versión que lo incluye.

El plan y su estado están en [SIGNING.md](https://github.com/adramelech/MyXterm/blob/main/docs/release/SIGNING.md).

## Hasta entonces

Hay que comprobar cada descarga con `SHA256SUMS`. En Windows, «Más información > Ejecutar de todas formas» es aceptable para un archivo cuya suma de comprobación se ha verificado. No hay que desactivar SmartScreen ni Gatekeeper para ejecutar MyXterm.
