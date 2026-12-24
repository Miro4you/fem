// Linien über der Iteration (oder über einem Weg, siehe xLabel): Fadenkreuz mit allen Werten, wahlweise logarithmisch
import { useEffect, useId, useRef, useState } from 'react'
import { fmt } from '../format.js'

const PAD = { l: 56, r: 14, t: 10, b: 40 }

/// runde Teilung mit etwa n Schritten
function ticks(lo, hi, n) {
  const raw = (hi - lo) / n
  const p = 10 ** Math.floor(Math.log10(raw))
  const step = [1, 2, 5, 10].find((m) => m * p >= 0.8 * raw) * p
  const out = []
  for (let v = Math.ceil(lo / step - 1e-9) * step; v <= hi + 1e-9 * step; v += step) out.push(Math.abs(v) < 1e-9 * step ? 0 : v)
  return out
}

const SUP = { '-': '⁻', 0: '⁰', 1: '¹', 2: '²', 3: '³', 4: '⁴', 5: '⁵', 6: '⁶', 7: '⁷', 8: '⁸', 9: '⁹' }
export const power = (e) => '10' + [...String(e)].map((c) => SUP[c]).join('')

/// series: [{ key, label, color (CSS), values }], marks: waagrechte Linien [{ value, label }]
export default function LineChart({ title, unit, x, series, marks = [], log = false, height = 230, xLabel, children }) {
  const box = useRef(null)
  const clip = useId()
  const [w, setW] = useState(600)
  const [at, setAt] = useState(null)
  useEffect(() => {
    const ro = new ResizeObserver(([e]) => setW(Math.max(260, e.contentRect.width)))
    ro.observe(box.current)
    return () => ro.disconnect()
  }, [])

  const n = x.length
  const iw = w - PAD.l - PAD.r
  const ih = height - PAD.t - PAD.b
  const ok = (v) => Number.isFinite(v) && (!log || v > 0)
  // Die ersten Iterationen schießen weit hinaus. Für die Skala zählen sie nicht, sonst wird der Rest eine flache Linie.
  const skip = log || xLabel ? 0 : Math.floor(n * 0.15)
  const vals = series.flatMap((s) => s.values.slice(skip)).filter(ok)
  let lo = Math.min(...vals, ...marks.map((m) => m.value))
  let hi = Math.max(...vals, ...marks.map((m) => m.value))
  if (!vals.length) (lo = log ? 1e-4 : 0), (hi = 1)
  let yTicks
  if (log) {
    lo = Math.floor(Math.log10(lo) - 1e-9)
    hi = Math.max(Math.ceil(Math.log10(hi)), lo + 1)
    yTicks = Array.from({ length: hi - lo + 1 }, (_, i) => lo + i).filter((_, i) => hi - lo <= 6 || i % 2 === 0)
  } else {
    const pad = 0.12 * (hi - lo) || Math.abs(hi) * 0.1 || 1
    lo -= pad
    hi += pad
    yTicks = ticks(lo, hi, 5)
  }
  const x0 = x[0] ?? 0
  const x1 = Math.max(x[n - 1] ?? 1, x0 + (xLabel ? 1e-6 : 1))
  const X = (v) => PAD.l + ((v - x0) / (x1 - x0)) * iw
  const Y = (v) => PAD.t + (1 - ((log ? Math.log10(v) : v) - lo) / (hi - lo)) * ih
  const path = (v) => {
    let d = ''
    let pen = false
    v.forEach((y, i) => {
      if (!ok(y)) return (pen = false)
      d += `${pen ? 'L' : 'M'}${X(x[i]).toFixed(1)} ${Y(y).toFixed(1)}`
      pen = true
    })
    return d
  }
  const i = at == null || !n ? null : Math.min(at, n - 1)
  const move = (e) => {
    if (!n) return
    const r = box.current.getBoundingClientRect()
    const v = x0 + ((e.clientX - r.left - PAD.l) / iw) * (x1 - x0)
    let best = 0
    for (let k = 1; k < n; k++) if (Math.abs(x[k] - v) < Math.abs(x[best] - v)) best = k
    setAt(best)
  }
  const key = (e) => {
    const d = { ArrowLeft: -1, ArrowRight: 1 }[e.key]
    if (!d || !n) return
    e.preventDefault()
    setAt(Math.max(0, Math.min(n - 1, (i ?? n - 1) + d)))
  }
  const show = (v) => (ok(v) ? (log ? v.toExponential(1).replace('.', ',') : fmt(v)) : '–')
  const left = i != null && X(x[i]) > w / 2

  return (
    <figure className="flow-chart">
      <figcaption>
        <b>{title}</b>
        {unit && <span className="muted"> [{unit}]</span>}
        <span className="spacer" />
        {children}
      </figcaption>
      {series.length > 1 && (
        <div className="flow-legend">
          {series.map((s) => (
            <span key={s.key}>
              <i style={{ background: s.color }} />
              {s.label}
            </span>
          ))}
        </div>
      )}
      <div ref={box} className="flow-plot" style={{ height }} tabIndex={0} role="group" aria-label={`${title}, Werte mit den Pfeiltasten ablesen`} onPointerMove={move} onPointerLeave={() => setAt(null)} onKeyDown={key} onBlur={() => setAt(null)}>
        <svg width={w} height={height} aria-hidden="true">
          <clipPath id={clip}>
            <rect x={PAD.l} y={PAD.t - 1} width={iw} height={ih + 2} />
          </clipPath>
          {yTicks.map((t) => {
            const y = PAD.t + (1 - (t - lo) / (hi - lo)) * ih
            return (
              <g key={t}>
                <line className="grid" x1={PAD.l} x2={w - PAD.r} y1={y} y2={y} />
                <text x={PAD.l - 8} y={y + 3.5} textAnchor="end">
                  {log ? power(t) : fmt(Number(t.toPrecision(10)))}
                </text>
              </g>
            )
          })}
          {n > 1 &&
            ticks(x0, x1, Math.max(3, Math.floor(iw / 90)))
              .filter((t) => xLabel || Number.isInteger(t))
              .map((t) => (
                <text key={t} x={X(t)} y={PAD.t + ih + 17} textAnchor="middle">
                  {fmt(Number(t.toPrecision(10)))}
                </text>
              ))}
          <text x={PAD.l + iw / 2} y={height - 5} textAnchor="middle">
            {xLabel ?? 'Iteration'}
          </text>
          {marks.map((m) => (
            <g key={m.label}>
              <line className="mark" x1={PAD.l} x2={w - PAD.r} y1={Y(m.value)} y2={Y(m.value)} />
              <text className="mark-text" x={PAD.l + 6} y={Y(m.value) - 4}>
                {m.label}
              </text>
            </g>
          ))}
          <g clipPath={`url(#${clip})`}>
            {series.map((s) => (
              <path key={s.key} d={path(s.values)} fill="none" stroke={s.color} strokeWidth="2" strokeLinejoin="round" strokeLinecap="round" />
            ))}
          </g>
          {i != null && (
            <>
              <line className="cross" x1={X(x[i])} x2={X(x[i])} y1={PAD.t} y2={PAD.t + ih} />
              {series.map((s) => ok(s.values[i]) && Y(s.values[i]) >= PAD.t && Y(s.values[i]) <= PAD.t + ih && <circle key={s.key} cx={X(x[i])} cy={Y(s.values[i])} r="4" fill={s.color} className="ring" />)}
            </>
          )}
        </svg>
        {i != null && (
          <div className="flow-tip" style={left ? { right: w - X(x[i]) + 10 } : { left: X(x[i]) + 10 }}>
            <small>{xLabel ? `${fmt(x[i])} mm` : `Iteration ${x[i]}`}</small>
            {series.map((s) => (
              <span key={s.key}>
                <i style={{ background: s.color }} />
                <b>{show(s.values[i])}</b> {s.label}
              </span>
            ))}
          </div>
        )}
        {!n && <div className="flow-empty">Die Kurven erscheinen, sobald der Löser rechnet.</div>}
      </div>
    </figure>
  )
}
