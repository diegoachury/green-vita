# Recuperación, plazos, mandos y grabación en xHome Lab

Anexo de [PLAN-XHOME-51](PLAN-XHOME-51.md). Describe el código que sigue a auto.9, previsto para auto.10. Todo lo medido aquí es de host, con datos sintéticos o con la captura del repositorio. Falta compilar para la consola y probar en ella. No se afirma ninguna mejora de fluidez.

## Resultado final de auto.9

**FAIL global para la prioridad del mando. Se mantiene apagada.** Las cifras las comunicó el coordinador del ensayo. Este repositorio no contiene los CSV. Fueron cuatro pasadas válidas de cuatro, 728 intervalos y cero filas perdidas. A es el control y B activa `xhome_input_priority`.

| Indicador agrupado | Control | Prioridad |
|---|---:|---:|
| Espera activa, p95 de máximos por intervalo | 24,146 ms | 3,083 ms |
| Entre consultas, p95 de máximos por intervalo | 39,641 ms | 6,898 ms |
| Esperas de al menos 16,667 ms | 49 | 0 |
| FPS medios | 58,66 | 56,83 |
| Edad local p95 | 56,788 ms | 65,326 ms |
| Rechazos | 139 | 165 |
| Congelaciones por desbordamiento | 13 | 17 |
| Pausas de al menos 100 ms | 41 | 50 |
| Pausa máxima | 410,635 ms | 1797,776 ms |

La segunda pareja (D2 y C2) dio 59,58 y 59,88 FPS, con una congelación en cada una. El mando espera menos, pero el video empeora en el total. Las esperas son máximos de cada segundo y no la latencia de cada pulsación.

Un primer registro de auto.8 mostró en un mismo segundo 532,901 ms de espera local, 534,981 ms de ensamblaje y 607,599 ms de CPU. No prueba qué causó la espera.

## Opciones nuevas

Todas están en `ux0:data/greenvita-lab/settings.json`, apagadas por defecto. Se leen al empezar cada sesión. Solo actúan en Mi consola y en una compilación Lab (`XHOME_LAB=1`). Ninguna activa a otra. El diagnóstico, TWCC y la adaptación tampoco las activan. En xCloud no tienen efecto.

| Clave | Qué cambia | Columna del CSV |
|---|---|---|
| `xhome_safe_recovery` | La espera de un cuadro clave termina cuando la cola del decodificador lo acepta. | `safe_recovery` |
| `xhome_arrival_deadlines` | Los plazos de reparación avanzan con la llegada de los paquetes. | `arrival_deadlines` |
| `xhome_input_edges` | Una pulsación corta se envía aunque otra muestra la haya reemplazado. | `input_edges` |
| `xhome_cap_advice` | Sugiere un límite de bitrate para la próxima conexión. | `cap_advice` |

**Activar.** Con la aplicación cerrada, respaldar `settings.json` y poner en `true` una sola clave. Al terminar la sesión, comprobar que su columna vale 1 en todas las filas y que las otras valen 0.

**Revertir.** Poner la clave en `false` o restaurar el respaldo y empezar otra sesión. No queda nada guardado fuera de ese archivo. El límite aceptado en Ajustes vive en memoria y se pierde al cerrar.

## Qué hace cada una

### Recuperación segura

Antes, la llegada de un cuadro clave cerraba el incidente aunque la cola lo rechazara. Los cuadros siguientes se decodificaban sin su referencia y nadie volvía a pedir otro si la red quedaba en silencio.

Con la opción activa:

- Un cuadro clave rechazado, dañado, incompatible o perdido por el decodificador no termina la espera. Los cuadros que dependen de él no llegan al decodificador.
- El hilo del decodificador retiene por su cuenta los cuadros ya encolados detrás de un cuadro clave perdido. Solo mira la generación de cola de ese cuadro clave. Una más nueva no se toca.
- Si la espera sigue abierta, el bucle de sesión ofrece otra solicitud 1 s después de la última. Hay ocho como máximo por episodio y solo con la conexión establecida. Todas pasan por la compuerta existente, con sus 280 ms tras un cuadro clave, 300 ms entre solicitudes y la protección de tormenta.
- La llegada de un cuadro clave rechazado anula una solicitud retenida, pero el mismo ciclo la vuelve a pedir. Sale 280 ms después de esa llegada. Se retrasa, no se pierde.

