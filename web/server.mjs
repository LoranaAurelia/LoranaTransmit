import http from 'node:http'
import { gzipSync } from 'node:zlib'
import { createHash } from 'node:crypto'
import { History } from './history.mjs'
import { Receiver, reportingConfig } from './receiver.mjs'
import { readFile, writeFile, stat } from 'node:fs/promises'
import { parseEnv } from 'node:util'
import { X509Certificate } from 'node:crypto'
import { once } from 'node:events'
import { dirname, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'
import { Monitor, gamePing, classify } from './probe.mjs'

const root = dirname(fileURLToPath(import.meta.url))
const file = resolve(process.env.HYP_CONFIG || resolve(root, 'nodes.json'))
if (!process.env.HYP_CONFIG) {
  try {
    await writeFile(file, await readFile(resolve(root, 'nodes.example.json')), {
      flag: 'wx',
      mode: 0o600,
    })
  } catch (error) {
    if (error.code !== 'EEXIST') throw error
  }
}
const history = new History(resolve(dirname(file), 'private/status.sqlite'))
const receiver = new Receiver(history)
const github = 'https://github.com/LoranaAurelia/LoranaTransmit'
let download = null,
  apiCache,
  nextSample = 0,
  summaries = new Map()
let nodes = [],
  interval = 15,
  support = null,
  server,
  listener = '',
  fingerprint = ''
let reloadFailed = false

function string(value, field, optional = false) {
  if (optional && value == null) return ''
  if (typeof value !== 'string' || (!optional && !value.trim()) || value.length > 2048)
    throw Error('invalid ' + field)
  return value
}
let jarCache
async function localJar() {
  const path = resolve(dirname(file), 'downloads/LoranaTransmit.jar')
  const info = await stat(path)
  if (!info.isFile() || info.size > 16 * 1024 * 1024) throw Error('invalid local mod')
  const stamp = [info.ino, info.size, info.mtimeMs, info.ctimeMs].join('/')
  if (jarCache?.stamp !== stamp) {
    const body = await readFile(path)
    if (body.readUInt32BE(0) !== 0x504b0304) throw Error('invalid local mod')
    jarCache = { stamp, body, digest: createHash('sha256').update(body).digest('hex') }
  }
  return jarCache
}
async function settings() {
  const parsed = JSON.parse((await readFile(file, 'utf8')).replace(/^\uFEFF/, ''))
  const config = Array.isArray(parsed) ? { nodes: parsed } : parsed
  const seconds = config.intervalSeconds ?? 15
  if (!Number.isInteger(seconds) || seconds < 5 || seconds > 45) throw Error('invalid interval')
  if (!Array.isArray(config.nodes) || config.nodes.length > 128) throw Error('invalid nodes')
  const image = config.supportImage ? new URL(config.supportImage) : null
  if (image && (image.protocol !== 'https:' || image.username || image.password))
    throw Error('invalid support image')
  const envFile = resolve(dirname(file), '.env')
  const env = parseEnv(
    await readFile(envFile, 'utf8').catch((error) => {
      if (error.code === 'ENOENT') return ''
      throw error
    }),
  )
  const ids = new Set()
  const entries = []
  for (const n of config.nodes) {
    const address = string(n.address, 'address')
    const id = string(n.id ?? address, 'id')
    if (ids.has(id)) throw Error('duplicate id')
    ids.add(id)
    const environments = n.environments ?? []
    if (!Array.isArray(environments) || environments.some((t) => typeof t !== 'string'))
      throw Error('invalid environments')
    const info = {
      id,
      address,
      category: string(n.category ?? 'Hypixel', 'category'),
      name: string(n.name ?? address, 'name'),
      environments,
    }
    for (const key of ['route', 'badge', 'reference', 'summary']) info[key] = string(n[key], key, true)
    const c = n.monitor ?? (n.host ? n : null)
    if (!c) {
      entries.push({ info })
      continue
    }
    const host = string(c.host, 'host')
    const port = c.port ?? 25565
    if (!Number.isInteger(port) || port < 1 || port > 65535 || typeof (c.srv ?? false) !== 'boolean')
      throw Error('invalid endpoint')
    if (c.key && c.keyEnv) throw Error('choose one credential source')
    const key = string(c.key ?? env[c.keyEnv] ?? process.env[c.keyEnv], 'key')
    if (Buffer.byteLength(key) < 24 || Buffer.byteLength(key) > 255) throw Error('invalid key length')
    const ca = c.ca ? await readFile(resolve(dirname(file), c.ca), 'utf8') : undefined
    if (ca) new X509Certificate(ca)
    const serverName = string(c.serverName ?? host, 'serverName')
    const gameHost = string(c.gameHost ?? serverName, 'gameHost')
    entries.push({
      info,
      connection: { host, port, serverName, gameHost, ca, key, srv: c.srv ?? false },
    })
  }
  const host = string(config.listen?.host ?? process.env.HOST ?? '127.0.0.1', 'listen.host')
  const port = Number(config.listen?.port ?? process.env.PORT ?? 3080)
  if (!Number.isInteger(port) || port < 0 || port > 65535) throw Error('invalid listen.port')
  const reporting = await reportingConfig(config.reporting, dirname(file), ids)
  if (!['github', 'local'].includes(config.download ?? 'github')) throw Error('invalid download mode')
  const mod = config.download === 'local' ? await localJar() : null
  return {
    entries,
    seconds,
    image,
    host,
    port,
    reporting,
    sha256: mod?.digest ?? null,
    jar: mod?.body ?? null,
  }
}

async function reload() {
  const next = await settings()
  const serialized = JSON.stringify({ ...next, jar: undefined })
  if (serialized === fingerprint) return
  const bind = JSON.stringify([next.host, next.port])
  const stage = await receiver.stage(next.reporting)
  let replacement
  try {
    if (bind !== listener) {
      replacement = http.createServer(handle)
      replacement.listen(next.port, next.host)
      await once(replacement, 'listening')
    }
    stage.commit()
  } catch (error) {
    stage.cancel()
    replacement?.close()
    throw error
  }
  download = next.jar ? { body: next.jar, sha256: next.sha256 } : null
  apiCache = null
  nextSample = 0
  const old = new Map(nodes.map((n) => [n.data.id, n]))
  const updated = next.entries.map(({ info, connection }) => {
    const previous = old.get(info.id)
    const identity = JSON.stringify(connection)
    if (previous && previous.identity === identity) {
      old.delete(info.id)
      Object.assign(previous.data, info)
      return previous
    }
    const data = {
      ...info,
      history: [],
      checked: null,
      success: null,
      health: connection ? 'pending' : 'disabled',
      reason: connection ? '正在采样' : '尚未接入实时监控',
    }
    if (!connection) return { data, identity }
    return { data, identity, monitor: new Monitor(connection), gameHost: connection.gameHost }
  })
  for (const obsolete of old.values()) obsolete.monitor?.close()
  nodes = updated
  interval = next.seconds
  support = next.image
  fingerprint = serialized
  if (replacement) {
    server?.close()
    server = replacement
    listener = bind
    console.log('LoranaTransmit listening on port ' + server.address().port)
  } else console.log('Reloaded ' + nodes.length + ' nodes')
  schedule()
}

function reason(error) {
  if (error.publicReason) return error.publicReason
  if (/CERT|TLS|SSL|ISSUER|SELF_SIGNED/.test(error.code || '')) return '证书或 TLS 校验失败'
  if (['ENOTFOUND', 'ENODATA', 'EAI_AGAIN'].includes(error.code)) return '域名解析失败'
  if (error.code === 'ECONNREFUSED') return '监控端口拒绝连接'
  return '监控连接超时或不可用'
}
async function poll(node) {
  const { monitor, data } = node
  try {
    const { status, meta, monitorMs } = await monitor.poll()
    const gameMs = await gamePing(monitor.address, node.gameHost).catch(() => null)
    Object.assign(data, { status, meta, monitorMs, gameMs, success: Date.now() })
    Object.assign(data, classify(status, gameMs))
  } catch (error) {
    Object.assign(data, {
      health: 'error',
      meta: null,
      reason: reason(error),
      status: null,
      gameMs: null,
      monitorMs: null,
    })
  }
  data.checked = Date.now()
  data.history.push({ at: data.checked, state: data.health, ms: data.gameMs })
  data.history = data.history.filter((s) => s.at > data.checked - 900000).slice(-180)
}

// Browsers read the last snapshot. Only the scheduler opens outbound sockets.
let running = 0
function schedule() {
  const due = nodes
    .filter((n) => n.monitor)
    .filter((node) => !node.busy && (node.next || 0) <= Date.now())
    .sort((a, b) => (a.next || 0) - (b.next || 0))
  for (const node of due.slice(0, 4 - running)) {
    node.busy = true
    running++
    void poll(node).finally(() => {
      node.next = Date.now() + interval * 1000
      node.busy = false
      running--
    })
  }
}

function current(now) {
  const rows = nodes.map(({ data }) => {
    if (!data.checked || now - data.checked < (interval * 2 + 15) * 1000) return data
    return {
      ...data,
      health: 'unknown',
      reason: '采样已过期',
      status: null,
      gameMs: null,
      monitorMs: null,
    }
  })
  return rows.concat(receiver.list(now))
}

function collect(now) {
  if (now < nextSample) return
  const rows = current(now)
  history.tick(rows, now)
  summaries = new Map(rows.map((row) => [row.id, history.summary(row.id, now)]))
  nextSample = (Math.floor(now / 15000) + 1) * 15000
  apiCache = null
}

function snapshot(now) {
  collect(now)
  if (apiCache && now - apiCache.at < 3000) return apiCache
  const rows = current(now).map((row) => ({ ...row, stats: summaries.get(row.id) ?? null }))
  const body = Buffer.from(
    JSON.stringify({
      now,
      interval: receiver.server ? Math.min(interval, 15) : interval,
      reloadFailed,
      supportImage: support?.href,
      downloadSha256: download?.sha256 ?? null,
      nodes: rows,
    }),
  )
  return (apiCache = { at: now, body, gzip: gzipSync(body, { level: 3 }) })
}

const files = new Map()
for (const [path, type] of [
  ['index.html', 'text/html'],
  ['style.css', 'text/css'],
  ['app.js', 'text/javascript'],
  ['landscape.js', 'text/javascript'],
]) {
  files.set('/' + path, { type, body: await readFile(resolve(root, 'public', path)) })
}
function handle(req, res) {
  res.setHeader(
    'Content-Security-Policy',
    "default-src 'self'; img-src 'self' data: " +
      (support?.origin || '') +
      "; style-src 'self' 'unsafe-inline'; object-src 'none'; base-uri 'none'; frame-ancestors 'none'",
  )
  res.setHeader('X-Content-Type-Options', 'nosniff')
  res.setHeader('Referrer-Policy', 'no-referrer')
  res.setHeader('Cache-Control', 'no-store')
  if (!['GET', 'HEAD'].includes(req.method)) {
    res.writeHead(405)
    res.end()
    return
  }
  const path = req.url.split('?')[0]
  if (path === '/download/mod') {
    if (!download) {
      res.writeHead(302, { Location: github + '/releases/latest/download/LoranaTransmit.jar' })
      return res.end()
    }
    res.writeHead(200, {
      'Content-Type': 'application/java-archive',
      'Content-Disposition': 'attachment; filename="LoranaTransmit.jar"',
      'Content-Length': download.body.length,
    })
    return res.end(download.body)
  }
  if (path === '/api/nodes') {
    try {
      const data = snapshot(Date.now())
      const gzip = /\bgzip\b/.test(req.headers['accept-encoding'] ?? '')
      res.setHeader('Content-Type', 'application/json; charset=utf-8')
      res.setHeader('Vary', 'Accept-Encoding')
      if (gzip) res.setHeader('Content-Encoding', 'gzip')
      res.end(gzip ? data.gzip : data.body)
    } catch {
      res.writeHead(503)
      res.end('Status unavailable')
    }
    return
  }
  const asset = files.get(path === '/' ? '/index.html' : path)
  if (!asset) {
    res.writeHead(404)
    res.end()
    return
  }
  res.setHeader('Content-Type', asset.type + '; charset=utf-8')
  res.end(asset.body)
}
try {
  await reload()
} catch (error) {
  console.error(
    'Cannot load nodes.json or bind listener. Check JSON, keys, certificate files and port.',
    error.code ?? '',
  )
  process.exitCode = 1
}
if (server) {
  setInterval(schedule, 500).unref()
  setInterval(() => {
    try {
      collect(Date.now())
    } catch {
      console.error('Status persistence failed. Check the private directory.')
    }
  }, 5000).unref()
  let loading = false
  setInterval(async () => {
    if (loading) return
    loading = true
    try {
      await reload()
      reloadFailed = false
    } catch (error) {
      if (!reloadFailed)
        console.error(
          'Reload rejected. Keeping previous settings. Check JSON, keys, certificates and listener.',
          error.code ?? '',
        )
      reloadFailed = true
    } finally {
      loading = false
    }
  }, 2000).unref()
}
