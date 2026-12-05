#!/usr/bin/env python3
"""Deterministic MQTT fault injection: delayed ACKs and refused subscriptions."""
import argparse
import json
import os
from pathlib import Path
import signal
import socket
import ssl
import struct
import subprocess
import tempfile
import threading
import time

from mqtt_smoke import packet, utf8, stop

BASE = "fault-tests/test-pc"
BRIGHTNESS = BASE + "/monitors/monitor-simulated/brightness"


class Wire:
    def __init__(self, sock):
        self.sock = sock
        sock.settimeout(8)

    def exact(self, count):
        data = bytearray()
        while len(data) < count:
            chunk = self.sock.recv(count - len(data))
            if not chunk:
                raise EOFError()
            data.extend(chunk)
        return bytes(data)

    def receive(self):
        header = self.exact(1)[0]
        length, multiplier = 0, 1
        while True:
            byte = self.exact(1)[0]
            length += (byte & 127) * multiplier
            if not byte & 128:
                return header, self.exact(length)
            multiplier *= 128
            assert multiplier <= 128 ** 4

    def handshake(self, denied=False):
        header, _ = self.receive()
        assert header >> 4 == 1
        self.sock.sendall(b"\x20\x02\x00\x00")
        header, body = self.receive()
        assert header >> 4 == 8
        self.sock.sendall(packet(0x90, body[:2] + (b"\x80" if denied else b"\x01")))

    def ack(self, identifier):
        self.sock.sendall(b"\x40\x02" + identifier)

    def publish(self, topic, payload):
        self.sock.sendall(packet(0x30, utf8(topic) + payload))

    def publication(self):
        while True:
            header, body = self.receive()
            if header >> 4 == 12:
                self.sock.sendall(b"\xd0\x00")
                continue
            assert header >> 4 == 3, (header, body)
            length = struct.unpack("!H", body[:2])[0]
            topic = body[2:2 + length].decode()
            identifier = body[2 + length:4 + length]
            return topic, body[4 + length:], identifier

    def bootstrap(self):
        online = brightness = False
        while not (online and brightness):
            topic, payload, identifier = self.publication()
            self.ack(identifier)
            online |= topic == BASE + "/status" and payload == b"online"
            brightness |= topic == BRIGHTNESS and payload == b"50"

    def wait_brightness(self, value, acknowledge=True):
        while True:
            topic, payload, identifier = self.publication()
            if topic == BRIGHTNESS and payload == value:
                if acknowledge:
                    self.ack(identifier)
                return identifier
            self.ack(identifier)


def reversion(wire, _agent):
    wire.handshake()
    wire.bootstrap()
    wire.publish(BRIGHTNESS + "/set", b"60")
    pending = wire.wait_brightness(b"60", acknowledge=False)
    wire.publish(BRIGHTNESS + "/set", b"50")
    time.sleep(0.35)  # backend's second observation completes while ACK is held
    wire.ack(pending)
    wire.wait_brightness(b"50")


def shutdown_pending(wire, agent):
    wire.handshake()
    wire.bootstrap()
    wire.publish(BRIGHTNESS + "/set", b"60")
    pending = wire.wait_brightness(b"60", acknowledge=False)
    agent.send_signal(signal.SIGTERM)
    time.sleep(0.15)
    wire.ack(pending)
    topic, payload, offline_id = wire.publication()
    assert topic == BASE + "/status" and payload == b"offline", (topic, payload)
    wire.sock.settimeout(0.15)
    try:
        header, _ = wire.receive()
        raise AssertionError(f"Packet {header:x} sent before offline PUBACK")
    except socket.timeout:
        pass
    finally:
        wire.sock.settimeout(8)
    wire.ack(offline_id)
    header, body = wire.receive()
    assert header == 0xE0 and body == b"", (header, body)
    agent.wait(timeout=5)
    assert agent.returncode == 0


def denied_subscription(wire, agent):
    wire.handshake(denied=True)
    try:
        header, body = wire.receive()
        raise AssertionError(f"Agent published after refused SUBACK: {header:x} {body!r}")
    except EOFError:
        pass
    assert agent.poll() is None, "Agent should retry a broker policy failure"
    stop(agent)
    assert agent.returncode == 0


def run_case(binary, scenario, tls=False, trust=False, rejected=False, hostname="127.0.0.1"):
    with tempfile.TemporaryDirectory(prefix="displaymqtt-fault-") as temporary:
        directory = Path(temporary)
        path = directory / "config.json"
        subprocess.run([binary, "--config", str(path), "--init"], check=True, stdout=subprocess.DEVNULL)
        config = json.loads(path.read_text())
        with socket.socket() as listener:
            listener.bind(("127.0.0.1", 0))
            listener.listen(1)
            listener.settimeout(8)
            config.update(BrokerHost=hostname, BrokerPort=listener.getsockname()[1], InstanceId="test-pc", BaseTopic="fault-tests", DiscoveryEnabled=False, PollIntervalMs=1000, UseEncryption=tls)
            tls_context = None
            if tls:
                cert, key = directory / "ca.pem", directory / "key.pem"
                subprocess.run(["openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-keyout", str(key), "-out", str(cert), "-days", "1", "-subj", "/CN=localhost", "-addext", "subjectAltName=DNS:localhost"], check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
                tls_context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
                tls_context.load_cert_chain(cert, key)
                if trust:
                    config["CaCertificatePath"] = str(cert)
            path.write_text(json.dumps(config))
            with (directory / "agent.log").open("w+") as log:
                agent = subprocess.Popen([binary, "--config", str(path), "--simulate"], stdout=log, stderr=subprocess.STDOUT, env={**os.environ, "RUST_LOG": "info"})
                failures = []

                def serve():
                    try:
                        connection, _ = listener.accept()
                        with connection:
                            if tls_context:
                                connection.settimeout(8)
                                assert connection.recv(1, socket.MSG_PEEK) == b"\x16", "TLS silently downgraded to plaintext"
                                try:
                                    secure = tls_context.wrap_socket(connection, server_side=True)
                                except ssl.SSLError:
                                    if not rejected:
                                        raise
                                    stop(agent)
                                    assert agent.returncode == 0
                                    return
                                with secure:
                                    assert not rejected, "Invalid/untrusted TLS peer was accepted"
                                    scenario(Wire(secure), agent)
                            else:
                                scenario(Wire(connection), agent)
                    except Exception as error:
                        failures.append(error)

                thread = threading.Thread(target=serve, daemon=True)
                thread.start()
                thread.join(timeout=20)
                try:
                    assert not thread.is_alive(), "Fault scenario exceeded its deadline"
                    if failures:
                        raise failures[0]
                    print("PASS " + scenario.__name__ + (f" (TLS trust={trust}, rejected={rejected}, host={hostname})" if tls else ""))
                except Exception:
                    log.flush()
                    log.seek(0)
                    print(log.read()[-10000:])
                    raise
                finally:
                    stop(agent, force=True)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", type=Path, default=Path("target/debug/displaymqtt"))
    args = parser.parse_args()
    for scenario in (reversion, shutdown_pending, denied_subscription):
        run_case(str(args.binary.resolve()), scenario)
    run_case(str(args.binary.resolve()), reversion, tls=True, hostname="localhost", rejected=True)
    run_case(str(args.binary.resolve()), reversion, tls=True, trust=True, hostname="localhost")
    run_case(str(args.binary.resolve()), reversion, tls=True, trust=True, hostname="127.0.0.1", rejected=True)


if __name__ == "__main__":
    main()

