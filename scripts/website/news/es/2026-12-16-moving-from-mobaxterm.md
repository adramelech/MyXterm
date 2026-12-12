---
title: "Pasar de MobaXterm: sus sesiones en un minuto"
slug: moving-from-mobaxterm
publish: 2026-12-16
kind: announcement
summary: Exporte sus sesiones de MobaXterm, impórtelas en MyXterm y oriéntese: qué se trae, qué no se trae nunca y qué añade 0.1.2.
source: 910b39e42a47
---

¿Viene de MobaXterm? No tiene que volver a escribir sus hosts. La guía completa, con fuentes, es [Cómo llevar sus sesiones de MobaXterm a un Mac o a Linux](/articles/move-mobaxterm-sessions-to-mac-linux).

## 1. Saque las sesiones de MobaXterm

MyXterm lee cualquiera de estos dos archivos:

- **Una exportación.** En la barra lateral de MobaXterm, haga clic derecho en una carpeta de sesiones y elija "Export sessions from this folder" (la carpeta superior lo incluye todo) para obtener un archivo `.mxtsessions`.
- **El propio MobaXterm.ini.** Según la documentación de Mobatek está en la carpeta MobaXterm dentro de Documentos (edición instalada) o junto al programa (portable). Cierre MobaXterm antes de copiarlo.

No se leen archivos `.mobaconf` ni exportaciones del registro. El archivo contiene sus hosts y nombres de usuario, así que muévalo por un canal de confianza.

## 2. Importe

Instale MyXterm desde la [página de descarga](/download), elija **Session › Import from MobaXterm…** (o **Import** en la página Hosts) y seleccione el archivo. Un resumen muestra qué se guardará, qué se omite y por qué, y qué ajustes no se aplican. No se guarda nada hasta que pulse Import, y volver a importar el mismo archivo no crea duplicados.

**Qué se trae en 0.1.1:** sesiones SSH con nombre, carpetas, host, puerto y usuario; las pasarelas SSH como cadena de hosts de salto en el mismo orden; los comentarios como notas de la sesión.

**Qué no:**

- **Contraseñas, nunca.** MyXterm lee solo las secciones de sesiones y no descifra nada. Escriba cada contraseña una vez; "Remember this password" la guarda en el llavero del sistema operativo.
- **Rutas de claves privadas, un comando al iniciar sesión, claves de pasarela y ajustes de proxy.** Se cuentan como no aplicados; vuelva a elegir su clave.
- **Otros tipos de sesión:** Telnet, serie, SFTP, FTP, shells y, en 0.1.1, RDP y VNC se omiten y se cuentan por tipo.

## Novedades de 0.1.2

A 11 de diciembre, 0.1.2 está en revisión con las [correcciones que pidieron los usuarios](/news/first-week-user-requests) y aún no ha salido. Dos cambios en la importación:

- **Sesiones RDP y VNC** con host, puerto, usuario (RDP), carpeta y comentario. Las que pasan por una pasarela SSH o un RD Gateway se omiten con el motivo en lugar de conectar por otro camino.
- **Sesiones con una credencial guardada de MobaXterm**, cuyo usuario aparece como `[admin]`, reciben el usuario `admin`. 0.1.1 conserva los corchetes; hasta entonces, corrija el usuario a mano.

## La disposición que ya conoce

- **Barra lateral de sesiones** a la izquierda con sus carpetas; doble clic en una sesión para abrirla.
- **Panel Files** junto al terminal, sobre la misma conexión SSH que su pestaña. El "Follow SSH path" de MobaXterm aquí se llama "Follow terminal folder": en 0.1.1 necesita que el shell informe de su carpeta (OSC 7); desde 0.1.2 funciona en servidores Linux sin configurar nada.
- **Pestañas y paneles divididos**, hasta nueve paneles por pestaña. MultiExec es **Multi-input**, con los paneles PROD excluidos por defecto.

Qué cambia:

- Sin servidor X integrado: X11 va al de su sistema, como XQuartz, Xorg o VcXsrv. Sin herramientas Unix incluidas en Windows: las pestañas locales ejecutan sus propios shells.
- Marque los hosts de producción como PROD y cada panel lo indica en su franja de identidad, con confirmaciones adicionales.
- Macros, una pestaña VNC integrada y plugins están planeados, no hechos. El Escritorio remoto en una pestaña funciona, pero aún es experimental.

## Cuéntenos

¿El resumen omitió una sesión que debía leer? [Abra una incidencia](https://github.com/adramelech/MyXterm/issues) con la línea omitida, sin hosts ni nombres, o inicie una [GitHub Discussion](https://github.com/adramelech/MyXterm/discussions). Las correcciones suelen llegar en horas o pocos días.
