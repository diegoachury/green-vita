## Pruebas físicas de greenvita-51

El código probado de Lab está en la rama `feature/xhome-auto-balancer`. La app tiene el identificador GVLAB0001. Los cambios de recuperación, plazos, pulsaciones breves y sugerencia de caudal vienen desactivados. El ajuste de grabación de auto.11 se aplica al grabar, sin cambiar el orden de reproducción de la partida.

### Dos políticas de recuperación

Mediciones en Diablo IV a 1280 × 720 con límite de 5000 kbps y sin grabación. Se alternaron control, prueba, prueba y control. La segunda comparación usa como primera referencia el último control de la primera. Son siete sesiones distintas en auto.10, cada una con 182 intervalos útiles y 64 movimientos. Los tiempos de Wi-Fi variaron.

| Métrica | Control | Recuperación | Control de plazos | Plazos por llegada |
|---|---:|---:|---:|---:|
| FPS medios | 58,52 | 59,41 | 59,00 | 59,62 |
| Edad local p95 en ms | 55,28 | 46,99 | 48,38 | 38,03 |
| Rechazos | 125 | 66 | 151 | 12 |
| Congelaciones por desbordamiento | 7 | 4 | 3 | 7 |
| Pausas ≥100 ms | 32 | 21 | 23 | 14 |
| Pausas ≥250 ms | 10 | 2 | 6 | 1 |
| Pausa máxima en ms | 673 | 668 | 1348 | 416 |

La recuperación superó el primer filtro. En la primera pasada activa no se necesitó ningún reintento. En la segunda hubo 30. Las pasadas activas tuvieron menor cola de red estimada, así que hay que confirmar el resultado en otras condiciones. Los plazos por llegada fallaron el criterio de congelaciones. Se conservaron los valores predeterminados. El rendimiento en una red móvil se evalúa por su estabilidad y calidad en esa red. La aspiración de multiplicar el rendimiento por software se estudia por métrica, sin agregar porcentajes de escalas distintas.

### Grabación local con una pausa

| Indicador | auto.10 | auto.11 |
|---|---:|---:|
| Duración aproximada en segundos | 34,27 | 58,98 |
| Cuadros H.264 | 465 | 3499 |
| Paquetes Opus | 1714 | 2942 |
| Indicadores ASS | 35 | 59 |
| Cuadros omitidos por segundo de MKV | 46,22 | 0,53 |
| Hueco máximo de video en ms | 3119 | 283 |
| Hueco máximo de audio en ms | 21 | 158 |

Ambos archivos se decodificaron con FFmpeg sin error. Las tres pistas conservaron tiempos crecientes y los subtítulos empezaron cada segundo. El único intervalo de audio de auto.11 mayor de 20 ms va de 29,541 s a 29,699 s, cerca de la reanudación. El peor hueco de video va de 50,853 s a 51,136 s. Se registraron 6 copias repetidas, 2 cortes por inicio y 3 por huecos. El grabador no rechazó paquetes por memoria ni por ocupación. Se usaron 16 movimientos en la primera muestra y 32 en la segunda. Una muestra por versión con duraciones diferentes no permite atribuir toda la mejora al cambio.

### Xbox física con límite simulado de 2500 kbps

En auto.11 se midió el caudal de entrada antes del limitador de descarga. Se conservaron 60 segundos libres, 60 limitados y 60 libres. El tramo estable abarca los segundos 71 a 119. Se evalúan tres intervalos consecutivos por debajo de 2750 kbps para reducir el efecto de un segundo aislado. Recuperación de caudal significa tres intervalos al 90 % o más del promedio anterior.

| TWCC | Oferta previa en kbps | Oferta limitada estable en kbps | FPS en el tramo estable | Tiempo hasta el umbral | Recuperación de caudal |
|---|---:|---:|---:|---:|---:|
| Off 1 | 5354 | 2711 | 41,06 | 8,77 s | 19,79 s |
| On 1 | 2174 | 1726 | 53,59 | Ya estaba debajo | Sin referencia válida |
| On 2 | 5329 | 2024 | 56,18 | 3,77 s | 36,78 s |
| Off 2 | 5468 | 2682 | 34,88 | 17,47 s | 19,51 s |

Con TWCC encendido se registraron menos descartes y más FPS bajo el límite, a costa de menos caudal de video. La Xbox también bajó el caudal con TWCC apagado. La primera sesión activa arrancó por debajo del umbral. Esta evidencia no identifica una causa única ni justifica activar la opción en todas las redes. La simulación afecta solo a la descarga en el receptor y no reproduce toda una red celular.
