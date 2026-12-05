# Building and development

Stable Rust, declared MSRV 1.85. `Cargo.lock` pins the application dependencies.

```bash
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
cargo build --locked
```

## Windows executable

With the MSVC build tools:

```powershell
rustup target add x86_64-pc-windows-msvc
cargo build --locked --release --target x86_64-pc-windows-msvc
```

The `.exe` ends up in `target/x86_64-pc-windows-msvc/release/displaymqtt.exe`. The MSVC target uses a static CRT. The workflow checks Linux and Windows, tests the protocol on Linux and packages a Windows ZIP; `v*` tags publish that ZIP through GitHub Actions.

## Developing on Linux

Simulation is never picked automatically. A native run on Linux fails with an explanatory error.

```bash
cargo run --locked -- --config /tmp/displaymqtt/config.json --init
cargo run --locked -- --config /tmp/displaymqtt/config.json --simulate --list
cargo run --locked -- --config /tmp/displaymqtt/config.json --simulate
# Simulate a power-off that makes DDC/CI unreachable:
cargo run --locked -- --config /tmp/displaymqtt/config.json --simulate --simulate-offline-on-power-off
```

## Integration tests

On Linux, with `mosquitto`, Python 3 and `openssl` installed:

```bash
cargo build --locked
python3 tests/mqtt_smoke.py
python3 tests/mqtt_faults.py
```

If the installed Mosquitto is confined by AppArmor and can't open its config in `/tmp`, `mqtt_smoke.py` accepts `--broker-config-dir PATH`. The workflow creates a folder owned by the runner user under `/etc/mosquitto/conf.d/`, a path allowed by the [AppArmor profile](https://gitlab.com/apparmor/apparmor/-/blob/master/profiles/apparmor.d/mosquitto). Only the broker's temporary config goes there; the agent's config, state and logs stay in its private temp directory. The broker uses a random port on `127.0.0.1` with no persistence. The AppArmor policy and the installed service aren't modified.

More context: [Architecture](ARCHITECTURE.md) and [physical validation on Windows](WINDOWS_VALIDATION.md).
