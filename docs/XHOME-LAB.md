# Segunda fase de pruebas de xHome

## Datos de partida

En GreenVita 0.5.47, tras descartar el arranque y la última fila, 182 intervalos de una partida por hotspot promediaron 51,1 cuadros/s. Hubo cola llena en 12 de los 14 intervalos por debajo de 30. Los tres controles en Inicio de Xbox por LAN a 3500, 5000 y 8000 kbps dieron respectivamente 56,8, 55,7 y 58,0 cuadros/s y p95 de edad local de imagen de 55, 60 y 83 ms. La edad local excluye el mando y el viaje por red. Cero alarmas en 126 filas LAN con el clasificador inicial. La muestra es exploratoria.

## Candidato experimental

1. Correlacionar el instante de recepción con SSRC, secuencia y timestamp RTP, en memoria acotada por sesión. Una retransmisión tiene numeración propia y puede bloquear el FIFO antiguo. Registrar también RTX con extensión TWCC. Usar un origen de reloj para el respaldo y contar los fallos. Medir la demora hasta procesar. Usar para el clasificador la cola de llegada al socket y daño confirmado, sin la deriva calculada al procesar. Omitir muestras con cobertura insuficiente. La carga anterior a recv todavía puede influir.
2. Conservar manual y observación. Agregar opción experimental exclusiva de xHome, apagada de origen. Aplicar el menor entre el límite manual y 5000 al iniciar. En Auto usar TWCC continuo si se negocia y hay informes posibles. Respetar On y Off. Solo el emisor decide si cambia el caudal en vivo. Sin renegociación, REMB ni reconexión forzada.
3. Memorizar en RAM una sugerencia para la siguiente conexión manual a la misma consola por tiempo limitado, invalidar al cambiar ajustes o red. Bajar 30 % una vez por episodio confirmado de 3/5 con cola ≥120 ms y daño. Suelo 500 o el manual inferior. Subir 500 tras 60 muestras activas estables sin sobrepasar el techo original. Sin actuación ante presión local aislada ni telemetría ausente.
4. Simular un cuello FIFO de bajada por datagrama, libre → 2500 → libre, 60 s por etapa. Medir lo ofrecido ANTES de limitar, descartes y demora. Comprobar la simulación en Mac con repetición y pruebas sintéticas. Un ensayo con Xbox requiere la misma limitación en el camino real, temporal, identificable y apagada por defecto. Comparar On y Off en la misma escena activa con igual SDP, alternando el orden. Exigir que solo con On el caudal ofrecido baje al 110 % del límite en 10 s y se recupere al liberar. Verificar coste con 20 Mbps. No equiparar una simulación a una prueba de radio móvil.

Antes de promover el modo, repetir en cinco sesiones independientes por brazo, medir los controles A/A, latencia de mando con cámara y 400 pulsaciones por brazo, estabilidad en LAN diez minutos y recuperación en hotspot. Mantener la versión oficial en la consola hasta autorización.
