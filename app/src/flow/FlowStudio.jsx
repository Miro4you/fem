// Reiter „Strömung“: Geometrie → Medium → Ränder → Netz → Rechnen
import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { Check, ChevronDown, ChevronRight, Loader2, MousePointerClick, Plus, RefreshCw, Trash2, TriangleAlert } from 'lucide-react'
import * as api from '../api.js'
import Viewport from '../components/Viewport.jsx'
import { fmt } from '../format.js'
import { remapSurfaces } from '../remap.js'
import { IcCloud, IcFileUp, IcFolder, IcPlay } from '../ui/icons.jsx'
import { FLOW_MODES, FLUIDS, KINDS, cellsText, fromCase, missing, newBound, newForm, toCase, toggleSurface, volumeText } from './case.js'
import FlowRuns from './FlowRuns.jsx'

export const newFlow = () => ({ path: null, name: null, origin: null, geo: null, form: newForm() })

const stem = (p) => p.split(/[\\/]/).pop().replace(/\.(step|stp)$/i, '')

function Num({ label, unit, value, onChange, placeholder, title }) {
  return (
    <label className="field" title={title}>
      <span>{label}</span>
      <div className="input-unit">
        <input value={value} inputMode="decimal" placeholder={placeholder} onChange={(e) => onChange(e.target.value)} />
        {unit && <em>{unit}</em>}
      </div>
    </label>
  )
}

function More({ label, children }) {
  const [open, setOpen] = useState(false)
  return (
    <div className="more">
      <button className="more-head" aria-expanded={open} onClick={() => setOpen(!open)}>
        {open ? <ChevronDown size={14} /> : <ChevronRight size={14} />} {label}
      </button>
      {open && <div className="more-body">{children}</div>}
    </div>
  )
}

function Section({ n, title, done, children }) {
  return (
    <section className="section">
      <h2>
        <span className={'step' + (done ? ' done' : '')}>{done ? <Check size={12} /> : n}</span> {title}
      </h2>
      {children}
    </section>
  )
}

