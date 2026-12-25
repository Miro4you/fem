// Last aus einer fertigen Strömungsrechnung: Rechnung wählen, angekommene Kraft zeigen
import { useEffect, useState } from 'react'
import { CircleCheck, Loader2, TriangleAlert } from 'lucide-react'
import * as api from '../api.js'
import { fmt } from '../format.js'
import { loadText, SPACE_TEXT } from './load.js'

/// run: { id, name, space }, view: Antwort von `api.flowLoad` oder { error } oder undefined (lädt noch)
export default function FlowLoad({ run, view, preview, onPick, onFlow, onError }) {
  const [jobs, setJobs] = useState(null)
  useEffect(() => {
    let stop = false
    api
      .flowJobs()
      .then((j) => stop || setJobs(j.filter((x) => x.state === 'done')))
      .catch((e) => stop || (setJobs([]), onError(String(e))))
    return () => {
      stop = true
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [])
  const known = jobs?.some((j) => j.id === run?.id)
  const t = view && !view.error && view.area > 0 ? loadText(view) : null
  const job = jobs?.find((j) => j.id === run?.id)
  return (
    <>
      {jobs && !jobs.length && !run ? (
        <div className="card">
          <p className="hint">Noch keine fertige Strömungsrechnung vorhanden.</p>
          <button className="btn" onClick={onFlow}>
            Zur Strömung
          </button>
        </div>
      ) : (
        <label className="field">
          <span>Rechnung</span>
          <select
            value={run?.id ?? ''}
            onChange={(e) => {
              const j = jobs.find((x) => x.id === e.target.value)
              if (j) onPick(runOf(j))
            }}
          >
            {!run && <option value="">wählen …</option>}
            {run && !known && <option value={run.id}>{run.name}</option>}
            {(jobs ?? []).map((j) => (
              <option key={j.id} value={j.id}>
                {j.name} · {SPACE_TEXT[j.case.space ?? 'fluid']} · {new Date(j.created * 1000).toLocaleString('de-DE', { day: '2-digit', month: '2-digit', hour: '2-digit', minute: '2-digit' })}
              </option>
            ))}
          </select>
        </label>
      )}
      {run && !view && (
        <p className="hint">
          <Loader2 size={13} className="spin" /> Druck übertragen …
        </p>
      )}
      {view?.error && <div className="notice warn flow-message">{view.error}</div>}
      {t && (
        <div className="card">
          {t.rows.map(([k, v]) => (
            <div className="stat" key={k}>
              <span>{k}</span>
              <strong>{v}</strong>
            </div>
          ))}
        </div>
      )}
      {view && !view.error && view.complaint && (
        <p className="hint flow-load-note">
          <TriangleAlert size={14} className="lv-hint" />
          <span>{preview && view.area > 0 && view.share >= 0.95 ? `Auf dem groben Vorschau-Netz weicht die Kraft um ${fmt(Number((100 * view.deviation).toPrecision(2)))} % ab. Nach dem Vernetzen wird neu geprüft.` : view.complaint}</span>
        </p>
      )}
      {t && !view.complaint && (
        <p className="hint flow-load-note">
          <CircleCheck size={14} className="lv-ok" />
          <span>Die Kraft stimmt mit der Strömungsrechnung überein (Abweichung {fmt(Number((100 * view.deviation).toPrecision(2)))} %).</span>
        </p>
      )}
      {job?.summary?.level === 'bad' && (
        <p className="hint flow-load-note">
          <TriangleAlert size={14} className="lv-bad" />
          <span>Die Strömungsrechnung selbst ist als nicht vertrauenswürdig beurteilt. Dann gilt auch diese Last nicht.</span>
        </p>
      )}
      <p className="hint">
        Druck und Reibung wirken auf alle Flächen, an denen die Strömung anliegt. Flächen ohne Strömung haben Umgebungsdruck. Dass sich das Teil verformt, ändert die Strömung hier nicht.
      </p>
    </>
  )
}

export const runOf = (j) => ({ id: j.id, name: j.name, space: j.case.space ?? 'fluid' })
