import test from 'node:test'
import assert from 'node:assert/strict'
import { classify, decodeStatus, endpoint } from '../probe.mjs'

test('confirmed outages count as downtime while missing measurements stay unknown', () => {
  const status = { state: 'down', age: null, hy2: { up: false }, tcp: { up: false } }
  assert.deepEqual(classify(status, null), { health: 'down', reason: '中转到落地的两条线路均不可用' })
  assert.equal(classify({ ...status, state: 'unknown' }, null).health, 'unknown')
  status.tcp.up = true
  assert.equal(classify(status, null).reason, '落地无法连接目标服')
  status.state = 'ready'
  status.age = 1
  assert.equal(classify(status, 0).health, 'degraded')
  status.hy2.up = true
  assert.equal(classify(status, null).health, 'down')
  assert.equal(classify(status, 0).health, 'ready')
})
test('relay metrics preserve unknown RTT and distinguish the selected path', () => {
  const b = Buffer.alloc(24, 255)
  b[0] = 1
  b[1] = 2
  b[2] = 6
  b.writeUInt32BE(42, 4)
  b.writeUInt16BE(17, 14)
  const result = decodeStatus(b)
  assert.equal(result.players, 42)
  assert.equal(result.state, 'degraded')
  assert.equal(result.preferred, 'HY2')
  assert.equal(result.hy2.rtt, 17)
  assert.equal(result.tcp.rtt, null)
  assert.equal(result.tcp.up, false)
  assert.equal(result.target, null)
})
test('a wrong role or truncated reply cannot report a healthy relay', () => {
  assert.throws(() => decodeStatus(Buffer.alloc(24, 2)))
  assert.throws(() => decodeStatus(Buffer.alloc(17, 1)))
})
test('configured IP and non-default port remain independent of the join hostname', async () => {
  assert.deepEqual(await endpoint({ host: '::1', port: 31042 }), { host: '::1', port: 31042 })
})
