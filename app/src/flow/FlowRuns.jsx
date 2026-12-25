// Rechnungen: Liste der Aufträge, Verlauf, Ergebnis und Beurteilung
import { useEffect, useState } from 'react'
import { CircleAlert, CircleCheck, Clock, Copy, Download, ExternalLink, Loader2, Pause, Play, RotateCcw, Trash2, TriangleAlert, Weight, X } from 'lucide-react'
import * as api from '../api.js'
import { fmt } from '../format.js'
import { bytesText, duration, german } from './case.js'
import FieldView from './FieldView.jsx'
import LineChart from './LineChart.jsx'

const STATES = {
  waiting: ['wartet', Clock],
  running: ['rechnet', Loader2],
  done: ['fertig', CircleCheck],
  cancelled: ['abgebrochen', X],
  failed: ['fehlgeschlagen', CircleAlert],
  interrupted: ['unterbrochen', Pause],
}
const LEVELS = {
  ok: ['good', CircleCheck, 'Das Ergebnis ist plausibel'],
  hint: ['ok', TriangleAlert, 'Brauchbar, aber die Hinweise unten ansehen'],
  bad: ['bad', CircleAlert, 'Diesem Ergebnis nicht trauen'],
}
// feste Farbe je Größe, unabhängig davon, welche gerade vorkommen
const RESIDUALS = { Ux: ['Ux', 1], Uy: ['Uy', 2], Uz: ['Uz', 3], p: ['p', 4], k: ['k', 5], omega: ['ω', 6] }
const sig = (v, n = 3) => Number(Number(v).toPrecision(n))
const color = (n) => `var(--flow-${n})`

function StateIcon({ job, size = 16 }) {
  const Icon = job.state === 'done' && job.summary ? LEVELS[job.summary.level][1] : STATES[job.state][1]
  const cls = job.state === 'running' ? 'spin' : job.state === 'done' ? 'lv-' + (job.summary?.level ?? 'ok') : job.state === 'failed' ? 'lv-bad' : 'muted'
  return <Icon size={size} className={cls} />
}

export default function FlowRuns({ jobs, sel, onSelect, nav, onReuse, onFem, onError, reload }) {
  const [view, setView] = useState('result')
  const id = jobs.some((j) => j.id === sel) ? sel : jobs[0]?.id
  const job = jobs.find((j) => j.id === id)
  if (!jobs.length)
    return (
      <div className="flow-runs">
        <div className="empty">
          <h2>Noch keine Rechnung</h2>
          <p>Unter „Modell“ Medium und Ränder festlegen, dann links auf „Rechnen“.</p>
        </div>
      </div>
    )
  return (
    <div className="flow-runs">
      <div className="flow-joblist">
        {jobs.map((j) => (
          <button key={j.id} className={'flow-job' + (j.id === id ? ' on' : '')} onClick={() => onSelect(j.id)}>
            <StateIcon job={j} />
            <span className="ti-text">
              <b>{j.name}</b>
              <small>
                {j.kind === 'study' ? 'Netzstudie · ' : ''}
                {j.state === 'done' && j.summary ? (j.summary.drag ? `${fmt(sig(j.summary.drag[0]))} N · cw ${fmt(sig(j.summary.drag[1]))}` : `Δp ${fmt(j.summary.dp_static)} Pa`) : STATES[j.state][0]}
                {' · '}
                {new Date(j.created * 1000).toLocaleString('de-DE', { day: '2-digit', month: '2-digit', hour: '2-digit', minute: '2-digit' })}
              </small>
              {j.state === 'running' && (
                <span className="progress-bar">
                  <div style={{ width: `${Math.round(100 * (j.fraction ?? 0))}%` }} />
                </span>
              )}
            </span>
          </button>
        ))}
      </div>
      {job && <Run key={job.id} job={job} jobs={jobs} nav={nav} view={view} setView={setView} onReuse={onReuse} onFem={onFem} onError={onError} reload={reload} />}
    </div>
  )
}

