---
title: Consolas serie y Telnet para equipos de red
slug: serial-and-telnet
publish: 2027-02-08
summary: Sesiones serie con detección de puertos, perfiles de fabricante y Send BREAK, y un cliente Telnet cuya franja de identidad siempre indica que no está cifrado.
source: 1bc9142df50c
---

No todo habla SSH. Las consolas fuera de banda, los conmutadores recién sacados de la caja y el equipo de laboratorio siguen necesitando un cable serie o Telnet. Ambos tipos de sesión llegaron a MyXterm el 27 de noviembre de 2026 ([0f97796](https://github.com/adramelech/MyXterm/commit/0f97796)).

## Serie

Al crear una sesión y elegir el mosaico Serial, el editor muestra los puertos que encuentra. En los adaptadores USB muestra los identificadores de fabricante y de producto y el nombre del producto. Refresh vuelve a buscar. En macOS solo se muestran los dispositivos `/dev/cu.*`, que son los adecuados para conexiones salientes.

Los parámetros de línea:

- velocidad de 9600 a 115200 baudios, o un valor personalizado;
- bits de datos, paridad y bits de parada;
- control de flujo: ninguno, RTS/CTS o XON/XOFF.

Hay perfiles para las consolas de Cisco, Juniper, Arista y FortiGate (9600 8N1), cada uno con un enlace a la documentación del fabricante, y una duración de BREAK (250 ms por defecto). Send BREAK está en la franja de identidad y en ⌘⌥B (Ctrl+Shift+Alt+B en Windows y Linux), para los momentos en que hace falta llegar a ROMMON o a un cargador de arranque.

Los errores terminan en un estado DISCONNECTED claro en lugar de quedarse colgados: el puerto está ocupado, faltan permisos (en Linux el mensaje remite al grupo `dialout`) o el adaptador se ha desconectado. En Unix el lector espera en `poll(2)` sin temporizador, así que una consola inactiva no despierta la CPU de forma periódica.

## Telnet

Las sesiones Telnet admiten un host y un puerto (23 por defecto) y negocian las opciones habituales: supresión de go-ahead, eco, tipo de terminal, tamaño de ventana y binario. El motor está escrito para que la negociación no pueda entrar en bucle. La franja de identidad indica TELNET · unencrypted en cada panel Telnet, y la descripción emergente del árbol dice «Telnet · not encrypted» con palabras.

Ambos tipos funcionan sobre el mismo motor de terminal que todo lo demás ([Session::spawn_stream](https://github.com/adramelech/MyXterm/commit/0f97796)): un hilo lector con un único búfer fijo, una cola de escritura limitada y la conexión fuera del hilo de la interfaz. Tienen la barra de reconexión en el panel cuando la línea se cae ([bcb06b5](https://github.com/adramelech/MyXterm/commit/bcb06b5)), y el registro de sesión también funciona con ellos.

## ¿Probado contra qué?

El código serie se probó sobre un par de pseudoterminales: entrada y salida, cierre, desconexión y BREAK. **No** se ha verificado todavía con hardware USB real, como tampoco la lectura de los parámetros de línea, la recepción de BREAK ni su funcionamiento en Windows y Linux. Además, en Windows el lector se despierta cada 500 ms en lugar de esperar sin temporizador.

El cliente Telnet se probó contra seis servicios Telnet públicos el 28 de noviembre, y se encontró y corrigió un fallo de negociación. Eso tendrá su propia publicación a continuación. Todo esto es el estado a 28 de noviembre de 2026, antes de cualquier prueba con dispositivos Cisco o Juniper reales o con servidores de consola; la [página de funciones](/features) muestra el estado actual. Estado: SER-001 y PROTO-001 en [features.toml](https://github.com/adramelech/MyXterm/blob/main/docs/features.toml).
