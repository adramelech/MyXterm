---
title: MyXterm no es un emulador de terminal: es un gestor de conexiones
slug: not-a-terminal-a-connection-manager
publish: 2026-12-05
kind: announcement
summary: Ghostty, iTerm2 y tmux mejoran la shell de tu propio ordenador. MyXterm, como MobaXterm, gestiona tus conexiones a muchos otros equipos.
source: 02d47fc2bb29
---

Quien oye hablar de MyXterm por primera vez suele preguntar cómo se compara con Ghostty, iTerm2, WezTerm, Windows Terminal o tmux. La respuesta corta: son buenas herramientas, pero resuelven otro problema. MyXterm pertenece a otra categoría, la de MobaXterm, SecureCRT y Royal TS.

## Un emulador de terminal

Un emulador de terminal dibuja una shell en tu propio ordenador. Ghostty, iTerm2, Alacritty, WezTerm y Windows Terminal compiten en velocidad, fuentes, colores y manejo del teclado. Para llegar a un servidor, escribes en él `ssh user@host`, como cualquier otro comando. El terminal no sabe que ese servidor existe, cómo se llama, qué clave necesita ni que en él corre producción.

## Un multiplexor

tmux y GNU Screen dividen un terminal en ventanas y paneles y mantienen la shell en marcha cuando te desconectas. Normalmente se ejecutan en el propio servidor. También funcionan bien dentro de MyXterm: abre una pestaña SSH y arranca tmux, como harías en cualquier otro sitio.

## Un gestor de conexiones

Un gestor de conexiones parte del otro extremo: la lista de máquinas que administras. Eso son MobaXterm, SecureCRT y Royal TS, y eso es MyXterm. En MyXterm tienes:

- **Sesiones guardadas.** Los hosts viven en un árbol con carpetas y en una página Hosts con búsqueda, sean diez o diez mil. Cada uno conserva su protocolo, puerto, usuario, clave y opciones.
- **Muchos protocolos en una sola ventana.** Terminales SSH, Telnet y serie, escritorios RDP y VNC, todo en pestañas.
- **Los archivos junto a la shell.** Un panel SFTP se abre al lado del terminal SSH, ligado al mismo host y usuario.
- **Túneles y jump hosts.** El reenvío de puertos y los proxies se configuran una sola vez por sesión.
- **Credenciales a buen recaudo.** Las contraseñas guardadas se quedan en el almacén de claves del sistema (Keychain, Credential Manager o Secret Service), nunca en un archivo de texto plano.
- **El host correcto, siempre a la vista.** Cada pestaña remota lleva una franja con el nombre del host que no se puede ocultar. Una sesión puede marcarse como PROD: sus pestañas también quedan marcadas, y las acciones arriesgadas, como pegar con el ratón, se desactivan o piden confirmación.

Un emulador de terminal mejora tu shell local. Un gestor de conexiones te ayuda a trabajar en muchos otros equipos sin confundirlos. Los ingenieros de redes, de seguridad y de operaciones pasan la mayor parte del día en el segundo tipo de herramienta.

MyXterm es gratuito y de código abierto para macOS, Windows y Linux, sin edición de pago. Si vienes de MobaXterm, la [página comparativa](/mobaxterm-alternative) muestra qué es igual y qué falta todavía. Las versiones están en la [página de descarga](/download).

## Novedades

Nada en esta entrada: explica qué es MyXterm.

## Corregido

Nada en esta entrada.

## Sin probar

Esta entrada no trae nada nuevo en la aplicación.

¿Preguntas o ideas? Abre una conversación en [GitHub Discussions](https://github.com/adramelech/MyXterm/discussions) o informa de un fallo en [GitHub Issues](https://github.com/adramelech/MyXterm/issues): puedes contar con una respuesta y una corrección en unas horas o pocos días.
