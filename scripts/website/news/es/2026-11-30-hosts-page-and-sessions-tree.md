---
title: La página Hosts y el árbol de sesiones
slug: hosts-page-and-sessions-tree
publish: 2026-11-30
summary: Donde se empieza en MyXterm: una página Hosts con tarjetas y vista de lista, y un árbol de sesiones con carpetas, iconos, arrastrar y soltar y deshacer.
image: assets/shots1120/hosts-dark.png
image_alt: Ventana Hosts en tema oscuro con la barra lateral Sessions y tarjetas etiquetadas PROD, STG y LAB.
image_caption: La página Hosts y la barra lateral Sessions en el tema oscuro. Datos de demostración ficticios.
source: f0871b475c7b
---

> Actualización del 5 de diciembre de 2026: MyXterm ya no es prealfa. Ahora es la versión candidata 0.1.0-rc.5, aún sin versión estable. Consulte las [notas de la versión](/docs/changelog).

MyXterm es un puesto de trabajo gratuito y de código abierto (Apache-2.0) para quien pasa el día en terminales: shells locales, SSH, transferencia de archivos, túneles y consolas serie en una sola ventana, para macOS, Windows y Linux. Está escrito en Rust sobre el toolkit GPUI y está en fase prealfa. Se desarrolla y se usa en macOS, las compilaciones para Windows y Linux salen de la CI, y aún no hay versión firmada. Estas publicaciones semanales recorren una parte de la aplicación cada vez, con enlaces a sus commits.

La primera trata del lugar donde se empieza: la lista de máquinas a las que uno se conecta.

## La página Hosts

La pestaña Hosts está fijada como primera pestaña. Llegó el 27 de noviembre de 2026 ([a18d5de](https://github.com/adramelech/MyXterm/commit/a18d5de)) y se rediseñó el 28 de noviembre ([8b14f13](https://github.com/adramelech/MyXterm/commit/8b14f13)). Cada sesión guardada es una tarjeta compacta con su nombre, la dirección y la cadena de saltos (`bastion01 › ops@192.0.2.30`), y una sola marca de entorno. Las tarjetas se agrupan por carpeta, y la cabecera de cada grupo resume lo que contiene, con producción primero.

Una regla importa más de lo que parece: un solo clic solo selecciona una tarjeta; el doble clic o Enter conectan. Un clic accidental no puede abrir una sesión de producción. Con más de 200 hosts la página pasa por defecto a una vista de lista virtualizada, con un selector Cards / List ([17d62a0](https://github.com/adramelech/MyXterm/commit/17d62a0)).

## El árbol de sesiones

La barra lateral muestra el mismo inventario como árbol. El 28 de noviembre pasó a usar un índice en caché ([4b07f1b](https://github.com/adramelech/MyXterm/commit/4b07f1b)). El índice solo se reconstruye cuando cambian el almacén, el filtro o el conjunto de carpetas contraídas, y el árbol se dibuja como una lista virtualizada de filas de 28 px. Con un inventario ficticio de 10 000 sesiones en 867 carpetas, construir el índice llevó unos 5 ms y cada pulsación en el filtro unos 0,09 ms de mediana en el Mac de desarrollo ([notas del benchmark](https://github.com/adramelech/MyXterm/blob/main/benchmarks/results/2026-11-28-session-tree-index/README.md)). El tiempo de fotograma en la aplicación en marcha aún no se ha medido, así que esa parte sigue siendo un objetivo.

Ese mismo día llegó el trabajo con carpetas:

- **Carpetas reales.** Las carpetas vacías existen por sí mismas. Cada creación, cambio de nombre, movimiento, desagrupación o borrado es una sola escritura en el archivo de sesiones, con un aviso Undo ([bb29d69](https://github.com/adramelech/MyXterm/commit/bb29d69), [9453a82](https://github.com/adramelech/MyXterm/commit/9453a82)).
- **Un borrado prudente.** Borrar una carpeta abre una hoja que cuenta sus sesiones, subcarpetas, sesiones PROD y pestañas abiertas. Indica que las credenciales no se borran, y Cancel es la opción por defecto.
- **Arrastrar y soltar** una sesión, una carpeta o una selección múltiple (Cmd/Ctrl-clic, Mayús-clic), además de «Move to…», cortar y pegar, despliegue automático al pasar por encima y Escape para cancelar ([573219b](https://github.com/adramelech/MyXterm/commit/573219b)). Soltar una carpeta dentro de sí misma se rechaza. «Lock the session tree» en Settings bloquea todos los movimientos.
- **Un icono por tipo de conexión.** SSH, mosh, Telnet, shell local, serie, RDP, VNC, SFTP y FTP tienen cada uno su glifo, y la descripción emergente dice «Telnet · not encrypted» con palabras ([964923b](https://github.com/adramelech/MyXterm/commit/964923b)).

El árbol funciona por completo desde el teclado. Las flechas mueven la selección, Izquierda y Derecha contraen y despliegan, Enter abre, Mayús+F10 abre el menú de la fila, y al escribir se vuelve al filtro.

## Lo que falta

A 28 de noviembre de 2026, las carpetas no transmiten ajustes por defecto a sus sesiones. El conjunto de iconos tampoco ha pasado aún su comprobación visual en todos los tamaños y temas. Ambas cosas se siguen en [features.toml](https://github.com/adramelech/MyXterm/blob/main/docs/features.toml) (SESS-002).
