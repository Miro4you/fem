//! Rechenaufträge auf der Festplatte: Ein eigener Prozess arbeitet sie nacheinander ab. Er läuft weiter, wenn die
//! Oberfläche geschlossen wird, und alle Beteiligten verständigen sich nur über Dateien.
//!
//! Je Auftrag ein Ordner:
//! - `auftrag.json` Angaben und Zustand
//! - `geometrie.step` Kopie der Geometrie (das Original kann sich ändern)
//! - `stand.json` Fortschritt und Verlauf der laufenden Rechnung
//! - `abbrechen` Wunsch der Oberfläche an den Rechenprozess
//! - `fall/` Ordner für OpenFOAM mit den Ergebnissen

use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::foam::Foam;
use crate::judge::Level;
use crate::run::{self, FlowResult, Live};
use crate::{io_err, CfdError, FlowCase, Progress, Result};

const JOB: &str = "auftrag.json";
const STATUS: &str = "stand.json";
const CANCEL: &str = "abbrechen";
const STEP: &str = "geometrie.step";
const CASE: &str = "fall";
/// so viele Punkte je Kurve gehen an die Oberfläche
const POINTS: usize = 400;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    Waiting,
    Running,
    Done,
    Cancelled,
    Failed,
    /// der Rechenprozess ist verschwunden (Neustart, Absturz)
    Interrupted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    #[default]
    Single,
    /// Netzstudie
    Study,
}

