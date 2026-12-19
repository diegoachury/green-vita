# Segunda fase de pruebas de xHome

Para el paquete de prueba independiente con grabación, panel en vivo y comparación de convertidores, consulta [GreenVita Lab](GREENVITA-LAB.md).

## Datos de partida

En GreenVita 0.5.47, tras descartar el arranque y la última fila, 182 intervalos de una partida por hotspot promediaron 51,1 cuadros/s. Hubo cola llena en 12 de los 14 intervalos por debajo de 30. Los tres controles en Inicio de Xbox por LAN a 3500, 5000 y 8000 kbps dieron respectivamente 56,8, 55,7 y 58,0 cuadros/s y p95 de edad local de imagen de 55, 60 y 83 ms. La edad local excluye el mando y el viaje por red. Cero alarmas en 126 filas LAN con el clasificador inicial. La muestra es exploratoria.

## Candidato experimental

1. Correlacionar el instante de recepción con SSRC, secuencia y timestamp RTP, en memoria acotada por sesión. Una retransmisión tiene numeración propia y puede bloquear el FIFO antiguo. Registrar también RTX con extensión TWCC. Usar un origen de reloj para el respaldo y contar los fallos. Medir la demora hasta procesar. Usar para el clasificador la cola de llegada al socket y daño confirmado, sin la deriva calculada al procesar. Omitir muestras con cobertura insuficiente. La carga anterior a recv todavía puede influir.
2. Conservar manual y observación. Agregar opción experimental exclusiva de xHome, apagada de origen. Aplicar el menor entre el límite manual y 5000 al iniciar. En Auto usar TWCC continuo si se negocia y hay informes posibles. Respetar On y Off. Solo el emisor decide si cambia el caudal en vivo. Sin renegociación, REMB ni reconexión forzada.
3. Memorizar en RAM una sugerencia para la siguiente conexión manual a la misma consola por tiempo limitado, invalidar al cambiar ajustes o red. Bajar 30 % una vez por episodio confirmado de 3/5 con cola ≥120 ms y daño. Suelo 500 o el manual inferior. Subir 500 tras 60 muestras activas estables sin sobrepasar el techo original. Sin actuación ante presión local aislada ni telemetría ausente.
4. Simular un cuello FIFO de bajada por datagrama, libre → 2500 → libre, 60 s por etapa. Medir lo ofrecido ANTES de limitar, descartes y demora. Comprobar la simulación en Mac con repetición y pruebas sintéticas. Un ensayo con Xbox requiere la misma limitación en el camino real, temporal, identificable y apagada por defecto. Comparar On y Off en la misma escena activa con igual SDP, alternando el orden. Exigir que solo con On el caudal ofrecido baje al 110 % del límite en 10 s y se recupere al liberar. Verificar coste con 20 Mbps. No equiparar una simulación a una prueba de radio móvil.

Antes de promover el modo, repetir en cinco sesiones independientes por brazo, medir los controles A/A, latencia de mando con cámara y 400 pulsaciones por brazo, estabilidad en LAN diez minutos y recuperación en hotspot. Mantener la versión oficial en la consola hasta autorización.

## Implementación 0.5.47-auto.2

La revisión del plan recomendó aislar el control de TWCC y evitar que la predicción de bitrate actúe al mismo tiempo. El paso 3 queda en observación. La aplicación no guarda la recomendación ni la aplica automáticamente al reconectar. El límite del SDP sigue fijo durante la partida. La decisión de ajustar el caudal en vivo corresponde a la Xbox.

En **Configuración → Video**, las dos opciones se excluyen. Ambas están apagadas al instalar sobre los ajustes de la versión oficial.

| Opción | Límite SDP | Informes con TWCC en Auto | Registro |
|---|---|---|---|
| Ambas apagadas | Manual | Desactivados en xHome | Métricas generales |
| Auto Balancer · diagnóstico | Manual | Desactivados en xHome | Añade clasificación y sugerencia |
| Auto Balancer · experimental | Hasta 5000 kbps, respetando el manual inferior | Continuos si se recibe la extensión | Añade clasificación y sugerencia |

Con TWCC forzado en Off, el modo experimental únicamente limita el máximo y registra. On conserva los informes. El cliente ofrece la extensión solo para video. La negociación de esa extensión no cambia entre los brazos de prueba. On y Off controlan la emisión de informes. El registro original de xHome a 5000 muestra 21 006 paquetes anotados y cero informes en Auto. En una segunda sesión con On, la versión oficial contó 15 082 paquetes anotados y 622 intentos de envío. Hasta 0.5.47 el contador se incrementaba antes del envío UDP. Ahora se cuenta el envío satisfactorio y se anotan los errores por separado.

La correlación por sesión de los instantes de llegada y la corrección de TWCC se comparten con la ruta de recepción de xCloud. Las preferencias de calidad y de activación de TWCC de xCloud se conservan. Falta una prueba de regresión de esa ruta en hardware.

### Cómo reproducir

El VPK de prueba compilado con la variable de entorno `XHOME_LAB=1` incluye la fila **xHome LAB**. Cada pulsación cambia entre 0, 3500, 2500, 1500, 20000 y 0 kbps. 0 desactiva el ensayo. El valor se consume una sola vez al iniciar WebRTC. Elegir el nivel justo antes de abrir Mi consola. Para salir, usar el menú rápido y cerrar la aplicación desde allí, así se guarda el CSV. Guardar una copia del CSV antes de la siguiente sesión.

