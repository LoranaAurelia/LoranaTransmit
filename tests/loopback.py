"""End-to-end test using only loopback sockets and freshly generated identities."""
import asyncio as aio
import json
import errno
import os
from pathlib import Path
import secrets
import socket
import ssl
import struct
import sys
import tempfile
import time
import tomllib

BIN = Path(sys.argv[1] if len(sys.argv) > 1 else "target/debug").resolve()
REVERSE = "--reverse" in sys.argv
ROOT = Path(tempfile.mkdtemp(prefix="hyp-test-"))
HOST = "127.0.0.1"
processes = []
connections = []
tunnels = set()


def free_port():
    with socket.socket() as sock:
        sock.bind((HOST, 0))
        return sock.getsockname()[1]


def vi(n):
    return bytes([n]) if n < 128 else bytes([128 | n & 127]) + vi(n >> 7)


def frame(data):
    return vi(len(data)) + data


async def number(reader):
    n = 0
    for shift in range(0, 35, 7):
        v = (await reader.readexactly(1))[0]
        n |= (v & 127) << shift
        if v < 128:
            return n
    raise ValueError("invalid VarInt")


async def packet(reader):
    return await reader.readexactly(await number(reader))


def handshake(intent):
    return frame(b"\0" + vi(775) + frame(b"play.test") + struct.pack(">HB", 31042, intent))


async def target(reader, writer):
    try:
        first = await packet(reader)
        assert frame(first) == handshake(2)
        assert (await packet(reader)).startswith(b"\0\x05Alice")
        connections.append(first)
        while data := await reader.read(65536):
            writer.write(data)
            await writer.drain()
    except (aio.IncompleteReadError, ConnectionError):
        pass
    finally:
        writer.close()


async def spawn(name, *args):
    exe = BIN / (name + (".exe" if os.name == "nt" else ""))
    p = await aio.create_subprocess_exec(exe, *args, cwd=ROOT, stdout=aio.subprocess.PIPE)
    processes.append(p)
    return p


async def identity(name):
    p = await spawn("hyp-init", name, "localhost")
    assert await p.wait() == 0
    return tomllib.loads((ROOT / name / "keys.toml").read_text())


async def health(port, key, *, details=False):
    ctx = ssl.create_default_context(cafile=ROOT / "relay/server.pem")
    ctx.set_alpn_protocols(["hyp-health/1"])
    r, w = await aio.open_connection(HOST, port, ssl=ctx, server_hostname="localhost")
    w.write(bytes([len(key)]) + key.encode() + b"\x01\x02\x03")
    await w.drain()
    assert await r.readexactly(1) == b"\x81"
    status = await r.readexactly(24)
    detail = await r.readexactly(int.from_bytes(await r.readexactly(2), "big"))
    w.close()
    if details:
        counters = {}
        while detail:
            tag, size = detail[:2]
            counters[tag] = int.from_bytes(detail[2:2+size], "big")
            detail = detail[2+size:]
        return counters
    return status


async def status(port):
    r, w = await aio.open_connection(HOST, port)
    ping = b"\x01" + secrets.token_bytes(8)
    w.write(handshake(1) + frame(b"\0") + frame(ping))
    response = await packet(r)
    assert response[0] == 0
    body = json.loads(response[response.index(b"{"):])
    assert await packet(r) == ping
    w.close()
    return body


async def pipe(reader, writer):
    try:
        while data := await reader.read(32768):
            writer.write(data)
            await writer.drain()
    except ConnectionError:
        pass
    finally:
        writer.close()


class UdpForward(aio.DatagramProtocol):
    def __init__(self, dest):
        self.dest = dest
        self.peer = None
        self.enabled = True
        self.delay = 0

    def connection_made(self, transport):
        self.transport = transport

    def datagram_received(self, data, addr):
        if not self.enabled:
            return
        if addr != self.dest:
            self.peer = addr
            recipient = self.dest
        elif self.peer:
            recipient = self.peer
        else:
            return
        if self.delay:
            aio.get_running_loop().call_later(self.delay, self.send, data, recipient)
        else:
            self.send(data, recipient)

    def send(self, data, recipient):
        if not self.transport.is_closing():
            self.transport.sendto(data, recipient)


