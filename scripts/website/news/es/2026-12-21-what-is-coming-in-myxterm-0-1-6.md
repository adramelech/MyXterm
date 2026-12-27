---
title: Qué llegará en MyXterm 0.1.6
slug: what-is-coming-in-myxterm-0-1-6
publish: 2026-12-21
kind: announcement
summary: Plan de MyXterm 0.1.6: importar de MobaXterm con contraseñas, monitor del servidor, códigos de un solo uso, cola de transferencias y más. Todo está previsto.
source: af5229f90db6
---

*Esta versión se publicó el 27 de diciembre de 2026 como [MyXterm 1.0.0](/docs/changelog#v1.0.0). El plan de abajo se conserva tal como se escribió.*

Este es el plan de MyXterm 0.1.6, la versión posterior a la 0.1.5. **Todo lo que sigue está previsto, nada está terminado.** El orden puede cambiar y los puntos pequeños pueden pasar a la 0.1.7.

## Ya integrado para la 0.1.6

- Las copias portables de Windows vuelven a poder actualizarse solas ([#435](https://github.com/adramelech/MyXterm/issues/435)). El actualizador de la aplicación está corregido.
- El sitio web ahora sirve una copia firmada de los metadatos de actualización, de modo que la comprobación de actualizaciones sigue funcionando cuando GitHub va lento o está bloqueado.

## Previsto para la 0.1.6

1. **Importación de MobaXterm con contraseñas guardadas y rutas de claves.** Es opcional. Usted escribe su contraseña maestra de MobaXterm, las contraseñas pasan directamente al llavero del sistema operativo y nada descifrado se escribe en el disco.
2. **Monitor del servidor** para una sesión SSH: CPU, memoria, disco, red y procesos principales. Solo lectura; consulta datos únicamente mientras el panel está abierto.
3. **Códigos de un solo uso (TOTP y HOTP)** guardados en el llavero del sistema operativo, con importación por QR. El código solo se rellena para el host al que está vinculado.
4. **Cola de transferencias** con pausa, reanudación y reintento.
5. **Vista previa de archivos remotos** sin descargarlos: texto, JSON, CSV e imágenes.
6. **Marcas de tiempo** junto a las líneas del terminal; un clic en una IP o en host:puerto abre una sesión.
7. **Imagen de fondo y translucidez** para el terminal. Desactivadas por defecto. La franja de identidad del host y las marcas PROD siempre se mantienen opacas.
8. **Importación desde Xshell y WindTerm.**
9. **Exportación cifrada de todos los ajustes** a un solo archivo. Las contraseñas se dejan fuera salvo que marque «incluir secretos»; con la casilla marcada, quedan dentro del archivo cifrado.
10. **Barra lateral Sessions:** arrastrar para cambiar el ancho (se recuerda), orden manual de carpetas y sus propios encabezados de sección ([#448](https://github.com/adramelech/MyXterm/issues/448)).
11. **Compilaciones de Windows para ARM64** y una compilación de Linux para sistemas antiguos (glibc 2.31, Ubuntu 20.04).
12. Correcciones de VNC para TurboVNC ([#445](https://github.com/adramelech/MyXterm/issues/445), [#422](https://github.com/adramelech/MyXterm/issues/422)) y correcciones menores reportadas en GitHub.

## Más adelante, en la 0.1.7

Panel de Docker, sincronización cifrada con su propio WebDAV o S3, bloqueo de la aplicación, icono en la bandeja y notas por sesión.

La [hoja de ruta](/roadmap#planned-0-1-6) tiene la misma lista. ¿Le falta algo o ha encontrado un error? Inicie una conversación en [GitHub Discussions](https://github.com/adramelech/MyXterm/discussions) o [abra una incidencia](https://github.com/adramelech/MyXterm/issues). Solemos corregirlo en horas, como mucho en unos días.