Límites. Un cuadro normal rechazado poco después de un cuadro clave se sigue tratando como antes: se oculta el daño y se decodifica lo que venga. Una solicitud puede salir hasta 280 ms más tarde si siguen llegando cuadros clave rechazados. La cola no crece.

### Plazos por llegada

Los plazos de 4 ms, 12 ms y de espera de reparación usaban la hora de proceso. Con el hilo atrasado, una reparación ya recibida podía estar en la cola mientras vencía su plazo.

Con la opción activa, el tiempo avanza hasta la llegada de cada paquete. Entre paquetes llega como mucho hasta el último datagrama leído. Cuando la cola queda vacía vuelve a ser la hora normal, así que el silencio sigue venciendo plazos. Cada plazo se ejecuta en su instante exacto antes de añadir el paquete siguiente. Vale igual para RTP y RTX. Un paquete sin sello de llegada no hace vencer nada. Los temporizadores de WebRTC pueden ir como máximo 250 ms por detrás de la hora real.

Límites. Los paquetes que siguen en el sistema o en el hilo de recepción no se ven. Con `input_priority` apagado la cola se vacía en cada pasada, así que el efecto se reduce al atraso entre la llegada y el proceso. La estimación de reparaciones de `rtx_timing` sigue usando la hora de proceso. Con la opción activa, `rtp_assembly_*`, `capture_to_arrival_*` y `stream_lag_*` parten de la llegada, y no se comparan directamente con las de la otra variante.

### Pulsaciones cortas

La muestra nueva del mando reemplaza a la que no se ha enviado. Si se pulsa y se suelta entre dos envíos, la consola no ve la pulsación. Con la opción activa, cada estado distinto de los botones espera su turno. Son ocho como máximo, de hasta 300 ms. Los sticks no se encolan y cada paquete lleva los más recientes. El estado final se envía siempre, así que un botón soltado no queda pulsado. Al pasar un límite se abandonan los estados intermedios, como antes. `input_edges_kept` cuenta los estados rescatados e `input_edges_lost` los abandonados. No cambia la prioridad de recepción ni la separación de 4 ms entre paquetes.

### Límite sugerido

Al terminar una sesión con la opción activa puede aparecer **xHome LAB · ≤ N kbps** en Configuración → Video. Aceptarlo lo aplica una sola vez, en la próxima conexión a Mi consola. Nunca sube el límite manual ni se guarda. Cambiar el límite manual borra la sugerencia.

- Baja un 30 % como máximo una vez por sesión. Exige cinco segundos malos entre los diez últimos útiles. Un segundo malo tiene sellos válidos, cola estimada de 120 ms o más y cuadros dañados por huecos.
- No cuentan los segundos con 50 ms o más de atraso local en el proceso o en la recepción.
- Recupera 500 kbps tras 120 segundos limpios con tráfico de al menos el 85 % del límite. Un segundo con rechazos o con espera de un cuadro clave no es limpio.
- Cinco segundos seguidos sin datos, con atraso local o sin tráfico descartan la evidencia anterior.
- No usa el RTT local ni deduce capacidad del tráfico. TWCC es un control aparte.

El coordinador repitió el cálculo sobre diez trazas, dos de ellas con límite y TWCC, y no obtuvo ninguna sugerencia. Los umbrales no se relajan sin evidencia nueva.

## Cambios sin opción

Estos se aplican siempre, también en xCloud. Conviene vigilarlos en la primera prueba de consola.

