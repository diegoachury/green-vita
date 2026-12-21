# greenvita-51 para Xbox remota

Desde 0.5.47-auto.6, greenvita-51 actualiza GreenVita Lab con el mismo identificador `GVLAB0001` y el mismo directorio `ux0:data/greenvita-lab/`. El paquete `greenvita-51.vpk` mantiene esta separación tanto al compilar en local como en GitHub Actions. La aplicación oficial conserva sus propios datos y su icono.

## Galería en greenvita-51 0.5.55

En la pantalla inicial abre **Galería**, debajo de **Mi consola**. Filtra por **Todo**, **Fotos** o **Videos**. Toca una miniatura para abrirla. En un video usa **Reproducir**, **Pausa** y **Reanudar**, o pulsa X con ese control seleccionado. La pausa conserva la posición de imagen y audio. Al cerrar el visor se vuelve al inicio del clip.

Para descargar un original, conecta el teléfono a la misma red privada de confianza. Elige **Compartir por Wi-Fi**, escanea el QR y solicita la descarga. Confirma en la Vita solo la solicitud que acabas de hacer. El enlace local permite una sola transferencia, caduca tras 120 segundos de espera y se cancela al volver. La conexión HTTP no cifra el archivo.

La galería lee los archivos de la carpeta propia del fork. La actualización conserva los clips antiguos. Los intervalos sin imágenes que ya estaban en un MKV siguen presentes durante la reproducción.

## Pruebas de resolución, audio y pantalla en auto.18

En **Mi consola → Balance**, inicia una sesión sin marcadores para obtener la referencia. Cierra la sesión desde la aplicación y conserva juntos `metrics.csv`, `recovery.csv` y `stream51.txt` de `ux0:data/greenvita-lab/` antes de volver a conectar. El último archivo se actualiza al cierre en Balance. Si la sesión termina a la fuerza o se usa otro perfil, podría quedar un informe anterior.

Para una comparación crea un solo archivo vacío de la tabla en esa carpeta antes de conectar. Mantén los demás experimentos apagados y no cambies los archivos durante la conexión. Comprueba en el informe que `conflict=0` y que se activó la opción elegida. Retira el archivo al terminar y vuelve a conectar para regresar al control.

| Archivo de prueba | Cambia | Qué revisar |
|---|---|---|
| `540p51.on` | Solicita 960×540 al crear la sesión y al enviar la preferencia de vídeo. | `asked540_session` y `asked540_channel` prueban la solicitud local. Confirma el resultado con `sps_valid`, `sps_changes`, `sps_first`, `sps_last` y las dimensiones del CSV. |
| `audio51.on` | Intenta rellenar la reproducción por debajo de 40 ms de cola. Mantiene el reordenamiento de 80 ms y los paquetes originales del grabador. | Compara `audio_empty` y `audio_quiet_ms` de ambos informes, el relleno `audio51_fill_ms` y la cola del CSV. El campo homónimo de vaciados del CSV depende de la observación ampliada. |
| `vsync51.on` | Pide mostrar la imagen al siguiente refresco en la ruta directa. | Verifica `vsync51_handed`, `vsync51_failed`, `vsync51_gave_up` y `vsync51_no_buffer`. Los contadores de espera y coincidencia de refresco son estimaciones. Una entrega puede reemplazarse antes de ser visible. |

El banco independiente `srtp51.once` activa una medición local de paquetes sintéticos en el próximo arranque de Lab. Guarda `srtp51.csv`. No atribuyas el coste de toda la recepción al descifrado. Evita mezclar esta prueba de arranque con una medición de conexión.

## Identidad visual

Abre la [guía de estilo](identidad.html) en un navegador desde una copia local del proyecto. Los dos SVG originales están en [assets/brand](../assets/brand/). El símbolo se exporta con escala uniforme. Para regenerar el icono, los dos recursos de LiveArea y la cabecera, ejecuta `node tools/brand.mjs` con Node 22.2 o posterior y Chrome o Chromium. Puedes especificar la ruta del navegador con la variable `CHROME`. Los PNG están incluidos en el repositorio y no se rasterizan en la Vita.

## Barra superior y acciones táctiles

Los controles de captura están disponibles incluso con los indicadores apagados. Para ver las métricas elige **Configuración → Diagnóstico → Overlay de depuración → FPS, red y batería**. La barra compacta se dibuja en el borde superior de la imagen, en 40 de las 544 filas de la pantalla. Las celdas de control están a la derecha. Los botones funcionan durante la transmisión.

