// Strömungsfeld: Größen, Skala und kleine Rechnungen für die Anzeige

export const QUANTITIES = {
  u: { label: 'Geschwindigkeit', unit: 'm/s' },
  p: { label: 'Druck, statisch', unit: 'Pa' },
  p_total: { label: 'Gesamtdruck', unit: 'Pa' },
  k: { label: 'Turbulenzenergie', unit: 'm²/s²' },
}

export const AXES = ['x', 'y', 'z']

/// gemeinsame automatische Skala mehrerer Rechnungen
export function autoRange(infos, q) {
  const r = infos.map((i) => i?.ranges[q]).filter(Boolean)
  if (!r.length) return [0, 1]
  const lo = Math.min(...r.map((x) => x[0]))
  const hi = Math.max(...r.map((x) => x[1]))
  return hi > lo ? [lo, hi] : [lo, lo + (Math.abs(lo) * 1e-3 || 1)]
}

/// feste Skala aus zwei Eingaben; unvollständig oder verdreht → null
export function fixedRange(lo, hi) {
  const [a, b] = [lo, hi].map((v) => (String(v ?? '').trim() === '' ? NaN : Number(String(v).trim().replace(',', '.'))))
  return Number.isFinite(a) && Number.isFinite(b) && b > a ? [a, b] : null
}

/// umschließender Quader mehrerer Rechnungen
export function jointBox(infos) {
  const b = infos.filter(Boolean).map((i) => i.bbox)
  if (!b.length) return null
  return [0, 1].map((e) => [0, 1, 2].map((k) => (e ? Math.max : Math.min)(...b.map((x) => x[e][k]))))
}

/// Achse, entlang der der Raum am dünnsten ist: der Schnitt quer dazu zeigt am meisten
export function thinAxis([lo, hi]) {
  const d = [0, 1, 2].map((k) => hi[k] - lo[k])
  return d.indexOf(Math.min(...d))
}

/// Wert im Dreieck aus den Eckwerten und den Gewichten
export const blend = (values, ids, w) => ids.reduce((s, id, i) => s + w[i] * values[id], 0)

/// Verlauf auf den Teil im Raum kürzen: eine Linie darf über die Wände hinausreichen.
/// samples: je Rechnung { x, values } (oder null) → { from, to, x }, Anteile der Strecke und Weg ab der ersten Wand
export function inside(samples) {
  const s = samples.filter(Boolean)
  const hit = s[0]?.x.map((_, i) => s.some((r) => r.values.u[i] != null)) ?? []
  const from = hit.indexOf(true)
  if (from < 0) return null
  const to = hit.lastIndexOf(true)
  return { from, to, x: s[0].x.slice(from, to + 1).map((v) => v - s[0].x[from]) }
}

/// Texturkoordinaten: Wert → Stelle in der Farbskala (außerhalb: Endfarbe durch die Textur)
export function scaleUv(values, [lo, hi], out = new Float32Array(values.length * 2)) {
  for (let i = 0; i < values.length; i++) {
    out[2 * i] = (values[i] - lo) / (hi - lo)
    out[2 * i + 1] = 0.75
  }
  return out
}

/// Linienzüge → Strecken für LineSegments2; bei sehr vielen Punkten nur jeder n-te, die Enden bleiben
export function segments({ start, positions, speed }, most = 60000) {
  const step = Math.max(1, Math.ceil(speed.length / most))
  const pos = []
  const val = []
  for (let l = 0; l + 1 < start.length; l++) {
    const end = start[l + 1] - 1
    for (let i = start[l]; i < end; i += step) {
      const j = Math.min(i + step, end)
      pos.push(...positions.slice(3 * i, 3 * i + 3), ...positions.slice(3 * j, 3 * j + 3))
      val.push(speed[i], speed[j])
    }
  }
  return { pos, val }
}
