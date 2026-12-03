// Pixel art is drawn at a fixed low resolution and scaled without interpolation.
function random(seed) {
  return () => (seed = (Math.imul(seed, 1664525) + 1013904223) >>> 0) / 4294967296
}
function rect(ctx, color, x, y, w, h) {
  ctx.fillStyle = color
  ctx.fillRect(Math.floor(x), Math.floor(y), Math.ceil(w), Math.ceil(h))
}
function pine(ctx, x, y, h, color) {
  rect(ctx, color, x, y - h, 1, h)
  for (let k = 2; k < h - 1; k++) {
    const r = Math.floor(k * 0.24 * (1 - (k % 4) * 0.11))
    rect(ctx, color, x - r, y - h + k, r * 2 + 1, 1)
  }
}
function disc(ctx, x, y, r, color) {
  for (let dy = -r; dy <= r; dy++) {
    const w = Math.floor(Math.sqrt(r * r - dy * dy))
    rect(ctx, color, x - w, y + dy, 2 * w + 1, 1)
  }
}
export function landscape(canvas) {
  const w = 480,
    h = 108
  canvas.width = w
  canvas.height = h
  const ctx = canvas.getContext('2d'),
    rng = random(96)
  const sky = ctx.createLinearGradient(0, 0, 0, 94)
  for (const [at, color] of [
    [0, '#242047'],
    [0.35, '#65447f'],
    [0.65, '#cc719b'],
    [0.85, '#ffb287'],
    [1, '#d27ba2'],
  ])
    sky.addColorStop(at, color)
  rect(ctx, sky, 0, 0, w, h)
  for (let i = 0; i < 190; i++) rect(ctx, i % 4 ? '#b497dc' : '#ffe6d8', rng() * w, rng() * 67, 1, 1)
  for (const [x, y] of [
    [265, 17],
    [312, 38],
    [445, 19],
    [397, 8],
    [237, 48],
  ]) {
    rect(ctx, '#ffdded', x - 2, y, 5, 1)
    rect(ctx, '#ffdded', x, y - 2, 1, 5)
  }
  disc(ctx, 361, 43, 26, '#f49caf33')
  disc(ctx, 361, 43, 22, '#ffbbad44')
  disc(ctx, 361, 43, 18, '#ffe4b7')
  for (let i = 0; i < 34; i++) {
    const x = 205 + rng() * 275,
      y = 24 + rng() * 44
    const color = y < 43 ? '#9761a3' : '#ee93ac'
    rect(ctx, color, x, y, 8 + rng() * 32, 1)
    rect(ctx, color, x + 5, y - 2, 5 + rng() * 16, 2)
    if (i % 2) rect(ctx, '#ffc0ae', x - 4, y + 1, 14 + rng() * 16, 1)
  }
  function ridge(points, base, light, jitter) {
    let segment = 0,
      noise = 0
    for (let x = 0; x < w; x++) {
      while (x > points[segment + 1][0]) segment++
      const [a, b] = points[segment],
        [c, d] = points[segment + 1]
      noise = noise * 0.66 + (rng() - 0.5) * jitter
      const y = Math.round(b + ((d - b) * (x - a)) / (c - a) + noise)
      rect(ctx, base, x, y, 1, h - y)
      if (d > b && rng() > 0.14) rect(ctx, light, x, y, 1, 1 + rng() * 6)
    }
  }
  ridge(
    [
      [0, 58],
      [215, 63],
      [255, 46],
      [281, 64],
      [306, 43],
      [333, 65],
      [352, 59],
      [369, 69],
      [406, 40],
      [431, 56],
      [462, 34],
      [480, 45],
    ],
    '#795391',
    '#c17aa6',
    3,
  )
  ridge(
    [
      [0, 76],
      [225, 49],
      [249, 66],
      [264, 57],
      [293, 73],
      [314, 63],
      [340, 76],
      [371, 73],
      [400, 54],
      [419, 62],
      [445, 44],
      [480, 69],
    ],
    '#473862',
    '#895887',
    3,
  )
  rect(ctx, '#a66694', 263, 77, 170, 31)
  for (let y = 77; y < h; y++) {
    rect(ctx, '#ffb898', 358 + (rng() - 0.5) * (y - 67), y, rng() * 12 + 1, 1)
    for (let i = 0; i < 7; i++) rect(ctx, '#714c89', 265 + rng() * 150, y, rng() * 16 + 1, 1)
  }
  for (let x = 0; x < w; x++) {
    const y = Math.floor(101 - Math.abs(x - 354) * 0.29 + Math.sin(x / 9) * 2)
    rect(ctx, '#28203e', x, y, 1, h - y)
    if (x % 3 === 0) pine(ctx, x, y + 2, 4 + rng() * 12, '#28203e')
  }
  for (let x = 0; x < w; x++) {
    const y = Math.floor(119 - Math.abs(x - 349) * 0.37 + Math.sin(x / 14) * 3)
    rect(ctx, '#151323', x, y, 1, h - y)
    if (x % 6 === 0) pine(ctx, x, y + 2, 7 + rng() * 23, '#151323')
  }
  for (const [x, y, t] of [
    [458, 90, 48],
    [473, 92, 67],
    [242, 95, 47],
    [273, 96, 32],
    [429, 101, 31],
  ])
    pine(ctx, x, y, t, '#151323')
}
export function lettering(canvas, word) {
  const glyphs = {
    L: ['10000', '10000', '10000', '10000', '10000', '10000', '11111'],
    o: ['00000', '00000', '01110', '10001', '10001', '10001', '01110'],
    r: ['0000', '0000', '1011', '1100', '1000', '1000', '1000'],
    a: ['00000', '00000', '01110', '00001', '01111', '10001', '01111'],
    n: ['00000', '00000', '11110', '10001', '10001', '10001', '10001'],
    T: ['11111', '00100', '00100', '00100', '00100', '00100', '00100'],
    s: ['00000', '00000', '01111', '10000', '01110', '00001', '11110'],
    m: ['0000000', '0000000', '1110110', '1001001', '1001001', '1001001', '1001001'],
    i: ['1', '0', '1', '1', '1', '1', '1'],
    t: ['0100', '0100', '1111', '0100', '0100', '0100', '0011'],
  }
  canvas.width = [...word].reduce((w, c) => w + (glyphs[c][0].length + 1) * 3, 1)
  canvas.height = 25
  const ctx = canvas.getContext('2d')
  for (const [dx, dy, color] of [
    [3, 3, '#885997'],
    [2, 2, '#261933'],
    [1, 1, '#261933'],
    [0, 0, word === 'Lorana' ? '#ffd1e6' : '#dec4ff'],
  ]) {
    let x = 0
    for (const c of word) {
      glyphs[c].forEach((row, y) =>
        [...row].forEach((bit, i) => {
          if (bit === '1') rect(ctx, color, x + i * 3 + dx, y * 3 + dy, 4, 4)
        }),
      )
      x += (glyphs[c][0].length + 1) * 3
    }
  }
}
export function tile(canvas, index) {
  canvas.width = canvas.height = 32
  const ctx = canvas.getContext('2d'),
    rng = random(index + 11)
  const [sky, sun, far, near] = [
    ['#a28ada', '#ffe2ae', '#795692', '#372453'],
    ['#e585a7', '#ffdec4', '#a45083', '#45284d'],
    ['#758fca', '#ffd69c', '#7865a4', '#2d3253'],
    ['#74bdbe', '#fff3bd', '#438d94', '#214153'],
    ['#f1a572', '#ffe8a7', '#b76670', '#512c49'],
    ['#8993de', '#e0d8fc', '#6465ac', '#29254f'],
  ][index % 6]
  rect(ctx, sky, 0, 0, 32, 32)
  disc(ctx, 20, 10, 5, sun)
  for (let i = 0; i < 9; i++) rect(ctx, sun, rng() * 32, rng() * 13, 1, 1)
  for (let x = 0; x < 32; x++) {
    const y = 13 + Math.abs(x - 10) * 0.65 + rng() * 2
    rect(ctx, far, x, y, 1, 32)
    if (Math.abs(x - 10) < 4) rect(ctx, '#ffecde', x, y, 1, 2)
    const ground = 24 + 3 * Math.sin(x / 6 + index)
    rect(ctx, near, x, ground, 1, 12)
    if (x % 4 === 0) pine(ctx, x, ground + 1, 4 + rng() * 10, near)
  }
}
