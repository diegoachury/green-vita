# greenvita-51 · Perfiles de Mi consola

Desde auto.13, abre **Configuración → Video** y toca la fila **xHome**. También puedes seleccionarla con la cruceta y usar izquierda, derecha o X. El cambio se guarda y se aplica en la próxima conexión a tu Xbox. La fila muestra el tope efectivo y el estado de TWCC. Si el límite general es menor, se respeta. El ajuste de xCloud sigue siendo independiente.

| Perfil | Para qué sirve | Tope de video | Informes de transporte con TWCC en Auto | Recuperación en Lab |
|---|---|---:|---|---|
| Default | Recupera las preferencias que usabas antes del cambio | Manual, 5000 kbps de fábrica | Conserva el ajuste previo de xHome | Conserva los ajustes previos |
| Balance | Recomendada para uso diario y redes variables | Hasta 5000 kbps | Cada 60 ms con paquetes nuevos | Reintentos acotados |
| Extreme | Prioriza continuidad cuando el enlace es muy débil | Hasta 2500 kbps | Objetivo de 50 a 100 ms según el tráfico recibido | Reintentos acotados |

**Extreme baja el detalle para reducir el riesgo de una ráfaga demasiado grande.** Si la conexión es buena, empieza con Balance. Cambiar de perfil cancela el límite de laboratorio pendiente y la sugerencia de caudal de un solo uso. El simulador se activa por separado en xHome LAB y debe marcar 0 kbps al jugar normalmente.

Un ajuste explícito de TWCC en Off sigue teniendo prioridad. Los perfiles Balance y Extreme dejan apagadas la prioridad del mando, la admisión experimental, los plazos por llegada, la captura de pulsaciones breves y la sugerencia de tope de una sola sesión. Las preferencias previas se conservan en Default. Las opciones de diagnóstico y adaptación manual aparecen en ese perfil.

## Qué se ha aprovechado de otros proyectos

