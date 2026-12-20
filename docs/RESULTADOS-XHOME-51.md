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

### Xbox física con límite simulado de 3500 kbps

Mismo método y versión que a 2500 kbps. La prueba se hizo en una zona de Diablo IV con movimientos repetidos, sin combate. El tiempo de ajuste exige tres intervalos seguidos a 3850 kbps o menos. El reloj empieza al aplicar el límite. La recuperación empieza al retirarlo.

| TWCC | Oferta previa en kbps | Oferta limitada estable en kbps | FPS estables | Tiempo de ajuste | Recuperación de caudal |
|---|---:|---:|---:|---:|---:|
| Off 1 | 5510 | 3551 | 38,65 | 13,67 s | 7,68 s |
| On 1 | 5376 | 3055 | 58,35 | 4,11 s | 19,13 s |
| On 2 | 5427 | 2796 | 58,10 | 3,76 s | 19,77 s |
| Off 2 | 5508 | 3570 | 40,02 | 13,10 s | 4,11 s |

En las dos pasadas con TWCC se alcanzó la meta de ajuste en diez segundos. Las dos de control la superaron. El tiempo medio de ajuste pasó de 13,39 a 3,94 s. El de recuperación aumentó de 5,90 a 19,45 s. Durante los primeros segundos del límite, la peor pausa pasó de 6102 a 874 ms.

| Tramo estable de ambas sesiones por condición | TWCC apagado | TWCC activo |
|---|---:|---:|
| FPS medios | 39,34 | 58,22 |
| Video recibido en kbps, media aproximada | 2729 | 2555 |
| Paquetes descartados por el simulador | 3562 | 0 |
| Pausas ≥250 ms | 18 | 2 |
| Mayor pausa en ms | 3157 | 439 |
| Congelaciones por desbordamiento de la cola local | 4 | 5 |

A 3500 kbps, TWCC es el candidato más prometedor para mantener la continuidad de la imagen. Evitó los descartes del simulador una vez estabilizado el envío. Persistieron las congelaciones de la cola local. Los tiempos de recuperación y el menor caudal de video justifican conservar la opción manual. El conteo de pausas mide huecos entre presentaciones. Un desbordamiento se cuenta al entrar en recuperación y puede durar menos de 250 ms.

A 2500 kbps, las medias de FPS fueron 37,97 y 54,89. Las pausas de al menos 250 ms sumaron 18 y 11, respectivamente. El peor hueco estable pasó de 2717 a 853 ms. El video recibido bajó aproximadamente de 1742 a 1532 kbps. Una de las dos pasadas activas arrancó ya por debajo del límite, lo que reduce la confianza en esa comparación.

### Qué aportó el software del mando

Cuatro sesiones para cada opción, con dos controles y dos pruebas de 182 intervalos cada uno. La espera es el percentil 95 de los máximos por intervalo en la Vita. No incluye el viaje hasta la Xbox y el regreso del cuadro.

| Opción ensayada | Espera local en ms, control → prueba | Congelaciones, control → prueba | Decisión |
|---|---:|---:|---|
| Prioridad al mando, auto.9 | 24,15 → 3,08 | 13 → 17 | Apagada |
| Mantener pulsaciones breves, auto.11 | 19,80 → 19,21 | 2 → 7 | Apagada |

Con prioridad al mando, las esperas de al menos 16,667 ms bajaron de 49 a 0. El deterioro del video impide recomendarlo como ajuste general. Con pulsaciones breves se repitió un recorrido de 64 movimientos y se enviaron tres pulsos por movimiento de 12, 20 y 36 ms solicitados. La Vita registró cero pulsaciones rescatadas en las dos sesiones activas. Los cambios leídos del mando variaron entre pasadas. La edad local p95 subió de 48,73 a 54,76 ms. No se puede afirmar que el jugador vaya a notar una mejora.

### Continuidad a 1500 kbps

En una sesión con TWCC activo la Xbox redujo el envío al umbral de 1650 kbps en 4,53 s. La imagen tuvo una pausa de 2202 ms al entrar el límite. En los segundos 71 a 119 se presentaron 55,53 FPS con 848 kbps de video recibido, 5 congelaciones de cola y 2 pausas de 250 ms o más. Al retirar el límite la sesión siguió conectada y el caudal recuperó el 90 % de su media previa en 37,55 s. En los segundos 135 a 179 se presentaron 59,98 FPS. Falta un control a esa velocidad para atribuir una diferencia a TWCC.

### Impacto al entrar el límite

Para incluir la transición se tomaron los 60 intervalos de informe que terminan entre los segundos 61 y 121, excluido el último extremo. La ventana puede desplazarse una fracción de segundo respecto al límite. Los resultados siguientes incluyen los primeros cortes, que en las tablas anteriores quedan fuera del tramo estable.

| Límite | TWCC | Sesiones | FPS | Pausas ≥250 ms | Peor pausa en ms |
|---|---|---:|---:|---:|---:|
| 3500 | Off | 2 | 35,08 | 20 | 6102 |
| 3500 | On | 2 | 57,56 | 4 | 874 |
| 2500 | Off | 2 | 35,48 | 21 | 6551 |
| 2500 | On | 2 | 54,16 | 15 | 1705 |
| 1500 | On | 1 | 53,03 | 5 | 2202 |

Se comparó el mismo cliente Lab con TWCC forzado en ambos sentidos. No es una comparativa de versiones contra la aplicación oficial. El control automático completo y la calidad visual percibida siguen sin validación. No se midió el tiempo desde una pulsación física hasta el cambio en pantalla.

### Estado del ensayo

Se completaron 26 sesiones de validación de esta serie. Son cuatro de prioridad de mando, siete de recuperación y plazos, dos de comprobación con grabación, cuatro de pulsaciones breves y nueve con limitación de descarga. Los ensayos previos de conexión externa se contabilizan aparte. Se restauraron los ajustes de Lab, incluidos el tope de 5000 kbps y TWCC en Auto. El diagnóstico de arranque de auto.12 compiló para Vita y se conserva aparte. La aplicación de las simulaciones fue auto.11.
