# Arquitectura y decisiones

## Objetivo y restricciones

Aplicación Windows x64, desarrollable desde Linux, que controle brillo, contraste y potencia exclusivamente mediante DDC/CI y sincronice observaciones por MQTT. Se han usado los dos documentos completos de `docsforai` y las convenciones del proyecto vecino VoicemeeterMQTT: configuración en LocalAppData, identidad persistida, topics de control con `/set`, estados retenidos y discovery de dispositivo.

Se separan hechos verificables por compilación/protocolo de la compatibilidad física todavía pendiente. La condición decisiva para automatizar potencia es recuperar el monitor por DDC/CI después de apagarlo. El programa no convierte una orden enviada en una lectura confirmada.

## Componentes

```text
backend/windows -> engine -> watch<Snapshot> -> reconciliador MQTT
                       ^                          |
                       |   cola SyncSender(32)    |
                       +----- órdenes validadas <--+
                       |
                       +-> cola resultados(128) -> publicaciones no retenidas

reconciliador MQTT <-> AsyncClient <-> EventLoop en tarea independiente <-> broker
                          publicación QoS1 única en vuelo
```

| Módulo | Responsabilidad |
|---|---|
| `backend/windows.rs` | Enumeración Win32, handles DXVA2 con RAII, capacidades y lectura/escritura VCP. |
| `backend/mock.rs` | Hardware simulado explícito, incluido apagado que corta el canal de control. |
| `engine.rs` | Único dueño del backend y del estado; rangos, validación, readback, caducidad y deduplicación. |
| `model.rs` | Estado actual, deseado, historial, errores y fecha de observación por control. |
| `protocol.rs` | Topics y payloads estrictos independientes de hardware y transporte. |
| `mqtt.rs` | Una supervisión de conexión, SUBACK/PUBACK, backoff, reconciliación y cierre. |
| `discovery.rs` | Serialización de Home Assistant y proyección de topics de estado. |
| `storage.rs` | Configuración/estado con sustitución atómica y registro durable de topics propios. |
| `instance.rs` | Bloqueo del archivo de configuración y exclusión por identidad en Windows. |

## Decisiones materiales

1. **API nativa mediante DXVA2.** Se mantiene una frontera FFI pequeña para las funciones documentadas de monitor, con estructuras C y handles privados. No se añade un controlador propio ni herramientas externas para ejecutar órdenes. Una reenumeración exitosa sustituye y libera las adquisiciones anteriores; las identidades nunca incluyen handles. El `BOOL` de adquisición establece el éxito: un token físico `0` se conserva y se pasa sin cambios tanto a VCP como a `DestroyPhysicalMonitor`. Las pruebas del backend nativo sustituyen la frontera Win32 para verificar ese caso, adquisición fallida y liberación tras reenumerar desde Linux y Windows.
2. **Hilo dedicado al hardware.** Mantiene el orden de las operaciones y evita bloquear Tokio. Un proceso separado permitiría reiniciar un controlador atascado a costa de IPC y complejidad operativa; quedaría justificado si las pruebas reales muestran bloqueos persistentes. Se publican observaciones obsoletas como desconocidas mientras tanto.
3. **Sesión MQTT limpia.** Se elige 3.1.1 por interoperabilidad y ausencia de reproducción offline de órdenes interactivas. Los beneficios de sesiones persistentes no compensan aquí el riesgo de órdenes antiguas; las suscripciones son pequeñas y reconstruibles. MQTT 5 y expiración del broker serían una ampliación si hubiera un requisito concreto.
4. **Un supervisor y un pump independiente.** Cada conexión tiene un par AsyncClient/EventLoop. Tras un fallo se destruye ese transporte antes de otro intento, manteniendo la identidad lógica y el inventario. Esta variación deliberada respecto al cliente físico único durante toda la vida evita retransmitir una cola interna antigua antes de reconciliar el estado actual. No existen bucles de reconexión paralelos.
5. **Confirmación serial de publicaciones.** Hay un PUBLISH de aplicación en vuelo; Outgoing::Publish identifica su paquete y el PUBACK correspondiente confirma su entrega. Es suficiente para este volumen y simplifica cierre y coherencia. Una futura canalización requeriría mantener correlación explícita de varios paquetes.
6. **Coalescencia desde estado autoritativo.** `watch` conserva la última instantánea. El mapa pendiente se reconstruye respecto a la caché confirmada, eliminando valores que hayan quedado obsoletos. No se actualiza la caché antes de un PUBACK. La reconciliación inicial usa una barrera finita para alcanzar disponibilidad incluso con cambios continuos.
7. **Discovery retenido por defecto.** Coincide con VoicemeeterMQTT y facilita pequeñas instalaciones estáticas. También se implementa el modo no retenido de la KB, con Birth, jitter y eliminación del retenido anterior al cambiar la política.
8. **Identidad PnP conservadora.** Se usa la ruta de instancia de monitor normalizada y un hash estable. Los nombres se pueden editar. Ante correspondencias físicas ambiguas se omite el monitor, en lugar de adivinar una asociación entre órdenes y pantallas.

## Ciclo MQTT

```text
configuración e identidad -> conexión -> CONNACK -> suscripciones -> SUBACK
-> registrar propiedad de discovery -> limpiar configuración retirada
-> discovery -> instantánea de estado -> online con PUBACK -> Ready

fallo -> invalidar epoch de órdenes -> cerrar y esperar al pump
-> backoff exponencial con jitter -> reconstruir desde el último estado

cierre -> dejar de aceptar trabajo -> confirmar publicación que estuviera en vuelo
-> offline retenido -> su PUBACK -> DISCONNECT -> salida
```

Si no se confirma `offline`, se cierra sin DISCONNECT para conservar el Last Will. Shutdown interrumpe conexión y backoff; el pump permanece vivo mientras se espera la confirmación final. Los fallos de autenticación/TLS/ACL utilizan un ritmo de reintento más lento. El backoff ordinario sólo se reinicia después de un periodo estable.

## Límites de memoria y caducidad

- 32 órdenes de hardware; 128 resultados transitorios; 256 eventos de red.
- Cola de solicitudes de rumqttc: 8; una publicación de aplicación en vuelo.
- 32 monitores conocidos por defecto, máximo configurable 64.
- Payload de orden: máximo 1024 bytes. Paquetes MQTT: máximo 64 KiB.
- Deduplicación: 256 request IDs, hasta diez minutos, sin prometer durabilidad entre procesos.
- Configuración: máximo 1 MiB. Estado persistido: máximo 2 MiB y registros acotados.
- Estados y discovery se reconstruyen/coalescen; no se acumula una historia de publicaciones durante una caída.

La cola llena rechaza trabajo y lo registra. Resultados y confirmaciones MQTT no constituyen una transacción durable sobre el monitor. Un comando ya dentro de una llamada nativa puede terminar después de una desconexión; el siguiente sondeo reconcilia el efecto.

## Criterios de aceptación

Compilar y enlazar para Windows; probar reglas de dominio desde Linux; ejercitar ciclo de broker, retención, deduplicación y cierre con Mosquitto; inyectar ACKs lentos y SUBACK rechazado; verificar TLS válido, no confiable y con nombre incorrecto. Completar después la matriz física de Windows, conservando resultados por modelo y conexión.

