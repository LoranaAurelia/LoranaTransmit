import { landscape, lettering, tile } from './landscape.js'
const $ = (id) => document.getElementById(id)
const states = {
  ready: '健康',
  degraded: '单路可用',
  down: '不可用',
  error: '监控失联',
  unknown: '状态未知',
  disabled: '未接入',
  pending: '检测中',
}
const colors = {
  black: '#000000',
  dark_blue: '#0000aa',
  dark_green: '#00aa00',
  dark_aqua: '#00aaaa',
  dark_red: '#aa0000',
  dark_purple: '#aa00aa',
  gold: '#ffaa00',
  gray: '#aaaaaa',
  dark_gray: '#555555',
  blue: '#5555ff',
  green: '#55ff55',
  aqua: '#55ffff',
  red: '#ff5555',
  light_purple: '#ff55ff',
  yellow: '#ffff55',
  white: '#ffffff',
}
const usable = (n) => ['ready', 'degraded'].includes(n.health)
const ms = (n) => (Number.isFinite(n) ? n + ' ms' : '—')
const clock = (t) => new Date(t).toLocaleTimeString('zh-CN', { hour12: false })
const tags = (n) => (n.meta?.environments?.length ? n.meta.environments : n.environments)
const title = (n) => n.meta?.name || n.name
let rows = [],
  selected = '',
  supportImage = '',
  timer,
  busy = false,
  modalNode = false
function el(tag, cls = '', text = '') {
  const v = document.createElement(tag)
  if (cls) v.className = cls
  v.textContent = text
  return v
}
function notify(text) {
  $('toast').textContent = text
  clearTimeout(timer)
  timer = setTimeout(() => ($('toast').textContent = ''), 2200)
}
async function copy(text) {
  try {
    await navigator.clipboard.writeText(text)
    notify('已复制 ' + text)
  } catch {
    const field = el('input')
    field.value = text
    const body = el('div', 'help')
    body.append(el('h2', '', '复制地址'), field)
    show(body)
    field.select()
  }
}
function theme(value) {
  document.documentElement.dataset.theme = value
  $('theme').textContent = value === 'light' ? '☾' : '☼'
  $('theme').title = value === 'light' ? '切换到夜间' : '切换到日间'
  try {
    localStorage.setItem('hyp-theme', value)
  } catch {}
}
try {
  theme(localStorage.getItem('hyp-theme') || 'dark')
} catch {
  theme('dark')
}
$('theme').onclick = () => theme(document.documentElement.dataset.theme === 'light' ? 'dark' : 'light')
$('share').onclick = () => copy(location.origin + location.pathname)
landscape($('sky'))
lettering($('lorana'), 'Lorana')
lettering($('transmit'), 'Transmit')

