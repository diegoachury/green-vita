# greenvita-51 en conexiones lentas

El resultado final de auto.9 y la fase siguiente están en [Recuperación, plazos, mandos y grabación](XHOME-51-RECUPERACION.md), con la matriz de ensayos, la activación y las pruebas de host.

Las mediciones en la consola de auto.10 y auto.11 se recogen en [Resultados físicos de greenvita-51](RESULTADOS-XHOME-51.md).

## Objetivo y criterios de decisión

Fable 5.2 y GPT-6.3 Astra coincidieron en separar el arranque, el transporte, el decodificador y la escritura de archivos. El criterio de jugabilidad es poder mover al personaje sin cortes largos ni retraso acumulado. En cada prueba se mantienen la resolución, la escena, la red y el límite de video. Cambiar de red requiere una nueva referencia.

La referencia móvil de 182 intervalos tuvo 51,1 FPS, 337 rechazos y 42 congelaciones por desbordamiento. Para aumentar más de un 200 % el tiempo medio por incidente a igual exposición, la tasa debe caer por debajo de un tercio. Se usa la duración dividida entre el número de incidentes como estimación. Si no hay incidentes se informa la duración observada sin cortes.

| Indicador móvil | Referencia | Objetivo exploratorio |
|---|---:|---:|
| Congelaciones por desbordamiento en 182 intervalos | 42 | ≤13 |
| Rechazos en 182 intervalos | 337 | ≤112 |
| Intervalos con menos de 30 FPS | 14 | ≤4 |
| FPS medios | 51,1 | ≥51,1, con una fuente de 60 FPS |
| Edad local p95 | 80,0 ms | ≤80,0 ms |

Los tres primeros objetivos son independientes. Para aceptar una mejora hay que comprobar también calidad visual, resolución, fluidez y respuesta del mando. La edad local empieza al encolar el cuadro en la Vita. No incluye el tiempo que tarda la orden en llegar a la Xbox, el juego en reaccionar o la red en devolver la imagen. El límite de 60 FPS deja un margen del 17,4 % en la media. No hay una escala única que permita sumar mejoras de bitrate, FPS y calidad.

## Cambios de auto.8

| Área | Implementación | Cómo verificar |
|---|---|---|
| Inicio de sesión, Fable | xHome conserva los candidatos ICE cuando falla el establecimiento de conexión. Esperas programadas de 0,5, 1 y 2 segundos, hasta tres reintentos, ventana de planificación de 15 s y hasta 32 candidatos al reencolar. Se cancela el trabajo al salir. Se excluyen respuestas HTTP, errores de cuerpo y resultados inciertos. | Medir conexiones exitosas y tiempo hasta la primera imagen. Un reintento puede añadir espera. No afecta al bitrate durante la partida. |
| Cola del decodificador, Astra | En la variante B, los cuadros invalidados por un cuadro clave se excluyen de la profundidad útil. Se mantiene el máximo normal de seis cuadros útiles y el límite físico de doce. Un IDR rechazado por falta de espacio exige esperar a otro válido. | Registrar rechazos, congelaciones, edad local, huecos, solicitudes y errores. Solo se activa en xHome en la compilación Lab con `xhome_idr_admission` en `true`. Es independiente de TWCC y está apagado por defecto. |
| Medición, integración | El CSV registra `idr_admission`, `present_gap_max_us` y `present_gap_100ms`. La pausa se cuenta al volver a presentar una imagen y cruza los límites de segundo. | Un corte sin recuperación queda fuera del máximo. Registrar por separado desconexiones y filas sin imágenes. Se mide la publicación de cuadros, no la luz del panel. |
| Grabación local | El canal de escritura acepta 384 paquetes frente a 96. El límite de datos sigue en 2 MiB, aparte de las estructuras del canal. Los indicadores pueden avanzar con el audio si el video lleva 250 ms detenido. | El ensayo de host acepta tres segundos simulados a 5 Mbps más audio con el escritor detenido. No garantiza cuatro veces más velocidad de tarjeta. Una escritura prolongada o un bitrate alto todavía pueden agotar la cola. |

La prueba de auto.7 en una partida real produjo un MKV interrumpido por FIFO de 26,96 s y otro guardado de 32,78 s. Ambos se decodificaron con video H.264 a 1280 × 720, audio Opus e indicadores ASS. Después de reanudar se conservó el orden de los tiempos en las tres pistas. El segundo clip tuvo un hueco de 2,084 s entre imágenes, con audio continuo en ese tramo. Un archivo reproducible puede tener cortes. El error FIFO agrupaba cantidad de paquetes y bytes, así que falta distinguir qué límite falló en esa ejecución.

