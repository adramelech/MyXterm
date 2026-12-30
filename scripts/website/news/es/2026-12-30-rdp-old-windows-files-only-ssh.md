---
title: Próximamente en MyXterm: RDP a Windows Server 2012 R2 y SSH solo para archivos
slug: rdp-old-windows-files-only-ssh
publish: 2026-12-30
kind: announcement
summary: Integrado tras MyXterm 1.0.1: Escritorio remoto a servidores Windows antiguos, sesiones SSH solo para archivos y reemplazo de certificados cambiados.
source: a622c86232ef
---

Tres días después de [MyXterm 1.0.1](/news/myxterm-1-0-1), la lista de la próxima versión ha crecido. Buena parte es obra de @bolausson. Nada de esto está aún en una versión publicada: la 1.0.1 sigue siendo la más reciente, y la última compilación preliminar, del 28 de diciembre, es anterior a estos cambios.

## Novedades

- **Sesiones SSH que solo abren archivos** ([#516](https://github.com/adramelech/MyXterm/pull/516)). Algunas cuentas pueden transferir archivos, pero no reciben terminal. MyXterm pedía primero un terminal y la sesión terminaba con un error. Ahora «Abrir como: Solo archivos», en el editor de sesiones, abre directamente los dos paneles de archivos. Si un servidor cierra el terminal enseguida, la pestaña ofrece abrir los archivos.
- **Reemplazar un certificado que cambió** ([#530](https://github.com/adramelech/MyXterm/pull/530)). Windows renueva su certificado de Escritorio remoto más o menos cada seis meses. MyXterm se detiene entonces, como debe, pero para continuar había que editar un archivo. Ahora el aviso tiene «Reemplazar certificado…»: muestra las dos huellas y pregunta una vez más. En un host PROD se escribe el final de la huella nueva. Sirve para RDP, RD Gateway, FTPS y S3.
- **Más espacio en la ventana**, por @bolausson. La lista de sesiones y el panel de archivos tienen un tirador para ocultarlos o cambiar su ancho ([#522](https://github.com/adramelech/MyXterm/pull/522)), la lista de transferencias tiene su propia altura ([#531](https://github.com/adramelech/MyXterm/pull/531)) y una lista de sesiones compacta muestra más filas ([#533](https://github.com/adramelech/MyXterm/pull/533)).
- **Menos búsquedas**, por @bolausson. La carpeta y el inicio de sesión guardado se eligen en una lista con buscador ([#518](https://github.com/adramelech/MyXterm/pull/518)), y un submenú reúne todas las importaciones ([#519](https://github.com/adramelech/MyXterm/pull/519)).
- **Copiar el texto de los mensajes**, por @bolausson: un error o una huella, directamente desde el aviso ([#532](https://github.com/adramelech/MyXterm/pull/532)).

## Corregido

- **Escritorio remoto a Windows Server 2012 R2 y 2008 R2** ([#534](https://github.com/adramelech/MyXterm/pull/534)). Con el certificado que crea el propio Windows, estos servidores solo ofrecen cifrados antiguos, y la conexión se cortaba durante la negociación TLS. MyXterm ofrece ahora uno de ellos como última opción, así que los servidores más nuevos siguen usando los mejores. La pestaña indica entonces «Cifrado antiguo». Windows Server 2008 R2 necesita además la actualización KB3080079 de Microsoft.
- **Cerrar una pestaña podía cortar una copia** ([#527](https://github.com/adramelech/MyXterm/pull/527)), por @bolausson. Si el shell había terminado mientras aún se copiaban archivos, la pestaña se cerraba sin preguntar. Ahora pregunta.
- **Colores legibles** ([#530](https://github.com/adramelech/MyXterm/pull/530)). El texto sobre fondos de color, como en Midnight Commander o htop, se lee en todos los esquemas de color.

## Aún sin probar

- La corrección de RDP se probó con un Windows Server 2022 limitado a los cifrados de 2012 R2, no con un 2012 R2 o 2008 R2 real.
- El reemplazo de certificados se probó a mano con FTPS y Escritorio remoto, no con RD Gateway ni S3.
- La altura de las transferencias, la lista compacta, la copia desde mensajes y la pregunta al cerrar se probaron a mano solo en Windows 11.

## Hasta la próxima versión

Si hoy un servidor Windows antiguo cierra la conexión, pulse «Abrir en el cliente del sistema» en la pestaña de Escritorio remoto: se conectará el programa de su sistema. Si un certificado cambió, compare primero la huella. El aviso indica la línea que hay que quitar de `cert_pins.txt`.

¿Es nuevo en el Escritorio remoto de MyXterm? Lea sobre [RDP en un Mac](/articles/free-rdp-client-mac) o [a través de un RD Gateway](/articles/rd-gateway-client-mac-windows-linux). Para los archivos, vea [SFTP junto al terminal](/articles/sftp-side-panel-ssh-terminal).

¿Aún tiene un Windows Server 2012 R2 real? Cuéntenos cómo le va en [GitHub Discussions](https://github.com/adramelech/MyXterm/discussions) o [abra un issue](https://github.com/adramelech/MyXterm/issues). Solemos corregir en horas o días.
