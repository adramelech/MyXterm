---
title: "Cliente SSH gratis en Windows: MyXterm 0.1.0"
slug: windows-what-works
publish: 2026-12-08
kind: announcement
summary: MyXterm 0.1.0, cliente SSH gratis con SFTP para Windows 10 y 11: MSI, zip o Scoop, pestañas de PowerShell y WSL, RDP y lo que aún no está probado.
image: assets/os/windows-hosts-dark.png
image_alt: La página Hosts en Windows 11 con sesiones guardadas etiquetadas PROD, STG y LAB, tema oscuro.
image_caption: Windows 11, 6 de diciembre de 2026. Hosts de demostración con direcciones de documentación.
source: c871430e8463
---

MyXterm 0.1.0 es un cliente SSH gratuito y de código abierto, con navegador SFTP, para Windows 10 y 11 en equipos x64. Esta entrada es la versión corta: qué funciona, cómo instalarlo y qué todavía no hemos probado. Todo el detalle, desde las pestañas de WSL hasta los puertos COM, está en la nueva guía [MyXterm en Windows](/articles/myxterm-on-windows).

## Instalación

- **Instalador:** el `.msi` se instala para todos los usuarios en `C:\Program Files\MyXterm` y se actualiza en el mismo sitio. Para una instalación silenciosa: `msiexec /i <file>.msi /qn`.
- **Portable:** el `.zip` no necesita instalador ni derechos de administrador. Las sesiones, los ajustes y los hosts de confianza se guardan en una carpeta `data` junto a `myxterm.exe`, así que también funciona desde una memoria USB.
- **Scoop:** `scoop bucket add myxterm https://github.com/adramelech/scoop-bucket`, y después `scoop install myxterm/myxterm`.
- **Microsoft Store:** enviado el 4 de diciembre y todavía en certificación.

Los archivos para Windows aún no tienen firma de código, así que SmartScreen muestra «Windows protegió su PC». Hay que comprobar el archivo con `SHA256SUMS`, y luego elegir **Más información** y **Ejecutar de todas formas**. Todos los archivos están en la [página de descarga](/download-windows).

## Qué funciona

- **Pestañas locales:** PowerShell 7 o Windows PowerShell por defecto; cmd, Git Bash, MSYS2, Cygwin y todas las distribuciones de WSL en el selector de shell.
- **SSH:** el motor integrado por defecto, porque el cliente OpenSSH de Windows no puede compartir una conexión entre paneles; el OpenSSH del sistema se puede elegir por sesión. Las claves de host se comprueban en la primera conexión y se guardan en el mismo archivo `known_hosts` que usa OpenSSH.
- **Files y Commander:** SFTP junto al terminal en la misma conexión, y una copia en dos paneles entre el equipo y el servidor.
- **Escritorio remoto** en una pestaña (aún experimental), o en Conexión a Escritorio remoto si se prefiere. VNC se abre en el visor VNC instalado; una pestaña VNC integrada figura en la [hoja de ruta](/roadmap). Consolas serie en puertos COM.
- **Contraseñas** en el Administrador de credenciales de Windows, nunca en un archivo.
- **Atajos** con Ctrl+Shift, como en Windows Terminal. Los caracteres con AltGr, como @ y {, funcionan en los terminales.

Cada versión desde 0.1.0-rc.1 se probó a mano en Windows 11 y Windows Server 2022 antes de publicarse, incluidos SSH, SFTP y Escritorio remoto. En la versión candidata 5 eso abarcó el instalador, pestañas de PowerShell y cmd, paneles divididos, SSH con clave, SFTP, un reenvío de puerto y un proxy SOCKS. Estas capturas son de Windows 11 del 6 de diciembre, con SSH al mismo equipo:

![Dos paneles de PowerShell en una pestaña, cada uno marcado como LOCAL](/assets/os/windows-terminal-split-dark.png)
![Tarjeta de clave de host nueva con la huella digital SHA256 y los botones Trust and save, Trust once y Cancel](/assets/os/windows-hostkey-dark.png)
![Un terminal SSH con el panel Files (SFTP) a su lado](/assets/os/windows-files-dark.png)
![Commander: este equipo y el servidor lado a lado, con una copia verificada](/assets/os/windows-commander-dark.png)
![Al cerrar una pestaña PROD se pide confirmación](/assets/os/windows-prod-strip-dark.png)

## Limitaciones conocidas

- Aún sin firma de código y sin compilación ARM64.
- Todavía no probado a mano en Windows: el puerto serie con un adaptador real, el reenvío X11, el escalado de pantalla al 125 % y al 150 %, y la actualización desde la propia aplicación.
- Los atajos con Shift y una tecla de puntuación siguen la distribución de EE. UU.: con una distribución alemana, Ctrl+Shift+, no abre Settings.

## Cuéntenoslo

¿Ha encontrado un problema, o algo que funciona de otra manera en su equipo? Abra una [GitHub Discussion](https://github.com/adramelech/MyXterm/discussions) o una [incidencia (issue)](https://github.com/adramelech/MyXterm/issues). La mayoría de las correcciones salen en horas o pocos días.
