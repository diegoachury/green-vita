# GreenVita Lab para Xbox remota

La compilación de prueba 0.5.47-auto.3 de GitHub Actions usa el identificador `GVLAB0001` y el directorio `ux0:data/greenvita-lab/`. Tiene su propia sesión de Microsoft, configuración y registros. Deja la aplicación oficial instalada. Si compilas con Cargo por tu cuenta, reproduce el paso de aislamiento del [flujo de pruebas](../.github/workflows/xhome-test.yml) antes de generar el VPK. Un build local normal conserva la identidad original.

## Grabar una partida en la Vita

1. Abre GreenVita Lab e inicia sesión. Durante el juego mantén SELECT y pulsa START, o usa el atajo elegido en Configuración.
2. Elige **Grabar partida y audio · MKV**. La partida vuelve al primer plano. `REC ...` indica que se espera un cuadro completo de referencia y `REC` confirma la captura activa. Se puede solicitar un cuadro clave a la Xbox a través del mecanismo normal de recuperación.
3. Abre de nuevo el menú y elige **Detener grabación**. Antes de salir espera a ver **Grabación guardada**. Si aparece `REC !`, revisa el espacio y la tarjeta. Se puede volver a intentar desde esa misma fila.
4. Busca los archivos `GreenVita-*.mkv` en `ux0:data/greenvita-lab/recordings/` con VitaShell. No necesitas conectar un cable, tener un Mac encendido ni instalar un plugin para grabar.

El archivo incluye la señal H.264 y el audio Opus recibidos de Xbox, incluyendo conversaciones o notificaciones que se transmitan. No se activa automáticamente ni se envían archivos fuera de la Vita. El punto de captura está antes de la cola del decodificador. Los indicadores y menús locales quedan fuera, igual que los tirones causados solo por la presentación en la Vita. Puede haber huecos cuando se pierde video en la red. Tras detectar un cuadro dañado, se omiten cuadros dependientes hasta recibir otro IDR. La alineación inicial del audio se estima a partir de la llegada de la primera muestra. Falta evaluar la sincronía en partidas largas.

A 5000 kbps de video calcula unos 37,5 MB por minuto más audio y contenedor. La escritura se realiza en segundo plano y se interrumpe al saturar la cola de 96 mensajes o 2 MiB de datos, ante errores de escritura o si la comprobación de espacio informa menos de 64 MiB disponibles. La comprobación inicial se repite aproximadamente cada dos segundos. Se abre otra parte al cambiar la configuración de video o al recibir un IDR después de acumular aproximadamente 1 GiB. Si no llega ese IDR dentro del margen de 16 MiB, se interrumpe la grabación. Una interrupción puede dejar un archivo incompleto.

El [MKV](https://www.matroska.org/technical/codec_specs.html) se escribe sin índice ni duración final para permitir escritura secuencial. La búsqueda puede ser limitada. Opcionalmente se puede reconstruir el índice en un ordenador con `ffmpeg -i entrada.mkv -c copy indexado.mkv`.

## Indicadores durante el juego

Ve a **Configuración → Diagnóstico → Overlay de depuración** y elige **FPS, red y batería**. También hay un modo completo y otro desactivado. El indicador de grabación es independiente.

| Lectura | Cómo interpretarla |
|---|---|
| FPS y resolución | Cuadros que presentó la Vita por segundo real del intervalo y dimensiones de la señal de entrada. |
| BAT | Porcentaje de batería. El signo + indica carga. |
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
- Pendiente en Vita real. Repetir la misma escena sin panel, con panel y con panel más grabación. Mantener la configuración de red fija y alternar el orden. Verificar reproducción, sincronía, espacio libre, FPS, QF, pausas y edad de imagen. Conservar el CSV antes de volver a conectar. Evitar grabar conversaciones o datos privados. El archivo previo al decodificador no sirve para cronometrar congelaciones locales.

## Segunda revisión de rendimiento

Claude Code con Fable 5.2 recibió siete series de contadores por intervalo, el código de control de los cuadros clave y los resultados de la prueba del convertidor. En sus hipótesis de trabajo separó dos alternativas adicionales.

1. Al terminar la espera de una solicitud de cuadro clave, decidir si todavía es necesaria. El control actual ya cancela la solicitud si detecta un IDR posterior. Hace falta comprobar si alguna solicitud antigua sobrevive a una recuperación efectiva. Cancelar una reparación necesaria puede prolongar una congelación.
2. Reducir el trabajo de presentación durante las ráfagas sin romper las referencias de decodificación. Antes de evaluar la omisión de cuadros hay que comprobar si la Xbox envía cuadros que no se usan como referencia. Omitir la presentación de un cuadro sigue requiriendo su decodificación.

Se recuperó el registro por evento de la prueba a 2500 y se cotejaron sus 318 líneas de desbordamiento con las guardadas durante el ensayo. En la sesión entera hubo 154 llegadas de IDR, 285 rechazos con ocultación y 33 congelaciones por desbordamiento. En 96 de las 107 solicitudes retenidas ya se había detectado un rechazo con ocultación desde la última llegada de IDR. Después de 106 de esas 107 retenciones se observó otro IDR. Solo una vez llegó antes de los 280 ms medidos desde el IDR anterior. Esto reduce la prioridad de cancelar solicitudes. El orden de los mensajes del registro no permite saber la secuencia RTP del cuadro rechazado, si el IDR se aceptó ni si la petición salió del socket. Conservar la política actual mientras se investiga.

Para reproducir el análisis local, usa `python3 docs/examples/inspect_recovery.py decoder-drain.txt partida.mkv`. Cada archivo es opcional si se dispone del otro. El programa imprime solo contadores. Requiere ffprobe para procesar video. Clasifica como candidatos los cuadros en los que todas las particiones VCL observadas son de tipo 1 con nal_ref_idc igual a cero. La grabación puede omitir intervalos dañados. El análisis no descarta cuadros de la partida ni modifica el archivo.
