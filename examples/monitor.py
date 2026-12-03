"""Python 3.11+. Reuse Monitor across polls in the website backend."""
import argparse
import json
from pathlib import Path
import socket
import ssl
import struct
import tomllib


class Monitor:
    def __init__(self, host, port, name, cert, key):
        context = ssl.create_default_context(cafile=cert)
        context.minimum_version = ssl.TLSVersion.TLSv1_3
        context.set_alpn_protocols(["hyp-health/1"])
        raw = socket.create_connection((host, port), timeout=5)
        self.sock = context.wrap_socket(raw, server_hostname=name)
        if self.sock.selected_alpn_protocol() != "hyp-health/1":
            self.sock.close()
            raise ValueError("unexpected service")
        token = key.encode()
        self.sock.sendall(bytes([len(token)]) + token)
        self._metadata = {}

    def close(self):
        self.sock.close()

    def read(self, n):
        result = bytearray()
        while len(result) < n:
            block = self.sock.recv(n - len(result))
            if not block:
                raise EOFError("node disconnected")
            result.extend(block)
        return bytes(result)

    def ping(self):
        self.sock.sendall(b"\x01")
        return self.read(1) == b"\x81"

    def status(self):
        self.sock.sendall(b"\x02")
        role, state, flags, _, players, uptime, *metrics = struct.unpack(">4B2I6H", self.read(24))
        fields = ["age_s", "hy2_ms", "hy2_jitter_ms", "tcp_ms", "tcp_jitter_ms", "target_ms"]
        result = dict(zip(fields, (None if x == 65535 else x for x in metrics)))
        result.update(role={1: "relay", 2: "exit"}.get(role),
                      state={0: "starting", 1: "ready", 2: "degraded", 3: "down", 4: "unknown"}.get(state),
                      uptime_s=uptime, ready=state in (1, 2))
        if role == 1:
            result.update(players=players, preferred="hy2" if flags & 4 else "tcp",
                          tcp_up=bool(flags & 1), hy2_up=bool(flags & 2))
        return result

    def metadata(self):
        self.sock.sendall(b"\x04")
        length = int.from_bytes(self.read(4), "big")
        if length > 65536:
            raise ValueError("oversized metadata")
        if length:
            self._metadata.update(json.loads(self.read(length)))
        return self._metadata.copy()

    def detail(self):
        self.sock.sendall(b"\x03")
        length = int.from_bytes(self.read(2), "big")
        if length > 256:
            raise ValueError("oversized detail")
        data = self.read(length)
        values = {}
        fields = {1: "preference_changes", 2: "failed_probes", 3: "session_migrations", 4: "planned_handoffs"}
        while data:
            if len(data) < 2 or data[1] > len(data) - 2:
                raise ValueError("truncated detail")
            tag, size = data[:2]
            if tag in fields:
                values[fields[tag]] = int.from_bytes(data[2:2+size], "big")
            data = data[2+size:]
        return values


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    for arg in ("host", "port", "name", "cert", "monitor_toml"):
        parser.add_argument(arg)
    args = parser.parse_args()
    key = tomllib.loads(Path(args.monitor_toml).read_text(encoding="utf-8"))["monitor_key"]
    node = Monitor(args.host, int(args.port), args.name, args.cert, key)
    try:
        print(json.dumps(node.status() | node.detail() | node.metadata(), ensure_ascii=False))
    finally:
        node.close()