async def exchange(r, w, n):
    data = secrets.token_bytes(n)
    w.write(data)
    await w.drain()
    assert await r.readexactly(n) == data


async def eventually(check, seconds=15):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        try:
            if await check():
                return
        except (OSError, aio.IncompleteReadError):
            pass
        await aio.sleep(.25)
    raise AssertionError("timed out waiting for " + check.__name__)


async def web_test(port, key):
    import urllib.request

    web = Path(__file__).resolve().parents[1] / "web"
    monitor = dict(host=HOST, port=port, serverName="localhost", gameHost="play.test",
                   ca=str(ROOT / "relay/server.pem"), keyEnv="TEST_GOOD")
    config = dict(intervalSeconds=5, nodes=[
        dict(id="one", name="Test", address="play.test", monitor=monitor),
        dict(id="bad", name="Invalid key", address="other.test", monitor=dict(monitor, keyEnv="TEST_BAD")),
    ])
    path = ROOT / "site.json"
    path.write_text(json.dumps(config), encoding="utf8")
    env = dict(os.environ, HYP_CONFIG=str(path), HOST=HOST, PORT="0",
               TEST_GOOD=key, TEST_BAD=secrets.token_hex(32))
    site = await aio.create_subprocess_exec("node", str(web / "server.mjs"), env=env, stdout=aio.subprocess.PIPE)
    processes.append(site)
    http_port = int((await site.stdout.readline()).split()[-1])
    url = f"http://{HOST}:{http_port}"

    def fetch():
        with urllib.request.urlopen(url + "/api/nodes", timeout=4) as response:
            body = response.read()
        assert key.encode() not in body and b"TEST_GOOD" not in body
        return json.loads(body)["nodes"]

    for _ in range(50):
        good, bad = await aio.to_thread(fetch)
        if good["checked"] and bad["checked"]:
            break
        await aio.sleep(.1)
    assert good["health"] == "ready", good
    assert good["meta"]["summary"] == "Regional relay"
    assert good["meta"]["environments"] == ["Mobile", "Unicom"]
    assert good["meta"]["motd"]["text"] == "Test 1"
    assert bad["health"] == "error" and not bad.get("meta"), bad
    assert good["gameMs"] is not None
    node_file = ROOT / "relay/node.toml"
    original = node_file.read_text()
    assert node_file.resolve().parent == ROOT.resolve() / "relay"
    updated = original.replace('summary="Regional relay"', 'summary="Updated relay"')
    updated = updated.replace('description={text="Test {online}",color="green"}',
                              """markup='<gradient from="#ff0000" to="#0000ff"><b>AB</b></gradient><br><i>{node}</i>'""")
    node_file.write_text(updated)
    for _ in range(35):
        await aio.sleep(.4)
        good, _ = await aio.to_thread(fetch)
        if good.get("meta", {}).get("summary") == "Updated relay":
            break
    assert good["meta"]["summary"] == "Updated relay", good
    assert good["meta"]["motd"] == (await status(port))["description"]
    assert len(good["history"]) >= 2
    print("PASS website TLS auth, rejected wrong key, game ping, metadata reload and MOTD parity", flush=True)
    # All files changed here belong to the temporary fixture.
    assert path.parent == ROOT
    path.write_text("{", encoding="utf8")
    await aio.sleep(2.6)
    assert len(await aio.to_thread(fetch)) == 2
    direct = dict(id="one", address="play.test", host=HOST, port=port, serverName="localhost",
                  ca=str(ROOT / "relay/server.pem"), key=key)
    path.write_text(json.dumps([direct]), encoding="utf8")

    async def reduced():
        nodes = await aio.to_thread(fetch)
        return len(nodes) == 1 and nodes[0]["health"] == "ready"
    await eventually(reduced)
    new_key = secrets.token_hex(32)
    node_file.write_text(updated.replace(key, new_key))
    async def monitor_rotated():
        await health(port, new_key)
        try:
            await health(port, key)
        except (OSError, aio.IncompleteReadError):
            return True
        return False
    await eventually(monitor_rotated)
    direct["key"] = new_key
    path.write_text(json.dumps([direct, dict(id="static", address="other.test")]), encoding="utf8")
    async def expanded():
        nodes = await aio.to_thread(fetch)
        assert new_key not in json.dumps(nodes)
        return len(nodes) == 2 and nodes[0]["health"] == "ready" and nodes[1]["health"] == "disabled"
    await eventually(expanded)
    print("PASS direct JSON add/remove, invalid-file rollback, monitor key rotation", flush=True)


