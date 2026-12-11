---
title: MyXterm 0.1.2: el ratón en mc y vim, hosts de salto conservados
slug: myxterm-0-1-2-mouse-and-jump-hosts
publish: 2026-12-15
kind: announcement
summary: MyXterm 0.1.2 lleva el ratón a mc, htop, vim y tmux, conserva los hosts de salto de ~/.ssh/config y corrige lo que comunicaron los usuarios tras la 0.1.0.
source: 22d9d8d9547b
---

[MyXterm v0.1.2](https://github.com/adramelech/MyXterm/releases/tag/v0.1.2) está publicado en GitHub. Corrige lo que comunicaron los usuarios tras la [0.1.1](/news/myxterm-0-1-1-terminal-scrollbar). Gracias a todos los que escribieron, y al usuario que envió una corrección para [#196](https://github.com/adramelech/MyXterm/issues/196) con sus pruebas.

## Novedades

- **El ratón en los programas de terminal.** Midnight Commander, htop, vim con `mouse=a` y tmux ahora reciben clics, arrastres y la rueda cuando piden el ratón ([#220](https://github.com/adramelech/MyXterm/issues/220)). Mantenga pulsada **Shift** para seleccionar texto o recorrer hacia atrás como antes.
- **La ventana recuerda su tamaño y su posición**, y vuelve maximizada o a pantalla completa si lo estaba ([#212](https://github.com/adramelech/MyXterm/issues/212)).
- **Sesiones RDP y VNC en la importación de MobaXterm**, con host, puerto, nombre de usuario (RDP), carpeta y comentario. Las sesiones detrás de una pasarela SSH o de una RD Gateway se omiten con el motivo. Las contraseñas siguen sin importarse nunca.

## Corregido

- Los hosts de `~/.ssh/config` evitaban su host de salto cuando se fijaba con `ProxyCommand`, en un bloque con comodín como `Host *.lab` o en un bloque `Match` ([#205](https://github.com/adramelech/MyXterm/issues/205)). Ahora cada host se resuelve como lo resuelve `ssh`. Un host cuya ruta MyXterm no puede asegurar no se importa, y un aviso lo nombra.
- El panel Files no seguía la carpeta del terminal cuando el shell no la comunica con OSC 7, como ocurre con bash de serie ([#207](https://github.com/adramelech/MyXterm/issues/207)). En los servidores Linux ahora pregunta al servidor por un canal propio cuando se pulsa Enter; no se escribe nada en su terminal.
- Las sesiones de MobaXterm con una credencial guardada se importaban con el nombre de usuario `[admin]`; ahora es `admin`.
- Un inicio de sesión rechazado ahora nombra los métodos que ofreció el servidor ([#208](https://github.com/adramelech/MyXterm/issues/208)); el fallo comunicado allí todavía se está investigando.
- Settings y las demás páginas de herramientas se desplazan cuando son más altas que la ventana ([#175](https://github.com/adramelech/MyXterm/issues/175), [#203](https://github.com/adramelech/MyXterm/issues/203)).
- En pantallas pequeñas o escaladas, la barra de título de la primera ventana quedaba por encima de la pantalla ([#221](https://github.com/adramelech/MyXterm/issues/221)). Ahora la ventana cabe.
- Parte del texto de la página Tunnels era negro en los temas Dark y High contrast ([#219](https://github.com/adramelech/MyXterm/issues/219)).
- Una pestaña SSH con el OpenSSH del sistema podía terminar con «too long for Unix domain socket» ([#196](https://github.com/adramelech/MyXterm/issues/196)).
- RDP a un Windows Server con licencias de Escritorio remoto fallaba con «invalid securityHeaderFlags» ([#199](https://github.com/adramelech/MyXterm/pull/199)).
- El paquete de Microsoft Store ahora sigue la política de virtualización de la Store ([#209](https://github.com/adramelech/MyXterm/pull/209)), así que necesita Windows 11. En Windows 10, use el paquete .msi, zip o winget.

<!-- TODO-217: keep only if fix/serial-windows-overlapped is merged before the tag; then replace this comment with a Fixed line from its CHANGELOG entry, otherwise delete it. -->

Las [notas de la versión](/docs/changelog#v0.1.2) recogen todas las entradas, incluida una actualización de seguridad del código de firma P-521.

## Aún sin probar

- El ratón en los programas de terminal, la importación de MobaXterm, las reglas de `~/.ssh/config`, la corrección del socket, el ajuste a pantallas pequeñas y el desplazamiento de Settings en Windows: solo pruebas automáticas.
- El tamaño y la posición de la ventana: comprobados a mano en macOS con una sola pantalla.
- Follow terminal folder: comprobado a mano con un servidor Linux, no en Check Point ni desde Windows.
- Los colores de Tunnels: comprobados a mano en macOS, no en Linux.
- RDP con licencias de Escritorio remoto: todavía no se ha probado con un servidor así; «Open in system client» es la solución provisional.
- El paquete de la Store: todavía no se ha instalado desde la Store.

<!-- QA: fill from Dot B27 results -->

## Actualización

Descargue la 0.1.2 desde la [página de descarga](/download). Compruebe cada descarga con `SHA256SUMS` ([cómo](/articles/is-myxterm-safe-to-install)).

¿Algo sigue mal o falta? Abra un debate en [GitHub Discussions](https://github.com/adramelech/MyXterm/discussions) o [abra una incidencia](https://github.com/adramelech/MyXterm/issues). Solemos responder en cuestión de horas, como mucho en unos días.
