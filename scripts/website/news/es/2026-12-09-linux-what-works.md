---
title: "¿MobaXterm para Linux? MyXterm 0.1.0"
slug: linux-what-works
publish: 2026-12-09
kind: announcement
summary: MobaXterm es solo para Windows. MyXterm 0.1.0 es un cliente SSH gratis con SFTP para Linux: .deb, .rpm o AppImage, Wayland y X11, llavero, puertos serie.
image: assets/os/linux-hosts-dark.png
image_alt: La página Hosts en Linux con sesiones guardadas etiquetadas PROD, STG y LAB, tema oscuro.
image_caption: Linux, 6 de diciembre de 2026. Hosts de demostración con direcciones de documentación.
source: 408f6d5d92db
---

MobaXterm es un programa de Windows, y no funciona en Linux. MyXterm es una alternativa gratuita y de código abierto: un cliente SSH con navegador SFTP, y la 0.1.0 funciona en escritorios Linux x64 con Wayland o X11 y un controlador Vulkan. Aquí está lo que funciona, cómo instalarlo y qué todavía no está probado. El detalle, desde las reglas de ventana hasta el grupo `dialout`, está en la nueva guía [MyXterm en Linux](/articles/myxterm-on-linux).

## Instalación

- **Debian, Ubuntu, Mint, Pop!_OS:** `sudo apt install ./myxterm_<ver>_amd64.deb`. Hay que mantener el `./`, para que apt use el archivo local.
- **Fedora, RHEL y compatibles, openSUSE:** `sudo dnf install ./myxterm-<ver>-1.x86_64.rpm`, o `sudo zypper install` con el mismo archivo.
- **Cualquier otro sitio:** el AppImage (necesita FUSE, o `--appimage-extract-and-run`) o el `.tar.gz` portable, que guarda sus datos en una carpeta junto al programa.

Los paquetes aún no tienen firma GPG; se comprueban con `sha256sum -c SHA256SUMS --ignore-missing`. Todos los archivos están en la [página de descarga](/download-linux).

Cada noche la CI instala, inicia, actualiza y elimina los paquetes en contenedores limpios: el `.deb` en Ubuntu 22.04, 24.04 y 26.04 y Debian 12, el `.rpm` en Rocky Linux 9, AlmaLinux 9 y Fedora, y el AppImage en Ubuntu 24.04. A mano, MyXterm se ejecutó en un escritorio GNOME de Ubuntu 26.04 con Wayland y X11.

## Qué funciona

- **SSH** mediante el OpenSSH del sistema por defecto, así que `~/.ssh/config`, el agente y las claves funcionan como en un terminal. Los hosts de `~/.ssh/config` aparecen en la barra lateral. El motor integrado se puede elegir por sesión.
- **Files y Commander:** SFTP en la misma conexión, y una copia en dos paneles entre el equipo y el servidor.
- **Contraseñas** en Secret Service: GNOME Keyring, KWallet o KeePassXC. Sin uno, MyXterm lo indica y nunca recurre a un archivo.
- **Consolas serie:** hay que añadirse una vez al grupo `dialout` (`uucp` en Arch) y volver a iniciar sesión.
- **Escritorio remoto** en una pestaña (aún experimental), con xrdp y servidores Windows; Remmina o FreeRDP si se prefiere. VNC se abre en vncviewer o Remmina; una pestaña VNC integrada figura en la [hoja de ruta](/roadmap).
- **Atajos** con Ctrl+Shift, como en GNOME Terminal.

Estas capturas son de un escritorio Linux del 6 de diciembre, con SSH al mismo equipo:

![Una pestaña dividida en dos paneles de terminal](/assets/os/linux-terminal-split-dark.png)
![Tarjeta de clave de host nueva con la huella digital SHA256](/assets/os/linux-hostkey-dark.png)
![Un terminal SSH con el panel Files (SFTP) a su lado](/assets/os/linux-files-dark.png)
![Commander: este equipo y el servidor lado a lado, con una copia verificada](/assets/os/linux-commander-dark.png)
![Una sesión SSH marcada como PROD en la franja de identidad, la pestaña y la barra de estado](/assets/os/linux-prod-strip-dark.png)

## Limitaciones conocidas

- Solo x64, sin firmas GPG y sin repositorio apt ni dnf por ahora.
- Wayland se comprueba menos que X11, y los escritorios distintos de GNOME no se han comprobado a mano.
- La pestaña de Escritorio remoto todavía no puede conectarse a GNOME Remote Desktop; el reenvío X11 es parcial.
- El puerto serie con un adaptador real y los métodos de entrada como IBus y fcitx5 no están probados en Linux.

## Cuéntenoslo

¿Usa otra distribución u otro escritorio? Cuéntenos cómo le fue. Abra una [GitHub Discussion](https://github.com/adramelech/MyXterm/discussions) o una [incidencia (issue)](https://github.com/adramelech/MyXterm/issues); la mayoría de las correcciones salen en horas o pocos días.
