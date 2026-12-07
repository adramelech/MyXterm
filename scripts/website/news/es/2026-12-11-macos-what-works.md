---
title: "¿MobaXterm para Mac? MyXterm 0.1.0"
slug: macos-what-works
publish: 2026-12-11
kind: announcement
summary: MobaXterm es solo para Windows. MyXterm 0.1.0 es un cliente SSH gratis con SFTP para Mac: .dmg notarizado o Homebrew, ~/.ssh/config, Llavero, RDP.
image: assets/shots1120/hosts-dark.png
image_alt: La página Hosts en un Mac con sesiones guardadas etiquetadas PROD, STG y LAB, tema oscuro.
image_caption: macOS, 6 de diciembre de 2026. Hosts de demostración con direcciones de documentación.
source: 5b4114111f66
---

MobaXterm es un programa de Windows, y no funciona en Mac. MyXterm es una alternativa gratuita y de código abierto: un cliente SSH con navegador SFTP, desarrollado en un Mac. La 0.1.0 funciona en Mac con Apple silicon y, con un paquete aparte, en Mac con Intel. Aquí está lo que funciona, cómo instalarlo y qué todavía no está probado. El detalle, desde Gatekeeper hasta los nombres de los dispositivos serie, está en la nueva guía [MyXterm en macOS](/articles/myxterm-on-macos).

## Instalación

- **Homebrew:** `brew install --cask adramelech/tap/myxterm`, y `brew upgrade --cask myxterm` para actualizar.
- **Imagen de disco:** el `.dmg` de la [página de descarga](/download-macos); se arrastra MyXterm a Aplicaciones. También hay un `.zip` con la misma aplicación.

La aplicación está firmada con un Developer ID y notarizada por Apple, así que macOS solo pregunta una vez si se quiere abrir una aplicación descargada de internet. Aun así, se puede comprobar el archivo con `shasum -a 256` frente a `SHA256SUMS`.

## Qué funciona

- **SSH** mediante el OpenSSH del sistema por defecto, así que `~/.ssh/config`, el agente y las claves funcionan como en Terminal. Los hosts de `~/.ssh/config` aparecen en la barra lateral. El motor integrado se puede elegir por sesión.
- **Files y Commander:** SFTP junto al terminal en la misma conexión, y una copia en dos paneles entre el Mac y el servidor.
- **Contraseñas** en el llavero de inicio de sesión, sin sincronizar con iCloud y nunca en un archivo. Secure Keyboard Entry está activado mientras un campo de contraseña tiene el teclado.
- **Atajos** con ⌘, una barra de menús nativa y Option as Meta cuando se quiere.
- **Escritorio remoto** en una pestaña (aún experimental), de modo que el escritorio de un servidor Windows queda junto a las sesiones SSH. VNC se abre en Compartir Pantalla; una pestaña VNC integrada figura en la [hoja de ruta](/roadmap).
- **Consolas serie** en dispositivos `/dev/cu.*`, y reenvío X11 con XQuartz.

Estas capturas son de macOS del 6 de diciembre, conectado a las máquinas de laboratorio del proyecto:

![Una sesión SSH dividida en dos paneles, con el panel Files abierto en /etc del servidor](/assets/remote/ssh-files.png)
![Tarjeta de clave de host nueva con la huella digital SHA256](/assets/shots1120/hostkey-dark.png)
![Commander: la carpeta Aplicaciones de este Mac y /var/log del servidor lado a lado](/assets/remote/ssh-commander.png)
![Una sesión SSH marcada como PROD en la franja de identidad, la pestaña y la barra de estado](/assets/shots1120/prod-strip-dark.png)
![Un escritorio de Windows 11 por Escritorio remoto en una pestaña de MyXterm](/assets/remote/rdp-windows.png)

## Limitaciones conocidas

- El paquete para Intel solo se ha iniciado en CI, no se ha probado a mano, y nada se ha probado en macOS anteriores a la 26.
- El reenvío X11 es parcial, y la pestaña de Escritorio remoto todavía no puede conectarse a GNOME Remote Desktop.
- El zoom del terminal no se recuerda tras reiniciar.
- El puerto serie se probó con un par de puertos virtuales, no con un adaptador USB real.

## Cuéntenoslo

¿Algo raro en su Mac? Abra una [GitHub Discussion](https://github.com/adramelech/MyXterm/discussions) o una [incidencia (issue)](https://github.com/adramelech/MyXterm/issues). La mayoría de las correcciones salen en horas o pocos días.