## Ensayo en consola

1. Respaldar los ajustes de Lab. Mantener la versión oficial y sus datos separados. Usar 5000 kbps, TWCC Auto, sin adaptación, barra, diagnóstico ni grabación.
2. Seleccionar una zona segura y repetir el mismo patrón de 64 desplazamientos de 510 ms, espaciados 2,85 s. Evitar botones de interacción. Confirmar la escena antes y después.
3. En la misma compilación ejecutar A1, B1, B2 y A2. A usa la admisión anterior y B la experimental. Guardar el CSV de cada partida antes de iniciar la siguiente. Restaurar los ajustes al terminar.
4. Comparar los intervalos 10 a 191 con `python3 docs/examples/compare_abba.py A1.csv B1.csv B2.csv A2.csv`. Conservar los intentos interrumpidos como fallos, sin rellenar huecos. Para continuar se exigen menos rechazos, sin aumentar congelaciones, pausas de 100 ms, errores de decodificación ni edad local p95. Revisar también la calidad y el ritmo de entrada. Un bloque ABBA es exploratorio.
5. Repetir en el hotspot real con al menos cinco sesiones útiles por variante y controles de calidad. No promover B por un único ensayo ni extrapolar de Wi-Fi a datos móviles.
6. Probar por separado grabación y pausas de más de 12 s. Medir huecos entre paquetes de cada pista y reproducir el archivo. Conservar los clips solo en los dispositivos del usuario.

## Simulación de bajada

Compilar con `rustc --edition=2024 -O docs/examples/bursty_downlink.rs -o /tmp/replay-net` y ejecutar `/tmp/replay-net`. Se usa el limitador de producción con una cola de 200 ms durante 58 segundos. Se añaden 160 kbps para audio y control y 28 bytes por paquete de video. El video de 60 FPS tiene un cuadro clave por segundo. Cada escenario se repite agrupando las entregas cada 1 o 120 ms. El p95 solo incluye paquetes entregados y suma espera de agrupación y de enlace.

| Enlace en kbps | Video de prueba en kbps | Pérdida con lotes de 1 ms | p95 con lotes de 1 ms | p95 con lotes de 120 ms |
|---:|---:|---:|---:|---:|
| 200 | 500 | 52,96 % | 199,20 ms | 272,76 ms |
| 750 | 500 | 0 % | 38,96 ms | 139,00 ms |
| 1500 | 1000 | 0 % | 31,58 ms | 126,55 ms |
| 2500 | 1800 | 0 % | 35,33 ms | 129,63 ms |
| 3500 | 2500 | 0 % | 32,08 ms | 127,35 ms |

A 2500 kbps, intentar enviar video fijo de 5000 kbps produjo 49,17 % de descartes con lotes de 1 ms. Bajar el video del modelo a 1800 evitó esos descartes, pero la agrupación de tráfico aún elevó el p95 a 129,63 ms. Es una prueba de sensibilidad con emisor fijo. No mide la reacción de la Xbox, la red celular, los FPS ni la calidad de imagen. A 200 kbps ni siquiera cabe el piso de video de 500 kbps. La meta en ese caso es poder salir y reconectar.

En las pruebas anteriores con Xbox y TWCC activo, al limitar a 3500 y 2500 kbps se observaron 10 y 20 congelaciones en los intervalos de 71 a 120 s, con caudales ofrecidos de 2223 y 1412 kbps. El siguiente control de red debe alternar TWCC encendido y apagado sobre la misma escena. Medir el caudal antes de limitarlo, la recuperación al retirar el límite y las desconexiones. El diagnóstico no fuerza el bitrate sugerido para la siguiente conexión.

## Resultado del bloque ABBA en auto.8

**FAIL para activar la variante B.** Se mantuvo la política de control. Cada pasada registró 182 intervalos útiles, con 64 movimientos en una misma zona de la partida, sin grabación, sin barra ni diagnóstico. Se verificaron 1280 × 720, reloj de CPU de 444 MHz, bus de 222 MHz y el mismo límite de video. Ninguno de los cuatro CSV perdió filas. El Wi-Fi y la actividad de la escena variaron. La posición inicial del personaje pudo desplazarse entre pasadas.

