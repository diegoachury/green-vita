# Pruebas aisladas de greenvita-51 en PS Vita

Las opciones requieren el paquete de laboratorio `GVLAB0001`. La aplicación oficial y el router se mantienen sin cambios. No se publican vídeos, datos de cuenta, direcciones de red o archivos de configuración.

## Resolución y diagnóstico

Con **Mi consola → Balance**, modo de baja latencia 2 y configuración del decodificador 2, coloca un archivo vacío `540p51.on` en `ux0:data/greenvita-lab/` antes de abrir Lab. La consola Xbox decide el tamaño que termina enviando. Se conserva la capacidad de recibir 1280 × 720. Si el decodificador no acepta los ajustes, el cliente retira la petición de 540p del canal de control.

Al finalizar normalmente la sesión, revisa `stream51.txt` y `metrics.csv`. Para atribuir una sesión a 540p, exige `540p51=1`, `conflict=0`, `asked540_session=1`, `asked540_channel=1`, `low_delay_accepted=1`, SPS válidos, dimensiones 960 × 540 y concordancia con las columnas de resolución tras el arranque. La resolución del CSV antes de obtener el primer SPS es provisional. El informe identifica también el perfil H.264 recibido. Retira el archivo y reinicia Lab para volver al control.

`srtp51.once` ejecuta una medición sintética una sola vez al iniciar Lab y produce `srtp51.csv`. Usa el receptor rtc-srtp incluido con datos de prueba locales. No accede al flujo real, a sus claves o a sus paquetes. Cada una de las nueve rondas cronometradas mide la recepción de 32 paquetes por tamaño tras calentar el código. Fuera del cronómetro se comprueba su contenido. Compara estos tiempos en el mismo dispositivo. El contador `rtc_cpu_us` del juego incluye más trabajo y esperas durante la recepción.

## Audio y presentación en auto.18

Usa un solo marcador de intervención por sesión. A partir de auto.18, con Balance, `audio51.on` permite cubrir vacíos breves de reproducción mediante un estado Opus independiente. Se mantiene la ventana de reordenamiento de 80 ms y el grabador sigue recibiendo los paquetes originales. Los contadores de relleno y el retraso adicional se revisan junto con los vacíos y la duración del silencio.

`vsync51.on` presenta el cuadro en el siguiente refresco de la pantalla. El estado de los búferes impide reciclar el que está visible. El coste estimado de esperar al refresco se informa por separado del tiempo hasta entregar la imagen. Una entrega no garantiza que el jugador haya visto ese cuadro. Comprueba sustituciones, cuadros sin búfer y fallos además de la edad reflejada en el CSV. Con varios marcadores de intervención a la vez se inhiben las variantes. Para desactivarlas retira sus archivos y abre una sesión nueva.

## Compilaciones

La rama de pruebas admite el prefijo de commit `[lab-compiler]` para comparar por separado ThinLTO con una unidad de compilación y NEON con la ruta escalar de simd-adler32. Las dos variantes conservan las bibliotecas de cifrado del proyecto. El selector de NEON solo cambia los argumentos de simd-adler32 para el destino de Vita. Una compilación ordinaria conserva los ajustes previos. Los artefactos de Actions caducan en un día.

## Criterios de prueba

Usa el mismo juego, zona, patrón de movimiento, límite de caudal, barra, red y versión para el control y el ensayo. Registra los cortes de conexión o del dispositivo incluso cuando no haya CSV final. En cada recorrido mide FPS, pausas desde 250 ms, congelaciones, espera del mando, edad de presentación, tiempo de lectura RTC, audio y carga del decodificador. Si falla el mando o la imagen no se recupera, detén el ensayo. Vuelve al control si aumentan las pausas o las congelaciones, se pierde más de 1 FPS o aumenta más del 10 % el p95 de edad o del mando. Repite en orden ABBA antes de recomendar la variante. Una medición local del mando excluye la red, el juego y la presentación física.
