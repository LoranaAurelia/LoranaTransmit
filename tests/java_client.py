"""Exercise the packaged Java transport and nested dependencies against real local nodes.

Run after building the Rust binaries and the Fabric jar and testClasses.
python tests/java_client.py target/release
"""
import asyncio as aio
import io
import json
import os
from pathlib import Path
import sys
import zipfile

import loopback as lab

ROOT = Path(__file__).resolve().parents[1]
BUILD = ROOT / "fabric/build/public-client/26.1"
JAR = BUILD / "libs/LoranaTransmit-0.7.0.jar"


def check_archive(data):
    with zipfile.ZipFile(io.BytesIO(data)) as archive:
        for name in archive.namelist():
            body = archive.read(name)
            if name.endswith(".jar"):
                check_archive(body)
            assert not name.lower().endswith((".exe", ".dll", ".so", ".dylib", ".jnilib", ".key")), name
            assert not body.startswith((b"MZ", b"\x7fELF")), name
            if name.startswith("local/loranatransmit/") and name.endswith(".class"):
                assert b"java/lang/ProcessBuilder" not in body and b"os.arch" not in body, name
                assert b"loadLibrary" not in body, name


async def exercise(cp, port, mode):
    front = lab.free_port()
    sockets = set()

    async def forward(reader, writer):
        other, upstream = await aio.open_connection(lab.HOST, port)
        sockets.update((writer, upstream))
        await aio.gather(lab.pipe(reader, upstream), lab.pipe(other, writer))

    gate = await aio.start_server(forward, lab.HOST, front)
    class LossForward(lab.UdpForward):
        sent = 0

        def datagram_received(self, data, addr):
            if mode == "loss" and addr != self.dest and len(data) > 900:
                self.sent += 1
                if self.sent % 23 == 0:
                    return
            super().datagram_received(data, addr)

    udp, transport = await aio.get_running_loop().create_datagram_endpoint(
        lambda: LossForward((lab.HOST, port)), local_addr=(lab.HOST, front))
    if mode == "auto":
        transport.delay = .007
    before = len(lab.connections)
    login = lab.handshake(2) + lab.frame(b"\0\x05Alice" + bytes(16))
    args = ["cut"] if mode in ("tcp", "hy2") else []
    labels = []
    try:
        p = await aio.create_subprocess_exec(
            "java", "-XX:ActiveProcessorCount=2", "-Xmx320m", "-Djava.awt.headless=true", "-cp", cp,
            "local.loranatransmit.LoranaTransmitTransportCheck", str(front), login.hex(), mode, *args,
            stdin=aio.subprocess.PIPE, stdout=aio.subprocess.PIPE,
            env=dict(os.environ, LORANA_TEST_CA=str(lab.ROOT / "relay/server.pem")))
        lab.processes.append(p)
        while line := await p.stdout.readline():
            print(line.decode().strip(), flush=True)
            if line.startswith(b"ROUTE "):
                labels.append(line.split()[1])
            if line.startswith(b"CUT"):
                if mode == "tcp":
                    gate.close()
                    for w in sockets:
                        w.transport.abort()
                else:
                    transport.enabled = False
                p.stdin.write(b"1")
        assert await p.wait() == 0
        if mode == "reject":
            assert len(lab.connections) == before
        else:
            assert len(lab.connections) == before + 1
            if mode == "loss":
                assert labels[0] == b"HY2"
            else:
                assert set(labels) == {b"TCP", b"HY2"}, labels
    finally:
        gate.close()
        udp.close()
        for w in sockets:
            w.close()


async def main():
    check_archive(JAR.read_bytes())
    with zipfile.ZipFile(JAR) as archive:
        deps = [archive.extract(n, lab.ROOT) for n in archive.namelist() if n.endswith(".jar")]
    assert len(deps) == 6
    # Gradle may retire another Minecraft version's test output. Compile the
    # small harness against the exact release and its extracted dependencies.
    cp = os.pathsep.join(map(str, [JAR, *deps, lab.ROOT]))
    source = ROOT / "fabric/src/test/java/local/loranatransmit/LoranaTransmitTransportCheck.java"
    compiler = await aio.create_subprocess_exec("javac", "-J-XX:ActiveProcessorCount=2", "-encoding", "UTF-8",
                                                "-cp", cp, "-d", lab.ROOT, source)
    if await compiler.wait():
        raise RuntimeError("Java transport harness compilation failed")
    keys = await lab.identity("exit")
    relay = await lab.identity("relay")
    backend = await aio.start_server(lab.target, lab.HOST, 0)
    exit_port = lab.free_port()
    relay_port = lab.free_port()
    try:
        for role, port, auth in [("exit", exit_port, keys), ("relay", relay_port, relay)]:
            config = dict(name=role, listen=f"{lab.HOST}:{port}", cert="server.pem", key="server.key",
                          max_players=8, monitor_key=auth["monitor_key"])
            if role == "exit":
                config.update(node_key=keys["node_key"],
                              target=dict(host=lab.HOST, port=backend.sockets[0].getsockname()[1]))
            else:
                config.update(exit=dict(address=f"{lab.HOST}:{exit_port}", name="localhost",
                                        cert="../exit/server.pem", key=keys["node_key"]))
            (lab.ROOT / role / "node.json").write_text(json.dumps(config))
            p = await lab.spawn("hyp-" + role, role + "/node.json")
            assert b"listening" in await p.stdout.readline()
        for mode in ("reject", "tcp", "hy2", "auto", "loss"):
            await aio.wait_for(exercise(cp, relay_port, mode), 60)
    finally:
        backend.close()
        for p in lab.processes:
            if p.returncode is None:
                p.kill()
                await p.wait()


if __name__ == "__main__":
    aio.run(main())