- El cuadro ensamblado se entrega a la cola del decodificador sin copiarlo. El grabador conserva su propia copia, porque lo usa otro hilo.
- El reloj del ensamblador comparte origen con el de recepción. Antes arrancaba con el primer paquete procesado.
- Si el hilo de grabación desaparece, el aviso es `REC ! I/O` y ya no `REC ! FIFO`.
- El CSV pasa de 129 a 173 columnas. Son unos 100 a 200 bytes más por segundo en memoria. El archivo se escribe al terminar, como antes.
- `compare_abba.py` trata `decode_errors` como el total acumulado que es. Antes sumaba ese total en cada fila. Los bloques publicados tenían cero errores y no cambian.

## Medición añadida

Las columnas están descritas en [METRICS-CSV-REFERENCE](METRICS-CSV-REFERENCE.md#xhome-lab-columns). Tres alcances que se confunden con facilidad:

- `send_flush_max_us` es la vaciada de envíos más larga, en todas las vueltas del bucle.
- `media_pass_max_us` es la pasada completa más larga, desde los eventos hasta el envío de NACK. No cuenta las vueltas que solo atienden al mando ni la fila del CSV.
- `pli_queued` es una solicitud entregada al motor WebRTC. `pli_sent` es la que salió por el socket. Ninguna confirma que la consola la recibiera.

La primera imagen tras un cuadro clave se cuenta solo si su propio cuadro entró en la cola con ese cuadro clave o después. Una imagen retenida por el decodificador no vale.

## Matriz de ensayos en consola

Un cambio por ensayo, mismo paquete, escena, red y límite de 5000 kbps. Orden A B B A. `input_priority` e `idr_admission` apagados en todos.

| Orden | Ensayo | B activa | Se acepta si |
|---:|---|---|---|
| 0 | Humo con todo apagado | nada | Arranque, audio, mando, grabación y cierre correctos. Comparable con auto.9 apagado. |
| 1 | Recuperación | `xhome_safe_recovery` | Bajan rechazos, congelaciones o pausas y ningún indicador de video empeora. |
| 2 | Plazos | `xhome_arrival_deadlines` | Igual que el anterior. Revisar también `grace_expired` y `dam_holes`. |
| 3 | Pulsaciones | `xhome_input_edges` | Sin botones atascados y sin empeorar el video. |
| 4 | Límite sugerido | `xhome_cap_advice` | Ver el procedimiento de red. |
| 5 | Grabación | ninguna | `rec_*` explica cualquier `REC !` o hueco. |

```sh
python3 docs/examples/compare_abba_input.py --flag safe_recovery A1.csv B1.csv B2.csv A2.csv
```

El analizador exige 182 intervalos por pasada, cero filas perdidas, opciones correctas y al menos 30 segundos con cambios de mando. Un mando mejor con video peor es FAIL. Los segundos sin imagen cuentan con cero FPS. La cola de red y el proceso local se informan por separado, junto con los segundos en que coinciden. Cinco ensayos por variante antes de promover algo.

### Red limitada con TWCC encendido y apagado

Es un ensayo aparte de los anteriores, con todas las opciones nuevas apagadas. Usa el limitador de la compilación Lab: 60 s libres, 60 s limitados y luego libre otra vez.

1. Elegir **xHome LAB · 2500 kbps** en Ajustes. Vale para una sesión.
2. Hacer dos sesiones con `"twcc_feedback": "Off"` y dos con `"On"`, en orden Off, On, On, Off. Jugar tres minutos en la misma escena.
3. Confirmar `twcc_enabled`, `lab_profile_kbps` y que `lab_limit_kbps` vale 2500 solo en el tramo central.
4. Comparar `lab_offered_kbps` antes, durante y después. Anotar los segundos hasta bajar al 110 % del límite, si ocurre, y los segundos hasta volver al caudal previo al quitarlo.
5. Anotar `repair_open_ms`, `repair_unshown_ms`, pausas y desconexiones en los tres tramos.
6. Repetir con 3500. Con 1500 se comprueba la salida y la reconexión, no la calidad.
7. Volver a `"Auto"` y poner el perfil en 0.

Para la sugerencia de límite, repetir el tramo de 2500 con `xhome_cap_advice` activo y TWCC en Off. Comprobar que no cambia nada durante la partida. Aceptarla, conectar y ver `requested_cap_kbps`. La conexión siguiente debe volver al límite manual.

## Pruebas de host

Sin Vita, cargo, red ni datos privados.

```sh
sh tools/xhome_host_tests.sh
```

`RUSTC` permite elegir el compilador. Compila y ejecuta en una carpeta temporal, porque al cerrar una sesión simulada se escribe el CSV en la ruta relativa `ux0:data/`. `rtc_host_test` necesita la variable `CARGO_PKG_VERSION`, que normalmente define cargo. La versión del paquete y los conjuntos que ejecuta la integración continua los decide el coordinador. Para un conjunto suelto:

```sh
work=$(mktemp -d)
CARGO_PKG_VERSION=host rustc --edition=2024 --test tools/rtc_host_test.rs -o "$work/rtc"
(cd "$work" && ./rtc --test-threads=1 rtc_session_tests)
rustc --edition=2024 --test tools/decode_host_test.rs -o "$work/decode"
(cd "$work" && ./decode --test-threads=1)
python3 -m unittest discover -s docs/examples -p '*_test.py'
```

`rtc_host_test` compila el transporte, la sesión, el receptor RTP, el bucle del worker, la compuerta de solicitudes y las métricas de producción. WebRTC, el socket y el decodificador son sustitutos escritos para la prueba. Por eso no valida el cifrado, ICE, la red ni `sceAvcdec`.

| Área | Qué comprueba | Resultado |
|---|---|---|
| Recuperación | Rechazo seguido de P y de un cuadro clave válido, daño, incompatible, perdido en el decodificador, silencio, desconexión, sesión nueva, límites y apagado | PASS |
| Plazos | 400 secuencias con pérdidas, reordenación, RTX y ráfagas dan el mismo ensamblaje con y sin cortes. Una reparación en la cola gana a su plazo y sin la opción lo pierde | PASS |
| Hilo del decodificador | Cuadros tras un cuadro clave perdido, generación nueva, sin textura y apagado | PASS |
| Mandos | Cinco pulsaciones de 4 ms con un bucle de 20 ms, pulso de la guía y estado final | PASS |
| Límite sugerido | Caducidad, silencio, atraso local, recuperación, suelo, techo y consentimiento | PASS |
| Grabación | 384 paquetes y el siguiente, 2 MiB, escritor desaparecido y huecos exactos | PASS |
| Analizador | Orden, opciones, ventanas, filas sin imagen, coincidencias y errores acumulados | PASS |
| Ajustes y sus claves | Comprobación de tipos con `serde` simulado. La lectura real del JSON no se ejecutó | NOT_RUN |
| Textos de Ajustes | Las mismas claves en los 19 idiomas | PASS |
| Pantalla de Ajustes y conexión | Solo análisis sintáctico | NOT_RUN |
| Compilación para Vita y ensayos físicos | A cargo del coordinador | NOT_RUN |

## Riesgos y pendientes

- La recuperación segura puede alargar una congelación. Cambia cuadros rotos por imagen detenida hasta el siguiente cuadro clave. Si la consola tarda en responder, se verá más tiempo parada.
- Los plazos por llegada pueden retener más un cuadro dañado cuando el hilo va atrasado. Vigilar la edad local.
- Las pulsaciones encoladas pueden salir hasta unos 28 ms tarde tras una pausa larga.
- `repair_*` mide hasta la publicación en la Vita, no la luz del panel.
- Falta ver en consola el coste de CPU de las columnas nuevas y de `send_flush_max_us`.
- Falta saber por qué se llena la cola del decodificador en las ráfagas. La nueva medición de espera por cuadro y por origen es para eso.
