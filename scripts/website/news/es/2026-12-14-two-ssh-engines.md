---
title: Dos motores SSH y la tarjeta de clave de host
slug: two-ssh-engines
publish: 2026-12-14
summary: MyXterm puede usar el OpenSSH del sistema o su propio motor integrado. Cómo elegir, qué comprueba el motor integrado y cómo se inicia sesión en el panel.
image: assets/crops/editor-detail.png
image_alt: Editor de sesiones con PROD seleccionado, campos SSH y vista previa del comando.
image_full: assets/shots1120/editor-dark.png
image_caption: El editor de sesiones. Datos de demostración ficticios.
source: 68fc2108ac34
---

MyXterm tiene dos formas de establecer una conexión SSH, y se elige una por sesión. Ambas llegaron el 27 de noviembre de 2026.

## El OpenSSH del sistema

Por defecto en macOS y Linux, una pestaña SSH ejecuta el `ssh` propio del sistema. El `~/.ssh/config`, el agente y known_hosts funcionan exactamente igual que en cualquier otro terminal. MyXterm lo inicia con un socket de control, de modo que los paneles divididos, las pestañas duplicadas y el panel Files usan la misma conexión y basta con iniciar sesión una vez.

## El motor integrado

El segundo motor es el de MyXterm, construido sobre la biblioteca de Rust russh ([0201703](https://github.com/adramelech/MyXterm/commit/0201703)). Los motivos de esa elección están en [ADR-0004](https://github.com/adramelech/MyXterm/blob/main/docs/architecture/adr/ADR-0004-native-ssh-russh.md). Se activa con la casilla «Built-in SSH engine», en Advanced SSH dentro del editor de sesiones ([c206ae0](https://github.com/adramelech/MyXterm/commit/c206ae0)). Es el motor por defecto en Windows, donde el OpenSSH incluido no puede compartir una conexión entre paneles.

Lo que hace:

- **Comprobaciones de known_hosts en cada salto** de una cadena: entradas simples y con hash, `[host]:port`, comodines y `@revoked`. Una clave cambiada, revocada o ilegible detiene la conexión sin excepciones. Se muestran las dos huellas digitales, el único botón es Disconnect y no se envía nada a ese servidor.
- **Un intermediario de autenticación** que prueba el agente, después los archivos de clave, después una contraseña y después keyboard-interactive, usando solo los métodos que ofrece el servidor. Cada pregunta se hace una vez por salto, y una contraseña incorrecta nunca se vuelve a enviar por sí sola.
- **Hosts de salto** (cadenas ProxyJump), un shell PTY con cambio de tamaño, exec, SFTP y reenvíos locales.

Las opciones que aún no admite (X11, reenvío del agente y un comando remoto) se rechazan en el editor en lugar de ignorarse en silencio.

## Inicio de sesión dentro del panel

Con el motor integrado, cada pregunta aparece como una tarjeta dentro del panel que la hizo, nunca como una ventana aparte ([fef3cb5](https://github.com/adramelech/MyXterm/commit/fef3cb5), [c767083](https://github.com/adramelech/MyXterm/commit/c767083)). El panel muestra su avance: conectando, verificando la clave de host, iniciando sesión, abriendo el shell.

La tarjeta de clave de host muestra la huella digital y el salto al que pertenece, con Trust and save, Trust once y Cancel. En una sesión de producción no tiene Enter por defecto. Las tarjetas de contraseña y frase de paso usan un campo enmascarado que se borra tras usarse. El texto de keyboard-interactive aparece enmarcado como «del servidor, sin verificar».

Una tarjeta en una pestaña en segundo plano espera allí y pone una insignia en la pestaña. Nunca quita el foco a la pestaña en la que se está escribiendo. Lo que se escriba en el terminal antes de que se abra el shell se descarta; no se envía más tarde.

## Pruebas

El motor llegó con 22 pruebas unitarias, 17 pruebas contra un servidor SSH dentro del proceso y 9 pruebas contra servidores de prueba en Docker. Entre ellas hay archivos known_hosts leídos y escritos por OpenSSH en ambos sentidos. Los resultados contra servidores públicos tendrán su propia publicación más adelante.

A 28 de noviembre de 2026 el motor integrado figura como parcial en [features.toml](https://github.com/adramelech/MyXterm/blob/main/docs/features.toml) (SSH-001, SSH-013). La reconexión automática y las claves de host basadas en certificados todavía no están.
