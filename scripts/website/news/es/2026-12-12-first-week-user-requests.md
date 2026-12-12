---
title: Lo que pidieron los usuarios en la primera semana
slug: first-week-user-requests
publish: 2026-12-12
kind: announcement
summary: Ratón en mc y vim, hosts de salto de ~/.ssh/config, una ventana que recuerda su sitio: lo que se informó tras 0.1.0 y en qué punto está cada cosa.
source: 066e0f1c8a74
---

En la semana siguiente a [0.1.0](/news/myxterm-0-1-0) y [0.1.1](/news/myxterm-0-1-1-terminal-scrollbar), los usuarios abrieron incidencias en GitHub y comentaron las publicaciones del lanzamiento. Gracias a todos los que escribieron, sobre todo a quienes añadieron pasos, capturas o, en un caso, una corrección con pruebas. Este es el estado a 11 de diciembre de 2026.

## Corregido, llegará en 0.1.2

Estas correcciones están escritas y en revisión para la próxima versión, 0.1.2, reunidas en [un pull request](https://github.com/adramelech/MyXterm/pull/232). **0.1.2 aún no ha salido.** La mayoría solo está cubierta por pruebas automáticas, aún no comprobada a mano en cada sistema; las pruebas manuales en Windows, Linux y macOS llegan antes de la versión.

| Informe | Qué cambia en 0.1.2 |
|---|---|
| El ratón no hace nada en Midnight Commander, htop, vim o tmux por SSH ([#220](https://github.com/adramelech/MyXterm/issues/220)) | Los clics, el arrastre y la rueda llegan a los programas que piden el ratón. Mantenga Shift para seleccionar texto como antes. |
| Un host con `ProxyCommand` en `~/.ssh/config` se conectaba directamente, sin su host de salto ([#205](https://github.com/adramelech/MyXterm/issues/205)) | Los hosts se resuelven como lo hace `ssh`; un host con una ruta dudosa se omite y se nombra, nunca se importa sin su host de salto. |
| El panel Files no seguía a `cd` ([#207](https://github.com/adramelech/MyXterm/issues/207)) | En servidores Linux sigue la carpeta del terminal sin configurar el shell. |
| Las sesiones importadas de MobaXterm no podían iniciar sesión ([#208](https://github.com/adramelech/MyXterm/issues/208)) | Un usuario de credencial guardada como `[admin]` se importa como `admin`. Otro fallo de inicio de sesión en un servidor sigue en estudio. |
| Settings y otras páginas de herramientas no se desplazaban ([#175](https://github.com/adramelech/MyXterm/issues/175), [#203](https://github.com/adramelech/MyXterm/issues/203)) | Se desplazan cuando son más altas que la ventana. |
| La ventana olvidaba su tamaño y posición ([#212](https://github.com/adramelech/MyXterm/issues/212)); en pantallas pequeñas o escaladas su barra de título quedaba fuera de alcance ([#221](https://github.com/adramelech/MyXterm/issues/221)) | Se recuerdan el tamaño, la posición y el estado maximizado, y la primera ventana cabe en la pantalla. |
| Texto ilegible en la página Tunnels con Dark y High Contrast ([#219](https://github.com/adramelech/MyXterm/issues/219)) | El texto sigue el tema. |
| Una pestaña SSH se cierra con "too long for Unix domain socket" ([#196](https://github.com/adramelech/MyXterm/issues/196)) | Corregido con el parche y las pruebas de quien lo informó, ya integrado. |
| RDP a un servidor Windows con licencias de Escritorio remoto falla | La pestaña RDP responde a las peticiones del servidor durante la licencia ([#199](https://github.com/adramelech/MyXterm/pull/199)). Aún no probado con un servidor así. |

Además, en 0.1.2 la importación de MobaXterm trae también sesiones RDP y VNC.

## Esperando detalles

Las consolas serie se congelan a 115200 y 1,5 Mbaud en Windows ([#217](https://github.com/adramelech/MyXterm/issues/217)). Pedimos el chip USB-serie, la versión de Windows y qué deja de funcionar exactamente.

## Planeado

En la [hoja de ruta](/roadmap#feedback), sin fechas todavía:

- Reasignar atajos en Settings, y que Ctrl+PgUp / Ctrl+PgDn lleguen a vim en lugar de cambiar de pestaña ([#201](https://github.com/adramelech/MyXterm/issues/201)).
- Un panel de historial de comandos con filtro, donde un doble clic pega el comando ([#202](https://github.com/adramelech/MyXterm/issues/202)).
- Elegir las fuentes del terminal y de la interfaz ([#212](https://github.com/adramelech/MyXterm/issues/212)), y un tamaño de fuente del terminal por defecto ([#225](https://github.com/adramelech/MyXterm/issues/225)).
- Mover pestañas arrastrando y con el teclado ([#213](https://github.com/adramelech/MyXterm/issues/213)).
- Un tipo de terminal por sesión, como `vt100` para equipos de red antiguos ([#220](https://github.com/adramelech/MyXterm/issues/220)).
- El texto del portapapeles en la confirmación de pegado de varias líneas ([#226](https://github.com/adramelech/MyXterm/issues/226)).
- Cerrar sesiones activas sin preguntar, salvo las de PROD ([#227](https://github.com/adramelech/MyXterm/issues/227)).
- Ordenar las sesiones guardadas a mano arrastrándolas ([#228](https://github.com/adramelech/MyXterm/issues/228)).
- De los comentarios: una carpeta o archivo de sesiones compartido por un equipo, XMODEM e YMODEM para consolas serie junto al ZMODEM actual, y fragmentos y macros.

WinGet ([#215](https://github.com/adramelech/MyXterm/issues/215)) está en curso: el paquete está enviado y espera a un moderador de WinGet.

## Cuéntenos

¿Algo más? [Abra una incidencia](https://github.com/adramelech/MyXterm/issues) o inicie una [GitHub Discussion](https://github.com/adramelech/MyXterm/discussions). Las correcciones suelen llegar en horas o pocos días.