| Control | Acción |
|---|---|
| Círculo rojo | Iniciar el MKV con video, audio y una pista de indicadores. Al grabar se convierte en un cuadrado rojo para detener. |
| Cámara | Guardar una imagen PNG de 960 × 544 con la barra de indicadores en el mismo directorio del MKV. Tomar una captura requiere copiar un cuadro completo. El icono cambia a verde al guardar o rojo si falla. |
| Flecha | Plegar o desplegar la barra. Se bloquea durante la captura y la grabación. La barra vuelve a mostrarse al iniciar desde el menú rápido. |

Las flechas roja y azul muestran el tráfico enviado y recibido por el socket de la sesión. El icono de video indica el bitrate de video y el de pulso indica GAP. Desde 0.5.47-auto.5, las velocidades usan bits por segundo. La vista completa presenta diagnósticos adicionales bajo la barra. La captura PNG incluye la barra compacta y prescinde de los diagnósticos ampliados.

## Grabar una partida en la Vita

1. Abre greenvita-51 e inicia sesión. Durante el juego mantén SELECT y pulsa START, o usa el atajo elegido en Configuración.
2. Elige **Grabar partida y audio · MKV**. La partida vuelve al primer plano. `REC ...` indica que se espera un cuadro completo de referencia y `REC` confirma la captura activa. Se puede solicitar un cuadro clave a la Xbox a través del mecanismo normal de recuperación.
3. La grabación termina al llegar a 30 segundos. Para detenerla antes, toca el cuadrado rojo o elige **Detener grabación**. Cada grabación crea un archivo nuevo. La pausa está disponible al reproducirlo en la galería. Antes de salir espera el aviso de guardado. Si aparece `REC !`, revisa el espacio y la tarjeta. Se puede volver a intentar desde esa misma fila.
4. Busca los archivos `greenvita-51-*.mkv` en `ux0:data/greenvita-lab/recordings/` con VitaShell. No necesitas conectar un cable, tener un Mac encendido ni instalar un plugin para grabar.

El archivo incluye la señal H.264 y el audio Opus recibidos de Xbox, incluyendo conversaciones o notificaciones que se transmitan. No se activa automáticamente ni se envían archivos fuera de la Vita. El punto de captura está antes de la cola del decodificador. La tercera pista contiene los indicadores en formato ASS, marcada por defecto y alineada en la parte superior. Un reproductor con soporte de ASS puede mostrarla y ocultarla. El aspecto exacto y la tipografía dependen del reproductor. El video conserva los cuadros enviados por Xbox. Los botones táctiles, los menús locales y los tirones causados solo por la presentación en la Vita quedan fuera de esa pista de video. Puede haber huecos cuando se pierde video en la red. Tras detectar un cuadro dañado, se omiten cuadros dependientes hasta recibir otro IDR. La alineación inicial del audio se estima a partir de la llegada de la primera muestra. Falta evaluar la sincronía en partidas largas.

A 5000 kbps de video calcula unos 37,5 MB por minuto más audio y contenedor. La escritura se realiza en segundo plano y se interrumpe al saturar la cola de 384 paquetes o 2 MiB de datos, ante errores de escritura o si la comprobación de espacio informa menos de 64 MiB disponibles. La comprobación inicial se repite aproximadamente cada dos segundos. Se abre otra parte al cambiar la configuración de video o al recibir un IDR después de acumular aproximadamente 1 GiB. Si no llega ese IDR dentro del margen de 16 MiB, se interrumpe la grabación. Una interrupción puede dejar un archivo incompleto.

Si el inicio falla, abre el menú rápido y revisa la fila de grabación. `REC ! <64 MiB` indica poco espacio libre, `ux0:` un fallo al consultar la tarjeta, `FIFO` una cola llena, `RAM` que el hilo de escritura no arrancó, `IDR` que falta un cuadro clave válido e `I/O` un fallo al preparar o escribir el archivo.

