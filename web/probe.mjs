import net from 'node:net'
import tls from 'node:tls'
import { once } from 'node:events'
import { resolveSrv } from 'node:dns/promises'
import { randomBytes, randomInt } from 'node:crypto'

const service = 'hyp-health/1'
const timeout = 6000
const failure = (message) => Object.assign(new Error(message), { publicReason: message })

// Only one query may be in flight on a connection. Reading exactly n bytes
// preserves any following frame that arrived in the same TCP segment.
async function read(socket, n) {
  if (!n) return Buffer.alloc(0)
  for (;;) {
    const bytes = socket.read(n)
    if (bytes) return bytes
    if (socket.destroyed || socket.readableEnded) throw failure('连接关闭，请检查监控密钥和节点版本')
    await new Promise((resolve, reject) => {
      const done = () => {
        clear()
        resolve()
      }
      const closed = () => {
        clear()
        reject(failure('连接关闭，请检查监控密钥和节点版本'))
      }
      function clear() {
        socket.off('readable', done)
        socket.off('close', closed)
        socket.off('end', closed)
      }
      socket.once('readable', done).once('close', closed).once('end', closed)
    })
  }
}

export async function endpoint(config) {
  if (!config.srv) return { host: config.host, port: config.port ?? 25565 }
  let records
  try {
    records = await resolveSrv('_minecraft._tcp.' + config.host)
  } catch (error) {
    if (!['ENOTFOUND', 'ENODATA'].includes(error.code)) throw error
    return { host: config.host, port: config.port ?? 25565 }
  }
  const priority = Math.min(...records.map((r) => r.priority))
  const pool = records.filter((r) => r.priority === priority)
  const total = pool.reduce((n, r) => n + r.weight, 0)
  let pick = randomInt(total || pool.length)
  const selected = pool.find((r) => (pick -= total ? r.weight : 1) < 0)
  if (!selected?.name || selected.name === '.') throw failure('SRV 标记服务不可用')
  return { host: selected.name, port: selected.port }
}

export function decodeStatus(b) {
  if (b.length !== 24 || b[0] !== 1) throw failure('需要中转节点的状态帧')
  const metric = (i) => (b.readUInt16BE(i) === 65535 ? null : b.readUInt16BE(i))
  return {
    state: ['starting', 'ready', 'degraded', 'down', 'unknown'][b[1]] ?? 'unknown',
    players: b.readUInt32BE(4),
    uptime: b.readUInt32BE(8),
    age: metric(12),
    preferred: b[2] & 4 ? 'HY2' : 'TCP',
    hy2: { up: Boolean(b[2] & 2), rtt: metric(14), jitter: metric(16) },
    tcp: { up: Boolean(b[2] & 1), rtt: metric(18), jitter: metric(20) },
    target: metric(22),
  }
}

export function classify(status, gameMs) {
  if (status.state === 'down') {
    const reason = status.hy2.up || status.tcp.up ? '落地无法连接目标服' : '中转到落地的两条线路均不可用'
    return { health: 'down', reason }
  }
  if (status.age == null || status.age > 45 || ['starting', 'unknown'].includes(status.state))
    return { health: 'unknown', reason: '目标状态尚未就绪或已过期' }
  if (gameMs == null) return { health: 'down', reason: 'Minecraft 列表查询或落地回显失败' }
  if (status.state === 'degraded' || !status.hy2.up || !status.tcp.up)
    return { health: 'degraded', reason: '游戏回显正常，部分传输路径不可用' }
  return { health: 'ready', reason: '双路可用，游戏回显正常' }
}