function Run({ job, jobs, nav, view, setView, onReuse, onFem, onError, reload }) {
  const [d, setD] = useState(null)
  const [confirm, setConfirm] = useState(false)
  const [busy, setBusy] = useState(null)
  const live = job.state === 'running'
  // laufend jede Sekunde, sonst einmal je Zustand
  useEffect(() => {
    let stop = false
    let t = null
    const load = async () => {
      try {
        const r = await api.flowJob(job.id)
        if (!stop) setD(r)
      } catch (e) {
        if (!stop) onError(String(e))
      }
      if (!stop && live) t = setTimeout(load, 1000)
    }
    load()
    return () => {
      stop = true
      clearTimeout(t)
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [job.id, job.state, job.finished])

  const act = async (action, more = 0) => {
    setBusy(action)
    try {
      await api.flowAction(job.id, action, more)
      await reload()
    } catch (e) {
      onError(String(e))
    }
    setBusy(null)
  }
  const paraview = async () => {
    setBusy('paraview')
    try {
      await api.flowParaview(job)
    } catch (e) {
      onError(String(e))
    }
    setBusy(null)
  }
  const c = d?.live
  const csv = () => {
    const cols = [['Iteration', c.x], ...(c.drag?.length ? [['Widerstand_N', c.drag], ['Auftrieb_N', c.lift]] : [['dp_statisch_Pa', c.dp_static], ['dp_gesamt_Pa', c.dp_total]]), ...Object.entries(c.residuals).map(([k, v]) => ['Residuum_' + k, v])]
    const lines = [cols.map((x) => x[0]).join(';'), ...c.x.map((_, i) => cols.map((x) => String(x[1][i] ?? '').replace('.', ',')).join(';'))]
    api.saveBlob(new Blob([lines.join('\n')], { type: 'text/csv' }), job.name + '_verlauf.csv', 'CSV', 'csv').catch((e) => onError(String(e)))
  }
  const r = d?.result?.ergebnis
  const active = live || job.state === 'waiting'
  const field = view === 'field' && job.state === 'done'
  const unsettled = job.state === 'done' && r && !r.log.converged

  return (
    <div className={'flow-run' + (field ? ' field' : '')}>
      <div className="flow-run-head">
        <div className="flow-run-name">
          <h2>{job.name}</h2>
          <span className="muted">
            {job.kind === 'study' ? 'Netzstudie · ' : ''}
            {STATES[job.state][0]}
            {job.finished && job.started ? ` nach ${duration(job.finished - job.started)}` : ''}
          </span>
        </div>
        {job.state === 'done' && (
          <div className="segmented small" role="tablist">
            <button role="tab" aria-selected={!field} className={field ? '' : 'on'} onClick={() => setView('result')}>
              Ergebnis
            </button>
            <button role="tab" aria-selected={field} className={field ? 'on' : ''} onClick={() => setView('field')}>
              Strömungsfeld
            </button>
          </div>
        )}
        <span className="spacer" />
        {active && (
          <button className="btn" disabled={!!busy} onClick={() => act('cancel')}>
            <X size={14} /> Abbrechen
          </button>
        )}
        {!active && d?.resumable != null && (job.state !== 'done' || unsettled) && (
          <button className="btn primary" disabled={!!busy} onClick={() => act('resume', job.state === 'done' ? 500 : 0)} title={`ab Iteration ${d.resumable}`}>
            <Play size={14} /> {job.state === 'done' ? '500 Iterationen weiter' : 'Fortsetzen'}
          </button>
        )}
        {!active && job.state !== 'done' && (
          <button className="btn" disabled={!!busy} onClick={() => act('restart')}>
            <RotateCcw size={14} /> Von vorn
          </button>
        )}
        {job.state === 'done' && (
          <button className="btn" disabled={!!busy} onClick={paraview} title={(api.isDesktop ? 'In ParaView öffnen' : 'Datei für ParaView herunterladen') + '. Der Druck in Pa heißt dort p_Pa.'}>
            {busy === 'paraview' ? <Loader2 size={14} className="spin" /> : api.isDesktop ? <ExternalLink size={14} /> : <Download size={14} />} ParaView
          </button>
        )}
        {d && job.state === 'done' && (
          <button className="btn" onClick={() => onFem(d)} title="Druck und Reibung als Last in die Festigkeitsrechnung übernehmen">
            <Weight size={14} /> Ins FEM
          </button>
        )}
        {d && (
          <button className="btn" onClick={() => onReuse(d)} title="Geometrie und Einstellungen dieser Rechnung wieder ins Modell holen und ändern">
            <Copy size={14} /> Bearbeiten
          </button>
        )}
        {!active &&
          (confirm ? (
            <button className="btn danger" onClick={() => act('remove')} onBlur={() => setConfirm(false)}>
              Wirklich löschen{d ? ` (${bytesText(d.bytes)})` : ''}
            </button>
          ) : (
            <button className="btn icon" title="Rechnung löschen" aria-label="Rechnung löschen" onClick={() => setConfirm(true)}>
              <Trash2 size={14} />
            </button>
          ))}
      </div>

      {field && <FieldView job={job} jobs={jobs} nav={nav} onError={onError} />}
      {live && (
        <div className="flow-progress">
          <span>{german(job.text ?? 'Vorbereiten')}</span>
          <div className="progress-bar">
            <div style={{ width: `${Math.round(100 * (job.fraction ?? 0))}%` }} />
          </div>
          <small className="muted">Läuft weiter, auch wenn du das Fenster schließt.</small>
        </div>
      )}
      {job.state === 'waiting' && <p className="hint">Startet, sobald die Rechnungen davor fertig sind.</p>}
      {job.state === 'interrupted' && <p className="hint">Der Rechner oder der Rechenprozess wurde beendet, während diese Rechnung lief.</p>}
      {job.message && <div className="notice warn flow-message">{job.message}</div>}

      {!field && r && <Result r={r} setup={d.result.fall} level={job.summary?.level ?? 'ok'} />}
      {!field && d?.study && <Study s={d.study} />}

      {!field && c && (c.x.length > 0 || live) && (
        <div className="flow-charts">
          {job.case.space === 'outside' ? (
            <LineChart
              title={job.kind === 'study' ? 'Kräfte, letztes Netz' : 'Kräfte'}
              unit="N"
              x={c.x}
              series={[
                { key: 'd', label: 'Widerstand', color: color(1), values: c.drag },
                { key: 'l', label: 'Auftrieb', color: color(2), values: c.lift },
              ]}
            />
          ) : (
          <LineChart
            title={job.kind === 'study' ? 'Druckverlust, letztes Netz' : 'Druckverlust'}
            unit="Pa"
            x={c.x}
            series={[
              { key: 's', label: 'statisch', color: color(1), values: c.dp_static },
              { key: 't', label: 'gesamt', color: color(2), values: c.dp_total },
            ]}
          />
          )}
          <LineChart
            title={job.kind === 'study' ? 'Residuen, letztes Netz' : 'Residuen'}
            x={c.x}
            log
            marks={[{ value: 1e-3, label: 'Ziel p' }, { value: 1e-4, label: 'Ziel U, k, ω' }]}
            series={Object.entries(RESIDUALS).filter(([k]) => c.residuals[k]).map(([k, [label, n]]) => ({ key: k, label, color: color(n), values: c.residuals[k] }))}
          >
            {c.x.length > 0 && (
              <button className="link" onClick={csv}>
                <Download size={12} /> Werte als CSV
              </button>
            )}
          </LineChart>
        </div>
      )}
    </div>
  )
}

function Tile({ label, value, unit, note }) {
  return (
    <div className="flow-tile">
      <span>{label}</span>
      <strong>
        {value} <em>{unit}</em>
      </strong>
      {note && <small>{note}</small>}
    </div>
  )
}

function Result({ r, setup, level }) {
  const [cls, Icon, title] = LEVELS[level]
  const swing = r.log.converged ? null : `schwankt um ± ${fmt(r.dp_swing)} Pa`
  const f = r.forces
  return (
    <>
      <div className={'verdict ' + cls}>
        <Icon size={20} />
        <div>
          <div className="verdict-title">{title}</div>
          <ul className="flow-findings">
            {r.findings.map((f) => {
              const I = LEVELS[f.level][1]
              return (
                <li key={f.topic + f.text}>
                  <I size={14} className={'lv-' + f.level} aria-label={{ ok: 'in Ordnung', hint: 'Hinweis', bad: 'Problem' }[f.level]} />
                  <span>
                    <b>{f.topic}:</b> {german(f.text)}
                  </span>
                </li>
              )
            })}
          </ul>
        </div>
      </div>
      <div className="flow-tiles">
        {f ? (
          <>
            <Tile label="Widerstand" value={fmt(sig(f.drag))} unit="N" note={r.log.converged ? `davon Reibung ${fmt(sig(100 * f.friction, 2))} %` : `schwankt um ± ${fmt(sig(f.swing, 2))} N`} />
            <Tile label="Beiwert cw" value={fmt(sig(f.cd))} unit="" note={`Stirnfläche ${fmt(sig(f.area / 100))} cm²`} />
            <Tile label="Auftrieb" value={fmt(Math.abs(f.lift) < 1e-3 * Math.abs(f.drag) ? 0 : sig(f.lift))} unit="N" note={`Beiwert ${fmt(Number(f.cl.toFixed(3)))}`} />
          </>
        ) : (
          <>
            <Tile label="Druckverlust statisch" value={fmt(r.dp_static)} unit="Pa" note={swing} />
            <Tile label="Druckverlust gesamt" value={fmt(r.dp_total)} unit="Pa" note={`Verlustbeiwert ζ = ${fmt(r.zeta)}`} />
          </>
        )}
        <Tile label="Größte Geschwindigkeit" value={fmt(r.u_max)} unit="m/s" />
        <Tile label="Reynolds-Zahl" value={Math.round(setup.reynolds).toLocaleString('de-DE')} unit="" note={setup.turbulent ? 'turbulent (k-ω-SST)' : 'laminar'} />
      </div>
      {!f && <table className="orient-table flow-table">
        <thead>
          <tr>
            <th>Öffnung</th>
            <th>Volumenstrom [m³/h]</th>
            <th>Druck statisch [Pa]</th>
            <th>Druck gesamt [Pa]</th>
          </tr>
        </thead>
        <tbody>
          {r.openings.map((o, i) => (
            <tr key={i}>
              <td>{o.label}</td>
              <td>{fmt(o.flow * 3600)}</td>
              <td>{fmt(Math.abs(o.p_static) < 1e-6 ? 0 : o.p_static)}</td>
              <td>{fmt(o.p_total)}</td>
            </tr>
          ))}
        </tbody>
      </table>}
      <p className="hint">
        {r.mesh.cells.toLocaleString('de-DE')} Zellen · {r.log.iteration} Iterationen · {r.cores} {r.cores === 1 ? 'Kern' : 'Kerne'} · Netz {duration(r.seconds[0])}, Lösen {duration(r.seconds[1])}
      </p>
    </>
  )
}

function Study({ s }) {
  const rows = s.drag ? [['Widerstand', s.drag, 'N']] : [['Druckverlust statisch', s.dp_static, 'Pa'], ['Druckverlust gesamt', s.dp_total, 'Pa']]
  return (
    <>
      <div className="flow-tiles">
        {rows.map(([label, e, unit]) => (
          <Tile
            key={label}
            label={label}
            value={`${fmt(sig(e.value, 4))} ± ${fmt(sig(e.uncertainty, 2))}`}
            unit={unit}
            note={`± ${fmt(Number(((100 * e.uncertainty) / Math.abs(e.value)).toPrecision(2)))} % · ${e.monotonic ? 'die Netze nähern sich einem Endwert' : 'kein gleichmäßiger Verlauf, aus der Streuung geschätzt'}`}
          />
        ))}
      </div>
      <table className="orient-table flow-table">
        <thead>
          <tr>
            <th>Netz</th>
            <th>Zellgröße [mm]</th>
            <th>Zellen</th>
            <th>{s.drag ? 'Widerstand [N]' : 'Δp statisch [Pa]'}</th>
            <th>{s.drag ? 'cw' : 'Δp gesamt [Pa]'}</th>
            <th>y⁺</th>
            <th>konvergiert</th>
          </tr>
        </thead>
        <tbody>
          {s.runs.map(([size, r], i) => (
            <tr key={size}>
              <td>{['grob', 'mittel', 'fein'][i]}</td>
              <td>{fmt(size)}</td>
              <td>{r.mesh.cells.toLocaleString('de-DE')}</td>
              <td>{fmt(r.forces ? sig(r.forces.drag, 4) : r.dp_static)}</td>
              <td>{fmt(r.forces ? sig(r.forces.cd) : r.dp_total)}</td>
              <td>{r.y_plus ? Math.round(r.y_plus[2]) : '–'}</td>
              <td>{r.log.converged ? 'ja' : r.forces ? `nein, ± ${fmt(sig(r.forces.swing, 2))} N` : `nein, ± ${fmt(r.dp_swing)} Pa`}</td>
            </tr>
          ))}
        </tbody>
      </table>
      <p className="hint">Die Unsicherheit umfasst nur Netz und Rechenverlauf, nicht das Turbulenzmodell oder ungenaue Randwerte.</p>
    </>
  )
}
