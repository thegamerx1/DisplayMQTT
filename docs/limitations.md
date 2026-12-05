# Compatibility limits

The PnP identity stays stable as long as Windows keeps that instance. Changing port, dock or driver can change it; it isn't an EDID serial number and isn't guaranteed to be portable across connections. If Windows presents several physical monitors behind a single logical monitor, or ambiguous interfaces, the backend skips them so it never controls the wrong screen.

Graphics driver calls can block. They're isolated in a thread and MQTT keeps going, but once started they can't be safely cancelled or undone. Queues are bounded and old commands are rejected. On shutdown the agent waits briefly for the worker and lets Windows free resources when the process exits if a driver never returns.

The project uses MQTT 3.1.1 with clean sessions to avoid replaying old offline commands. It rebuilds subscriptions with SUBACK and publishes discovery/state with PUBACK before announcing `online`. Replays that arrive flagged as retained are rejected; MQTT 3.1.1 can't always tell whether a sender used RETAIN during a live delivery. Producers must publish commands without retain.
