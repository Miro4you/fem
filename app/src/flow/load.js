// Texte zur Last aus der Strömung
import { fmt } from '../format.js'

export const SPACE_TEXT = { fluid: 'Luftraum', inside: 'im Bauteil', outside: 'im Wind' }
const sig = (v, n = 3) => fmt(Number(Number(v).toPrecision(n)))

/// Kraft lesbar: unter 0,1 N in mN
export function newton(v) {
  const a = Math.abs(v)
  return a > 0 && a < 0.1 ? `${sig(v * 1000)} mN` : `${sig(v)} N`
}

/// Richtung als Achse, falls die Kraft fast (5°) entlang einer zeigt
export function axisText(f) {
  const m = Math.hypot(...f)
  const k = m > 0 ? [0, 1, 2].find((i) => Math.abs(f[i]) / m > Math.cos(Math.PI / 36)) : undefined
  return k == null ? 'schräg' : `${f[k] > 0 ? '+' : '−'}${'XYZ'[k]}`
}

/// Heben sich die Kräfte fast auf (Innendruck), sagt die Richtung der Summe nichts
export const balanced = (v) => Math.hypot(...v.force) < 0.01 * v.gross

export function loadText(v) {
  const f = Math.hypot(...v.force)
  const parts = v.force.map((x) => (Math.abs(x) < 1e-3 * f ? 0 : x))
  const small = f < 0.1
  const [lo, hi] = v.pressure.map((p) => p * 1e6)
  return {
    short: balanced(v) ? 'Kräfte heben sich auf' : `${newton(f)} · ${axisText(v.force)}`,
    rows: [
      ['Gesamtkraft', balanced(v) ? `${newton(f)}, hebt sich fast auf` : newton(f)],
      [`Fx / Fy / Fz [${small ? 'mN' : 'N'}]`, parts.map((x) => sig(small ? x * 1000 : x)).join(' / ')],
      ['Druck auf dem Teil', `${sig(lo)} bis ${sig(hi)} Pa`],
      ['Fläche in der Strömung', `${sig(v.area / 100)} cm²`],
    ],
  }
}
