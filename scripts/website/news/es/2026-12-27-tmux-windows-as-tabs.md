---
title: Ventanas de tmux como pestañas en MyXterm 1.0
slug: tmux-windows-as-tabs
publish: 2026-12-27
kind: announcement
summary: MyXterm 1.0 abre cada ventana de una sesión de tmux en su propia pestaña, con desplazamiento normal y sin tecla de prefijo, en macOS, Windows y Linux.
source: 148b40887808
---

tmux mantiene los programas en marcha en un servidor cuando se cae la conexión. En [MyXterm 1.0.0](/docs/changelog#v1.0.0), cada ventana de una sesión de tmux puede abrirse como **una pestaña propia**, y sus paneles son la división de esa pestaña. Desplazarse, buscar y copiar funciona como en cualquier otra pestaña, sin la tecla de prefijo. Funciona en macOS, Windows y Linux, y es gratis, como todo en MyXterm.

![Las ventanas de una sesión de tmux en pestañas de MyXterm, con los paneles de la que está delante como división.](/assets/shots1120/v1-tmux-tabs-dark.png)

## Abrir una sesión

Con una pestaña SSH delante, escriba «tmux» en el cuadro de búsqueda y elija **Sesiones de tmux de este host…**. Cada sesión está dos veces en la lista:

- Su **nombre** abre una pestaña con tmux tal como se conoce, con su línea de estado y sus propias teclas.
- **Cada ventana en una pestaña** abre una pestaña por ventana.

Las últimas filas inician una sesión nueva. Todo va por la conexión que ya existe.

![Las sesiones de tmux de un host en MyXterm: cada una se abre en una pestaña, o con cada ventana como pestaña.](/assets/shots1120/v1-tmux-list-dark.png)

## Los cambios van en ambos sentidos

- Al dividir una pestaña, tmux divide el panel. Al duplicar una pestaña, tmux abre una ventana. Al cambiar el nombre de una pestaña, la ventana lleva el nombre nuevo.
- Arrastre la línea entre dos paneles, o haga doble clic en ella para igualar los tamaños. **Cambiar la disposición de la división** y la ampliación también funcionan.
- Una ventana que abre un compañero o un programa pasa a ser una pestaña detrás de las demás. Nunca le quita el teclado.
- Cada panel tiene una barra con el nombre del host. En un host marcado PROD, todos los paneles son PROD.

## Nada termina por accidente

Cerrar una pestaña solo la aparta: la ventana y sus programas siguen en el servidor. MyXterm pregunta antes de terminar un panel o una ventana. Cuando se cae la conexión, pulse **Reconectar** en una pestaña, y vuelven todas las pestañas de la sesión, con lo que ocurrió entretanto.

## La parte de tmux que lo hace posible

tmux tiene un modo de control, `tmux -CC`, para programas que muestran sus ventanas a su manera. iTerm2 lo usa en macOS. MyXterm lo usa en macOS, Windows y Linux, y lo inicia por usted.

## Qué necesita, y sus límites

- tmux 3.2 o posterior en el host, y el motor SSH propio de MyXterm. macOS y Linux empiezan con el OpenSSH del sistema: cámbielo en Editar sesión, SSH avanzado.
- Las teclas del propio tmux no hacen nada en estas pestañas, y no hay línea de estado. Si las quiere, abra la sesión por su nombre.
- Se abren como pestañas 40 ventanas como máximo, con 32 paneles como máximo cada una. MyXterm no reconecta estas pestañas por sí solo.
- Lo probamos a mano desde macOS y Windows 11 con tmux 3.2a, y desde Linux con 3.2a y 3.8, no en una línea lenta.

[Paso a paso, con una tabla de qué hace qué en tmux](/articles/tmux-windows-as-tabs).

MyXterm 1.0.0 está en la [página de descargas](/download). ¿Su tmux se comporta de otra forma? Escriba en [GitHub Discussions](https://github.com/adramelech/MyXterm/discussions) o [abra un issue](https://github.com/adramelech/MyXterm/issues) con la versión de tmux. Solemos corregir en horas o días.