async def rotate_exit(exit_keys, relay_port, second_port, monitor_key):
    exit_file = ROOT / "exit/node.toml"
    relay_file = ROOT / "relay/node.toml"
    second_file = ROOT / "relay/second.json"
    old = exit_keys["node_key"]
    new = secrets.token_hex(32)
    # Keep the original principal name so an existing session may recover.
    assert all(ROOT.resolve() in p.resolve().parents for p in (exit_file, relay_file, second_file))
    exit_file.write_text(exit_file.read_text().replace(f'node_key="{old}"', f'node_keys={{default="{new}"}}'))
    relay_file.write_text(relay_file.read_text().replace(old,new))
    current_monitor = tomllib.loads(relay_file.read_text())["monitor_key"]
    moved = free_port()
    # The second relay retains the revoked key. Force a new authenticated link.
    second_config = json.loads(second_file.read_text())
    assert second_config["listen"] == f"{HOST}:{second_port}"
    second_config["listen"] = f"{HOST}:{moved}"
    second_config["exit"]["budget"]["send_kbps"] = 90000
    second_file.write_text(json.dumps(second_config))
    async def rotated():
        valid = await health(relay_port,current_monitor)
        invalid = await health(moved,monitor_key)
        return valid[2] & 3 == 3 and invalid[2] & 3 == 0
    await eventually(rotated)
    async def confirmed_outage():
        state = await health(moved, monitor_key)
        return state[1] == 3 and state[2] & 3 == 0
    await eventually(confirmed_outage)
    assert (await health(relay_port,current_monitor))[2] & 3 == 3
    print("PASS exit key rotation, revoked relay rejected on TCP and HY2, live port rebind", flush=True)


async def delayed_pipe(reader, writer, delay):
    queue = aio.Queue(128)

    async def deliver():
        while True:
            due, data = await queue.get()
            if data is None:
                try:
                    writer.write_eof()
                except OSError as error:
                    if error.errno not in (errno.ENOTCONN, errno.ECONNRESET):
                        raise
                return
            await aio.sleep(max(0, due-time.monotonic()))
            writer.write(data)
            await writer.drain()

    task = aio.create_task(deliver())
    try:
        while data := await reader.read(32768):
            await queue.put((time.monotonic()+delay, data))
        # TCP delivers queued bytes before FIN. Preserve the last handoff marker
        # even if the sender closes its old socket while it is in propagation.
        await queue.put((0, None))
        await task
    except ConnectionError:
        pass
    finally:
        task.cancel()
        await aio.gather(task, return_exceptions=True)


async def switch_gate(destination):
    delay = .012
    async def forward(reader, writer):
        other_reader, other_writer = await aio.open_connection(HOST, destination)
        try:
            await aio.gather(delayed_pipe(reader, other_writer, delay), delayed_pipe(other_reader, writer, delay))
        finally:
            writer.close()
            other_writer.close()

    tcp = await aio.start_server(forward, HOST, 0)
    port = tcp.sockets[0].getsockname()[1]
    udp, path = await aio.get_running_loop().create_datagram_endpoint(
        lambda: UdpForward((HOST, destination)), local_addr=(HOST, port))
    path.enabled = False
    path.delay = delay
    return port, tcp, udp, path


