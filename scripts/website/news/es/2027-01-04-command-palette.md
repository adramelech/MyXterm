---
title: Una sola caja para hosts y comandos
slug: command-palette
publish: 2027-01-04
summary: La paleta de comandos con Cmd+K / Ctrl+Shift+K: pestañas abiertas, hosts recientes, todos los comandos y user@host para conectar, sin preseleccionar producción.
image: assets/crops/palette-detail.png
image_alt: Paleta de comandos con resultados de búsqueda de «web-eu» y la indicación Connect to PROD.
image_full: assets/shots1120/palette-dark.png
image_caption: La paleta de comandos con una búsqueda de «web-eu». Datos de demostración ficticios.
source: dd9665aefb00
---

Si hay que aprender un solo atajo de MyXterm, que sea ⌘K en macOS o Ctrl+Shift+K en Windows y Linux. Abre una caja que encuentra hosts y comandos y puede conectar con un destino que se escriba.

## Cómo se llegó aquí

La paleta llegó el 27 de noviembre de 2026 como una lista difusa sobre todos los comandos y todos los hosts guardados o de `~/.ssh/config` ([3a08ab2](https://github.com/adramelech/MyXterm/commit/3a08ab2)). Desde el principio, el menú principal y la paleta se construyen a partir de una única lista de comandos, y una prueba unitaria comprueba que los identificadores de comando son únicos y que ningún atajo con ⌘ se cuela en Windows o Linux.

El 28 de noviembre pasó a ser también la única caja para conectar ([e1a3236](https://github.com/adramelech/MyXterm/commit/e1a3236)). Se eliminó el campo de conexión rápida aparte, y una prueba comprueba que la paleta conecta todo lo que conectaba ese campo: `user@host`, `ssh -p 2222 user@host`, URL `ssh://` y `ssh host`. ⌘Enter sobre un destino escrito lo guarda antes como sesión. Un destino que no se puede interpretar explica el motivo en la lista. ⌘O y ⌘⇧P siguen abriendo la misma caja.

## Qué muestra la caja vacía

Una consulta vacía no vuelca todo el inventario ([326babf](https://github.com/adramelech/MyXterm/commit/326babf)). Muestra, en este orden:

1. pestañas abiertas, las más recientes primero (hasta cinco, sin la actual);
2. hosts recientes (hasta cinco, o los favoritos si todavía no hay historial);
3. seis comandos habituales.

La fila de un host ya abierto dice «open» y cambia a su pestaña en lugar de abrir una segunda conexión.

## Reglas de producción

Si la primera fila es un host guardado, no hay nada seleccionado al abrir la caja. Un Enter justo después de ⌘K nunca puede conectar a ningún sitio ([b5bf93a](https://github.com/adramelech/MyXterm/commit/b5bf93a)). Una pestaña, un comando o un `user@host` escrito en primer lugar sí pueden preseleccionarse, porque ninguno abre por sorpresa una sesión de producción guardada. Cuando la fila resaltada es un host de producción, el pie dice **↩ Connect to PROD** en rojo.

Los comandos que no pueden actuar en el contexto actual se ocultan en lugar de fallar. «Reconnect this tab», por ejemplo, se oculta donde no hay nada que reconectar. Los atajos se muestran como teclas, y el pie cuenta las coincidencias («N of M»).

Por el camino se corrigió un fallo: la paleta podía quedarse en pantalla sin foco del teclado después de que se abriera una pestaña detrás. Ahora se cierra correctamente.

## Estado

A 28 de noviembre de 2026, la caja de comandos completa de [features.toml](https://github.com/adramelech/MyXterm/blob/main/docs/features.toml) (APP-004) sigue marcada como prevista; su lista de aceptación va más allá de lo que se describe aquí. Lo que describe esta publicación está hoy en la aplicación.
