import tls from 'node:tls'
import { createHash, timingSafeEqual } from 'node:crypto'
import { readFile } from 'node:fs/promises'
import { resolve } from 'node:path'
import { once } from 'node:events'
import { decodeStatus } from './probe.mjs'
import { WEEK } from './history.mjs'

const protocol = 'lt-report/1'
const validId = /^[A-Za-z0-9_-]{1,48}$/
function requireValue(ok) {
  if (!ok) throw Error('invalid reporting settings or frame')
}
function text(s, max) {
  requireValue(typeof s === 'string' && s.length <= max && !/[\x00-\x09\x0b-\x1f]/.test(s))
  return s
}

export async function reportingConfig(raw, dir, reserved) {
  if (!raw) return null
  const port = raw.port ?? 31043,
    host = raw.host ?? '0.0.0.0'
  requireValue(Number.isInteger(port) && port >= 0 && port <= 65535 && typeof host === 'string')
  const keys = Object.entries(raw.credentials ?? {})
  requireValue(
    keys.length <= 128 && new Set(keys.map(([, v]) => String(v).toLowerCase())).size === keys.length,
  )
  for (const [id, hash] of keys)
    requireValue(
      validId.test(id) &&
        !reserved.has(id) &&
        typeof hash === 'string' &&
        /^[a-fA-F0-9]{64}$/.test(hash),
    )
  const cert = await readFile(resolve(dir, raw.cert), 'utf8'),
    key = await readFile(resolve(dir, raw.key), 'utf8')
  return { host, port, cert, key, keys }
}

// Accept only the small display subset used by the status page.
function component(value, depth = 0, budget = { left: 4096 }) {
  requireValue(depth < 24 && --budget.left >= 0)
  if (typeof value === 'string') return text(value, 4096)
  if (Array.isArray(value)) return value.map((v) => component(v, depth + 1, budget))
  requireValue(value && typeof value === 'object')
  const out = { text: text(value.text ?? '', 4096) }
  if (value.color) out.color = text(value.color, 32)
  for (const k of ['bold', 'italic', 'strikethrough', 'underlined'])
    if (typeof value[k] === 'boolean') out[k] = value[k]
  if (value.extra) out.extra = component(value.extra, depth + 1, budget)
  return out
}
function metadata(raw, previous) {
  requireValue(Number.isInteger(raw.maxPlayers) && raw.maxPlayers > 0 && raw.maxPlayers <= 10000)
  requireValue(Array.isArray(raw.environments) && raw.environments.length <= 16)
  const icon = Object.hasOwn(raw, 'icon') ? raw.icon : previous?.icon
  requireValue(
    icon == null ||
      (typeof icon === 'string' &&
        icon.length <= 24100 &&
        /^data:image\/png;base64,iVBOR[a-z0-9+/=]+$/i.test(icon)),
  )
  return {
    name: text(raw.name, 128),
    summary: text(raw.summary, 1024),
    environments: raw.environments.map((s) => text(s, 80)),
    maxPlayers: raw.maxPlayers,
    version: text(raw.version, 128),
    motd: component(raw.motd),
    icon: icon ?? null,
  }
}
export function reportedHealth(s) {
  if (s.state === 'down' || !(s.tcp.up || s.hy2.up))
    return { health: 'down', reason: '落地或目标连接不可用' }
  if (s.age == null || s.age > 45 || s.target == null || !['ready', 'degraded'].includes(s.state))
    return { health: 'unknown', reason: '等待有效的目标服探测' }
  if (s.state === 'degraded' || !s.tcp.up || !s.hy2.up)
    return { health: 'degraded', reason: '仅一条中转至落地链路可用' }
  return { health: 'ready', reason: '两条链路和目标探测正常。公网入口仍需在游戏中确认。' }
}

