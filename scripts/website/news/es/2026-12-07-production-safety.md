---
title: Seguridad en producción: saber en qué host se está
slug: production-safety
publish: 2026-12-07
summary: Cómo marca MyXterm la producción: franjas de identidad en cada panel, PROD en palabras, avisos «Connect to PROD» y confirmaciones que Enter no supera.
image: assets/crops/hosts-detail.png
image_alt: Página Hosts de MyXterm: sesiones guardadas como tarjetas, cada una con su usuario, su dirección y una etiqueta PROD o STG.
image_full: assets/shots1120/hosts-dark.png
image_caption: Tarjetas de hosts marcadas PROD y STG. Datos de demostración ficticios.
source: 877ee61b6e49
---

La mayoría de los accidentes en un terminal no son exóticos. Alguien escribe el comando correcto en la ventana equivocada. MyXterm trata «¿qué host es este y es de producción?» como una pregunta que la interfaz debe responder en todas partes, sin depender solo del color. Casi todo lo que sigue llegó el 27 y el 28 de noviembre de 2026.

## La franja de identidad

Cada panel de terminal tiene una franja de identidad que no se puede ocultar. Desde el 28 de noviembre empieza con una placa de entorno rellena (PROD, STG, LAB o una etiqueta propia) y su banda de color, seguida del host y los saltos ([c281596](https://github.com/adramelech/MyXterm/commit/c281596)). Desde el 3 de diciembre se pueden definir etiquetas propias con un color, y una etiqueta marcada como producción recibe todas las salvaguardas de PROD ([#105](https://github.com/adramelech/MyXterm/pull/105)). En una pestaña dividida, cada panel tiene su propia franja. La pestaña muestra el entorno más crítico de sus paneles, de modo que una pestaña con un panel de producción se lee como producción.

Las sesiones Telnet conservan una placa de advertencia que indica que no están cifradas.

## Seleccionar no es conectar

- En la página Hosts, un solo clic selecciona una tarjeta. El doble clic o Enter conectan ([8b14f13](https://github.com/adramelech/MyXterm/commit/8b14f13)).
- Al seleccionar un host de producción, su identidad aparece en la barra de estado con la indicación **↩ Connect to PROD** en rojo, con palabras ([8cda239](https://github.com/adramelech/MyXterm/commit/8cda239)).
- La paleta de comandos preselecciona un host guardado solo cuando el filtro deja exactamente uno, y nunca un host de producción. Su pie dice «Connect to PROD» cuando Enter haría eso ([326babf](https://github.com/adramelech/MyXterm/commit/326babf), [b5bf93a](https://github.com/adramelech/MyXterm/commit/b5bf93a), [#106](https://github.com/adramelech/MyXterm/pull/106)).

## Confirmaciones que Enter no supera

En producción, las tarjetas de confirmación no tienen Enter por defecto, así que un Enter reflejo no hace nada. Tab llega a todos los botones, y Enter pulsa solo el botón que tiene el foco ([#104](https://github.com/adramelech/MyXterm/pull/104)). La mayoría exige además una segunda pulsación en el botón peligroso. La regla cubre:

- cerrar pestañas o paneles con sesiones activas ([258fce5](https://github.com/adramelech/MyXterm/commit/258fce5));
- sobrescribir, borrar y cambiar permisos en el panel Files ([7ffb76b](https://github.com/adramelech/MyXterm/commit/7ffb76b));
- copiar, mover y borrar en el Commander de dos paneles ([f6e63d2](https://github.com/adramelech/MyXterm/commit/f6e63d2));
- volver a conectar un panel de producción caído: Enter no hace nada; hay que pulsar R o Reconnect dos veces ([bcb06b5](https://github.com/adramelech/MyXterm/commit/bcb06b5), [#104](https://github.com/adramelech/MyXterm/pull/104), [#124](https://github.com/adramelech/MyXterm/pull/124));
- confiar en una clave de host nueva en una sesión de producción ([fef3cb5](https://github.com/adramelech/MyXterm/commit/fef3cb5));
- abrir una sesión RDP o VNC marcada PROD ([5c7f4b9](https://github.com/adramelech/MyXterm/commit/5c7f4b9));
- pegar en un panel de producción: cualquier pegado con un salto de línea pregunta antes, porque un salto de línea ejecuta el comando ([#102](https://github.com/adramelech/MyXterm/pull/102)).

Algunas acciones dejan fuera la producción por defecto. La entrada múltiple (escribir a la vez en todos los paneles de una pestaña) omite los paneles PROD hasta que se incluyen con un segundo clic deliberado ([cd56c0b](https://github.com/adramelech/MyXterm/commit/cd56c0b)). Los túneles nunca eligen por su cuenta un host de transporte y nunca se inician automáticamente a través de un host PROD ([737b696](https://github.com/adramelech/MyXterm/commit/737b696), [387de43](https://github.com/adramelech/MyXterm/commit/387de43)). «Open all» en una carpeta pregunta antes si la carpeta contiene una sesión de producción ([4b07f1b](https://github.com/adramelech/MyXterm/commit/4b07f1b)).

Algunas modificaciones de una sesión de producción muestran los cambios exactos y exigen un segundo Save: cambiar a dónde se conecta (host, usuario, puerto, host de salto, clave o credencial), activar el reenvío del agente o rebajar su entorno ([b4ff64b](https://github.com/adramelech/MyXterm/commit/b4ff64b)).

## Dónde está escrito

Las reglas salen de la sección de seguridad en producción de la especificación de la interfaz ([UI_SPEC.md](https://github.com/adramelech/MyXterm/blob/main/docs/design/UI_SPEC.md)), que toda función debe cumplir. A 28 de noviembre de 2026 todavía no hay un archivo de políticas que pueda, por ejemplo, obligar a registrar la sesión en los paneles de producción. Está previsto.
