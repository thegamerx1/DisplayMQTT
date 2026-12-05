# DisplayMQTT

Agente Rust para Windows que controla y consulta monitores **exclusivamente mediante DDC/CI**, recibe órdenes MQTT y publica su estado. Incluye descubrimiento de dispositivos para Home Assistant.

- Brillo y contraste en porcentaje, convertidos al rango nativo del monitor.
- Encendido y apagado mediante VCP `0xD6`.
- Varias pantallas con identidad basada en la instancia PnP, independiente del nombre visible y del orden de enumeración.
- Estado solicitado, lectura actual e historial de la última lectura confirmada.
- Reconexión con backoff y jitter, Last Will, estados retenidos y cierre con confirmación del broker.
- Backend simulado explícito para desarrollar y probar desde Linux.

El encendido por DDC/CI depende del monitor: si al apagarse deja de aceptar este protocolo, el programa no puede despertarlo por ese canal. Un fallo de lectura se representa como desconocido. El PC debe permanecer despierto y el agente ejecutándose.

## Ejecutar en Windows

La versión 0.1.1 corrige la omisión de pantallas cuyo identificador físico DXVA2 es `0`, aun cuando Windows había confirmado la adquisición. Ese valor se acepta y se comprueba mediante lecturas DDC/CI. No hace falta borrar configuración ni estado al actualizar. Véase la [prueba de regresión de enumeración](docs/WINDOWS_VALIDATION.md#regresión-de-enumeración-y-reinicio-011).

Requisitos: Windows 10/11 x64, controlador gráfico operativo, monitores con DDC/CI habilitado en su menú y un broker MQTT. Docks, adaptadores y KVM también deben transportar DDC/CI. El ejecutable no requiere Rust ni .NET instalados.

En PowerShell:

```powershell
.\DisplayMQTT.exe --init
notepad "$env:LOCALAPPDATA\displaymqtt\config.json"
.\DisplayMQTT.exe --check-config
.\DisplayMQTT.exe --list
.\DisplayMQTT.exe
```

Configura `BrokerHost`, `BrokerPort` y las credenciales antes del último paso. `--list` consulta las pantallas sin modificar sus controles. Detén la consola con **Ctrl+C** para publicar `offline` antes de desconectar. Si se termina forzadamente, el broker publicará el Last Will.

La configuración se guarda en `%LOCALAPPDATA%\displaymqtt\config.json`. El inventario, las últimas observaciones y el registro de discovery se guardan en `runtime-state.json` en la misma carpeta. También puedes usar una carpeta propia:

```powershell
.\DisplayMQTT.exe --config C:\DisplayMQTT\config.json --init
.\DisplayMQTT.exe --config C:\DisplayMQTT\config.json
```

Cada instalación genera una vez su `InstanceId`. Conserva esa identidad al actualizar. Para otra instalación, genera un archivo nuevo; copiar la misma identidad a dos equipos provocaría colisiones MQTT y Home Assistant. El agente impide dos procesos locales con la misma identidad. Detén el agente antes de editar su configuración o usar acciones que requieran su bloqueo exclusivo.

## Configuración

[config.example.json](config.example.json) contiene todas las opciones. Al copiarlo, deja `InstanceId` vacío y ejecuta `--init` para generar uno. Las claves desconocidas, valores fuera de rango y JSON incorrecto producen un error; el archivo existente se conserva.

| Opción | Predeterminado | Uso |
|---|---|---|
| `BrokerHost`, `BrokerPort` | `localhost`, `1883` | Dirección y puerto del broker. |
| `Username`, `Password` | `null` | Autenticación opcional. |
| `UseEncryption` | `false` | Activa TLS explícitamente; el puerto no lo activa por sí solo. |
| `CaCertificatePath` | `null` | Certificado PEM de una CA privada, opcional. Ruta relativa a la carpeta de configuración. |
| `BaseTopic` | `displaymqtt` | Prefijo del protocolo. |
| `UseInstanceInBaseTopic` | `true` | Añade `/{InstanceId}` al prefijo. |
| `DiscoveryEnabled`, `DiscoveryRetain` | `true`, `true` | Integración de Home Assistant y política de retención. |
| `DiscoveryPrefix` | `homeassistant` | Prefijo de discovery. |
| `HomeAssistantStatusTopic` | `homeassistant/status` | Suscripción al nacimiento de Home Assistant. |
| `HomeAssistantOnlinePayload` | `online` | Payload que dispara la reconciliación de Home Assistant. |
| `PollIntervalMs` | `5000` | Lectura periódica de controles. Mínimo 1000 ms. |
| `RescanIntervalSeconds` | `30` | Renovación del inventario y los handles físicos. |
| `CommandTtlSeconds` | `10` | Tiempo máximo en la cola antes de empezar una escritura. |
| `KeepAliveSeconds` | `60` | Keep Alive de MQTT; lo gestiona la biblioteca. |
| `ReconnectMinSeconds`, `ReconnectMaxSeconds` | `1`, `60` | Límites del backoff exponencial con jitter. |
| `ConnectTimeoutSeconds` | `10` | Límite del establecimiento de conexión. |
| `MaxMonitors` | `32` | Límite de monitores conocidos, incluidos los desconectados. Máximo 64. |
| `PowerOffValue` | `4` | Modo de apagado D6: 4 o 5, según el monitor. |

TLS usa el almacén de confianza del sistema y valida cadena y nombre del servidor. No existe una opción para saltarse esa validación ni una degradación automática a texto plano. Usa TLS para conexiones que atraviesen redes no confiables. Protege el archivo de configuración, que puede contener la contraseña.

Los ajustes por monitor utilizan los identificadores que muestra `--list`:

```json
"Monitors": {
  "monitor-0123456789abcdef": {
    "Name": "Pantalla izquierda",
    "PowerOffValue": 5,
    "Disabled": false
  }
}
```

Los campos omitidos conservan sus valores predeterminados. Si el monitor anuncia modos D6 y el valor elegido no figura entre ellos, se rechaza la orden. Si su firmware omite la lista pero se ha establecido soporte D6, se usa el valor configurado; compruébalo físicamente antes de automatizarlo. Cambiar `Name` mantiene las identidades de MQTT y Home Assistant.

## Topics y comandos

Si `InstanceId` es `pc-a1b2`, el prefijo efectivo será `displaymqtt/pc-a1b2`:

```text
{base}/status                                      online/offline del agente MQTT
{base}/state                                       inventario de IDs y salud del backend
{base}/monitors/{id}/state                          estado JSON completo del monitor
{base}/monitors/{id}/capabilities                   descriptor y controles detectados
{base}/monitors/{id}/status                         presencia en el inventario de Windows
{base}/monitors/{id}/ddc/status                     acceso DDC/CI
{base}/monitors/{id}/{brightness|contrast|power}     valor confirmado simplificado
{base}/monitors/{id}/{control}/status               disponibilidad de la lectura del control
{base}/monitors/{id}/{control}/set                  órdenes, sin retención
{base}/monitors/{id}/result                         resultado, sin retención
```

Brillo y contraste aceptan enteros `0..100`. Potencia acepta exactamente `ON` y `OFF`. No se admiten incrementos, `toggle` ni interpretaciones permisivas de booleanos.

```bash
mosquitto_pub -h BROKER -q 1 -t 'displaymqtt/pc-a1b2/monitors/monitor-0123456789abcdef/brightness/set' -m '60'
mosquitto_pub -h BROKER -q 1 -t 'displaymqtt/pc-a1b2/monitors/monitor-0123456789abcdef/power/set' -m 'OFF'
```

También se admite un sobre JSON:

```json
{"value":60,"request_id":"brightness-42","expires_at":1796421000000}
```

`expires_at` es opcional, en milisegundos Unix UTC, y debe estar en el futuro al recibir **y ejecutar** la orden. El ejemplo ilustra el formato; reemplaza la fecha. La caducidad local de la cola se comprueba con reloj monotónico. `request_id` es opcional, de hasta 128 bytes UTF-8, y debe ser único entre todas las órdenes de esta instalación.

Los últimos 256 identificadores se deduplican durante un máximo de diez minutos mientras el proceso siga vivo. Una repetición idéntica devuelve su resultado previo; reutilizar el identificador con otro contenido se rechaza. Los valores absolutos también son seguros frente a duplicados sin identificador.

Resultados:

- `applied`: lectura posterior compatible; para brillo/contraste se tolera una unidad nativa de cuantización.
- `sent_unconfirmed`: Windows aceptó la escritura, pero no se pudo confirmar su efecto.
- `failed`: falló la escritura.
- `rejected`: orden caducada, monitor/control no disponible, identificador reutilizado o modo no admitido.

El resultado incluye `request_id`, `requested`, `confirmed`, `message` y `completed_at`. Es una respuesta transitoria con cola acotada; no es un registro durable. Ante saturación o caída MQTT puede perderse. Un controlador que necesite confirmación debe esperar el resultado y reconciliar con el estado publicado. El PUBACK de MQTT por sí solo no confirma una acción física.

## Semántica del estado

Cada control del JSON publica `value`, `desired`, `last_confirmed`, `raw_value`, `raw_maximum`, `observed_at` y `error`.

- `value` refleja la lectura actual o `null` cuando no se puede comprobar.
- `last_confirmed` y `observed_at` conservan la última observación conocida.
- `desired` registra la última orden intentada. No se impone continuamente ni se reproduce al reiniciar.
- Los cambios hechos con los botones del monitor aparecen en el siguiente sondeo.

Al perder una lectura, su topic escalar se limpia con un payload retenido vacío y su disponibilidad pasa a `offline`. El JSON conserva el historial. Un apagado invalida las lecturas anteriores hasta comprobarlas de nuevo. Si el trabajador deja de actualizar durante `max(30 segundos, 3 × PollIntervalMs)`, la proyección MQTT marca las observaciones como obsoletas.

El agente, la presencia en Windows y el acceso DDC/CI tienen disponibilidades distintas. Que el agente esté conectado al broker no demuestra que un monitor responda. La desaparición temporal de un monitor conserva su identidad e historial y lo muestra desconectado.

## Home Assistant

Se anuncia un dispositivo por monitor en:

```text
{DiscoveryPrefix}/device/displaymqtt-{InstanceId}-{monitorId}/config
```

Incluye controles numéricos de brillo/contraste, interruptor de potencia, botones independientes de encender/apagar y un diagnóstico de conexión DDC/CI, según las capacidades detectadas. Los botones de potencia dependen de la disponibilidad del agente para permitir intentar despertar una pantalla cuya lectura ya no responde. El intento aún puede fallar físicamente.

Discovery y estados se reconstruyen después de cada conexión al broker, incluso si este ha perdido su almacén retenido. Con discovery retenido, el nacimiento de Home Assistant actualiza estado sin inundar de nuevo la configuración. Con discovery no retenido, se reanuncian ambos tras un pequeño jitter. Cambiar de retención activada a desactivada limpia primero los mensajes retenidos anteriores.

Para retirar un monitor permanentemente, detén el agente y ejecuta:

```powershell
.\DisplayMQTT.exe --forget monitor-0123456789abcdef
.\DisplayMQTT.exe
```

El siguiente arranque limpia su discovery y mantiene ignorado ese ID. Para recuperarlo, detén el agente y elimina su ID de `forgotten_monitors` en `runtime-state.json`. `Monitors.<id>.Disabled=true` también lo retira de la configuración anunciada y permite reactivarlo poniendo `false`.

La propiedad de los topics se persiste antes de anunciarlos; su retirada se confirma antes de olvidar esa propiedad. Los cambios de prefijo de discovery se reconcilian usando ese registro. No borres `runtime-state.json` para retirar dispositivos: perderías el registro necesario para limpiar sus mensajes retenidos.

## Inicio automático

Los scripts crean una tarea al iniciar sesión, ejecutada con el usuario actual:

```powershell
.\scripts\Install-Startup.ps1 -ExePath C:\DisplayMQTT\DisplayMQTT.exe
Start-ScheduledTask -TaskName DisplayMQTT
.\scripts\Uninstall-Startup.ps1
```

La configuración y el historial se conservan al quitar la tarea. Detén la consola con Ctrl+C cuando sea posible; `Stop-ScheduledTask` termina el proceso y depende del Last Will. El funcionamiento antes del inicio de sesión o como servicio de Windows requiere una validación adicional del acceso a monitores en esa sesión.

## Compilar y verificar

Rust estable, MSRV declarada 1.85. El archivo `Cargo.lock` fija las dependencias de la aplicación.

```bash
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
cargo build --locked
```

En Windows, con las herramientas de compilación MSVC:

```powershell
rustup target add x86_64-pc-windows-msvc
cargo build --locked --release --target x86_64-pc-windows-msvc
```

El `.exe` se genera en `target/x86_64-pc-windows-msvc/release/displaymqtt.exe`. El target MSVC configura CRT estático. El workflow verifica Linux y Windows, prueba el protocolo en Linux y empaqueta un ZIP Windows; las etiquetas `v*` publican ese ZIP mediante GitHub Actions.

Para desarrollar desde Linux:

```bash
cargo run --locked -- --config /tmp/displaymqtt/config.json --init
cargo run --locked -- --config /tmp/displaymqtt/config.json --simulate --list
cargo run --locked -- --config /tmp/displaymqtt/config.json --simulate
# Simular un apagado que hace inaccesible DDC/CI:
cargo run --locked -- --config /tmp/displaymqtt/config.json --simulate --simulate-offline-on-power-off
```

Pruebas de integración en Linux, con `mosquitto`, Python 3 y `openssl` instalados:

```bash
cargo build --locked
python3 tests/mqtt_smoke.py
python3 tests/mqtt_faults.py
```

Si el Mosquitto instalado está limitado por AppArmor y no puede abrir su configuración en `/tmp`, `mqtt_smoke.py` admite `--broker-config-dir RUTA`. El workflow crea una carpeta privada del usuario del runner bajo `/etc/mosquitto/conf.d/`, ruta permitida por el [perfil de AppArmor](https://gitlab.com/apparmor/apparmor/-/blob/master/profiles/apparmor.d/mosquitto). Sólo la configuración temporal del broker se guarda allí; la configuración, estado y logs del agente siguen en su directorio temporal privado. El broker usa un puerto aleatorio en `127.0.0.1`, sin persistencia. No se modifica la política de AppArmor ni el servicio instalado.

La simulación no se selecciona automáticamente. Una ejecución nativa desde Linux produce un error explicativo. [Arquitectura](docs/ARCHITECTURE.md) y [validación física pendiente](docs/WINDOWS_VALIDATION.md).

## Límites de compatibilidad

La identidad PnP permanece estable mientras Windows conserve esa instancia. Cambiar puerto, dock o controlador puede cambiarla; no se presenta como un número de serie EDID ni se garantiza identidad portátil entre conexiones. Si Windows presenta varios monitores físicos detrás de un único monitor lógico o interfaces ambiguas, el backend los omite para evitar controlar una pantalla equivocada.

Las llamadas del controlador gráfico pueden bloquear. Se aíslan en un hilo y MQTT sigue progresando, pero no se pueden cancelar ni deshacer de forma segura una vez iniciadas. Las colas tienen límites y las órdenes antiguas se rechazan. Un cierre espera brevemente al trabajador y permite que Windows libere los recursos al terminar el proceso si un controlador no retorna.

El proyecto utiliza MQTT 3.1.1 con sesiones limpias para evitar órdenes offline antiguas. Reconstruye suscripciones con SUBACK y publica discovery/estado con PUBACK antes de anunciar `online`. Se rechazan las reproducciones que llegan marcadas como retenidas; MQTT 3.1.1 no permite detectar siempre que un emisor usó RETAIN durante una entrega en directo. Los productores deben publicar órdenes sin retención.

Licencia MIT.

