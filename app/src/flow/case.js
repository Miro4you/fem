// Eingaben des Reiters „Strömung“ ↔ Fallbeschreibung des Rechenkerns (crates/cfd-core/src/case.rs).
// Im Formular stehen Texte, damit halbe Eingaben („1,“) möglich sind.

export const FLUIDS = { luft: 'Luft, 20 °C', wasser: 'Wasser, 20 °C', oel: 'Hydrauliköl ISO VG 46, 40 °C' }

export const KINDS = {
  inlet: { label: 'Einlass', plural: 'Einlässe', color: '#257de0', pale: '#6ea9ee' },
  outlet: { label: 'Auslass', plural: 'Auslässe', color: '#e2662a', pale: '#f29a6d' },
  symmetry: { label: 'Symmetrie', plural: 'Symmetrien', color: '#008a17', pale: '#5cb56b' },
  closed: { label: 'Verschlossen', plural: 'Verschlossene', color: '#6d7480', pale: '#a3a9b3' },
}

/// Was die Geometrie zeigt → [Knopf, Überschrift, Erklärung, erlaubte Ränder]
export const SPACES = {
  fluid: ['Luftraum', 'Durchströmter Raum', 'Die Datei enthält den Raum, durch den das Medium fließt, als einen Körper.', ['inlet', 'outlet', 'symmetry']],
  inside: ['Im Bauteil', 'Innen durchströmtes Bauteil', 'Die Datei enthält das Bauteil. Du klickst seine Öffnungen an, der Luftraum darin entsteht von selbst.', ['inlet', 'outlet', 'closed']],
  outside: ['Um das Bauteil', 'Umströmtes Bauteil', 'Die Datei enthält das Bauteil. Es steht in einem Windkanal, der von selbst entsteht.', []],
}

/// Ab dieser Nummer sind Flächen Öffnungen des Bauteils (crates/cfd-core/src/room.rs)
export const LID = 1_000_000

export const DIRECTIONS = { x: '+x', '-x': '−x', y: '+y', '-y': '−y', z: '+z', '-z': '−z' }
export const GROUNDS = { none: 'kein Boden, frei in der Luft', fixed: 'steht (Gebäude, Prüfstand)', moving: 'läuft mit dem Wind mit (Fahrzeug)' }
export const axisOf = (d) => 'xyz'.indexOf(d.replace('-', ''))
export const vectorOf = (d) => [0, 1, 2].map((k) => (k === axisOf(d) ? (d[0] === '-' ? -1 : 1) : 0))

/// Angabe am Einlass: Schlüssel im Rechenkern → [Name, Einheit]
export const FLOW_MODES = { velocity: ['Geschwindigkeit', 'm/s'], volume_flow: ['Volumenstrom', 'm³/h'], mass_flow: ['Massenstrom', 'kg/s'] }

export const num = (v) => {
  const s = String(v ?? '').trim().replace(',', '.')
  return s === '' ? null : Number(s)
}
const text = (v) => (v == null ? '' : String(v).replace('.', ','))

export function newForm() {
  return {
    fluid: 'luft',
    density: '',
    viscosity: '',
    turbulence: 'auto',
    size: '',
    layers: true,
    yPlus: '40',
    wallLevel: 0,
    iterations: '1000',
    cores: 0,
    bounds: [],
    space: 'fluid',
    wind: { velocity: '', direction: 'x', up: 'z', ground: 'none', gap: '0', intensity: '1' },
  }
}

export function newBound(kind, bounds) {
  const id = bounds.reduce((m, b) => Math.max(m, b.id), 0) + 1
  const n = bounds.filter((b) => b.kind === kind).length
  return {
    id,
    kind,
    name: KINDS[kind].label + (n ? ` ${n + 1}` : ''),
    surfaces: [],
    mode: 'velocity',
    value: '',
    intensity: '5',
    length: '',
    pressure: '0',
    extend: 'auto',
  }
}

/// Fläche einem Rand zuordnen oder wieder wegnehmen; jede Fläche gehört höchstens zu einem
export function toggleSurface(bounds, id, tag) {
  return bounds.map((b) => {
    const has = b.surfaces.includes(tag)
    if (b.id === id) return { ...b, surfaces: has ? b.surfaces.filter((t) => t !== tag) : [...b.surfaces, tag] }
    return has ? { ...b, surfaces: b.surfaces.filter((t) => t !== tag) } : b
  })
}

/// Was fehlt noch? Der Rechenkern prüft danach die Werte selbst.
export function missing(form) {
  const out = []
  const kinds = SPACES[form.space][3]
  if (form.space === 'outside') {
    if (!(num(form.wind.velocity) > 0)) out.push('Windgeschwindigkeit angeben')
    if (axisOf(form.wind.direction) === axisOf(form.wind.up)) out.push('Wind: „Oben“ muss quer zur Windrichtung liegen')
  } else for (const k of ['inlet', 'outlet']) if (!form.bounds.some((b) => b.kind === k)) out.push(`${KINDS[k].label} festlegen`)
  for (const b of form.bounds.filter((x) => kinds.includes(x.kind))) {
    if (!b.surfaces.length) out.push(`${b.name}: Fläche anklicken`)
    if (b.kind === 'inlet' && !(num(b.value) > 0)) out.push(`${b.name}: ${FLOW_MODES[b.mode][0]} angeben`)
  }
  if (form.fluid === 'eigenes' && !(num(form.density) > 0 && num(form.viscosity) > 0)) out.push('Medium: Dichte und Zähigkeit angeben')
  if (form.layers && !(num(form.yPlus) > 0)) out.push('Netz: Ziel für y⁺ angeben')
  return out
}