- [WebRTC · generador de informes de transporte](https://webrtc.googlesource.com/src/+/refs/heads/main/modules/remote_bitrate_estimator/transport_sequence_number_feedback_generator.cc) limita la frecuencia de los informes en función del caudal. En Extreme se usa como aproximación el caudal de video del intervalo anterior y se presuponen 100 bytes por informe y un presupuesto orientativo del 5 %. Se limita el intervalo a 50–100 ms y se mantienen 60 ms al iniciar o en silencio. La descarga medida no da la capacidad de subida. La Xbox sigue controlando el codificador.
- [Moonlight · recuperación del decodificador](https://github.com/moonlight-stream/moonlight-common-c/blob/master/src/VideoDepacketizer.c) distingue entre recibir una imagen clave y procesarla correctamente. Balance y Extreme aprovechan la recuperación de Lab que observa si se admitió y perdió la imagen clave. Se registran por separado el cierre de la reparación y la publicación del cuadro.
- [GStreamer · rtpjitterbuffer](https://gstreamer.freedesktop.org/documentation/rtpmanager/rtpjitterbuffer.html) acota los reintentos y distingue pérdida, retraso y retransmisión. Mantenemos separados sus contadores equivalentes y los de la cola local. El ensayo anterior de plazos de reparación por llegada aumentó las congelaciones. Se descartó activarlo por defecto.

Los resultados de las [mediciones de auto.11](RESULTADOS-XHOME-51.md) aislaron TWCC. No validan por sí solos la combinación de TWCC, recuperación y techo de los perfiles nuevos. El límite de video es una solicitud al emisor y no incluye audio ni control. El simulador solo limita la descarga dentro del cliente.

## Registro local de cuatro sesiones

Al cerrar normalmente una transmisión, Lab guarda los valores numéricos en `ux0:data/greenvita-lab/`. Se mantiene el último `metrics.csv` y los anteriores `metrics.1.csv`, `metrics.2.csv` y `metrics.3.csv`. Una sesión vacía no los desplaza. Los CSV anteriores al cambio pueden conservar el esquema de 181 columnas hasta rotar. La captura es independiente de la barra y de REC. No hay envío automático de registros.

El intervalo habitual es un segundo. Se guardan hasta 20 000 filas en memoria y se escribe al salir mediante un archivo temporal y un búfer de 8 KiB. El pie informa de las filas descartadas. Si la app se cierra a la fuerza, se puede perder la sesión en curso. Ante una interrupción durante la rotación, revisa también los CSV numerados. [startup.txt](GREENVITA-LAB.md#registro-de-arranque) conserva hasta ocho intentos de xHome sin imagen. Evita compartir la carpeta completa, los ajustes, los SDP y los archivos de autenticación.

Las seis columnas añadidas a las 181 previas son `xhome_preset` (0 otro servicio, 1 Default, 2 Balance, 3 Extreme), `session_elapsed_ms`, `rx_kbps`, `tx_kbps`, `twcc_interval_ms` y `sample_ms`. El intervalo TWCC es el objetivo de envío. Para confirmar actividad comprueba también `twcc_sent`, `twcc_errors` y los sellos de llegada. La cola de audio se mide ahora sobre el PCM en SDL. Los intervalos entre paquetes TWCC se asignan al segundo en que ocurrieron.

Con Python 3, desde la raíz del repositorio, se pueden comparar los CSV nuevos guardados en el Mac.

```sh
python3 docs/examples/xhome_profiles.py metrics.csv metrics.1.csv
```

El informe calcula FPS por tiempo real incluyendo intervalos sin imágenes. Se excluyen los cinco primeros segundos de partida. La edad p50, p95 y p99 usa una muestra por intervalo con imagen. La espera del mando, el procesamiento y la decodificación usan máximos por intervalo. Ninguna de estas cifras mide por sí sola el tiempo total entre pulsar un botón y ver la respuesta. Al comparar perfiles usa igual escena, red, duración, HUD y grabación. Comprueba las pausas y el caudal de video junto a los FPS.

## Comprobación del costo de los indicadores

En el Mac de desarrollo se alternaron 2000 pares por tamaño en Rust optimizado después de 200 pares de calentamiento. Los intervalos sintéticos usaron la misma entrada para ambas rutinas. El cálculo de mediana y máximo dio idénticos resultados. Se reutiliza la memoria de la lista y se selecciona la mediana sin ordenar la lista completa.

| Intervalos por lote | p50 / p95 / p99 previos en ns | p50 / p95 / p99 actuales en ns |
|---:|---:|---:|
| 64 | 1083 / 2292 / 2416 | 333 / 750 / 958 |
| 512 | 7500 / 9000 / 9500 | 1333 / 1792 / 2000 |
| 1024 | 12583 / 16375 / 18666 | 1709 / 2458 / 2791 |

Esta pequeña operación se ejecuta al tomar la muestra. La diferencia en microsegundos del Mac no permite predecir una mejora de FPS en la Vita.

## Validación física del 19 de diciembre

En auto.13 se hizo un recorrido por perfil en Diablo IV con Xbox Series X y Vita a 1280 × 720. Se repitieron 48 movimientos en la misma zona con la barra mínima visible, sin grabar. Se limitó la descarga a 3500 kbps entre los segundos 60 y 120. Los FPS se calculan por tiempo transcurrido. Una sesión por perfil sirve para elegir un punto de partida. Hace falta repetir con más juegos para extrapolar. La única modificación de auto.14 en el código de la aplicación es el tamaño y contraste de la fila del selector.

| Perfil | FPS previos | FPS durante el límite con transición | Pausas ≥250 ms | Peor pausa | FPS estables | Edad local p95 estable |
|---|---:|---:|---:|---:|---:|---:|
| Default | 59,47 | 30,82 | 11 | 5961 ms | 34,98 | 85,43 ms |
| Balance | 59,93 | 58,93 | 1 | 934 ms | 59,71 | 49,24 ms |
| Extreme | 59,61 | 58,00 | 2 | 379 ms | 57,67 | 88,20 ms |

La columna de transición incluye los 60 intervalos cuyo cierre cae entre el segundo 61 incluido y el 121 excluido. Las dos columnas siguientes usan el mismo período. El tramo estable comprende los segundos 71 a 119. En ese tramo, Default, Balance y Extreme recibieron respectivamente 2849, 2629 y 1961 kbps de video y tuvieron 9, 0 y 2 pausas de al menos 250 ms. Al quitar el límite, en los 29 primeros intervalos completos Balance presentó 3 pausas largas y Default y Extreme ninguna. La recuperación de caudal sigue siendo una prioridad de mejora.

La oferta previa de Extreme era de 2559 kbps, por debajo del límite simulado. Muestra el efecto de empezar con un techo menor. No prueba una reacción más rápida a una saturación ni mide la calidad de una red móvil real. Su cola local rechazó 35 cuadros en el tramo estable, frente a 1 de Balance y 20 de Default. Por ello se eligió Balance para uso diario.

Se verificaron las 187 columnas y las 464 filas, sin descartes del registro, sin fallos de correlación de sellos y sin errores de envío TWCC registrados. Los CSV de las tres partidas y la sesión anterior se conservaron en la Vita. La comparación byte a byte se hizo al cerrar cada transmisión.
