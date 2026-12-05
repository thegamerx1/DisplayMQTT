#!/usr/bin/env python3
"""Real-broker lifecycle checks. Python stdlib only; needs a mosquitto executable."""
import argparse
import json
import os
from pathlib import Path
import select
import signal
import socket
import struct
import subprocess
import tempfile
import time


def utf8(text):
    value = text.encode()
    return struct.pack("!H", len(value)) + value


def packet(header, body):
    length = len(body)
    encoded = bytearray([header])
    while True:
        value = length % 128
        length //= 128
        encoded.append(value | (128 if length else 0))
        if not length:
            return bytes(encoded) + body


class Client:
    """Small MQTT 3.1.1 test observer; production uses rumqttc."""
    def __init__(self, port):
        self.socket = socket.create_connection(("127.0.0.1", port), timeout=3)
        self.buffer = bytearray()
        self.messages = []
        self.latest = {}
        self.acks = set()
        self.counter = 1
        self.socket.sendall(packet(0x10, utf8("MQTT") + b"\x04\x02\x00\x1e" + utf8("test" + os.urandom(6).hex())))
        header, body = self.frame(3)
        assert header == 0x20 and body == b"\x00\x00", (header, body)
        self.socket.sendall(packet(0x82, b"\x00\x01" + utf8("#") + b"\x01"))
        until = time.monotonic() + 3
        while time.monotonic() < until:
            if self.poll(0.1) == 9:
                break
        else:
            raise AssertionError("Observer subscription timed out")

    def frame(self, timeout):
        deadline = time.monotonic() + timeout
        while True:
            if len(self.buffer) >= 2:
                length, multiplier, offset = 0, 1, 1
                while offset < len(self.buffer):
                    value = self.buffer[offset]
                    length += (value & 127) * multiplier
                    offset += 1
                    if not value & 128:
                        if len(self.buffer) >= offset + length:
                            header = self.buffer[0]
                            body = bytes(self.buffer[offset:offset + length])
                            del self.buffer[:offset + length]
                            return header, body
                        break
                    multiplier *= 128
                    assert multiplier <= 128 ** 4, "Invalid MQTT remaining length"
            remaining = deadline - time.monotonic()
            if remaining <= 0 or not select.select([self.socket], [], [], remaining)[0]:
                return None, None
            data = self.socket.recv(65536)
            if not data:
                raise EOFError("Broker closed observer connection")
            self.buffer.extend(data)

    def poll(self, timeout=0.1):
        header, body = self.frame(timeout)
        if header is None:
            return None
        kind = header >> 4
        if kind == 3:
            length = struct.unpack("!H", body[:2])[0]
            topic = body[2:2 + length].decode()
            offset = 2 + length
            if (header >> 1) & 3:
                packet_id = body[offset:offset + 2]
                offset += 2
                self.socket.sendall(b"\x40\x02" + packet_id)
            message = (topic, body[offset:], bool(header & 1))
            self.messages.append(message)
            self.latest[topic] = message[1]
        elif kind == 4:
            self.acks.add(struct.unpack("!H", body)[0])
        return kind

    def publish(self, topic, payload, retain=False):
        self.counter += 1
        identifier = self.counter
        if isinstance(payload, str):
            payload = payload.encode()
        self.socket.sendall(packet(0x32 | int(retain), utf8(topic) + struct.pack("!H", identifier) + payload))
        deadline = time.monotonic() + 3
        while identifier not in self.acks:
            assert time.monotonic() < deadline, "Controller PUBACK timed out"
            self.poll()

    def wait(self, topic, predicate, timeout=15):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            if topic in self.latest and predicate(self.latest[topic]):
                return self.latest[topic]
            self.poll(min(0.1, deadline - time.monotonic()))
        raise AssertionError(f"Timed out on {topic}; last={self.latest.get(topic)!r}")

    def drain(self, seconds):
        deadline = time.monotonic() + seconds
        while time.monotonic() < deadline:
            self.poll(min(0.1, deadline - time.monotonic()))

    def close(self):
        try:
            self.socket.sendall(b"\xe0\x00")
        except OSError:
            pass
        self.socket.close()


