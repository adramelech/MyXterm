---
title: Desde RC1: etiquetas de entorno propias, cambio de contraseñas y más correcciones
slug: since-rc1-labels-and-password-changes
publish: 2026-12-03
kind: announcement
summary: Etiquetas de entorno propias, Change y Forget para contraseñas guardadas, pegado más estricto en PROD y arreglos de RDP. Ya en las preliminares; luego en RC2.
source: e790c9a5a601
---

Todo lo que sigue se fusionó en la rama principal el 3 de diciembre de 2026, después de compilar [RC1](/news/release-candidate-1). Está en la versión preliminar más reciente, [preview-1843de1](https://github.com/adramelech/MyXterm/releases/tag/preview-1843de1), y estará en RC2. RC2 está en preparación y todavía no se ha publicado. Dos de estos cambios se pidieron en [GitHub Discussions](https://github.com/adramelech/MyXterm/discussions); gracias.

## Novedades

- **Etiquetas de entorno propias** ([#105](https://github.com/adramelech/MyXterm/pull/105), pedido en [#86](https://github.com/adramelech/MyXterm/discussions/86)). **Settings → Hosts → Environment labels** añade etiquetas como DEV, QA o el nombre de un cliente, cada una con un color y un interruptor **production-like** («como producción»). Una etiqueta marcada como producción recibe todas las salvaguardas de PROD: la protección de pegado, sin reconexión automática, la franja de PROD. PROD sigue integrada. Si el archivo de etiquetas no se puede leer, todas las etiquetas propias cuentan como producción hasta que se pueda, y un aviso lo indica.
- **Cambiar y olvidar una contraseña guardada** ([#101](https://github.com/adramelech/MyXterm/pull/101), pedido en [#87](https://github.com/adramelech/MyXterm/discussions/87)). En el editor de sesiones, bajo **Sign in with**: **Change password…** abre dos campos enmascarados, y **Forget password** necesita dos pulsaciones y borra la contraseña del llavero del sistema operativo. La ventana Credentials nombra sus botones de la misma forma.
- **Option as Meta** en macOS (la tecla Option izquierda, la derecha o ambas) y **Alt as Meta** en Windows y Linux, desactivados por defecto ([#106](https://github.com/adramelech/MyXterm/pull/106)).
- **Move Tab Left** y **Move Tab Right** en el menú Window de macOS ([#106](https://github.com/adramelech/MyXterm/pull/106)).

## Corregido

- **Remember this password tras un error al escribir.** Si se marcaba, se escribía una contraseña incorrecta y después la correcta, no se guardaba nada. Ahora la marca se mantiene en el segundo intento ([#101](https://github.com/adramelech/MyXterm/pull/101)).
- **Protección de pegado en PROD.** Un solo comando terminado en un salto de línea llegaba directamente a una sesión PROD y se ejecutaba allí. Ahora PROD pregunta antes de cualquier pegado con un salto de línea, sea del tipo que sea ([#102](https://github.com/adramelech/MyXterm/pull/102)).
- **RDP tras cambiar de tamaño.** Un escritorio xrdp podía quedarse en negro después de cambiar el tamaño de la pestaña ([#97](https://github.com/adramelech/MyXterm/pull/97)).
- **Archivos grandes por el portapapeles RDP.** Un archivo de 16 MB nunca llegaba, y no aparecía ningún error. Ahora los archivos grandes llegan, la pestaña muestra el progreso y, si algo falla, el aviso nombra el archivo y el motivo ([#103](https://github.com/adramelech/MyXterm/pull/103)).
- **Nombres de usuario RDP con espacios** o letras no latinas, como una cuenta de Windows «John Smith», se rechazaban ([#117](https://github.com/adramelech/MyXterm/pull/117)).
- **Shift+F10** llega ahora al programa del terminal; **Cmd-clic** en una dirección web sin formato pregunta antes de abrirla; un filtro que deja un solo host guardado lo abre con **Enter**, salvo que sea PROD; cerrar un shell local inactivo ya no pide confirmación ([#106](https://github.com/adramelech/MyXterm/pull/106)).
- La ventana About muestra el nuevo icono Trail ([#110](https://github.com/adramelech/MyXterm/pull/110)).

## Sin probar todavía

Esto se comprobó con pruebas automáticas, no a mano en la aplicación en marcha:

- la página de ajustes de etiquetas en pantalla, en los temas oscuro, claro y de alto contraste;
- Change y Forget, y la secuencia de Remember tras un error al escribir, con cualquiera de los dos motores SSH;
- la protección de pegado en una sesión PROD real, y en Windows y Linux;
- la copia de archivos grandes contra un servidor Windows (la corrección del cambio de tamaño con xrdp se probó contra un xrdp real en la CI);
- Option as Meta con un teclado real, y los nombres de usuario RDP con espacios en el cliente propio de Windows y en Remmina.

¿Ha probado la versión preliminar? Cuéntenos qué funciona y qué no en [GitHub Discussions](https://github.com/adramelech/MyXterm/discussions).
