import { DatabaseSync } from 'node:sqlite'
import { mkdirSync } from 'node:fs'
import { dirname } from 'node:path'

export const WEEK = 7 * 86400000
const MIN = 60000,
  BLOCK = 180 * MIN
const known = new Set(['ready', 'degraded', 'down', 'silent'])

export function activeRtt(status) {
  if (!status) return null
  const path = status.preferred === 'HY2' ? status.hy2 : status.tcp
  return path?.up ? path.rtt : null
}

// Site clock only. A stopped collector leaves empty intervals, never invented green bars.
export class History {
  constructor(path) {
    if (path !== ':memory:') mkdirSync(dirname(path), { recursive: true, mode: 0o700 })
    const db = (this.db = new DatabaseSync(path))
    db.exec(`PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL; PRAGMA busy_timeout=2000;
      CREATE TABLE IF NOT EXISTS reports(id TEXT PRIMARY KEY, seen INTEGER NOT NULL, data TEXT NOT NULL);
      CREATE TABLE IF NOT EXISTS icons(id TEXT PRIMARY KEY, png TEXT NOT NULL);
      CREATE TABLE IF NOT EXISTS samples(id TEXT, span INTEGER, bucket INTEGER, last INTEGER,
        ok INTEGER, weak INTEGER, down INTEGER, silent INTEGER, unknown INTEGER, total REAL, n INTEGER, peak INTEGER,
        PRIMARY KEY(id,span,bucket)) WITHOUT ROWID;`)
    this.icons = new Map(
      db
        .prepare('SELECT id,png FROM icons')
        .all()
        .map((r) => [r.id, r.png]),
    )
    this.put = db.prepare('INSERT OR REPLACE INTO reports VALUES(?,?,?)')
    this.sample = db.prepare(`INSERT INTO samples VALUES(?,?,?,?,?,?,?,?,?,?,?,?)
      ON CONFLICT(id,span,bucket) DO UPDATE SET last=excluded.last,
      ok=ok+excluded.ok,weak=weak+excluded.weak,down=down+excluded.down,
      silent=silent+excluded.silent,unknown=unknown+excluded.unknown,
      total=total+excluded.total,n=n+excluded.n,peak=max(peak,excluded.peak)
      WHERE excluded.last>last`)
    this.read = db.prepare(
      'SELECT * FROM samples WHERE id=? AND span=? AND bucket BETWEEN ? AND ? ORDER BY bucket',
    )
    this.nextPrune = 0
  }
  restore(now = Date.now()) {
    return this.db
      .prepare('SELECT data FROM reports WHERE seen>? ORDER BY id')
      .all(now - WEEK)
      .map((r) => {
        const row = JSON.parse(r.data)
        if (row.meta) row.meta.icon = this.icons.get(row.id) ?? null
        return row
      })
  }
  remember(row) {
    const icon = row.meta?.icon ?? null
    if ((this.icons.get(row.id) ?? null) !== icon) {
      if (icon) {
        this.db.prepare('INSERT OR REPLACE INTO icons VALUES(?,?)').run(row.id, icon)
        this.icons.set(row.id, icon)
      } else {
        this.db.prepare('DELETE FROM icons WHERE id=?').run(row.id)
        this.icons.delete(row.id)
      }
    }
    this.put.run(
      row.id,
      row.checked,
      JSON.stringify(row, (k, v) => (k === 'icon' ? undefined : v)),
    )
  }
  forget(id) {
    this.icons.delete(id)
    this.db.prepare('DELETE FROM icons WHERE id=?').run(id)
    this.db.prepare('DELETE FROM reports WHERE id=?').run(id)
    this.db.prepare('DELETE FROM samples WHERE id=?').run(id)
  }
  tick(rows, now = Date.now()) {
    this.db.exec('BEGIN')
    try {
      for (const row of rows) {
        if (row.health === 'disabled' || !row.checked) continue
        const state = row.health === 'error' ? 'silent' : row.health
        const ms = activeRtt(row.status)
        for (const span of [MIN, BLOCK])
          this.sample.run(
            row.id,
            span,
            Math.floor(now / span),
            Math.floor(now / 15000),
            +(state === 'ready'),
            +(state === 'degraded'),
            +(state === 'down'),
            +(state === 'silent'),
            +!known.has(state),
            ms ?? 0,
            +(ms != null),
            ms ?? 0,
          )
      }
      if (now >= this.nextPrune) {
        for (const row of this.db.prepare('SELECT id FROM reports WHERE seen<=?').all(now - WEEK))
          this.forget(row.id)
        for (const [span, count] of [
          [MIN, 60],
          [BLOCK, 56],
        ])
          this.db
            .prepare('DELETE FROM samples WHERE span=? AND bucket<?')
            .run(span, Math.floor(now / span) - count + 1)
        this.nextPrune = now + 300000
      }
      this.db.exec('COMMIT')
    } catch (e) {
      this.db.exec('ROLLBACK')
      throw e
    }
  }
  summary(id, now = Date.now()) {
    const series = (span, count) => {
      const last = Math.floor(now / span),
        first = last - count + 1
      const values = Array(count).fill(null)
      for (const r of this.read.all(id, span, first, last)) values[r.bucket - first] = r
      return values
    }
    let good = 0,
      observed = 0,
      missing = 0
    const bars = series(BLOCK, 56).map((r) => {
      if (!r) return null
      const valid = r.ok + r.weak + r.down
      good += r.ok + r.weak
      observed += valid
      missing += r.silent + r.unknown
      const state = r.down
        ? 'down'
        : r.silent
          ? 'silent'
          : r.weak
            ? 'degraded'
            : r.unknown
              ? 'unknown'
              : 'ready'
      return [state, r.ok + r.weak, valid, r.silent + r.unknown]
    })
    const trend = series(MIN, 60).map((r) => (r?.n ? [Math.round(r.total / r.n), r.peak] : null))
    return {
      bars,
      trend,
      good,
      observed,
      missing,
      ratio: observed ? good / observed : null,
      blockEnd: Math.floor(now / BLOCK) * BLOCK + BLOCK,
      minuteEnd: Math.floor(now / MIN) * MIN + MIN,
    }
  }
  close() {
    this.db.close()
  }
}