/// flow/setFlow liegen in App.jsx, damit die Eingaben beim Wechsel des Reiters bleiben.
/// incoming: { path, name, source, origin } – Teil aus Onshape oder dem CAD; project: Inhalt einer .cfd.json.
/// Beide meldet onTaken ab, sonst würden sie bei jeder Rückkehr in den Reiter wieder geladen.
export default function FlowStudio({ flow, setFlow, nav, look, gmsh, incoming, project, onTaken, currentStep, onOnshape, onSave, onError, onNotice }) {
  const { geo, form } = flow
  const [tab, setTab] = useState('model')
  const [busy, setBusy] = useState(null)
  const [active, setActive] = useState(null)
  const [check, setCheck] = useState({ view: null, error: null })
  const [status, setStatus] = useState(null)
  const [jobs, setJobs] = useState([])
  const [sel, setSel] = useState(null)
  const flowRef = useRef(flow)
  flowRef.current = flow
  const set = (patch) => setFlow((f) => ({ ...f, form: { ...f.form, ...patch } }))
  const setBound = (id, patch) => setFlow((f) => ({ ...f, form: { ...f.form, bounds: f.form.bounds.map((b) => (b.id === id ? { ...b, ...patch } : b)) } }))

  // --- Geometrie ---------------------------------------------------------------------------------
  /// form gegeben: Einstellungen gehören zu genau dieser Geometrie. Sonst bleiben die Ränder erhalten, soweit sich
  /// ihre Flächen im neuen Teil wiederfinden.
  async function load(path, { name = stem(path), origin = null, newFormFor = null } = {}) {
    setBusy('Geometrie lesen …')
    setActive(null)
    try {
      const g = await api.flowOpen(path)
      const old = flowRef.current
      let f = newFormFor
      if (!f) {
        f = old.form
        if (old.geo) {
          const map = remapSurfaces(old.geo.surfaces, g.surfaces)
          const bounds = f.bounds.map((b) => ({ ...b, surfaces: b.surfaces.map((t) => map.get(t)).filter((t) => t != null) }))
          const lost = bounds.filter((b, i) => b.surfaces.length < f.bounds[i].surfaces.length).map((b) => b.name)
          if (lost.length) onNotice(`Neue Geometrie: Flächen von ${lost.join(', ')} bitte neu anklicken`)
          f = { ...f, bounds }
        }
      }
      setFlow({ path, name, origin, geo: g, form: f })
      setTab('model')
    } catch (e) {
      onError(String(e))
    } finally {
      setBusy(null)
    }
  }
  const pick = async () => {
    try {
      const p = await api.pickStep()
      if (p) await load(p)
    } catch (e) {
      onError(String(e))
    }
  }
  useEffect(() => {
    if (!incoming) return
    onTaken()
    load(incoming.path, { name: incoming.name, origin: incoming.origin ?? null })
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [incoming])

  // --- Projekt ------------------------------------------------------------------------------------
  useEffect(() => {
    if (!project) return
    onTaken()
    const d = project
    ;(async () => {
      const path = api.isDesktop ? await api.flowStoreStep(d.name, d.stepData) : d.step
      await load(path, { name: d.name, origin: d.origin ?? null, newFormFor: { ...newForm(), ...d.form } })
    })().catch((e) => onError(String(e)))
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [project])

  // --- Prüfen: bei jeder Eingabe ----------------------------------------------------------------------
  const todo = useMemo(() => missing(form), [form])
  const kase = useMemo(() => toCase(form), [form])
  const ready = !!geo && !geo.problem && !todo.length
  useEffect(() => {
    if (!ready) return setCheck({ view: null, error: null })
    let stop = false
    const t = setTimeout(() => {
      api
        .flowCheck(flow.path, kase)
        .then((view) => !stop && setCheck({ view, error: null }))
        .catch((e) => !stop && setCheck({ view: null, error: String(e).replace(/^Error: /, '') }))
    }, 250)
    return () => {
      stop = true
      clearTimeout(t)
    }
  }, [ready, kase, flow.path])
  const v = check.view

  // --- Aufträge -------------------------------------------------------------------------------------
  const findFoam = useCallback(() => {
    setStatus(null)
    api.flowStatus().then(setStatus).catch((e) => setStatus({ foam: null, error: String(e), cores: 1 }))
  }, [])
  useEffect(findFoam, [findFoam])
  const reload = useCallback(async () => setJobs(await api.flowJobs()), [])
  const working = jobs.some((j) => j.state === 'running' || j.state === 'waiting')
  useEffect(() => {
    let stop = false
    let t = null
    const tick = async () => {
      await reload().catch(() => {}) // Verbindung kurz weg: beim nächsten Mal wieder
      if (!stop) t = setTimeout(tick, working ? 1000 : 5000)
    }
    tick()
    return () => {
      stop = true
      clearTimeout(t)
    }
  }, [reload, working])
  async function start(kind) {
    setBusy('Auftrag anlegen …')
    try {
      const id = await api.flowStart(flow.path, kase, flow.name, kind)
      await reload()
      setSel(id)
      setTab('runs')
    } catch (e) {
      onError(String(e))
    } finally {
      setBusy(null)
    }
  }
  const reuse = (d) => load(d.dir.replace(/[\\/]$/, '') + '/geometrie.step', { name: d.name, newFormFor: fromCase(d.case) })

  // --- 3D ---------------------------------------------------------------------------------------------
  const info = useMemo(() => new Map((geo?.surfaces ?? []).map((s) => [s.tag, s])), [geo])
  const tint = useCallback(
    (tag) => {
      const b = form.bounds.find((x) => x.surfaces.includes(tag))
      return b ? (b.id === active ? KINDS[b.kind].color : KINDS[b.kind].pale) : null
    },
    [form.bounds, active],
  )
  const arrows = useMemo(() => {
    if (!geo) return []
    const [lo, hi] = geo.bbox
    const L = 0.13 * Math.hypot(hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2])
    return form.bounds.flatMap((b) =>
      b.kind === 'symmetry'
        ? []
        : b.surfaces.map((t) => info.get(t)).filter((s) => s?.normal).map((s) => {
            // Normale zeigt nach außen; beide Pfeile liegen außerhalb des Raums
            const s_ = b.kind === 'inlet' ? -1 : 1
            return { dir: s.normal.map((x) => s_ * x), tip: s.center.map((x, k) => x + (b.kind === 'inlet' ? 0 : L * s.normal[k])), length: L, color: KINDS[b.kind].color }
          }),
    )
  }, [geo, form.bounds, info])
  const activeBound = form.bounds.find((b) => b.id === active)
  const addBound = (kind) => {
    const b = newBound(kind, form.bounds)
    set({ bounds: [...form.bounds, b] })
    setActive(b.id)
    setTab('model')
  }

  const short = v && v.memory_free != null && v.memory > 0.8 * v.memory_free
  const studyShort = v && v.memory_free != null && v.study_memory > 0.8 * v.memory_free
  const canRun = ready && !!v && !!status?.foam && !busy
  const sound = v?.setup.fluid.sound_speed
  const inlets = v?.setup.boundaries.filter((b) => b.kind.type === 'inlet') ?? []
  const narrow = Math.min(...(v?.setup.boundaries.filter((b) => ['inlet', 'outlet'].includes(b.kind.type)).map((b) => b.d_h) ?? []))
  const fast = sound && inlets.some((b) => b.kind.velocity > 0.3 * sound)

  return (
    <>
      <aside className="sidebar flow-side">
        <Section n={1} title="Durchströmter Raum" done={!!geo && !geo.problem}>
          {geo ? (
            <div className="stat">
              <span>{flow.name}</span>
              <strong>{volumeText(geo.volume)}</strong>
            </div>
          ) : (
            <p className="hint">Gebraucht wird der Raum, durch den das Medium fließt, als ein Körper. Nicht das Bauteil drumherum.</p>
          )}
          {geo?.problem && <p className="error-text">{geo.problem}</p>}
          <div className="row wrap">
            <button className="btn" onClick={onOnshape} disabled={gmsh === null || !!busy}>
              <IcCloud size={15} /> Onshape
            </button>
            <button className="btn" onClick={pick} disabled={gmsh === null || !!busy}>
              <IcFileUp size={15} /> STEP
            </button>
            {geo && flow.origin?.includes('/documents/') && (
              <button className="btn icon" title="Neuen Stand aus Onshape holen, Ränder bleiben" aria-label="Neuen Stand aus Onshape holen" disabled={!!busy} onClick={() => api.onshapeImport(flow.origin).catch((e) => onError(String(e)))}>
                <RefreshCw size={14} />
              </button>
            )}
          </div>
          {!geo && currentStep && (
            <button className="link" onClick={() => load(currentStep)}>
              Geöffnetes Teil „{stem(currentStep)}“ verwenden
            </button>
          )}
          {gmsh === null && <p className="error-text">Gmsh wurde nicht gefunden, ohne Gmsh lassen sich keine STEP-Dateien lesen.</p>}
        </Section>

        <Section n={2} title="Medium" done>
          <select aria-label="Medium" value={form.fluid} onChange={(e) => set({ fluid: e.target.value })}>
            {Object.entries(FLUIDS).map(([k, l]) => (
              <option key={k} value={k}>
                {l}
              </option>
            ))}
            <option value="eigenes">Eigenes Medium …</option>
          </select>
          {form.fluid === 'eigenes' && (
            <div className="grid2">
              <Num label="Dichte" unit="kg/m³" value={form.density} onChange={(x) => set({ density: x })} />
              <Num label="Dynamische Zähigkeit" unit="Pa·s" value={form.viscosity} onChange={(x) => set({ viscosity: x })} />
            </div>
          )}
        </Section>

        <Section n={3} title="Ränder" done={!!geo && !todo.some((t) => !t.startsWith('Netz') && !t.startsWith('Medium'))}>
          {form.bounds.map((b) => (
            <div key={b.id} className={'item' + (b.id === active ? ' flow-on' : '')} style={{ '--c': KINDS[b.kind].color }}>
              <div className="item-head">
                <span className="swatch" style={{ background: KINDS[b.kind].color }} title={KINDS[b.kind].label} />
                <input aria-label="Name" value={b.name} onChange={(e) => setBound(b.id, { name: e.target.value })} />
                <button className="icon-btn" title="Entfernen" aria-label={`${b.name} entfernen`} onClick={() => (set({ bounds: form.bounds.filter((x) => x.id !== b.id) }), active === b.id && setActive(null))}>
                  <Trash2 size={14} />
                </button>
              </div>
              <button className={'btn pick' + (b.id === active ? ' on' : '')} disabled={!geo} onClick={() => (setActive(b.id === active ? null : b.id), setTab('model'))}>
                <MousePointerClick size={14} /> {b.id === active ? 'Im Bild anklicken …' : 'Flächen wählen'}
                <span className="count">{b.surfaces.length === 0 ? 'keine' : b.surfaces.length === 1 ? '1 Fläche' : `${b.surfaces.length} Flächen`}</span>
              </button>
              {b.kind === 'inlet' && (
                <>
                  <div className="grid2">
                    <label className="field">
                      <span>Angabe</span>
                      <select value={b.mode} onChange={(e) => setBound(b.id, { mode: e.target.value })}>
                        {Object.entries(FLOW_MODES).map(([k, [l]]) => (
                          <option key={k} value={k}>
                            {l}
                          </option>
                        ))}
                      </select>
                    </label>
                    <Num label="Wert" unit={FLOW_MODES[b.mode][1]} value={b.value} onChange={(x) => setBound(b.id, { value: x })} />
                  </div>
                  <More label="Turbulenz am Einlass">
                    <div className="grid2">
                      <Num label="Turbulenzgrad" unit="%" value={b.intensity} onChange={(x) => setBound(b.id, { intensity: x })} title="1 % ruhige Anströmung, 5 % üblich in Kanälen, 10 % hinter einem Ventilator" />
                      <Num label="Längenmaß" unit="mm" value={b.length} placeholder="automatisch" onChange={(x) => setBound(b.id, { length: x })} title="Größe der Wirbel. Leer: 7 % des hydraulischen Durchmessers" />
                    </div>
                  </More>
                </>
              )}
              {b.kind === 'outlet' && <Num label="Statischer Druck gegenüber der Umgebung" unit="Pa" value={b.pressure} onChange={(x) => setBound(b.id, { pressure: x })} />}
            </div>
          ))}
          <div className="row wrap">
            {Object.entries(KINDS).map(([k, x]) => (
              <button key={k} className="btn add" disabled={!geo} onClick={() => addBound(k)}>
                <Plus size={12} /> {x.label}
              </button>
            ))}
          </div>
          <p className="hint">Alle übrigen Flächen sind Wand.</p>
        </Section>

        <Section n={4} title="Modell und Netz" done={!!v}>
          <label className="field">
            <span>Strömungsart</span>
            <select value={form.turbulence} onChange={(e) => set({ turbulence: e.target.value })}>
              <option value="auto">Automatisch{v && form.turbulence === 'auto' ? `: ${v.setup.turbulent ? 'turbulent' : 'laminar'}` : ' nach Reynolds-Zahl'}</option>
              <option value="laminar">Laminar</option>
              <option value="komegasst">Turbulent (k-ω-SST)</option>
            </select>
          </label>
          <Num label="Zellgröße" unit="mm" value={form.size} placeholder={v && !form.size.trim() ? `automatisch: ${fmt(v.setup.size)}` : 'automatisch'} onChange={(x) => set({ size: x })} />
          {v && !form.size.trim() && narrow / v.setup.size < 9.9 && <p className="hint">Gröber gewählt als üblich, sonst würden es sehr viele Zellen. Die Netzstudie zeigt, ob das reicht.</p>}
          <label className="check">
            <input type="checkbox" checked={form.layers} onChange={(e) => set({ layers: e.target.checked })} /> Dünne Zellschichten an der Wand
          </label>
          <More label="Wand und Löser">
            {form.layers && <Num label="Ziel für y⁺" value={form.yPlus} onChange={(x) => set({ yPlus: x })} title="Abstand der ersten Zelle von der Wand. 30 bis 100 passt für Druckverluste" />}
            <label className="field">
              <span>Zellen an der Wand verfeinern</span>
              <select value={form.wallLevel} onChange={(e) => set({ wallLevel: Number(e.target.value) })}>
                {['nicht', '1 × halbieren', '2 × halbieren', '3 × halbieren'].map((l, i) => (
                  <option key={i} value={i}>
                    {l}
                  </option>
                ))}
              </select>
            </label>
            <div className="grid2">
              <Num label="Höchstens Iterationen" value={form.iterations} onChange={(x) => set({ iterations: x })} />
              <label className="field">
                <span>Rechenkerne</span>
                <select value={form.cores} onChange={(e) => set({ cores: Number(e.target.value) })}>
                  <option value={0}>automatisch</option>
                  {Array.from({ length: status?.cores ?? 1 }, (_, i) => (
                    <option key={i + 1} value={i + 1}>
                      {i + 1}
                    </option>
                  ))}
                </select>
              </label>
            </div>
          </More>
          {v && (
            <div className="card">
              <div className="stat">
                <span>Reynolds-Zahl</span>
                <strong>{Math.round(v.setup.reynolds).toLocaleString('de-DE')}</strong>
              </div>
              {inlets.map((b) => (
                <div className="stat" key={b.patch}>
                  <span>{b.label}</span>
                  <strong>
                    {fmt(b.kind.velocity)} m/s · {fmt(b.kind.velocity * b.area * 3.6e-3)} m³/h
                  </strong>
                </div>
              ))}
              <div className="stat">
                <span>Zellen, geschätzt</span>
                <strong>{cellsText(v.cells)}</strong>
              </div>
              <div className="stat">
                <span>Arbeitsspeicher, geschätzt</span>
                <strong>
                  {fmt(Number(v.memory.toPrecision(2)))} GB{v.memory_free != null ? ` von ${Math.round(v.memory_free)} GB frei` : ''}
                </strong>
              </div>
            </div>
          )}
          {fast && (
            <div className="notice warn">
              <TriangleAlert size={16} /> Über Mach 0,3 ändert sich die Dichte merklich. Dafür gilt das Verfahren hier nicht.
            </div>
          )}
          {short && (
            <div className="notice warn">
              <TriangleAlert size={16} /> Das wird im Arbeitsspeicher knapp. Zellgröße erhöhen.
            </div>
          )}
        </Section>

        <Section n={5} title="Rechnen">
          {geo && todo.length > 0 && (
            <ul className="todo">
              {todo.map((t) => (
                <li key={t}>{t}</li>
              ))}
            </ul>
          )}
          {check.error && <p className="error-text">{check.error}</p>}
          {status && !status.foam && (
            <div className="notice warn">
              <TriangleAlert size={16} />
              <div>
                <b>OpenFOAM fehlt auf dem rechnenden Rechner.</b>
                <div className="flow-foam-error">{status.error}</div>
                <button className="link" onClick={findFoam}>
                  Erneut suchen
                </button>
              </div>
            </div>
          )}
          <button className={'btn wide big run ' + (canRun ? 'go' : 'wait')} disabled={!canRun} onClick={() => start('single')}>
            <IcPlay size={13} /> Rechnen
          </button>
          <button className="btn wide" disabled={!canRun || studyShort} onClick={() => start('study')} title={studyShort ? 'Für das feinste Netz reicht der Arbeitsspeicher nicht' : 'Dieselbe Rechnung auf drei Netzen. Zeigt, wie stark das Ergebnis noch vom Netz abhängt'}>
            Netzstudie{v ? ` (bis ${cellsText(v.study_cells)} Zellen)` : ''}
          </button>
          {status?.foam && <p className="hint">OpenFOAM {status.foam}</p>}
          <button className="btn wide" disabled={!geo} onClick={onSave}>
            <IcFolder size={15} /> Projekt speichern
          </button>
        </Section>
      </aside>

      <section className="stage flow-stage">
        <div className="flow-tabs segmented" role="tablist">
          <button role="tab" aria-selected={tab === 'model'} className={tab === 'model' ? 'on' : ''} onClick={() => setTab('model')}>
            Modell
          </button>
          <button role="tab" aria-selected={tab === 'runs'} className={tab === 'runs' ? 'on' : ''} onClick={() => setTab('runs')}>
            Rechnungen{jobs.length ? ` (${jobs.length})` : ''}
            {jobs.some((j) => j.state === 'running') && <Loader2 size={12} className="spin" />}
          </button>
        </div>
        {/* bleibt unter den Rechnungen bestehen, damit der Blickwinkel erhalten bleibt */}
        <Viewport mesh={geo} mode="setup" surfaceTint={tint} pickable={!!activeBound} onPick={(tag) => activeBound && set({ bounds: toggleSurface(form.bounds, active, tag) })} arrows={arrows} planeNormal={(t) => info.get(t)?.normal ?? null} nav={nav} look={look} />
        {!geo && tab === 'model' && !busy && (
          <div className="empty">
            <h2>Was wird durchströmt?</h2>
            <p>Links den durchströmten Raum aus Onshape oder als STEP-Datei holen, dann Ein- und Auslass im Bild anklicken.</p>
          </div>
        )}
        {activeBound && tab === 'model' && (
          <div className="pick-hint flow-pick">
            <MousePointerClick size={15} />
            Flächen für „{activeBound.name}“ anklicken
            <button className="btn small primary" onClick={() => setActive(null)}>
              <Check size={14} /> Fertig
            </button>
          </div>
        )}
        {tab === 'runs' && <FlowRuns nav={nav} jobs={jobs} sel={sel} onSelect={setSel} onReuse={reuse} onError={onError} reload={reload} />}
        {busy && (
          <div className="busy">
            <Loader2 size={22} className="spin" /> {busy}
          </div>
        )}
      </section>
    </>
  )
}
