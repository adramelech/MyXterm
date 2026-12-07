---
title: MyXterm 0.1.1: una barra de desplazamiento para el terminal
slug: myxterm-0-1-1-terminal-scrollbar
publish: 2026-12-07
kind: announcement
summary: MyXterm 0.1.1 da al terminal una barra de desplazamiento y desplazamiento por páginas con Shift+PgUp / Shift+PgDn, tras el aviso de un usuario.
source: 356fec8ec573
---

[MyXterm v0.1.1](https://github.com/adramelech/MyXterm/releases/tag/v0.1.1) está publicado en GitHub. Es una actualización pequeña de [0.1.0](/news/myxterm-0-1-0): el terminal ahora tiene una barra de desplazamiento, una pestaña nueva en Windows ya no empieza con un historial en blanco, y el control deslizante de la barra sigue un arrastre mantenido. Gracias al usuario que [comunicó la barra que faltaba en la incidencia #175](https://github.com/adramelech/MyXterm/issues/175): cuando la salida pasaba de una pantalla, nada mostraba dónde estaba y no había nada que arrastrar.

## Novedades

- **Una barra de desplazamiento en el borde derecho del terminal.** Es una superposición fina dibujada sobre la salida, así que el terminal conserva su tamaño y sus columnas. Aparece mientras se desplaza, mientras la vista está desplazada hacia atrás y cuando se apunta a ella, y se oculta de nuevo tras aproximadamente un segundo.
- **Arrastre la barra** para recorrer el historial de desplazamiento, o **haga clic en su carril** para avanzar una página.
- **Shift+PgUp y Shift+PgDn** recorren el historial de desplazamiento de página en página en todos los sistemas operativos. En programas de pantalla completa como vim, less y htop, las teclas llegan al programa y no se dibuja ninguna barra. Shift+Inicio y Shift+Fin no están asignadas a propósito, porque el editor de línea de PowerShell las usa.
- **El paquete para Mac con Intel** ahora lo genera el propio flujo de trabajo de publicación, junto al de Apple silicon. La versión 0.1.0 ya lo tenía, añadido tras su etiqueta a partir de las mismas fuentes.

## Corregido

- La salida más larga que una pantalla no tenía barra de desplazamiento ni forma de volver atrás con el teclado ([#175](https://github.com/adramelech/MyXterm/issues/175)).
- Una pestaña local nueva en Windows mostraba una barra de desplazamiento de altura completa antes de ejecutar nada, porque el terminal conservaba una fila en blanco en su historial cuando la consola borraba su pantalla vacía al arrancar. Un historial de solo filas en blanco que ningún programa escribió ahora se descarta, así que una pestaña recién abierta no tiene historial en ningún sistema (BUG-093).
- Arrastrar el control deslizante de la barra de desplazamiento no hacía nada cuando los movimientos del puntero se notificaban sin el botón pulsado (entradas de sesiones de escritorio remoto y herramientas de automatización), porque el primer movimiento así terminaba el arrastre. Ahora el control deslizante sigue al puntero hasta que se suelta el botón (BUG-094).

Nada más ha cambiado para los usuarios: los otros commits desde 0.1.0 son pruebas, CI y el sitio web. Las [notas de la versión](/docs/changelog#v0.1.1) incluyen la entrada, y las [limitaciones conocidas de 0.1.0](/docs/changelog#v0.1.0-limitations) siguen vigentes.

## Sin probar todavía

- La barra de desplazamiento y Shift+PgUp / Shift+PgDn en cada sistema a mano. Hasta ahora solo las cubren pruebas automáticas.
- El arrastre del control deslizante en cualquier sistema a mano. Está cubierto por pruebas automáticas.
- La corrección de la pestaña nueva a mano en Windows. Está cubierta por pruebas automáticas, incluida una consola real de Windows en CI.
- El paquete para Mac con Intel en un Mac con Intel. Solo se ha iniciado en CI.

## Actualizar

Descargue 0.1.1 desde la [página de descarga](/download). Es gratuito y de código abierto, sin cuenta y sin telemetría. Compruebe cada descarga con `SHA256SUMS` ([cómo](/articles/is-myxterm-safe-to-install)).

¿Echa algo en falta en el terminal? Inicie un debate en [GitHub Discussions](https://github.com/adramelech/MyXterm/discussions) o [abra una incidencia](https://github.com/adramelech/MyXterm/issues). Solemos responder en unas horas y, como mucho, en unos pocos días, y una corrección como esta puede llegar el mismo día. Lo que viene después está en la [hoja de ruta](/roadmap): una pestaña VNC integrada está prevista para la próxima versión.
