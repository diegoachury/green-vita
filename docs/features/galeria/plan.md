# Galería de partidas para GreenVita

**Propuesta del 21 de diciembre de 2026** · Base local 0.5.48, commit `ddf5c7a`. [Maqueta navegable](maqueta.html) · [Tareas y dependencias](plan.json)

**Decisión confirmada.** Se incluye la descarga por QR en una red Wi-Fi de confianza. La instalación y publicación quedan separadas del desarrollo.

## Qué verá el jugador

Al abrir GreenVita seguirá encontrando **Nube** y **Mi consola**. Debajo aparecerá **Galería**, con un icono de carpeta y una pequeña pila de imágenes decorativas. La portada no revelará capturas personales. El foco inicial seguirá en Nube. Un toque directo en cualquiera de las tres tarjetas abrirá ese destino.

1. **Explorar.** Cuadrícula de cuatro columnas, dos filas visibles, fondo oscuro y foco verde. Secciones por fecha, de más reciente a más antigua. Filtros **Todo**, **Fotos** y **Videos**. Los clips llevan ▶ y duración cuando se conoce. Las miniaturas recortan al centro, el visor respeta el encuadre completo.
2. **Ver.** Tocar o pulsar X para abrir. Izquierda y derecha para cambiar de archivo. En video, X reproduce o pausa. Un toque muestra u oculta los controles. Círculo vuelve a la posición anterior. Volver desde la cuadrícula deja seleccionada Galería. Se conserva el filtro mientras la aplicación siga abierta.
3. **Compartir.** Elegir un elemento desde el visor y pulsar Compartir. Si se aprueba la alternativa Wi-Fi, aparecerá un QR temporal. El teléfono abre una página mínima, el dueño confirma la descarga en la Vita y se entrega el original. Cancelar revoca la operación.
4. **Sin archivos.** Mostrar «Aún no hay capturas. Usa la cámara o REC durante la partida». Un archivo incompleto conserva su sitio con aviso. Nunca se borra ni reescribe desde la galería.

