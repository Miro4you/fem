// Strömungsfeld einer Rechnung ansehen, auf Wunsch neben einer zweiten mit gleicher Skala und gleichem Blick
import { useEffect, useMemo, useRef, useState } from 'react'
import { Download, Loader2, Spline, X } from 'lucide-react'
import * as api from '../api.js'
import { fmt } from '../format.js'
import { volumeText } from './case.js'
import { cssSmooth } from '../colormap.js'
import FieldPane from './FieldPane.jsx'
import LineChart from './LineChart.jsx'
import { AXES, QUANTITIES, autoRange, fixedRange, inside, jointBox, thinAxis } from './field.js'

const COLORS = ['var(--flow-1)', 'var(--flow-2)']
const GRADIENT = `linear-gradient(to top, ${Array.from({ length: 13 }, (_, i) => cssSmooth(i / 12)).join(', ')})`
const LINES = 60

/// Ausschnitt laden; bis die neue Antwort da ist, bleibt die alte stehen
function useLook(id, query, onError) {
  const [d, setD] = useState(null)
  const key = id && query ? JSON.stringify([id, query]) : null
  useEffect(() => {
    if (!key) return setD(null)
    let stop = false
    const [i, q] = JSON.parse(key)
    const t = setTimeout(async () => {
      try {
        const r = await api.flowField(i, q)
        if (!stop) setD({ ...r, id: i, query: q })
      } catch (e) {
        if (!stop) onError(String(e))
      }
    }, 20)
    return () => {
      stop = true
      clearTimeout(t)
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [key])
  // Daten einer anderen Rechnung nie zeigen
  return d && key && d.id === id ? d : null
}

function useRun(id, show, onError) {
  const info = useLook(id, { what: 'info' }, onError)
  return {
    info,
    slice: useLook(id, show.slice, onError),
    wall: useLook(id, (show.wall || info?.tunnel) && { what: 'wall' }, onError),
    backflow: useLook(id, show.back && { what: 'backflow' }, onError),
    lines: useLook(id, show.lines && { what: 'lines', from: 'inlet', count: LINES }, onError),
    swirl: useLook(id, show.lines && show.back && { what: 'lines', from: 'backflow', count: LINES / 2 }, onError),
    sample: useLook(id, show.sample, onError),
  }
}

const joined = (a, b) => {
  if (!a || !b?.speed.length) return a
  const n = a.speed.length
  return { start: [...a.start.slice(0, -1), ...b.start.map((i) => i + n)], positions: [...a.positions, ...b.positions], speed: [...a.speed, ...b.speed] }
}

export default function FieldView({ job, jobs, nav, onError }) {
  const [quantity, setQuantity] = useState('u')
  const [fixed, setFixed] = useState(null)
  const [on, setOn] = useState({ slice: true, wall: false, lines: false, back: false })
  const [axis, setAxis] = useState(null)
  const [offsets, setOffsets] = useState({})
  const [line, setLine] = useState([])
  const [picking, setPicking] = useState(false)
  const [otherId, setOther] = useState('')
  const [hover, setHover] = useState(null)
  const link = useRef(null)
  link.current ??= new Set()

  const others = jobs.filter((j) => j.id !== job.id && j.state === 'done')
  const other = others.find((j) => j.id === otherId)
  const ax = axis ?? null
  const offset = offsets[ax]
  const show = {
    ...on,
    slice: on.slice && ax != null && offset != null && { what: 'slice', normal: [0, 1, 2].map((k) => +(k === ax)), offset },
    sample: line.length === 2 && { what: 'sample', a: line[0], b: line[1] },
  }
  const a = useRun(job.id, show, onError)
  const b = useRun(other?.id, show, onError)
  const infos = [a.info, other && b.info]
  const box = useMemo(() => jointBox([a.info, other && b.info]), [a.info, b.info, other])
  // Schnitt zu Beginn durch die Mitte des Raums oder des umströmten Teils
  useEffect(() => {
    if (!box) return
    const t = a.info?.tunnel
    setAxis((x) => x ?? t?.axis ?? thinAxis(box))
    setOffsets((o) => Object.fromEntries([0, 1, 2].map((k) => [k, o[k] ?? Number((t?.center[k] ?? (box[0][k] + box[1][k]) / 2).toPrecision(5))])))
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [box])

  const surface = on.slice || on.wall
  // ohne farbige Fläche zeigen die Farben die Geschwindigkeit der Stromlinien
  const q = surface ? (a.info && !a.info.ranges[quantity] ? 'u' : quantity) : 'u'
  const auto = autoRange(infos, q)
  const range = (fixed && fixedRange(...fixed)) || auto
  const { label, unit } = QUANTITIES[q]
  const toggle = (k) => setOn({ ...on, [k]: !on[k] })
  const pick = (p) => {
    const next = line.length === 1 ? [line[0], p] : [p]
    setLine(next)
    if (next.length === 2) setPicking(false)
  }
  const startPick = () => {
    setLine([])
    setPicking(!picking)
    if (!surface) setOn({ ...on, slice: true })
  }
  const runs = [[job, a], ...(other ? [[other, b]] : [])]
  const linesA = useMemo(() => joined(a.lines, a.swirl), [a.lines, a.swirl])
  const linesB = useMemo(() => joined(b.lines, b.swirl), [b.lines, b.swirl])
  const part = useMemo(() => inside([a.sample, other && b.sample]), [a.sample, b.sample, other])
  const cut = (v) => v.slice(part.from, part.to + 1)
  // gezeichnet wird nur das Stück im Raum
  const drawn = useMemo(() => {
    if (line.length < 2 || !part) return line
    const at = (i) => line[0].map((v, k) => v + ((line[1][k] - v) * i) / (a.sample ?? b.sample).x.length)
    return [at(part.from), at(part.to + 1)]
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [line, part])
  const csv = () => {
    const cols = [['Weg_mm', part.x], ...runs.flatMap(([j, r]) => Object.entries(r.sample?.values ?? {}).map(([k, v]) => [`${QUANTITIES[k].label}_${QUANTITIES[k].unit}${other ? ' ' + j.name : ''}`, cut(v)]))]
    const rows = [cols.map((c) => c[0]).join(';'), ...part.x.map((_, i) => cols.map((c) => String(c[1][i] ?? '').replace('.', ',')).join(';'))]
    api.saveBlob(new Blob([rows.join('\n')], { type: 'text/csv' }), job.name + '_linie.csv', 'CSV', 'csv').catch((e) => onError(String(e)))
  }

  if (!a.info)
    return (
      <div className="flow-field-wait">
        <Loader2 size={18} className="spin" /> Strömungsfeld lesen …
      </div>
    )
  return (
    <div className="flow-field">
      <div className="flow-field-bar">
        <select aria-label="Größe" value={q} disabled={!surface} onChange={(e) => (setQuantity(e.target.value), setFixed(null))}>
          {Object.entries(QUANTITIES)
            .filter(([k]) => a.info.ranges[k])
            .map(([k, v]) => (
              <option key={k} value={k}>
                {v.label}
              </option>
            ))}
        </select>
        <div className="segmented small" role="group" aria-label="Skala">
          <button className={fixed ? '' : 'on'} onClick={() => setFixed(null)} title="Kleinster bis größter Wert, ohne einzelne Ausreißer">
            Skala automatisch
          </button>
          <button className={fixed ? 'on' : ''} onClick={() => setFixed(fixed ?? auto.map((v) => String(Number(v.toPrecision(3))).replace('.', ',')))}>
            fest
          </button>
        </div>
        {fixed && (
          <span className={'flow-range' + (fixedRange(...fixed) ? '' : ' bad')}>
            <input aria-label="Skala von" value={fixed[0]} onChange={(e) => setFixed([e.target.value, fixed[1]])} />
            bis
            <input aria-label="Skala bis" value={fixed[1]} onChange={(e) => setFixed([fixed[0], e.target.value])} />
            {unit}
          </span>
        )}
        <span className="flow-group">
          <label className="check">
            <input type="checkbox" checked={on.slice} onChange={() => toggle('slice')} /> Schnitt
          </label>
          {on.slice && ax != null && (
            <>
              <div className="segmented small" role="group" aria-label="Schnitt quer zu">
                {AXES.map((n, k) => (
                  <button key={n} className={k === ax ? 'on' : ''} title={`Ebene quer zur ${n}-Achse`} onClick={() => setAxis(k)}>
                    {n}
                  </button>
                ))}
              </div>
              <input type="range" aria-label="Lage des Schnitts" min={box[0][ax]} max={box[1][ax]} step={(box[1][ax] - box[0][ax]) / 200} value={offset ?? 0} onChange={(e) => setOffsets({ ...offsets, [ax]: Number(Number(e.target.value).toPrecision(5)) })} />
              <span className="flow-offset">{fmt(offset)} mm</span>
            </>
          )}
        </span>
        <label className="check">
          <input type="checkbox" checked={on.wall} onChange={() => toggle('wall')} /> Wand
        </label>
        <label className="check">
          <input type="checkbox" checked={on.lines} onChange={() => toggle('lines')} /> Stromlinien
        </label>
        <label className="check" title="Wo es gegen die Richtung vom Einlass zum Auslass strömt">
          <input type="checkbox" checked={on.back} onChange={() => toggle('back')} /> Rückströmgebiet
        </label>
        <button className={'btn small' + (picking ? ' primary' : '')} onClick={startPick} title="Verlauf aller Werte entlang einer Linie">
          <Spline size={14} /> Linie
        </button>
        {others.length > 0 && (
          <select aria-label="Vergleichen mit" value={other ? otherId : ''} onChange={(e) => setOther(e.target.value)}>
            <option value="">Vergleichen mit …</option>
            {others.map((j) => (
              <option key={j.id} value={j.id}>
                {j.name} · {new Date(j.created * 1000).toLocaleString('de-DE', { day: '2-digit', month: '2-digit', hour: '2-digit', minute: '2-digit' })}
              </option>
            ))}
          </select>
        )}
      </div>
      <div className="flow-panes">
        {runs.map(([j, r], i) => (
          <FieldPane
            key={i}
            title={other ? j.name : null}
            swatch={COLORS[i]}
            box={box}
            edges={r.info?.edges}
            slice={r.slice}
            wall={r.wall}
            paint={on.wall}
            crop={!!r.info?.tunnel}
            backflow={r.backflow}
            lines={i ? linesB : linesA}
            quantity={q}
            range={range}
            line={drawn}
            picking={picking}
            onPick={pick}
            hover={hover}
            onHover={setHover}
            link={link.current}
            nav={nav}
          >
            {(tip) => (
              <>
                {i === 0 && (surface || on.lines) && <Legend label={label} unit={unit} range={range} />}
                {on.back && r.info && <BackNote info={r.info} />}
                {tip && <Tip tip={tip} quantity={q} />}
              </>
            )}
          </FieldPane>
        ))}
        {picking && <div className="pick-hint flow-pick-line">{line.length ? 'Ende der Linie anklicken' : 'Anfang der Linie auf der farbigen Fläche anklicken'}</div>}
      </div>
      {line.length === 2 && part && (
        <div className="flow-line">
          <LineChart
            title={`${label} entlang der Linie`}
            unit={unit}
            height={190}
            x={part.x}
            xLabel="Weg [mm]"
            series={runs.filter(([, r]) => r.sample).map(([j, r]) => ({ key: j.id, label: other ? j.name : label, color: COLORS[r === a ? 0 : 1], values: cut(r.sample.values[q] ?? []).map((v) => v ?? NaN) }))}
          >
            <button className="link" onClick={csv}>
              <Download size={12} /> Werte als CSV
            </button>
            <button className="btn icon small" title="Linie entfernen" aria-label="Linie entfernen" onClick={() => setLine([])}>
              <X size={14} />
            </button>
          </LineChart>
        </div>
      )}
    </div>
  )
}

function Legend({ label, unit, range: [lo, hi] }) {
  return (
    <div className="flow-scale">
      <b>{label}</b>
      <span className="muted">[{unit}]</span>
      <div>
        <i style={{ background: GRADIENT }} />
        <ol>
          {[4, 3, 2, 1, 0].map((i) => (
            <li key={i}>{fmt(Number((lo + ((hi - lo) * i) / 4).toPrecision(3)))}</li>
          ))}
        </ol>
      </div>
    </div>
  )
}

function BackNote({ info }) {
  return (
    <div className="flow-back">
      <i />
      {info.back_share > 0 ? `Rückströmgebiet: ${info.tunnel ? volumeText(info.back_volume) : fmt(Number((100 * info.back_share).toPrecision(2))) + ' % des Raums'}, bis ${fmt(Number(info.back_speed.toPrecision(2)))} m/s zurück` : 'Kein Rückströmgebiet'}
    </div>
  )
}

function Tip({ tip, quantity }) {
  const rest = Object.keys(QUANTITIES).filter((k) => k !== quantity && tip.values[k] != null)
  return (
    <>
      <span className="flow-dot" style={{ left: tip.x, top: tip.y }} />
      <div className="flow-tip flow-probe" style={{ left: tip.x + 14, top: tip.y + 14 }}>
        <span>
          <b>{fmt(Number(tip.values[quantity].toPrecision(3)))}</b> {QUANTITIES[quantity].unit}
        </span>
        {rest.map((k) => (
          <small key={k}>
            {QUANTITIES[k].label} {fmt(Number(tip.values[k].toPrecision(3)))} {QUANTITIES[k].unit}
          </small>
        ))}
        <small>{tip.point.map((v, k) => `${AXES[k]} ${fmt(Number(v.toFixed(1)))}`).join(' · ')} mm</small>
      </div>
    </>
  )
}
