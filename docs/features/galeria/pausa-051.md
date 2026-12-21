# Pausa de la Galería · 0.5.51

En la Galería, abre un MKV y toca **Reproducir**. El mismo botón cambia a **Pausa** y después a **Reanudar**. También se puede usar X con el control de reproducción seleccionado. El reproductor conserva la posición si la aplicación pasa a segundo plano y permanece abierta. Al salir del visor o terminar el video, la siguiente reproducción comienza desde el principio.

El grabador de partidas mantiene el máximo de 30 segundos por archivo y no admite reanudación.

## Diagnóstico y corrección

La interfaz de 0.5.50 consumía el último resultado de decodificación después de pulsar pausa. En una prueba en Mac con una demora de 73 ms entre actualizaciones de pantalla, el marcador pasó de 367 a 468 ms durante la pausa. En el mismo ensayo, la notificación de segundo plano eliminaba la tarea del reproductor.

El reloj de 0.5.51 cuenta solo tiempo activo. La pausa bloquea la entrega de imágenes, audio y fin de archivo al visor. La salida despierta al trabajador incluso si está esperando una reanudación. El contador sigue el audio cuando hay huecos en la pista de imagen. Este cambio no reconstruye cuadros que falten en una grabación.

La Galería también crea su carpeta de grabaciones al primer uso. La creación evita abrir una ruta ausente en instalaciones nuevas.

## Validación del cambio

- PASS en Mac con 25 pruebas autónomas. Se ejecutan con `rustc --edition=2024 --test tools/gallery_test.rs -o /tmp/gallery-tests && /tmp/gallery-tests --test-threads=1`.
- PASS en el Mac con las etiquetas de los 19 idiomas y las claves de Fluent.
- PASS en el Mac con un MKV de 15,8 s. Se probaron siete pausas, una de ellas con dos avisos consecutivos de segundo plano. En cada pausa se conservaron el marcador y el número de paquetes entregados. El lector entregó 454 imágenes H.264 y 788 paquetes Opus. El ensayo temporal utilizó el lector y los controles egui del proyecto, FFmpeg en lugar del decodificador de Vita, libopus y una salida de sonido simulada. No se distribuye el video.
- NOT_RUN en hardware en la fecha del ensayo de Mac. Para verificar en Vita, pausar con X, esperar cinco segundos y reanudar con el botón táctil. Repetir al volver de LiveArea y cerca del final. Comprobar que el tiempo permanece fijo, la reproducción continúa sin volver al inicio y círculo cierra el visor estando en pausa. Comprobar el sonido en los altavoces.