La pantalla física mide 960 × 544. La interfaz usa escala 1,3 y dispone de unos 738 × 418 puntos. Ajustar la altura de las tarjetas iniciales a 86 puntos y el espacio entre ellas a 12 para dejar sitio a cabecera y márgenes. Los botones de acción tendrán un área táctil mínima propuesta de 44 × 44 píxeles físicos. La referencia de [Fotos de Apple](https://support.apple.com/es-es/guide/iphone/iph2e66e2f2c/ios) orienta el orden y los filtros.

## Qué es viable

| Función | Hallazgo | Decisión propuesta |
|---|---|---|
| Fotos | La aplicación escribe PNG de 960 × 544 con indicadores. | Leer originales. Mostrar vista completa y miniaturas bajo demanda. |
| Videos | El escritor local genera MKV con H.264, Opus y subtítulos ASS sin índice ni duración global. | Validar primero reproducción lineal de un clip real. Crear miniaturas e índice local fuera de la partida. Distinguir miniatura de reproducción. |
| Bluetooth | [Sony](https://manuals.playstation.net/document/es/psvita/settings/bluetooth.html) documenta A2DP, AVRCP, HSP y HID. No figura [Object Push](https://www.bluetooth.com/wp-content/uploads/Files/Specification/HTML/OPP_v1.2.1/out/en/index-en.html). [AirDrop](https://support.apple.com/es-es/119857) requiere dispositivos compatibles. | Sin envío Bluetooth nativo confirmado. No ofrecer un botón inoperante ni instalar complementos de sistema. |
| Wi-Fi | [Vita Drop](https://github.com/ibrahim-dogan/vita-drop) muestra que una Vita puede servir archivos al navegador con QR. Ya hay generación de QR y lectura de IP local en GreenVita. | Probar una sola descarga por vez en red local de confianza. Requiere aceptar este cambio de transporte. |

El QR permitirá descargar un MKV en Archivos. La compatibilidad del reproductor del teléfono se verifica por separado. Evitar conversión, recodificación o subida a internet en la Vita. Reservar MP4 para una decisión posterior.

## Evidencia local

| ID | Código verificado en la base | Consecuencia |
|---|---|---|
| E1 | [Selector](../../../src/app/ui/screens/mode_select.rs), [entrada](../../../src/app/entry.rs), [comandos](../../../src/app/command.rs) | Hay dos opciones y el toque actual mueve el foco un solo paso. Galería requiere selección por destino. La pantalla se muestra tras autenticación. Abrir la galería no debe iniciar otra sesión. Acceso anterior al inicio de sesión queda fuera. |
| E2 | [Carpetas](../../../src/identity.rs), [grabador](../../../src/pipeline/recording.rs), [captura](../../../src/streaming/video/shot.rs) | Ambos tipos comparten `ux0:data/xcloud-rust/recordings/`. Lab usa `ux0:data/greenvita-lab/recordings/`. Nombres con milisegundos Unix y sufijo de colisión. No hay que migrar. |
| E3 | [Escritor MKV](../../../src/pipeline/mkv.rs), [decodificador](../../../src/streaming/video/decoder.rs), [audio](../../../src/streaming/audio.rs) | El reproductor necesita separar las pistas, recuperar SPS/PPS, convertir las unidades AVC delimitadas por longitud y sincronizar con Opus. El lector aún debe crearse. |
| E4 | [IP](../../../src/shell/netctl.rs), [QR de autenticación](../../../src/app/ui/screens/token_setup.rs), [dependencias](../../../Cargo.toml) | Se puede aprovechar la representación del QR con datos nuevos. El servidor temporal y su autorización son nuevos. |
| E5 | [Escala](../../../src/shell/mod.rs), [pantalla](../../../src/shell/surface.rs), [imágenes](../../../src/app/image.rs) | Usar la interfaz existente y liberar texturas al salir. Comprobar las 19 traducciones. |

## Decisión de arquitectura propuesta

**Estado local independiente.** Crear un destino de interfaz Galería separado de los dos destinos Xbox. Solo se enumeran archivos regulares directamente dentro de la carpeta de grabaciones de esta compilación. No mezclar Lab con la instalación regular. Conservar el registro de rendimiento, los ajustes de red y las credenciales actuales. Evitar cualquier tarea de miniaturas, red o reproducción mientras se juega.

**Contrato propuesto, todavía sin implementar.** Cada elemento tiene identificador local, tipo, fecha opcional, tamaño, duración opcional y estado de portada. La ruta real se resuelve dentro de la Vita. Usar fecha del nombre y luego la del archivo, con «Sin fecha» como último recurso. Para archivos de igual fecha, ordenar por nombre. Las tareas del visor se cancelan al salir. Un fallo aislado no impide abrir los demás elementos.

**Presupuesto.** Una miniatura RGBA de 224 × 126 consume 110,25 KiB. Doce ocupan unos 1,29 MiB por copia. Empezar con doce en memoria y una sola tarea de lectura. Medir aparte las copias de CPU y GPU y el espacio de decodificación. Límite propuesto de 16 MiB de caché de disco regenerable. Si falta espacio, pasar a memoria y conservar los originales. Ningún trabajo periódico en la pantalla principal.

**Video.** Comparar un lector limitado a los archivos de GreenVita con [mpv-vita](https://github.com/fish47/mpv-vita) y [FFmpeg-vita](https://github.com/fish47/FFmpeg-vita) como referencias. [Vita Media Player](https://github.com/SonicMastr/Vita-Media-Player) está orientado a MP4. Antes de incorporar una dependencia revisar licencia, tamaño, memoria y compatibilidad. Leer por bloques con tamaños acotados, sin cargar el clip entero. No tratar un final truncado como un cuadro válido. Generar portada desde el primer cuadro reproducible. Ofrecer tiempo aproximado solo tras leer marcas válidas. Usar el decodificador cuando esté libre y liberarlo antes de volver a Xbox. Los indicadores ASS se conservan al compartir. Su representación local completa y el salto a cualquier instante quedan para después de la lectura lineal.

**Privacidad del envío opcional.** Sin servicio de red hasta pulsar Compartir. Obtener la IP Wi-Fi local, asignar puerto efímero y generar un identificador aleatorio de un solo uso. El QR apunta a una página de descarga temporal. La primera consulta del navegador no consume el permiso. Confirmar en la Vita antes de entregar bytes. Caducar a los 120 segundos sin iniciar la descarga y permitir que una transferencia iniciada termine con tiempo de inactividad acotado. Cerrar al terminar, cancelar, suspender o cambiar de red. Bloquear rutas proporcionadas por el cliente, listados, cargas, escrituras, enlaces simbólicos y lecturas de otros archivos. Sin direcciones, códigos ni rutas privadas en los registros. El HTTP local carece de cifrado. Avisar y limitar su uso a redes de confianza. Si no es posible asegurar el aislamiento, omitir la función.

## Orden de trabajo y aceptación

| Etapa | Entrega verificable | Criterio |
|---|---|---|
| T1 | Contrato y carpeta local | 0, 1 y 500 entradas, fechas repetidas, archivo vacío, directorio inaccesible y separación Lab. Sin modificar originales. |
| T2 | Prueba de video | Un MKV real con Opus y uno truncado. Verificar imagen, audio, pausa y salida. Si falla, documentar el fallo y mantener disponible la exportación del original. |
| T3 | Selector, cuadrícula y fotos | Llegar directamente a cada tarjeta por toque y mando. Volver a la misma celda. Texto legible en 19 idiomas. Objetivo de primera cuadrícula utilizable en menos de 1 s con 100 archivos. |
| T4 | Reproducción integrada | Probar 3 clips, incluido uno de al menos 5 minutos. Objetivo de desfase audiovisual menor de 100 ms. Diez aperturas y cierres sin crecimiento sostenido de memoria. |
| T5 | Compartir opcional | Descargar un PNG y un MKV en teléfono y comparar sus bytes. Cancelación, caducidad y pérdida de red cierran el servicio. Solo si se acepta el transporte alternativo. |
| T6 | Integración | Compilar VPK y validar identidad. Entrar a Nube y Mi consola tras cerrar el visor. Verificar que REC, capturas y registros siguen disponibles. Sin repetir la batería de rendimiento anterior. |

Los tiempos y límites de memoria son metas, todavía sin mediciones. Sin cambios en la consola, instalación, publicación o transferencia real durante la planificación. El VPK de la 0.5.48 se mantiene disponible para volver atrás.
