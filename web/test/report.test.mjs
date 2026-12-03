import test from 'node:test'
import assert from 'node:assert/strict'
import { History, WEEK } from '../history.mjs'
import { Receiver, reportedHealth, reportingConfig } from '../receiver.mjs'

const start = 1800000000000
const status = {
  state: 'ready',
  age: 1,
  target: 1,
  preferred: 'HY2',
  tcp: { up: true, rtt: 140 },
  hy2: { up: true, rtt: 130 },
}
test('registration survives restart, goes silent, expires after seven days and can return', () => {
  const db = new History(':memory:')
  const row = { id: 'jp4', checked: Date.now(), health: 'ready', status }
  db.remember(row)
  const r = new Receiver(db)
  r.keys.set('jp4', 'authorized')
  assert.equal(r.list(row.checked + 49000)[0].health, 'ready')
  assert.equal(r.list(row.checked + 50000)[0].health, 'error')
  assert.equal(r.list(row.checked + WEEK).length, 0)
  assert.deepEqual(db.restore(), [])
  assert.ok(r.keys.has('jp4'))
  db.close()
})
test('fixed-time availability, missing observations, no double counting on refresh', () => {
  const db = new History(':memory:')
  for (const [i, health] of ['ready', 'degraded', 'down', 'error', 'unknown'].entries()) {
    const rows = [{ id: 'x', health, status: i < 2 ? status : null, checked: start }]
    db.tick(rows, start + i * 15000)
    db.tick(rows, start + i * 15000 + 1)
  }
  const s = db.summary('x', start + 60000)
  assert.equal(s.ratio, 2 / 3)
  assert.equal(s.missing, 2)
  assert.equal(s.bars.length, 56)
  assert.deepEqual(s.trend.at(-2), [130, 130])
  assert.equal(s.trend.at(-1), null)
  assert.equal(db.summary('x', start + WEEK + 60000).ratio, null)
  db.close()
})
test('report health reflects the internal route and target freshness', () => {
  assert.equal(reportedHealth(status).health, 'ready')
  assert.equal(reportedHealth({ ...status, age: 46 }).health, 'unknown')
  assert.equal(reportedHealth({ ...status, hy2: { up: false } }).health, 'degraded')
  assert.equal(reportedHealth({ ...status, state: 'down' }).health, 'down')
})
test('a report identity cannot shadow a static node or reuse another credential', async () => {
  const hash = 'a'.repeat(64)
  await assert.rejects(
    reportingConfig({ credentials: { jp: hash } }, '.', new Set(['jp'])),
    /invalid reporting/,
  )
  await assert.rejects(
    reportingConfig({ credentials: { jp: hash, us: hash } }, '.', new Set()),
    /invalid reporting/,
  )
})