def unused_port():
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def stop(process, force=False):
    if process and process.poll() is None:
        process.kill() if force else process.send_signal(signal.SIGTERM)
        process.wait(timeout=12)


def start_broker(executable, config_path, log, port, timeout=5):
    process = subprocess.Popen([executable, "-c", str(config_path)], stdout=log, stderr=subprocess.STDOUT)
    try:
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            code = process.poll()
            if code is not None:
                raise RuntimeError(
                    f"Broker exited with code {code}; config={config_path}. "
                    "If the installed Mosquitto is confined by AppArmor, use "
                    "--broker-config-dir with a writable directory under /etc/mosquitto/conf.d/."
                )
            try:
                with socket.create_connection(("127.0.0.1", port), timeout=0.1):
                    return process
            except OSError:
                time.sleep(0.05)
        raise TimeoutError(f"Broker listener not ready on 127.0.0.1:{port}; config={config_path}")
    except BaseException:
        # Ownership is still here until return. The caller cannot clean up a
        # broker that failed readiness before its Popen object was returned.
        stop(process, force=True)
        raise


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", type=Path, default=Path("target/debug/displaymqtt"))
    parser.add_argument("--mosquitto", default="mosquitto")
    parser.add_argument(
        "--broker-config-dir", type=Path,
        help="Writable parent for the broker's temporary config directory. On confined Ubuntu installs, use a private directory under /etc/mosquitto/conf.d/.",
    )
    args = parser.parse_args()
    binary = str(args.binary.resolve())
    broker = agent = observer = None
    with (
        tempfile.TemporaryDirectory(prefix="displaymqtt-integration-") as temporary,
        tempfile.TemporaryDirectory(prefix="displaymqtt-broker-", dir=args.broker_config_dir) as broker_temporary,
    ):
        directory = Path(temporary)
        config_path = directory / "config.json"
        subprocess.run([binary, "--config", str(config_path), "--init"], check=True, stdout=subprocess.DEVNULL)
        config = json.loads(config_path.read_text())
        port = unused_port()
        config.update(BrokerHost="127.0.0.1", BrokerPort=port, InstanceId="integration-pc", BaseTopic="displaymqtt-tests", DiscoveryPrefix="homeassistant-tests", HomeAssistantStatusTopic="ha-tests/status", KeepAliveSeconds=15, ReconnectMaxSeconds=2, PollIntervalMs=1000, RescanIntervalSeconds=5)
        config_path.write_text(json.dumps(config))
        # Keep the broker config separate from private agent files. Packaged
        # Mosquitto may be confined to /etc/mosquitto/conf.d/** by AppArmor.
        broker_config = Path(broker_temporary) / "mosquitto.conf"
        broker_config.write_text(f"listener {port} 127.0.0.1\nallow_anonymous true\npersistence false\n")
        broker_log = (directory / "broker.log").open("w+")
        agent_log = (directory / "agent.log").open("w+")
        base = "displaymqtt-tests/integration-pc"
        monitor = base + "/monitors/monitor-simulated"
        discovery = "homeassistant-tests/device/displaymqtt-integration-pc-monitor-simulated/config"

        def start_agent():
            return subprocess.Popen([binary, "--config", str(config_path), "--simulate"], stdout=agent_log, stderr=subprocess.STDOUT, env={**os.environ, "RUST_LOG": "info"})

        try:
            broker = start_broker(args.mosquitto, broker_config, broker_log, port)
            observer = Client(port)
            observer.publish(monitor + "/brightness/set", "99", retain=True)
            agent = start_agent()
            observer.wait(base + "/status", lambda p: p == b"online")
            observer.wait(monitor + "/brightness", lambda p: p == b"50")
            document = json.loads(observer.wait(discovery, lambda p: bool(p)))
            assert document["origin"]["name"] == "DisplayMQTT"
            assert document["components"]["brightness"]["retain"] is False
            assert "power_on" in document["components"]
            print("PASS bootstrap, device discovery and retained-command rejection")

            command = json.dumps({"value": 61, "request_id": "test-1"})
            observer.publish(monitor + "/brightness/set", command)
            result = json.loads(observer.wait(monitor + "/result", lambda p: json.loads(p).get("request_id") == "test-1"))
            assert result["status"] == "applied"
            observer.wait(monitor + "/brightness", lambda p: p == b"61")
            observer.publish(monitor + "/brightness/set", command)
            observer.drain(0.4)
            duplicate = json.loads(observer.latest[monitor + "/result"])
            assert duplicate["completed_at"] == result["completed_at"]
            observer.publish(monitor + "/brightness/set", json.dumps({"value": 20, "request_id": "test-1"}))
            observer.wait(monitor + "/result", lambda p: json.loads(p)["status"] == "rejected")
            observer.publish(monitor + "/brightness/set", "101")
            observer.drain(0.3)
            assert observer.latest[monitor + "/brightness"] == b"61"
            print("PASS commands, physical readback, duplicate IDs and invalid payloads")

            observer.drain(0.2)
            discovery_count = sum(t == discovery for t, _, _ in observer.messages)
            observer.publish("ha-tests/status", "online")
            observer.drain(5.5)
            assert sum(t == discovery for t, _, _ in observer.messages) == discovery_count
            print("PASS HA birth refresh without retained discovery flood")

            observer.close()
            observer = None
            stop(broker)
            broker = None
            time.sleep(0.3)
            assert agent.poll() is None, "Agent exited during broker outage"
            broker = start_broker(args.mosquitto, broker_config, broker_log, port)  # persistence=false: all retained data is gone
            observer = Client(port)
            observer.wait(base + "/status", lambda p: p == b"online")
            observer.wait(monitor + "/brightness", lambda p: p == b"61")
            observer.wait(discovery, bool)
            print("PASS broker restart and complete retained-store reconstruction")

            stop(agent)
            assert agent.returncode == 0
            agent = None
            observer.wait(base + "/status", lambda p: p == b"offline")
            fresh = Client(port)
            fresh.wait(base + "/status", lambda p: p == b"offline")
            fresh.close()
            print("PASS graceful shutdown leaves retained offline")

            observer.publish(monitor + "/brightness/set", "99", retain=True)
            agent = start_agent()
            observer.wait(base + "/status", lambda p: p == b"online")
            observer.wait(monitor + "/brightness", lambda p: p == b"50")
            stop(agent, force=True)
            agent = None
            observer.wait(base + "/status", lambda p: p == b"offline")
            print("PASS process restart reads hardware and kill publishes Last Will")

            config["DiscoveryRetain"] = False
            config_path.write_text(json.dumps(config))
            agent = start_agent()
            observer.wait(base + "/status", lambda p: p == b"online")
            fresh = Client(port)
            fresh.drain(0.3)
            assert discovery not in fresh.latest, "Old retained discovery survived retention-policy migration"
            fresh.close()
            observer.drain(0.2)
            count = sum(t == discovery and bool(p) for t, p, _ in observer.messages)
            observer.publish("ha-tests/status", "online")
            observer.drain(5.5)
            assert sum(t == discovery and bool(p) for t, p, _ in observer.messages) > count
            stop(agent)
            agent = None
            observer.wait(base + "/status", lambda p: p == b"offline")
            print("PASS discovery retention migration and non-retained HA birth replay")

            subprocess.run([binary, "--config", str(config_path), "--forget", "monitor-simulated"], check=True, stdout=subprocess.DEVNULL)
            agent = start_agent()
            observer.wait(discovery, lambda p: p == b"")
            observer.wait(base + "/status", lambda p: p == b"online")
            fresh = Client(port)
            fresh.drain(0.3)
            assert discovery not in fresh.latest, "Forgotten discovery survived retained cleanup"
            fresh.close()
            stop(agent)
            agent = None
            print("PASS durable discovery ownership and explicit removal")
        except Exception:
            agent_log.flush()
            agent_log.seek(0)
            print("\nAgent log:\n" + agent_log.read()[-12000:])
            broker_log.flush()
            broker_log.seek(0)
            print("\nBroker log:\n" + broker_log.read()[-4000:])
            raise
        finally:
            if observer:
                observer.close()
            stop(agent, force=True)
            stop(broker, force=True)
            agent_log.close()
            broker_log.close()


if __name__ == "__main__":
    main()

