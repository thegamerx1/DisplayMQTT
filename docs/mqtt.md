# MQTT and Home Assistant

## Topics

If `InstanceId` is `pc-a1b2`, the effective prefix is `displaymqtt/pc-a1b2`:

```text
{base}/status                                      agent online/offline
{base}/state                                       ID inventory and backend health
{base}/monitors/{id}/state                          full monitor state as JSON
{base}/monitors/{id}/capabilities                   descriptor and detected controls
{base}/monitors/{id}/status                         presence in the Windows inventory
{base}/monitors/{id}/ddc/status                     DDC/CI access
{base}/monitors/{id}/{brightness|contrast|power}     simplified confirmed value
{base}/monitors/{id}/{control}/status               availability of the control readout
{base}/monitors/{id}/{control}/set                  commands, not retained
{base}/monitors/{id}/result                         result, not retained
```

## Commands

Brightness and contrast take integers `0..100`. Power takes exactly `ON` and `OFF`. Increments, `toggle` and loose boolean parsing aren't supported.

```bash
mosquitto_pub -h BROKER -q 1 -t 'displaymqtt/pc-a1b2/monitors/monitor-0123456789abcdef/brightness/set' -m '60'
mosquitto_pub -h BROKER -q 1 -t 'displaymqtt/pc-a1b2/monitors/monitor-0123456789abcdef/power/set' -m 'OFF'
```

A JSON envelope is also accepted:

```json
{"value":60,"request_id":"brightness-42","expires_at":1796421000000}
```

`expires_at` is optional, in Unix UTC milliseconds, and must be in the future both when the command is received and when it runs. The example shows the format; replace the date. Local queue expiry is checked with a monotonic clock. `request_id` is optional, up to 128 UTF-8 bytes, and must be unique across all commands for this installation.

The last 256 IDs are deduplicated for up to ten minutes while the process is alive. An identical repeat returns its previous result; reusing an ID with different content is rejected. Absolute values are also safe against duplicates without an ID.

Publish commands without retain: commands that arrive flagged as retained are rejected.

## Results

- `applied`: a later readout matches; brightness/contrast tolerate one native quantization step.
- `sent_unconfirmed`: Windows accepted the write, but its effect couldn't be confirmed.
- `failed`: the write failed.
- `rejected`: expired command, monitor/control unavailable, reused ID or unsupported mode.

The result includes `request_id`, `requested`, `confirmed`, `message` and `completed_at`. It's a transient response with a bounded queue, not a durable record. It can be lost under saturation or an MQTT outage. A controller that needs confirmation should wait for the result and reconcile against the published state. The MQTT PUBACK alone doesn't confirm a physical action.

## State semantics

Each control in the JSON publishes `value`, `desired`, `last_confirmed`, `raw_value`, `raw_maximum`, `observed_at` and `error`.

- `value` is the current readout, or `null` when it can't be checked.
- `last_confirmed` and `observed_at` keep the last known observation.
- `desired` records the last attempted command. It isn't enforced continuously or replayed on restart.
- Changes made with the monitor's buttons show up on the next poll.

When a readout is lost, its scalar topic is cleared with an empty retained payload and its availability goes `offline`. The JSON keeps the history. Powering off invalidates previous readouts until they're checked again. If the worker stops updating for `max(30 seconds, 3 × PollIntervalMs)`, the MQTT projection marks observations as stale.

The agent, Windows presence and DDC/CI access have separate availabilities. The agent being connected to the broker doesn't prove a monitor responds. A monitor that disappears temporarily keeps its identity and history and is shown as disconnected.

## Home Assistant

One device per monitor is announced at:

```text
{DiscoveryPrefix}/device/displaymqtt-{InstanceId}-{monitorId}/config
```

It includes number controls for brightness/contrast, a power switch, separate turn on/off buttons and a DDC/CI connection diagnostic, depending on detected capabilities. The power buttons depend on agent availability so you can try to wake a screen whose readout no longer responds. The attempt can still fail physically.

Discovery and states are rebuilt after every broker connection, even if the broker lost its retained store. With retained discovery, the Home Assistant birth message refreshes state without flooding the config again. With non-retained discovery, both are re-announced after a short jitter. Switching retain from on to off clears the previous retained messages first.

### Removing a monitor

Stop the agent and run:

```powershell
.\DisplayMQTT.exe --forget monitor-0123456789abcdef
.\DisplayMQTT.exe
```

The next start clears its discovery and keeps that ID ignored. To bring it back, stop the agent and remove its ID from `forgotten_monitors` in `runtime-state.json`. `Monitors.<id>.Disabled=true` also removes it from the announced config, and setting it back to `false` re-enables it.

Topic ownership is persisted before announcing and its removal is confirmed before that ownership is forgotten. Discovery prefix changes are reconciled using that registry. Don't delete `runtime-state.json` to remove devices: you'd lose the record needed to clean up their retained messages.
