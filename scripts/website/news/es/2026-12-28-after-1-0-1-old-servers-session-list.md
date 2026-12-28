---
title: Después de MyXterm 1.0.1: claves RSA en servidores muy antiguos y una lista más corta
slug: after-1-0-1-old-servers-session-list
publish: 2026-12-28
summary: Listo para la versión que sigue a MyXterm 1.0.1: claves RSA en servidores anteriores a OpenSSH 7.2, grupos de sesiones que se contraen y cinco correcciones.
source: c014c6aacaaf
---

Un día después de [MyXterm 1.0.1](/news/myxterm-1-0-1) ya están integrados los primeros cambios de la próxima versión. La mayoría viene de personas que nos escribieron. Todavía no forman parte de ninguna versión publicada: la 1.0.1 sigue siendo la más reciente.

## Novedades

**Contraer los grupos de la lista de sesiones.** Un clic en Local, Favoritos o `~/.ssh/config` en la barra lateral contrae el grupo. Con un `~/.ssh/config` largo, las carpetas propias vuelven a quedar a la vista. El número de sesiones sigue visible, un filtro encuentra también lo contraído y el siguiente inicio lo recuerda. La paleta de comandos ofrece lo mismo con «Contraer o expandir…». Una sesión que no se ve deja de estar seleccionada, así que Supr no puede borrarla por accidente. Escrito por @bolausson ([#508](https://github.com/adramelech/MyXterm/pull/508)).

## Corregido

- **Claves RSA en servidores SSH muy antiguos** ([#501](https://github.com/adramelech/MyXterm/issues/501)). Los servidores anteriores a OpenSSH 7.2 no dicen qué firmas aceptan. El motor SSH propio de MyXterm firmaba entonces con SHA-256, incluso con «Firmas SHA-1 con mi clave RSA (ssh-rsa)» activado, y el servidor antiguo rechazaba la clave. Ahora la opción funciona también ahí. Está desactivada de forma predeterminada y se ajusta en cada sesión, porque SHA-1 es débil. Cuando se rechaza una clave, el mensaje menciona la opción.
- **Un botón de actualización que no hacía nada** ([#502](https://github.com/adramelech/MyXterm/issues/502)). En Windows, MyXterm no instala actualizaciones mientras se ejecuta como administrador, y con el Control de cuentas de usuario desactivado siempre es así. La página Actualizaciones ahora lo explica y ofrece la descarga en el navegador.
- **Tres fallos del teclado**, encontrados y corregidos por @bolausson ([#489](https://github.com/adramelech/MyXterm/discussions/489)). Al cerrar la lista de notificaciones, lo que se escribe vuelve a llegar al terminal. «Solo mirar» conserva lo escrito en el cuadro «Redactar texto…», y la misma tecla desbloquea el panel. Mantener Esc demasiado tiempo al salir del modo de copia ya no llega al programa.

## Mejorado

El **escaneo de red** pregunta con ping a los dispositivos que no responden cuando no puede leer la tabla ARP, es decir, la lista de dispositivos de la red local que guarda el equipo. Antes los omitía.

## Aún sin probar

- La contracción de grupos se probó a mano solo en Windows 11. En Linux hay pruebas automáticas; en macOS no se probó.
- La corrección de RSA se probó con un OpenSSH 6.8 real, no con switches ni routers antiguos.
- Sobre la página de actualizaciones, el escaneo de red y el teclado todavía no podemos informar de ninguna prueba a mano.

## Hasta la próxima versión

¿Un servidor antiguo rechaza hoy su clave RSA? Edite la sesión y desactive el motor SSH integrado en «SSH avanzado»: la conexión la hará entonces el OpenSSH del sistema. ¿El error se refiere a la clave del host? Nuestro artículo sobre [«no matching host key type found»](/articles/ssh-no-matching-host-key-type-ssh-rsa) tiene las líneas necesarias.

Si el botón de actualización no hace nada, descargue la 1.0.1 de la [página de descargas](/download). Las compilaciones preliminares con el código más reciente están en [GitHub Releases](https://github.com/adramelech/MyXterm/releases). Sirven para probar, no para hosts de producción.

¿Tiene un equipo antiguo al que MyXterm no logra conectarse? [Abra un issue](https://github.com/adramelech/MyXterm/issues) o escriba en [GitHub Discussions](https://github.com/adramelech/MyXterm/discussions). Solemos corregir en horas o días.