async def companion(port, login, mode):
    client = await spawn("hyp-client", f"{HOST}:{port}", "localhost", "relay/server.pem",
                         mode, "0", "0", "64")
    ready = (await client.stdout.readline()).decode().split()
    assert ready[0] == "READY"
    reader, writer = await aio.open_connection(HOST, int(ready[1]))
    writer.write(bytes.fromhex(ready[2]) + login)
    await exchange(reader, writer, 32)
    return client, reader, writer


async def lobby_switch(exit_port, login):
    # Begin on TCP on both legs. Restore UDP after login, then send one
    # short lobby-sized burst while a 20 Hz interaction stream continues.
    port_b, tcp_b, udp_b, path_b = await switch_gate(exit_port)
    config = tomllib.loads((ROOT / "relay/node.toml").read_text())
    port = free_port()
    config["listen"] = f"{HOST}:{port}"
    config["exit"]["address"] = f"{HOST}:{port_b}"
    config["exit"].pop("prefer", None)
    (ROOT / "relay/lobby.json").write_text(json.dumps(config))
    relay = await spawn("hyp-relay", "relay/lobby.json")
    assert b"listening" in await relay.stdout.readline()
    key = config["monitor_key"]
    async def tcp_only():
        return (await health(port, key))[2] == 1
    await eventually(tcp_only)
    port_a, tcp_a, udp_a, path_a = await switch_gate(port)
    before = len(connections)
    client, reader, writer = await companion(port_a, login, "auto")
    assert (await client.stdout.readline()).startswith(b"PATH TCP")
    await aio.sleep(6)
    path_a.enabled = path_b.enabled = True
    async def both_available():
        return (await health(port, key))[2] == 3
    await eventually(both_available, 20)
    await aio.sleep(5)
    assert (await health(port, key, details=True))[3] == 0
    # Keep sending even if a reply is late. This exposes stalls during the
    # handoff and verifies ordering with several requests outstanding.
    sent = []
    async def play():
        start = time.monotonic()
        for i in range(100):
            await aio.sleep(max(0, start + i*.05 - time.monotonic()))
            payload = secrets.token_bytes(16384 if i == 15 else 32)
            sent.append((time.monotonic(), payload))
            writer.write(payload)
            await writer.drain()

    task = aio.create_task(play())
    latencies = []
    for i in range(100):
        reply = await reader.readexactly(16384 if i == 15 else 32)
        at, payload = sent[i]
        assert reply == payload
        latencies.append((time.monotonic()-at)*1000)
    await task
    async def both_switched():
        line = await aio.wait_for(client.stdout.readline(), 4)
        assert line
        return line.startswith(b"PATH HY2 -> HY2")
    await eventually(both_switched, 18)
    counters = await health(port, key, details=True)
    assert counters[3] == 1 and counters[4] == 1, counters
    assert len(connections) == before + 1
    assert (await health(port, key))[2] == 3, "one player changed the global preference"
    print(f"PASS single 16 KiB burst, both planned handoffs, 48 ms simulated RTT, median {sorted(latencies)[49]:.2f} ms, max {max(latencies):.2f} ms", flush=True)
    # Exercise the loss-recovery path after a planned handoff.
    path_a.enabled = path_b.enabled = False
    await exchange(reader, writer, 65536)
    assert len(connections) == before + 1
    print("PASS recovery after both planned handoffs", flush=True)
    writer.close()
    tcp_a.close()
    tcp_b.close()
    udp_a.close()
    udp_b.close()


