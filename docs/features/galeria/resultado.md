# GreenVita 0.5.49 · Galería

Rama local `feature/galeria-048`. El [plan](plan.md) y la [maqueta](maqueta.html) quedaron en `24c8b2d` antes del cambio de aplicación en `94ad3ab`. El código del VPK lleva el identificador `8d16efb`. La maqueta usa ilustraciones de ejemplo. La aplicación lee las capturas locales.

## Uso

1. Tras iniciar sesión, elige **Galería** debajo de **Mi consola**.
2. Toca **Todo**, **Fotos** o **Videos**. Con el mando sube desde la primera fila y cambia el filtro con izquierda o derecha. Baja para volver a las miniaturas.
3. X abre el elemento. En un video, X reproduce o pausa. Izquierda y derecha cambian el elemento. Toca la imagen para ocultar o recuperar los controles. Círculo vuelve.
4. Toca **Compartir por Wi-Fi** o pulsa abajo y X. Conecta el teléfono a la misma red privada de confianza, escanea el QR y elige **Descargar**. En la Vita, pulsa **Permitir una vez** únicamente si acabas de solicitar la descarga.
5. El enlace permite una transferencia y vence a los 120 segundos si no se ha iniciado. Volver cancela. La transferencia HTTP local no va cifrada. Quien vea el QR puede solicitar el archivo. Evita redes públicas y no compartas el QR.
6. El original conserva sus pistas. Un MKV puede quedar en Archivos y requerir un reproductor compatible en el teléfono.

## Verificación en Mac

| Estado | Alcance | Evidencia |
|---|---|---|
| PASS | Pruebas autónomas | 22 casos de catálogo, MKV, transferencia, cancelación y caducidad. Incluyen 500 entradas, truncados y protección de directorios. |
| PASS | Pruebas de integración en anfitrión | 37 casos en arnés temporal con egui, PNG, ajustes y Fluent reales. Dispositivos, reproducción y red de la Vita simulados. Incluye filtro, apertura, vuelta y paginación. Hay solapamiento con la batería autónoma. |
| PASS | Lectura de 7 MKV previos | El lector extrajo 11 983 cuadros y 12 438 paquetes de audio. FFmpeg decodificó el video H.264 extraído sin errores. Esta prueba no mide sincronía ni valida el altavoz. |
| PASS | HTTP local en bucle interno | Descarga con curl de PNG de 84 746 bytes y MKV de 404 891 bytes sintéticos. Igualdad byte a byte en ambos casos. Se probó por separado que cancelar antes de confirmar no entrega el archivo. |
| NOT_RUN | Hardware | El Mac no detectó una Vita por USB. Quedan por validar el decodificador y audio en Vita, la entrega al teléfono por Wi-Fi, la suspensión y el retorno al juego. Sin instalación ni publicación. |

Para repetir la batería autónoma desde la raíz del repositorio, ejecutar `rustc --edition=2024 --test tools/gallery_test.rs -o /tmp/gallery-tests && /tmp/gallery-tests --test-threads=1`.

## Alcance del visor

La versión regular lee PNG y MKV propios desde `ux0:data/xcloud-rust/recordings/`. Lab mantiene su carpeta separada. Las fechas se muestran en UTC. La cuadrícula carga hasta ocho miniaturas en memoria, sin caché persistente. El visor de fotos respeta el encuadre. La reproducción lineal apunta a un máximo de 30 actualizaciones por segundo a 480 × 272 y usa el decodificador de la consola. La duración se estima a partir del último grupo completo cuando se puede leer. No incluye búsqueda por tiempo ni representación local de los subtítulos ASS. La transferencia conserva el archivo original sin conversión.

No se repitieron las partidas de rendimiento de la 0.5.48. Se mantienen los límites de video, la política de conexión y los ajustes de registro anteriores.

## Paquete local

**PASS** en la compilación para Vita y en `python3 tools/check-release.py` sobre la copia final. El paquete `green-vita-0.5.49.vpk` tiene el identificador `GREENVITA` y ocupa 14 939 921 bytes. Coincide byte a byte con el artefacto de compilación. La suma verificada con `shasum -a 256 -c green-vita-0.5.49.vpk.sha256` es `98e1ae80fec42becebbbe411cf39adc6477d6343481dff5b065d3138c1f32fc8`.

El VPK y el archivo de comprobación están en `PSPVita/archivos-locales/Descargas/` junto a la versión anterior.
