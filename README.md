# DisplayMQTT

Control your monitors' brightness, contrast and power from Home Assistant.
It's a small Windows program that talks to your screens over DDC/CI and to Home Assistant over MQTT.

![Home Assistant device page with brightness, contrast, power switch and turn on/off buttons](docs/home-assistant-device.png)

## Features

- Brightness and contrast for each monitor from Home Assistant, one device per screen.
- Turn monitors on and off (if the monitor allows it, see [Limitations](#limitations)).
- Multiple screens: each one keeps its identity even if the order or name changes.
- If you use the buttons on the monitor, Home Assistant picks up the change.
- A single `.exe`, no Rust or .NET install needed.

![Home Assistant dashboard with two monitors](docs/home-assistant-dashboard.png)

## Getting started

You need Windows 10/11 x64, monitors with DDC/CI turned on in their menu, and an MQTT broker.

1. Get it in one of two ways:

   - Download the ZIP from [Releases](https://github.com/thegamerx1/DisplayMQTT/releases) and unzip it.
   - Or install it with [Scoop](https://scoop.sh):

     ```powershell
     scoop bucket add thegamerx1 https://github.com/thegamerx1/scoop_bucket
     scoop install thegamerx1/displaymqtt
     ```

2. Create the config and fill in your broker details (`BrokerHost`, `BrokerPort`, `Username`, `Password`):

   ```powershell
   .\DisplayMQTT.exe --init
   notepad "$env:LOCALAPPDATA\displaymqtt\config.json"
   ```

3. Check that it sees your monitors, then start it:

   ```powershell
   .\DisplayMQTT.exe --list
   .\DisplayMQTT.exe
   ```

Your monitors show up in Home Assistant on their own. Press Ctrl+C to stop it.

### Start at login

```powershell
.\scripts\Install-Startup.ps1 -ExePath C:\DisplayMQTT\DisplayMQTT.exe
```

To remove it: `.\scripts\Uninstall-Startup.ps1`.

## Usage without Home Assistant

```bash
mosquitto_pub -h <broker> -q 1 -t 'displaymqtt/<instance>/monitors/<monitor>/brightness/set' -m '60'
```

`--list` gives you each monitor's ID. All topics and payloads are in [docs/mqtt.md](docs/mqtt.md).

## Limitations

- Some monitors stop answering DDC/CI once they're off. Those can't be turned back on from here.
- Docks, adapters and KVMs have to pass DDC/CI through.
- The PC has to be on and logged in.

## Why

I wanted a way to turn my monitors on and off remotely while watching shows and movies. With a Home Assistant automation I can switch off my secondary monitors, which removes distractions and makes it feel a lot more cinematic. It also makes it easy to change brightness and contrast when I'm watching from a distance.

## More docs

[Configuration](docs/configuration.md) · [MQTT and Home Assistant](docs/mqtt.md) · [Building and development](docs/development.md) · [Limitations](docs/limitations.md) · [Architecture](docs/ARCHITECTURE.md) · [Changelog](CHANGELOG.md)

## License

[MIT](LICENSE)