Los primeros 60 s desde el primer paquete de video quedan libres. Del segundo 60 al 120 se limita la bajada UDP completa incluidos audio y retransmisiones, sumando 28 bytes de cabeceras IPv4 y UDP. La cola admite 200 ms, 2048 datagramas o 2 MiB, lo que ocurra primero. El enlace se libera al segundo 120. La subida no cambia. El Wi-Fi de la Vita transporta el caudal íntegro. Los controles pueden perder respuesta si se interrumpe el video.

| Campo de metrics.csv | Lectura |
|---|---|
| lab_profile_kbps, lab_limit_kbps, lab_elapsed_ms | Perfil elegido, límite actual y reloj del ensayo |
| lab_offered_kbps, lab_discarded, lab_queue_max_us | Caudal entrante antes de limitar, descartes y demora máxima impuesta |
| stamp_matched, stamp_missed, stamp_frames | Paquetes asociados a su llegada, ausencias y cuadros muestreados |
| process_delay_max_us | Demora máxima entre la llegada física o simulada y el procesamiento RTP |
| twcc_enabled, rtp_ext_twcc, twcc_sent, twcc_errors | Habilitación, paquetes anotados, informes entregados al socket y errores |
| auto_observe, auto_active, auto_valid | Clasificador en uso, modo adaptativo y validez del intervalo |
| auto_pressure, auto_local, auto_next_cap_kbps | Presión probable, saturación local y predicción sin aplicar |

Se omiten los cinco primeros intervalos, los de más de 1,5 s, los que carecen de cuadros ensamblados, tienen menos de cinco cuadros con hora de llegada, menos del 95 % de coincidencias o pausas del receptor de al menos 50 ms. El clasificador de esta versión exige daño por huecos para confirmar el pico de cola. El ejemplo de reproducción conserva la regla histórica en CSV anteriores que carecen de los campos de llegada.

### Simulación sin consola

Desde la raíz del proyecto ejecutar lo siguiente.

```sh
rustc --edition=2024 docs/examples/replay_downlink.rs -o /tmp/replay-downlink
/tmp/replay-downlink
```

La captura de referencia contiene 45 436 paquetes de video. Al reconstruir las cabeceras mínimas se ofrecieron 17 493 durante la fase limitada. La repetición pierde 0 % a 5000, 6,96 % a 3500, 22,75 % a 2500, 47,65 % a 1500 y 89,15 % a 200 kbps. Se recuperaron las marcas de todos los paquetes admitidos. El emisor grabado no puede reaccionar. La prueba omite audio y el coste de las extensiones de RTP. Una red de 200 kbps queda por debajo del suelo de 500 kbps del clasificador.

### Criterios antes del ensayo

Para considerar una reducción controlada, la mediana previa debe superar el 110 % del límite. Entre los segundos 61 y 71 se buscan cinco intervalos consecutivos por debajo de ese umbral. Al liberar, se buscan cinco intervalos consecutivos con al menos 80 % de la mediana previa en los 30 s posteriores. Si la carga de partida es insuficiente, el resultado es inconcluso. Comparar con el mismo recorrido sin informes antes de atribuir una respuesta a TWCC. Registrar descartes, desconexiones, atascos, carga del receptor y errores. La latencia USB del Mac incluye la captura y no sustituye una medición óptica.

## Primeras mediciones con el VPK de prueba

Dos sesiones de aproximadamente tres minutos en Inicio de Series X, una por perfil. La bajada se limitó dentro de la Vita. Los movimientos fueron alternancias de dirección. Las ventanas omiten la transición y están referidas al primer paquete de video.

| Perfil con TWCC | Entrada en s 15–60 | Entrada en s 71–120 | Entrada en s 151–180 | Cuadros/s en s 71–120 | Congelaciones por desbordamiento en s 71–120 |
|---|---:|---:|---:|---:|---:|
| 3500 kbps | 5419 | 2223 | 5265 | 55,2 | 10 |
| 2500 kbps | 5193 | 1412 | 4817 | 52,1 | 20 |

Los caudales medios de entrada se expresan en kbps e incluyen cabeceras y audio. Se correlacionaron las 147 517 marcas de tiempo sin ausencias. Se enviaron 6073 informes sin errores de envío registrados. La primera ventana de cinco intervalos bajo el 110 % del límite comenzó a los 2,6 s y 1,6 s respectivamente. La recuperación al 80 % comenzó a los 17,6 s y 30,6 s. El segundo perfil no cumplió el objetivo de 30 s. La regla de tres coincidencias en cinco filas nunca se activó en estas dos sesiones. Esperar esa señal para habilitar los informes perdería la transición inicial.

### Ráfagas en el decodificador

En s 71–120 a 2500 kbps el simulador registró cero descartes y la cola local rechazó 105 cuadros. Los segundos con cuadros de referencia IDR concentraron 104 de esos rechazos. El sentido de la relación es incierto porque un rechazo puede solicitar un IDR.

Para probar alternativas sin subir otro paquete a la Vita, ejecutar el ejemplo desde la raíz del proyecto.

```sh
rustc --edition=2024 --test docs/examples/replay_queue.rs -o /tmp/queue-tests
/tmp/queue-tests
rustc --edition=2024 -O docs/examples/replay_queue.rs -o /tmp/replay-queue
/tmp/replay-queue
```

El modelo usa el planificador real y simula los IDR. Se comparan 20 semillas. Con tiempos de Chrome, ráfagas añadidas y 15 ms por decodificación, ampliar el máximo de 6 a 8 durante 100 ms redujo la mediana de rechazos de 422 a 369. Las congelaciones modeladas se mantuvieron en 63 y el p95 de espera tras IDR subió de 74,5 a 93,2 ms. El aumento excede el margen de 15 ms. La cola permanente de 12 elevó esa espera a 125,0 ms. Se conserva la política de 6 de origen. El efecto en hardware de estas variantes queda sin medir.