El [MKV](https://www.matroska.org/technical/codec_specs.html) se escribe sin índice ni duración final para permitir escritura secuencial. La búsqueda puede ser limitada. Opcionalmente se puede reconstruir el índice en un ordenador con `ffmpeg -i entrada.mkv -map 0 -c copy indexado.mkv`.

## Indicadores durante el juego

Ve a **Configuración → Diagnóstico → Overlay de depuración** y elige **FPS, red y batería**. También hay un modo completo y otro desactivado. El indicador de grabación es independiente.

| Lectura | Cómo interpretarla |
|---|---|
| FPS y resolución | Cuadros que presentó la Vita por segundo real del intervalo y dimensiones de la señal de entrada. |
| BAT | Porcentaje de batería. El signo + indica carga. |
| Subida | kbps de carga UDP enviada con éxito, incluyendo el control y los informes. |
| RX | Mbps recibidos en el socket de la sesión, incluyendo audio, video y retransmisiones, antes del limitador de prueba. Excluye cabeceras IP y UDP. |
| Wi-Fi | Señal entre Vita y punto de acceso. Al usar un hotspot, las barras de cobertura celular son otra medida. |
| V | Bitrate de video recibido en kbps, estimado con la carga y la cabecera RTP básica. |
| QF | Cuadros rechazados por la cola del decodificador durante el intervalo. Un valor positivo puede revelar saturación local. |
| GAP | Mayor intervalo entre lecturas de datagramas recibidos en el periodo, en ms. Puede reflejar la red, pausas de envío o demoras de la propia Vita. |

Los valores del flujo se renuevan aproximadamente cada segundo. Las lecturas del dispositivo se almacenan dos segundos. Un dato ausente aparece como `--`. RX depende del contenido de la escena. El panel evita una descarga de prueba que competiría con la partida. Ni RX ni GAP miden la capacidad máxima del operador o la latencia de mando a pantalla.

## Cinco vías adicionales revisadas con Claude Code y Fable 5.2

En el [ensayo con Xbox real](XHOME-LAB.md) a 2500 kbps, 104 de los 105 rechazos locales de la ventana analizada coincidieron con un IDR en el mismo segundo. Esa asociación por sí sola no permite deducir cuál ocurrió primero.

| Prioridad | Experimento | Evidencia que se necesita |
|---|---|---|
| 1 | Agrupar las peticiones urgentes de cuadros clave correspondientes al mismo incidente. El código ya aplica 300 ms de separación y una espera de 280 ms tras un IDR. | Registrar el orden temporal de rechazo, solicitud y respuesta. Descartar el cambio si aumenta las congelaciones o la espera p95 sube más de 15 ms. |
| 2 | Solicitar una señal de menor resolución o 30 FPS. | Comprobar la resolución del SPS y la cadencia recibida. En el proyecto hay indicios de que la Xbox ignora la preferencia de FPS. |
| 3 | Puente en la red doméstica que recibe xHome y adapta el video a 960 × 544 con VideoToolbox. | Requiere un Mac encendido y canal de retorno del mando. Medir el coste de la doble codificación frente al enlace directo y probar fuera de casa. |
| 4 | Capturar la salida HDMI de la Xbox y enviar la señal mediante un codificador dedicado. | Medir la ruta de video y resolver el retorno de controles antes de comprar hardware. |
| 5 | Plugin para ajustar prioridades y frecuencias de la Vita. | La aplicación ya pide 444 MHz de CPU. Antes de instalar nada, medir si existe margen real y ponderar consumo, calor y bloqueos. |

### Prueba sintética del convertidor

Ejecuta `python3 docs/examples/bridge_probe.py` en un Mac con FFmpeg y VideoToolbox. La entrada dura 10 s, es H.264 a 1280 × 720 y 60 FPS, con media de 5105 kbps. Se reescala a 960 × 540 y se añaden dos píxeles arriba y abajo. El flujo de salida usa H.264 Baseline sin cuadros B. El perfil limitado pide 2500 kbps de media, un máximo de 2700 y un búfer de 270 kbit. El máximo observado en 100 ms puede exceder ese valor.

| Perfil | Media kbps | Pico móvil de 100 ms en kbps | Demora máxima simulada en ms | SSIM |
|---|---:|---:|---:|---:|
| 60 FPS con media objetivo | 2503 | 3806 | 109,9 | 0,9918 |
| 60 FPS con tasa constante | 2504 | 3748 | 122,3 | 0,9918 |
| 60 FPS con objetivo de 1890 | 1899 | 3227 | 62,5 | 0,9893 |
| 60 FPS con límite y búfer | 1890 | 2985 | 53,3 | 0,9892 |
| 30 FPS con media objetivo | 2505 | 3968 | 142,3 | 0,9961 |
| 30 FPS con objetivo de 1890 | 1899 | 3279 | 76,2 | 0,9944 |
| 30 FPS con límite y búfer | 1887 | 3279 | 76,2 | 0,9943 |

La simulación sirve cada cuadro completo en una cola ideal a 2500 kbps. Solo incluye video. SSIM se compara con la referencia a igual resolución y cadencia. La caída de demora del perfil limitado se obtuvo enviando menos datos. Al comparar medias a menos del 1 % de diferencia, el perfil limitado a 60 FPS redujo la demora máxima simulada de 62,5 a 53,3 ms. A 30 FPS ambos quedaron en 76,2 ms. El mayor beneficio en esta escena provino de reservar margen bajo la capacidad del enlace. El prototipo prueba el convertidor local, sin el enlace Xbox–Mac–Vita ni el retorno de controles. No justifica cambiar el balanceador predeterminado.

## Verificación

- `rustc --edition=2024 --test tools/recording_test.rs -o /tmp/record-test && /tmp/record-test` cubre contenedor, memoria, fallos, reinicios, cambio de resolución, reloj y recuperación.
- `python3 docs/examples/recording_smoke.py` genera video y audio sintéticos. Simula una vuelta del reloj RTP de ambas pistas, abre el MKV con FFmpeg y coteja 120 cuadros decodificados y 101 paquetes Opus. Requiere rustc, FFmpeg con libx264 y libopus y ffprobe.
- `rustc --edition=2024 --test src/pipeline/dashboard.rs -o /tmp/hud-test && /tmp/hud-test` comprueba la normalización por tiempo y los valores ausentes.
- `python3 docs/examples/check_bar.py --preview barra.png` compila en un directorio temporal el mismo renderizador que usa la Vita, valida siete estados y compara los píxeles del PNG usando filas de memoria más anchas que la imagen.
- `RUSTC=~/.cargo/bin/rustc sh tools/xhome_host_tests.sh` ejecuta todas las pruebas de host. Incluye las del registro de arranque como compilación Lab y como compilación normal, sin abrir sockets.
- En Vita real conviene repetir la misma escena sin panel, con panel y con panel más grabación. Mantener la configuración de red fija y alternar el orden. Verificar reproducción, sincronía, espacio libre, FPS, QF, pausas y edad de imagen. Conservar el CSV antes de volver a conectar. Evitar grabar conversaciones o datos privados. El archivo previo al decodificador no sirve para cronometrar congelaciones locales.

## Ensayos instrumentados de auto.15

Los indicadores de prueba se leen al iniciar xHome en Lab con observación activa, por ejemplo Balance. En `ux0:data/greenvita-lab/` se admiten estos archivos vacíos.

| Archivos | Efecto durante la siguiente conexión |
|---|---|
| Ninguno | Comportamiento anterior, sin experimentos |
| `observe51.on` | Registro de episodios con reloj común, transición de menú y diagnóstico de audio y vídeo |
| `observe51.on` y `plc51.on` | Además, ocultación de pérdidas de audio solo al reproducir. Límite por hueco de 60 ms y por cola estimada de 120 ms. La grabación recibe los paquetes originales |
| `observe51.on` y `pli51.on` | Además, aplazamiento de la petición por daño hasta el siguiente cuadro completo o el vencimiento de 50 ms. Se respetan las protecciones de envío. La espera real incluye el tiempo hasta la siguiente vuelta del hilo RTC |
| Ambos experimentos juntos | Ningún cambio de reproducción o envío. La observación depende de su propio archivo |

Los marcadores persisten hasta retirarlos. Para volver al control, retirarlos y reconectar. El perfil, el techo y el límite temporal de descarga se eligen por separado. No se recomienda activar las dos variantes. La de vídeo requiere primero observar ráfagas en al menos el 10 % de episodios de daño. Ninguna variante ha sido promovida a los perfiles.

`metrics.csv` conserva las 187 columnas originales y añade 28. Los campos experimentales solo son válidos si `observe51=1`. Las rutas `direct51` y `menu51` valen −1 cuando se desconocen. La cobertura de edad es la suma de `age_valid` dividida por las presentaciones, no el porcentaje de intervalos con una medida. La edad utilizada en percentiles es una muestra por intervalo. El mando mide espera local, no el tiempo hasta ver la acción en pantalla.

Con `observe51.on`, la traza reemplaza la ventana fija por segmentos circulares y marcas independientes, dentro de la reserva original. Se guarda al cierre. El pie informa de recortes, eventos perdidos y episodios conservados. `cut` indica un episodio truncado. Los recortes son deliberados y los eventos omitidos bajo contención se contabilizan por separado. No extrapolar recuentos de episodios al total. Usar los totales del CSV de intervalos. El analizador evita atribuir rechazos al IDR previo si hay tramos omitidos.

- `python3 docs/examples/xhome_profiles.py metrics.csv` muestra el tramo completo y separa presentación directa, menú y transición.
- `python3 docs/examples/inspect_recovery.py recovery.csv` comprueba los contadores y eventos conservados.
- `python3 docs/examples/lab51_compare.py menu <12 rutas CSV>` compara tres bloques de cuatro sesiones de 180 s en orden ABBA, BAAB y ABBA. Para B abrir el menú de 147 a 152 s. Sustituir menu por plc o pli para cambios aislados, sin abrir el menú durante esos 180 s. El resultado REVIEW exige revisar además la escena, las desconexiones y los eventos de recuperación.

### Ensayo `recover51.on`

Conserva una petición de cuadro clave que la compuerta descartó por llegar demasiado pronto y la ofrece otra vez en cuanto la compuerta la admitiría. Solo cuentan dos peticiones: la urgente con la imagen congelada y la que abre la reparación de un cuadro perdido.

| Regla | Detalle |
|---|---|
| Dónde funciona | Compilación Lab, Xbox de casa y perfil Balance. En otro perfil el archivo no tiene efecto |
| Observación | No depende de `observe51.on`. Funciona con él y sin él |
| Exclusión | Si coincide con `plc51.on` o `pli51.on` no corre ninguno de los tres cambios |
| Plazos | Los mismos: 300 ms desde el último envío, 2 s en tormenta y la espera tras un IDR. La oferta nunca es urgente |
| Cantidad | Una oferta por reparación, dentro del límite de ocho de los reintentos automáticos |
| Cancelación | Otro envío, la retención por la compuerta, un IDR admitido, el fin de la espera o una desconexión |

No cambia la primera petición cuando la compuerta la admite, ni el silencio en el que nadie pidió nada.

**Cómo comprobar que estuvo activo**. No hay columnas nuevas: `metrics.csv` conserva 215. Al salir de la transmisión, la última línea de `recovery.csv` termina en `recover51=1 reask_kept=N reask_sent=N`. Si el ensayo no corrió, por perfil, mezcla o falta del archivo, ese texto no aparece. Con `recover51=1` y los dos contadores a cero el ensayo estuvo activo, pero no hizo falta.

- `reask_kept` cuenta las peticiones conservadas. Muchas se cancelan porque otra vía pide antes o porque llega el IDR.
- `reask_sent` cuenta las que aceptó el motor WebRTC. No prueba su salida por la red.
- Cada una deja un evento `PliRetry` con valor 1 (imagen congelada) o 2 (apertura de una reparación). El valor 0 es un reintento corriente. Sin observación, los eventos terminan a los 90 s o a los 8192. Los dos contadores del pie abarcan toda la sesión.
- `pli_retry` de `metrics.csv` suma también estos envíos.

El banco opcional `tools/recover51_bench.rs` compara control y ensayo con las mismas semillas sobre la sesión RTC real y un reloj virtual, solo en macOS. La red y las respuestas de la Xbox son supuestos. Acorta la espera local entre un descarte y la siguiente petición. El hueco visible solo mejora si la petición anterior no dio resultado.

## Registro de recuperación

Sin el marcador de observación, la compilación Lab con diagnóstico o balanceador activo guarda los primeros 90 segundos o 8192 eventos de recuperación en `ux0:data/greenvita-lab/recovery.csv`. El registro se escribe al salir de la transmisión. Usa tiempo relativo en microsegundos. Las marcas RTP son de 90 kHz y pueden dar la vuelta. Una línea al final informa de pérdidas por contención y del límite de capacidad.

| Evento | Valor |
|---|---|
| IdArrival | Tamaño del cuadro de referencia antes de enviarlo a la cola. |
| IdQueued, IdRejected, Rejected | Profundidad observada antes de la admisión. La marca RTP permite identificar el cuadro. |
| Held, Cooldown | Edad del IDR en ms en la primera retención o indicador de urgencia durante la espera. |
| PliQueued, PliFailed | Resultado al entregar la petición al motor WebRTC. El valor distingue urgencia durante una ráfaga. El envío efectivo por red requiere otro contador. |
| Decoded, IdDecoded, DecodeError | Duración de la llamada de decodificación en µs. El retorno correcto puede dejar el cuadro en el búfer interno del decodificador. |

## Registro de arranque

En la compilación Lab (`XHOME_LAB=1`), cada intento de Mi consola que termina sin una imagen decodificada añade un resumen a `ux0:data/greenvita-lab/startup.txt`. No hay que activar nada. El archivo conserva los ocho últimos intentos, con el más reciente al final. Si hubo imagen no se escribe. xCloud y las compilaciones normales no lo generan.

Solo contiene contadores, categorías fijas y milisegundos desde el inicio del intento. No guarda direcciones, puertos, identificadores, candidatos, SDP, textos de error, contenido de paquetes ni fechas. En Mi consola de Lab, `worker-error.log` y el detalle en pantalla de un error del worker muestran también solo categorías. Tampoco se escriben ya `last-offer.sdp` ni `last-answer.sdp` en esa ruta. Los que existan de antes o de una sesión de xCloud se conservan y contienen datos privados, igual que las líneas antiguas de `worker-error.log`. No los compartas.

| Línea | Lectura |
|---|---|
| `fin` | Primer motivo conocido. «Fallido» y «cerrado» son estados del motor WebRTC de la Vita y no demuestran que la consola cerrara la conexión. |
| `etapa alcanzada` | Último paso iniciado, desde crear el peer hasta la sesión en marcha. |
| `stun previo` | Consulta al servidor STUN antes de la sesión. Distingue respuesta usable, respuesta sin dirección, sin respuesta en 2 s y error. Indica si se añadió el candidato. |
| `peer actual`, `peer ultimo util` | Estado final y último estado nuevo, conectando o conectado. |
| `ice ...` | Candidatos por tipo y marca de fin aparte. `en SDP` cuenta líneas y `por consulta` omite repetidos. `en el motor` indica los que aceptó o rechazó WebRTC. |
| `post ice local` | Publicación de candidatos propios. `pendiente=si` significa que no había respuesta al terminar. |
| `consulta ice remoto` | Consultas de los candidatos de la consola y su resultado. |
| `udp enviado`, `udp recibido` | Datagramas de la sesión, sin la consulta STUN previa. Los recibidos se cuentan al leer el socket, aunque la sesión termine antes de procesarlos. Los errores de recepción son fallos que detienen la lectura. `por forma` mira solo la cabecera. Una respuesta STUN contada no acredita su origen ni su autenticidad. |
| `rtp audio`, `rtp video` | Primer paquete descifrado y entregado a su pista. |

Combinaciones útiles, sin valor de causa por sí solas:

- `udp recibido: datagramas=0` con peticiones STUN enviadas. No se observó UDP en el socket de la sesión. No indica quién terminó la conexión ni dónde se perdió el tráfico.
- Peticiones recibidas sin respuestas. Llega tráfico con forma STUN, pero no contestaciones a las nuestras.
- Respuestas STUN y DTLS, sin `conectado`. Hubo ida y vuelta, y el peer no completó la conexión.
- `conectado` con `rtp video: primero=nunca`. El tramo que falta es el del video.
- `post ice local` sin `ok`. No consta que el servicio aceptara los candidatos propios enviados aparte. Pueden constar ya en `local en SDP`.
- `consulta ice remoto` vacía o `por consulta` a cero. No prueba un fallo de intercambio si hubo candidatos en `remoto en SDP`.

Límites. El resumen se pierde si la aplicación se cierra de golpe, se apaga la Vita o falla la tarjeta. Los fallos anteriores a la pantalla de transmisión no se registran. El resumen incluye lo leído hasta que se escribe. Una respuesta tardía de la consulta previa puede aparecer como una respuesta STUN recibida. El motor WebRTC no expone aquí qué par de candidatos probó.

Ensayo. Repite dos intentos en el mismo hotspot con la misma Xbox y un control en la red de casa. Espera al mensaje de error de cada uno antes de reintentar y copia `startup.txt` con VitaShell. El control con imagen no añade ningún bloque.

## Segunda revisión de rendimiento

Claude Code con Fable 5.2 recibió siete series de contadores por intervalo, el código de control de los cuadros clave y los resultados de la prueba del convertidor. En sus hipótesis de trabajo separó dos alternativas adicionales.

1. Al terminar la espera de una solicitud de cuadro clave, decidir si todavía es necesaria. El control actual ya cancela la solicitud si detecta un IDR posterior. Hace falta comprobar si alguna solicitud antigua sobrevive a una recuperación efectiva. Cancelar una reparación necesaria puede prolongar una congelación.
2. Reducir el trabajo de presentación durante las ráfagas sin romper las referencias de decodificación. Antes de evaluar la omisión de cuadros hay que comprobar si la Xbox envía cuadros que no se usan como referencia. Omitir la presentación de un cuadro sigue requiriendo su decodificación.

Se recuperó el registro por evento de la prueba a 2500 y se cotejaron sus 318 líneas de desbordamiento con las guardadas durante el ensayo. En la sesión entera hubo 154 llegadas de IDR, 285 rechazos con ocultación y 33 congelaciones por desbordamiento. En 96 de las 107 solicitudes retenidas ya se había detectado un rechazo con ocultación desde la última llegada de IDR. Después de 106 de esas 107 retenciones se observó otro IDR. Solo una vez llegó antes de los 280 ms medidos desde el IDR anterior. Esto reduce la prioridad de cancelar solicitudes. El orden de los mensajes del registro no permite saber la secuencia RTP del cuadro rechazado, si el IDR se aceptó ni si la petición salió del socket. Conservar la política actual mientras se investiga.

Para reproducir el análisis local, usa `python3 docs/examples/inspect_recovery.py decoder-drain.txt recovery.csv partida.mkv`. Puedes pasar uno o varios archivos. En recovery.csv compara las marcas RTP con el último IDR admitido y separa los tiempos de decodificación de cuadros clave y normales. Revisa primero los eventos perdidos por contención o límite de memoria. El programa imprime solo contadores. Requiere ffprobe para procesar video. Clasifica como candidatos los cuadros en los que todas las particiones VCL observadas son de tipo 1 con nal_ref_idc igual a cero. La grabación puede omitir intervalos dañados. El análisis no descarta cuadros de la partida ni modifica el archivo.

## Rendimiento en el hardware de la Vita

Fable 5.2 revisó el código y siete series de mediciones con CPU a 444 MHz y bus a 222 MHz. En el hotspot se registraron 337 rechazos por cola llena y 42 congelaciones por desbordamiento en los 182 intervalos obtenidos al excluir los primeros cinco y el último de los 188 del CSV. El percentil 95 de los máximos de decodificación por intervalo alcanzó 30,7 ms. Un cuadro a 60 FPS dispone de 16,7 ms. Esos máximos describen picos y no permiten calcular la latencia del mando.

| Propuesta de software | Estado y comprobación |
|---|---|
| Aislar la escritura de MKV y PNG | Pendiente. Reducir la prioridad de los dos hilos y evaluar la reserva previa de memoria para la captura. Vigilar la saturación de la cola de escritura y los tiempos de presentación. |
| Evitar una copia por datagrama UDP | Implementado en auto.6. Cada datagrama recibido se copia del búfer reutilizable a BytesMut y se mueve a WebRTC. Mantiene los tiempos de recepción y el orden del simulador. Falta medir el efecto en el dispositivo. |
| Identificar el origen de las peticiones de cuadro clave | Pendiente. Separar daño de red, cola llena, drenaje e inicio de grabación. Medir antes de suprimir peticiones para evitar congelaciones largas. |
| Esperar actividad del socket | Pendiente. Comparar sondeo con espera acotada sin cambiar el descriptor compartido con Tokio ni retrasar la salida del simulador. |
| Compartir el cuadro H.264 completo | Pendiente. Compartir memoria entre decodificación y grabación con un límite de bytes y medir la retención cuando la tarjeta escribe lentamente. |

En una prueba aislada en el Mac con bytes 1.12.1, pasar 100 000 datagramas de 1 a 1499 bytes por ambas rutas requirió 200 000 reservas de memoria con la copia anterior y 100 000 con la nueva. Otra prueba de 102 400 mensajes conservó orden, longitud, contenido y puntero al mover el búfer a través del canal. Las cifras solo cubren el paso del búfer. No cuantifican mejoras de FPS ni de latencia.

Comparar al menos cinco repeticiones de tres minutos por variante a 5000 kbps en la misma escena, alternando el orden. Repetir primero la misma versión para conocer la variación natural. Medir sin barra, con barra y con barra más grabación y cinco capturas. Repetir la comparación en hotspot. Registrar huecos de presentación, rechazos y congelaciones por minuto, edad local p95 y errores del grabador. Rechazar cambios que aumenten los huecos o rechazos por encima de la variación natural, eleven la edad p95 más de 15 ms, saturen la cola de grabación o dañen los archivos. El contador rtc_cpu_us mide tiempo transcurrido, incluida la espera. La atribución del cambio de caudal a TWCC aún requiere un control con TWCC desactivado.

## Comparación de rendimiento

Mediciones exploratorias de 0.5.47 con Xbox Series X. Los tres primeros ensayos muestran Inicio. El del hotspot corresponde a una partida. Se quitaron los cinco intervalos iniciales y el último de cada registro. El caudal es el video recibido, no una medición de la capacidad del enlace. FPS son cuadros presentados por intervalo de registro de aproximadamente un segundo. El p95 usa el rango superior entero sobre las muestras de edad local del CSV.

| Red y límite de video | Intervalos | FPS medios | Video medio en Mbps | Edad local p95 en ms | Rechazos | Congelaciones por desbordamiento |
|---|---:|---:|---:|---:|---:|---:|
| Casa a 3500 kbps | 44 | 56,8 | 3,21 | 55,3 | 58 | 3 |
| Casa a 5000 kbps | 43 | 55,7 | 4,16 | 60,3 | 100 | 2 |
| Casa a 8000 kbps | 39 | 57,9 | 4,53 | 83,3 | 41 | 0 |
| Hotspot a 5000 kbps | 182 | 51,1 | 4,84 | 80,0 | 337 | 42 |

Las duraciones son distintas. Usa tasas por minuto en comparaciones entre sesiones y controla escena, red y límite antes de atribuir un cambio al código. Para comparar dos CSV ejecuta `python3 docs/examples/compare_sessions.py oficial.csv prueba.csv`. Para separar la fase previa a la grabación, añade `--start 6 --end 48` cuando ese intervalo esté íntegramente libre de grabación. Las diferencias se calculan antes de redondear.

Con una fuente de 60 FPS, el margen desde 51,1 FPS es 17,4 %. Para medir una mejora mayor que el doble en estabilidad, comparar sesiones de 182 intervalos de hotspot. Las metas exploratorias son 20 o menos congelaciones y 168 o menos rechazos con al menos 51,1 FPS y calidad visual comparable. En la prueba antigua, 14 de los 182 intervalos cayeron por debajo de 30 FPS. Una meta adicional es llevarlos a 6 o menos. Para imagen, comparar texto en movimiento y bloques visibles con la misma escena de referencia, caudal y resolución. El SSIM del convertidor del Mac solo caracteriza ese clip.

### Prueba en consola con auto.6

Red de casa, límite de 5000 kbps y TWCC en Auto. En Inicio se compararon 43 intervalos por versión antes de la grabación. La versión oficial tenía el panel apagado. La de prueba mostraba el panel mínimo y tenía activo el diagnóstico, con la adaptación experimental desactivada.

| Escena | Intervalos | FPS medios | Video en Mbps | Edad local p95 en ms | Rechazos | Congelaciones por desbordamiento |
|---|---:|---:|---:|---:|---:|---:|
| Inicio con 0.5.47 | 43 | 55,7 | 4,16 | 60,3 | 100 | 2 |
| Inicio con auto.6 | 43 | 56,6 | 4,61 | 87,0 | 57 | 4 |
| Partida con auto.6 | 180 | 58,9 | 4,96 | 65,1 | 30 | 7 |

En Inicio hubo un 43 % menos de rechazos y dos congelaciones más. La edad local p95 aumentó 26,7 ms. Se mide desde el encolado hasta la presentación y se toma una muestra por intervalo. Falta una medición de extremo a extremo para conocer la demora del mando. Una ejecución por versión y las diferencias de configuración impiden atribuir estos cambios a la optimización UDP.

En la partida el mínimo fue 37 cuadros en un intervalo. El minuto central transcurrió sin rechazos ni congelaciones por desbordamiento. Hubo 12 intervalos con saturación local y ninguno con presión de red según el clasificador. Los 101 219 paquetes evaluados tenían sello de llegada y no se registraron errores del decodificador. En una traza de recuperación de 90 segundos, 208 de 223 rechazos se concentraron en los 100 ms posteriores a un cuadro clave. Esa traza abarca otra ventana y sus contadores se analizan por separado.

Para aislar el efecto de la versión, comparar la oficial y la de prueba en orden ABBA, con el mismo recorrido y al menos 180 intervalos por pasada. Apagar panel, diagnóstico y grabación. Exigir menos rechazos sin aumentar las congelaciones ni la edad local p95. Repetir en datos móviles antes de recomendar cambios de configuración.

El [plan de pruebas para conexiones lentas](PLAN-XHOME-51.md) detalla los experimentos de auto.8, sus límites y cómo reproducirlos.