// Render only Minecraft text and whitelisted formatting. Never interpret markup
// or node-provided URLs as browser HTML, events, stylesheets or commands.
function component(value, depth = 0) {
  const span = el('span')
  if (depth > 32 || value == null) return span
  if (Array.isArray(value)) {
    for (const child of value) span.append(component(child, depth + 1))
  } else if (typeof value === 'object') {
    const color = colors[value.color] || value.color
    if (/^#[0-9a-f]{6}$/i.test(color)) span.style.color = color
    if (typeof value.bold === 'boolean') span.style.fontWeight = value.bold ? 'bold' : 'normal'
    if (typeof value.italic === 'boolean') span.style.fontStyle = value.italic ? 'italic' : 'normal'
    span.style.textDecoration = [
      value.underlined ? 'underline' : '',
      value.strikethrough ? 'line-through' : '',
    ]
      .join(' ')
      .trim()
    const text = String(value.text ?? '')
    span.textContent = value.obfuscated ? text.replace(/\S/gu, '▓') : text
    if (Array.isArray(value.extra))
      for (const child of value.extra) span.append(component(child, depth + 1))
  } else span.textContent = String(value)
  return span
}
function status(n) {
  return el('span', 'state ' + n.health, states[n.health])
}
function kv(key, value) {
  const line = el('div', 'kv')
  line.append(el('span', '', key), el('span', '', value))
  return line
}
function environments(n) {
  const line = el('div', 'tags')
  for (const t of tags(n)) line.append(el('span', 'tag', t))
  return line
}
function address(n) {
  const box = el('div', 'address')
  const button = el('button', 'copy', '复制')
  button.setAttribute('aria-label', '复制 ' + n.address)
  button.onclick = (event) => {
    event.stopPropagation()
    copy(n.address)
  }
  box.append(el('code', '', n.address), button)
  return box
}
function stability(n, detailed = false) {
  const box = el('div', 'stability' + (detailed ? ' detailed' : ''))
  const s = n.stats
  const fmt = (t) =>
    new Date(t).toLocaleString('zh-CN', {
      month: 'numeric',
      day: 'numeric',
      hour: '2-digit',
      minute: '2-digit',
      hour12: false,
    })
  const chart = el('div', 'chartBlock')
  const points = s?.trend ?? Array(60).fill(null)
  const known = points.filter(Boolean)
  const peak = Math.max(10, ...known.map((p) => p[1]))
  const heading = el('div', 'chartHead')
  heading.append(
    el('span', '', '落地延迟 · 1 小时'),
    el('strong', '', known.length ? ms(known.at(-1)[0]) : '—'),
  )
  chart.append(heading)
  const svg = (name, attrs) => {
    const item = document.createElementNS('http://www.w3.org/2000/svg', name)
    for (const [k, v] of Object.entries(attrs)) item.setAttribute(k, v)
    return item
  }
  const plot = svg('svg', {
    viewBox: '0 0 300 44',
    preserveAspectRatio: 'none',
    role: 'img',
    'aria-label': '中转至落地每分钟平均延迟和峰值，断点为缺测',
  })
  for (const y of [6, 22, 38])
    plot.append(svg('path', { d: 'M0 ' + y + 'H300', stroke: 'var(--line)', 'stroke-dasharray': '2 4' }))
  let path = '',
    last = false
  points.forEach((p, i) => {
    if (!p) {
      last = false
      return
    }
    const x = i * 5 + 2.5,
      y = 40 - (35 * p[0]) / peak,
      high = 40 - (35 * p[1]) / peak
    path += (last ? 'L' : 'M') + x + ' ' + y
    last = true
    const group = svg('g', {})
    const tip = svg('title', {})
    tip.textContent = fmt(s.minuteEnd - (60 - i) * 60000) + ' · 均值 ' + ms(p[0]) + ' · 峰值 ' + ms(p[1])
    group.append(
      tip,
      svg('path', {
        d: 'M' + x + ' ' + high + 'V40',
        stroke: 'var(--accent)',
        'stroke-opacity': '.22',
        'stroke-width': 4,
      }),
      svg('circle', { cx: x, cy: y, r: 1.6, fill: 'var(--pink)' }),
      svg('rect', { x: x - 2.5, y: 0, width: 5, height: 44, fill: 'transparent' }),
    )
    plot.append(group)
  })
  plot.append(
    svg('path', {
      d: path,
      fill: 'none',
      stroke: 'var(--pink)',
      'stroke-width': 1.7,
      'pointer-events': 'none',
    }),
  )
  chart.append(plot)
  const timeline = el('div', 'chartBlock')
  const label = el('div', 'chartHead')
  label.append(
    el('span', '', '观测可用率 · 7 天'),
    el('strong', '', s?.ratio == null ? '—' : (s.ratio * 100).toFixed(2) + '%'),
  )
  const bars = el('div', 'uptime')
  const words = { ready: '健康', degraded: '单路可用', down: '中断', silent: '失联', unknown: '未确认' }
  ;(s?.bars ?? Array(56).fill(null)).forEach((b, i) => {
    const cell = el('i', b?.[0] ?? 'blank')
    cell.title =
      (s ? fmt(s.blockEnd - (56 - i) * 10800000) + ' 起 3 小时 · ' : '') +
      (b ? words[b[0]] + ' · 可用 ' + b[1] + '/' + b[2] + ' · 未确认 ' + b[3] : '无采样')
    bars.append(cell)
  })
  const axis = el('div', 'axis')
  axis.append(
    el('span', '', '7 天前'),
    el('span', '', s?.observed ? s.observed + ' 次有效观测' : '等待有效观测'),
    el('span', '', '现在'),
  )
  timeline.append(label, bars, axis)
  box.append(chart, timeline)
  if (detailed) {
    box.append(
      el('small', '', '每格 3 小时，显示最差状态。绿色健康，黄色单路，红色中断，紫色失联，灰色缺测。'),
    )
    box.append(
      el(
        'small',
        '',
        '可用率按有效观测计算，单路可用计入。失联和未知共 ' +
          (s?.missing ?? 0) +
          ' 次，未采集时段不计入。',
      ),
    )
    if (known.length)
      box.append(kv('近一小时落地峰值', ms(peak === 10 ? Math.max(...known.map((p) => p[1])) : peak)))
  }
  return box
}
const carriers = ['移动', '联通', '电信', '教育网']
let category = ''
const game = (n) => n.category || 'Hypixel'
function gameFilters() {
  const groups = [...new Set(['Hypixel', ...rows.map(game)])]
  if (category && !groups.includes(category)) category = ''
  $('categories').replaceChildren(
    el('span', '', '游戏服'),
    ...['', ...groups].map((name) => {
      const b = el('button', 'game', name || '全部')
      b.setAttribute('aria-pressed', String(name === category))
      b.onclick = () => {
        category = name
        render()
      }
      return b
    }),
  )
}
function matchesTag(n, tag) {
  return tags(n).some((t) => t === tag || (carriers.includes(tag) && t.includes(tag)))
}
function carrierFilters() {
  const chosen = $('env').value
  $('carriers').replaceChildren(
    ...['', ...carriers].map((tag) => {
      const count = rows.filter(
        (n) => (!category || game(n) === category) && (!tag || matchesTag(n, tag)),
      ).length
      const b = el('button', 'carrier', (tag || '全部线路') + '  ' + count)
      b.setAttribute('aria-pressed', String(chosen === tag))
      b.disabled = !!tag && !count
      b.onclick = () => {
        $('env').value = tag
        render()
      }
      return b
    }),
  )
}
function detail(n) {
  const box = el('div')
  box.append(el('div', 'label', 'INSPECT / 线路详情'))
  const head = el('div', 'detailHead')
  head.append(el('h3', '', title(n)), status(n))
  box.append(head, el('p', 'sub', n.meta?.summary || n.summary || n.route || ''), environments(n))
  if (n.reference) box.append(kv('历史参考', n.reference))
  box.append(el('div', 'mini', 'MOTD / 游戏列表'))
  if (n.meta?.motd != null) {
    const view = el('div', 'motd')
    view.append(component(n.meta.motd))
    box.append(view)
    if (!n.status) box.append(el('small', '', '上次成功获取的内容'))
  } else
    box.append(
      el('div', 'motd empty', n.health === 'disabled' ? '接入监控后显示游戏公告' : '暂未收到游戏公告'),
    )
  if (n.status) {
    const s = n.status
    box.append(kv('在线玩家', s.players + ' / ' + n.meta.maxPlayers), kv('首选传输', s.preferred))
    for (const [key, path] of [
      ['HY2', s.hy2],
      ['TCP', s.tcp],
    ]) {
      box.append(kv(key + ' 延迟 / 抖动', path.up ? ms(path.rtt) + ' / ' + ms(path.jitter) : '不可用'))
    }
    box.append(
      kv('落地 → 目标服', ms(s.target)),
      kv(
        '节点运行时间',
        Math.floor(s.uptime / 86400) + ' 天 ' + Math.floor((s.uptime % 86400) / 3600) + ' 小时',
      ),
      kv('采集方式', n.source === 'push' ? '节点主动上报' : '站点主动探测'),
    )
  }
  if (n.source !== 'push' && n.status)
    box.append(kv('后端游戏回显', ms(n.gameMs)), kv('监控往返', ms(n.monitorMs)))
  box.append(stability(n, true), el('p', 'sub', n.reason))
  if (n.success)
    box.append(el('small', '', '最近成功采集 ' + new Date(n.success).toLocaleString('zh-CN')))
  return box
}
function select(n) {
  selected = n.id
  for (const row of $('list').children) {
    const chosen = row.dataset.id === selected
    row.classList.toggle('selected', chosen)
    row.querySelector('.name')?.setAttribute('aria-pressed', String(chosen))
  }
  $('inspect').replaceChildren(detail(n))
  if (matchMedia('(max-width:820px)').matches) {
    show(detail(n))
    modalNode = true
  } else if ($('inspect').getBoundingClientRect().top < 0) {
    $('inspect').scrollIntoView({ block: 'nearest' })
  }
}
function card(n) {
  const row = el('article', 'row' + (selected === n.id ? ' selected' : ''))
  row.dataset.id = n.id
  const avatar = el('canvas', 'avatar')
  tile(avatar, rows.indexOf(n))
  row.append(avatar)
  if (/^data:image\/png;base64,[a-z0-9+/=]+$/i.test(n.meta?.icon || '')) {
    const img = el('img', 'avatar')
    img.alt = ''
    img.src = n.meta.icon
    img.onerror = () => img.replaceWith(avatar)
    avatar.replaceWith(img)
  }
  const main = el('div')
  const top = el('div', 'rowTop')
  const button = el('button', 'name', title(n))
  button.setAttribute('aria-pressed', String(selected === n.id))
  button.setAttribute('aria-label', title(n) + ' 线路详情')
  row.onclick = (event) => {
    if (!event.target.closest('code,.copy')) select(n)
  }
  top.append(button)
  if (n.badge && n.badge !== '普通') top.append(el('span', 'badge', n.badge))
  main.append(top)
  const labels = environments(n)
  if (n.route) labels.prepend(el('span', 'sub', n.route))
  labels.prepend(el('span', 'tag', game(n)))
  if (n.region) labels.prepend(el('span', 'region', n.region))
  main.append(labels)
  const summary = n.meta?.summary || n.summary
  if (summary) main.append(el('p', 'routeSummary', summary))
  main.append(address(n))
  if (n.meta?.motd != null) {
    const preview = el('div', 'motd rowMotd')
    preview.append(component(n.meta.motd))
    main.append(preview)
    if (!n.status) main.append(el('small', '', '上次采集的 MOTD'))
  }
  const side = el('div', 'rowSide')
  side.append(status(n))
  if (n.status) side.append(el('span', 'ref', n.status.players + ' / ' + n.meta.maxPlayers + ' 在线'))
  if (n.reference) side.append(el('span', 'ref', n.reference + ' · 参考'))
  side.append(el('div', 'more', '线路详情 ›'))
  row.append(main, side, stability(n))
  return row
}
function render() {
  gameFilters()
  carrierFilters()
  const q = $('query').value.trim().toLowerCase(),
    env = $('env').value,
    h = $('health').value
  const visible = rows.filter((n) => {
    const text = [
      title(n),
      n.name,
      n.address,
      n.summary,
      n.meta?.summary,
      n.route,
      game(n),
      n.region,
      n.reference,
      n.badge,
      ...tags(n),
    ]
      .join(' ')
      .toLowerCase()
    const match =
      !h ||
      (h === 'usable'
        ? usable(n)
        : h === 'unknown'
          ? !['ready', 'degraded', 'down'].includes(n.health)
          : n.health === h)
    return (
      (!category || game(n) === category) && text.includes(q) && (!env || matchesTag(n, env)) && match
    )
  })
  if (!visible.some((n) => n.id === selected)) selected = visible[0]?.id || ''
  const focus = document.activeElement
  const focusId = focus.closest('.row')?.dataset.id
  $('count').textContent = String(visible.length).padStart(2, '0')
  $('list').replaceChildren(...visible.map(card))
  if (focusId) {
    const row = [...$('list').children].find((r) => r.dataset.id === focusId)
    row
      ?.querySelector(focus.classList.contains('copy') ? '.copy' : '.name')
      ?.focus({ preventScroll: true })
  }
  if (!visible.length) $('list').append(el('p', 'emptyList', '没有匹配的线路，请调整筛选条件。'))
  const n = visible.find((r) => r.id === selected)
  $('inspect').hidden = !n
  if (n) {
    $('inspect').replaceChildren(detail(n))
    if (modalNode && $('modal').open) $('content').replaceChildren(detail(n))
  }
  const live = rows.filter((n) => n.status),
    good = rows.filter(usable).length
  $('online').replaceChildren(
    document.createTextNode(live.length ? String(good) : '—'),
    el('em', '', ' / ' + rows.length),
  )
  $('players').textContent = live.length ? live.reduce((v, n) => v + n.status.players, 0) : '—'
  $('feed').textContent = live.length ? 'LIVE' : '线路目录'
  $('summary').textContent = live.length
    ? '已采集 ' +
      live.length +
      ' 条 · ' +
      rows.filter((n) => n.health === 'degraded').length +
      ' 条降级 · ' +
      (rows.length - live.length) +
      ' 条无实时数据'
    : '暂无实时采样。可先按地区和运营商选线。'
}
let snapshotTime = Date.now()
let receivedAt = performance.now()
async function refresh() {
  if (busy) return
  busy = true
  try {
    const response = await fetch('/api/nodes', { signal: AbortSignal.timeout(6000) })
    if (!response.ok) throw Error()
    const data = await response.json()
    snapshotTime = data.now
    receivedAt = performance.now()
    rows = data.nodes
    supportImage = data.supportImage
    $('support').hidden = !supportImage
    $('checksum').hidden = !data.downloadSha256
    $('digest').textContent = data.downloadSha256 || ''
    const options = [...new Set([...carriers, ...rows.flatMap(tags)])]
    if (JSON.stringify(options) !== $('env').dataset.options) {
      const last = $('env').value
      $('env').replaceChildren(new Option('全部环境', ''), ...options.map((t) => new Option(t, t)))
      if (options.includes(last)) $('env').value = last
      $('env').dataset.options = JSON.stringify(options)
    }
    $('stamp').textContent = data.reloadFailed ? '新配置无效，沿用上次配置' : '同步于 ' + clock(data.now)
    render()
  } catch {
    $('stamp').textContent = '网页后端失联，等待重试'
    rows = rows.map((n) => ({ ...n, status: null, health: 'unknown', reason: '网页后端失联' }))
    render()
  } finally {
    busy = false
  }
}
$('refresh').onclick = refresh
$('query').oninput = render
$('env').onchange = render
$('health').onchange = render
function show(content) {
  modalNode = false
  $('content').replaceChildren(content)
  if (!$('modal').open) $('modal').showModal()
}
$('modal').onclick = (e) => {
  const box = $('modal').getBoundingClientRect()
  if (e.clientX < box.left || e.clientX > box.right || e.clientY < box.top || e.clientY > box.bottom)
    $('modal').close()
}
$('modal').onclose = () => {
  modalNode = false
}
$('guide').onclick = () => {
  const box = el('div', 'help')
  box.append(el('h2', '', '怎么选线路？'))
  for (const [heading, text] of [
    [
      '复制地址，加入游戏',
      '按运营商或地区筛选，复制地址到 Minecraft Java 版的多人游戏。原版可以直接加入，装了 LoranaTransmit Mod 还能优化玩家到中转这一段。',
    ],
    [
      '看懂三段延迟',
      '玩家 → 中转 → 落地 → 目标服。LoranaTransmit 原版列表约等于前两段，Mod 有样本时再加最后一段。旧线路若单独标了额外延迟，请按该线路说明计算。',
    ],
    [
      '参考值和实测值',
      '地区参考来自旧小抄。网页的游戏回显从监控后端出发，你自己的延迟以游戏实测为准。晚高峰可以多试两条，听一段游戏音乐，留意卡顿和抖动。',
    ],
    [
      '健康度怎么看？',
      '主动上报反映节点到落地及目标的探测结果，无法代替你所在网络的实测。曲线展示中转到落地的延迟。近七天可用率只计算已知样本，失联单独标色。',
    ],
  ])
    box.append(el('h3', '', heading), el('p', '', text))
  show(box)
}
$('support').onclick = () => {
  const box = el('div', 'help')
  box.append(el('h2', '', '支持线路维护'), el('p', '', '谢谢你帮雪桃分担线路费用。'))
  const img = el('img')
  img.alt = '线路维护打赏二维码'
  img.referrerPolicy = 'no-referrer'
  img.src = supportImage
  const link = el('a', '', '打开原图')
  link.href = supportImage
  link.target = '_blank'
  link.rel = 'noopener noreferrer'
  box.append(img, link)
  show(box)
}
refresh()
setInterval(() => {
  if (!document.hidden) refresh()
}, 10000)
document.addEventListener('visibilitychange', () => {
  if (!document.hidden) refresh()
})