| Indicador | A1 | B1 | B2 | A2 | A agrupado | B agrupado |
|---|---:|---:|---:|---:|---:|---:|
| FPS medios | 56,65 | 49,29 | 56,59 | 56,38 | 56,52 | 52,94 |
| Video medio en kbps | 4910 | 4896 | 4856 | 4865 | 4887 | 4876 |
| Edad local p95 en ms | 66,29 | 69,46 | 67,93 | 65,61 | 66,29 | 69,25 |
| Rechazos | 189 | 634 | 129 | 190 | 379 | 763 |
| Congelaciones por desbordamiento | 24 | 49 | 29 | 22 | 46 | 78 |
| Pausas de al menos 100 ms | 51 | 103 | 60 | 57 | 108 | 163 |
| Pausa máxima en ms | 466 | 2476 | 502 | 634 | 634 | 2476 |
| Errores de decodificación | 0 | 0 | 0 | 0 | 0 | 0 |

B1 tuvo 63 intervalos con picos de cola estimada superiores a 120 ms frente a 25, 25 y 27 en A1, B2 y A2. También registró un máximo de 533 ms de espera local para procesar un paquete. No se puede atribuir toda la regresión a la política de cola ni toda la espera a la red. Incluso en B2, con 129 rechazos, se contaron más congelaciones que en cualquiera de los controles. El caudal medio cambió menos del 0,3 % entre los grupos.

En el control, 374 de 379 rechazos coincidieron en el mismo segundo con al menos un cuadro clave admitido. La agregación por segundo no determina qué evento ocurrió primero. Para la siguiente iteración conviene medir por cuadro la espera entre recepción y procesamiento, la duración de cada solicitud de reparación y el tiempo hasta volver a presentar una imagen. Usar esa información para evitar trabajo obsoleto en ráfagas, sin desechar referencias H.264 necesarias. Mantener separado el ensayo de adaptación de la Xbox. Este resultado no establece una mejora en datos móviles.

### Grabación con auto.8

**PASS de guardado y reanudación en una muestra.** Con la política anterior, la barra visible y grabación local, se hicieron 32 movimientos y una pausa de unos 16 segundos. El archivo se guardó y se decodificó completo. Contenía 3224 imágenes H.264 a 1280 × 720, 3182 paquetes Opus y 64 líneas ASS espaciadas exactamente un segundo. El video duró 63,78 segundos. No se repitió el error FIFO.

**Continuidad pendiente.** El mayor hueco entre imágenes fue de 2135 ms y terminó con un cuadro clave. El mayor intervalo entre paquetes de audio fue de 139 ms. Las marcas de tiempo crecieron en las tres pistas. El resultado no descarta pausas largas de almacenamiento ni identifica la causa del hueco de imagen. Para separarlas hay que registrar descartes antes del grabador, duración de escrituras y ocupación del canal. Las grabaciones y las trazas originales se conservaron en privado.

## Recuperación segura en auto.10

**PASS exploratorio de la comparación, sin activación por defecto.** En la versión `37291df` se alternaron control, recuperación, recuperación y control. Cada pasada usó 182 intervalos de Diablo IV, 64 movimientos de stick, 1280 × 720, Wi-Fi de casa y 5000 kbps de límite. La prueba se hizo sin grabación, panel, adaptación, diagnóstico ni otras variantes. Los cuatro registros cerraron sin perder filas.

| Indicador | E1 | F1 | F2 | E2 | Control | Recuperación |
|---|---:|---:|---:|---:|---:|---:|
| FPS medios | 58,45 | 59,86 | 58,96 | 58,59 | 58,52 | 59,41 |
| Edad local p95 en ms | 55,28 | 34,46 | 52,28 | 51,31 | 55,28 | 46,99 |
| Rechazos | 37 | 7 | 59 | 88 | 125 | 66 |
| Congelaciones por desbordamiento | 6 | 1 | 3 | 1 | 7 | 4 |
| Pausas de 100 ms o más | 15 | 2 | 19 | 17 | 32 | 21 |
| Pausas de 250 ms o más | 5 | 0 | 2 | 5 | 10 | 2 |
| Pausa máxima en ms | 673,19 | 162,35 | 667,83 | 460,64 | 673,19 | 667,83 |
| Máximo de cola estimada en ms | 393,10 | 144,33 | 188,90 | 468,95 | 468,95 | 188,90 |

F1 no necesitó reintentos y F2 registró 30. La menor presión de red en las dos pasadas con recuperación impide aislar el efecto del cambio. El tiempo observado por pausa larga pasó de 36,4 a 182 segundos. La pausa más larga apenas cambió. Repetir con perturbaciones controladas antes de generalizar a una conexión móvil.

Se puede repetir el cálculo principal con `python3 docs/examples/compare_abba_input.py --flag safe_recovery E1.csv F1.csv F2.csv E2.csv`. Para las pausas largas, sumar `present_gap_250ms` de los intervalos 10 a 191, ambos inclusive. Los registros y clips permanecen en el equipo de prueba.