async def main():
    exit_keys = await identity("exit")
    relay_keys = await identity("relay")
    target_server = await aio.start_server(target, HOST, 0)
    target_port = target_server.sockets[0].getsockname()[1]
    exit_port, front, relay_port = free_port(), free_port(), free_port()

    async def forward(r, w):
        rr, ww = await aio.open_connection(HOST, exit_port)
        tunnels.update([w, ww])
        await aio.gather(pipe(r, ww), pipe(rr, w))

    gate = await aio.start_server(forward, HOST, front)
    udp, _ = await aio.get_running_loop().create_datagram_endpoint(
        lambda: UdpForward((HOST, exit_port)), local_addr=(HOST, front))
    for role, port, keys in [("exit", exit_port, exit_keys), ("relay", relay_port, relay_keys)]:
        common = f'''name="{role}"
listen="{HOST}:{port}"
cert="server.pem"
key="server.key"
max_players=8
monitor_key="{keys['monitor_key']}"
'''
        extra = f'''node_key="{exit_keys['node_key']}"
[target]
host="{HOST}"
port={target_port}
''' if role == "exit" else f'''[motd]
show_names=true
summary="Regional relay"
environments=["Mobile","Unicom"]
description={{text="Test {{online}}",color="green"}}
[exit]
address="{HOST}:{front}"
name="localhost"
cert="../exit/server.pem"
key="{exit_keys['node_key']}"
prefer="{'hy2' if REVERSE else 'tcp'}"
[exit.budget]
rate_guided=true
send_kbps=100000
receive_kbps=100000
'''
        (ROOT / role / "node.toml").write_text(common + extra)
        p = await spawn("hyp-" + role, role + "/node.toml")
        assert b"listening" in await p.stdout.readline()

    for _ in range(50):
        state = await health(relay_port, relay_keys["monitor_key"])
        if state[2] & 3 == 3:
            break
        await aio.sleep(.1)
    assert state[2] & 3 == 3, state.hex()
    assert state[1] in (1, 2), state.hex()
    try:
        await health(relay_port, "incorrect-monitor-key")
    except (aio.IncompleteReadError, ConnectionError, ssl.SSLError):
        pass
    else:
        raise AssertionError("invalid monitor key was accepted")
    print("PASS authenticated status, TCP and HY2 probes", flush=True)
    login = handshake(2) + frame(b"\0\x05Alice" + bytes(16))
    player_host = "127.0.0.2" if sys.platform.startswith("linux") else HOST
    r, w = await aio.open_connection(HOST, relay_port, local_addr=(player_host, 0))
    w.write(login[:1])
    await w.drain()
    w.write(login[1:])
    await exchange(r, w, 300000)
    assert len(connections) == 1
    replies = await aio.gather(*(status(relay_port) for _ in range(24)))
    assert all(reply["players"]["online"] == 1 for reply in replies)
    result = replies[0]
    assert result["players"]["online"] == 1
    assert "Alice" in result["players"]["sample"][0]["name"]
    assert result["description"]["text"] == "Test 1"
    second_port = free_port()
    second_config = (common + extra).replace(f":{relay_port}", f":{second_port}").replace(f":{front}", f":{exit_port}")
    (ROOT / "relay/second.json").write_text(json.dumps(tomllib.loads(second_config)))
    second = await spawn("hyp-relay", "relay/second.json")
    assert b"listening" in await second.stdout.readline()
    assert (await status(second_port))["players"]["online"] == 0
    monitor_config = ROOT / "monitor.toml"
    monitor_config.write_text('monitor_key="' + relay_keys["monitor_key"] + '"')
    example = Path(__file__).resolve().parents[1] / "examples/monitor.py"
    monitor = await aio.create_subprocess_exec(sys.executable, str(example), HOST, str(relay_port),
        "localhost", str(ROOT / "relay/server.pem"), str(monitor_config), stdout=aio.subprocess.PIPE)
    assert json.loads((await monitor.communicate())[0])["players"] == 1
    print("PASS vanilla login, MOTD, player isolation and exit pong", flush=True)
    if "--web" in sys.argv:
        await web_test(relay_port, relay_keys["monitor_key"])
        await rotate_exit(exit_keys,relay_port,second_port,relay_keys["monitor_key"])
        await exchange(r,w,32768)
    assert bool(state[2] & 4) == REVERSE
    inflight = secrets.token_bytes(1048576)
    w.write(inflight)
    assert await r.readexactly(4096) == inflight[:4096]
    if REVERSE:
        udp.close()
    else:
        gate.close()
        for writer in tunnels:
            writer.transport.abort()
        await gate.wait_closed()
    assert await r.readexactly(len(inflight)-4096) == inflight[4096:]
    await exchange(r, w, 400000)
    assert len(connections) == 1
    active_key = tomllib.loads((ROOT / "relay/node.toml").read_text())["monitor_key"]
    counters = await health(relay_port, active_key, details=True)
    assert counters[3] >= 1, "migration missing from current relay statistics"
    print("PASS", "UDP outage to TCP" if REVERSE else "TCP outage to HY2", "original target connection retained", flush=True)
    w.close()
    for mode in ("hy2", "tcp"):
        edge_writers = set()

        async def edge_forward(reader, writer):
            other_reader, other_writer = await aio.open_connection(HOST, relay_port)
            edge_writers.update([writer, other_writer])
            await aio.gather(pipe(reader, other_writer), pipe(other_reader, writer))

        edge = await aio.start_server(edge_forward, HOST, 0)
        edge_port = edge.sockets[0].getsockname()[1]
        edge_udp, _ = await aio.get_running_loop().create_datagram_endpoint(
            lambda: UdpForward((HOST, relay_port)), local_addr=(HOST, edge_port))
        p = await spawn("hyp-client", f"{HOST}:{edge_port}", "localhost", "relay/server.pem", mode, "1000", "10000", "64", "true")
        ready = (await p.stdout.readline()).decode().split()
        assert ready[0] == "READY"
        r, w = await aio.open_connection(HOST, int(ready[1]))
        w.write(bytes.fromhex(ready[2]) + login)
        started = time.monotonic()
        await exchange(r, w, 350000)
        elapsed = time.monotonic() - started
        if mode == "hy2":
            assert elapsed >= 2.0, f"send budget ignored: {elapsed}"
            print(f"PASS 1000 kbps + 64 KiB burst, 350000 bytes in {elapsed:.2f}s", flush=True)
        path = (await p.stdout.readline()).decode()
        assert path.startswith("PATH " + mode.upper()), path
        if mode == "hy2" and "--soak" in sys.argv:
            for _ in range(70):
                await exchange(r, w, 4096)
                await aio.sleep(1)
            print("PASS 70-second sustained session", flush=True)
        if mode == "hy2":
            edge_udp.close()
        else:
            edge.close()
            for writer in edge_writers:
                writer.transport.abort()
        await exchange(r, w, 131072)
        expected = "TCP" if mode == "hy2" else "HY2"
        while True:
            update = await aio.wait_for(p.stdout.readline(), 6)
            assert update, "companion exited"
            if update.decode().startswith("PATH " + expected):
                break
        w.close()
        await aio.wait_for(p.wait(), 8)
        edge.close()
        edge_udp.close()
        print("PASS enhanced client", mode, "to", expected, flush=True)
    assert len(connections) == 3
    access = ROOT / "exit/loranatransmit-access.jsonl"
    for _ in range(40):
        records = [json.loads(line) for line in access.read_text().splitlines()] if access.exists() else []
        if len(records) >= 3:
            break
        await aio.sleep(.05)
    forwarded = [r for r in records if r["result"] == "forwarded"]
    assert len(forwarded) == 3, "route changes or status probes must not duplicate access records"
    assert forwarded[0]["player_ip"] == player_host
    assert all(r["relay"] == "default" and r["relay_ip"] == HOST for r in forwarded)
    assert all(r["player_ip"] == HOST for r in forwarded[1:])
    assert exit_keys["node_key"] not in access.read_text()
    print("PASS exit access identity, vanilla and enhanced player IP, one event per game", flush=True)
    if "--bulk" in sys.argv:
        await lobby_switch(exit_port, login)
    await aio.sleep(.2)
    udp.close()
    gate.close()
    target_server.close()


async def run():
    try:
        await aio.wait_for(main(), 230 if "--bulk" in sys.argv else (150 if "--soak" in sys.argv or "--web" in sys.argv else 65))
    finally:
        for p in processes:
            if p.returncode is None:
                p.kill()
                await p.wait()


if __name__ == "__main__":
    aio.run(run())