/// Kennwerte für die Liste
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Summary {
    pub dp_static: f64,
    pub dp_total: f64,
    /// Widerstand [N] und Beiwert bei Umströmung
    #[serde(default)]
    pub drag: Option<[f64; 2]>,
    pub cells: usize,
    /// schlechteste Beurteilung: ok, hint, bad
    pub level: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Job {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub kind: Kind,
    pub case: FlowCase,
    pub state: State,
    /// Zeiten in Sekunden seit 1970
    pub created: u64,
    pub started: Option<u64>,
    pub finished: Option<u64>,
    pub message: Option<String>,
    pub summary: Option<Summary>,
    /// am vorhandenen Fallordner weiterrechnen
    #[serde(default)]
    pub resume: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Status {
    pub text: String,
    pub fraction: Option<f64>,
    #[serde(default)]
    pub live: Curves,
}

/// Kurven, ausgedünnt für die Anzeige. `x` = Iteration je Punkt
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Curves {
    pub x: Vec<usize>,
    pub residuals: std::collections::BTreeMap<String, Vec<f64>>,
    pub dp_static: Vec<f64>,
    pub dp_total: Vec<f64>,
    #[serde(default)]
    pub drag: Vec<f64>,
    #[serde(default)]
    pub lift: Vec<f64>,
}

impl From<Live> for Curves {
    fn from(l: Live) -> Curves {
        // gleiche Stützstellen für alle Kurven; der letzte Punkt ist immer dabei
        let n = l.residuals.values().chain([&l.dp_static, &l.dp_total, &l.drag, &l.lift]).map(Vec::len).filter(|&n| n > 0).min().unwrap_or(0);
        let step = n.div_ceil(POINTS).max(1);
        let mut pick: Vec<usize> = (0..n).rev().step_by(step).collect();
        pick.reverse();
        // NaN gibt es in JSON nicht
        let thin = |v: &Vec<f64>| pick.iter().filter_map(|&i| v.get(i)).map(|x| if x.is_finite() { *x } else { 0.0 }).collect::<Vec<_>>();
        Curves {
            residuals: l.residuals.iter().filter(|(_, v)| !v.is_empty()).map(|(k, v)| (k.clone(), thin(v))).collect(),
            dp_static: thin(&l.dp_static),
            dp_total: thin(&l.dp_total),
            drag: thin(&l.drag),
            lift: thin(&l.lift),
            x: pick.iter().map(|i| i + 1).collect(),
        }
    }
}

/// Zeile in der Liste
#[derive(Debug, Clone, Serialize)]
pub struct Row {
    #[serde(flatten)]
    pub job: Job,
    pub text: Option<String>,
    pub fraction: Option<f64>,
}

/// alles zu einem Auftrag
#[derive(Debug, Clone, Serialize)]
pub struct Detail {
    #[serde(flatten)]
    pub row: Row,
    pub live: Curves,
    /// Ergebnis (`fall` und `ergebnis`) bzw. Netzstudie, so wie im Fallordner abgelegt
    pub result: Option<serde_json::Value>,
    pub study: Option<serde_json::Value>,
    /// Iteration, ab der es weitergehen kann
    pub resumable: Option<usize>,
    pub dir: PathBuf,
    pub bytes: u64,
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// erst daneben schreiben, dann umbenennen: Leser sehen nie eine halbe Datei
fn write_json(path: &Path, v: &impl Serialize) -> Result<()> {
    let text = serde_json::to_string(v).map_err(|e| CfdError::Input(e.to_string()))?;
    let tmp = path.with_extension(format!("neu{}", std::process::id()));
    std::fs::write(&tmp, text).and_then(|_| std::fs::rename(&tmp, path)).map_err(io_err(path))
}

fn read_json<T: for<'a> Deserialize<'a>>(path: &Path) -> Option<T> {
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

/// Sperre des Rechenprozesses. Das Betriebssystem gibt sie frei, sobald er endet, egal wie.
struct Lock(#[allow(dead_code)] File);

impl Lock {
    fn take(root: &Path) -> Option<Lock> {
        let mut o = File::options();
        o.create(true).truncate(false).write(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            o.share_mode(0);
        }
        let f = o.open(root.join("sperre")).ok()?;
        #[cfg(unix)]
        {
            use std::os::fd::AsRawFd;
            // SAFETY: gültiger Dateigriff
            if unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
                return None;
            }
        }
        Some(Lock(f))
    }
}

#[derive(Debug, Clone)]
pub struct Queue {
    root: PathBuf,
}

impl Queue {
    pub fn open(root: &Path) -> Result<Queue> {
        std::fs::create_dir_all(root).map_err(io_err(root))?;
        Ok(Queue { root: root.canonicalize().map_err(io_err(root))? })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Ordner eines Auftrags; nur von uns vergebene Kennungen (Ziffern), nie ein Pfad von außen
    fn dir(&self, id: &str) -> Result<PathBuf> {
        let d = self.root.join(id);
        if id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()) || !d.join(JOB).is_file() {
            return Err(CfdError::Input("diesen Auftrag gibt es nicht".into()));
        }
        Ok(d)
    }

    /// Kopie der Geometrie, mit der gerechnet wurde
    pub fn geometry(&self, id: &str) -> Result<PathBuf> {
        Ok(self.dir(id)?.join(STEP))
    }

    pub fn load(&self, id: &str) -> Result<Job> {
        let p = self.dir(id)?.join(JOB);
        read_json(&p).ok_or_else(|| CfdError::Input(format!("{} ist nicht lesbar", p.display())))
    }

    fn save(&self, j: &Job) -> Result<()> {
        write_json(&self.root.join(&j.id).join(JOB), j)
    }

    /// alle Aufträge, älteste zuerst, Zustand wie gespeichert
    fn all(&self) -> Vec<Job> {
        let mut ids: Vec<String> = std::fs::read_dir(&self.root).into_iter().flatten().flatten().map(|e| e.file_name().to_string_lossy().to_string()).collect();
        ids.sort();
        ids.iter().filter_map(|i| self.load(i).ok()).collect()
    }

    /// Arbeitet gerade ein Rechenprozess?
    pub fn active(&self) -> bool {
        Lock::take(&self.root).is_none()
    }

    /// Wartet etwas, ohne dass jemand rechnet?
    pub fn needs_worker(&self) -> bool {
        self.next().is_some() && !self.active()
    }

    fn cancel_wanted(&self, id: &str) -> bool {
        self.root.join(id).join(CANCEL).exists()
    }

    fn next(&self) -> Option<Job> {
        self.all().into_iter().find(|j| j.state == State::Waiting && !self.cancel_wanted(&j.id))
    }

    fn row(&self, mut job: Job, active: bool) -> Row {
        if job.state == State::Running && !active {
            job.state = State::Interrupted;
        }
        if job.state == State::Waiting && self.cancel_wanted(&job.id) {
            job.state = State::Cancelled;
        }
        let s: Option<Status> = (job.state == State::Running).then(|| read_json(&self.root.join(&job.id).join(STATUS))).flatten();
        Row { text: s.as_ref().map(|s| s.text.clone()), fraction: s.and_then(|s| s.fraction), job }
    }

    /// neueste zuerst
    pub fn list(&self) -> Vec<Row> {
        let active = self.active();
        self.all().into_iter().rev().map(|j| self.row(j, active)).collect()
    }

    pub fn add(&self, name: &str, step: &Path, mut case: FlowCase, kind: Kind) -> Result<String> {
        // Millisekunden als Kennung: sortiert von selbst nach Alter
        let mut n = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis());
        let dir = loop {
            let d = self.root.join(format!("{n:013}"));
            match std::fs::create_dir(&d) {
                Ok(()) => break d,
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => n += 1,
                Err(e) => return Err(io_err(&d)(e)),
            }
        };
        std::fs::copy(step, dir.join(STEP)).map_err(io_err(step))?;
        case.geometry = STEP.into();
        let id = format!("{n:013}");
        let name = name.trim().chars().filter(|c| !c.is_control()).take(120).collect();
        self.save(&Job { id: id.clone(), name, kind, case, state: State::Waiting, created: now(), started: None, finished: None, message: None, summary: None, resume: false })?;
        Ok(id)
    }

    pub fn cancel(&self, id: &str) -> Result<()> {
        let p = self.dir(id)?.join(CANCEL);
        std::fs::write(&p, "").map_err(io_err(&p))
    }

    /// Erneut einreihen. `fresh`: von vorn, sonst vom letzten Stand; `more`: zusätzliche Iterationen
    pub fn restart(&self, id: &str, fresh: bool, more: usize) -> Result<()> {
        let mut j = self.idle(id)?;
        let _ = std::fs::remove_file(self.dir(id)?.join(CANCEL));
        j.case.solver.iterations = j.case.solver.iterations.saturating_add(more).min(100_000);
        j.resume = !fresh;
        j.state = State::Waiting;
        j.message = None;
        j.finished = None;
        self.save(&j)
    }

    pub fn remove(&self, id: &str) -> Result<()> {
        self.idle(id)?;
        let d = self.dir(id)?;
        std::fs::remove_dir_all(&d).map_err(io_err(&d))
    }

    /// Auftrag, an dem gerade niemand rechnet
    fn idle(&self, id: &str) -> Result<Job> {
        let j = self.load(id)?;
        if self.row(j.clone(), self.active()).job.state == State::Running {
            return Err(CfdError::Input("der Auftrag rechnet gerade – erst abbrechen".into()));
        }
        Ok(j)
    }

    /// Fallordner für ParaView (bei der Netzstudie das feinste Netz)
    pub fn case_dir(&self, id: &str) -> Result<PathBuf> {
        let d = self.dir(id)?.join(CASE);
        Ok(if self.load(id)?.kind == Kind::Study { d.join("fein") } else { d })
    }

    pub fn detail(&self, id: &str) -> Result<Detail> {
        let job = self.load(id)?;
        let dir = self.dir(id)?;
        let row = self.row(job, self.active());
        let done = row.job.state == State::Done;
        let case = dir.join(CASE);
        let file = |n: &str| if done { read_json::<serde_json::Value>(&case.join(n)) } else { None };
        let mut result = if row.job.kind == Kind::Single { file("ergebnis.json") } else { None };
        let mut study = if row.job.kind == Kind::Study { file("netzstudie.json") } else { None };
        // die vollen Residuen stehen ausgedünnt in `live`
        for r in result.iter_mut().map(|r| &mut r["ergebnis"]).chain(study.iter_mut().flat_map(|s| s["runs"].as_array_mut()).flatten().map(|r| &mut r[1])) {
            if let Some(l) = r["log"].as_object_mut() {
                l.remove("residuals");
            }
        }
        let resumable = (row.job.kind == Kind::Single && row.job.state != State::Running)
            // ohne bekannten Aufbau die strengere Prüfung: laminare Fälle haben kein Feld k
            .then(|| run::resumable(&case, case.join("0/k").is_file()))
            .flatten();
        let live = read_json::<Status>(&dir.join(STATUS)).unwrap_or_default().live;
        Ok(Detail { row, live, result, study, resumable, bytes: size(&dir), dir })
    }

    /// Aufträge abarbeiten, bis keiner mehr wartet. Kehrt sofort zurück, wenn schon ein anderer Prozess rechnet.
    pub fn work(&self) -> Result<()> {
        // die Oberfläche prüft die Sperre ab und zu und hält sie dabei einen Augenblick
        let t = Instant::now();
        let _lock = loop {
            match Lock::take(&self.root) {
                Some(l) => break l,
                None if t.elapsed() > Duration::from_secs(1) => return Ok(()),
                None => std::thread::sleep(Duration::from_millis(50)),
            }
        };
        for mut j in self.all().into_iter().filter(|j| j.state == State::Running) {
            j.state = State::Interrupted;
            self.save(&j)?;
        }
        while let Some(mut j) = self.next() {
            j.state = State::Running;
            j.started = Some(now());
            j.summary = None;
            self.save(&j)?;
            let r = self.process(&mut j);
            // Angaben der Oberfläche während der Rechnung gibt es nicht: `restart` und `remove` lehnen dann ab
            j.finished = Some(now());
            j.resume = false;
            match r {
                Ok(s) => {
                    j.state = State::Done;
                    j.summary = Some(s);
                }
                Err(CfdError::Cancelled) => j.state = State::Cancelled,
                Err(e) => {
                    j.state = State::Failed;
                    j.message = Some(e.to_string());
                }
            }
            let _ = std::fs::remove_file(self.root.join(&j.id).join(CANCEL));
            self.save(&j)?;
        }
        Ok(())
    }

    fn process(&self, j: &mut Job) -> Result<Summary> {
        let dir = self.root.join(&j.id);
        let status = Arc::new(Mutex::new((Status::default(), None::<Instant>)));
        // höchstens zweimal je Sekunde auf die Platte
        let show = {
            let (status, file) = (status.clone(), dir.join(STATUS));
            Arc::new(move |change: &dyn Fn(&mut Status), force: bool| {
                let Ok(mut s) = status.lock() else { return };
                change(&mut s.0);
                if force || s.1.is_none_or(|t| t.elapsed() > Duration::from_millis(500)) {
                    s.1 = Some(Instant::now());
                    let _ = write_json(&file, &s.0);
                }
            })
        };
        if j.resume {
            // Kurven des früheren Abschnitts stehen lassen, bis neue Werte kommen
            if let Some(old) = read_json::<Status>(&dir.join(STATUS)) {
                show(&|s| s.live = old.live.clone(), true);
            }
        }
        show(&|s| s.text = "Vorbereiten".into(), true);
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));
        let watcher = {
            let (cancel, stop, flag) = (cancel.clone(), stop.clone(), dir.join(CANCEL));
            std::thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    if flag.exists() {
                        cancel.store(true, Ordering::Relaxed);
                    }
                    std::thread::sleep(Duration::from_millis(200));
                }
            })
        };
        let p = {
            let show = show.clone();
            Progress::new(move |t, f| {
                // Wechsel zwischen den Schritten sofort zeigen, Iterationen gebremst
                show(&|s| (s.text, s.fraction) = (t.to_string(), f), !t.contains("Iteration"))
            })
            .with_cancel(cancel)
        };
        let last = std::cell::Cell::new(0);
        let watch = |l: Live| {
            // letzter Aufruf nach dem Ende der Rechnung: kein weiterer folgt, also unbedingt schreiben
            let end = l.iteration == last.replace(l.iteration);
            show(&|s| s.live = l.clone().into(), end)
        };
        let r = self.compute(j, &dir, &p, &watch);
        stop.store(true, Ordering::Relaxed);
        let _ = watcher.join();
        show(&|_| {}, true);
        r
    }

    fn compute(&self, j: &mut Job, dir: &Path, p: &Progress, watch: run::Watch) -> Result<Summary> {
        let foam = Foam::find()?;
        let step = dir.join(STEP);
        let case_dir = dir.join(CASE);
        // Der Fall kann sich unterwegs ändern (verlängerter Auslass): sofort festhalten, damit Fortsetzen dazu passt
        let id = j.id.clone();
        let changed = |c: &FlowCase| {
            let mut now = self.load(&id)?;
            now.case = c.clone();
            self.save(&now)
        };
        if j.kind == Kind::Study {
            let s = crate::study::study(&foam, &mut j.case, &step, &case_dir, p, watch, &changed)?;
            return s.runs.last().map(|r| summary(&r.1)).ok_or_else(|| CfdError::Input("Netzstudie ohne Rechnung".into()));
        }
        Ok(summary(&run::solve_case(&foam, &mut j.case, &step, j.resume, &case_dir, p, watch, &changed)?.1))
    }
}