/// Formular → Fallbeschreibung
export function toCase(form) {
  const allowed = SPACES[form.space][3]
  const list = (kind, f) => form.bounds.filter((b) => b.kind === kind && allowed.includes(kind)).map((b) => ({ name: b.name.trim() || KINDS[kind].label, surfaces: b.surfaces, ...f(b) }))
  const own = form.fluid === 'eigenes'
  const w = form.wind
  return {
    geometry: '',
    space: form.space,
    fluid: own ? { name: 'eigenes', density: num(form.density), viscosity: num(form.viscosity) } : { name: form.fluid },
    turbulence: form.turbulence,
    mesh: { size: num(form.size), wall_level: Number(form.wallLevel), y_plus: form.layers ? num(form.yPlus) : null },
    solver: { iterations: Math.round(num(form.iterations) || 1000), cores: Number(form.cores) },
    inlet: list('inlet', (b) => ({ [b.mode]: num(b.value), intensity: (num(b.intensity) ?? 5) / 100, length_scale: num(b.length) })),
    outlet: list('outlet', (b) => ({ pressure: num(b.pressure) ?? 0, extend: b.extend === 'auto' ? null : Number(b.extend) })),
    symmetry: list('symmetry', () => ({})),
    closed: list('closed', () => ({})).flatMap((b) => b.surfaces),
    wind: form.space !== 'outside' ? null : { velocity: num(w.velocity), direction: w.direction, up: w.up, ground: w.ground, gap: w.ground === 'none' ? 0 : (num(w.gap) ?? 0), intensity: (num(w.intensity) ?? 1) / 100 },
  }
}

// 0,07 · 100 = 7,000000000000001
const percent = (v) => Number((v * 100).toPrecision(10))

/// Fallbeschreibung → Formular (Einstellungen einer Rechnung übernehmen, Projekt laden)
export function fromCase(c) {
  const f = newForm()
  f.fluid = c.fluid.name in FLUIDS ? c.fluid.name : 'eigenes'
  f.density = text(c.fluid.density)
  f.viscosity = text(c.fluid.viscosity)
  f.turbulence = c.turbulence ?? 'auto'
  f.size = text(c.mesh?.size)
  f.wallLevel = c.mesh?.wall_level ?? 0
  f.layers = c.mesh?.y_plus != null
  if (f.layers) f.yPlus = text(c.mesh.y_plus)
  f.iterations = String(c.solver?.iterations ?? 1000)
  f.cores = c.solver?.cores ?? 0
  f.space = c.space ?? 'fluid'
  if (c.wind) f.wind = { ...c.wind, velocity: text(c.wind.velocity), gap: text(c.wind.gap ?? 0), intensity: text(percent(c.wind.intensity ?? 0.01)) }
  for (const kind of ['inlet', 'outlet', 'symmetry'])
    for (const b of c[kind] ?? []) {
      const n = { ...newBound(kind, f.bounds), name: b.name, surfaces: b.surfaces ?? [] }
      if (kind === 'inlet') {
        n.mode = Object.keys(FLOW_MODES).find((m) => b[m] != null) ?? 'velocity'
        n.value = text(b[n.mode])
        n.intensity = text(percent(b.intensity ?? 0.05))
        n.length = text(b.length_scale)
      }
      if (kind === 'outlet') {
        n.pressure = text(b.pressure ?? 0)
        n.extend = b.extend == null ? 'auto' : String(b.extend)
      }
      f.bounds.push(n)
    }
  if (c.closed?.length) f.bounds.push({ ...newBound('closed', f.bounds), surfaces: c.closed })
  return f
}

/// Zellzahl lesbar: 14 400, 1,2 Mio.
export function cellsText(n) {
  if (n >= 1e6) return (n / 1e6).toLocaleString('de-DE', { maximumFractionDigits: 1 }) + ' Mio.'
  return Number(n.toPrecision(2)).toLocaleString('de-DE')
}

export function duration(s) {
  if (s == null || !Number.isFinite(s)) return '–'
  s = Math.max(0, Math.round(s))
  if (s < 60) return `${s} s`
  if (s < 3600) return `${Math.floor(s / 60)} min ${s % 60} s`
  return `${Math.floor(s / 3600)} h ${Math.floor((s % 3600) / 60)} min`
}

export function bytesText(b) {
  return b >= 1e9 ? `${(b / 1e9).toLocaleString('de-DE', { maximumFractionDigits: 1 })} GB` : `${Math.max(1, Math.round(b / 1e6))} MB`
}

/// Der Rechenkern schreibt Zahlen mit Punkt
export const german = (s) => s.replace(/(\d)\.(\d)/g, '$1,$2')

/// Volumen aus mm³ in einer lesbaren Einheit
export function volumeText(v) {
  const [d, unit] = v >= 1e8 ? [1e9, 'm³'] : v >= 1e5 ? [1e6, 'dm³'] : v >= 100 ? [1e3, 'cm³'] : [1, 'mm³']
  return `${(v / d).toLocaleString('de-DE', { maximumSignificantDigits: 3 })} ${unit}`
}
