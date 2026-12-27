---
title: Puerta de enlace RD y varios monitores en MyXterm 1.0
slug: rd-gateway-and-several-monitors
publish: 2026-12-27
kind: announcement
summary: MyXterm 1.0 llega a escritorios Windows por una puerta de enlace de Escritorio remoto y extiende uno por todos los monitores, gratis y de código abierto.
source: 27aa0b5e426b
---

Dos funciones que quienes trabajan con escritorios Windows piden antes que nada están en [MyXterm 1.0.0](/docs/changelog#v1.0.0): RDP a través de una **puerta de enlace de Escritorio remoto** y **un escritorio remoto en varios monitores**. Ambas son gratuitas, como todo en MyXterm.

## A través de una puerta de enlace, sin VPN

Muchas empresas solo permiten llegar a un equipo de su red a través de una puerta de enlace en el puerto 443. Basta con editar la sesión RDP, marcar **A través de una puerta de enlace de Escritorio remoto** y escribir su dirección. El escritorio se abre en una pestaña junto a las sesiones SSH, en macOS, Windows y Linux.

- Un inicio de sesión para la puerta de enlace y el equipo, o uno para cada uno. Una contraseña se envía solo después de comprobar el certificado del lugar al que va.
- La franja de encima del escritorio indica el camino, puerta de enlace › equipo, y dice qué prohíbe la puerta de enlace.
- Si algo falla, se lee si fue la puerta de enlace o el equipo, y por qué.
- Las importaciones desde archivos `.rdp`, Remote Desktop Connection Manager, mRemoteNG y Remmina rellenan la puerta de enlace.

![Un escritorio de Windows Server 2022 en una pestaña de MyXterm; en la franja de encima se lee gateway.example.net › anna@app-01.example.net y está el botón Usar monitores.](/assets/remote/rdp-gateway-strip-1-0.png)

[Paso a paso, con qué pedir al administrador y los errores habituales](/articles/rd-gateway-client-mac-windows-linux).

## Un escritorio en todos los monitores

En un Mac o un PC con Windows, se pulsa **Usar monitores** encima de un escritorio conectado. Cada monitor recibe una ventana a pantalla completa. El Windows remoto ve monitores reales, cada uno con su propia escala, así que una ventana maximizada ocupa uno de ellos y no todos.

![Un escritorio de Windows Server 2022 en dos monitores: el Bloc de notas en el izquierdo y el Explorador de archivos en el derecho, cada uno bajo una franja de MyXterm que nombra la puerta de enlace y el equipo.](/assets/remote/rdp-two-monitors-1-0.png)

Se pueden elegir ciertos monitores y dejar los demás para los programas propios. **Volver a una ventana**, cerrar una ventana o desenchufar un monitor nunca desconecta.

[Cómo usarlo, con el escalado y los límites](/articles/rdp-multiple-monitors-mac-windows).

## Quién más tiene ambas

El 26 de diciembre de 2026 leímos las páginas de 16 programas, y de otros más pequeños de código abierto. MobaXterm tiene ambas, en Windows. Royal TS y Remote Desktop Manager tienen ambas y no son de código abierto. Remmina tiene ambas en Linux. MyXterm es el único programa gratuito y de código abierto que hemos encontrado que hace ambas cosas por sí mismo, en sus propias ventanas, en macOS y en Windows, junto a SSH, SFTP y VNC. [La tabla con una fuente para cada línea](/articles/rd-gateway-client-mac-windows-linux#compare) muestra qué tiene cada uno. Si hemos pasado por alto algún programa, se puede avisarnos y lo añadimos.

## Lo que todavía no funciona

- La puerta de enlace debe aceptar un nombre de usuario y una contraseña. Microsoft Entra ID, un segundo factor, una tarjeta inteligente y Kerberos no funcionan allí; para eso está la aplicación de Microsoft.
- Probamos una puerta de enlace real, Windows Server 2022, desde un Mac y desde Windows 11. No están probadas las cuentas de un dominio ni otras puertas de enlace.
- Varios monitores funcionan en macOS y Windows, no en Linux. Los probamos en Windows 11, con dos monitores a través de esa puerta de enlace; en macOS solo tienen pruebas automatizadas. El equipo remoto debe tener Windows 8.1, Windows Server 2012 R2 o posterior.

MyXterm 1.0.0 está en la [página de descarga](/download). ¿Su puerta de enlace se comporta de otra manera? Se puede escribir en [GitHub Discussions](https://github.com/adramelech/MyXterm/discussions) o [abrir una incidencia](https://github.com/adramelech/MyXterm/issues) con el texto de Detalles, sin nombres ni direcciones. Solemos corregir en cuestión de horas o días.