export class Monitor {
  constructor(config) {
    this.config = config
  }
  close() {
    this.socket?.destroy()
    this.socket = null
    this.meta = null
  }
  async connect(address) {
    const c = this.config
    const key = Buffer.from(c.key)
    if (key.length < 24 || key.length > 255) throw failure('监控密钥未配置或长度不正确')
    const name = c.serverName || c.host
    const socket = tls.connect({
      ...address,
      ca: c.ca,
      servername: net.isIP(name) ? undefined : name,
      checkServerIdentity: (_, cert) => tls.checkServerIdentity(name, cert),
      minVersion: 'TLSv1.3',
      ALPNProtocols: [service],
      rejectUnauthorized: true,
    })
    this.socket = socket
    this.address = address
    socket.on('error', () => socket.destroy())
    socket.setTimeout(timeout, () => socket.destroy())
    await once(socket, 'secureConnect', { signal: AbortSignal.timeout(timeout) })
    if (socket.alpnProtocol !== service) throw failure('监控协议不匹配')
    socket.write(Buffer.concat([Buffer.of(key.length), key]))
  }
  async poll() {
    const timer = setTimeout(() => this.socket?.destroy(), timeout)
    try {
      if (!this.socket || this.socket.destroyed) {
        this.close()
        await this.connect(await endpoint(this.config))
      }
      const socket = this.socket
      const start = performance.now()
      socket.write(Buffer.of(2, 4))
      const status = decodeStatus(await read(socket, 24))
      const monitorMs = Math.round(performance.now() - start)
      const length = (await read(socket, 4)).readUInt32BE()
      if (length > 65536) throw failure('节点资料超过上限')
      if (length) {
        const update = JSON.parse((await read(socket, length)).toString())
        // Explicit allowlist. Credentials, internal targets and player names
        // never belong in the browser response.
        this.meta = {
          name: update.name,
          summary: update.summary,
          environments: update.environments,
          maxPlayers: update.maxPlayers,
          version: update.version,
          motd: update.motd,
          icon: Object.hasOwn(update, 'icon') ? update.icon : this.meta?.icon,
        }
      }
      if (!this.meta) throw failure('缺少节点资料')
      socket.setTimeout(0)
      return { status, monitorMs, meta: this.meta }
    } catch (error) {
      this.close()
      throw error
    } finally {
      clearTimeout(timer)
    }
  }
}

function varint(n) {
  const bytes = []
  while (n >= 128) {
    bytes.push((n & 127) | 128)
    n >>>= 7
  }
  return Buffer.from([...bytes, n])
}
const frame = (b) => Buffer.concat([varint(b.length), b])
async function packet(socket) {
  let n = 0
  for (let shift = 0; shift <= 14; shift += 7) {
    const byte = (await read(socket, 1))[0]
    n |= (byte & 127) << shift
    if (!(byte & 128)) {
      if (n > 65536) break
      return read(socket, n)
    }
  }
  throw failure('游戏状态帧无效')
}

// One fixed Minecraft status exchange per configured endpoint. No login.
export async function gamePing(address, host) {
  const socket = net.connect(address)
  const timer = setTimeout(() => socket.destroy(), timeout)
  socket.on('error', () => socket.destroy())
  try {
    const port = Buffer.alloc(2)
    port.writeUInt16BE(address.port)
    socket.write(
      Buffer.concat([
        frame(Buffer.concat([Buffer.of(0), varint(775), frame(Buffer.from(host)), port, Buffer.of(1)])),
        Buffer.of(1, 0),
      ]),
    )
    const status = await packet(socket)
    if (status[0] !== 0) throw failure('游戏列表响应无效')
    let start = 1,
      length = 0
    for (let shift = 0; shift <= 14; shift += 7) {
      const byte = status[start++]
      length |= (byte & 127) << shift
      if (!(byte & 128)) break
    }
    if (
      length !== status.length - start ||
      JSON.parse(status.subarray(start).toString()).description == null
    )
      throw failure('游戏列表格式无效')
    const ping = Buffer.concat([Buffer.of(1), randomBytes(8)])
    const sent = performance.now()
    socket.write(frame(ping))
    if (!(await packet(socket)).equals(ping)) throw failure('游戏回显不匹配')
    return Math.round(performance.now() - sent)
  } finally {
    clearTimeout(timer)
    socket.destroy()
  }
}
