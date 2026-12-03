"""Reproducible loopback comparison. Only the relay-to-exit TCP leg is shaped."""
import asyncio as aio
import json
import math
import statistics
import time
import loopback as lab

TICKS = 100
CHUNK = bytes(range(256)) * 384
wire = [0, 0]


async def shaped(reader, writer):
    # Queue independent delivery deadlines so the 20 ms propagation delay
    # overlaps serialization at 8 Mbit/s. Count bytes above the TCP layer.
    queue = aio.Queue(64)

    async def transmit():
        while item := await queue.get():
            at, data = item
            await aio.sleep(max(0, at - time.monotonic()))
            writer.write(data)
            await writer.drain()

    task = aio.create_task(transmit())
    available = 0
    try:
        while header := await reader.readexactly(5):
            payload = await reader.readexactly(int.from_bytes(header[3:], "big"))
            data = header + payload
            wire[0] += len(data)
            wire[1] += 1
            for offset in range(0, len(data), 1440):
                part = data[offset:offset+1440]
                available = max(available, time.monotonic()) + len(part) / 1_000_000
                await queue.put((available + .020, part))
    except (aio.IncompleteReadError, ConnectionError):
        pass
    finally:
        task.cancel()
        await aio.gather(task, return_exceptions=True)
        writer.close()


async def target(reader, writer):
    try:
        await lab.packet(reader)
        await lab.packet(reader)
        while data := await reader.readexactly(32):
            writer.write(data)
            if data[0]:
                writer.write(CHUNK)
            await writer.drain()
    except (aio.IncompleteReadError, ConnectionError):
        pass
    finally:
        writer.close()


async def measure(reader, writer, bulk):
    samples = []
    sent = []
    start = time.monotonic()
    before = wire.copy()

    async def send():
        for i in range(TICKS):
            await aio.sleep(max(0, start + i * .05 - time.monotonic()))
            data = bytes([bulk and i % 10 == 0, i]) + bytes(30)
            sent.append((time.monotonic(), data))
            writer.write(data)
            await writer.drain()

    task = aio.create_task(send())
    for i in range(TICKS):
        data = await reader.readexactly(32)
        samples.append((time.monotonic() - sent[i][0]) * 1000)
        assert data == sent[i][1]
        if data[0]:
            assert await reader.readexactly(len(CHUNK)) == CHUNK
    await task
    await aio.sleep(.12)
    samples.sort()
    return dict(profile="chunks" if bulk else "small", tls_bytes=wire[0]-before[0],
                records=wire[1]-before[1], p50=round(statistics.median(samples),2),
                p95=round(samples[math.ceil(.95*TICKS)-1],2), p99=round(samples[math.ceil(.99*TICKS)-1],2))


async def main():
    host = lab.HOST
    keys = await lab.identity("exit")
    relay_keys = await lab.identity("relay")
    backend = await aio.start_server(target,host,0)
    exit_port, relay_port = lab.free_port(), lab.free_port()

    async def forward(r,w):
        rr,ww = await aio.open_connection(host,exit_port)
        await aio.gather(shaped(r,ww),shaped(rr,w))

    gate = await aio.start_server(forward,host,0)
    for role,port,secret in [("exit",exit_port,keys),("relay",relay_port,relay_keys)]:
        config = f'''name="{role}"
listen="{host}:{port}"
cert="server.pem"
key="server.key"
max_players=4
monitor_key="{secret['monitor_key']}"
'''
        config += f'''node_key="{keys['node_key']}"
[target]
host="{host}"
port={backend.sockets[0].getsockname()[1]}
''' if role == "exit" else f'''[exit]
address="{host}:{gate.sockets[0].getsockname()[1]}"
name="localhost"
cert="../exit/server.pem"
key="{keys['node_key']}"
prefer="tcp"
'''
        (lab.ROOT / role / "bench.toml").write_text(config)
        proc = await lab.spawn("hyp-"+role,role+"/bench.toml")
        assert b"listening" in await proc.stdout.readline()
    r,w = await aio.open_connection(host,relay_port)
    w.write(lab.handshake(2)+lab.frame(b"\0\x05Alice"+bytes(16))+bytes(32))
    assert await r.readexactly(32)==bytes(32)
    await aio.sleep(.2)
    for bulk in [False,True]:
        print(json.dumps(await measure(r,w,bulk)),flush=True)
    w.close()
    gate.close()
    backend.close()


async def run():
    try:
        await aio.wait_for(main(),45)
    finally:
        for proc in lab.processes:
            if proc.returncode is None:
                proc.kill()
                await proc.wait()


if __name__ == "__main__":
    aio.run(run())
