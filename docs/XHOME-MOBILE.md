# GreenVita y Xbox física por datos móviles

**Plan de validación para xHome · base [v0.5.47](https://github.com/michalkrol/green-vita/releases/tag/v0.5.47) · a00fe5c · 19 de diciembre de 2026**

La sesión de «Mi consola» con una Series X a través de un teléfono ya funciona según la prueba del jugador. El síntoma es el retraso al degradarse la conexión. La prioridad es reducir el tiempo entre pulsar un botón y ver la respuesta, y volver al tiempo normal tras una caída de capacidad. Mantener la ruta de conexión actual, el modo LAN y xCloud. La compilación de diagnóstico registra recomendaciones y deja el flujo sin cambios.

## Estado de la rama de prueba

La versión experimental 0.5.47-auto.1 añade **Auto Balancer** en Configuración → Video. Está desactivado por defecto y se aplica a la siguiente sesión de Mi consola. Su función es observar. Conserva los valores manuales y el comportamiento de xCloud. El límite numérico máximo manual es 8000 kbps. La señal se solicita a 1280 × 720 y 60 fps y se presenta en 960 × 544. El límite de video no garantiza una tasa de cuadros.

La [lógica en Rust](../src/pipeline/auto_balancer.rs) ignora el arranque de cinco muestras mediante el receptor y separa dos señales que pueden coincidir.

- La presión estimada requiere un pico de cola de 120 ms o más y daño de ensamblaje o deriva de al menos 50 ms. Exige tres coincidencias en cinco muestras útiles. El tiempo de cola incluye trabajo del receptor, por lo que la causa sigue abierta.
- La presión local indica desbordamiento de la cola del decodificador. No se descarta la señal anterior cuando ambas coinciden.
- El límite propuesto para otra conexión empieza en el menor de 5000 y el límite manual positivo. Baja alrededor de un 30 % por episodio, en múltiplos de 100 kbps, hasta 500 o el ajuste manual inferior. Diez filas útiles sin coincidencias cierran el episodio. Puede subir 500 kbps tras 60 muestras aptas con actividad suficiente. Este valor es una simulación y no modifica el límite negociado ni las preferencias.

Al salir desde el menú rápido, guardar el CSV antes de iniciar otra sesión. Las columnas nuevas son `requested_cap_kbps`, `auto_next_cap_kbps` (cero si se desactivó), `auto_pressure` y `auto_local`. En el cliente base la columna de caudal reflejaba el intervalo anterior. En la rama se calcula antes de recoger la muestra. Los diagnósticos antiguos pueden reproducirse localmente, teniendo en cuenta esa diferencia y que el CSV no proporciona la duración exacta de cada ventana.

Antes de activar cambios en vivo, comparar la opción TWCC permanente con el control original bajo el mismo límite y una reducción reproducible de ancho de banda. Evaluar episodios y antelación en cinco trazas independientes como mínimo. Medir también la carga del receptor y repetir la LAN sin activar recomendaciones erróneas. Para medir latencia extremo a extremo usar una cámara externa y comparar el candidato con el mejor límite manual. Para p95 usar al menos 400 pulsaciones por condición y cuantificar variación entre sesiones. Tratar los tamaños de muestra menores del borrador original como exploratorios.

## Primera prueba con la versión instalada

1. Registrar los ajustes iniciales. La referencia es **5000 kbps, reparación Auto y overlay desactivado**. Conectar la Xbox por cable si es posible. Mantener la Vita junto al mismo teléfono y comprobar que el teléfono usa datos móviles. Anotar la tecnología celular real, distinta de la frecuencia Wi-Fi del hotspot.
2. En «Mi consola» abrir el menú de configuración de la lista de consolas. En Video usar izquierda y derecha. Comparar **5000 → 1500 → 5000 kbps** en sesiones independientes. El límite cambia en la siguiente conexión. Mantener Auto, la misma escena y el mismo recorrido de cámara. Si 1500 aún acumula retraso, probar 1000. Si pierde demasiado detalle, probar 2500. Dejar 500 para explorar el límite inferior. Cero quita el límite.
3. Hacer primero una pasada de tres minutos por ajuste. Durante el primer minuto usar un menú con respuesta visible, luego dos minutos de movimiento repetible. Filmar el botón y la pantalla física juntos a 120 fps o más. Medir desde la pulsación hasta el primer cambio visible en la interfaz, en milisegundos = fotogramas transcurridos × 1000 / fps de la cámara. No cronometrar la previsualización USB del Mac.
4. Terminar la transmisión normalmente y guardar **antes de cada nueva sesión** una copia de `ux0:data/greenvita-lab/metrics.csv` (greenvita-51) / `ux0:data/xcloud-rust/metrics.csv` (GreenVita). [El escritor](../src/streaming/video/metrics_log.rs) acumula en RAM, sobrescribe el archivo al salir y añade un pie con filas perdidas. Guardar un nombre por ensayo, tipo de red, compilación, límite, reparación y repetición. Leer por cabecera, omitir el pie `//` y verificar duración y filas perdidas. Evitar copiar tokens, direcciones, identificadores, SDP o capturas de la cuenta.
5. Volver a 5000 y Auto tras la comparación. Si el retardo baja de forma reproducible con un límite menor, usar ese resultado como referencia para el fork. Si empeora la calidad sin bajar la latencia, investigar primero la ruta, la subida y la consola.

[Xbox](https://www.xbox.com/en-US/consoles/remote-play) recomienda 10 Mbps de descarga para el juego remoto. Los ensayos por debajo de esa referencia son exploratorios. Un límite de video deja fuera audio, cabeceras, reenvíos y tráfico de control. En 2G con menos capacidad que el mínimo útil, la meta es avisar, permitir salir y recuperar el juego cuando vuelva el enlace. Una latencia base elevada del operador seguirá presente.

## Cómo interpretar el retraso

| Observación | Comprobación | Decisión |
|---|---|---|
| El retardo crece con movimiento y baja tras parar | Comparar `video_bandwidth_kbps`, `q_us_max`, `stream_slip_us` y tiempo botón-pantalla bajo carga y sin carga | Si se confirma acumulación, reservar margen y bajar un nivel en la siguiente sesión. Medir también la subida de casa. |
| La imagen se congela o rompe | Cruzar `rtp_gaps`, `rtx_lat_n`, `rtx_lat_late`, `waiting_keyframe`, `repair_budget_us` y segundos sin presentación. Los huecos también incluyen reordenamientos. | Probar Auto y Desactivada al mismo límite. Comparar daño y latencia. |
| La red parece estable y la Vita se atrasa | Observar `shown_age_us`, `shown_age_max_us`, `queue_full`, `overflow_freezes`, `presented`, `decode_us` y variación de `drops` acumulado | Revisar la cola de presentación y la decodificación antes de degradar la calidad. |
| Hay retardo incluso en menús con poco tráfico | Comparar en LAN y hotspot la misma Xbox, el mismo menú y el cliente oficial por separado. Repetir con carga de subida controlada en laboratorio. | Investigar la ruta y el envío de controles. Si la latencia base domina, indicarlo al jugador. |

[El estimador de cola](../src/pipeline/clock/queue_delay.rs) usa un mínimo móvil de 10 s. Su prueba detecta un escalón de 100 ms, pero tras 12 s continuos ese retraso se incorpora a la referencia. Un `q_us` bajo por sí solo no demuestra recuperación. [El receptor](../src/api/streaming/rtc/rtp.rs) usa marcas de envío si están disponibles y tiene una alternativa basada en RTP. Registrar cuál se utilizó. `shown_age_us` mide solo la parte local desde la recepción hasta la presentación.

Como contraste opcional, habilitar `dev_tools` en una compilación de prueba y usar [Latency test](../src/api/streaming/rtc/probe.rs) desde el inicio estático de Xbox. La sonda acciona la guía y detecta un cambio de tamaño del video. Usar solo muestras válidas de `probe_ms`. La sonda acaba antes de decodificar y mostrar, y puede confundirse con movimiento. La cámara es la referencia de extremo a extremo.

## Hipótesis de trabajo iniciales para fases posteriores

1. **Medir antes de adaptar.** Aprovechar el CSV por segundo. Añadir tipo de sesión, límite solicitado, presencia del límite en la oferta, tiempo de espera antes de enviar controles y señal de congestión con validez. Medir los intervalos entre presentaciones para contar pausas mayores de 250 ms. Mantener el registro en RAM y medir su coste. Conservar la cadencia de [controles](../src/api_xbox/streaming/rtc/protocol.rs) de 4 ms mínimos con cambios y 16 ms sin cambios. Probar pulsaciones cortas, liberaciones y stick sostenido.
2. **Perfil móvil voluntario para xHome.** En [ajustes](../src/settings.rs) separar el límite móvil del habitual. [La sonda actual](../src/shell/netprobe.rs) consulta el puerto 80 de la puerta de enlace. Un teléfono cercano puede responder rápido con una red celular congestionada. Con RTT local de 10 ms y entradas sintéticas de 0,2, 1 y 3 Mbps recomienda respectivamente 1000, 1500 y 5000 kbps. Evitar usar ese dato para inferir la ruta completa. Como hipótesis, elegir un escalón de hasta el 70 % de la menor capacidad sostenida medida de forma independiente entre descarga móvil y subida de casa. Si se desconoce, ofrecer 1500 como ensayo manual. Si no cabe 500, advertir. El caudal de video recibido por sí solo no indica capacidad libre.
3. **Evitar oscilaciones.** Probar una advertencia si hay aumento de cola superior a 80 ms en 3 de 5 ventanas de un segundo y otra señal de degradación, como retraso creciente o reparaciones tardías. Conservar el evento aunque se reajuste el mínimo. Esperar 30 s estables antes de proponer subir y limitar los avisos a uno por minuto. Ajustar umbrales con ensayos. Ofrecer reconexión consentida con un nivel inferior. Mantener el límite negociado por [SDP](../src/api_xbox/streaming/rtc/worker.rs) hasta reconectar. Evitar reinicios automáticos, REMB o cambios de FPS en esta fase por los [resultados anteriores](../TODO.md).
4. **Reducir la espera solo si las medidas lo justifican.** Conservar Auto como control. Comparar con la reparación desactivada si las retransmisiones exceden la ventana de unos 45 ms. Si la cola es local, evaluar presentar el último cuadro ya decodificado y descartar presentaciones obsoletas, preservando referencias H.264 y sincronía de audio. Si el retraso ya viene de la red, saltar cuadros en la Vita por sí solo no vacía las colas del operador.
5. **Recuperación.** Simular cortes y reanudación. Mantener la salida y reconexión manual disponibles. Distinguir errores del servicio, ICE y falta de primer cuadro. Dejar intacta la selección de candidatos mientras la ruta actual funcione. Verificar que cancelar no deja sesiones duplicadas. Perfil desactivado por defecto y reversión mediante los ajustes originales y el VPK oficial.

## Ensayos de aceptación

Usar un router Linux de laboratorio con `tc`, límites de caudal y `netem` en ambos sentidos. Aplicar la mitad del RTT añadido en cada sentido y verificar el resultado. Mantener idénticos el tamaño de cola, la semilla y la secuencia de cambios entre versiones. Son condiciones sintéticas para aislar causas, independientes del nombre comercial de la red.

| Escenario | Bajada / subida en Mbps | RTT añadido | Variación por sentido | Pérdida por sentido |
|---|---:|---:|---:|---:|
| LAN de control | Sin limitar | 0 | 0 | 0 |
| Móvil favorable | 5 / 1 | 80 ms | 10 ms | 0,2 % |
| Móvil débil | 1,5 / 0,4 | 180 ms | 25 ms | 1 % |
| Degradación y vuelta | 5 → 1 → 5 / 1 | 100 ms | 15 ms | 0,5 % |
| Capacidad extrema, similar a 2G lenta | 0,2 / 0,08 | 500 ms | 60 ms | 3 % |

- En la transición, mantener la bajada limitada 30 s y luego restaurar. Probar por separado ráfagas de pérdidas, corte total de 3 s, subida saturada y 100 ms de retraso fijo sin pérdidas. Confirmar fuera del laboratorio con el hotspot real y registrar el tipo de red.
- Comparar la versión oficial a 5000, la oficial al mejor límite manual y el fork al mismo límite. Alternar el orden. Hacer tres sesiones de 10 minutos por condición con 30 o más pulsaciones medidas por sesión. Anotar intentos fallidos y desconexiones. Resumir la mediana y el percentil 95 por sesión junto con las diferencias emparejadas. Evitar atribuir al código una mejora obtenida solo por bajar el bitrate.
- **Metas propuestas.** En la red débil reducir al menos un 20 % el p95 botón-pantalla frente al ajuste inicial, sin más pausas de 250 ms ni desconexiones. Frente al mejor ajuste manual, exigir una ventaja medible en latencia, pausas o recuperación antes de añadir complejidad. Revisar legibilidad del texto y daño visual. Medir los segundos hasta recuperar tres respuestas consecutivas dentro de 50 ms del p95 previo al deterioro, con meta de 5 s tras restaurar la capacidad y una pulsación por segundo. Si hay que reconectar, registrarlo aparte.
- En LAN exigir una regresión de p95 inferior a 10 ms, sin cierres ni controles atascados. En capacidad extrema comprobar salida, aviso y ausencia de bucles. Verificar también cambio entre xHome y xCloud, diez arranques por versión y retorno de los ajustes LAN. Si un comportamiento empeora, desactivar el perfil y aislar el último cambio.

## Pruebas reproducibles en el Mac

Desde la raíz del fork con Rust estable y el archivo de referencia del repositorio, sin Vita ni credenciales, ejecutar lo siguiente.

```sh
work=$(mktemp -d)
rustc --edition=2024 --test tools/xhome_baseline.rs -o "$work/baseline"
"$work/baseline" --nocapture --test-threads=1
rustc --edition=2024 --test src/pipeline/auto_balancer.rs -o "$work/auto"
"$work/auto"
```

Para reproducir sin enviar datos, usar [el ejemplo local](examples/replay_xhome.rs). Pasar el CSV y el límite configurado en kbps. Sustituir 5000 por el valor real en esa sesión.

```sh
rustc --edition=2024 docs/examples/replay_xhome.rs -o "$work/replay"
"$work/replay" metrics.csv 5000 > "$work/decisions.csv"
```

Las filas de salida conservan el segundo y los cuadros presentados. `pressure` y `local` pueden estar activos al mismo tiempo. `next_kbps` es una recomendación simulada para otra conexión. En particular, interpretar un cambio de 5000 a 3500 como una hipótesis que debe compararse en otra partida con el límite realmente aplicado.

- La versión base fallaba si la sección H.264 cerraba la oferta SDP. La rama incluye una corrección de ese caso y ejecuta las 22 pruebas de base. La oferta habitual termina con otra sección, por lo que el fallo aislado no explica el retraso observado.
- Las 13 pruebas del clasificador usan secuencias sintéticas. Las pruebas de host no sustituyen una partida.
- Se conserva el cliente original en el dispositivo. Las mediciones de una compilación nueva requieren una prueba de hardware independiente.
