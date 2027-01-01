---
title: MyXterm 1.0 ya está en Microsoft Store
slug: myxterm-1-0-in-the-microsoft-store
publish: 2027-01-01
kind: announcement
summary: Microsoft ha aprobado MyXterm 1.0.0: la versión estable para Windows 11, gratis, firmada por Microsoft y sin aviso de SmartScreen.
source: 7f12c5a7d45d
---

Microsoft ha aprobado **MyXterm 1.0.0** y desde el 1 de enero de 2027 está en Microsoft Store: [obtener MyXterm en Microsoft Store](https://apps.microsoft.com/detail/9P17PJMVCL8P). Es la versión estable, gratuita como en cualquier otra vía. Microsoft firma esta versión, así que SmartScreen no avisa al instalarla. Necesita Windows 11.

![MyXterm: el árbol de sesiones a la izquierda, un terminal SSH en el centro y el panel de archivos (SFTP) a la derecha.](/assets/shots1120/v1-workstation-dark.png)

## Si ya tienes MyXterm de la Store

Hasta ahora la Store tenía la 0.1.5. La nueva versión llega sola y no tienes que hacer nada. Si no quieres esperar, busca actualizaciones en la aplicación Store. Tus sesiones, ajustes y contraseñas guardadas se quedan donde están.

## Novedades respecto a la 0.1.5

- **Escritorio remoto** a través de una [puerta de enlace de Escritorio remoto](/articles/rd-gateway-client-mac-windows-linux) y en [varios monitores](/articles/rdp-multiple-monitors-mac-windows), con sonido y carpetas compartidas si lo permites.
- **FTP, FTPS y almacenamiento S3** en el Commander de dos paneles, junto a SFTP.
- **Monitor del host**: carga, memoria, disco y red de un servidor Linux mientras trabajas, sin instalar nada en el servidor.
- **Consolas de administrador**: Símbolo del sistema y PowerShell en su propia ventana, ahora también en la versión de la Store.
- **Servidor X para Windows**, experimental y desactivado hasta que lo actives en una sesión.

La [noticia sobre la 1.0](/news/myxterm-1-0-0) muestra el resto con imágenes, y las [notas de la versión](/docs/changelog#v1.0.0) recogen cada cambio.

## ¿La Store o una descarga?

- **Microsoft Store**: Windows 11, firmada por Microsoft y actualizada por la Store. No tiene modo portátil ni la entrada en el menú del Explorador para carpetas.
- **.zip, .msi, Scoop y Chocolatey**: Windows 10 y 11. Estos archivos aún no están firmados, así que SmartScreen avisa antes del primer inicio. Los pasos están en la [página de descarga para Windows](/download-windows).

Las descargas ya van por la 1.0.1. Esa versión repara sobre todo la actualización del .zip portátil, que la versión de la Store no usa. Microsoft revisa cada versión antes de publicarla, por lo que la Store puede ir unos días por detrás.

## Cuéntanos

¿Algo de la versión de la Store no se comporta como esperas? Abre una [conversación en GitHub](https://github.com/adramelech/MyXterm/discussions) o [un issue](https://github.com/adramelech/MyXterm/issues). Solemos corregir en horas o días.
