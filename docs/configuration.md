# Configuration

The config lives in `%LOCALAPPDATA%\displaymqtt\config.json`. The inventory, last observations and discovery registry are stored in `runtime-state.json` in the same folder.

```powershell
.\DisplayMQTT.exe --init           # create config.json with a new InstanceId
.\DisplayMQTT.exe --check-config   # validate the file without starting
.\DisplayMQTT.exe --list           # query the screens without changing their controls
```

You can also use your own folder:

```powershell
.\DisplayMQTT.exe --config C:\DisplayMQTT\config.json --init
.\DisplayMQTT.exe --config C:\DisplayMQTT\config.json
```

Stop the agent before editing its config or running actions that need its exclusive lock.

## Installation identity

Each installation generates its `InstanceId` once. Keep it when updating. For another installation, generate a new file; copying the same identity to two machines causes MQTT and Home Assistant collisions. The agent prevents two local processes with the same identity.

## Options

[config.example.json](../config.example.json) contains every option. When copying it, leave `InstanceId` empty and run `--init` to generate one. Unknown keys, out-of-range values and invalid JSON produce an error; the existing file is kept.

| Option | Default | Purpose |
|---|---|---|
| `BrokerHost`, `BrokerPort` | `localhost`, `1883` | Broker address and port. |
| `Username`, `Password` | `null` | Optional authentication. |
| `UseEncryption` | `false` | Turns TLS on. The port alone doesn't enable it. |
| `CaCertificatePath` | `null` | Optional PEM certificate of a private CA. Path relative to the config folder. |
| `BaseTopic` | `displaymqtt` | Protocol prefix. |
| `UseInstanceInBaseTopic` | `true` | Appends `/{InstanceId}` to the prefix. |
| `DiscoveryEnabled`, `DiscoveryRetain` | `true`, `true` | Home Assistant integration and retain policy. |
| `DiscoveryPrefix` | `homeassistant` | Discovery prefix. |
| `HomeAssistantStatusTopic` | `homeassistant/status` | Subscription to the Home Assistant birth message. |
| `HomeAssistantOnlinePayload` | `online` | Payload that triggers Home Assistant reconciliation. |
| `PollIntervalMs` | `5000` | Periodic control readout. Minimum 1000 ms. |
| `RescanIntervalSeconds` | `30` | Refresh of the inventory and physical handles. |
| `CommandTtlSeconds` | `10` | Maximum time in the queue before a write starts. |
| `KeepAliveSeconds` | `60` | MQTT Keep Alive, handled by the library. |
| `ReconnectMinSeconds`, `ReconnectMaxSeconds` | `1`, `60` | Bounds of the exponential backoff with jitter. |
| `ConnectTimeoutSeconds` | `10` | Connection setup timeout. |
| `MaxMonitors` | `32` | Limit of known monitors, disconnected ones included. Maximum 64. |
| `PowerOffValue` | `4` | D6 power-off mode: 4 or 5, depending on the monitor. |

## TLS

TLS uses the system trust store and validates the chain and server name. There's no option to skip validation and no automatic fallback to plain text. Use TLS for connections that cross untrusted networks. Protect the config file, since it may contain the password.

## Per-monitor settings

They use the IDs shown by `--list`:

```json
"Monitors": {
  "monitor-0123456789abcdef": {
    "Name": "Left screen",
    "PowerOffValue": 5,
    "Disabled": false
  }
}
```

Omitted fields keep their defaults. If the monitor advertises D6 modes and the chosen value isn't one of them, the command is rejected. If its firmware omits the list but D6 support has been established, the configured value is used; check it physically before automating it. Changing `Name` keeps the MQTT and Home Assistant identities.

## Start at login

The scripts create a logon task that runs as the current user:

```powershell
.\scripts\Install-Startup.ps1 -ExePath C:\DisplayMQTT\DisplayMQTT.exe
Start-ScheduledTask -TaskName DisplayMQTT
.\scripts\Uninstall-Startup.ps1
```

Config and history are kept when the task is removed. Stop the console with Ctrl+C when possible so it publishes `offline` before disconnecting; `Stop-ScheduledTask` kills the process and relies on the Last Will. Running before login or as a Windows service needs further validation of monitor access in that session.