fn summary(r: &FlowResult) -> Summary {
    let level = match r.findings.iter().map(|f| f.level).max() {
        Some(Level::Bad) => "bad",
        Some(Level::Hint) => "hint",
        _ => "ok",
    };
    Summary { dp_static: r.dp_static, dp_total: r.dp_total, drag: r.forces.as_ref().map(|f| [f.drag, f.cd]), cells: r.mesh.cells, level: level.into() }
}

fn size(dir: &Path) -> u64 {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| match e.metadata() {
            Ok(m) if m.is_dir() => size(&e.path()),
            Ok(m) => m.len(),
            _ => 0,
        })
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn queue(n: &str) -> (Queue, PathBuf) {
        let d = std::env::temp_dir().join(format!("cfd-auftrag-{n}-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        (Queue::open(&d).unwrap(), d)
    }

    fn duct() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/stroemung/duct.step")
    }

    fn case() -> FlowCase {
        serde_json::from_value(serde_json::json!({
            "geometry": "", "fluid": { "name": "luft" }, "mesh": { "size": 14.0 }, "solver": { "cores": 2 },
            "inlet": [{ "name": "Einlass", "plane": { "axis": "z", "value": 300.0 }, "velocity": 5.0 }],
            "outlet": [{ "name": "Auslass", "plane": { "axis": "x", "value": 600.0 } }]
        }))
        .unwrap()
    }

    #[test]
    fn warteschlange() {
        let (q, d) = queue("schlange");
        let a = q.add("A", &duct(), case(), Kind::Single).unwrap();
        let b = q.add("B", &duct(), case(), Kind::Study).unwrap();
        assert!(a < b && q.needs_worker());
        assert_eq!(q.next().unwrap().id, a);
        q.cancel(&a).unwrap();
        assert_eq!(q.next().unwrap().id, b);
        assert_eq!(q.list().iter().map(|r| r.job.state).collect::<Vec<_>>(), [State::Waiting, State::Cancelled]);
        q.restart(&a, true, 100).unwrap();
        assert_eq!((q.next().unwrap().id, q.load(&a).unwrap().case.solver.iterations), (a.clone(), 1100));

        // läuft laut Datei, aber niemand rechnet: unterbrochen
        let mut j = q.load(&a).unwrap();
        j.state = State::Running;
        q.save(&j).unwrap();
        assert_eq!(q.detail(&a).unwrap().row.job.state, State::Interrupted);
        let lock = Lock::take(&q.root).unwrap();
        assert!(q.active() && !q.needs_worker());
        assert!(q.remove(&a).unwrap_err().to_string().contains("rechnet gerade"));
        drop(lock);
        q.remove(&a).unwrap();
        for bad in ["", "..", "../x", "123", "/etc"] {
            assert!(q.remove(bad).is_err());
        }
        assert_eq!(q.list().len(), 1);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn kurven_ausduennen() {
        let v: Vec<f64> = (1..=1001).map(f64::from).collect();
        let c = Curves::from(Live { iteration: 1001, residuals: [("p".to_string(), v.clone())].into(), dp_static: v.clone(), dp_total: v, ..Live::default() });
        assert!(c.x.len() <= POINTS && *c.x.last().unwrap() == 1001);
        assert!(c.x.iter().zip(&c.dp_static).all(|(x, y)| *x as f64 == *y) && c.residuals["p"] == c.dp_total);
        assert!(Curves::from(Live::default()).x.is_empty());
    }

    /// abbrechen, fortsetzen: gleiches Ergebnis wie am Stück
    #[test]
    fn abbrechen_und_fortsetzen() {
        if Foam::find().is_err() || fem_core::gmsh::find_gmsh().is_none() {
            eprintln!("OpenFOAM oder Gmsh fehlt – Test übersprungen");
            return;
        }
        let (q, d) = queue("weiter");
        let whole = q.add("am Stück", &duct(), case(), Kind::Single).unwrap();
        q.work().unwrap();
        let a = q.detail(&whole).unwrap();
        assert_eq!(a.row.job.state, State::Done, "{:?}", a.row.job.message);
        assert!(!a.live.x.is_empty() && a.result.is_some());

        let id = q.add("in Teilen", &duct(), case(), Kind::Single).unwrap();
        let q2 = q.clone();
        let worker = std::thread::spawn(move || q2.work());
        let t = Instant::now();
        while q.detail(&id).unwrap().live.x.last().is_none_or(|&x| x < 60) {
            assert!(t.elapsed().as_secs() < 100, "{:?}", q.detail(&id));
            std::thread::sleep(Duration::from_millis(20));
        }
        q.cancel(&id).unwrap();
        worker.join().unwrap().unwrap();
        let c = q.detail(&id).unwrap();
        assert_eq!(c.row.job.state, State::Cancelled);
        let from = c.resumable.expect("gesicherter Stand");
        assert!(from >= 50 && from % 50 == 0, "{from}");
        q.restart(&id, false, 0).unwrap();
        q.work().unwrap();
        let b = q.detail(&id).unwrap();
        assert_eq!(b.row.job.state, State::Done, "{:?}", b.row.job.message);
        let (sa, sb) = (a.row.job.summary.unwrap(), b.row.job.summary.unwrap());
        assert!((sa.dp_static / sb.dp_static - 1.0).abs() < 0.005, "{sa:?} {sb:?}");
        // Kurven lückenlos
        assert_eq!(b.live.x, (1..=b.live.x.len()).collect::<Vec<_>>());
        assert!(b.live.x.len() > from && b.live.residuals["p"].len() == b.live.dp_static.len());

        // fertige Rechnung mit mehr Iterationen weiterführen
        let n = b.resumable.unwrap();
        q.restart(&id, false, 50).unwrap();
        q.work().unwrap();
        let e = q.detail(&id).unwrap();
        assert_eq!(e.row.job.state, State::Done, "{:?}", e.row.job.message);
        assert!(*e.live.x.last().unwrap() > n);
        std::fs::remove_dir_all(&d).unwrap();
    }
}