export class Receiver {
  constructor(history) {
    this.history = history
    this.rows = new Map(history.restore().map((row) => [row.id, row]))
    this.keys = new Map()
    this.sessions = new Map()
    this.sockets = new Set()
  }
  // Bind first. The caller commits only after the HTTP listener is also ready.
  async stage(config) {
    if (config) tls.createSecureContext({ cert: config.cert, key: config.key, minVersion: 'TLSv1.3' })
    const bind = config && JSON.stringify([config.host, config.port])
    let next = bind && bind === this.bind ? this.server : null
    if (config && !next) {
      next = tls.createServer(
        {
          cert: config.cert,
          key: config.key,
          minVersion: 'TLSv1.3',
          ALPNProtocols: [protocol],
          handshakeTimeout: 6000,
        },
        (socket) => this.accept(socket),
      )
      next.maxConnections = 320
      next.listen(config.port, config.host)
      await once(next, 'listening')
      next.on('error', () => console.error('Report listener error'))
    }
    return {
      cancel: () => {
        if (next && next !== this.server) next.close()
      },
      commit: () => {
        if (next && next === this.server)
          next.setSecureContext({ cert: config.cert, key: config.key, minVersion: 'TLSv1.3' })
        if (next !== this.server) {
          this.server?.close()
          for (const socket of this.sockets) socket.destroy()
          if (next) console.log('Report TLS listening on port ' + next.address().port)
        }
        this.server = next
        this.bind = bind
        this.keys = new Map(config?.keys ?? [])
        for (const [id, s] of this.sessions) if (this.keys.get(id) !== s.hash) s.socket.destroy()
        for (const id of this.rows.keys())
          if (!this.keys.has(id)) {
            this.rows.delete(id)
            this.history.forget(id)
          }
      },
    }
  }
  accept(socket) {
    if (socket.alpnProtocol !== protocol) return socket.destroy()
    this.sockets.add(socket)
    socket.setNoDelay(true)
    let id,
      hash,
      info,
      meta,
      last = 0,
      buf = Buffer.alloc(0)
    let deadline
    const arm = (ms) => {
      clearTimeout(deadline)
      deadline = setTimeout(() => socket.destroy(), ms)
      deadline.unref()
    }
    arm(6000)
    socket.on('error', () => socket.destroy())
    socket.on('close', () => {
      clearTimeout(deadline)
      this.sockets.delete(socket)
      if (this.sessions.get(id)?.socket === socket) this.sessions.delete(id)
    })
    socket.on('data', (chunk) => {
      try {
        if (socket.destroyed) return
        requireValue(buf.length + chunk.length <= 65540)
        buf = Buffer.concat([buf, chunk])
        if (buf.length < 4) return
        const n = buf.readUInt32BE()
        requireValue(n > 0 && n <= (id ? 65536 : 2048))
        if (buf.length < n + 4) return
        requireValue(buf.length === n + 4)
        const data = buf.subarray(4)
        buf = Buffer.alloc(0)
        if (!id) {
          const a = JSON.parse(data.toString())
          hash = this.keys.get(a.id)
          requireValue(
            hash &&
              typeof a.key === 'string' &&
              timingSafeEqual(Buffer.from(hash, 'hex'), createHash('sha256').update(a.key).digest()),
          )
          requireValue(typeof a.address === 'string' && /^[a-z0-9.\-_:\[\]]{1,255}$/i.test(a.address))
          id = a.id
          info = {
            id,
            address: a.address,
            region: text(a.region, 96),
            category: text(a.category ?? 'Minecraft', 48),
            route: text(a.route, 128),
            source: 'push',
            reference: '',
            badge: '',
            history: [],
          }
          this.sessions.get(id)?.socket.destroy()
          this.sessions.set(id, { socket, hash })
          arm(8000)
        } else {
          const now = Date.now()
          requireValue(
            this.sessions.get(id)?.socket === socket &&
              this.keys.get(id) === hash &&
              now - last >= 4000 &&
              n >= 24,
          )
          const status = decodeStatus(data.subarray(0, 24))
          if (n > 24) meta = metadata(JSON.parse(data.subarray(24).toString()), meta)
          requireValue(meta)
          const row = {
            ...info,
            name: meta.name,
            environments: meta.environments,
            summary: meta.summary,
            meta,
            status,
            ...reportedHealth(status),
            checked: now,
            success: now,
            gameMs: null,
            monitorMs: null,
          }
          this.history.remember(row)
          this.rows.set(id, row)
          last = now
          arm(50000)
        }
        socket.write(Buffer.from([1]))
      } catch {
        socket.destroy()
      }
    })
  }
  list(now = Date.now()) {
    const result = []
    for (const [id, row] of this.rows) {
      if (now - row.checked >= WEEK) {
        this.rows.delete(id)
        this.history.forget(id)
        continue
      }
      if (!this.keys.has(id)) continue
      result.push(
        now - row.checked >= 50000
          ? { ...row, status: null, health: 'error', reason: '超过 50 秒未收到心跳，公网游戏状态未知' }
          : row,
      )
    }
    return result
  }
}
